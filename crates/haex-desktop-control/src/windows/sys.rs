//! Every call to Windows, each in a function that is safe to call. Nothing outside this file and its parts is unsafe.
#![allow(unsafe_code)]

pub(super) mod elements;

use std::cell::Cell;
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Security::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, w};

use super::programs::Program;
use super::watch;
use crate::backend::Press;
use crate::error::Error;
use crate::types::Button;

/// Written into every input of this library, so that its movements are told from those of the user and of other programs.
const MARK: usize = 0x6861_6578;
/// How often the place of the pointer is compared, in milliseconds.
const COMPARE: u32 = 50;

/// Until it is dropped, this thread counts in real pixels, whatever the program itself is made for.
struct RealPixels(DPI_AWARENESS_CONTEXT);

impl RealPixels {
    fn new() -> Self {
        // SAFETY: changes only this thread.
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for RealPixels {
    fn drop(&mut self) {
        // SAFETY: the value came from the call that set another one.
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

/// Whether this program runs where a user sees windows, and not as a service.
pub(super) fn has_desktop() -> bool {
    let mut session = 0;
    // SAFETY: the pointer is valid for the call.
    let known = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) };
    known.is_ok() && session != 0
}

#[derive(Debug, Clone)]
pub(super) struct Monitor {
    pub(super) name: [u16; 32],
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) width: u32,
    pub(super) height: u32,
    main: bool,
}

/// The main one first.
pub(super) fn monitors() -> Result<Vec<Monitor>, Error> {
    unsafe extern "system" fn one(monitor: HMONITOR, _: HDC, _: *mut RECT, all: LPARAM) -> BOOL {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: `info` says how large it is, and `all` is the vector below, which outlives the enumeration.
        unsafe {
            if GetMonitorInfoW(monitor, (&raw mut info).cast()).as_bool() {
                let place = info.monitorInfo.rcMonitor;
                (*(all.0 as *mut Vec<Monitor>)).push(Monitor {
                    name: info.szDevice,
                    x: place.left,
                    y: place.top,
                    width: (place.right - place.left).max(0).cast_unsigned(),
                    height: (place.bottom - place.top).max(0).cast_unsigned(),
                    main: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                });
            }
        }
        true.into()
    }
    let _pixels = RealPixels::new();
    let mut all: Vec<Monitor> = Vec::new();
    // SAFETY: the callback runs only during the call.
    let done = unsafe { EnumDisplayMonitors(None, None, Some(one), LPARAM(&raw mut all as isize)) };
    if !done.as_bool() || all.is_empty() {
        return Err(Error::system("Windows names no screen"));
    }
    all.sort_by_key(|monitor| !monitor.main);
    Ok(all)
}

/// What a screen shows, without the pointer, as red, green, blue and alpha.
pub(super) fn pixels(monitor: &Monitor) -> Result<Vec<u8>, Error> {
    let _pixels = RealPixels::new();
    let (width, height) = (monitor.width.cast_signed(), monitor.height.cast_signed());
    let mut bytes = vec![0u8; monitor.width as usize * monitor.height as usize * 4];
    let mut format = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative: the first row is the top one.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: `bytes` has four bytes for every pixel asked for. Everything that is taken here is given back below.
    let done = unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let before = SelectObject(memory, bitmap.into());
        let place = (monitor.x, monitor.y);
        let copied = BitBlt(
            memory,
            0,
            0,
            width,
            height,
            Some(screen),
            place.0,
            place.1,
            SRCCOPY,
        );
        SelectObject(memory, before);
        let rows = GetDIBits(
            memory,
            bitmap,
            0,
            monitor.height,
            Some(bytes.as_mut_ptr().cast()),
            &mut format,
            DIB_RGB_COLORS,
        );
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        copied.map(|()| rows == height)
    };
    if !done.map_err(Error::system)? {
        return Err(Error::system("Windows gave no picture of the screen"));
    }
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    Ok(bytes)
}

pub(super) enum Mouse {
    /// To this pixel of all screens together.
    Move(i32, i32),
    Button(Button, Press),
    /// Notches.
    Down(i32),
    Right(i32),
}

