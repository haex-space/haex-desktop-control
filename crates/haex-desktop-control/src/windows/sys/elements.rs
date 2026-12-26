//! What programs tell of their windows by UI Automation, the system's interface for assistive tools.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::Com::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::Variant::{VT_ARRAY, VT_BSTR, VT_I4};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, BSTR, Interface};

use super::{RealPixels, reaches};
use crate::elements::{self, Desk, Go};
use crate::error::Error;

/// How long a program may take to answer one question, in milliseconds. One that hangs would hold up the thread for longer.
const PATIENCE: u32 = 3000;
/// How long a whole list may take before the rest is left out.
const LONGEST_LIST: Duration = Duration::from_secs(5);
/// How long a program may take until something it was asked for shows.
const SOON: Duration = Duration::from_millis(500);
/// A list has at most so many elements.
const MOST: usize = 3000;
/// How long a page may take to list itself.
const PAGE: Duration = Duration::from_secs(2);
/// Longer texts are cut.
const LONGEST: usize = 4000;

/// A window of the desktop. Windows gives its number to another one some time after it is gone, hence the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(in crate::windows) struct Window {
    number: isize,
    process: u32,
}

impl Window {
    fn of(window: HWND) -> Self {
        Self {
            number: window.0 as isize,
            process: process(window),
        }
    }

    fn handle(self) -> HWND {
        HWND(self.number as *mut _)
    }

    fn exists(self) -> Result<HWND, Error> {
        let window = self.handle();
        // A number without a window has the process 0.
        if self.process != 0 && process(window) == self.process {
            Ok(window)
        } else {
            Err(Error::ElementGone)
        }
    }

    fn title(self) -> String {
        let mut title = [0; 512];
        // SAFETY: Windows writes at most as much as there is room.
        let length = unsafe { GetWindowTextW(self.handle(), &mut title) };
        String::from_utf16_lossy(&title[..usize::try_from(length).unwrap_or(0)])
    }

    fn is_front(self) -> bool {
        // SAFETY: only asks.
        unsafe { GetForegroundWindow() == self.handle() }
    }
}

fn process(window: HWND) -> u32 {
    let mut process = 0;
    // SAFETY: the pointer is valid for the call. A window that is gone leaves the zero.
    unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
    process
}

/// The window the user works in.
fn front() -> Option<Window> {
    // SAFETY: only asks.
    let window = unsafe { GetForegroundWindow() };
    (!window.is_invalid()).then(|| Window::of(window))
}

/// Everything that is on the desktop, the front one first.
fn visible() -> Result<Vec<HWND>, Error> {
    unsafe extern "system" fn one(window: HWND, all: LPARAM) -> BOOL {
        let mut cloaked = 0_u32;
        // SAFETY: the pointer has the size that is given, and `all` is the vector below, which outlives the enumeration.
        unsafe {
            // Programs that sleep in the background count as visible, but are cloaked.
            let known = DwmGetWindowAttribute(
                window,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            );
            if IsWindowVisible(window).as_bool() && (known.is_err() || cloaked == 0) {
                (*(all.0 as *mut Vec<HWND>)).push(window);
            }
        }
        true.into()
    }
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: `one` fits the vector it is given.
    unsafe { EnumWindows(Some(one), LPARAM(&raw mut all as isize)) }.map_err(Error::system)?;
    Ok(all)
}

fn class(window: HWND) -> String {
    let mut class = [0; 64];
    // SAFETY: Windows writes at most as much as there is room.
    let length = unsafe { GetClassNameW(window, &mut class) };
    String::from_utf16_lossy(&class[..usize::try_from(length).unwrap_or(0)])
}

/// Whether Chromium shows a page in it.
fn shows_page(window: HWND) -> bool {
    unsafe extern "system" fn one(window: HWND, found: LPARAM) -> BOOL {
        let is_page = class(window) == "Chrome_RenderWidgetHostHWND";
        if is_page {
            // SAFETY: `found` is the variable below, which outlives the enumeration.
            unsafe { *(found.0 as *mut bool) = true };
        }
        // Goes on until there is one.
        (!is_page).into()
    }
    let mut found = false;
    // SAFETY: `one` fits the variable it is given.
    let _ = unsafe { EnumChildWindows(Some(window), Some(one), LPARAM(&raw mut found as isize)) };
    found
}

