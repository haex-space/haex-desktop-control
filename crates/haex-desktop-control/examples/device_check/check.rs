use std::num::NonZeroU32;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use haex_desktop_control::{
    AccessOptions, Button, Event, Key, Look, LookResult, Picture, PictureId, Point, Session,
    SessionOptions, Step, Stopper, system,
};
use softbuffer::{Context, Surface};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy, OwnedDisplayHandle};
use winit::keyboard::{Key as WindowKey, ModifiersState, NamedKey};
use winit::window::{Fullscreen, Window, WindowId};

type Failure = Box<dyn std::error::Error>;

const GREY: u32 = 0x1e_1e_24;
const GREEN: u32 = 0x10_60_30;
const BLUE: u32 = 0x10_30_80;
const MARKS: [u32; 5] = [0xff_00_ff, 0x00_ff_ff, 0xff_80_00, 0x00_ff_00, 0x40_00_ff];
/// Half the side of a mark.
const HALF: u32 = 20;
#[cfg(not(windows))]
const TEXT: &str = "Grüße, ß € {[()]} Łódź я 😀 The End.";
/// Without the emoji: this window's toolkit loses it on Windows, where other programs get it.
#[cfg(windows)]
const TEXT: &str = "Grüße, ß € {[()]} Łódź я The End.";

/// What every German keyboard writes, and an American one but for the umlauts: some systems take only what has a key.
const WITH_UMLAUTS: &str = "Grüße, ÄÖÜ {[()]} a^b `c` ~/x é The End.";
const PLAIN: &str = "Hello, {[()]} a^b `c` ~/x 'd' \"e\" The End.";

/// Asks for the parts that type a lot. They are refused on a real desktop: such a test once brought one down.
const STRESS: &str = "--stress-in-a-virtual-machine";

#[cfg(windows)]
fn in_a_virtual_machine() -> bool {
    let maker = std::process::Command::new("reg")
        .args(["query", r"HKLM\HARDWARE\DESCRIPTION\System\BIOS", "/v"])
        .arg("SystemManufacturer")
        .output();
    maker.is_ok_and(|maker| String::from_utf8_lossy(&maker.stdout).contains("QEMU"))
}

#[cfg(target_os = "macos")]
fn in_a_virtual_machine() -> bool {
    let told = std::process::Command::new("sysctl")
        .args(["-n", "kern.hv_vmm_present"])
        .output();
    told.is_ok_and(|told| told.stdout.trim_ascii() == b"1")
}

#[cfg(target_os = "linux")]
fn in_a_virtual_machine() -> bool {
    std::process::Command::new("systemd-detect-virt")
        .args(["--vm", "--quiet"])
        .status()
        .is_ok_and(|status| status.success())
}

/// What reached the window.
#[derive(Default)]
struct Seen {
    size: (u32, u32),
    focused: bool,
    /// Stops the session when another window gets the focus or this one closes.
    stopper: Option<Stopper>,
    pointer: (f64, f64),
    clicks: Vec<(MouseButton, f64, f64)>,
    releases: Vec<(f64, f64)>,
    wheel: (f64, f64),
    text: String,
    held: ModifiersState,
    /// Every key that went down, with what was held then.
    keys: Vec<(ModifiersState, WindowKey)>,
    last_key: Option<Instant>,
    first_move: Option<Instant>,
}

impl Seen {
    /// From now on this session stops with the focus, and at once if it is gone already.
    fn guard(&mut self, session: &Session) {
        self.stopper = Some(session.stopper());
        if !self.focused {
            self.stop();
        }
    }

    fn stop(&self) {
        if let Some(stopper) = &self.stopper {
            stopper.stop();
        }
    }
}

type Shared = Arc<Mutex<Seen>>;

fn lock(seen: &Shared) -> MutexGuard<'_, Seen> {
    seen.lock().unwrap_or_else(PoisonError::into_inner)
}

enum Order {
    Colour(u32),
    End,
}

type Shown = (Arc<Window>, Surface<OwnedDisplayHandle, Arc<Window>>);

struct App {
    seen: Shared,
    colour: u32,
    window: Option<Shown>,
    begin: Option<std::sync::mpsc::Sender<()>>,
}

fn marks((width, height): (u32, u32)) -> [(u32, u32); 5] {
    [
        (40, 40),
        (width - 41, 40),
        (width / 2 + 7, height / 2 + 3),
        (40, height - 41),
        (width - 41, height - 41),
    ]
}