pub(super) fn mouse(what: Mouse) -> Result<(), Error> {
    let notches = |count: i32| {
        count
            .saturating_mul(WHEEL_DELTA.cast_signed())
            .cast_unsigned()
    };
    let (flags, dx, dy, data) = match what {
        Mouse::Move(x, y) => {
            let _pixels = RealPixels::new();
            // SAFETY: only reads numbers.
            let [left, top, width, height] = [
                SM_XVIRTUALSCREEN,
                SM_YVIRTUALSCREEN,
                SM_CXVIRTUALSCREEN,
                SM_CYVIRTUALSCREEN,
            ]
            .map(|what| unsafe { GetSystemMetrics(what) });
            let flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
            (flags, part(x - left, width), part(y - top, height), 0)
        }
        Mouse::Button(button, press) => {
            // Windows swaps the buttons of whoever wants it so, also for these.
            // SAFETY: only reads a number.
            let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
            let button = match button {
                Button::Left if swapped => Button::Right,
                Button::Right if swapped => Button::Left,
                button => button,
            };
            let flags = match (button, press) {
                (Button::Left, Press::Down) => MOUSEEVENTF_LEFTDOWN,
                (Button::Left, Press::Up) => MOUSEEVENTF_LEFTUP,
                (Button::Right, Press::Down) => MOUSEEVENTF_RIGHTDOWN,
                (Button::Right, Press::Up) => MOUSEEVENTF_RIGHTUP,
                (Button::Middle, Press::Down) => MOUSEEVENTF_MIDDLEDOWN,
                (Button::Middle, Press::Up) => MOUSEEVENTF_MIDDLEUP,
            };
            (flags, 0, 0, 0)
        }
        Mouse::Down(0) | Mouse::Right(0) => return Ok(()),
        // The wheel counts away from the user.
        Mouse::Down(count) => (MOUSEEVENTF_WHEEL, 0, 0, notches(count.saturating_neg())),
        Mouse::Right(count) => (MOUSEEVENTF_HWHEEL, 0, 0, notches(count)),
    };
    send(&[INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: MARK,
            },
        },
    }])
}

/// The middle of a pixel, in the 65536 parts by which Windows divides the screens.
fn part(at: i32, size: i32) -> i32 {
    let size = i64::from(size.max(1));
    i32::try_from((i64::from(at) * 65536 + 32768) / size).unwrap_or(i32::MAX)
}

/// A key by all the names Windows has for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stroke {
    code: VIRTUAL_KEY,
    scan: u16,
    extended: bool,
}

/// A layout of the user's keyboard.
#[derive(Debug, Clone, Copy)]
pub(super) struct Layout(HKL);

/// The layout of the window that gets the keys.
pub(super) fn layout_in_front() -> Layout {
    // SAFETY: a window that is gone gives the layout of this thread.
    let layout =
        unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None)) };
    if !layout.is_invalid() {
        return Layout(layout);
    }
    // Windows does not tell that of a console. SAFETY: 0 is this thread.
    Layout(unsafe { GetKeyboardLayout(0) })
}

#[cfg(test)]
pub(super) fn load(name: &str) -> Layout {
    let name: Vec<u16> = format!("{name}\0").encode_utf16().collect();
    // SAFETY: the text ends with a zero and lives as long as the call.
    let layout = unsafe { LoadKeyboardLayoutW(PCWSTR(name.as_ptr()), KLF_NOTELLSHELL) };
    Layout(layout.expect("Windows brings this layout"))
}

/// The key of a digit is named by it, whatever it writes.
pub(super) fn digit(digit: char, layout: Layout) -> Stroke {
    stroke(VIRTUAL_KEY(digit as u16), layout)
}

pub(super) fn layouts() -> Vec<Layout> {
    let mut all = [HKL::default(); 32];
    // SAFETY: the slice says how much room there is.
    let count = unsafe { GetKeyboardLayoutList(Some(&mut all)) };
    let count = usize::try_from(count).unwrap_or(0).min(all.len());
    all[..count].iter().copied().map(Layout).collect()
}

/// The key that writes this character without another one.
pub(super) fn key_for(character: char, layout: Layout) -> Option<VIRTUAL_KEY> {
    let mut units = [0; 2];
    let [unit] = *character.encode_utf16(&mut units) else {
        return None;
    };
    // SAFETY: only looks into the table of the layout.
    let found = unsafe { VkKeyScanExW(unit, layout.0) };
    let [code, others] = found.to_le_bytes();
    if others != 0 {
        return None;
    }
    // SAFETY: as above.
    let written = unsafe { MapVirtualKeyExW(code.into(), MAPVK_VK_TO_CHAR, Some(layout.0)) };
    // A dead key waits for the next one and writes nothing by itself.
    (written >> 31 == 0).then_some(VIRTUAL_KEY(code.into()))
}

