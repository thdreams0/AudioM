//! Soundboard keys that work while another window has the focus.
//!
//! Windows tells a low-level keyboard hook about every key of the desktop. The
//! hook only looks: it does not block the key for other programs. Keys pressed
//! while audioM itself has the focus are left to the window, so one press never
//! counts twice.
//!
//! No extra crate: the few functions of user32 and kernel32 are declared here.

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::OnceLock;

    use eframe::egui;

    const WH_KEYBOARD_LL: i32 = 13;
    const WM_KEYDOWN: u32 = 0x0100;
    const WM_SYSKEYDOWN: u32 = 0x0104;

    /// True while the audioM window has the focus: the window then reads the keys.
    static FOCUSED: AtomicBool = AtomicBool::new(true);
    static SENDER: OnceLock<Sender<&'static str>> = OnceLock::new();
    static CONTEXT: OnceLock<egui::Context> = OnceLock::new();

    const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    const LETTERS: [&str; 26] = [
        "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S",
        "T", "U", "V", "W", "X", "Y", "Z",
    ];
    const FUNCTIONS: [&str; 24] = [
        "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14",
        "F15", "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
    ];

    /// Name that the settings keep for a Windows virtual-key code, or None.
    /// The names are the same ones the window gives, so a key keeps working in
    /// both cases.
    fn name_of(vk: u32) -> Option<&'static str> {
        Some(match vk {
            0x08 => "Backspace",
            0x0D => "Enter",
            0x20 => "Space",
            0x21 => "PageUp",
            0x22 => "PageDown",
            0x23 => "End",
            0x24 => "Home",
            0x25 => "Left",
            0x26 => "Up",
            0x27 => "Right",
            0x28 => "Down",
            0x2D => "Insert",
            0x2E => "Delete",
            0x30..=0x39 => DIGITS[(vk - 0x30) as usize],
            0x41..=0x5A => LETTERS[(vk - 0x41) as usize],
            0x60..=0x69 => DIGITS[(vk - 0x60) as usize],
            0x6B => "Plus",
            0x6D => "Minus",
            0x6E => "Period",
            0x6F => "Slash",
            0x70..=0x87 => FUNCTIONS[(vk - 0x70) as usize],
            0xBA => "Semicolon",
            0xBB => "Equals",
            0xBC => "Comma",
            0xBD => "Minus",
            0xBE => "Period",
            0xBF => "Slash",
            0xC0 => "Backtick",
            0xDB => "OpenBracket",
            0xDC => "Backslash",
            0xDD => "CloseBracket",
            0xDE => "Quote",
            // Escape, Tab, the modifiers and the number pad star stay out
            _ => return None,
        })
    }

    #[repr(C)]
    struct KbdLlHookStruct {
        vk_code: u32,
        scan_code: u32,
        flags: u32,
        time: u32,
        extra_info: usize,
    }

    #[link(name = "user32")]
    extern "system" {
        fn SetWindowsHookExW(id: i32, proc: Proc, module: isize, thread: u32) -> isize;
        fn CallNextHookEx(hook: isize, code: i32, wparam: usize, lparam: isize) -> isize;
        fn UnhookWindowsHookEx(hook: isize) -> i32;
        fn GetMessageW(msg: *mut std::ffi::c_void, window: isize, first: u32, last: u32) -> i32;
        fn GetAsyncKeyState(key: i32) -> i16;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> isize;
    }

    type Proc = unsafe extern "system" fn(i32, usize, isize) -> isize;

    /// True when no Shift, Ctrl, Alt or Windows key is held: a key with a
    /// modifier belongs to the program in front.
    fn modifiers_up() -> bool {
        // Shift, Ctrl, Alt, left Windows, right Windows, Caps Lock
        const KEYS: [i32; 6] = [0x10, 0x11, 0x12, 0x5B, 0x5C, 0x14];
        KEYS.iter().all(|&key| unsafe { GetAsyncKeyState(key) } >= 0)
    }

    unsafe extern "system" fn keyboard_proc(code: i32, wparam: usize, lparam: isize) -> isize {
        let down = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        // The callback runs on the hook thread: keep it short and never touch the window.
        if code >= 0 && down && !FOCUSED.load(Ordering::Relaxed) {
            let key = &*(lparam as *const KbdLlHookStruct);
            if let Some(name) = name_of(key.vk_code) {
                if modifiers_up() {
                    if let Some(sender) = SENDER.get() {
                        let _ = sender.send(name);
                    }
                    if let Some(ctx) = CONTEXT.get() {
                        ctx.request_repaint();
                    }
                }
            }
        }
        CallNextHookEx(0, code, wparam, lparam)
    }

    /// Installs the hook and returns the names of the keys pressed in other
    /// programs, in order. None when Windows refuses the hook.
    pub fn start(ctx: egui::Context) -> Option<Receiver<&'static str>> {
        let (sender, receiver) = channel();
        if SENDER.set(sender).is_err() {
            return None;
        }
        let _ = CONTEXT.set(ctx);
        let (ready_sender, ready) = channel();
        std::thread::spawn(move || unsafe {
            let hook = SetWindowsHookExW(
                WH_KEYBOARD_LL,
                keyboard_proc,
                GetModuleHandleW(std::ptr::null()),
                0,
            );
            let installed = hook != 0;
            let _ = ready_sender.send(installed);
            if !installed {
                return;
            }
            // Windows removes a hook of a thread that stops reading its messages.
            let mut message = [0usize; 16];
            while GetMessageW(message.as_mut_ptr().cast(), 0, 0, 0) > 0 {}
            UnhookWindowsHookEx(hook);
        });
        match ready.recv() {
            Ok(true) => Some(receiver),
            _ => None,
        }
    }

    /// Tells the hook whether the window reads the keys itself.
    pub fn set_focused(focused: bool) {
        FOCUSED.store(focused, Ordering::Relaxed);
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn keys_get_the_same_names_as_in_the_window() {
            assert_eq!(name_of(0x41), Some("A"));
            assert_eq!(name_of(0x30), Some("0"));
            assert_eq!(name_of(0x60), Some("0")); // number pad
            assert_eq!(name_of(0x70), Some("F1"));
            assert_eq!(name_of(0x24), Some("Home"));
            assert_eq!(name_of(0x2E), Some("Delete"));
            assert_eq!(name_of(0x6B), Some("Plus"));
            assert_eq!(name_of(0x10), None); // Shift
            assert_eq!(name_of(0x1B), None); // Escape
            assert_eq!(name_of(0x09), None); // Tab
        }

        #[test]
        fn every_name_round_trips_through_egui() {
            for vk in 0..=0xFF {
                if let Some(name) = name_of(vk) {
                    assert_eq!(egui::Key::from_name(name).map(|k| k.name()), Some(name));
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::sync::mpsc::Receiver;

    use eframe::egui;

    pub fn start(_: egui::Context) -> Option<Receiver<&'static str>> {
        None
    }

    pub fn set_focused(_: bool) {}
}

pub use imp::{set_focused, start};
