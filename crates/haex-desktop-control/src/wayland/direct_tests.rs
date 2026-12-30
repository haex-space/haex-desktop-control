//! Against a system's side in memory. Nothing here touches a desktop.

use std::io::Write;
use std::os::fd::AsFd;
use std::sync::mpsc::{Receiver, Sender, channel};

use reis::eis;
use reis::handshake::EisHandshaker;
use reis::request::{DeviceCapability as Can, EisRequest, EisRequestConverter};

use super::super::keys::tests::KEYBOARD;
use super::*;

#[derive(Debug, PartialEq)]
pub(in crate::wayland) enum Got {
    Moved(f32, f32),
    Button(u32, bool),
    Scrolled(i32, i32),
    Key(u32, bool),
    Text(String),
}

/// Position, size and scale of a screen.
pub(in crate::wayland) type Screen = (u32, u32, u32, u32, f32);

/// How the other side behaves.
#[derive(Clone, Copy)]
pub(in crate::wayland) struct System {
    pub(in crate::wayland) text: bool,
    /// The user holds control.
    pub(in crate::wayland) control_held: bool,
    /// It has a pointer device for each screen.
    pub(in crate::wayland) mouse_per_screen: bool,
    /// It pauses its keyboard for a moment after this many inputs.
    pub(in crate::wayland) pause_after: usize,
    /// It ends after this many inputs.
    pub(in crate::wayland) until: usize,
    /// It takes nothing any more after this many inputs, but keeps the connection.
    pub(in crate::wayland) hangs_after: usize,
    /// What the right screen is after the first input, the second and so on: each time the system replaces its pointer
    /// device. With an empty one the screen is gone.
    pub(in crate::wayland) then: &'static [&'static [Screen]],
}

impl Default for System {
    fn default() -> Self {
        Self {
            text: true,
            control_held: false,
            mouse_per_screen: false,
            pause_after: usize::MAX,
            until: usize::MAX,
            hangs_after: usize::MAX,
            then: &[],
        }
    }
}

const LEFT: Screen = (0, 0, 1000, 500, 2.0);
pub(in crate::wayland) const RIGHT: Screen = (1000, 0, 400, 300, 1.0);

fn add_mouse(seat: &reis::request::Seat, screens: &[(&str, Screen)]) -> reis::request::Device {
    let can = Can::PointerAbsolute | Can::Button | Can::Scroll;
    let kind = eis::device::DeviceType::Virtual;
    let mouse = seat.add_device(Some("mouse"), kind, can, |mouse| {
        for (name, (x, y, width, height, scale)) in screens {
            mouse.device().region_mapping_id(name);
            mouse.device().region(*x, *y, *width, *height, *scale);
        }
    });
    mouse.resumed();
    mouse
}