pub(super) fn stroke(code: VIRTUAL_KEY, layout: Layout) -> Stroke {
    let table = MAPVK_VK_TO_VSC_EX;
    // SAFETY: only looks into the table of the layout.
    let scan = unsafe { MapVirtualKeyExW(code.0.into(), table, Some(layout.0)) };
    let apart = [
        VK_INSERT, VK_DELETE, VK_HOME, VK_END, VK_PRIOR, VK_NEXT, VK_UP, VK_DOWN, VK_LEFT,
        VK_RIGHT, VK_LWIN,
    ];
    Stroke {
        code,
        scan: (scan & 0xff) as u16,
        // Without it these would be the keys of the number pad.
        extended: apart.contains(&code),
    }
}

pub(super) fn key(stroke: Stroke, press: Press) -> Result<(), Error> {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if stroke.extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if press == Press::Up {
        flags |= KEYEVENTF_KEYUP;
    }
    send(&[keyboard(stroke.code, stroke.scan, flags)])
}

/// In one go: no key of the user comes between.
pub(super) fn text(text: &str) -> Result<(), Error> {
    let inputs: Vec<INPUT> = text
        .encode_utf16()
        .flat_map(|unit| {
            let up = KEYEVENTF_UNICODE | KEYEVENTF_KEYUP;
            [KEYEVENTF_UNICODE, up].map(|flags| keyboard(VIRTUAL_KEY(0), unit, flags))
        })
        .collect();
    if inputs.is_empty() {
        return Ok(());
    }
    send(&inputs)
}

fn keyboard(code: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: code,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: MARK,
            },
        },
    }
}

fn send(inputs: &[INPUT]) -> Result<(), Error> {
    // SAFETY: the slice is valid, and each entry has the fields its kind asks for.
    let taken = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if taken as usize == inputs.len() {
        return Ok(());
    }
    Err(Error::system(format!(
        "Windows took {taken} of {} inputs: {}",
        inputs.len(),
        windows::core::Error::from_thread()
    )))
}

/// Where the pointer is.
pub(super) fn where_is_the_pointer() -> Option<(i32, i32)> {
    let _pixels = RealPixels::new();
    let mut at = POINT::default();
    // SAFETY: the pointer is valid for the call.
    let known = unsafe { GetCursorPos(&mut at) };
    known.is_ok().then_some((at.x, at.y))
}

/// Whether the window that gets the keys takes input of this program.
pub(super) fn reaches_front() -> Result<(), Error> {
    // SAFETY: only asks for a handle.
    reaches(unsafe { GetForegroundWindow() })
}

/// The same for the window under the pointer.
pub(super) fn reaches_pointer() -> Result<(), Error> {
    let _pixels = RealPixels::new();
    let mut at = POINT::default();
    // SAFETY: the pointer is valid for the call.
    let window = unsafe {
        GetCursorPos(&mut at).map_err(Error::system)?;
        WindowFromPoint(at)
    };
    reaches(window)
}

/// Windows drops input for a program with higher rights without a word.
fn reaches(window: HWND) -> Result<(), Error> {
    if window.is_invalid() {
        return Ok(());
    }
    let mut process = 0;
    // SAFETY: the pointer is valid for the call.
    unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
    // SAFETY: only asks for this process.
    let own = rights(unsafe { GetCurrentProcessId() });
    // One that does not let itself be asked stands higher.
    match (rights(process), own) {
        (Some(its), Some(own)) if its <= own => Ok(()),
        _ => Err(Error::Unsupported {
            reason: "the window belongs to a program with higher rights, and Windows lets nobody else operate it".into(),
        }),
    }
}

/// How high a program stands, by Windows' own number.
fn rights(process: u32) -> Option<u32> {
    // Large enough for a label and its identifier, and aligned for both.
    let mut label = [0usize; 16];
    let mut length = 0;
    // SAFETY: the buffer says its size, and what Windows writes points into the buffer itself, which lives on here. Both
    // handles are closed.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
        let mut token = HANDLE::default();
        let opened = OpenProcessToken(process, TOKEN_QUERY, &mut token);
        let _ = CloseHandle(process);
        opened.ok()?;
        let read = GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(label.as_mut_ptr().cast()),
            size_of_val(&label) as u32,
            &mut length,
        );
        let _ = CloseHandle(token);
        read.ok()?;
        let sid = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let last = u32::from(*GetSidSubAuthorityCount(sid)).checked_sub(1)?;
        Some(*GetSidSubAuthority(sid, last))
    }
}