/// Whether it is a menu or a list of this window, or of one of its menus. One with a title is a window of its own in the list
/// of windows, and has its own.
fn hangs_on(mut window: HWND, main: HWND) -> bool {
    // No menu is that deep. The windows may change meanwhile, so nothing else says that this ends.
    for _ in 0..32 {
        if !Window::of(window).title().is_empty() {
            return false;
        }
        // SAFETY: only asks.
        match unsafe { GetWindow(window, GW_OWNER) } {
            Ok(owner) if owner == main => return true,
            Ok(owner) => window = owner,
            Err(_) => return false,
        }
    }
    false
}

/// The windows a user would name, the front one first.
fn windows() -> Result<Vec<Window>, Error> {
    let named = |window: &HWND| {
        // SAFETY: only asks.
        let style = unsafe { GetWindowLongPtrW(*window, GWL_EXSTYLE) } as u32;
        // SAFETY: only asks.
        let shell = unsafe { GetShellWindow() } == *window;
        !shell && style & WS_EX_TOOLWINDOW.0 == 0 && !Window::of(*window).title().is_empty()
    };
    let all = visible()?.into_iter().filter(named);
    Ok(all.map(Window::of).collect())
}

/// The number of an element is empty if the program gives none.
type Found = elements::Found<Automation>;

/// The way to one element.
pub(in crate::windows) struct Reach {
    element: IUIAutomationElement,
    /// As it was listed.
    name: BSTR,
}

/// Undoes the start of COM. Every object has to be gone before.
struct Com;

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: belongs to the success in `Automation::new`.
        unsafe { CoUninitialize() };
    }
}

/// Belongs to one thread, which must have no windows of its own.
pub(in crate::windows) struct Automation {
    system: IUIAutomation,
    wanted: IUIAutomationCacheRequest,
    shown: IUIAutomationCondition,
    _pixels: RealPixels,
    _com: Com,
}

/// Asked for with the whole list at once: each question to a program costs time. The value is not among them, so that the
/// content of a password field never gets here.
const WANTED: [UIA_PROPERTY_ID; 19] = [
    UIA_RuntimeIdPropertyId,
    UIA_ControlTypePropertyId,
    UIA_NamePropertyId,
    UIA_FrameworkIdPropertyId,
    UIA_IsPasswordPropertyId,
    UIA_IsEnabledPropertyId,
    UIA_BoundingRectanglePropertyId,
    UIA_IsKeyboardFocusablePropertyId,
    UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId,
    UIA_SelectionItemIsSelectedPropertyId,
    UIA_IsTogglePatternAvailablePropertyId,
    UIA_ToggleToggleStatePropertyId,
    UIA_IsExpandCollapsePatternAvailablePropertyId,
    UIA_IsValuePatternAvailablePropertyId,
    UIA_ValueIsReadOnlyPropertyId,
    UIA_IsTextPatternAvailablePropertyId,
    UIA_IsLegacyIAccessiblePatternAvailablePropertyId,
    UIA_LegacyIAccessibleDefaultActionPropertyId,
];

impl Desk for Automation {
    type Window = Window;
    type Number = Vec<i32>;
    type Reach = Reach;