impl App {
    fn paint(&mut self) -> Result<(), Failure> {
        let Some((window, surface)) = &mut self.window else {
            return Ok(());
        };
        let size = window.inner_size();
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return Ok(());
        };
        lock(&self.seen).size = (size.width, size.height);
        surface.resize(width, height)?;
        let mut buffer = surface.buffer_mut()?;
        buffer.fill(self.colour);
        for ((x, y), colour) in marks((size.width, size.height)).into_iter().zip(MARKS) {
            for row in y - HALF..y + HALF {
                let start = (row * size.width + x - HALF) as usize;
                buffer[start..start + 2 * HALF as usize].fill(colour);
            }
        }
        buffer.present()?;
        Ok(())
    }
}

impl ApplicationHandler<Order> for App {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        let options = Window::default_attributes()
            .with_title("haex-desktop-control: device check")
            .with_fullscreen(Some(Fullscreen::Borderless(None)));
        let window = Arc::new(events.create_window(options).expect("a window"));
        let context = Context::new(events.owned_display_handle()).expect("a display");
        let surface = Surface::new(&context, window.clone()).expect("a surface");
        window.request_redraw();
        self.window = Some((window, surface));
    }

    fn user_event(&mut self, events: &ActiveEventLoop, order: Order) {
        match order {
            Order::Colour(colour) => self.colour = colour,
            Order::End => events.exit(),
        }
        if let Some((window, _)) = &self.window {
            window.request_redraw();
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let now = Instant::now();
        let mut seen = lock(&self.seen);
        match event {
            WindowEvent::RedrawRequested => {
                drop(seen);
                self.paint().expect("the window can be painted");
                if let Some(begin) = self.begin.take() {
                    let _ = begin.send(());
                }
            }
            WindowEvent::CloseRequested => {
                seen.stop();
                events.exit();
            }
            WindowEvent::Focused(focused) => {
                seen.focused = focused;
                if !focused {
                    seen.stop();
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                seen.pointer = (position.x, position.y);
                seen.first_move.get_or_insert(now);
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let (x, y) = seen.pointer;
                match state {
                    ElementState::Pressed => seen.clicks.push((button, x, y)),
                    ElementState::Released => seen.releases.push((x, y)),
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (f64::from(x), f64::from(y)),
                    MouseScrollDelta::PixelDelta(by) => (by.x, by.y),
                };
                seen.wheel.0 += x;
                seen.wheel.1 += y;
            }
            WindowEvent::ModifiersChanged(held) => seen.held = held.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                if event.logical_key == WindowKey::Named(NamedKey::Escape) {
                    seen.stop();
                    events.exit();
                }
                seen.last_key = Some(now);
                if event.state == ElementState::Pressed && !event.repeat {
                    let held = seen.held;
                    seen.keys.push((held, event.logical_key.clone()));
                    seen.text
                        .push_str(event.text.as_deref().unwrap_or_default());
                }
            }
            _ => {}
        }
    }
}

pub fn main() -> Result<(), Failure> {
    let stress = std::env::args().any(|argument| argument == STRESS);
    if stress && !in_a_virtual_machine() {
        return Err("the stress test runs only in a virtual machine".into());
    }
    let events = EventLoop::<Order>::with_user_event().build()?;
    let window = events.create_proxy();
    let seen = Shared::default();
    let (begin, begun) = std::sync::mpsc::channel();
    let agent = std::thread::spawn({
        let seen = seen.clone();
        move || {
            if begun.recv().is_err() {
                return true;
            }
            let runtime = tokio::runtime::Runtime::new().expect("a runtime");
            let done = runtime.block_on(check(&seen, &window, stress));
            if let Err(error) = &done {
                println!("ended early: {error}");
            }
            let _ = window.send_event(Order::End);
            done.is_ok()
        }
    });
    let mut app = App {
        seen,
        colour: GREY,
        window: None,
        begin: Some(begin),
    };
    events.run_app(&mut app)?;
    // Without this the agent would go on in other windows after an escape.
    if !agent.is_finished() {
        std::thread::sleep(Duration::from_millis(500));
        if !agent.is_finished() {
            println!("ended by the user");
            std::process::exit(1);
        }
    }
    if agent.join().unwrap_or(false) {
        Ok(())
    } else {
        Err("the check did not get to its end".into())
    }
}

