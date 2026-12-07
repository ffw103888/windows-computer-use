//! Win32 mouse driver: virtual-desktop absolute moves, relative moves (`MOUSEEVENTF_MOVE`),
//! modifier-guarded atomic drag (WPF/PS/CDR safe), and scroll.

use std::mem::size_of;
use std::time::Duration;

use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, MOUSE_EVENT_FLAGS,
};

use crate::dpi::virtual_screen_rect;
use crate::error::{win32_err, CuResult};
use crate::geometry::Point;
use crate::input::guard::{HeldKey, InputGuard};

const WHEEL_DELTA: i32 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

impl MouseButton {
    fn to_held_key(self) -> HeldKey {
        match self {
            MouseButton::Left => HeldKey::MouseLeft,
            MouseButton::Right => HeldKey::MouseRight,
            MouseButton::Middle => HeldKey::MouseMiddle,
        }
    }
}

fn send_mouse_input(dx: i32, dy: i32, mouse_data: u32, flags: MOUSE_EVENT_FLAGS) -> CuResult<()> {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let sent = unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
    if sent != 1 {
        return Err(win32_err("SendInput(mouse)"));
    }
    Ok(())
}

pub(crate) fn send_mouse_button(button: MouseButton, down: bool) -> CuResult<()> {
    let flags = match (button, down) {
        (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
        (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
        (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
    };
    send_mouse_input(0, 0, 0, flags)
}

/// Move cursor to physical pixel `p` across multi-monitor virtual desktop.
pub fn move_abs(p: Point) -> CuResult<()> {
    let vs = virtual_screen_rect();
    let w = (vs.width() - 1).max(1) as f64;
    let h = (vs.height() - 1).max(1) as f64;
    let nx = (((p.x - vs.left) as f64 * 65535.0) / w)
        .round()
        .clamp(0.0, 65535.0) as i32;
    let ny = (((p.y - vs.top) as f64 * 65535.0) / h)
        .round()
        .clamp(0.0, 65535.0) as i32;
    send_mouse_input(
        nx,
        ny,
        0,
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    )
}

/// Pure Win32 relative mouse movement (`MOUSEEVENTF_MOVE` without `ABSOLUTE`)
/// for 3D viewports, CAD orbit, games, and RDP relative pointers.
pub fn move_rel(
    dx: i32,
    dy: i32,
    steps: u32,
    duration_ms: u64,
    guard: &InputGuard,
) -> CuResult<()> {
    guard.check_emergency()?;
    let steps = steps.max(1);
    let sleep_ms = if steps > 1 && duration_ms > 0 {
        duration_ms / steps as u64
    } else {
        0
    };
    let mut acc_x = 0i32;
    let mut acc_y = 0i32;
    for i in 1..=steps {
        guard.check_emergency()?;
        let target_x = (dx as f64 * i as f64 / steps as f64).round() as i32;
        let target_y = (dy as f64 * i as f64 / steps as f64).round() as i32;
        let step_dx = target_x - acc_x;
        let step_dy = target_y - acc_y;
        acc_x = target_x;
        acc_y = target_y;
        if step_dx != 0 || step_dy != 0 {
            send_mouse_input(step_dx, step_dy, 0, MOUSEEVENTF_MOVE)?;
        }
        if sleep_ms > 0 {
            std::thread::sleep(Duration::from_millis(sleep_ms));
        }
    }
    Ok(())
}

/// Click at physical pixel `p` with optional held modifier keys (RAII guarded).
pub fn click(
    p: Point,
    button: MouseButton,
    clicks: u32,
    modifiers: &[u16],
    hold_ms: u64,
    guard: &InputGuard,
) -> CuResult<()> {
    guard.check_emergency()?;
    let mut mod_holds = Vec::with_capacity(modifiers.len());
    for &vk in modifiers {
        mod_holds.push(guard.press(HeldKey::Key(vk))?);
    }
    move_abs(p)?;
    std::thread::sleep(Duration::from_millis(15));
    for _ in 0..clicks.max(1) {
        guard.check_emergency()?;
        let _btn_hold = guard.press(button.to_held_key())?;
        if hold_ms > 0 {
            std::thread::sleep(Duration::from_millis(hold_ms));
        } else {
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(_btn_hold);
        std::thread::sleep(Duration::from_millis(30));
    }
    while mod_holds.pop().is_some() {}
    Ok(())
}

/// Atomic modifier-guarded drag (`Space+Drag` pan, `Shift+Drag` constrain, Bezier handles, WPF drag).
pub fn drag(
    from: Point,
    to: Point,
    button: MouseButton,
    modifiers: &[u16],
    duration_ms: u64,
    guard: &InputGuard,
) -> CuResult<()> {
    guard.check_emergency()?;
    move_abs(from)?;
    std::thread::sleep(Duration::from_millis(25));
    let mut mod_holds = Vec::with_capacity(modifiers.len());
    for &vk in modifiers {
        mod_holds.push(guard.press(HeldKey::Key(vk))?);
    }
    if !modifiers.is_empty() {
        std::thread::sleep(Duration::from_millis(30));
    }
    let _btn_hold = guard.press(button.to_held_key())?;
    // WPF/WinUI 3/design-app drag-threshold nudge
    std::thread::sleep(Duration::from_millis(50));

    let steps = ((duration_ms / 16).max(6)) as u32;
    let step_sleep = Duration::from_millis((duration_ms / steps as u64).max(4));
    for i in 1..=steps {
        guard.check_emergency()?;
        let t = i as f64 / steps as f64;
        let x = from.x + ((to.x - from.x) as f64 * t).round() as i32;
        let y = from.y + ((to.y - from.y) as f64 * t).round() as i32;
        move_abs(Point::new(x, y))?;
        std::thread::sleep(step_sleep);
    }
    std::thread::sleep(Duration::from_millis(50));
    drop(_btn_hold);
    if !modifiers.is_empty() {
        std::thread::sleep(Duration::from_millis(25));
    }
    while mod_holds.pop().is_some() {}
    Ok(())
}

/// Vertical/horizontal mouse wheel scroll (positive `delta_y` = scroll UP / zoom IN).
pub fn scroll(delta_y: i32, delta_x: i32) -> CuResult<()> {
    if delta_y != 0 {
        send_mouse_input(0, 0, (delta_y * WHEEL_DELTA) as u32, MOUSEEVENTF_WHEEL)?;
    }
    if delta_x != 0 {
        send_mouse_input(0, 0, (delta_x * WHEEL_DELTA) as u32, MOUSEEVENTF_HWHEEL)?;
    }
    Ok(())
}