/// Whether the screen is locked. What Windows does not tell counts as locked.
pub(super) fn is_locked() -> bool {
    let mut info = windows::core::PWSTR::null();
    let mut length = 0;
    // SAFETY: Windows gives a buffer of the kind that was asked for, which is freed after it was read.
    unsafe {
        let asked = WTSQuerySessionInformationW(
            None,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut info,
            &mut length,
        );
        if asked.is_err() || info.is_null() {
            return true;
        }
        let whole = length as usize >= size_of::<WTSINFOEXW>();
        let unlocked = whole && {
            let info = info.0.cast::<WTSINFOEXW>().read_unaligned();
            info.Level == 1
                && info.Data.WTSInfoExLevel1.SessionFlags.cast_unsigned() == WTS_SESSIONSTATE_UNLOCK
        };
        WTSFreeMemory(info.0.cast());
        !unlocked
    }
}

pub(super) fn this_thread() -> u32 {
    // SAFETY: only reads a number.
    unsafe { GetCurrentThreadId() }
}

pub(super) fn end_thread(thread: u32) {
    // SAFETY: the thread has a queue, because it listens. If it is gone, the call fails and nothing happens.
    let _ = unsafe { PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
}

/// A window nobody sees, which hears of a lock, and the hook that hears of the pointer. They belong to their thread.
pub(super) struct Ears {
    window: HWND,
}

thread_local! {
    /// Set anew when it may be gone. It belongs to the thread that listens.
    static HOOK: Cell<HHOOK> = const { Cell::new(HHOOK(std::ptr::null_mut())) };
}

/// Hears of the pointer from now on, in place of the hook that was there.
fn hook() -> Result<(), Error> {
    unhook();
    // SAFETY: the procedure lives as long as the program.
    let hook = unsafe {
        let program = HINSTANCE::from(GetModuleHandleW(None).map_err(Error::system)?);
        SetWindowsHookExW(WH_MOUSE_LL, Some(pointer), Some(program), 0).map_err(Error::system)?
    };
    HOOK.set(hook);
    Ok(())
}

fn unhook() {
    let hook = HOOK.replace(HHOOK::default());
    if !hook.is_invalid() {
        // SAFETY: made on this thread and used no more. If Windows took it away already, the call fails and nothing happens.
        let _ = unsafe { UnhookWindowsHookEx(hook) };
    }
}

impl Ears {
    pub(super) fn open() -> Result<Self, Error> {
        // The pointer is told in real pixels too.
        std::mem::forget(RealPixels::new());
        let name = w!("haex-desktop-control");
        // SAFETY: the class and its procedure live as long as the program. A second registration fails, and the first one stays.
        unsafe {
            let program = HINSTANCE::from(GetModuleHandleW(None).map_err(Error::system)?);
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(heard),
                hInstance: program,
                lpszClassName: name,
                ..Default::default()
            });
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                name,
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(program),
                None,
            )
            .map_err(Error::system)?;
            let ears = Self { window };
            WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION)
                .map_err(Error::system)?;
            hook()?;
            if SetTimer(Some(window), 1, COMPARE, None) == 0 {
                return Err(Error::system(windows::core::Error::from_thread()));
            }
            Ok(ears)
        }
    }

    /// Until the thread is told to end.
    pub(super) fn listen(&self) {
        let mut message = MSG::default();
        // SAFETY: the usual loop. It ends with WM_QUIT and on an error.
        unsafe {
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                DispatchMessageW(&message);
            }
        }
    }
}

impl Drop for Ears {
    fn drop(&mut self) {
        unhook();
        // SAFETY: made on this thread and used no more.
        unsafe {
            let _ = WTSUnRegisterSessionNotification(self.window);
            let _ = DestroyWindow(self.window);
        }
    }
}

