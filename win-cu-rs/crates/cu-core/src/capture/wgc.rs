//! Windows.Graphics.Capture (WGC) synchronous single-frame per-HWND capture backend (zero tokio).
//!
//! Uses `IGraphicsCaptureItemInterop::CreateForWindow` + `Direct3D11CaptureFramePool::CreateFreeThreaded`
//! + `FrameArrived` event signaled via `(Mutex<bool>, Condvar)` to capture occluded, GPU-composited,
//! and HDR windows accurately without requiring a WinRT `DispatcherQueue` or async runtime.

use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{IInspectable, Interface};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::{IDirect3DDevice, IDirect3DSurface};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic, IsWindow};

use crate::dpi::init_dpi_awareness;
use crate::error::{win32_err, CuError, CuResult};
use crate::geometry::Rect;

use super::gdi::{crop_bgra_region, force_opaque_alpha};
use super::{CaptureBackend, RawFrame};

const RPC_E_CHANGED_MODE: i32 = 0x80010106u32 as i32;
const WGC_FRAME_TIMEOUT: Duration = Duration::from_millis(1000);

/// Keep the process MTA alive so cached `IDirect3DDevice` and WinRT WGC factories never dangle.
fn ensure_wgc_mta_anchored() {
    static WGC_MTA: OnceLock<()> = OnceLock::new();
    WGC_MTA.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
        let _ = std::thread::Builder::new()
            .name("win-cu-wgc-mta".into())
            .spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                let _ = tx.send(());
                loop {
                    std::thread::park();
                }
            });
        let _ = rx.recv();
    });
}

/// Process-wide cached D3D11 + WinRT `IDirect3DDevice` reused across all per-HWND WGC captures.
/// Creating a fresh `D3D11CreateDevice` + `CreateDirect3D11DeviceFromDXGIDevice` per call leaked
/// ~6 kernel/DXGI handles per capture on WDDM GPU drivers (`v3.1.2` A/B audit finding).
///
/// The `Direct3D11CaptureFramePool` is deliberately *not* cached: a pool that already handed out a
/// capture session refuses a second `CreateCaptureSession` (E_UNEXPECTED / 0x8000FFFF), so it is
/// created per capture and closed explicitly by [`PoolCloser`] on the way out.
///
/// `item_cache` holds the `GraphicsCaptureItem` of the last captured HWND: `CreateForWindow`
/// retains one DWM handle per call, while the item itself is a reusable description of a window.
struct WgcSharedDevice {
    d3d_device: ID3D11Device,
    d3d_context: ID3D11DeviceContext,
    winrt_device: IDirect3DDevice,
    item_cache: Option<(isize, GraphicsCaptureItem)>,
}

// Safety: access is strictly serialized via `WGC_SHARED_DEVICE` mutex on MTA.
unsafe impl Send for WgcSharedDevice {}

impl Drop for WgcSharedDevice {
    fn drop(&mut self) {
        unsafe {
            self.d3d_context.ClearState();
            self.d3d_context.Flush();
        }
        let _ = self.winrt_device.Close();
    }
}

static WGC_SHARED_DEVICE: parking_lot::Mutex<Option<WgcSharedDevice>> =
    parking_lot::Mutex::new(None);

fn create_wgc_shared_device() -> CuResult<WgcSharedDevice> {
    let mut d3d_device: Option<ID3D11Device> = None;
    let mut d3d_context: Option<ID3D11DeviceContext> = None;
    let feature_levels = [
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            None,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut d3d_device),
            None,
            Some(&mut d3d_context),
        )
    }
    .map_err(|e| CuError::Capture(format!("WGC D3D11CreateDevice failed: {e}")))?;

    let d3d_device =
        d3d_device.ok_or_else(|| CuError::Capture("WGC missing D3D11 device".into()))?;
    let d3d_context =
        d3d_context.ok_or_else(|| CuError::Capture("WGC missing D3D11 context".into()))?;

    let dxgi_device: IDXGIDevice = d3d_device
        .cast()
        .map_err(|e| CuError::Capture(format!("WGC cast IDXGIDevice failed: {e}")))?;
    let winrt_inspectable =
        unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device) }.map_err(|e| {
            CuError::Capture(format!("CreateDirect3D11DeviceFromDXGIDevice failed: {e}"))
        })?;
    let winrt_device: IDirect3DDevice = winrt_inspectable
        .cast()
        .map_err(|e| CuError::Capture(format!("WGC cast IDirect3DDevice failed: {e}")))?;

    Ok(WgcSharedDevice {
        d3d_device,
        d3d_context,
        winrt_device,
        item_cache: None,
    })
}

