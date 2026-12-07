//! GDI `BitBlt` + `PrintWindow(PW_RENDERFULLCONTENT)` fallback capture backend.
//!
//! Works reliably across multi-monitor negative coordinates, hybrid GPUs, and RDP sessions.
//! All GDI handles (`HDC`, memory `HDC`, `HBITMAP`) are RAII-guarded, `HBITMAP` is deselected
//! before `GetDIBits`, alpha bytes are normalized to 255, and `PrintWindow` probes window
//! responsiveness via `SendMessageTimeoutW(WM_NULL, SMTO_ABORTIFHUNG)` and crops from
//! `GetWindowRect` to `DWMWA_EXTENDED_FRAME_BOUNDS` to eliminate shadow-border coordinate drift.

use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::{
    GetDesktopWindow, GetWindowRect, IsIconic, IsWindow, SendMessageTimeoutW, SMTO_ABORTIFHUNG,
    WM_NULL,
};

const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;
const WINDOW_LIVENESS_TIMEOUT_MS: u32 = 500;

use crate::dpi::init_dpi_awareness;
use crate::error::{win32_err, CuError, CuResult};
use crate::geometry::Rect;

use super::{CaptureBackend, RawFrame};

struct WindowDcGuard {
    hwnd: HWND,
    hdc: HDC,
}
impl Drop for WindowDcGuard {
    fn drop(&mut self) {
        if !self.hdc.is_invalid() {
            unsafe {
                ReleaseDC(self.hwnd, self.hdc);
            }
        }
    }
}

struct MemDcGuard(HDC);
impl Drop for MemDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct BitmapGuard(HBITMAP);
impl Drop for BitmapGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }
}

pub(crate) fn force_opaque_alpha(bgra: &mut [u8]) {
    for px in bgra.chunks_exact_mut(4) {
        px[3] = 255;
    }
}

/// Crop a top-down 32bpp BGRA buffer rendered at `src_rect` (`GetWindowRect`) down to
/// `target_rect` (`DWMWA_EXTENDED_FRAME_BOUNDS`), returning `(cropped_bgra, actual_rect)`.
pub(crate) fn crop_bgra_region(
    src_bgra: &[u8],
    src_rect: Rect,
    target_rect: Rect,
) -> CuResult<(Vec<u8>, Rect)> {
    let src_w = src_rect.width();
    let src_h = src_rect.height();
    if src_w <= 0 || src_h <= 0 {
        return Err(CuError::Capture(format!(
            "invalid source rect: {src_rect:?}"
        )));
    }
    let dx = (target_rect.left - src_rect.left).clamp(0, src_w);
    let dy = (target_rect.top - src_rect.top).clamp(0, src_h);
    let cw = target_rect.width().min(src_w - dx);
    let ch = target_rect.height().min(src_h - dy);
    if cw <= 0 || ch <= 0 {
        return Err(CuError::Capture(format!(
            "target rect {target_rect:?} does not intersect window rect {src_rect:?}"
        )));
    }
    let actual_rect = Rect::new(
        src_rect.left + dx,
        src_rect.top + dy,
        src_rect.left + dx + cw,
        src_rect.top + dy + ch,
    );
    if dx == 0 && dy == 0 && cw == src_w && ch == src_h {
        return Ok((src_bgra.to_vec(), actual_rect));
    }
    let src_stride = (src_w as usize) * 4;
    let dst_stride = (cw as usize) * 4;
    let mut out = vec![0u8; dst_stride * (ch as usize)];
    for row in 0..(ch as usize) {
        let src_off = (dy as usize + row) * src_stride + (dx as usize) * 4;
        let dst_off = row * dst_stride;
        out[dst_off..dst_off + dst_stride]
            .copy_from_slice(&src_bgra[src_off..src_off + dst_stride]);
    }
    Ok((out, actual_rect))
}

pub struct GdiBackend;

