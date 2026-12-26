//! Every call to macOS, each in a function that is safe to call. Nothing outside this file is unsafe.
#![allow(unsafe_code)]

mod elements;
mod layout;

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use block2::RcBlock;
use objc2::AnyThread;
use objc2_app_kit::NSEvent;
use objc2_core_foundation::*;
use objc2_core_graphics::*;
use objc2_foundation::{NSArray, NSError, NSFileManager, NSString};
use objc2_screen_capture_kit::*;
use tokio::sync::oneshot;

pub(super) use elements::Automation;
pub(super) use layout::Layout;

use super::watch::Watch;
use crate::backend::Press;
use crate::error::Error;
use crate::types::{Button, Key};

/// Written into every input of this library, so that its movements are told from those of the user and of other programs. The
/// upper half holds the number of a sign.
const MARK: i64 = 0x6861_6578;
/// The system takes so many units of a text at once.
const PIECE: usize = 20;
/// To a point. So the middle of a pixel stays itself where a point is one or two pixels.
pub(super) const UNITS: i32 = 4;
/// Lines for one notch of the wheel.
const NOTCH: i32 = 3;
/// How long the system may take for a picture.
const PICTURE: Duration = Duration::from_secs(5);

unsafe extern "C" {
    /// The crate does not have it. Gives a dictionary that belongs to the caller, or nothing without a desktop.
    fn CGSessionCopyCurrentDictionary() -> Option<NonNull<CFDictionary>>;
}

/// In points of all screens together, from the top left of the main one. A point is one or more pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Place {
    x: f64,
    y: f64,
}

impl Place {
    pub(super) fn units(self) -> (i32, i32) {
        let units = |points: f64| (points * f64::from(UNITS)).round() as i32;
        (units(self.x), units(self.y))
    }

    pub(super) fn from_units((x, y): (i32, i32)) -> Self {
        Self {
            x: f64::from(x) / f64::from(UNITS),
            y: f64::from(y) / f64::from(UNITS),
        }
    }

    pub(super) fn is_near(self, other: Self) -> bool {
        (self.x - other.x).abs() <= 3.0 && (self.y - other.y).abs() <= 3.0
    }
}

impl From<CGPoint> for Place {
    fn from(at: CGPoint) -> Self {
        Self { x: at.x, y: at.y }
    }
}