/// A system with two screens, the right one smaller.
fn serve(socket: UnixStream, system: System, got: &Sender<Got>) {
    let context = eis::Context::new(socket).unwrap();
    let mut greeter = EisHandshaker::new(&context, 1);
    context.flush().unwrap();
    let mut converter: Option<EisRequestConverter> = None;
    let mut keymap = tempfile::tempfile().unwrap();
    keymap.write_all(KEYBOARD.as_bytes()).unwrap();
    keymap.write_all(&[0]).unwrap();
    let mut count = 0;
    let mut keyboard_device = None;
    let mut mouse: Option<reis::request::Device> = None;
    while count < system.until {
        std::thread::sleep(Duration::from_millis(1));
        match context.read() {
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return,
            read => drop(read.unwrap()),
        }
        while let Some(PendingRequestResult::Request(request)) = context.pending_request() {
            let Some(converter) = &mut converter else {
                if let Some(greeting) = greeter.handle_request(request).unwrap() {
                    let new = EisRequestConverter::new(&context, greeting, 1);
                    let mut all = Can::PointerAbsolute | Can::Button | Can::Scroll | Can::Keyboard;
                    if system.text {
                        all |= Can::Text;
                    }
                    let _ = new.handle().add_seat(Some("default"), all);
                    converter = Some(new);
                }
                continue;
            };
            converter.handle_request(request).unwrap();
            while let Some(request) = converter.next_request() {
                let input = match request {
                    EisRequest::Bind(bind) => {
                        let kind = eis::device::DeviceType::Virtual;
                        if system.mouse_per_screen {
                            add_mouse(&bind.seat, &[("left", LEFT)]);
                            add_mouse(&bind.seat, &[("right", RIGHT)]);
                        } else {
                            let both = [("left", LEFT), ("right", RIGHT)];
                            mouse = Some(add_mouse(&bind.seat, &both));
                        }
                        let seat = &bind.seat;
                        let keyboard = Can::Keyboard.into();
                        let add = |keyboard: &reis::request::Device| {
                            let keys = keyboard.interface::<eis::Keyboard>().unwrap();
                            let size = KEYBOARD.len() as u32 + 1;
                            keys.keymap(eis::keyboard::KeymapType::Xkb, size, keymap.as_fd());
                        };
                        let keys = seat.add_device(Some("keys"), kind, keyboard, add);
                        keys.resumed();
                        if system.control_held {
                            let keyboard = keys.interface::<eis::Keyboard>().unwrap();
                            converter
                                .handle()
                                .with_next_serial(|serial| keyboard.modifiers(serial, 4, 0, 0, 0));
                        }
                        keyboard_device = Some(keys);
                        if system.text {
                            let text = Can::Text.into();
                            bind.seat
                                .add_device(Some("text"), kind, text, |_| {})
                                .resumed();
                        }
                        continue;
                    }
                    EisRequest::PointerMotionAbsolute(to) => {
                        Got::Moved(to.dx_absolute, to.dy_absolute)
                    }
                    EisRequest::Button(button) => Got::Button(
                        button.button,
                        button.state == eis::button::ButtonState::Press,
                    ),
                    EisRequest::ScrollDiscrete(by) => Got::Scrolled(by.discrete_dx, by.discrete_dy),
                    EisRequest::KeyboardKey(key) => {
                        Got::Key(key.key, key.state == eis::keyboard::KeyState::Press)
                    }
                    EisRequest::TextUtf8(text) => Got::Text(text.text),
                    EisRequest::Frame(frame) => {
                        let late = microseconds().checked_sub(frame.time);
                        assert!(late.is_some_and(|late| late < 60_000_000), "{late:?}");
                        continue;
                    }
                    _ => continue,
                };
                count += 1;
                got.send(input).unwrap();
                if count == system.hangs_after {
                    loop {
                        std::thread::park();
                    }
                }
                if let (Some(right), Some(old)) = (system.then.get(count - 1), &mut mouse) {
                    let right = right.iter().map(|right| ("right", *right));
                    let screens: Vec<_> = [("left", LEFT)].into_iter().chain(right).collect();
                    let new = add_mouse(old.seat(), &screens);
                    std::mem::replace(old, new).remove();
                }
                if count == system.pause_after {
                    let keys = keyboard_device.as_ref().unwrap();
                    keys.paused();
                    keys.resumed();
                }
            }
        }
        context.flush().unwrap();
    }
}

const ALL: Devices = Devices {
    pointer: true,
    keyboard: true,
};

pub(in crate::wayland) async fn connect(system: System) -> (Direct, Receiver<Got>) {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let (send, got) = channel();
    std::thread::spawn(move || serve(theirs, system, &send));
    let direct = Direct::open(ours.into(), ALL).await.unwrap();
    (direct, got)
}

/// Waits until the system has told that the user holds a modifier.
pub(in crate::wayland) async fn modifiers_told(direct: &mut Direct) {
    let told = async {
        while !direct.modified() {
            direct.next().await.unwrap();
        }
    };
    let told = tokio::time::timeout(Duration::from_secs(5), told).await;
    told.expect("the modifiers");
}

