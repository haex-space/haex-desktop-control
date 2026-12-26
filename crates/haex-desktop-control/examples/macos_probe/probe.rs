//! The probe itself. Everything runs on the main thread, as the system wants it for windows.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::mpsc;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::*;
use objc2_application_services::{AXError, AXIsProcessTrusted, AXUIElement};
use objc2_core_foundation::*;
use objc2_core_graphics::*;
use objc2_foundation::{NSArray, NSDate, NSDefaultRunLoopMode, NSError, NSString};
use objc2_screen_capture_kit::*;

/// Written into every input of the probe.
const MARK: i64 = 0x6861_6578;
/// A colour that nothing else on a desktop has, as red, green and blue.
const COLOUR: [f64; 3] = [1.0, 0.0, 0.5];
const TEXT: &str = "Grüße, größer € ñ 😀 fin";
const LEFT_BUTTON: i64 = 0;
/// In points. The Macs of GitHub are off by nothing.
const POINTER_TOLERANCE: f64 = 1.0;

type Done = Result<String, String>;

/// What the event tap heard: the kind, whether it had the mark, the process it came from and where.
#[derive(Debug, Clone, Copy)]
struct Heard {
    kind: CGEventType,
    own: bool,
    process: i64,
    at: CGPoint,
    when: Instant,
}

static HEARD: Mutex<Vec<Heard>> = Mutex::new(Vec::new());

fn heard() -> std::sync::MutexGuard<'static, Vec<Heard>> {
    HEARD.lock().unwrap_or_else(PoisonError::into_inner)
}

unsafe extern "C" {
    /// The crate does not have it. Gives a dictionary that belongs to the caller, or nothing without a desktop.
    fn CGSessionCopyCurrentDictionary() -> Option<NonNull<CFDictionary>>;
}

unsafe extern "C-unwind" fn listen(
    _: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    _: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: the system gives a valid event for the time of the call.
    let one = Some(unsafe { event.as_ref() });
    let field = |field| CGEvent::integer_value_field(one, field);
    heard().push(Heard {
        kind,
        own: field(CGEventField::EventSourceUserData) == MARK,
        process: field(CGEventField::EventSourceUnixProcessID),
        at: CGEvent::location(one),
        when: Instant::now(),
    });
    event.as_ptr()
}

struct Probe {
    app: Retained<NSApplication>,
    window: Retained<NSWindow>,
    label: Retained<NSTextField>,
    field: Retained<NSTextField>,
    check: Retained<NSButton>,
    source: Option<CFRetained<CGEventSource>>,
}

/// Shortcuts work through the menu of a program.
fn menu(mtm: MainThreadMarker) -> Retained<NSMenu> {
    let bar = NSMenu::new(mtm);
    // The first one always bears the name of the program.
    bar.addItem(&NSMenuItem::new(mtm));
    let edit = NSMenuItem::new(mtm);
    let entries = NSMenu::new(mtm);
    entries.setTitle(&NSString::from_str("Edit"));
    // SAFETY: every text field knows this message.
    unsafe {
        entries.addItemWithTitle_action_keyEquivalent(
            &NSString::from_str("Select All"),
            Some(sel!(selectAll:)),
            &NSString::from_str("a"),
        );
    }
    edit.setSubmenu(Some(&entries));
    bar.addItem(&edit);
    bar
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(width, height))
}