impl From<Place> for CGPoint {
    fn from(at: Place) -> Self {
        Self::new(at.x, at.y)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Monitor {
    pub(super) id: u32,
    left: f64,
    top: f64,
    /// Pixels in a point.
    scale: f64,
    pub(super) width: u32,
    pub(super) height: u32,
}

impl Monitor {
    /// The middle of a pixel.
    pub(super) fn place(&self, x: f64, y: f64) -> Place {
        Place {
            x: self.left + (x.floor() + 0.5) / self.scale,
            y: self.top + (y.floor() + 0.5) / self.scale,
        }
    }

    /// If it is on this screen.
    pub(super) fn pixel(&self, at: Place) -> Option<(f64, f64)> {
        let x = ((at.x - self.left) * self.scale).floor();
        let y = ((at.y - self.top) * self.scale).floor();
        let inside = |at: f64, size: u32| at >= 0.0 && at < f64::from(size);
        (inside(x, self.width) && inside(y, self.height)).then_some((x, y))
    }
}

/// The main one first.
pub(super) fn monitors() -> Result<Vec<Monitor>, Error> {
    let mut ids = [0; 32];
    let mut count = 0;
    // SAFETY: the array has as much room as is said.
    let answer = unsafe { CGGetActiveDisplayList(32, ids.as_mut_ptr(), &mut count) };
    if answer != CGError::Success || count == 0 {
        return Err(Error::system("macOS names no screen"));
    }
    let ids = ids.into_iter().take(count as usize);
    Ok(ids
        .map(|id| {
            let place = CGDisplayBounds(id);
            let mode = CGDisplayCopyDisplayMode(id);
            let pixels = CGDisplayMode::pixel_width(mode.as_deref()) as f64;
            let points = CGDisplayMode::width(mode.as_deref()) as f64;
            let scale = if points > 0.0 && pixels > 0.0 {
                pixels / points
            } else {
                1.0
            };
            Monitor {
                id,
                left: place.origin.x,
                top: place.origin.y,
                scale,
                width: (place.size.width * scale).round() as u32,
                height: (place.size.height * scale).round() as u32,
            }
        })
        .collect())
}

/// Older ones have no way to take a single picture, and asking for it would end the program.
pub(super) fn is_new_enough() -> bool {
    objc2::available!(macos = 14.0)
}

/// Asks the user if they did not decide yet.
pub(super) fn may_see() -> bool {
    CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess()
}

/// Asks the user if they did not decide yet.
pub(super) fn may_operate() -> bool {
    CGPreflightPostEventAccess() || CGRequestPostEventAccess()
}

fn session() -> Option<CFRetained<CFDictionary<CFString, CFType>>> {
    // SAFETY: what comes back belongs to the caller, and its keys are texts.
    unsafe {
        let session = CFRetained::from_raw(CGSessionCopyCurrentDictionary()?);
        Some(CFRetained::cast_unchecked(session))
    }
}

/// Whether this program runs where a user sees windows, and not as a service.
pub(super) fn has_desktop() -> bool {
    session().is_some()
}

/// Whether the screen is locked or shows another user. What the system does not tell counts as locked.
pub(super) fn is_locked() -> bool {
    let Some(session) = session() else {
        return true;
    };
    let is = |name| {
        let value = session.get(&CFString::from_static_str(name));
        value.is_some_and(|value| {
            value
                .downcast_ref::<CFBoolean>()
                .is_some_and(CFBoolean::value)
        })
    };
    // The first one is there only while it is locked.
    is("CGSSessionScreenIsLocked") || !is("kCGSSessionOnConsoleKey")
}

type Pixels = Result<Vec<u8>, Error>;

/// What a screen shows, without the pointer, as red, green, blue and alpha.
pub(super) async fn pixels(monitor: &Monitor) -> Pixels {
    let (tell, told) = oneshot::channel();
    ask_for_pixels(monitor.clone(), tell);
    tokio::time::timeout(PICTURE, told)
        .await
        .map_err(|_| Error::system("macOS gave no picture in time"))?
        .map_err(|_| Error::system("macOS gave no picture"))?
}

fn ask_for_pixels(monitor: Monitor, tell: oneshot::Sender<Pixels>) {
    // The system calls one of the blocks, on a thread of its own.
    let tell = Arc::new(Mutex::new(Some(tell)));
    let answer = move |pixels: Pixels| {
        let tell = tell.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(tell) = tell {
            let _ = tell.send(pixels);
        }
    };
    let found = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: the system gives one of both, valid for the time of the call.
            match unsafe { content.as_ref() } {
                Some(content) => shoot(content, monitor.clone(), answer.clone()),
                None => answer(Err(said(error))),
            }
        },
    );
    // SAFETY: the system keeps the block as long as it needs it.
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&found) };
}

fn shoot(content: &SCShareableContent, monitor: Monitor, answer: impl Fn(Pixels) + 'static) {
    // SAFETY: plain calls with objects of the right kind. The system keeps the block as long as it needs it.
    unsafe {
        let screens = content.displays();
        let Some(screen) = screens.iter().find(|one| one.displayID() == monitor.id) else {
            return answer(Err(Error::system("the screen is no longer there")));
        };
        let filter = SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            &screen,
            &NSArray::new(),
        );
        let wanted = SCStreamConfiguration::new();
        wanted.setWidth(monitor.width as usize);
        wanted.setHeight(monitor.height as usize);
        wanted.setShowsCursor(false);
        wanted.setColorSpaceName(kCGColorSpaceSRGB);
        let took = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
            answer(match image.as_ref() {
                Some(image) => read(image, &monitor),
                None => Err(said(error)),
            });
        });
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            &filter,
            &wanted,
            Some(&took),
        );
    }
}

