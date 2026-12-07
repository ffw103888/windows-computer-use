//! `CuaApi` trait decoupled from the script engine, implemented by `cu-engine::DesktopEngine`.

use serde::{Deserialize, Serialize};

use cu_core::geometry::{Point, Rect, Space};
use cu_perception::types::{IconMatch, TextMatch, UIElement};

use crate::error::SandboxResult;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowSummary {
    pub hwnd: isize,
    pub pid: u32,
    pub process_name: String,
    pub title: String,
    pub class_name: String,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub is_foreground: bool,
    pub uipi_blocked: bool,
}

#[derive(Debug, Clone)]
pub struct Observation {
    pub capture_rect: Rect,
    pub uia_elements: Vec<UIElement>,
    pub text_matches: Vec<TextMatch>,
    pub png_bytes: Option<Vec<u8>>,
    pub diff_percent: Option<f32>,
    pub unchanged: bool,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PixelDiffSummary {
    pub width: u32,
    pub height: u32,
    pub changed_pixels: u64,
    pub diff_ratio: f32,
    pub mean_abs_error: f32,
    pub diff_bbox: Option<[i32; 4]>,
    /// Filesystem path where the heatmap PNG was written, when requested.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub heatmap_saved_to: Option<String>,
    /// Encoded heatmap PNG bytes for MCP image attachment (never serialized into JSON).
    #[serde(skip)]
    pub heatmap_png: Option<Vec<u8>>,
}

/// Core automation facade exposed to both `cu-sandbox` scripts and `cu-mcp-server` tools.
pub trait CuaApi: Send + Sync {
    // Window governance
    fn windows(
        &self,
        process: Option<&str>,
        title: Option<&str>,
    ) -> SandboxResult<Vec<WindowSummary>>;
    fn focus(&self, hwnd: isize, strict: bool) -> SandboxResult<()>;
    fn close_window(&self, hwnd: isize, timeout_ms: u64) -> SandboxResult<bool>;
    fn detect_modal(&self, hwnd: isize) -> SandboxResult<Option<isize>>;

    // Perception
    fn observe(
        &self,
        region: Option<Rect>,
        include_uia: bool,
        include_ocr: bool,
        include_image: bool,
        draw_som: bool,
        draw_grid: bool,
    ) -> SandboxResult<Observation>;
    fn find_text(
        &self,
        query: &str,
        region: Option<Rect>,
        fuzzy: bool,
    ) -> SandboxResult<Vec<TextMatch>>;
    fn find_icon(
        &self,
        template_path: &str,
        region: Option<Rect>,
        threshold: f32,
    ) -> SandboxResult<Vec<IconMatch>>;

    // Actions
    fn click(
        &self,
        x: i32,
        y: i32,
        space: Space,
        button: &str,
        clicks: u32,
        element_id: Option<u32>,
    ) -> SandboxResult<String>;
    fn click_text(&self, query: &str, region: Option<Rect>, fuzzy: bool) -> SandboxResult<String>;
    fn type_text(&self, text: &str, clear_first: bool, press_enter: bool) -> SandboxResult<String>;
    fn hotkey(&self, keys: &str) -> SandboxResult<String>;
    fn drag(
        &self,
        from: Point,
        to: Point,
        space: Space,
        button: &str,
        modifiers: &[String],
        duration_ms: u64,
    ) -> SandboxResult<String>;
    fn scroll(&self, delta_y: i32, delta_x: i32) -> SandboxResult<String>;
    fn mouse_move_rel(&self, dx: i32, dy: i32, steps: u32, duration_ms: u64) -> SandboxResult<()>;

    // Waits
    fn wait_region_change(
        &self,
        region: Rect,
        min_diff: f32,
        timeout_ms: u64,
    ) -> SandboxResult<bool>;
    fn wait_region_settle(
        &self,
        region: Rect,
        stable_ms: u64,
        timeout_ms: u64,
    ) -> SandboxResult<bool>;
    fn wait_text(
        &self,
        query: &str,
        region: Option<Rect>,
        timeout_ms: u64,
        fuzzy: bool,
    ) -> SandboxResult<bool>;
    fn sleep(&self, ms: u64) -> SandboxResult<()>;

    // Utilities & Designer tools
    fn clipboard_get(&self) -> SandboxResult<Option<String>>;
    fn clipboard_set(&self, text: &str) -> SandboxResult<()>;
    fn clipboard_formats(&self) -> SandboxResult<Vec<String>>;
    fn clipboard_set_image_file(&self, path: &str) -> SandboxResult<()>;
    fn pick_color(&self, x: i32, y: i32, space: Space) -> SandboxResult<(u8, u8, u8)>;
    fn pixel_diff(
        &self,
        design: Rect,
        rendered: Rect,
        tolerance: u8,
        save_heatmap_to: Option<String>,
        return_heatmap: bool,
    ) -> SandboxResult<PixelDiffSummary>;
    fn release_held(&self) -> usize;
    fn reset_state(&self) -> String;
}