/// Closes a per-capture frame pool. `CreateFreeThreaded` allocates DWM/DispatcherQueue resources
/// (~2.4 handles/call when left unclosed), so every capture must release its pool explicitly.
struct PoolCloser(Option<Direct3D11CaptureFramePool>);
impl Drop for PoolCloser {
    fn drop(&mut self) {
        if let Some(pool) = self.0.take() {
            let _ = pool.Close();
        }
    }
}

struct FrameCloser {
    surface: Option<IDirect3DSurface>,
    frame: Option<Direct3D11CaptureFrame>,
}
impl Drop for FrameCloser {
    fn drop(&mut self) {
        if let Some(s) = self.surface.take() {
            let _ = s.Close();
        }
        if let Some(f) = self.frame.take() {
            let _ = f.Close();
        }
    }
}

struct ComMtaGuard {
    uninit: bool,
}
impl ComMtaGuard {
    fn enter() -> CuResult<Self> {
        unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            if hr.is_ok() {
                Ok(Self { uninit: true })
            } else if hr.0 == RPC_E_CHANGED_MODE {
                Ok(Self { uninit: false })
            } else {
                Err(CuError::Capture(format!(
                    "WGC CoInitializeEx(MTA) failed: hr={:#x}",
                    hr.0
                )))
            }
        }
    }
}
impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.uninit {
            unsafe { CoUninitialize() };
        }
    }
}

struct SessionCloser {
    event_token: Option<windows::Foundation::EventRegistrationToken>,
    session: Option<GraphicsCaptureSession>,
    pool: Option<Direct3D11CaptureFramePool>,
}
impl Drop for SessionCloser {
    fn drop(&mut self) {
        // Strict teardown order: revoke FrameArrived token -> Close the per-capture session.
        // The pool itself is released by `PoolCloser` afterwards, and the D3D context is flushed
        // last, so the session/pool handles are handed back before `capture_window_wgc` returns.
        if let (Some(pool), Some(token)) = (self.pool.as_ref(), self.event_token.take()) {
            let _ = pool.RemoveFrameArrived(token);
        }
        if let Some(s) = self.session.take() {
            let _ = s.Close();
        }
    }
}

/// Fast runtime check for whether Windows.Graphics.Capture is supported on this OS/session.
pub fn is_wgc_supported() -> bool {
    GraphicsCaptureSession::IsSupported().unwrap_or(false)
}

/// Capture a single frame of an individual window (`hwnd`) via `Windows.Graphics.Capture`
/// without requiring `tokio` or a `DispatcherQueue`, then crop cleanly to `region`
/// (typically `DWMWA_EXTENDED_FRAME_BOUNDS`).
pub fn capture_window_wgc(hwnd: isize, region: Rect) -> CuResult<RawFrame> {
    let cached = {
        let slot = WGC_SHARED_DEVICE.lock();
        slot.as_ref()
            .and_then(|d| d.item_cache.as_ref().map(|(h, _)| *h))
            == Some(hwnd)
    };
    let res = capture_window_wgc_impl(hwnd, region);
    if res.is_err() && cached {
        // The cached item is only valid while the window it describes lives. If a capture on a
        // cached item fails (recycled HWND, window recreated), drop it so the next call rebuilds.
        if let Some(dev) = WGC_SHARED_DEVICE.lock().as_mut() {
            dev.item_cache = None;
        }
    }
    res
}

