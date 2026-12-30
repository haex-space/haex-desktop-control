//! What the checks of the elements on Linux and macOS share. Each uses only some of it.
#![allow(dead_code)]

use std::process::Child;
use std::time::{Duration, Instant};

use haex_desktop_control::{Element, ElementId, Error, Session, Step, WindowId};

pub type Failure = Box<dyn std::error::Error>;
pub type Done = Result<String, Failure>;

pub const TEXT: &str = "Grüße, ß € 😀";
/// Long enough for a program to start on a slow Mac.
pub const OPENS: Duration = Duration::from_secs(20);

pub fn say(what: &str, done: &Done) -> bool {
    match done {
        Ok(text) => println!("ok      {what}: {text}"),
        Err(error) => println!("FAILED  {what}: {error}"),
    }
    done.is_ok()
}

pub fn shown(all: &[Element]) -> String {
    let lines = all.iter().take(60).map(|one| {
        format!(
            "\n          {} {:?} = {:?} {:?} {}",
            one.role,
            one.name,
            one.value,
            one.actions,
            if one.position.is_some() {
                ""
            } else {
                "nowhere"
            }
        )
    });
    format!("{} elements{}", all.len(), lines.collect::<String>())
}

pub fn one<'a>(all: &'a [Element], role: &str, name: &str) -> Result<&'a Element, Failure> {
    let of_role = || all.iter().filter(|one| one.role == role);
    of_role()
        .find(|one| one.name == name)
        .or_else(|| of_role().find(|one| one.name.contains(name)))
        .ok_or_else(|| format!("no {role} {name:?} among {}", shown(all)).into())
}

/// Asks until it is there.
pub async fn window(session: &Session, title: &str) -> Result<WindowId, Failure> {
    let end = Instant::now() + OPENS;
    loop {
        let all = session.elements(None).await?;
        let windows: Vec<_> = all.into_iter().filter(|one| one.role == "window").collect();
        if let Some(found) = windows.iter().find(|one| one.name.contains(title)) {
            return Ok(found.window);
        }
        if Instant::now() >= end {
            return Err(format!("no window {title:?} among {}", shown(&windows)).into());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

pub async fn list(
    session: &Session,
    window: WindowId,
) -> Result<(Vec<Element>, Duration), Failure> {
    let begun = Instant::now();
    let all = session.elements(Some(window)).await?;
    Ok((all, begun.elapsed()))
}

/// Asks until this one is there.
pub async fn list_with(
    session: &Session,
    window: WindowId,
    role: &str,
    name: &str,
) -> Result<Vec<Element>, Failure> {
    let end = Instant::now() + OPENS;
    loop {
        let (all, _) = list(session, window).await?;
        match one(&all, role, name) {
            Ok(_) => return Ok(all),
            Err(error) if Instant::now() >= end => return Err(error),
            Err(_) => tokio::time::sleep(Duration::from_millis(300)).await,
        }
    }
}

pub async fn act(session: &Session, step: Step) -> Result<Duration, Error> {
    let begun = Instant::now();
    match session.run(&[step], None).await.failed {
        Some(failed) => Err(failed.error),
        None => Ok(begun.elapsed()),
    }
}

pub async fn press(session: &Session, element: ElementId) -> Result<Duration, Error> {
    act(session, Step::PressElement { element }).await
}

pub async fn write(session: &Session, element: ElementId, text: &str) -> Result<Duration, Error> {
    let text = text.into();
    act(session, Step::SetElementText { element, text }).await
}

/// Ends with the check, whatever becomes of it.
pub struct Program(pub Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// What the dialog said when it was closed.
pub fn answer(mut program: Program) -> Result<String, Failure> {
    use std::io::Read;
    let end = Instant::now() + Duration::from_secs(5);
    while program.0.try_wait()?.is_none() {
        if Instant::now() >= end {
            return Err("the dialog is still open".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut said = String::new();
    if let Some(out) = &mut program.0.stdout {
        out.read_to_string(&mut said)?;
    }
    Ok(said.trim().into())
}