    fn new() -> Result<Self, Error> {
        // SAFETY: the success is undone once, by `Com`. The objects are used on this thread only.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(Error::system)?;
            let com = Com;
            let system: IUIAutomation2 =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                    .map_err(Error::system)?;
            let set = || {
                system.SetConnectionTimeout(PATIENCE)?;
                system.SetTransactionTimeout(PATIENCE)?;
                let wanted = system.CreateCacheRequest()?;
                for property in WANTED {
                    wanted.AddProperty(property)?;
                }
                let shown = system.CreateAndCondition(
                    &system.ControlViewCondition()?,
                    &system.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &false.into())?,
                )?;
                Ok((wanted, shown))
            };
            let (wanted, shown) = set().map_err(failed)?;
            Ok(Self {
                system: system.cast().map_err(Error::system)?,
                wanted,
                shown,
                _pixels: RealPixels::new(),
                _com: com,
            })
        }
    }

    fn front(&self) -> Option<Window> {
        front()
    }

    fn windows(&self) -> Result<Vec<Window>, Error> {
        windows()
    }

    fn title(&self, window: &Window) -> String {
        window.title()
    }

    fn is_there(&self, window: &Window) -> bool {
        window.exists().is_ok()
    }

    /// Refused for windows with higher rights than this program.
    fn reaches(&self, window: &Window) -> Result<(), Error> {
        reaches(window.exists()?)
    }

    fn list(&self, window: &Window) -> Result<Vec<Found>, Error> {
        let main = window.exists()?;
        let end = Instant::now() + LONGEST_LIST;
        let mut all = self.within(main, end, MOST)?;
        // Chromium, also inside of other programs, lists its page only after somebody asked for the first time.
        let page = |all: &[Found]| all.iter().any(|one| one.role == "document");
        if shows_page(main) {
            let asked = Instant::now();
            while !page(&all) && asked.elapsed() < PAGE && Instant::now() + PAGE / 10 < end {
                std::thread::sleep(PAGE / 10);
                let again = self.within(main, end, MOST)?;
                // One that ran out of time holds less.
                if page(&again) || again.len() > all.len() {
                    all = again;
                }
            }
        }
        for other in visible()? {
            if Instant::now() < end && hangs_on(other, main) {
                // It may close at any moment.
                let more = self.within(other, end, MOST - all.len());
                all.extend(more.unwrap_or_default());
            }
        }
        Ok(all)
    }

    fn raise(&self, window: &Window, go: Go) -> Result<(), Error> {
        let handle = window.exists()?;
        go()?;
        // SAFETY: the objects live on this thread.
        unsafe {
            if IsIconic(handle).as_bool() {
                // Without waiting for a program that hangs.
                let _ = ShowWindowAsync(handle, SW_RESTORE);
            }
            if !SetForegroundWindow(handle).as_bool() {
                let element = self.system.ElementFromHandle(handle).map_err(failed)?;
                go()?;
                element.SetFocus().map_err(failed)?;
            }
        }
        if soon(|| window.is_front()) {
            Ok(())
        } else {
            Err(Error::system(
                "Windows did not let the window come to the front",
            ))
        }
    }

    fn press(&self, element: &Reach, go: Go) -> Result<(), Error> {
        element.press(go)
    }

    fn set_text(&self, element: &Reach, text: &str, go: Go) -> Result<(), Error> {
        element.set_text(text, go)
    }
}

impl Automation {
    /// Goes through the elements itself: the system's own search takes no end, and on a large page in Chromium it finds every
    /// element many times.
    fn within(&self, window: HWND, end: Instant, most: usize) -> Result<Vec<Found>, Error> {
        // SAFETY: the objects live on this thread.
        unsafe {
            let root = self.system.ElementFromHandle(window).map_err(failed)?;
            let mut all = Vec::new();
            let mut seen = HashSet::new();
            // The last one is the next, so that the list follows the order in the window.
            let mut open = self.children(&root).map_err(failed)?;
            while let Some(element) = open.pop() {
                if Instant::now() >= end || all.len() == most {
                    tracing::warn!("a window has more elements than can be listed");
                    break;
                }
                // One that goes away meanwhile is left out.
                let Ok(one) = found(element.clone(), end) else {
                    continue;
                };
                if !one.number.is_empty()
                    && !seen.insert((one.number.clone(), one.role, one.name.clone(), one.middle))
                {
                    continue;
                }
                // What is in a password field could be the password.
                if !one.secret {
                    open.extend(self.children(&element).unwrap_or_default());
                }
                all.push(one);
            }
            Ok(all)
        }
    }

    /// Those that are shown, the last one first.
    ///
    /// SAFETY: only on the thread the element is from.
    unsafe fn children(
        &self,
        element: &IUIAutomationElement,
    ) -> windows::core::Result<Vec<IUIAutomationElement>> {
        // SAFETY: as above.
        unsafe {
            let all = element.FindAllBuildCache(TreeScope_Children, &self.shown, &self.wanted)?;
            (0..all.Length()?.min(MOST as i32))
                .rev()
                .map(|index| all.GetElement(index))
                .collect()
        }
    }
}