fn read(image: &CGImage, monitor: &Monitor) -> Pixels {
    let image = Some(image);
    let (width, height) = (CGImage::width(image), CGImage::height(image));
    let row = CGImage::bytes_per_row(image);
    let provider = CGImage::data_provider(image);
    let data = CGDataProvider::data(provider.as_deref());
    let data = data.ok_or_else(|| Error::system("the picture is empty"))?;
    let fits = (width, height) == (monitor.width as usize, monitor.height as usize)
        && CGImage::bits_per_pixel(image) == 32
        && row >= width * 4
        && usize::try_from(data.length()).is_ok_and(|length| length >= row * height);
    if !fits {
        return Err(Error::system("macOS gave a picture of another kind"));
    }
    // SAFETY: the length was compared, and the data lives until the end of this function.
    let bytes = unsafe { std::slice::from_raw_parts(data.byte_ptr(), row * height) };
    let mut pixels = Vec::with_capacity(width * height * 4);
    for line in bytes.chunks_exact(row) {
        for [blue, green, red, _] in line[..width * 4].as_chunks::<4>().0 {
            pixels.extend([*red, *green, *blue, 255]);
        }
    }
    Ok(pixels)
}

fn said(error: *mut NSError) -> Error {
    // SAFETY: valid for the time of the call that gave it, or null.
    let error = unsafe { error.as_ref() };
    Error::system(error.map_or("no reason given".into(), |error| {
        error.localizedDescription().to_string()
    }))
}

/// Its own keys only, whatever the user holds down.
fn source() -> Option<CFRetained<CGEventSource>> {
    let source = CGEventSource::new(CGEventSourceStateID::Private);
    // Otherwise the system drops the mouse of the user for a moment after every input.
    CGEventSource::set_local_events_suppression_interval(source.as_deref(), 0.0);
    source
}

fn post(event: Option<CFRetained<CGEvent>>, sign: u32) -> Result<(), Error> {
    let event = event.ok_or_else(|| Error::system("macOS made no event"))?;
    let mark = MARK | i64::from(sign) << 32;
    CGEvent::set_integer_value_field(Some(&event), CGEventField::EventSourceUserData, mark);
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
    Ok(())
}

pub(super) fn pointer() -> Result<Place, Error> {
    let event = CGEvent::new(None).ok_or_else(|| Error::system("macOS made no event"))?;
    Ok(CGEvent::location(Some(&event)).into())
}

/// `held` is a button that is down: then it is another kind of movement.
pub(super) fn move_pointer(to: Place, held: Option<Button>) -> Result<(), Error> {
    let kind = match held {
        None => CGEventType::MouseMoved,
        Some(Button::Left) => CGEventType::LeftMouseDragged,
        Some(Button::Right) => CGEventType::RightMouseDragged,
        Some(Button::Middle) => CGEventType::OtherMouseDragged,
    };
    let button = number(held.unwrap_or(Button::Left));
    let event = CGEvent::new_mouse_event(source().as_deref(), kind, to.into(), button);
    post(event, 0)
}

fn number(button: Button) -> CGMouseButton {
    match button {
        Button::Left => CGMouseButton::Left,
        Button::Right => CGMouseButton::Right,
        Button::Middle => CGMouseButton::Center,
    }
}