impl Probe {
    fn new(mtm: MainThreadMarker) -> Self {
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        app.finishLaunching();
        // SAFETY: the window is kept by this program, so closing must not free it as well.
        let window = unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(200.0, 200.0, 520.0, 300.0),
                NSWindowStyleMask::Titled,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setReleasedWhenClosed(false);
            window
        };
        window.setTitle(&NSString::from_str("haex desktop probe"));
        let [red, green, blue] = COLOUR;
        let colour = NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, 1.0);
        window.setBackgroundColor(Some(&colour));
        let label = NSTextField::labelWithString(&NSString::from_str("Please touch nothing"), mtm);
        label.setFrame(rect(20.0, 250.0, 480.0, 30.0));
        let field = NSTextField::textFieldWithString(&NSString::from_str(""), mtm);
        field.setFrame(rect(20.0, 200.0, 480.0, 28.0));
        // SAFETY: without a target there is nothing to call.
        let check = unsafe {
            NSButton::checkboxWithTitle_target_action(
                &NSString::from_str("Probe check box"),
                None,
                None,
                mtm,
            )
        };
        check.setFrame(rect(20.0, 160.0, 200.0, 24.0));
        let content = window.contentView().expect("a new window has a content");
        content.addSubview(&label);
        content.addSubview(&field);
        content.addSubview(&check);
        app.setMainMenu(Some(&menu(mtm)));
        window.center();
        window.makeKeyAndOrderFront(None);
        #[allow(deprecated)]
        // the newer way asks the program in front, which a terminal does not answer
        app.activateIgnoringOtherApps(true);
        let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState);
        // Otherwise the system drops the mouse of the user for a moment after every input.
        CGEventSource::set_local_events_suppression_interval(source.as_deref(), 0.0);
        Self {
            app,
            window,
            label,
            field,
            check,
            source,
        }
    }

    /// Lets the window work until the time is over or something is there.
    fn wait(&self, longest: Duration, there: impl Fn() -> bool) -> bool {
        let end = Instant::now() + longest;
        loop {
            // SAFETY: the name is a constant of the system.
            let mode = unsafe { NSDefaultRunLoopMode };
            let until = NSDate::dateWithTimeIntervalSinceNow(0.01);
            let event = self.app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&until),
                mode,
                true,
            );
            if let Some(event) = event {
                self.app.sendEvent(&event);
            }
            if there() {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
        }
    }

    fn pause(&self, time: Duration) {
        self.wait(time, || false);
    }

    /// Nothing is pressed or typed while another program is in front.
    fn is_front(&self) -> Result<(), String> {
        let own = i32::try_from(std::process::id()).unwrap_or(0);
        let front = NSWorkspace::sharedWorkspace().frontmostApplication();
        let front = front.map_or(0, |front| front.processIdentifier());
        if front == own && self.window.isKeyWindow() {
            Ok(())
        } else {
            Err(format!(
                "the window of the probe is not in front (key: {}), nothing was sent",
                self.window.isKeyWindow()
            ))
        }
    }

    /// The middle of a part of the window, counted from the top left of the main screen as input wants it.
    fn middle(&self, view: &NSView) -> CGPoint {
        let inside = view.convertRect_toView(view.bounds(), None);
        let on_screen = self.window.convertRectToScreen(inside);
        // AppKit counts from the bottom of the main screen.
        let height = CGDisplayBounds(CGMainDisplayID()).size.height;
        CGPoint::new(
            on_screen.origin.x + on_screen.size.width / 2.0,
            height - on_screen.origin.y - on_screen.size.height / 2.0,
        )
    }

    fn post(&self, event: Option<CFRetained<CGEvent>>, marked: bool) -> Result<(), String> {
        let event = event.ok_or("the system made no event")?;
        if marked {
            CGEvent::set_integer_value_field(Some(&event), CGEventField::EventSourceUserData, MARK);
        }
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
        Ok(())
    }

    /// Makes both before it sends one, so that nothing stays down, and looks directly before whether the window is in front.
    fn press(&self, make: impl Fn(bool) -> Option<CFRetained<CGEvent>>) -> Result<(), String> {
        let (down, up) = (make(true), make(false));
        if down.is_none() || up.is_none() {
            return Err("the system made no event".into());
        }
        self.is_front()?;
        self.post(down, true)?;
        self.post(up, true)
    }

    fn move_to(&self, at: CGPoint, marked: bool) -> Result<(), String> {
        self.is_front()?;
        self.post(self.mouse(CGEventType::MouseMoved, at), marked)
    }

    fn mouse(&self, kind: CGEventType, at: CGPoint) -> Option<CFRetained<CGEvent>> {
        let event = CGEvent::new_mouse_event(self.source.as_deref(), kind, at, CGMouseButton::Left);
        if let Some(event) = &event {
            let field = CGEventField::MouseEventButtonNumber;
            CGEvent::set_integer_value_field(Some(event), field, LEFT_BUTTON);
            if kind != CGEventType::MouseMoved {
                CGEvent::set_integer_value_field(
                    Some(event),
                    CGEventField::MouseEventClickState,
                    1,
                );
            }
        }
        event
    }

    fn where_is_the_pointer(&self) -> CGPoint {
        CGEvent::location(CGEvent::new(None).as_deref())
    }

    /// With the main screen in real pixels, but nothing on it except the window of the probe.
    fn picture(&self) -> Done {
        let begun = Instant::now();
        let (tell, told) = mpsc::channel();
        let took = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
            let _ = tell.send(read(image, error));
        });
        let (find, found) = mpsc::channel();
        let answer = RcBlock::new(
            move |content: *mut SCShareableContent, error: *mut NSError| {
                // SAFETY: the system gives one of both, valid for the time of the call.
                let content = unsafe { content.as_ref() };
                let _ = match content {
                    Some(content) => {
                        shoot(content, &took);
                        find.send(Ok(()))
                    }
                    None => find.send(Err(said(error))),
                };
            },
        );
        // SAFETY: the block lives until this function ends, and the system keeps it as long as it needs.
        unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&answer) };
        let content = self.receive(&found)?;
        content?;
        let look = self.receive(&told)??;
        let [red, green, blue] = COLOUR.map(|part| (part * 255.0) as u8);
        let what = format!(
            "{} x {} pixels, {} of them in the colour of the window, exact: {}, in {:?}",
            look.width,
            look.height,
            look.near,
            look.exact > 0,
            begun.elapsed()
        ) + &format!(" (wanted {red} {green} {blue}, saw {:?})", look.middle);
        if look.near > 0 { Ok(what) } else { Err(what) }
    }

    fn receive<T>(&self, from: &mpsc::Receiver<T>) -> Result<T, String> {
        let got = std::cell::RefCell::new(None);
        self.wait(Duration::from_secs(10), || {
            let mut got = got.borrow_mut();
            *got = from.try_recv().ok();
            got.is_some()
        });
        got.into_inner()
            .ok_or_else(|| "no answer after 10 seconds".into())
    }

    fn pointer(&self) -> Done {
        let mut slowest = Duration::ZERO;
        let mut off = 0.0_f64;
        for step in 0..20 {
            // Asked every time: the user can move the window.
            let start = self.middle(&self.check);
            let to = CGPoint::new(start.x + f64::from(step) * 7.0, start.y - f64::from(step));
            heard().clear();
            let begun = Instant::now();
            self.move_to(to, true)?;
            let came = || {
                let heard = heard();
                heard.iter().find(|one| one.own).copied()
            };
            if !self.wait(Duration::from_secs(1), || came().is_some()) {
                return Err(format!(
                    "movement {step} was not heard; the pointer is at {:?}",
                    self.where_is_the_pointer()
                ));
            }
            if let Some(came) = came() {
                slowest = slowest.max(came.when - begun);
                let now = self.where_is_the_pointer();
                off = off
                    .max((now.x - to.x).abs())
                    .max((now.y - to.y).abs())
                    .max((came.at.x - to.x).abs())
                    .max((came.at.y - to.y).abs());
            }
        }
        let what = format!(
            "20 movements heard with their mark, slowest {slowest:?}, at most {off} points off"
        );
        if off <= POINTER_TOLERANCE {
            Ok(what)
        } else {
            Err(what)
        }
    }

    fn click(&self) -> Done {
        let mut done = 0;
        for _ in 0..10 {
            let before = self.check.state();
            self.move_to(self.middle(&self.check), true)?;
            self.pause(Duration::from_millis(50));
            // The user may have moved the window during the pause.
            let at = self.middle(&self.check);
            self.press(|down| {
                let kind = if down {
                    CGEventType::LeftMouseDown
                } else {
                    CGEventType::LeftMouseUp
                };
                self.mouse(kind, at)
            })?;
            if self.wait(Duration::from_secs(1), || self.check.state() != before) {
                done += 1;
            }
        }
        if done == 10 {
            Ok("10 of 10 clicks".into())
        } else {
            Err(format!("{done} of 10 clicks arrived"))
        }
    }

    /// Each piece as one event, as many characters in it as asked for.
    fn text(&self, text: &str, at_once: usize) -> Done {
        self.field.setStringValue(&NSString::from_str(""));
        self.window.makeFirstResponder(Some(&self.field));
        self.pause(Duration::from_millis(100));
        let begun = Instant::now();
        let letters: Vec<char> = text.chars().collect();
        for piece in letters.chunks(at_once) {
            let units: Vec<u16> = piece.iter().collect::<String>().encode_utf16().collect();
            self.press(|down| {
                let event = CGEvent::new_keyboard_event(self.source.as_deref(), 0, down);
                CGEvent::set_flags(event.as_deref(), CGEventFlags(0));
                // SAFETY: the units live as long as the call, and their number is right.
                unsafe {
                    CGEvent::keyboard_set_unicode_string(
                        event.as_deref(),
                        units.len() as _,
                        units.as_ptr(),
                    );
                }
                event
            })?;
        }
        let there = || self.field.stringValue().to_string();
        self.wait(Duration::from_secs(5), || there() == text);
        let there = there();
        if there == text {
            Ok(format!(
                "{} characters in pieces of {at_once}, in {:?}",
                letters.len(),
                begun.elapsed()
            ))
        } else {
            let same = there.chars().zip(text.chars()).take_while(|(a, b)| a == b);
            Err(format!(
                "{} of {} characters arrived, the first {} are right",
                there.chars().count(),
                letters.len(),
                same.count()
            ))
        }
    }

    /// Command and A selects the whole text, by the menu of the probe.
    fn shortcut(&self) -> Done {
        const A: CGKeyCode = 0;
        self.press(|down| {
            let event = CGEvent::new_keyboard_event(self.source.as_deref(), A, down);
            CGEvent::set_flags(event.as_deref(), CGEventFlags::MaskCommand);
            event
        })?;
        self.pause(Duration::from_millis(200));
        // SAFETY: only read before the next event.
        let picked = unsafe { self.window.fieldEditor_forObject(false, Some(&self.field)) };
        let picked = picked.map_or(0, |editor| editor.selectedRange().length);
        let there = self.field.stringValue().length();
        let what = format!("{picked} of {there} characters are selected");
        if picked == there && there > 0 {
            Ok(what)
        } else {
            Err(what)
        }
    }

    /// A movement without the mark stands for one of another program.
    fn foreign(&self) -> Done {
        let at = self.middle(&self.label);
        heard().clear();
        self.move_to(at, false)?;
        self.wait(Duration::from_secs(1), || !heard().is_empty());
        match heard().first() {
            Some(one) if !one.own => Ok(format!(
                "told from the probe's own, from process {} (this is {})",
                one.process,
                std::process::id()
            )),
            Some(_) => Err("counted as the probe's own".into()),
            None => Err("not heard".into()),
        }
    }

    fn user(&self) -> Done {
        self.label.setStringValue(&NSString::from_str(
            "Now move the mouse for a moment, please",
        ));
        heard().clear();
        let foreign = || heard().iter().find(|one| !one.own).copied();
        let moved = self.wait(Duration::from_secs(20), || foreign().is_some());
        self.label
            .setStringValue(&NSString::from_str("Thank you. Please touch nothing"));
        if !moved {
            return Err("no movement in 20 seconds".into());
        }
        let one = foreign().ok_or("gone")?;
        Ok(format!(
            "heard as the user's own: {:?} from process {}",
            one.kind, one.process
        ))
    }

    fn elements(&self) -> Done {
        let own = i32::try_from(std::process::id()).map_err(|error| error.to_string())?;
        // SAFETY: only asks this program.
        let app = unsafe { AXUIElement::new_application(own) };
        let begun = Instant::now();
        let mut all = Vec::new();
        list(&app, 0, &mut all);
        let took = begun.elapsed();
        let check = all
            .iter()
            .find(|(role, _)| role == "AXCheckBox")
            .ok_or_else(|| format!("no check box among {} elements", all.len()))?;
        self.is_front()?;
        let before = self.check.state();
        // SAFETY: the element is one of this program.
        let pressed = unsafe {
            check
                .1
                .perform_action(&CFString::from_static_str("AXPress"))
        };
        self.wait(Duration::from_secs(1), || self.check.state() != before);
        if pressed == AXError::Success && self.check.state() != before {
            Ok(format!(
                "{} elements in {took:?}, the check box was pressed",
                all.len()
            ))
        } else {
            Err(format!("pressing answered {pressed:?} and changed nothing"))
        }
    }
}