async fn pause(millis: u64) {
    tokio::time::sleep(Duration::from_millis(millis)).await;
}

async fn picture(session: &Session, screen: usize) -> Result<Picture, Failure> {
    let look = Look {
        screen: session.screens().get(screen).map(|screen| screen.id),
        always: true,
        ..Look::default()
    };
    match session.look(look).await? {
        LookResult::Picture(picture) => Ok(picture),
        LookResult::Unchanged(_) => Err("asked for a picture, got none".into()),
    }
}

/// The middle of the mark with this colour.
fn find(picture: &Picture, colour: u32) -> Option<Point> {
    let [_, red, green, blue] = colour.to_be_bytes();
    let hits = picture.rgba.chunks(4).enumerate().filter(|(_, pixel)| {
        let wanted = [red, green, blue];
        pixel
            .iter()
            .zip(wanted)
            .all(|(is, wanted)| is.abs_diff(wanted) < 12)
    });
    let (mut count, mut x, mut y) = (0u64, 0u64, 0u64);
    for (index, _) in hits {
        count += 1;
        x += index as u64 % u64::from(picture.width);
        y += index as u64 / u64::from(picture.width);
    }
    (count > 400).then(|| Point {
        x: (x / count) as u32,
        y: (y / count) as u32,
    })
}

fn click(at: Point, button: Button, count: u8) -> Step {
    Step::Click { at, button, count }
}

/// Nothing may be done while another window has the focus.
async fn act(
    seen: &Shared,
    session: &Session,
    steps: &[Step],
    picture: Option<PictureId>,
) -> Result<(), Failure> {
    if !lock(seen).focused {
        return Err("the test window lost the focus".into());
    }
    match session.run(steps, picture).await.failed {
        Some(failed) => Err(format!("step {}: {}", failed.step, failed.error).into()),
        None => Ok(()),
    }
}

async fn check(seen: &Shared, window: &EventLoopProxy<Order>, stress: bool) -> Result<(), Failure> {
    let backend = system()?;
    println!("abilities: {:?}", backend.abilities().await);
    let access = backend.access(AccessOptions::default()).await?;
    println!("restore token: {}", access.restore_token().is_some());
    let session = Session::start(access, SessionOptions::default()).await?;
    println!("screens: {:?}", session.screens());
    // The window gets the focus back from the system's dialog.
    pause(700).await;
    lock(seen).guard(&session);

    let mut shown = None;
    for screen in 0..session.screens().len() {
        let picture = picture(&session, screen).await?;
        if find(&picture, MARKS[0]).is_some() {
            shown = Some((screen, picture));
            // Only the last picture counts.
            break;
        }
    }
    let (screen, first) = shown.ok_or("the window is on none of the shared screens")?;
    let points: Vec<Point> = MARKS
        .iter()
        .filter_map(|colour| find(&first, *colour))
        .collect();
    if points.len() != MARKS.len() {
        return Err(format!("only {} of {} marks found", points.len(), MARKS.len()).into());
    }
    let many = if stress { 500 } else { 100 };
    clicks(seen, &session, first.id, &points, many).await?;
    pointer_in_picture(seen, &session, screen, points[2]).await?;
    // Only the last picture counts.
    let last = picture(&session, screen).await?;
    others(seen, &session, last.id, &points).await?;
    text(seen, &session).await?;
    shortcut(seen, &session).await?;
    let session = if stress {
        long_text(seen, &session).await?;
        stops(seen, session).await?
    } else {
        session
    };
    user(seen, window, &session, screen).await?;
    session.end().await;
    Ok(())
}

