//! GDI `BitBlt` + top-down 32bpp `CreateDIBSection` fallback capture backend.
//!
//! Works reliably across multi-monitor negative coordinates, hybrid GPUs, and RDP sessions.

use std::ffi::c_void;

use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::GetDesktopWindow;

use crate::dpi::init_dpi_awareness;
use crate::error::{win32_err, CuError, CuResult};
use crate::geometry::Rect;

use super::{CaptureBackend, RawFrame};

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
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_invalid() {
                ReleaseDC(desktop_hwnd, screen_dc);
                return Err(win32_err("CreateCompatibleDC"));
            }

            let hbmp = CreateCompatibleBitmap(screen_dc, w, h);
            if hbmp.is_invalid() {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(desktop_hwnd, screen_dc);
                return Err(win32_err("CreateCompatibleBitmap"));
            }

            let old_obj = SelectObject(mem_dc, hbmp);
            if old_obj.is_invalid() {
                let _ = DeleteObject(hbmp);
                let _ = DeleteDC(mem_dc);
                ReleaseDC(desktop_hwnd, screen_dc);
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
            let frame_res = if blt_res.is_ok() {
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
                    Err(win32_err("GetDIBits"))
                } else {
                    Ok(RawFrame {
                        width: w as u32,
                        height: h as u32,
                        stride,
                        data,
                        region,
                    })
                }
            } else {
                Err(win32_err("BitBlt"))
            };

            SelectObject(mem_dc, old_obj);
            let _ = DeleteObject(hbmp);
            let _ = DeleteDC(mem_dc);
            ReleaseDC(desktop_hwnd, screen_dc);
            frame_res
        }
    }
}