pub(in crate::wayland) fn screen(name: Option<&str>, position: Option<(i32, i32)>) -> Place {
    Place {
        name: name.map(Into::into),
        position,
        only: false,
    }
}

async fn send(direct: &mut Direct, input: Input) -> Result<(), Error> {
    tokio::time::timeout(Duration::from_secs(5), direct.input(input))
        .await
        .expect("an answer")
        .expect("a connection")
}

#[tokio::test]
async fn everything_arrives_in_its_order() {
    let (mut direct, got) = connect(System::default()).await;
    assert_eq!(direct.devices(), ALL);
    let (x, y) = (0.5, 0.5);
    let to = screen(Some("right"), None);
    let by_position = screen(None, Some((0, 0)));
    for input in [
        Input::Move { to, x, y },
        Input::Move {
            to: by_position,
            x,
            y,
        },
        Input::Button(Button::Left, Press::Down),
        Input::Button(Button::Left, Press::Up),
        Input::Scroll { right: 2, down: -3 },
        Input::Key(Key::Control, Press::Down),
        Input::Key(Key::Character('s'), Press::Down),
        Input::Key(Key::Character('s'), Press::Up),
        Input::Key(Key::Control, Press::Up),
        Input::Text("Grüße, я 😀".into()),
        Input::Text("und mehr".into()),
    ] {
        send(&mut direct, input).await.unwrap();
    }
    // Each input was answered, so all of them must be there by now.
    let got: Vec<Got> = got.try_iter().collect();
    let expected = [
        Got::Moved(1200.0, 150.0),
        Got::Moved(500.0, 250.0),
        Got::Button(0x110, true),
        Got::Button(0x110, false),
        Got::Scrolled(240, -360),
        Got::Key(29, true),
        Got::Key(31, true),
        Got::Key(31, false),
        Got::Key(29, false),
        Got::Text("Grüße, я 😀".into()),
        Got::Text("und mehr".into()),
    ];
    assert_eq!(got, expected);
}

#[tokio::test]
async fn what_cannot_be_done_is_said_and_the_connection_goes_on() {
    let (mut direct, got) = connect(System::default()).await;
    let to = screen(Some("unknown"), None);
    let nowhere = Input::Move { to, x: 0.5, y: 0.5 };
    assert!(send(&mut direct, nowhere).await.is_err());
    let no_key = Input::Key(Key::Character('я'), Press::Down);
    assert!(send(&mut direct, no_key).await.is_err());
    send(&mut direct, Input::Text("on".into())).await.unwrap();
    assert_eq!(got.try_iter().collect::<Vec<_>>(), [Got::Text("on".into())]);
}

#[tokio::test]
async fn a_system_that_takes_no_text_gets_the_keys_that_write_it() {
    let system = System {
        text: false,
        ..System::default()
    };
    let (mut direct, got) = connect(system).await;
    assert_eq!(direct.devices(), ALL);
    for text in ["qя", "sя"] {
        let (tell, _parts) = oneshot::channel();
        let (split, whole) = (text.into(), text.into());
        for input in [Input::Split { text: split, tell }, Input::Text(whole)] {
            let refused = send(&mut direct, input).await;
            let invalid = matches!(refused, Err(Error::InvalidStep { .. }));
            assert!(invalid, "{refused:?}");
        }
    }
    let (tell, parts) = oneshot::channel();
    let text = "ys".into();
    let fits = send(&mut direct, Input::Split { text, tell }).await;
    assert_eq!((fits, parts.await), (Ok(()), Ok(vec!["ys".into()])));
    assert_eq!(got.try_iter().count(), 0, "nothing is half written");
    send(&mut direct, Input::Text("ys".into())).await.unwrap();
    let expected = [
        Got::Key(21, true),
        Got::Key(21, false),
        Got::Key(31, true),
        Got::Key(31, false),
    ];
    assert_eq!(got.try_iter().collect::<Vec<_>>(), expected);
}