unsafe extern "system" fn heard(window: HWND, kind: u32, what: WPARAM, more: LPARAM) -> LRESULT {
    match kind {
        WM_WTSSESSION_CHANGE => {
            let away = [
                WTS_SESSION_LOCK,
                WTS_SESSION_LOGOFF,
                WTS_CONSOLE_DISCONNECT,
                WTS_REMOTE_DISCONNECT,
            ];
            let away = away.iter().any(|one| *one as usize == what.0);
            let locked = away || (what.0 != WTS_SESSION_UNLOCK as usize && is_locked());
            watch::here(|watch| watch.told.ends.locked(locked));
        }
        WM_TIMER => {
            let untold = |at| watch::here(|watch| watch.told.seen(Instant::now(), at));
            if where_is_the_pointer().and_then(untold) == Some(true) {
                // If it fails, the next movement tries again. Until then the comparison goes on.
                let _ = hook();
            }
        }
        _ => {}
    }
    // SAFETY: hands on what came in.
    unsafe { DefWindowProcW(window, kind, what, more) }
}

fn foreign(what: u32) -> watch::Foreign {
    match what {
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
            watch::Foreign::Down(what)
        }
        WM_LBUTTONUP => watch::Foreign::Up(WM_LBUTTONDOWN),
        WM_RBUTTONUP => watch::Foreign::Up(WM_RBUTTONDOWN),
        WM_MBUTTONUP => watch::Foreign::Up(WM_MBUTTONDOWN),
        WM_XBUTTONUP => watch::Foreign::Up(WM_XBUTTONDOWN),
        _ => watch::Foreign::Other,
    }
}

unsafe extern "system" fn pointer(code: i32, what: WPARAM, more: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: with this code, Windows hands over a pointer to this structure.
        let told = unsafe { *(more.0 as *const MSLLHOOKSTRUCT) };
        let program = told.flags & LLMHF_INJECTED != 0;
        let own = program && told.dwExtraInfo == MARK;
        if program
            && !own
            && watch::here(|watch| watch.holds_back(foreign(what.0 as u32))) == Some(true)
        {
            // Goes no further.
            return LRESULT(1);
        }
        if what.0 == WM_MOUSEMOVE as usize {
            watch::here(|watch| watch.told.moved((told.pt.x, told.pt.y), own));
        }
    }
    // SAFETY: hands on what came in.
    unsafe { CallNextHookEx(None, code, what, more) }
}

/// Until it is dropped, this thread may use the objects of the shell.
struct Shell;

impl Shell {
    fn new() -> Result<Self, Error> {
        // SAFETY: each success is undone once when it is dropped.
        let begun = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        begun.ok().map_err(Error::system).map(|_| Self)
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        // SAFETY: belongs to the success in `new`.
        unsafe { CoUninitialize() };
    }
}

/// Everything the start menu shows.
pub(super) fn programs() -> Result<Vec<Program>, Error> {
    let _shell = Shell::new()?;
    let text = |item: &IShellItem, what| {
        // SAFETY: Windows gives a text that ends with a zero, which is freed after it was copied.
        unsafe {
            let name = item.GetDisplayName(what).ok()?;
            let text = name.to_string().ok();
            CoTaskMemFree(Some(name.0.cast_const().cast()));
            text
        }
    };
    let mut programs = Vec::new();
    // SAFETY: objects of the shell, used on the thread that made them.
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
            .map_err(Error::system)?;
        let all: IEnumShellItems = folder
            .BindToHandler(None, &BHID_EnumItems)
            .map_err(Error::system)?;
        loop {
            let mut item = [None];
            // At the end it succeeds and gives none.
            all.Next(&mut item, None).map_err(Error::system)?;
            let [Some(item)] = item else { break };
            let name = text(&item, SIGDN_NORMALDISPLAY);
            let id = text(&item, SIGDN_PARENTRELATIVEPARSING);
            if let (Some(name), Some(id)) = (name, id) {
                let names = vec![name];
                programs.push(Program { names, id });
            }
        }
    }
    Ok(programs)
}

pub(super) fn start(id: &str) -> Result<(), Error> {
    let _shell = Shell::new()?;
    let what: Vec<u16> = format!("shell:AppsFolder\\{id}\0").encode_utf16().collect();
    // SAFETY: the text ends with a zero and lives as long as the call.
    let done = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(what.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // Up to 32 it is an error, by an old custom.
    if done.0 as usize > 32 {
        return Ok(());
    }
    Err(Error::system(windows::core::Error::from_thread()))
}
