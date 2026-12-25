use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;

use super::*;

const DIRECTORY: &str = "HAEX_DESKTOP_CONTROL_TEST_DIRECTORY";

/// Not a test of its own: the other program in the tests below.
#[test]
#[ignore = "started by the other tests"]
fn other_program() {
    let Some(directory) = std::env::var_os(DIRECTORY) else {
        return;
    };
    let lock = DeviceLock::take(Path::new(&directory)).expect("the device is free");
    let mut hold = None;
    for line in std::io::stdin().lines() {
        match line.expect("a command").as_str() {
            "pause" => lock.say_paused().expect("the state is written"),
            "resume" => lock.say_running().expect("the state is written"),
            "hold" => hold = DeviceHold::take_in(Path::new(&directory)).ok(),
            "let go" => drop(hold.take()),
            _ => {}
        }
        // The test runner may print on the same line before it.
        println!("\ndone");
    }
}

struct Other {
    child: Child,
    output: BufReader<std::process::ChildStdout>,
}

impl Other {
    fn start(directory: &Path) -> Self {
        let mut child = Command::new(std::env::current_exe().expect("this test program"))
            .args([
                "--ignored",
                "--exact",
                "--nocapture",
                "lock::tests::other_program",
            ])
            .env(DIRECTORY, directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the other program starts");
        let output = BufReader::new(child.stdout.take().expect("its output"));
        let mut other = Self { child, output };
        other.tell("ready?");
        other
    }

    fn tell(&mut self, command: &str) {
        use std::io::Write;
        let input = self.child.stdin.as_mut().expect("its input");
        writeln!(input, "{command}").expect("it listens");
        let mut seen = String::new();
        while !seen.ends_with("\ndone\n") {
            let read = self.output.read_line(&mut seen).expect("it answers");
            assert_ne!(read, 0, "the other program ended after {command:?}: {seen}");
        }
    }
}

impl Drop for Other {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn another_program_finds_the_device_busy_and_a_killed_one_frees_it() {
    let directory = tempfile::tempdir().expect("a directory");
    let other = Other::start(directory.path());
    let refused = DeviceLock::take(directory.path()).err();
    assert_eq!(refused, Some(Error::Busy));

    drop(other);
    let state = read_state(directory.path());
    assert_eq!(state, Ok(DeviceState::Free { since: None }));
    let taken = DeviceLock::take(directory.path()).err();
    assert_eq!(taken, None, "a killed program must not keep the device");
}

#[test]
fn another_program_sees_whether_the_session_runs_or_is_paused() {
    let directory = tempfile::tempdir().expect("a directory");
    let state = read_state(directory.path());
    assert_eq!(state, Ok(DeviceState::Free { since: None }));

    let mut other = Other::start(directory.path());
    assert_eq!(read_state(directory.path()), Ok(DeviceState::Running));
    other.tell("pause");
    let paused = read_state(directory.path());
    assert!(
        matches!(paused, Ok(DeviceState::Paused { since }) if since < Duration::from_secs(60)),
        "{paused:?}"
    );
    other.tell("resume");
    assert_eq!(read_state(directory.path()), Ok(DeviceState::Running));
}

#[test]
fn a_state_nobody_can_read_counts_as_running() {
    let directory = tempfile::tempdir().expect("a directory");
    let _lock = DeviceLock::take(directory.path()).expect("the device is free");
    for state in ["", "paused", "paused 17", "paused x\n", "\u{0}"] {
        fs::write(directory.path().join(STATE), state).expect("the state is written");
        let read = read_state(directory.path());
        assert_eq!(read, Ok(DeviceState::Running), "{state:?}");
    }
}

#[test]
fn reading_the_state_does_not_make_the_device_look_busy() {
    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().to_owned();
    drop(DeviceLock::take(&path).expect("the device is free"));
    let end = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = std::thread::spawn({
        let (path, end) = (path.clone(), end.clone());
        move || {
            while !end.load(std::sync::atomic::Ordering::Relaxed) {
                read_state(&path).expect("the state can be read");
                std::thread::sleep(Duration::from_micros(100));
            }
        }
    });
    let refused: Vec<_> = (0..200)
        .filter_map(|_| DeviceLock::take(&path).err())
        .collect();
    end.store(true, std::sync::atomic::Ordering::Relaxed);
    reader.join().expect("the reader ends");
    assert_eq!(refused, []);
}

#[test]
fn another_program_can_hold_the_device_and_a_killed_one_lets_go() {
    let directory = tempfile::tempdir().expect("a directory");
    let check = HoldCheck::new(directory.path()).expect("the file can be opened");
    let mut other = Other::start(directory.path());
    assert!(!check.is_held());
    other.tell("hold");
    assert!(check.is_held());
    let own = DeviceHold::take_in(directory.path()).expect("several can hold it");
    other.tell("let go");
    assert!(check.is_held(), "one of two still holds it");
    drop(own);
    assert!(!check.is_held());
    other.tell("hold");
    assert!(check.is_held());
    drop(other);
    assert!(
        !check.is_held(),
        "a killed program must not hold the device"
    );
}

/// Between its start and its own code, a new program has a copy of every open file.
#[test]
fn a_copy_of_the_file_does_not_keep_the_device() {
    let directory = tempfile::tempdir().expect("a directory");
    let lock = DeviceLock::take(directory.path()).expect("the device is free");
    let _copy = lock.locked.try_clone().expect("a copy");
    drop(lock);
    DeviceLock::take(directory.path()).expect("the device is free again");

    let hold = DeviceHold::take_in(directory.path()).expect("it is held");
    let _copy = hold.locked.try_clone().expect("a copy");
    let check = HoldCheck::new(directory.path()).expect("it can be checked");
    assert!(check.is_held());
    drop(hold);
    assert!(!check.is_held());
}
