//! Win32 keyboard driver: `SendInput(KEYEVENTF_UNICODE)`, RAII hotkeys, and IME auto-off.

use std::mem::size_of;
use std::time::Duration;

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MAPVK_VK_TO_VSC_EX,
    VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, SendMessageTimeoutW, SMTO_ABORTIFHUNG,
};

use crate::error::{win32_err, CuResult};
use crate::input::guard::{HeldKey, InputGuard};

const WM_IME_CONTROL: u32 = 0x0283;
const IMC_GETOPENSTATUS: usize = 0x0005;
const IMC_SETOPENSTATUS: usize = 0x0006;

pub mod vk {
    pub const BACKSPACE: u16 = 0x08;
    pub const TAB: u16 = 0x09;
    pub const ENTER: u16 = 0x0D;
    pub const SHIFT: u16 = 0x10;
    pub const CTRL: u16 = 0x11;
    pub const ALT: u16 = 0x12;
    pub const PAUSE: u16 = 0x13;
    pub const ESC: u16 = 0x1B;
    pub const SPACE: u16 = 0x20;
    pub const PAGE_UP: u16 = 0x21;
    pub const PAGE_DOWN: u16 = 0x22;
    pub const END: u16 = 0x23;
    pub const HOME: u16 = 0x24;
    pub const LEFT: u16 = 0x25;
    pub const UP: u16 = 0x26;
    pub const RIGHT: u16 = 0x27;
    pub const DOWN: u16 = 0x28;
    pub const INSERT: u16 = 0x2D;
    pub const DELETE: u16 = 0x2E;
    pub const KEY_A: u16 = 0x41;
    pub const KEY_C: u16 = 0x43;
    pub const KEY_V: u16 = 0x56;
    pub const KEY_Z: u16 = 0x5A;
}

fn is_extended_vk(vk: u16) -> bool {
    matches!(
        vk,
        0x21..=0x28 | 0x2C..=0x2E | 0x5B..=0x5D | 0x6F | 0xA3 | 0xA5
    )
}

/// Fallback hardware AT set-1 scan codes for navigation/extended keys when `MapVirtualKeyW`
/// returns 0 on non-US or headless layouts.
fn fallback_extended_scan_code(vk: u16) -> u16 {
    match vk {
        0x21 => 0x49, // PageUp
        0x22 => 0x51, // PageDown
        0x23 => 0x4F, // End
        0x24 => 0x47, // Home
        0x25 => 0x4B, // Left
        0x26 => 0x48, // Up
        0x27 => 0x4D, // Right
        0x28 => 0x50, // Down
        0x2C => 0x37, // PrintScreen
        0x2D => 0x52, // Insert
        0x2E => 0x53, // Delete
        0x5B => 0x5B, // LWin
        0x5C => 0x5C, // RWin
        0x5D => 0x5D, // Apps
        0x6F => 0x35, // Divide
        0xA3 => 0x1D, // RCtrl
        0xA5 => 0x38, // RAlt
        _ => 0,
    }
}

fn normalize_modifier_vk(vk: u16) -> u16 {
    // WinUI 3 / DirectInput / XAML apps inspect left-hand modifier VKs (VK_LSHIFT/VK_LCONTROL/VK_LMENU).
    // Sending the left-hand VK with its hardware scan code sets BOTH VK_L* and generic VK_* states.
    match vk {
        0x10 => 0xA0, // VK_SHIFT   -> VK_LSHIFT
        0x11 => 0xA2, // VK_CONTROL -> VK_LCONTROL
        0x12 => 0xA4, // VK_MENU    -> VK_LMENU
        other => other,
    }
}

/// Resolve `(hw_vk, scan_code, is_extended)` for a Win32 virtual key so native C++/MFC apps
/// (e.g. CorelDRAW) receive the exact extended-key flag + hardware scan code for `VK_DELETE`,
/// arrows, `Insert`/`Home`/`End`/`PageUp`/`PageDown`, and modifiers.
pub fn key_event_spec(vk: u16) -> (u16, u16, bool) {
    let hw_vk = normalize_modifier_vk(vk);
    let raw_ex = unsafe { MapVirtualKeyW(hw_vk as u32, MAPVK_VK_TO_VSC_EX) };
    let mut scan = (raw_ex & 0x00FF) as u16;
    if scan == 0 {
        scan = unsafe { MapVirtualKeyW(hw_vk as u32, MAPVK_VK_TO_VSC) as u16 };
    }
    if scan == 0 {
        scan = fallback_extended_scan_code(hw_vk);
    }
    let prefix = (raw_ex & 0xFF00) as u16;
    let extended = is_extended_vk(hw_vk) || prefix == 0xE000 || prefix == 0xE100;
    (hw_vk, scan, extended)
}