async fn clicks(
    seen: &Shared,
    session: &Session,
    picture: PictureId,
    points: &[Point],
    many: usize,
) -> Result<(), Failure> {
    let wanted = marks(lock(seen).size);
    let (mut exact, mut worst, mut wrong) = (0, 0.0_f64, 0);
    let mut slowest = Duration::ZERO;
    let all = lock(seen).clicks.len();
    let begun = Instant::now();
    for index in 0..many {
        let mark = index * 2 % points.len();
        let before = lock(seen).clicks.len();
        act(
            seen,
            session,
            &[click(points[mark], Button::Left, 1)],
            Some(picture),
        )
        .await?;
        // A window that is busy gets it later; that is told, but it is not lost.
        let sent = Instant::now();
        while lock(seen).clicks.len() == before && sent.elapsed() < Duration::from_secs(2) {
            pause(5).await;
        }
        slowest = slowest.max(sent.elapsed());
        // For one that should not come.
        pause(40).await;
        let seen = lock(seen);
        match seen.clicks[before..] {
            [(MouseButton::Left, x, y)] => {
                let off = (x - f64::from(wanted[mark].0)).abs();
                let off = off.max((y - f64::from(wanted[mark].1)).abs());
                worst = worst.max(off);
                exact += usize::from(off <= 3.0);
            }
            _ => {
                wrong += 1;
                println!("click {index}: the window got {:?}", &seen.clicks[before..]);
            }
        }
    }
    let each = begun.elapsed() / many as u32;
    println!(
        "{many} clicks: {exact} on the mark, {wrong} not exactly once, {worst:.1} px off at most, {each:?} each"
    );
    println!(
        "the window got {} of them, the slowest {slowest:?} after the step",
        lock(seen).clicks.len() - all
    );
    Ok(())
}

/// The pointer must not be in the picture: under it every place would look changed.
async fn pointer_in_picture(
    seen: &Shared,
    session: &Session,
    screen: usize,
    mark: Point,
) -> Result<(), Failure> {
    let there = picture(session, screen).await?;
    act(seen, session, &[Step::Move { to: mark }], Some(there.id)).await?;
    for wait in [0, 50, 300] {
        pause(wait).await;
        let picture = picture(session, screen).await?;
        let around = |at: u32| at - HALF / 2..at + HALF / 2;
        let [_, red, green, blue] = MARKS[2].to_be_bytes();
        let others = around(mark.y)
            .flat_map(|y| around(mark.x).map(move |x| ((y * picture.width + x) * 4) as usize))
            .filter(|start| {
                let pixel = &picture.rgba[*start..start + 3];
                let differs = |(is, wanted): (&u8, u8)| is.abs_diff(wanted) > 12;
                pixel.iter().zip([red, green, blue]).any(differs)
            })
            .count();
        println!("under the pointer, {wait} ms later: {others} of 400 pixels are not the window's");
    }
    Ok(())
}

async fn others(
    seen: &Shared,
    session: &Session,
    picture: PictureId,
    points: &[Point],
) -> Result<(), Failure> {
    let before = lock(seen).clicks.len();
    let steps = [
        click(points[2], Button::Right, 1),
        click(points[2], Button::Left, 2),
        Step::Drag {
            from: points[0],
            to: points[4],
        },
    ];
    act(seen, session, &steps, Some(picture)).await?;
    pause(200).await;
    {
        let seen = lock(seen);
        let buttons: Vec<_> = seen.clicks[before..].iter().map(|click| click.0).collect();
        println!(
            "right, double, drag: {buttons:?}, drag ended at {:?}",
            seen.releases.last()
        );
    }
    let (right, down) = (2, 3);
    let at = points[2];
    act(
        seen,
        session,
        &[Step::Scroll { at, right, down }],
        Some(picture),
    )
    .await?;
    pause(200).await;
    println!(
        "scrolled 2 right and 3 down: the window got {:?}",
        lock(seen).wheel
    );
    Ok(())
}

async fn text(seen: &Shared, session: &Session) -> Result<(), Failure> {
    for wanted in [TEXT, WITH_UMLAUTS, PLAIN] {
        lock(seen).text.clear();
        let text = wanted.into();
        let begun = Instant::now();
        let done = act(seen, session, &[Step::Type { text }], None).await;
        let took = begun.elapsed();
        pause(500).await;
        let got = lock(seen).text.clone();
        match done {
            Ok(()) => {
                println!("text complete: {}, {took:?}, got {got:?}", got == wanted);
                return Ok(());
            }
            // Nothing may be written of a text that does not go as a whole.
            Err(error) if got.is_empty() => println!("text refused: {error}"),
            Err(error) => return Err(format!("half a text, {got:?}: {error}").into()),
        }
    }
    Err("no text can be written".into())
}

/// The window does nothing with it.
async fn shortcut(seen: &Shared, session: &Session) -> Result<(), Failure> {
    let (with, held) = if cfg!(target_os = "macos") {
        (Key::Super, ModifiersState::SUPER)
    } else {
        (Key::Control, ModifiersState::CONTROL)
    };
    lock(seen).keys.clear();
    let step = Step::Keys {
        keys: vec![with, Key::Character('a')],
    };
    act(seen, session, &[step], None).await?;
    pause(300).await;
    let got = std::mem::take(&mut lock(seen).keys);
    let wanted = (held, WindowKey::Character("a".into()));
    println!("shortcut: {}, got {got:?}", got.contains(&wanted));
    Ok(())
}