/// After `end`, the program is asked nothing more, so that only what came with the list is told.
///
/// SAFETY: only on the thread the element is from, and only with what `WANTED` holds.
unsafe fn found(element: IUIAutomationElement, end: Instant) -> windows::core::Result<Found> {
    // SAFETY: as above. Windows gives values of the kind that belongs to the property, or an empty one.
    unsafe {
        let is = |property| {
            let value = element.GetCachedPropertyValue(property);
            value.is_ok_and(|value| bool::try_from(&value).unwrap_or(false))
        };
        let number = |property| {
            let value = element.GetCachedPropertyValue(property);
            value.ok().and_then(|value| i32::try_from(&value).ok())
        };
        let action = element.GetCachedPropertyValue(UIA_LegacyIAccessibleDefaultActionPropertyId);
        let action = action.is_ok_and(|action| {
            let action = &action.Anonymous.Anonymous;
            // The union holds a text only then.
            action.vt == VT_BSTR && !action.Anonymous.bstrVal.is_empty()
        });
        let kind = element.CachedControlType()?;
        let enabled = is(UIA_IsEnabledPropertyId);
        let has_value = is(UIA_IsValuePatternAvailablePropertyId);
        let edits = kind == UIA_EditControlTypeId || kind == UIA_DocumentControlTypeId;
        // In doubt it is one. It may have become one since the list was made, so this is asked again right before the value is.
        let is_secret = |answer: windows::core::Result<BOOL>| answer.map_or(true, BOOL::as_bool);
        let secret = is_secret(element.CachedIsPassword())
            || (has_value || edits)
                && Instant::now() < end
                && is_secret(element.CurrentIsPassword());
        let value = if secret || (has_value || edits) && Instant::now() >= end {
            None
        } else if has_value {
            value(&element).ok()
        } else if edits && is(UIA_IsTextPatternAvailablePropertyId) {
            content(&element).ok()
        } else if is(UIA_IsTogglePatternAvailablePropertyId) {
            number(UIA_ToggleToggleStatePropertyId).map(|state| {
                let state = ToggleState(state);
                let word = if state == ToggleState_On {
                    "on"
                } else if state == ToggleState_Off {
                    "off"
                } else {
                    "partly on"
                };
                word.into()
            })
        } else {
            is(UIA_SelectionItemIsSelectedPropertyId).then(|| "selected".into())
        };
        let press = [
            UIA_IsInvokePatternAvailablePropertyId,
            UIA_IsSelectionItemPatternAvailablePropertyId,
            UIA_IsTogglePatternAvailablePropertyId,
            UIA_IsExpandCollapsePatternAvailablePropertyId,
        ];
        let press =
            press.into_iter().any(is) || action || edits && is(UIA_IsKeyboardFocusablePropertyId);
        // Windows would press these with the mouse, see `Watch::holds_back`.
        let framework = element.CachedFrameworkId();
        let by_mouse = kind == UIA_ListItemControlTypeId
            && framework.is_ok_and(|name| ["Win32", "WinForm"].contains(&&*text(&name)));
        let place = element.CachedBoundingRectangle()?;
        let middle = (place.right > place.left && place.bottom > place.top).then(|| {
            (
                place.left + (place.right - place.left) / 2,
                place.top + (place.bottom - place.top) / 2,
            )
        });
        let name = element.CachedName().unwrap_or_default();
        Ok(Found {
            number: number_of(&element)?,
            role: role(kind.0, secret),
            name: text(&name),
            secret,
            value,
            press: enabled && press && !by_mouse,
            set_text: enabled && has_value && !is(UIA_ValueIsReadOnlyPropertyId),
            middle,
            reach: Reach { element, name },
        })
    }
}

/// SAFETY: only on the thread the element is from.
unsafe fn value(element: &IUIAutomationElement) -> windows::core::Result<String> {
    // SAFETY: as above.
    let value = unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)?
            .CurrentValue()?
    };
    Ok(cut(&text(&value)))
}

/// SAFETY: only on the thread the element is from.
unsafe fn content(element: &IUIAutomationElement) -> windows::core::Result<String> {
    // SAFETY: as above.
    let content = unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)?
            .DocumentRange()?
            .GetText(LONGEST as i32 + 1)?
    };
    Ok(cut(&text(&content)))
}

