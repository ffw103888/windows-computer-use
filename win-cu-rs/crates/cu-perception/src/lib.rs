//! `cu-perception`: P1 visual & semantic perception layer for `win-cu-rs`.

pub mod error;
pub mod ocr;
pub mod types;
pub mod uia;
pub mod vision;

pub use error::{PerceptionError, PerceptionResult};
pub use ocr::{OcrEngine, WinRtOcr};
pub use types::{IconMatch, MatchSource, TextMatch, UIElement};
pub use uia::{AdaptiveUiaCache, ScanConfig, UiaScanner, WinUiaScanner};
pub use vision::{
    annotate_frame, compute_frame_mad, match_template, pixel_diff, wait_region_change,
    wait_region_settle, PixelDiffReport,
};