/// `count` is 2 for the second click of a double click.
pub(super) fn button(button: Button, press: Press, at: Place, count: i64) -> Result<(), Error> {
    let kind = match (button, press) {
        (Button::Left, Press::Down) => CGEventType::LeftMouseDown,
        (Button::Left, Press::Up) => CGEventType::LeftMouseUp,
        (Button::Right, Press::Down) => CGEventType::RightMouseDown,
        (Button::Right, Press::Up) => CGEventType::RightMouseUp,
        (Button::Middle, Press::Down) => CGEventType::OtherMouseDown,
        (Button::Middle, Press::Up) => CGEventType::OtherMouseUp,
    };
    let event = CGEvent::new_mouse_event(source().as_deref(), kind, at.into(), number(button));
    let field = CGEventField::MouseEventClickState;
    CGEvent::set_integer_value_field(event.as_deref(), field, count);
    post(event, 0)
}

/// How long the second click of a double click may take.
pub(super) fn double_click() -> Duration {
    Duration::try_from_secs_f64(NSEvent::doubleClickInterval()).unwrap_or_default()
}

fn wheel(right: i32, down: i32) -> Option<CFRetained<CGEvent>> {
    // Positive numbers go up and to the left.
    let lines = |count: i32| count.saturating_mul(NOTCH).saturating_neg();
    CGEvent::new_scroll_wheel_event2(
        source().as_deref(),
        CGScrollEventUnit::Line,
        2,
        lines(down),
        lines(right),
        0,
    )
}

pub(super) fn scroll(right: i32, down: i32) -> Result<(), Error> {
    if (right, down) == (0, 0) {
        return Ok(());
    }
    post(wheel(right, down), 0)
}

/// A turn of the wheel by nothing, which no program notices. The tap tells when it is through.
pub(super) fn sign(number: u32) -> Result<(), Error> {
    post(wheel(0, 0), number)
}

/// Without line ends.
pub(super) fn text(text: &str) -> Result<(), Error> {
    let mut pieces: Vec<Vec<u16>> = vec![Vec::new()];
    for character in text.chars() {
        let mut room = [0; 2];
        let units = character.encode_utf16(&mut room);
        match pieces.last_mut() {
            Some(last) if last.len() + units.len() <= PIECE => last.extend_from_slice(units),
            _ => pieces.push(units.to_vec()),
        }
    }
    let source = source();
    for piece in pieces.iter().filter(|piece| !piece.is_empty()) {
        for down in [true, false] {
            let event = CGEvent::new_keyboard_event(source.as_deref(), 0, down);
            CGEvent::set_flags(event.as_deref(), CGEventFlags(0));
            // SAFETY: the units live as long as the call, and their number is right.
            unsafe {
                CGEvent::keyboard_set_unicode_string(
                    event.as_deref(),
                    piece.len() as _,
                    piece.as_ptr(),
                );
            }
            post(event, 0)?;
        }
    }
    Ok(())
}

/// `held` are the keys that are down with it.
pub(super) fn key(code: u16, press: Press, held: &[Key]) -> Result<(), Error> {
    let event = CGEvent::new_keyboard_event(source().as_deref(), code, press == Press::Down);
    // Arrows, for example, come with flags of their own.
    let mut flags = CGEvent::flags(event.as_deref());
    for (key, flag) in [
        (Key::Shift, CGEventFlags::MaskShift),
        (Key::Control, CGEventFlags::MaskControl),
        (Key::Alt, CGEventFlags::MaskAlternate),
        (Key::Super, CGEventFlags::MaskCommand),
    ] {
        flags.set(flag, held.contains(&key));
    }
    CGEvent::set_flags(event.as_deref(), flags);
    post(event, 0)
}

/// The name of a file as the Finder shows it.
pub(super) fn shown_name(path: &str) -> String {
    let path = NSString::from_str(path);
    let shown = NSFileManager::defaultManager().displayNameAtPath(&path);
    shown.to_string()
}

/// Hears the mouse, and can change nothing. It belongs to its thread.
pub(super) struct Ears {
    tap: CFRetained<CFMachPort>,
    /// What the tap calls gets a pointer to it.
    _watch: Arc<Watch>,
}