fn capture_window_wgc_impl(hwnd: isize, region: Rect) -> CuResult<RawFrame> {
    init_dpi_awareness()?;
    let h = HWND(hwnd as *mut c_void);
    if hwnd == 0 || !unsafe { IsWindow(h).as_bool() } {
        return Err(CuError::WindowNotFound(format!("invalid hwnd {hwnd}")));
    }
    if unsafe { IsIconic(h).as_bool() } {
        return Err(CuError::Capture(format!(
            "cannot WGC-capture minimized hwnd {hwnd}"
        )));
    }
    if !region.is_valid() {
        return Err(CuError::Capture(format!("invalid WGC region: {region:?}")));
    }
    if !is_wgc_supported() {
        return Err(CuError::Capture(
            "Windows.Graphics.Capture is not supported in this session".into(),
        ));
    }

    ensure_wgc_mta_anchored();
    let _com = ComMtaGuard::enter()?;

    let mut wr = RECT::default();
    unsafe { GetWindowRect(h, &mut wr) }.map_err(|_| win32_err("GetWindowRect(WGC)"))?;
    let win_rect = Rect::new(wr.left, wr.top, wr.right, wr.bottom);
    if !win_rect.is_valid() {
        return Err(CuError::Capture(format!(
            "zero-sized window rect {win_rect:?} for hwnd {hwnd}"
        )));
    }

    // 1. Reuse the process-wide D3D11 + WinRT IDirect3DDevice, and one cached
    //    `GraphicsCaptureItem` per HWND: `CreateForWindow` retains ~1 DWM handle per call even when
    //    the item is dropped immediately (measured in the live stage probe), so items are cached
    //    for the window they describe instead of being rebuilt every capture.
    let mut dev_slot = WGC_SHARED_DEVICE.lock();
    let needs_init = match dev_slot.as_ref() {
        Some(dev) => unsafe { dev.d3d_device.GetDeviceRemovedReason() }.is_err(),
        None => true,
    };
    if needs_init {
        *dev_slot = Some(create_wgc_shared_device()?);
    }
    let shared = dev_slot.as_mut().unwrap();
    let item: GraphicsCaptureItem = match shared.item_cache.as_ref() {
        Some((cached_hwnd, cached)) if *cached_hwnd == hwnd => cached.clone(),
        _ => {
            let interop =
                windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                    .map_err(|e| {
                        CuError::Capture(format!("WGC IGraphicsCaptureItemInterop failed: {e}"))
                    })?;
            let fresh: GraphicsCaptureItem =
                unsafe { interop.CreateForWindow(h) }.map_err(|e| {
                    CuError::Capture(format!("WGC CreateForWindow({hwnd}) failed: {e}"))
                })?;
            shared.item_cache = Some((hwnd, fresh.clone()));
            fresh
        }
    };
    let size = item
        .Size()
        .map_err(|e| CuError::Capture(format!("WGC item.Size() failed: {e}")))?;
    if size.Width <= 0 || size.Height <= 0 {
        return Err(CuError::Capture(format!(
            "WGC item returned empty size {}x{}",
            size.Width, size.Height
        )));
    }

    // 2. One pool per capture: a pool that already handed out a session refuses a second
    // `CreateCaptureSession` (E_UNEXPECTED / 0x8000FFFF). `PoolCloser` releases the pool's
    // DWM/DispatcherQueue resources when this capture returns.
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &shared.winrt_device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        1,
        size,
    )
    .map_err(|e| CuError::Capture(format!("WGC CreateFreeThreaded failed: {e}")))?;
    let _pool_guard = PoolCloser(Some(pool.clone()));
    let d3d_device = &shared.d3d_device;
    let d3d_context = &shared.d3d_context;

    let ready = Arc::new((Mutex::new(false), Condvar::new()));
    let ready_cb = Arc::clone(&ready);
    let handler = TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
        move |_sender, _args| {
            // Never unwind across WinRT FFI boundaries; keep callback minimal (flag + notify only).
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let (lock, cvar) = &*ready_cb;
                if let Ok(mut arrived) = lock.lock() {
                    *arrived = true;
                    cvar.notify_one();
                }
            }));
            Ok(())
        },
    );
    let event_token = pool
        .FrameArrived(&handler)
        .map_err(|e| CuError::Capture(format!("WGC FrameArrived subscribe failed: {e}")))?;

    let session = pool
        .CreateCaptureSession(&item)
        .map_err(|e| CuError::Capture(format!("WGC CreateCaptureSession failed: {e}")))?;
    // Best-effort hide yellow capture border (Win11+) & cursor for clean OCR/pixel-diff.
    let _ = session.SetIsBorderRequired(false);
    let _ = session.SetIsCursorCaptureEnabled(false);

    let _closer = SessionCloser {
        event_token: Some(event_token),
        session: Some(session.clone()),
        pool: Some(pool.clone()),
    };

    session
        .StartCapture()
        .map_err(|e| CuError::Capture(format!("WGC StartCapture failed: {e}")))?;

    // 4. Wait synchronously on Condvar for the first frame.
    let deadline = Instant::now() + WGC_FRAME_TIMEOUT;
    let (lock, cvar) = &*ready;
    let mut arrived = lock
        .lock()
        .map_err(|_| CuError::Capture("WGC condvar mutex poisoned".into()))?;
    while !*arrived {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(CuError::Capture(format!(
                "WGC timed out after {}ms waiting for frame from hwnd {hwnd}",
                WGC_FRAME_TIMEOUT.as_millis()
            )));
        }
        let (guard, timeout_res) = cvar
            .wait_timeout(arrived, rem)
            .map_err(|_| CuError::Capture("WGC condvar wait poisoned".into()))?;
        arrived = guard;
        if timeout_res.timed_out() && !*arrived {
            return Err(CuError::Capture(format!(
                "WGC timed out after {}ms waiting for frame from hwnd {hwnd}",
                WGC_FRAME_TIMEOUT.as_millis()
            )));
        }
    }
    drop(arrived);

    let frame = pool
        .TryGetNextFrame()
        .map_err(|e| CuError::Capture(format!("WGC TryGetNextFrame failed: {e}")))?;
    let surface = frame
        .Surface()
        .map_err(|e| CuError::Capture(format!("WGC frame.Surface() failed: {e}")))?;
    let _frame_closer = FrameCloser {
        surface: Some(surface.clone()),
        frame: Some(frame),
    };
    let access: IDirect3DDxgiInterfaceAccess = surface.cast().map_err(|e| {
        CuError::Capture(format!("WGC cast IDirect3DDxgiInterfaceAccess failed: {e}"))
    })?;
    let src_tex: ID3D11Texture2D = unsafe { access.GetInterface() }
        .map_err(|e| CuError::Capture(format!("WGC GetInterface<ID3D11Texture2D> failed: {e}")))?;

    // 5. Copy GPU texture into CPU-readable staging texture and read BGRA rows.
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { src_tex.GetDesc(&mut desc) };
    let tex_w = desc.Width;
    let tex_h = desc.Height;
    if tex_w == 0 || tex_h == 0 {
        return Err(CuError::Capture("WGC captured empty texture".into()));
    }

    let mut staging_desc = desc;
    staging_desc.Usage = D3D11_USAGE_STAGING;
    staging_desc.BindFlags = 0;
    staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    staging_desc.MiscFlags = 0;

    let mut staging_tex: Option<ID3D11Texture2D> = None;
    unsafe { d3d_device.CreateTexture2D(&staging_desc, None, Some(&mut staging_tex)) }
        .map_err(|e| CuError::Capture(format!("WGC CreateTexture2D(staging) failed: {e}")))?;
    let staging_tex =
        staging_tex.ok_or_else(|| CuError::Capture("WGC staging texture is None".into()))?;

    unsafe {
        d3d_context.CopyResource(&staging_tex, &src_tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        d3d_context
            .Map(&staging_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| CuError::Capture(format!("WGC Map staging texture failed: {e}")))?;

        let row_bytes = (tex_w as usize) * 4;
        let pitch = mapped.RowPitch as usize;
        let mut full_data = vec![0u8; row_bytes * (tex_h as usize)];
        let src_ptr = mapped.pData as *const u8;
        for row in 0..(tex_h as usize) {
            let src_row = std::slice::from_raw_parts(src_ptr.add(row * pitch), row_bytes);
            let dst_off = row * row_bytes;
            full_data[dst_off..dst_off + row_bytes].copy_from_slice(src_row);
        }
        d3d_context.Unmap(&staging_tex, 0);
        drop(staging_tex);
        drop(src_tex);
        drop(access);
        d3d_context.ClearState();
        d3d_context.Flush();
        force_opaque_alpha(&mut full_data);

        // Align WGC texture origin (GetWindowRect top-left) with requested `region`.
        let tex_rect = Rect::new(
            win_rect.left,
            win_rect.top,
            win_rect.left + tex_w as i32,
            win_rect.top + tex_h as i32,
        );
        let (cropped, actual_rect) = crop_bgra_region(&full_data, tex_rect, region)?;
        let out_w = actual_rect.width() as u32;
        let out_h = actual_rect.height() as u32;
        let out = RawFrame {
            width: out_w,
            height: out_h,
            stride: out_w * 4,
            data: cropped,
            region: actual_rect,
        };

        // Strict teardown order: frame/surface -> capture session -> frame pool -> D3D flush.
        // The trailing `Flush` matters: D3D11 defers destruction of the resources a closed pool
        // still references, and only the flush hands those kernel handles back. Flushing before
        // the pool is closed (as the pre-`v3.1.4` code did) leaves ~1 handle per capture behind.
        drop(_frame_closer);
        drop(_closer);
        drop(_pool_guard);
        d3d_context.ClearState();
        d3d_context.Flush();
        Ok(out)
    }
}