/// Only reads the menu bar of the Finder, which always runs.
fn elements_of_another() -> Done {
    let finder = NSString::from_str("com.apple.finder");
    let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(&finder);
    let finder = running.firstObject().ok_or("the Finder does not run")?;
    let begun = Instant::now();
    // SAFETY: only asks the program.
    unsafe {
        let app = AXUIElement::new_application(finder.processIdentifier());
        app.set_messaging_timeout(3.0);
        let menu = value(&app, "AXMenuBar").map_err(|error| format!("{error:?}"))?;
        let menu = menu
            .downcast::<AXUIElement>()
            .map_err(|_| "no menu bar".to_string())?;
        let mut all = Vec::new();
        list(&menu, 0, &mut all);
        Ok(format!(
            "{} elements in the menu bar of the Finder, in {:?}",
            all.len(),
            begun.elapsed()
        ))
    }
}

/// SAFETY: only on the main thread.
unsafe fn value(element: &AXUIElement, name: &'static str) -> Result<CFRetained<CFType>, AXError> {
    let mut value: *const CFType = std::ptr::null();
    // SAFETY: the pointer is valid for the call, and what comes back belongs to the caller.
    unsafe {
        let answer = element
            .copy_attribute_value(&CFString::from_static_str(name), NonNull::from(&mut value));
        match NonNull::new(value.cast_mut()) {
            Some(value) if answer == AXError::Success => Ok(CFRetained::from_raw(value)),
            _ => Err(answer),
        }
    }
}