impl Ears {
    pub(super) fn open(watch: Arc<Watch>) -> Result<Self, Error> {
        let kinds = [
            CGEventType::MouseMoved,
            CGEventType::LeftMouseDragged,
            CGEventType::RightMouseDragged,
            CGEventType::OtherMouseDragged,
            CGEventType::ScrollWheel,
        ];
        let mask = kinds.iter().fold(0, |mask, kind| mask | 1 << kind.0);
        // SAFETY: the function fits the pointer it is given, which lives as long as the tap: see `drop`.
        let tap = unsafe {
            CGEvent::tap_create(
                CGEventTapLocation::SessionEventTap,
                CGEventTapPlacement::HeadInsertEventTap,
                CGEventTapOptions::ListenOnly,
                mask,
                Some(heard),
                Arc::as_ptr(&watch).cast_mut().cast(),
            )
        };
        let refused = || Error::system("macOS does not tell of the mouse");
        let ears = Self {
            tap: tap.ok_or_else(refused)?,
            _watch: watch,
        };
        let source = CFMachPort::new_run_loop_source(None, Some(&ears.tap), 0);
        let here = CFRunLoop::current().ok_or_else(refused)?;
        let source = source.ok_or_else(refused)?;
        // SAFETY: the name is a constant of the system.
        here.add_source(Some(&source), unsafe { kCFRunLoopDefaultMode });
        CGEvent::tap_enable(&ears.tap, true);
        Ok(ears)
    }

    /// On the thread that opened them.
    pub(super) fn listen(&self, time: Duration) {
        // SAFETY: the name is a constant of the system.
        let mode = unsafe { kCFRunLoopDefaultMode };
        CFRunLoop::run_in_mode(mode, time.as_secs_f64(), false);
    }

    /// The system switches a tap off that was slow, or that the user no longer allows. The first can be undone.
    pub(super) fn are_open(&self) -> bool {
        let open = CGEvent::tap_is_enabled(&self.tap);
        if !open {
            CGEvent::tap_enable(&self.tap, true);
        }
        open
    }
}

impl Drop for Ears {
    fn drop(&mut self) {
        // Calls nothing any more after this, and only this thread was ever called.
        self.tap.invalidate();
    }
}

unsafe extern "C-unwind" fn heard(
    _: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    watch: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: both live as long as the call.
    let (one, watch) = unsafe { (Some(event.as_ref()), &*watch.cast::<Watch>()) };
    let mark = CGEvent::integer_value_field(one, CGEventField::EventSourceUserData);
    let own = mark & 0xffff_ffff == MARK;
    match kind {
        CGEventType::MouseMoved
        | CGEventType::LeftMouseDragged
        | CGEventType::RightMouseDragged
        | CGEventType::OtherMouseDragged => {
            watch
                .told
                .moved(Place::from(CGEvent::location(one)).units(), own);
        }
        CGEventType::ScrollWheel if own => {
            let sender = CGEvent::integer_value_field(one, CGEventField::EventSourceUnixProcessID);
            let sign = u32::try_from(mark >> 32).ok().filter(|sign| *sign > 0);
            if let Some(sign) = sign
                && sender == i64::from(std::process::id())
            {
                watch.sees(sign);
            }
        }
        // Also when the tap is switched off, which `are_open` finds out.
        _ => {}
    }
    event.as_ptr()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pixel_and_its_place_belong_together() {
        for scale in [1.0, 2.0] {
            let monitor = Monitor {
                id: 1,
                left: -100.0,
                top: 50.0,
                scale,
                width: 200,
                height: 100,
            };
            for (x, y) in [(0.0, 0.0), (199.0, 99.0), (70.0, 31.0)] {
                let place = monitor.place(x, y);
                assert_eq!(monitor.pixel(place), Some((x, y)));
                // As the tap tells of it.
                let told = Place::from_units(place.units());
                assert_eq!(monitor.pixel(told), Some((x, y)));
            }
            let outside = Place { x: 500.0, y: 60.0 };
            assert_eq!(monitor.pixel(outside), None);
        }
    }
}