#[tokio::test]
async fn the_end_of_the_connection_is_noticed() {
    let system = System {
        until: 1,
        ..System::default()
    };
    let (mut direct, _got) = connect(system).await;
    let mut ended = false;
    for _ in 0..2 {
        let input = direct.input(Input::Text("last".into()));
        let result = tokio::time::timeout(Duration::from_secs(5), input).await;
        ended |= result.expect("no hanging").is_err();
    }
    assert!(ended);
}

/// Else the next session would get an access whose way in is blocked.
#[tokio::test]
async fn a_system_that_does_not_answer_loses_the_connection() {
    let system = System {
        hangs_after: 1,
        ..System::default()
    };
    let (mut direct, got) = connect(system).await;
    tokio::time::pause();
    let input = direct.input(Input::Text("lost".into()));
    let result = tokio::time::timeout(2 * TAKEN, input).await;
    assert!(result.expect("an end").is_err());
    drop(got);
}

#[tokio::test]
async fn each_screen_can_have_a_device_of_its_own() {
    let system = System {
        mouse_per_screen: true,
        ..System::default()
    };
    let (mut direct, got) = connect(system).await;
    for (name, position) in [
        (Some("left"), None),
        (Some("right"), None),
        (None, Some((0, 0))),
    ] {
        let to = screen(name, position);
        let input = Input::Move { to, x: 0.5, y: 0.5 };
        send(&mut direct, input).await.unwrap();
    }
    // The only screen the user shared, but the system tells of two: which one it is remains open.
    let to = Place {
        only: true,
        ..screen(None, None)
    };
    let guess = Input::Move { to, x: 0.5, y: 0.5 };
    assert!(send(&mut direct, guess).await.is_err());
    let left = || Got::Moved(500.0, 250.0);
    let expected = [left(), Got::Moved(1200.0, 150.0), left()];
    assert_eq!(got.try_iter().collect::<Vec<_>>(), expected);
}

#[tokio::test]
async fn what_the_system_let_go_of_is_said_once_and_not_released_again() {
    let system = System {
        pause_after: 1,
        ..System::default()
    };
    let (mut direct, got) = connect(system).await;
    let control = |press| Input::Key(Key::Control, press);
    send(&mut direct, control(Press::Down)).await.unwrap();
    paused(&mut direct).await;
    assert!(send(&mut direct, control(Press::Up)).await.is_err());
    assert_eq!(send(&mut direct, control(Press::Up)).await, Ok(()));
    assert_eq!(send(&mut direct, control(Press::Down)).await, Ok(()));
    let expected = [Got::Key(29, true), Got::Key(29, true)];
    assert_eq!(got.try_iter().collect::<Vec<_>>(), expected);
}

/// Without its control, the shortcut would write an s.
#[tokio::test]
async fn nothing_follows_on_what_the_system_let_go_of() {
    let system = System {
        pause_after: 1,
        ..System::default()
    };
    let (mut direct, got) = connect(system).await;
    let control = |press| Input::Key(Key::Control, press);
    let letter = |press| Input::Key(Key::Character('s'), press);
    send(&mut direct, control(Press::Down)).await.unwrap();
    paused(&mut direct).await;
    assert!(send(&mut direct, letter(Press::Down)).await.is_err());
    // What the session does then does not count as a failure of its own.
    for release in [letter(Press::Up), control(Press::Up)] {
        assert_eq!(send(&mut direct, release).await, Ok(()));
    }
    assert_eq!(got.try_iter().collect::<Vec<_>>(), [Got::Key(29, true)]);
}

/// Waits until the system has paused the keyboard and started it again.
async fn paused(direct: &mut Direct) {
    let lost = async {
        while direct.down.iter().all(|down| down.device.is_some())
            || !direct.offers::<ei::Keyboard>()
        {
            direct.next().await.unwrap();
        }
    };
    let lost = tokio::time::timeout(Duration::from_secs(5), lost).await;
    lost.expect("the pause");
}