fn list(element: &AXUIElement, depth: usize, all: &mut Vec<(String, CFRetained<AXUIElement>)>) {
    if depth > 6 || all.len() > 500 {
        return;
    }
    // SAFETY: on the main thread. The system gives an array of elements for this name.
    unsafe {
        let Ok(children) = value(element, "AXChildren") else {
            return;
        };
        let Ok(children) = children.downcast::<CFArray>() else {
            return;
        };
        for child in CFRetained::cast_unchecked::<CFArray<CFType>>(children).iter() {
            let Ok(child) = child.downcast::<AXUIElement>() else {
                continue;
            };
            let role = value(&child, "AXRole")
                .ok()
                .and_then(|role| role.downcast::<CFString>().ok())
                .map(|role| role.to_string())
                .unwrap_or_default();
            all.push((role, child.clone()));
            list(&child, depth + 1, all);
        }
    }
}

/// Of a picture only this is kept.
struct Look {
    width: usize,
    height: usize,
    near: usize,
    exact: usize,
    middle: [u8; 3],
}

fn shoot(
    content: &SCShareableContent,
    took: &block2::DynBlock<dyn Fn(*mut CGImage, *mut NSError)>,
) {
    let main = CGMainDisplayID();
    let own = i32::try_from(std::process::id()).unwrap_or(0);
    // SAFETY: plain calls with objects of the right kind.
    unsafe {
        let displays = content.displays();
        let Some(display) = displays.iter().find(|one| one.displayID() == main) else {
            return;
        };
        // Nothing else the user has open gets into the picture.
        let windows: Vec<_> = content
            .windows()
            .iter()
            .filter(|window| {
                window
                    .owningApplication()
                    .is_some_and(|owner| owner.processID() == own)
            })
            .collect();
        let filter = SCContentFilter::initWithDisplay_includingWindows(
            SCContentFilter::alloc(),
            &display,
            &NSArray::from_retained_slice(&windows),
        );
        let wanted = SCStreamConfiguration::new();
        let scale = f64::from(filter.pointPixelScale());
        let size = filter.contentRect().size;
        wanted.setWidth((size.width * scale) as usize);
        wanted.setHeight((size.height * scale) as usize);
        wanted.setShowsCursor(false);
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            &filter,
            &wanted,
            Some(took),
        );
    }
}