async fn long_text(seen: &Shared, session: &Session) -> Result<(), Failure> {
    lock(seen).text.clear();
    let long = "abcdefghij".repeat(100);
    act(seen, session, &[Step::Type { text: long.clone() }], None).await?;
    pause(1000).await;
    let got = lock(seen).text.clone();
    println!(
        "1000 characters: {} arrived, in order: {}",
        got.len(),
        got == long
    );
    lock(seen).text.clear();
    // The most a series may type.
    let longest = "abcdefghij".repeat(1500);
    let text = longest.clone();
    act(seen, session, &[Step::Type { text }], None).await?;
    pause(1000).await;
    let got = lock(seen).text.clone();
    println!(
        "15000 characters: {} arrived, in order: {}",
        got.len(),
        got == longest
    );
    Ok(())
}

async fn stops(seen: &Shared, mut session: Session) -> Result<Session, Failure> {
    let mut late = Vec::new();
    for round in 0..100 {
        let text = [Step::Type {
            text: "x".repeat(2000),
        }];
        let stopper = session.stopper();
        let stop = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20 + round % 30));
            stopper.stop();
            Instant::now()
        });
        if !lock(seen).focused {
            return Err("the test window lost the focus".into());
        }
        let report = session.run(&text, None).await;
        let stopped = stop.join().map_err(|_| "the stop failed")?;
        if report.failed.is_none() {
            return Err("the text ended before the stop".into());
        }
        pause(100).await;
        let last = lock(seen).last_key;
        late.push(last.map_or(Duration::ZERO, |last| {
            last.saturating_duration_since(stopped)
        }));
        let access = session.end().await.ok_or("the access did not come back")?;
        session = Session::start(access, SessionOptions::default()).await?;
        lock(seen).guard(&session);
    }
    late.sort();
    println!(
        "100 stops: the last key came {:?} later in the middle, {:?} at most",
        late[50], late[99]
    );
    Ok(session)
}

async fn user(
    seen: &Shared,
    window: &EventLoopProxy<Order>,
    session: &Session,
    screen: usize,
) -> Result<(), Failure> {
    let colour = |colour| {
        window
            .send_event(Order::Colour(colour))
            .map_err(|_| "no window")
    };
    let mut events = session.events();
    pause(500).await;
    let still = events.try_recv();
    println!("wrongly taken for the user until here: {}", still.is_ok());

    colour(GREEN)?;
    lock(seen).first_move = None;
    let noticed = tokio::time::timeout(Duration::from_secs(20), events.recv()).await;
    let noticed = noticed.map(|event| (event, Instant::now()));
    pause(100).await;
    let moved = lock(seen).first_move;
    match (noticed, moved) {
        (Ok((Ok(Event::UserMoved), at)), Some(moved)) => {
            println!(
                "the user at rest: noticed {:?} after the window",
                at.saturating_duration_since(moved)
            );
        }
        other => println!("the user at rest: {other:?}"),
    }

    colour(GREY)?;
    pause(2500).await;
    for round in 1..=3 {
        session.resume()?;
        while events.try_recv().is_ok() {}
        colour(BLUE)?;
        pause(200).await;
        let picture = picture(session, screen).await?;
        let (width, height) = (f64::from(picture.width), f64::from(picture.height));
        let circle: Vec<Step> = (0..400)
            .map(|index| {
                let (sin, cos) = (f64::from(index) / 12.0).sin_cos();
                Step::Move {
                    to: Point {
                        x: (width * (0.5 + 0.2 * cos)) as u32,
                        y: (height * (0.5 + 0.2 * sin)) as u32,
                    },
                }
            })
            .collect();
        println!("blue {round}");
        let begun = Instant::now();
        let report = session.run(&circle, Some(picture.id)).await;
        let error = report.failed.map(|failed| failed.error.code());
        println!(
            "the user against the agent {round}: {error:?} after {} moves, {:?}",
            report.done,
            begun.elapsed()
        );
        colour(GREY)?;
        pause(2000).await;
    }
    session.resume()?;
    let undo = [Step::Keys {
        keys: vec![Key::Shift],
    }];
    act(seen, session, &undo, None).await
}
