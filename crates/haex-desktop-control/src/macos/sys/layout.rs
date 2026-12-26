//! What the keys of the user's keyboard write.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::time::Duration;

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_core_foundation::{CFData, CFRetained, CFString, CFType};
use tokio::sync::oneshot;

use crate::error::Error;

/// How long the main thread may be busy with something else.
const ANSWER: Duration = Duration::from_secs(1);
const COMMAND: u32 = 1;
const DOWN: u16 = 0;
const NO_DEAD_KEYS: u32 = 1;

// The crates do not have these.
#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyUnicodeKeyLayoutData: &'static CFString;
    /// Belongs to the caller. Only for the main thread.
    fn TISCopyCurrentKeyboardLayoutInputSource() -> Option<NonNull<CFType>>;
    /// Belongs to the source. Only for the main thread.
    fn TISGetInputSourceProperty(source: &CFType, name: &CFString) -> *const c_void;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: *const c_void,
        code: u16,
        action: u16,
        modifiers: u32,
        keyboard: u32,
        options: u32,
        dead: &mut u32,
        room: usize,
        length: &mut usize,
        units: *mut u16,
    ) -> i32;
}

/// The keyboard as the user has it set at the moment.
pub(in crate::macos) struct Layout {
    /// As the system gave it, in eights so that it lies in memory as the system wants it.
    data: Vec<u64>,
    keyboard: u32,
}

impl Layout {
    /// The system tells it only to the main thread, and a program that asks from another one hangs or crashes.
    pub(in crate::macos) async fn now() -> Result<Self, Error> {
        if let Some(main) = MainThreadMarker::new() {
            return read(main);
        }
        let (tell, told) = oneshot::channel();
        DispatchQueue::main().exec_async(move || {
            let main = MainThreadMarker::new();
            let _ = tell.send(main.map_or_else(|| Err(unknown()), read));
        });
        match tokio::time::timeout(ANSWER, told).await {
            Ok(Ok(layout)) => layout,
            _ => Err(Error::system(
                "the main thread of this program does not answer, and macOS tells only there which key writes a character",
            )),
        }
    }

    pub(in crate::macos) fn key_for(&self, character: char, with_command: bool) -> Option<u16> {
        // The keys of a number pad write the same as others, which come first.
        let pad = 65..=92;
        let mut room = [0; 2];
        let wanted = &*character.encode_utf16(&mut room);
        (0..128)
            .filter(|code| !pad.contains(code))
            .find(|code| self.writes(*code, with_command) == wanted)
    }

    fn writes(&self, code: u16, with_command: bool) -> Vec<u16> {
        let mut units = [0; 4];
        let (mut dead, mut length) = (0, 0);
        let modifiers = if with_command { COMMAND } else { 0 };
        // SAFETY: the data is a whole layout of the system, and there is as much room as is said.
        let answer = unsafe {
            UCKeyTranslate(
                self.data.as_ptr().cast(),
                code,
                DOWN,
                modifiers,
                self.keyboard,
                NO_DEAD_KEYS,
                &mut dead,
                units.len(),
                &mut length,
                units.as_mut_ptr(),
            )
        };
        let length = if answer == 0 { length } else { 0 };
        units[..length.min(units.len())].to_vec()
    }
}

fn unknown() -> Error {
    Error::system("macOS does not tell which keyboard the user has")
}

fn read(_: MainThreadMarker) -> Result<Layout, Error> {
    // SAFETY: on the main thread. The source belongs to this function, and its data is copied while the source is there.
    let (bytes, keyboard) = unsafe {
        let source = TISCopyCurrentKeyboardLayoutInputSource().ok_or_else(unknown)?;
        let source = CFRetained::from_raw(source);
        let data = TISGetInputSourceProperty(&source, kTISPropertyUnicodeKeyLayoutData);
        let data = data.cast::<CFData>().as_ref().ok_or_else(unknown)?;
        (data.to_vec(), u32::from(LMGetKbdType()))
    };
    if bytes.is_empty() {
        return Err(unknown());
    }
    let eights = bytes.chunks(8).map(|part| {
        let mut eight = [0; 8];
        eight[..part.len()].copy_from_slice(part);
        u64::from_ne_bytes(eight)
    });
    Ok(Layout {
        data: eights.collect(),
        keyboard,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The main thread of the tests waits for them and answers nobody. A program like that gets an error and does not hang.
    #[tokio::test]
    async fn without_a_main_thread_there_is_an_error() {
        let begun = std::time::Instant::now();
        assert!(Layout::now().await.is_err());
        assert!(begun.elapsed() < ANSWER * 3, "{:?}", begun.elapsed());
    }
}