fn read(image: *mut CGImage, error: *mut NSError) -> Result<Look, String> {
    // SAFETY: the system gives one of both, valid for the time of the call.
    let Some(image) = (unsafe { image.as_ref() }) else {
        return Err(said(error));
    };
    let image = Some(image);
    let provider = CGImage::data_provider(image);
    let data = CGDataProvider::data(provider.as_deref()).ok_or("the picture has no data")?;
    let (width, height) = (CGImage::width(image), CGImage::height(image));
    let row = CGImage::bytes_per_row(image);
    if CGImage::bits_per_pixel(image) != 32 || data.length() < (row * height) as isize {
        return Err(format!("{} bits a pixel", CGImage::bits_per_pixel(image)));
    }
    // SAFETY: the length was checked, and the data lives until the end of this function.
    let bytes = unsafe { std::slice::from_raw_parts(data.byte_ptr(), row * height) };
    let wanted = COLOUR.map(|part| (part * 255.0) as u8);
    let mut look = Look {
        width,
        height,
        near: 0,
        exact: 0,
        middle: [0; 3],
    };
    for line in bytes.chunks_exact(row) {
        for pixel in line[..width * 4].as_chunks::<4>().0 {
            let seen = [pixel[2], pixel[1], pixel[0]];
            let far = (0..3).map(|at| seen[at].abs_diff(wanted[at])).max();
            if far <= Some(40) {
                look.near += 1;
                look.middle = seen;
            }
            look.exact += usize::from(far <= Some(1));
        }
    }
    Ok(look)
}

fn said(error: *mut NSError) -> String {
    // SAFETY: valid for the time of the call that gave it, or null.
    unsafe { error.as_ref() }.map_or("no reason given".into(), |error| {
        format!("{} ({})", error.localizedDescription(), error.code())
    })
}

