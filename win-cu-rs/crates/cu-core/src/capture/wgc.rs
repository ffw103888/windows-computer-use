//! Windows.Graphics.Capture (WGC) fallback slot.
//!
//! Reserved for P1/P4 WinRT frame-pool integration when DXGI is blocked by multi-GPU/DRM.
//! In P0, returns `Err` at init so `CaptureChain` cleanly falls back from DXGI to GDI `BitBlt`.

use crate::error::{CuError, CuResult};
use crate::geometry::Rect;

use super::{CaptureBackend, RawFrame};

pub struct WgcBackend;

impl WgcBackend {
    pub fn new() -> CuResult<Self> {
        Err(CuError::Capture(
            "WGC backend deferred to P1/P4; falling back to GDI".into(),
        ))
    }
}

impl CaptureBackend for WgcBackend {
    fn name(&self) -> &'static str {
        "wgc"
    }

    fn capture(&mut self, _region: Rect) -> CuResult<RawFrame> {
        Err(CuError::Capture("WGC backend not initialized".into()))
    }
}
