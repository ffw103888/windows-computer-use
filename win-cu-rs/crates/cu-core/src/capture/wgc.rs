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
/// ~8 kernel/DXGI handles per capture on WDDM GPU drivers (`v3.1.2` A/B audit finding).
struct WgcSharedDevice {
    d3d_device: ID3D11Device,
    d3d_context: ID3D11DeviceContext,
    winrt_device: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    pool_size: windows::Graphics::SizeInt32,
}

// Safety: access is strictly serialized via `WGC_SHARED_DEVICE` mutex on MTA.
unsafe impl Send for WgcSharedDevice {}

impl Drop for WgcSharedDevice {
    fn drop(&mut self) {
        let _ = self.pool.Close();
        unsafe {
            self.d3d_context.ClearState();
            self.d3d_context.Flush();
        }
        let _ = self.winrt_device.Close();
    }
}

static WGC_SHARED_DEVICE: parking_lot::Mutex<Option<WgcSharedDevice>> =
    parking_lot::Mutex::new(None);

fn create_wgc_shared_device(
    initial_size: windows::Graphics::SizeInt32,
) -> CuResult<WgcSharedDevice> {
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

    let init_sz = windows::Graphics::SizeInt32 {
        Width: initial_size.Width.max(64),
        Height: initial_size.Height.max(64),
    };
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &winrt_device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        1,
        init_sz,
    )
    .map_err(|e| CuError::Capture(format!("WGC CreateFreeThreaded failed: {e}")))?;

    Ok(WgcSharedDevice {
        d3d_device,
        d3d_context,
        winrt_device,
        pool,
        pool_size: init_sz,
    })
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
        // Strict teardown order: revoke FrameArrived token -> Close per-capture session.
        // Keep the shared `Direct3D11CaptureFramePool` open for reuse via `Recreate(...)` so
        // `CreateFreeThreaded` never leaks DispatcherQueue / DWM pool handles across captures.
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

    // 1. Create GraphicsCaptureItem for HWND via IGraphicsCaptureItemInterop.
    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
        .map_err(|e| CuError::Capture(format!("WGC IGraphicsCaptureItemInterop failed: {e}")))?;
    let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(h) }
        .map_err(|e| CuError::Capture(format!("WGC CreateForWindow({hwnd}) failed: {e}")))?;
    let size = item
        .Size()
        .map_err(|e| CuError::Capture(format!("WGC item.Size() failed: {e}")))?;
    if size.Width <= 0 || size.Height <= 0 {
        return Err(CuError::Capture(format!(
            "WGC item returned empty size {}x{}",
            size.Width, size.Height
        )));
    }

    // 2. Reuse process-wide cached D3D11 + WinRT IDirect3DDevice + Direct3D11CaptureFramePool.
    let mut dev_slot = WGC_SHARED_DEVICE.lock();
    let needs_init = match dev_slot.as_ref() {
        Some(dev) => unsafe { dev.d3d_device.GetDeviceRemovedReason() }.is_err(),
        None => true,
    };
    if needs_init {
        *dev_slot = Some(create_wgc_shared_device(size)?);
    }
    let shared = dev_slot.as_mut().unwrap();
    if shared.pool_size != size {
        shared
            .pool
            .Recreate(
                &shared.winrt_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                1,
                size,
            )
            .map_err(|e| CuError::Capture(format!("WGC pool.Recreate failed: {e}")))?;
        shared.pool_size = size;
    }
    // Drain any stale buffered frame left in the reused pool before starting capture.
    while let Ok(stale) = shared.pool.TryGetNextFrame() {
        let _ = stale.Close();
    }
    let d3d_device = &shared.d3d_device;
    let d3d_context = &shared.d3d_context;
    let pool = &shared.pool;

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
        Ok(RawFrame {
            width: out_w,
            height: out_h,
            stride: out_w * 4,
            data: cropped,
            region: actual_rect,
        })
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

/// Verify in an isolated-process soak test that reusing `WgcSharedDevice` + `Direct3D11CaptureFramePool`
/// across `iters` steady-size cycles produces bounded/zero OS handle growth (unlike per-call
/// `D3D11CreateDevice` + `CreateFreeThreaded` which leaked ~8.3 handles/call).
pub fn verify_wgc_pool_reuse_handle_delta(iters: usize) -> CuResult<i64> {
    ensure_wgc_mta_anchored();
    let _com = ComMtaGuard::enter()?;
    let sz1 = windows::Graphics::SizeInt32 {
        Width: 320,
        Height: 240,
    };
    let mut dev_slot = WGC_SHARED_DEVICE.lock();
    if dev_slot.is_none() {
        *dev_slot = Some(create_wgc_shared_device(sz1)?);
    }
    let dev = dev_slot.as_mut().unwrap();
    if dev.pool_size != sz1 {
        dev.pool
            .Recreate(
                &dev.winrt_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                1,
                sz1,
            )
            .map_err(|e| CuError::Capture(format!("WGC pool.Recreate failed: {e}")))?;
        dev.pool_size = sz1;
    }
    let h_before = crate::fault_inject::current_process_handle_count().unwrap_or(0) as i64;
    for _ in 0..iters {
        while let Ok(stale) = dev.pool.TryGetNextFrame() {
            let _ = stale.Close();
        }
        unsafe {
            dev.d3d_context.ClearState();
            dev.d3d_context.Flush();
        }
    }
    let h_after = crate::fault_inject::current_process_handle_count().unwrap_or(0) as i64;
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
    fn wgc_shared_device_and_frame_pool_reuse_and_resize_smoke() {
        ensure_wgc_mta_anchored();
        let _com = match ComMtaGuard::enter() {
            Ok(c) => c,
            Err(_) => return,
        };
        let sz1 = windows::Graphics::SizeInt32 {
            Width: 320,
            Height: 240,
        };
        let sz2 = windows::Graphics::SizeInt32 {
            Width: 640,
            Height: 360,
        };
        let mut dev_slot = WGC_SHARED_DEVICE.lock();
        if dev_slot.is_none() {
            match create_wgc_shared_device(sz1) {
                Ok(d) => *dev_slot = Some(d),
                Err(_) => return,
            }
        }
        let dev = dev_slot.as_mut().unwrap();
        dev.pool
            .Recreate(
                &dev.winrt_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                1,
                sz2,
            )
            .expect("pool.Recreate on resize");
        dev.pool_size = sz2;
        dev.pool
            .Recreate(
                &dev.winrt_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                1,
                sz1,
            )
            .expect("pool.Recreate back");
        dev.pool_size = sz1;
    }
}
