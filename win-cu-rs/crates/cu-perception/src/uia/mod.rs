//! Windows UI Automation cached scanner, region seeding, and adaptive zero-UIA learning.

pub mod adaptive;
pub mod scanner;
pub mod seed;

pub use adaptive::AdaptiveUiaCache;
pub use scanner::WinUiaScanner;

use cu_core::geometry::Rect;

use crate::error::PerceptionResult;
use crate::types::UIElement;

/// Abstract UIA scanner trait (mockable in unit tests).
pub trait UiaScanner: Send {
    /// Scan a window (and optionally clip to `capture_rect`) returning pruned `UIElement`s.
    fn scan_window(&mut self, hwnd: isize, capture_rect: Rect) -> PerceptionResult<Vec<UIElement>>;

    /// Jump into deep WPF/docked panes by probing a 3x3 grid inside `region` via `ElementFromPointBuildCache`.
    fn seed_roots_in_region(
        &mut self,
        hwnd: isize,
        region: Rect,
    ) -> PerceptionResult<Vec<UIElement>>;
}

/// Pruning & budget configuration (matches Python v0.5 defaults).
#[derive(Debug, Clone)]
pub struct ScanConfig {
    pub timeout_ms: u64,
    pub max_visit: usize,
    pub max_depth: u32,
    pub max_elements: usize,
}

impl Default for ScanConfig {
    fn default() -> Self {
        Self {
            timeout_ms: 750,
            max_visit: 2500,
            max_depth: 22,
            max_elements: 100,
        }
    }
}
