//! Raw BGRA8 screen capture backends with automatic fallback chain: DXGI -> WGC -> GDI.

pub mod dxgi;
pub mod gdi;
pub mod wgc;

use crate::error::{CuError, CuResult};
use crate::geometry::{Point, Rect};

/// Raw BGRA8 frame buffer (no PNG/JPEG encoding in `cu-core`).
#[derive(Debug, Clone)]
pub struct RawFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub data: Vec<u8>,
    pub region: Rect,
}

impl RawFrame {
    /// Sample exact RGB color at physical screen pixel `p` (eyedropper / UI audit tool).
    pub fn pick_color(&self, p: Point) -> Option<(u8, u8, u8)> {
        if !self.region.contains(p) {
            return None;
        }
        let lx = (p.x - self.region.left) as u32;
        let ly = (p.y - self.region.top) as u32;
        if lx >= self.width || ly >= self.height {
            return None;
        }
        let offset = (ly * self.stride + lx * 4) as usize;
        if offset + 3 >= self.data.len() {
            return None;
        }
        let b = self.data[offset];
        let g = self.data[offset + 1];
        let r = self.data[offset + 2];
        Some((r, g, b))
    }

    /// Returns `true` if every sampled pixel in the frame is pure black `(R=0, G=0, B=0)`,
    /// indicating a hardware GPU/HDR surface that `PrintWindow` could not read back.
    pub fn is_all_black(&self) -> bool {
        if self.data.len() < 4 {
            return true;
        }
        let step = ((self.data.len() / 4) / 512).max(1);
        self.data
            .chunks_exact(4)
            .step_by(step)
            .all(|px| px[0] == 0 && px[1] == 0 && px[2] == 0)
    }
}

/// Unified screen capture backend interface.
pub trait CaptureBackend: Send {
    fn capture(&mut self, region: Rect) -> CuResult<RawFrame>;
    fn name(&self) -> &'static str;
}

/// Ordered fallback capture chain: DXGI Desktop Duplication -> WGC -> GDI BitBlt.
pub struct CaptureChain {
    backends: Vec<Box<dyn CaptureBackend>>,
    active: usize,
}

impl CaptureChain {
    pub fn new() -> CuResult<Self> {
        let mut backends: Vec<Box<dyn CaptureBackend>> = Vec::new();
        match dxgi::DxgiBackend::new() {
            Ok(b) => backends.push(Box::new(b)),
            Err(e) => tracing::debug!(error = %e, "DXGI backend unavailable at init"),
        }
        match wgc::WgcBackend::new() {
            Ok(b) => backends.push(Box::new(b)),
            Err(e) => tracing::debug!(error = %e, "WGC backend unavailable at init"),
        }
        match gdi::GdiBackend::new() {
            Ok(b) => backends.push(Box::new(b)),
            Err(e) => tracing::debug!(error = %e, "GDI backend unavailable at init"),
        }
        if backends.is_empty() {
            return Err(CuError::NoCaptureBackend);
        }
        Ok(Self {
            backends,
            active: 0,
        })
    }

    pub fn capture(&mut self, region: Rect) -> CuResult<RawFrame> {
        if !region.is_valid() {
            return Err(CuError::Capture(format!(
                "invalid capture region: {region:?}"
            )));
        }
        let mut last_err = None;
        while self.active < self.backends.len() {
            match self.backends[self.active].capture(region) {
                Ok(frame) => return Ok(frame),
                Err(e) => {
                    tracing::warn!(
                        backend = self.backends[self.active].name(),
                        error = %e,
                        "capture backend failed; falling back to next backend"
                    );
                    last_err = Some(e);
                    self.active += 1;
                }
            }
        }
        Err(last_err.unwrap_or(CuError::NoCaptureBackend))
    }