fn text(text: &BSTR) -> String {
    String::from_utf16_lossy(text)
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.into(),
    }
}

/// Empty if the program gives none.
///
/// SAFETY: only on the thread the element is from, and only with what `WANTED` holds.
unsafe fn number_of(element: &IUIAutomationElement) -> windows::core::Result<Vec<i32>> {
    // SAFETY: as above. The kind is checked before the array is read, and the array stays with the value.
    unsafe {
        let value = element.GetCachedPropertyValue(UIA_RuntimeIdPropertyId)?;
        let value = &value.Anonymous.Anonymous;
        if value.vt.0 != VT_ARRAY.0 | VT_I4.0 {
            return Ok(Vec::new());
        }
        let array = value.Anonymous.parray;
        let mut number = Vec::new();
        for index in SafeArrayGetLBound(array, 1)?..=SafeArrayGetUBound(array, 1)? {
            let mut part = 0_i32;
            SafeArrayGetElement(array, &index, (&raw mut part).cast())?;
            number.push(part);
        }
        Ok(number)
    }
}

/// Some programs open a question within the call that presses a button, and answer nothing until it is closed. A button that
/// is a window can be told without waiting.
///
/// SAFETY: only on the thread the element is from.
unsafe fn button(element: &IUIAutomationElement) -> Option<HWND> {
    // SAFETY: as above.
    let button = unsafe { element.CurrentNativeWindowHandle() }.ok()?;
    let class = class(button);
    // The system's own, and the one Windows Forms makes of it.
    (class == "Button" || class.starts_with("WindowsForms10.BUTTON.")).then_some(button)
}

/// Asks the program nothing, so that no time passes. True if the button was told.
fn click(button: HWND) -> bool {
    // SAFETY: the message holds nothing that could go away.
    unsafe {
        // Elsewhere than in front, a button may ignore it.
        GetAncestor(button, GA_ROOT) == GetForegroundWindow()
            && PostMessageW(Some(button), BM_CLICK, WPARAM(0), LPARAM(0)).is_ok()
    }
}

impl Reach {
    /// Programs use an element again for something else, for example for another row of a list that was scrolled.
    fn is_same(&self) -> Result<(), Error> {
        // SAFETY: the element is from this thread, as `Automation` is.
        let name = unsafe { self.element.CurrentName() }.map_err(failed)?;
        if name == self.name {
            Ok(())
        } else {
            Err(Error::ElementGone)
        }
    }

    fn is_enabled(&self) -> Result<(), Error> {
        // SAFETY: the element is from this thread, as `Automation` is.
        if unsafe { self.element.CurrentIsEnabled() }
            .map_err(failed)?
            .as_bool()
        {
            Ok(())
        } else {
            Err(invalid("the element is disabled"))
        }
    }