/// Whole-screen `CaptureBackend` slot for WGC (per-HWND capture uses [`capture_window_wgc`]).
pub struct WgcBackend;

impl WgcBackend {
    pub fn new() -> CuResult<Self> {
        // Desktop-region capture uses DXGI Desktop Duplication first, then GDI fallback.
        // Per-window WGC capture is invoked directly via `capture_window_wgc(hwnd, region)`.
        Err(CuError::Capture(
            "WGC is used for per-HWND capture via capture_window_wgc; desktop chain uses DXGI->GDI"
                .into(),
        ))
    }
}

impl CaptureBackend for WgcBackend {
    fn name(&self) -> &'static str {
        "wgc"
    }

    fn capture(&mut self, _region: Rect) -> CuResult<RawFrame> {
        Err(CuError::Capture(
            "use capture_window_wgc for per-HWND WGC".into(),
        ))
    }
}

/// Privacy-safe, self-owned blank Win32 window created exclusively for the live WGC handle gate.
/// Never captures or inspects any user desktop window (e.g. IM/browser/password manager), never
/// steals keyboard focus (`SW_SHOWNOACTIVATE`), and destroys itself deterministically on `Drop`.
struct TempWgcGateWindow {
    hwnd: isize,
    region: Rect,
    stop_tx: Option<std::sync::mpsc::Sender<()>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl TempWgcGateWindow {
    fn spawn() -> CuResult<Self> {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
        use windows::Win32::Graphics::Dwm::DwmFlush;
        use windows::Win32::Graphics::Gdi::{
            BeginPaint, EndPaint, FillRect, GetSysColorBrush, UpdateWindow, COLOR_WINDOW,
            PAINTSTRUCT,
        };
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, PeekMessageW,
            RegisterClassW, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW, MSG, PM_REMOVE,
            SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WM_PAINT, WNDCLASSW, WS_OVERLAPPEDWINDOW,
            WS_VISIBLE,
        };

        unsafe extern "system" fn gate_wnd_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            if msg == WM_PAINT {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                if !hdc.is_invalid() {
                    let brush = GetSysColorBrush(COLOR_WINDOW);
                    let _ = FillRect(hdc, &ps.rcPaint, brush);
                    let _ = EndPaint(hwnd, &ps);
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<CuResult<(isize, Rect)>>(1);
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();

        let join = std::thread::Builder::new()
            .name("win-cu-wgc-gate-win".into())
            .spawn(move || {
                let class_name = format!(
                    "WinCuWgcGate_{}_{}\0",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos())
                        .unwrap_or(0)
                );
                let class_w: Vec<u16> = class_name.encode_utf16().collect();
                let title_w: Vec<u16> = "win-cu-rs WGC Gate\0".encode_utf16().collect();
                let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
                let wc = WNDCLASSW {
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(gate_wnd_proc),
                    hInstance: hinst.into(),
                    hbrBackground: unsafe { GetSysColorBrush(COLOR_WINDOW) },
                    lpszClassName: PCWSTR::from_raw(class_w.as_ptr()),
                    ..Default::default()
                };
                unsafe {
                    let _ = RegisterClassW(&wc);
                }
                let hwnd = unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        PCWSTR::from_raw(class_w.as_ptr()),
                        PCWSTR::from_raw(title_w.as_ptr()),
                        WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                        80,
                        80,
                        360,
                        260,
                        HWND::default(),
                        None,
                        hinst,
                        None,
                    )
                };
                let hwnd = match hwnd {
                    Ok(h) if !h.is_invalid() => h,
                    Ok(_) => {
                        let _ = ready_tx.send(Err(win32_err("CreateWindowExW(WGC gate)")));
                        return;
                    }
                    Err(_) => {
                        let _ = ready_tx.send(Err(win32_err("CreateWindowExW(WGC gate)")));
                        return;
                    }
                };
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    let _ = UpdateWindow(hwnd);
                }
                // Pump initial paint/DWM messages so DWM allocates a live redirect surface.
                let mut msg = MSG::default();
                for _ in 0..12 {
                    unsafe {
                        while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                        let _ = DwmFlush();
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }

                let mut wr = RECT::default();
                let rect = if unsafe { GetWindowRect(hwnd, &mut wr) }.is_ok() {
                    Rect::new(wr.left, wr.top, wr.right, wr.bottom)
                } else {
                    Rect::new(80, 80, 440, 340)
                };
                let _ = ready_tx.send(Ok((hwnd.0 as isize, rect)));

                while stop_rx.try_recv().is_err() {
                    unsafe {
                        while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            })
            .map_err(|e| {
                CuError::Capture(format!("failed to spawn WGC gate window thread: {e}"))
            })?;

        let (hwnd, region) = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| CuError::Capture("timed out waiting for WGC gate window".into()))??;

        Ok(Self {
            hwnd,
            region,
            stop_tx: Some(stop_tx),
            join: Some(join),
        })
    }
}

