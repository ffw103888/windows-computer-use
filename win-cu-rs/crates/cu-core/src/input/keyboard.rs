//! Win32 keyboard driver: `SendInput(KEYEVENTF_UNICODE)`, RAII hotkeys, and IME auto-off.

use std::mem::size_of;
use std::time::Duration;

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, SendMessageTimeoutW, SMTO_ABORTIFHUNG,
};

use crate::error::{win32_err, CuResult};
use crate::input::guard::{HeldKey, InputGuard};

const WM_IME_CONTROL: u32 = 0x0283;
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

fn send_key_event(vk: u16, key_up: bool) -> CuResult<()> {
    let hw_vk = normalize_modifier_vk(vk);
    let scan = unsafe { MapVirtualKeyW(hw_vk as u32, MAPVK_VK_TO_VSC) as u16 };
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if is_extended_vk(hw_vk) {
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

/// Execute a shortcut chord (e.g. `&[vk::CTRL, vk::KEY_V]`), pressing in order and releasing
/// in reverse LIFO order via RAII `KeyHold` guards. Automatically disables IME first.
pub fn hotkey(keys: &[u16], guard: &InputGuard) -> CuResult<()> {
    guard.check_emergency()?;
    if keys.is_empty() {
        return Ok(());
    }
    disable_ime_on_foreground();
    let mut holds = Vec::with_capacity(keys.len());
    for &vk in keys {
        holds.push(guard.press(HeldKey::Key(vk))?);
        std::thread::sleep(Duration::from_millis(12));
    }
    std::thread::sleep(Duration::from_millis(20));
    // Drop holds in reverse order (LIFO)
    while holds.pop().is_some() {
        std::thread::sleep(Duration::from_millis(8));
    }
    Ok(())
}