impl GdiBackend {
    pub fn new() -> CuResult<Self> {
        init_dpi_awareness()?;
        Ok(Self)
    }
}

impl CaptureBackend for GdiBackend {
    fn name(&self) -> &'static str {
        "gdi"
    }

    fn capture(&mut self, region: Rect) -> CuResult<RawFrame> {
        let w = region.width();
        let h = region.height();
        if w <= 0 || h <= 0 {
            return Err(CuError::Capture(format!("invalid GDI region: {region:?}")));
        }

        unsafe {
            let desktop_hwnd = GetDesktopWindow();
            let screen_dc = GetDC(desktop_hwnd);
            if screen_dc.is_invalid() {
                return Err(win32_err("GetDC"));
            }
            let _screen_guard = WindowDcGuard {
                hwnd: desktop_hwnd,
                hdc: screen_dc,
            };

            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_invalid() {
                return Err(win32_err("CreateCompatibleDC"));
            }
            let _mem_guard = MemDcGuard(mem_dc);

            let hbmp = CreateCompatibleBitmap(screen_dc, w, h);
            if hbmp.is_invalid() {
                return Err(win32_err("CreateCompatibleBitmap"));
            }
            let _bmp_guard = BitmapGuard(hbmp);

            let old_obj = SelectObject(mem_dc, hbmp);
            if old_obj.is_invalid() {
                return Err(win32_err("SelectObject"));
            }

            let blt_res = BitBlt(
                mem_dc,
                0,
                0,
                w,
                h,
                screen_dc,
                region.left,
                region.top,
                SRCCOPY,
            );
            // Win32 requires HBITMAP to be deselected from mem_dc BEFORE calling GetDIBits.
            SelectObject(mem_dc, old_obj);

            if blt_res.is_err() {
                return Err(win32_err("BitBlt"));
            }

            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let stride = (w as u32) * 4;
            let mut data = vec![0u8; (stride * (h as u32)) as usize];
            let lines = GetDIBits(
                mem_dc,
                hbmp,
                0,
                h as u32,
                Some(data.as_mut_ptr() as *mut c_void),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            if lines == 0 {
                return Err(win32_err("GetDIBits"));
            }
            force_opaque_alpha(&mut data);
            Ok(RawFrame {
                width: w as u32,
                height: h as u32,
                stride,
                data,
                region,
            })
        }
    }
}