    /// By the first of the ways the element offers.
    fn press(&self, go: Go) -> Result<(), Error> {
        let element = &self.element;
        let go = || self.is_same().and_then(|()| go());
        // SAFETY: the element is from this thread, as `Automation` is.
        unsafe {
            self.is_enabled()?;
            let invoke =
                element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId);
            if let Ok(way) = invoke {
                let button = button(element);
                go()?;
                return if button.is_some_and(click) {
                    Ok(())
                } else {
                    way.Invoke().map_err(failed)
                };
            }
            let select = element.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                UIA_SelectionItemPatternId,
            );
            if let Ok(way) = select {
                go()?;
                return way.Select().map_err(failed);
            }
            let toggle =
                element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId);
            if let Ok(way) = toggle {
                go()?;
                return way.Toggle().map_err(failed);
            }
            let expand = element.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                UIA_ExpandCollapsePatternId,
            );
            if let Ok(way) = expand {
                let open = way.CurrentExpandCollapseState().map_err(failed)?;
                go()?;
                let done = if open == ExpandCollapseState_Expanded {
                    way.Collapse()
                } else {
                    way.Expand()
                };
                return done.map_err(failed);
            }
            let kind = element.CurrentControlType().map_err(failed)?;
            if kind == UIA_EditControlTypeId || kind == UIA_DocumentControlTypeId {
                go()?;
                return element.SetFocus().map_err(failed);
            }
            let old = element.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                UIA_LegacyIAccessiblePatternId,
            );
            if let Ok(way) = old
                && way
                    .CurrentDefaultAction()
                    .is_ok_and(|action| !action.is_empty())
            {
                go()?;
                return way.DoDefaultAction().map_err(failed);
            }
        }
        Err(invalid("the element cannot be pressed"))
    }

    fn set_text(&self, text: &str, go: Go) -> Result<(), Error> {
        self.is_enabled()?;
        // SAFETY: the element is from this thread, as `Automation` is.
        unsafe {
            let way = self
                .element
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId);
            // Without this way the program gives none, which is no error of the call.
            let Ok(way) = way else {
                // Tells a missing element from a missing way.
                self.element.CurrentControlType().map_err(failed)?;
                return Err(invalid(
                    "the element takes no text this way. Press it and type",
                ));
            };
            if way.CurrentIsReadOnly().map_err(failed)?.as_bool() {
                return Err(invalid("the element can only be read"));
            }
            let secret = self.element.CurrentIsPassword().map_or(true, BOOL::as_bool);
            let value = || way.CurrentValue().map(|value| self::text(&value));
            let before = if secret {
                None
            } else {
                Some(value().map_err(failed)?)
            };
            self.is_same()?;
            go()?;
            way.SetValue(&BSTR::from(text)).map_err(failed)?;
            // Some programs say yes and do nothing.
            let Some(old) = before.filter(|old| old != text) else {
                return Ok(());
            };
            let mut unknown = false;
            let answered = soon(|| {
                let now = value();
                unknown = now.is_err();
                now.map_or(true, |now| now != old)
            });
            if unknown {
                Err(Error::system(
                    "the program does not tell whether it took the text. Look before you go on",
                ))
            } else if answered {
                Ok(())
            } else {
                Err(invalid(
                    "the program did not take the text. Press the element and type or choose",
                ))
            }
        }
    }
}

/// Gives a program a moment.
fn soon(mut is: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + SOON;
    while !is() {
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(SOON / 20);
    }
    true
}

fn invalid(what: &str) -> Error {
    Error::InvalidStep { what: what.into() }
}

fn failed(error: windows::core::Error) -> Error {
    match error.code().0.cast_unsigned() {
        UIA_E_ELEMENTNOTAVAILABLE => Error::ElementGone,
        UIA_E_ELEMENTNOTENABLED => invalid("the element is disabled"),
        UIA_E_TIMEOUT => Error::system(
            "the program did not answer in time. What was asked of it may still happen: look before doing it again",
        ),
        _ => Error::system(error),
    }
}

/// By the numbers of the control types, which Windows never changes: its own words are in the language of the user.
fn role(kind: i32, secret: bool) -> &'static str {
    const ROLES: [&str; 41] = [
        "button",
        "calendar",
        "check box",
        "combo box",
        "text field",
        "link",
        "image",
        "list item",
        "list",
        "menu",
        "menu bar",
        "menu item",
        "progress bar",
        "radio button",
        "scroll bar",
        "slider",
        "spinner",
        "status bar",
        "tab list",
        "tab",
        "text",
        "toolbar",
        "tooltip",
        "tree",
        "tree item",
        "custom",
        "group",
        "thumb",
        "grid",
        "row",
        "document",
        "split button",
        "window",
        "pane",
        "header",
        "header item",
        "table",
        "title bar",
        "separator",
        "zoom",
        "app bar",
    ];
    if secret {
        return "password field";
    }
    let index = usize::try_from(kind - 50000).ok();
    index
        .and_then(|index| ROLES.get(index))
        .unwrap_or(&"custom")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_follow_the_numbers_of_the_system() {
        let known = [
            (50000, "button"),
            (50004, "text field"),
            (50011, "menu item"),
            (50020, "text"),
            (50030, "document"),
            (50032, "window"),
            (50040, "app bar"),
            (50041, "custom"),
            (0, "custom"),
        ];
        for (kind, name) in known {
            assert_eq!(role(kind, false), name);
        }
        assert_eq!(role(50004, true), "password field");
    }
}
