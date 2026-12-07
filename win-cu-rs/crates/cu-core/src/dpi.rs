//! Per-Monitor DPI Aware V2 initialization and coordinate scaling helpers.

use once_cell::sync::OnceCell;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::error::CuResult;
use crate::geometry::{Point, Rect};

static DPI_INIT: OnceCell<()> = OnceCell::new();

/// Enable Per-Monitor DPI Aware V2 once per process.
/// Must be called before any window geometry or screen capture calls.
pub fn init_dpi_awareness() -> CuResult<()> {
    DPI_INIT.get_or_init(|| unsafe {
        // Ignore error if already set by host/manifest (e.g. ERROR_ACCESS_DENIED).
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    });
    Ok(())
}

/// Return DPI scale factor for `hwnd` (e.g. `1.0`, `1.25`, `1.5`, `2.0`).
pub fn window_scale_factor(hwnd: isize) -> CuResult<f32> {
    init_dpi_awareness()?;
    let dpi = unsafe { GetDpiForWindow(HWND(hwnd as *mut core::ffi::c_void)) };
    if dpi == 0 {
        return Ok(1.0);
    }
    Ok(dpi as f32 / 96.0)
}

pub fn physical_to_logical(p: Point, scale: f32) -> Point {
    let s = if scale <= 0.0 { 1.0 } else { scale };
    Point {
        x: (p.x as f32 / s).round() as i32,
        y: (p.y as f32 / s).round() as i32,
    }
}

pub fn logical_to_physical(p: Point, scale: f32) -> Point {
    let s = if scale <= 0.0 { 1.0 } else { scale };
    Point {
        x: (p.x as f32 * s).round() as i32,
        y: (p.y as f32 * s).round() as i32,
    }
}

/// Return the bounding rectangle of the entire virtual desktop across all monitors.
pub fn virtual_screen_rect() -> Rect {
    let _ = init_dpi_awareness();
    unsafe {
        let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        Rect::new(left, top, left + w, top + h)
    }
}

/// Return the primary monitor rectangle in physical pixels.
pub fn primary_monitor_rect() -> Rect {
    let _ = init_dpi_awareness();
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN);
        let h = GetSystemMetrics(SM_CYSCREEN);
        Rect::new(0, 0, w, h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpi_scaling_math() {
        let p = Point::new(150, 300);
        assert_eq!(physical_to_logical(p, 1.5), Point::new(100, 200));
        assert_eq!(logical_to_physical(Point::new(100, 200), 1.5), p);
    }

    #[test]
    fn screen_metrics_valid() {
        init_dpi_awareness().unwrap();
        let primary = primary_monitor_rect();
        assert!(
            primary.is_valid(),
            "primary monitor rect must be valid: {primary:?}"
        );
        let virt = virtual_screen_rect();
        assert!(
            virt.is_valid(),
            "virtual screen rect must be valid: {virt:?}"
        );
    }
}