/// Capture an individual window (including GPU-composited / occluded windows) via
/// `PrintWindow(PW_RENDERFULLCONTENT)` as a higher-fidelity fallback over raw `BitBlt`.
///
/// Proactively checks `IsIconic` and `SendMessageTimeoutW(WM_NULL, SMTO_ABORTIFHUNG)` so
/// hung windows never block the caller, renders at `GetWindowRect`, and crops cleanly to
/// `region` (typically `DWMWA_EXTENDED_FRAME_BOUNDS`) to avoid 7px shadow-border drift.
pub fn capture_window_print(hwnd: isize, region: Rect) -> CuResult<RawFrame> {
    init_dpi_awareness()?;
    let h = HWND(hwnd as *mut c_void);
    if hwnd == 0 || !unsafe { IsWindow(h).as_bool() } {
        return Err(CuError::WindowNotFound(format!("invalid hwnd {hwnd}")));
    }
    if unsafe { IsIconic(h).as_bool() } {
        return Err(CuError::Capture(format!(
            "cannot PrintWindow minimized hwnd {hwnd}"
        )));
    }
    if region.width() <= 0 || region.height() <= 0 {
        return Err(CuError::Capture(format!(
            "invalid PrintWindow region: {region:?}"
        )));
    }

    unsafe {
        // Hung-window liveness guard before calling PrintWindow.
        let alive = SendMessageTimeoutW(
            h,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            WINDOW_LIVENESS_TIMEOUT_MS,
            None,
        );
        if alive.0 == 0 {
            return Err(CuError::Capture(format!(
                "hwnd {hwnd} is unresponsive to WM_NULL within {WINDOW_LIVENESS_TIMEOUT_MS}ms"
            )));
        }

        let mut wr = RECT::default();
        GetWindowRect(h, &mut wr).map_err(|_| win32_err("GetWindowRect"))?;
        let win_rect = Rect::new(wr.left, wr.top, wr.right, wr.bottom);
        let win_w = win_rect.width();
        let win_h = win_rect.height();
        if win_w <= 0 || win_h <= 0 {
            return Err(CuError::Capture(format!(
                "zero-sized window rect {win_rect:?} for hwnd {hwnd}"
            )));
        }

        let win_dc = GetDC(h);
        if win_dc.is_invalid() {
            return Err(win32_err("GetDC(hwnd)"));
        }
        let _win_guard = WindowDcGuard {
            hwnd: h,
            hdc: win_dc,
        };

        let mem_dc = CreateCompatibleDC(win_dc);
        if mem_dc.is_invalid() {
            return Err(win32_err("CreateCompatibleDC"));
        }
        let _mem_guard = MemDcGuard(mem_dc);

        let hbmp = CreateCompatibleBitmap(win_dc, win_w, win_h);
        if hbmp.is_invalid() {
            return Err(win32_err("CreateCompatibleBitmap"));
        }
        let _bmp_guard = BitmapGuard(hbmp);

        let old_obj = SelectObject(mem_dc, hbmp);
        if old_obj.is_invalid() {
            return Err(win32_err("SelectObject(PrintWindow)"));
        }
        let printed = PrintWindow(h, mem_dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool();
        // Deselect before GetDIBits per Win32 contract.
        SelectObject(mem_dc, old_obj);
        if !printed {
            return Err(win32_err("PrintWindow(PW_RENDERFULLCONTENT)"));
        }

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: win_w,
                biHeight: -win_h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let full_stride = (win_w as u32) * 4;
        let mut full_data = vec![0u8; (full_stride * (win_h as u32)) as usize];
        let lines = GetDIBits(
            mem_dc,
            hbmp,
            0,
            win_h as u32,
            Some(full_data.as_mut_ptr() as *mut c_void),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        if lines == 0 {
            return Err(win32_err("GetDIBits(PrintWindow)"));
        }
        force_opaque_alpha(&mut full_data);

        let (cropped, actual_rect) = crop_bgra_region(&full_data, win_rect, region)?;
        let out_w = actual_rect.width() as u32;
        let out_h = actual_rect.height() as u32;
        Ok(RawFrame {
            width: out_w,
            height: out_h,
            stride: out_w * 4,
            data: cropped,
            region: actual_rect,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn print_window_rejects_invalid_hwnd() {
        let err = capture_window_print(0, Rect::new(0, 0, 64, 64)).unwrap_err();
        assert!(matches!(err, CuError::WindowNotFound(_)));
    }

    #[test]
    fn crop_bgra_aligns_extended_bounds_inside_window_rect() {
        // Simulate a 20x16 GetWindowRect with a 7px invisible left/right/bottom DWM shadow border.
        let win_rect = Rect::new(100, 50, 120, 66);
        let ext_rect = Rect::new(107, 50, 113, 59); // 6x9 visible content
        let mut full = vec![0u8; 20 * 16 * 4];
        // Mark pixel (x=107, y=50) -> local (7, 0) with unique BGRA (11, 22, 33, 255).
        let idx = 7 * 4;
        full[idx..idx + 4].copy_from_slice(&[11, 22, 33, 255]);

        let (cropped, actual) = crop_bgra_region(&full, win_rect, ext_rect).unwrap();
        assert_eq!(actual, ext_rect);
        assert_eq!(cropped.len(), 6 * 9 * 4);
        assert_eq!(&cropped[0..4], &[11, 22, 33, 255]);
    }
}
