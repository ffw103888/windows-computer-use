//! Click-through visual HUD overlay excluded from screen capture (`WDA_EXCLUDEFROMCAPTURE`).
//!
//! Creates a topmost, non-activating, mouse-transparent layered window on a dedicated Win32
//! message-pump thread and sets `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` before ever
//! showing it so DXGI, WGC, PrintWindow, OCR, and pixel-diff never see the overlay.

use std::ffi::c_void;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, PeekMessageW, PostMessageW,
    PostQuitMessage, RegisterClassW, SetWindowDisplayAffinity, ShowWindow, TranslateMessage,
    UpdateLayeredWindow, HTTRANSPARENT, MA_NOACTIVATE, MSG, PM_REMOVE, SW_HIDE, SW_SHOWNOACTIVATE,
    ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_DESTROY, WM_MOUSEACTIVATE, WM_NCHITTEST,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP,
};

use crate::dpi::init_dpi_awareness;
use crate::error::{win32_err, CuError, CuResult};
use crate::geometry::Rect;

const WM_HUD_UPDATE: u32 = WM_APP + 1;
const WM_HUD_CLEAR: u32 = WM_APP + 2;
const WM_HUD_QUIT: u32 = WM_APP + 3;

#[derive(Debug, Clone, Copy)]
struct HudCommand {
    rect: Rect,
    border_rgba: [u8; 4],
    border_px: u32,
    expires_at: Instant,
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Render a premultiplied-BGRA hollow rectangle border into a `w x h` buffer.
pub(crate) fn render_border_premul_bgra(w: u32, h: u32, border_px: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
    let a = rgba[3] as u32;
    let pr = ((rgba[0] as u32 * a) / 255) as u8;
    let pg = ((rgba[1] as u32 * a) / 255) as u8;
    let pb = ((rgba[2] as u32 * a) / 255) as u8;
    let pa = rgba[3];

    let b = border_px.max(1);
    for y in 0..h {
        let on_y_edge = y < b || y >= h.saturating_sub(b);
        for x in 0..w {
            if on_y_edge || x < b || x >= w.saturating_sub(b) {
                let off = ((y * w + x) * 4) as usize;
                buf[off] = pb;
                buf[off + 1] = pg;
                buf[off + 2] = pr;
                buf[off + 3] = pa;
            }
        }
    }
    buf
}

unsafe fn paint_layered_rect(hwnd: HWND, cmd: HudCommand) -> CuResult<()> {
    let w = cmd.rect.width().max(2) as u32;
    let h = cmd.rect.height().max(2) as u32;
    let pixels = render_border_premul_bgra(w, h, cmd.border_px, cmd.border_rgba);

    let mem_dc: HDC = CreateCompatibleDC(HDC::default());
    if mem_dc.is_invalid() {
        return Err(win32_err("CreateCompatibleDC(HUD)"));
    }

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32), // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    let hbmp: HBITMAP = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
        .map_err(|_| win32_err("CreateDIBSection(HUD)"))?;
    if bits_ptr.is_null() {
        let _ = DeleteObject(hbmp);
        let _ = DeleteDC(mem_dc);
        return Err(CuError::Capture(
            "CreateDIBSection returned null bits".into(),
        ));
    }

    std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits_ptr as *mut u8, pixels.len());

    let old_obj = SelectObject(mem_dc, hbmp);
    let dst_pt = POINT {
        x: cmd.rect.left,
        y: cmd.rect.top,
    };
    let size = SIZE {
        cx: w as i32,
        cy: h as i32,
    };
    let src_pt = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };

    let res = UpdateLayeredWindow(
        hwnd,
        HDC::default(),
        Some(&dst_pt),
        Some(&size),
        mem_dc,
        Some(&src_pt),
        COLORREF(0),
        Some(&blend),
        ULW_ALPHA,
    );
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

    SelectObject(mem_dc, old_obj);
    let _ = DeleteObject(hbmp);
    let _ = DeleteDC(mem_dc);

    res.map_err(|_| win32_err("UpdateLayeredWindow(HUD)"))
}

unsafe extern "system" fn hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        // Guarantee complete click-through and zero focus stealing beyond WS_EX_TRANSPARENT.
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Handle to a background click-through HUD window excluded from capture (`WDA_EXCLUDEFROMCAPTURE`).
pub struct HudOverlay {
    hwnd: isize,
    tx: mpsc::Sender<HudCommand>,
    thread: Option<JoinHandle<()>>,
}