/// Its names only: the values may name the user.
fn session() -> Done {
    // SAFETY: what comes back belongs to the caller.
    let session = unsafe { CGSessionCopyCurrentDictionary().map(|one| CFRetained::from_raw(one)) };
    let session = session.ok_or("this program has no desktop")?;
    // SAFETY: the keys of this dictionary are texts, and no value is looked at.
    let session = unsafe { CFRetained::cast_unchecked::<CFDictionary<CFString, CFType>>(session) };
    let has = |name| session.get(&CFString::from_static_str(name)).is_some();
    Ok(format!(
        "locked is told: {}, on the console is told: {}",
        has("CGSSessionScreenIsLocked"),
        has("kCGSSessionOnConsoleKey")
    ))
}

/// Hears the mouse from now on. It can change nothing.
fn tap() -> Result<CFRetained<CFMachPort>, String> {
    let kinds = [
        CGEventType::MouseMoved,
        CGEventType::LeftMouseDragged,
        CGEventType::RightMouseDragged,
        CGEventType::OtherMouseDragged,
    ];
    let mask = kinds.iter().fold(0, |mask, kind| mask | 1 << kind.0);
    // SAFETY: the function fits and needs no data of its own.
    let tap = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::ListenOnly,
            mask,
            Some(listen),
            std::ptr::null_mut(),
        )
    };
    let tap = tap.ok_or("the system refuses it")?;
    let source = CFMachPort::new_run_loop_source(None, Some(&tap), 0).ok_or("no source")?;
    let main = CFRunLoop::main().ok_or("no run loop")?;
    // SAFETY: the name is a constant of the system.
    main.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
    CGEvent::tap_enable(&tap, true);
    Ok(tap)
}

fn say(what: &str, done: &Done) -> bool {
    match done {
        Ok(text) => println!("ok      {what}: {text}"),
        Err(text) => println!("FAILED  {what}: {text}"),
    }
    done.is_ok()
}

pub(crate) fn main() -> Result<(), Box<dyn std::error::Error>> {
    let alone = std::env::args().any(|one| one == "--alone");
    let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
    let version = objc2_foundation::NSProcessInfo::processInfo().operatingSystemVersionString();
    println!("macOS {version}, {}", std::env::consts::ARCH);
    let bounds = CGDisplayBounds(CGMainDisplayID()).size;
    let mode = CGDisplayCopyDisplayMode(CGMainDisplayID());
    println!(
        "main screen {} x {} points, {} pixels wide",
        bounds.width,
        bounds.height,
        CGDisplayMode::pixel_width(mode.as_deref())
    );
    // SAFETY: only ask.
    let trusted = unsafe { AXIsProcessTrusted() };
    println!(
        "permissions: screen {}, accessibility {trusted}, send input {}, hear input {}",
        CGPreflightScreenCaptureAccess(),
        CGPreflightPostEventAccess(),
        CGPreflightListenEventAccess()
    );
    if !(CGPreflightScreenCaptureAccess() && CGPreflightPostEventAccess()) && !alone {
        // The system shows its own questions.
        CGRequestScreenCaptureAccess();
        CGRequestPostEventAccess();
        println!(
            "Please allow this terminal \"Screen & System Audio Recording\" and \"Accessibility\" in the system settings under \
             \"Privacy & Security\", close the terminal and start the probe again. This then holds for everything you run in this \
             terminal, so switch both off again when you are done."
        );
    }
    let probe = Probe::new(mtm);
    probe.pause(Duration::from_secs(1));
    let mut good = say("session", &session());
    let tap = tap();
    good &= say(
        "hear the mouse",
        &tap.as_ref().map(|_| "allowed".into()).map_err(Clone::clone),
    );
    good &= say("picture", &probe.picture());
    good &= say("pointer", &probe.pointer());
    good &= say("click", &probe.click());
    good &= say("text, single", &probe.text(TEXT, 1));
    good &= say("text, together", &probe.text(TEXT, 20));
    let long = "abcdefghij klmnopqrst ".repeat(10);
    good &= say("text, longer", &probe.text(&long, 20));
    good &= say("shortcut", &probe.shortcut());
    good &= say("movement of another program", &probe.foreign());
    good &= say("elements", &probe.elements());
    good &= say("elements of another program", &elements_of_another());
    if !alone {
        good &= say("movement of the user", &probe.user());
    }
    probe.window.close();
    if good {
        Ok(())
    } else {
        Err("not everything worked".into())
    }
}
