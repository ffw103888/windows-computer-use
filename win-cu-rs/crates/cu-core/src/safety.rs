//! Physical kill-switch & safety guardrails.
//!
//! Triggers emergency abort when:
//! 1. Cursor is slammed to top-left corner `(0, 0)` (<= 1px), OR
//! 2. `Pause` key (`VK_PAUSE`) is pressed, OR
//! 3. `Ctrl + Alt + Shift + Q` is pressed simultaneously.

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use crate::error::{CuError, CuResult};

const VK_PAUSE: i32 = 0x13;
const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12; // Alt
const VK_Q: i32 = 0x51;

#[inline]
fn key_down(vk: i32) -> bool {
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

/// Returns `Some(reason)` if any physical kill-switch is currently active.
pub fn kill_switch_reason() -> Option<&'static str> {
    if key_down(VK_PAUSE) {
        return Some("Pause key pressed");
    }
    if key_down(VK_CONTROL) && key_down(VK_MENU) && key_down(VK_SHIFT) && key_down(VK_Q) {
        return Some("Ctrl+Alt+Shift+Q pressed");
    }
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_ok() && pt.x <= 1 && pt.y <= 1 {
        return Some("Cursor moved to top-left kill-switch corner (0,0)");
    }
    None
}

/// Check physical kill-switch and return `Err(CuError::EmergencyStop)` if triggered.
pub fn check_kill_switch() -> CuResult<()> {
    if let Some(reason) = kill_switch_reason() {
        return Err(CuError::EmergencyStop(reason.to_string()));
    }
    Ok(())
}