    pub fn active_name(&self) -> &'static str {
        self.backends
            .get(self.active)
            .map(|b| b.name())
            .unwrap_or("none")
    }

    /// Capture an individual window (`hwnd`) using the zero-leak optimal per-HWND priority order:
    /// 1. `PrintWindow(PW_RENDERFULLCONTENT)` (`capture_window_print`) — ~5ms, strictly 0 OS handle
    ///    leak, handles occluded & DWM-composited windows; automatically rejects pure-black GPU surfaces.
    /// 2. `Windows.Graphics.Capture` (`capture_window_wgc`) with process-wide cached D3D11/WinRT
    ///    device + reused frame pool — handles pure-GPU/HDR surfaces that `PrintWindow` renders black.
    /// 3. Desktop `CaptureChain` (`DXGI` -> `GDI BitBlt`) at `region`.
    pub fn capture_window(&mut self, hwnd: isize, region: Rect) -> CuResult<RawFrame> {
        if hwnd != 0 {
            match gdi::capture_window_print(hwnd, region) {
                Ok(frame) if !frame.is_all_black() => return Ok(frame),
                Ok(_) => {
                    tracing::debug!(
                        hwnd,
                        "PrintWindow returned pure-black frame; falling back to WGC"
                    );
                }
                Err(e) => {
                    tracing::debug!(hwnd, error = %e, "PrintWindow capture failed; trying WGC");
                }
            }
            match wgc::capture_window_wgc(hwnd, region) {
                Ok(frame) => return Ok(frame),
                Err(e) => {
                    tracing::debug!(
                        hwnd,
                        error = %e,
                        "WGC window capture unavailable; falling back to desktop CaptureChain"
                    );
                }
            }
        }
        self.capture(region)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dpi::primary_monitor_rect;

    #[test]
    fn raw_frame_pick_color_bgra() {
        // 2x2 BGRA frame at (10, 20)..(12, 22)
        let mut data = vec![0u8; 2 * 2 * 4];
        // Pixel (11, 21) -> local (1, 1) -> offset = (1*8 + 1*4) = 12
        data[12] = 0x11; // B
        data[13] = 0x22; // G
        data[14] = 0x33; // R
        data[15] = 0xFF; // A
        let frame = RawFrame {
            width: 2,
            height: 2,
            stride: 8,
            data,
            region: Rect::new(10, 20, 12, 22),
        };
        assert_eq!(
            frame.pick_color(Point::new(11, 21)),
            Some((0x33, 0x22, 0x11))
        );
        assert_eq!(frame.pick_color(Point::new(9, 20)), None);
        assert_eq!(frame.pick_color(Point::new(12, 22)), None);
    }

    struct FailingBackend;
    impl CaptureBackend for FailingBackend {
        fn capture(&mut self, _region: Rect) -> CuResult<RawFrame> {
            Err(CuError::Capture("simulated DXGI access lost".into()))
        }
        fn name(&self) -> &'static str {
            "mock_dxgi"
        }
    }

    struct SolidBackend;
    impl CaptureBackend for SolidBackend {
        fn capture(&mut self, region: Rect) -> CuResult<RawFrame> {
            let w = region.width() as u32;
            let h = region.height() as u32;
            let stride = w * 4;
            let mut data = vec![0u8; (stride * h) as usize];
            for px in data.chunks_exact_mut(4) {
                px[0] = 0x10; // B
                px[1] = 0x20; // G
                px[2] = 0x30; // R
                px[3] = 0xFF; // A
            }
            Ok(RawFrame {
                width: w,
                height: h,
                stride,
                data,
                region,
            })
        }
        fn name(&self) -> &'static str {
            "mock_gdi"
        }
    }

    #[test]
    fn capture_chain_falls_back_on_error() {
        let mut chain = CaptureChain {
            backends: vec![Box::new(FailingBackend), Box::new(SolidBackend)],
            active: 0,
        };
        assert_eq!(chain.active_name(), "mock_dxgi");
        let region = Rect::new(0, 0, 16, 16);
        let frame = chain.capture(region).unwrap();
        assert_eq!(chain.active_name(), "mock_gdi");
        assert_eq!(frame.pick_color(Point::new(5, 5)), Some((0x30, 0x20, 0x10)));
    }

    #[test]
    fn capture_chain_captures_small_region() {
        if let Err(e) = dxgi::DxgiBackend::new() {
            println!("DXGI init note: {e}");
        }
        let mut chain = CaptureChain::new().unwrap();
        println!("initial active backend: {}", chain.active_name());
        let primary = primary_monitor_rect();
        let region = Rect::new(
            primary.left,
            primary.top,
            (primary.left + 64).min(primary.right),
            (primary.top + 64).min(primary.bottom),
        );
        match chain.capture(region) {
            Ok(frame) => {
                println!(
                    "captured with backend: {} ({}x{})",
                    chain.active_name(),
                    frame.width,
                    frame.height
                );
                assert_eq!(frame.width, region.width() as u32);
                assert_eq!(frame.height, region.height() as u32);
                assert_eq!(frame.data.len(), (frame.stride * frame.height) as usize);
                assert!(frame
                    .pick_color(Point::new(region.left, region.top))
                    .is_some());
            }
            Err(CuError::Win32 {
                api: "BitBlt",
                code: 6,
            }) => {
                println!("Skipping live screen capture assertion in non-interactive/sandboxed desktop session (BitBlt ERROR_INVALID_HANDLE).");
            }
            Err(e) => panic!("unexpected capture error: {e}"),
        }
    }
}
