//! Low-level keyboard hook on its own thread: blocks digital W/A/S/D while analog
//! mode is live and catches the pause key, also when a game is in front. The
//! callback only touches atomics, so it never delays the rest of the keyboard.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Diagnostics::Debug::Beep;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, SetWindowsHookExW, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, MSG,
    WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
};

/// Paused by the user.
pub static PAUSED: AtomicBool = AtomicBool::new(false);
/// Set by the engine while the sensors and the virtual controller both work, so a
/// fault hands the normal keys back instead of leaving W/A/S/D dead.
pub static LIVE: AtomicBool = AtomicBool::new(false);
pub static BLOCK: AtomicBool = AtomicBool::new(true);
pub static PAUSE_VK: AtomicU32 = AtomicU32::new(0x77);
pub static SOUND: AtomicBool = AtomicBool::new(true);
pub static HOOK_FAILED: AtomicBool = AtomicBool::new(false);

static PAUSE_HELD: AtomicBool = AtomicBool::new(false);
/// Bit per key (W, A, S, D): its press reached Windows, so its release must too.
static PASSED: AtomicU32 = AtomicU32::new(0);

pub fn toggle_pause() {
    let paused = !PAUSED.fetch_xor(true, Relaxed);
    if SOUND.load(Relaxed) {
        // Beep blocks for its duration, so it can't run in the callback.
        std::thread::spawn(move || unsafe { Beep(if paused { 440 } else { 880 }, 90) });
    }
}

fn wasd_bit(scan: u32, extended: bool) -> Option<u32> {
    if extended {
        return None;
    }
    [0x11, 0x1E, 0x1F, 0x20].iter().position(|&s| s == scan).map(|i| 1 << i)
}

/// Whether to swallow this W/A/S/D event, and the new passed-down bits.
fn decide(bit: u32, down: bool, blocking: bool, passed: u32) -> (bool, u32) {
    match (down, blocking) {
        // Autorepeat of a key held since before blocking began is swallowed as well,
        // but its bit stays set so the release still goes through.
        (true, true) => (true, passed),
        (true, false) => (false, passed | bit),
        (false, _) => (passed & bit == 0, passed & !bit),
    }
}

unsafe extern "system" fn callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let k = &*(lparam as *const KBDLLHOOKSTRUCT);
        let down = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        if k.vkCode == PAUSE_VK.load(Relaxed) {
            if down && !PAUSE_HELD.swap(true, Relaxed) {
                toggle_pause();
            } else if !down {
                PAUSE_HELD.store(false, Relaxed);
            }
            return 1;
        }
        if let Some(bit) = wasd_bit(k.scanCode, k.flags & LLKHF_EXTENDED != 0) {
            let blocking = BLOCK.load(Relaxed) && LIVE.load(Relaxed) && !PAUSED.load(Relaxed);
            let (swallow, passed) = decide(bit, down, blocking, PASSED.load(Relaxed));
            PASSED.store(passed, Relaxed);
            if swallow {
                return 1;
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

pub fn start() {
    std::thread::Builder::new()
        .name("hook".into())
        .spawn(|| unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(callback), GetModuleHandleW(std::ptr::null()), 0);
            if hook.is_null() {
                HOOK_FAILED.store(true, Relaxed);
                return;
            }
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {}
        })
        .expect("start hook thread");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_press_and_release_are_both_swallowed() {
        let (s, p) = decide(1, true, true, 0);
        assert!(s);
        assert_eq!(decide(1, false, true, p), (true, 0));
        // Paused while held: the game never saw the press, so it doesn't get the release.
        assert_eq!(decide(1, false, false, p), (true, 0));
    }

    #[test]
    fn key_held_before_blocking_gets_its_release() {
        let (s, p) = decide(2, true, false, 0);
        assert!(!s);
        let (s, p) = decide(2, true, true, p);
        assert!(s);
        assert_eq!(decide(2, false, true, p), (false, 0));
    }

    #[test]
    fn only_plain_wasd() {
        assert_eq!(wasd_bit(0x11, false), Some(1));
        assert_eq!(wasd_bit(0x20, false), Some(8));
        assert_eq!(wasd_bit(0x20, true), None);
        assert_eq!(wasd_bit(0x12, false), None);
    }
}