impl Drop for TempWgcGateWindow {
    fn drop(&mut self) {
        // Evict cached GraphicsCaptureItem for our ephemeral HWND before destroying it.
        if let Some(dev) = WGC_SHARED_DEVICE.lock().as_mut() {
            if dev.item_cache.as_ref().map(|(h, _)| *h) == Some(self.hwnd) {
                dev.item_cache = None;
            }
        }
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// Live per-capture handle-leak gate: spawns a privacy-safe, self-owned blank Win32 window and
/// performs `iters` full `CreateForWindow` + capture-session + `FrameArrived` + frame-close
/// cycles against it (never touching or capturing any user application window).
///
/// Exercises the complete per-call teardown path (including 2nd+ capture on the shared device so
/// `E_UNEXPECTED (0x8000FFFF)` and pool/D3D flush handle leaks are caught immediately). An `Err`
/// here is a real gate failure, never a silent skip: callers must fail the test.
pub fn verify_wgc_capture_handle_delta(iters: usize) -> CuResult<i64> {
    ensure_wgc_mta_anchored();
    let gate_win = TempWgcGateWindow::spawn()?;
    let hwnd = gate_win.hwnd;
    let region = gate_win.region;

    // One throwaway capture: first call pays one-time D3D device + cached GraphicsCaptureItem setup.
    capture_window_wgc(hwnd, region).map_err(|e| {
        CuError::Capture(format!(
            "live WGC gate warmup capture on self-owned hwnd {hwnd} failed: {e}"
        ))
    })?;

    let h_before = crate::fault_inject::current_process_handle_count()
        .ok_or_else(|| CuError::Capture("GetProcessHandleCount failed".into()))?
        as i64;
    for i in 0..iters {
        let frame = capture_window_wgc(hwnd, region).map_err(|e| {
            CuError::Capture(format!(
                "live WGC gate capture {}/{iters} on self-owned hwnd {hwnd} failed: {e}",
                i + 1
            ))
        })?;
        if frame.data.is_empty() || frame.width == 0 || frame.height == 0 {
            return Err(CuError::Capture(format!(
                "live WGC gate capture {}/{iters} on self-owned hwnd {hwnd} produced an empty frame",
                i + 1
            )));
        }
        drop(frame);
    }
    let h_after = crate::fault_inject::current_process_handle_count()
        .ok_or_else(|| CuError::Capture("GetProcessHandleCount failed".into()))?
        as i64;
    tracing::debug!(
        hwnd,
        iters,
        delta = h_after - h_before,
        "live WGC handle gate finished on self-owned test window"
    );
    Ok(h_after - h_before)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wgc_rejects_invalid_hwnd() {
        let err = capture_window_wgc(0, Rect::new(0, 0, 64, 64)).unwrap_err();
        assert!(matches!(err, CuError::WindowNotFound(_)));
    }

    #[test]
    fn wgc_shared_device_is_reused_and_pools_close_cleanly() {
        ensure_wgc_mta_anchored();
        let _com = match ComMtaGuard::enter() {
            Ok(c) => c,
            Err(_) => return,
        };
        let sz1 = windows::Graphics::SizeInt32 {
            Width: 320,
            Height: 240,
        };
        let mut dev_slot = WGC_SHARED_DEVICE.lock();
        if dev_slot.is_none() {
            match create_wgc_shared_device() {
                Ok(d) => *dev_slot = Some(d),
                Err(_) => return,
            }
        }
        let dev = dev_slot.as_mut().unwrap();
        // Two sequential pools on the reused device: each must be creatable (proves the shared
        // device stays healthy) and each `PoolCloser` must release its own resources.
        for _ in 0..2 {
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &dev.winrt_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                1,
                sz1,
            )
            .expect("CreateFreeThreaded on reused shared device");
            drop(PoolCloser(Some(pool)));
        }
    }

    #[test]
    fn wgc_self_owned_window_supports_consecutive_captures_without_e_unexpected() {
        if std::env::var_os("WIN_CU_SKIP_LIVE_WGC_GATE").is_some()
            || !is_wgc_supported()
            || !crate::window::is_thread_on_input_desktop()
        {
            eprintln!("SKIP live WGC consecutive capture test (non-DWM/secondary desktop or WIN_CU_SKIP_LIVE_WGC_GATE set)");
            return;
        }
        ensure_wgc_mta_anchored();
        let win = TempWgcGateWindow::spawn().expect("spawn self-owned WGC test window");
        for attempt in 1..=3 {
            let frame = capture_window_wgc(win.hwnd, win.region).unwrap_or_else(|e| {
                panic!("WGC capture #{attempt} failed (E_UNEXPECTED regression?): {e}")
            });
            assert!(frame.width > 0 && frame.height > 0);
            assert!(!frame.data.is_empty());
        }
    }
}