fn send_key_event(vk: u16, key_up: bool) -> CuResult<()> {
    let (hw_vk, scan, extended) = key_event_spec(vk);
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(hw_vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let sent = unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
    if sent != 1 {
        return Err(win32_err("SendInput(keyboard)"));
    }
    Ok(())
}

pub(crate) fn send_vk_down(vk: u16) -> CuResult<()> {
    send_key_event(vk, false)
}

pub(crate) fn send_vk_up(vk: u16) -> CuResult<()> {
    send_key_event(vk, true)
}

/// Disable active Chinese/CJK IME composition on the foreground window before sending shortcuts.
/// Queries `IMC_GETOPENSTATUS` first and only sends `IMC_SETOPENSTATUS(0)` when the IME is
/// actually open, avoiding gratuitous IME state transitions that can swallow the next keystroke
/// in native C++/MFC apps such as CorelDRAW.
pub fn disable_ime_on_foreground() {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return;
        }
        let ime_wnd = ImmGetDefaultIMEWnd(fg);
        if ime_wnd.is_invalid() {
            return;
        }
        let mut open_status = 0usize;
        let queried = SendMessageTimeoutW(
            ime_wnd,
            WM_IME_CONTROL,
            WPARAM(IMC_GETOPENSTATUS),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            40,
            Some(&mut open_status),
        );
        if queried.0 != 0 && open_status == 0 {
            return;
        }
        let mut _result = 0usize;
        let _ = SendMessageTimeoutW(
            ime_wnd,
            WM_IME_CONTROL,
            WPARAM(IMC_SETOPENSTATUS),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            80,
            Some(&mut _result),
        );
        // Give TSF/IME a brief settle window so the immediately following SendInput is not swallowed.
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Type Unicode/Chinese/English text character-by-character via `SendInput(KEYEVENTF_UNICODE)`.
pub fn type_unicode(text: &str, guard: &InputGuard) -> CuResult<()> {
    guard.check_emergency()?;
    for unit in text.encode_utf16() {
        let down = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let up = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let sent = unsafe { SendInput(&[down, up], size_of::<INPUT>() as i32) };
        if sent != 2 {
            return Err(win32_err("SendInput(unicode)"));
        }
    }
    Ok(())
}

/// Execute a shortcut chord (e.g. `&[vk::CTRL, vk::KEY_V]`) with configurable inter-key and hold
/// timing, pressing in order and releasing in reverse LIFO order via RAII `KeyHold` guards.
pub fn hotkey_with_timing(
    keys: &[u16],
    key_delay_ms: u64,
    hold_ms: u64,
    post_delay_ms: u64,
    guard: &InputGuard,
) -> CuResult<()> {
    guard.check_emergency()?;
    if keys.is_empty() {
        return Ok(());
    }
    disable_ime_on_foreground();
    let mut holds = Vec::with_capacity(keys.len());
    for &vk in keys {
        holds.push(guard.press(HeldKey::Key(vk))?);
        if key_delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(key_delay_ms));
        }
    }
    if hold_ms > 0 {
        std::thread::sleep(Duration::from_millis(hold_ms));
    }
    // Drop holds in reverse order (LIFO) with clear inter-release spacing for MFC/Win32 message pumps.
    let release_gap = (key_delay_ms / 2).max(12);
    while holds.pop().is_some() {
        std::thread::sleep(Duration::from_millis(release_gap));
    }
    if post_delay_ms > 0 {
        std::thread::sleep(Duration::from_millis(post_delay_ms));
    }
    Ok(())
}

/// Execute a shortcut chord (e.g. `&[vk::CTRL, vk::KEY_V]`), pressing in order and releasing
/// in reverse LIFO order via RAII `KeyHold` guards. Automatically disables IME when open and
/// applies conservative 22ms/35ms/25ms pacing so back-to-back chords are not dropped by
/// heavyweight native apps (e.g. CorelDRAW, Photoshop).
pub fn hotkey(keys: &[u16], guard: &InputGuard) -> CuResult<()> {
    hotkey_with_timing(keys, 22, 35, 25, guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_keys_resolve_extended_flag_and_scan_code() {
        for (vk_code, expected_scan) in [
            (vk::DELETE, 0x53),
            (vk::INSERT, 0x52),
            (vk::HOME, 0x47),
            (vk::END, 0x4F),
            (vk::PAGE_UP, 0x49),
            (vk::PAGE_DOWN, 0x51),
            (vk::LEFT, 0x4B),
            (vk::UP, 0x48),
            (vk::RIGHT, 0x4D),
            (vk::DOWN, 0x50),
        ] {
            let (hw_vk, scan, extended) = key_event_spec(vk_code);
            assert_eq!(hw_vk, vk_code, "vk {vk_code:#x} should not be remapped");
            assert!(extended, "vk {vk_code:#x} must set KEYEVENTF_EXTENDEDKEY");
            assert_eq!(
                scan, expected_scan,
                "vk {vk_code:#x} must resolve hardware scan code {expected_scan:#x}"
            );
        }

        // Standard modifiers normalize to left-hand VKs and are not extended
        let (lctrl, _, ext) = key_event_spec(vk::CTRL);
        assert_eq!(lctrl, 0xA2);
        assert!(!ext);
        let (_, _, rctrl_ext) = key_event_spec(0xA3);
        assert!(rctrl_ext);
    }
}