impl HudOverlay {
    /// Spawn the dedicated HUD message-pump thread and create the click-through overlay window.
    /// Fails safely if `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` cannot be enforced.
    pub fn spawn() -> CuResult<Self> {
        let (init_tx, init_rx) = mpsc::channel::<CuResult<isize>>();
        let (cmd_tx, cmd_rx) = mpsc::channel::<HudCommand>();

        let handle = std::thread::Builder::new()
            .name("win-cu-hud".into())
            .spawn(move || {
                let created = unsafe { Self::create_window() };
                let hwnd = match created {
                    Ok(h) => {
                        let _ = init_tx.send(Ok(h.0 as isize));
                        h
                    }
                    Err(e) => {
                        let _ = init_tx.send(Err(e));
                        return;
                    }
                };

                let mut active_expiry: Option<Instant> = None;
                let mut msg = MSG::default();
                loop {
                    // Drain any pending messages without blocking indefinitely so auto-hide timers fire.
                    let mut quit = false;
                    while unsafe {
                        PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool()
                    } {
                        match msg.message {
                            WM_HUD_UPDATE => {
                                while let Ok(cmd) = cmd_rx.try_recv() {
                                    active_expiry = Some(cmd.expires_at);
                                    let _ = unsafe { paint_layered_rect(hwnd, cmd) };
                                }
                            }
                            WM_HUD_CLEAR => {
                                active_expiry = None;
                                let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
                            }
                            WM_HUD_QUIT => {
                                quit = true;
                                break;
                            }
                            _ => unsafe {
                                let _ = TranslateMessage(&msg);
                                DispatchMessageW(&msg);
                            },
                        }
                    }
                    if quit {
                        break;
                    }
                    if let Some(exp) = active_expiry {
                        if Instant::now() >= exp {
                            active_expiry = None;
                            let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
                        }
                    }
                    std::thread::sleep(Duration::from_millis(16));
                }
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            })
            .map_err(|e| CuError::Capture(format!("failed to spawn HUD thread: {e}")))?;

        let hwnd = init_rx
            .recv_timeout(Duration::from_secs(3))
            .map_err(|_| CuError::Capture("timed out waiting for HUD window creation".into()))??;

        Ok(Self {
            hwnd,
            tx: cmd_tx,
            thread: Some(handle),
        })
    }

    unsafe fn create_window() -> CuResult<HWND> {
        // Ensure Per-Monitor DPI Awareness V2 on the HUD thread before creating the window so
        // physical pixel coordinates align with DXGI/WGC captures on mixed-DPI monitors.
        let _ = init_dpi_awareness();
        let hinst = GetModuleHandleW(None).map_err(|_| win32_err("GetModuleHandleW"))?;
        let class_name = wide_null("WinCuRsHudOverlay");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(hud_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
            ..Default::default()
        };
        // Ignore ERROR_CLASS_ALREADY_EXISTS across multiple spawns in the same process.
        let _ = RegisterClassW(&wc);

        let ex_style =
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        let hwnd = CreateWindowExW(
            ex_style,
            PCWSTR::from_raw(class_name.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            HWND::default(),
            None,
            hinst,
            None,
        )
        .map_err(|_| win32_err("CreateWindowExW(HUD)"))?;

        // Critical invariant: enforce WDA_EXCLUDEFROMCAPTURE BEFORE ever showing the HUD so
        // DXGI/WGC/PrintWindow/OCR/pixel_diff can never observe the overlay.
        if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_err() {
            let _ = DestroyWindow(hwnd);
            return Err(win32_err(
                "SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)",
            ));
        }
        Ok(hwnd)
    }

    pub fn hwnd(&self) -> isize {
        self.hwnd
    }

    /// Highlight `rect` with a translucent RGBA border (`[R, G, B, A]`) for `duration`.
    pub fn highlight(&self, rect: Rect, border_rgba: [u8; 4], border_px: u32, duration: Duration) {
        if !rect.is_valid() {
            return;
        }
        let cmd = HudCommand {
            rect,
            border_rgba,
            border_px: border_px.max(1),
            expires_at: Instant::now() + duration,
        };
        if self.tx.send(cmd).is_ok() {
            unsafe {
                let _ = PostMessageW(
                    HWND(self.hwnd as *mut c_void),
                    WM_HUD_UPDATE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    /// Immediately hide the HUD highlight.
    pub fn clear(&self) {
        unsafe {
            let _ = PostMessageW(
                HWND(self.hwnd as *mut c_void),
                WM_HUD_CLEAR,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

impl Drop for HudOverlay {
    fn drop(&mut self) {
        unsafe {
            let _ = PostMessageW(
                HWND(self.hwnd as *mut c_void),
                WM_HUD_QUIT,
                WPARAM(0),
                LPARAM(0),
            );
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_border_premul_bgra_draws_edges_and_keeps_center_transparent() {
        let buf = render_border_premul_bgra(10, 10, 2, [0xFF, 0x80, 0x00, 0x80]);
        assert_eq!(buf.len(), 10 * 10 * 4);
        // Top-left border pixel (0, 0) is premultiplied BGRA with alpha=0x80.
        assert_eq!(buf[3], 0x80);
        assert!(buf[2] > 0); // R channel non-zero
                             // Center pixel (5, 5) must be fully transparent (0, 0, 0, 0).
        let center = (5 * 10 + 5) * 4;
        assert_eq!(&buf[center..center + 4], &[0, 0, 0, 0]);
    }
}
