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

/// Strategy used by `desktop_type(clear_first=true)` to clear existing text before typing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClearMode {
    /// Classic `Ctrl+A` + `Backspace` (default; works in editors/browsers/multiline fields).
    #[default]
    CtrlA,
    /// `End -> Shift+Home -> Backspace` + `Home -> Shift+End -> Backspace`: clears only the
    /// focused single-line edit box / numeric spinbox without triggering global canvas `Ctrl+A`
    /// in CAD/design property bars (e.g. CorelDRAW X/Y/W/H boxes).
    HomeShiftEnd,
}

/// Optional safety controls shared by high-risk desktop input actions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionOptions {
    /// Capture a local before/after ROI and retry when no visual change is detected.
    #[serde(default)]
    pub verify: bool,
    /// Number of additional retries after the first action attempt (default: 1).
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,
    /// Resolve and validate the action but send zero Win32 input.
    #[serde(default)]
    pub dry_run: bool,
    /// Briefly highlight the target ROI using the capture-excluded (`WDA_EXCLUDEFROMCAPTURE`) HUD.
    #[serde(default)]
    pub hud: bool,
    /// Optional server-issued one-time approval token to authorize a `POLICY_BLOCKED` high-risk action.
    #[serde(default)]
    pub approval_token: Option<String>,
    /// Optional `frame_id` from the latest `desktop_observe`; if the screen advanced past this frame,
    /// the action aborts with `STALE_FRAME_ABORT` to prevent acting on outdated visual state.
    #[serde(default)]
    pub expected_frame_id: Option<u64>,
    /// Allow pre-click TOCTOU check to pass when the window under the cursor is an owned modal /
    /// popup dialog of `target_hwnd` (default: `true`).
    #[serde(default = "default_allow_owned_modal")]
    pub allow_owned_modal: bool,
    /// How `clear_first=true` clears an input field (`ctrl_a` default, or `home_shift_end` for
    /// CAD/design property bars where global `Ctrl+A` selects canvas objects instead of field text).
    #[serde(default)]
    pub clear_mode: ClearMode,
}

const fn default_max_retries() -> u32 {
    1
}

const fn default_allow_owned_modal() -> bool {
    true
}

impl Default for ActionOptions {
    fn default() -> Self {
        Self {
            verify: false,
            max_retries: default_max_retries(),
            dry_run: false,
            hud: false,
            approval_token: None,
            expected_frame_id: None,
            allow_owned_modal: default_allow_owned_modal(),
            clear_mode: ClearMode::default(),
        }
    }
}

/// Four-state transactional verdict for verified desktop actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ActionVerdict {
    Confirmed,
    NoEffect,
    Unexpected,
    #[default]
    Unknown,
}

/// Structured result returned by high-risk input actions.
///
/// The JSON shape intentionally keeps `ok`, `verified`, `verdict`, `mad_diff`, `attempts`, and
/// `diagnostic` as stable top-level fields so MCP clients can consume verification
/// results without scraping human-readable text.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionReport {
    pub ok: bool,
    pub summary: String,
    pub verified: bool,
    #[serde(default)]
    pub verdict: ActionVerdict,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub modal_detected: Option<isize>,
    pub mad_diff: f32,
    pub attempts: u32,
    pub diagnostic: String,
    pub dry_run: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub preview: Option<serde_json::Value>,
}

impl ActionReport {
    pub fn executed(summary: String) -> Self {
        Self {
            ok: true,
            summary,
            verified: false,
            verdict: ActionVerdict::Unknown,
            modal_detected: None,
            mad_diff: 0.0,
            attempts: 1,
            diagnostic: "verification_disabled".into(),
            dry_run: false,
            preview: None,
        }
    }

    pub fn verification(
        summary: String,
        verified: bool,
        mad_diff: f32,
        attempts: u32,
        diagnostic: impl Into<String>,
    ) -> Self {
        Self {
            ok: true,
            summary,
            verified,
            verdict: if verified {
                ActionVerdict::Confirmed
            } else {
                ActionVerdict::NoEffect
            },
            modal_detected: None,
            mad_diff,
            attempts,
            diagnostic: diagnostic.into(),
            dry_run: false,
            preview: None,
        }
    }

    pub fn unexpected_modal(
        summary: String,
        modal_hwnd: isize,
        mad_diff: f32,
        attempts: u32,
    ) -> Self {
        Self {
            ok: true,
            summary,
            verified: false,
            verdict: ActionVerdict::Unexpected,
            modal_detected: Some(modal_hwnd),
            mad_diff,
            attempts,
            diagnostic: format!("unexpected_modal_detected(hwnd={modal_hwnd})"),
            dry_run: false,
            preview: None,
        }
    }

    pub fn dry_run(summary: String, preview: serde_json::Value) -> Self {
        Self {
            ok: true,
            summary,
            verified: false,
            verdict: ActionVerdict::Unknown,
            modal_detected: None,
            mad_diff: 0.0,
            attempts: 0,
            diagnostic: "dry_run_preview_no_input_sent".into(),
            dry_run: true,
            preview: Some(preview),
        }
    }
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
    /// Observe a specific window (`hwnd`, including occluded windows) via WGC -> PrintWindow -> DXGI/GDI.
    fn observe_window(
        &self,
        _hwnd: isize,
        region: Option<Rect>,
        include_uia: bool,
        include_ocr: bool,
        include_image: bool,
        draw_som: bool,
        draw_grid: bool,
    ) -> SandboxResult<Observation> {
        self.observe(
            region,
            include_uia,
            include_ocr,
            include_image,
            draw_som,
            draw_grid,
        )
    }
    fn find_text(
        &self,
        query: &str,
        region: Option<Rect>,
        fuzzy: bool,
    ) -> SandboxResult<Vec<TextMatch>>;
    /// Scoped per-HWND zero-image hybrid UIA + WinRT OCR search (never leaks foreground desktop text).
    fn find_text_in_window(
        &self,
        _hwnd: isize,
        query: &str,
        region: Option<Rect>,
        fuzzy: bool,
    ) -> SandboxResult<Vec<TextMatch>> {
        self.find_text(query, region, fuzzy)
    }
    /// Scoped per-HWND text search and click.
    fn click_text_in_window(
        &self,
        hwnd: isize,
        query: &str,
        region: Option<Rect>,
        fuzzy: bool,
    ) -> SandboxResult<String> {
        let hits = self.find_text_in_window(hwnd, query, region, fuzzy)?;
        let m = hits.first().ok_or_else(|| {
            crate::error::SandboxError::Api(format!("text not found in hwnd={hwnd}: {query:?}"))
        })?;
        let report = self.click(
            m.screen_center.x,
            m.screen_center.y,
            Space::Px,
            "left",
            1,
            None,
            ActionOptions::default(),
        )?;
        Ok(format!(
            "Clicked \"{}\" ({:?}) in hwnd={hwnd}: {}",
            m.text, m.source, report.summary
        ))
    }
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
        options: ActionOptions,
    ) -> SandboxResult<ActionReport>;
    fn click_text(&self, query: &str, region: Option<Rect>, fuzzy: bool) -> SandboxResult<String>;
    fn type_text(
        &self,
        text: &str,
        clear_first: bool,
        press_enter: bool,
        options: ActionOptions,
    ) -> SandboxResult<ActionReport>;
    fn hotkey(&self, keys: &str, options: ActionOptions) -> SandboxResult<ActionReport>;
    fn drag(
        &self,
        from: Point,
        to: Point,
        space: Space,
        button: &str,
        modifiers: &[String],
        duration_ms: u64,
        options: ActionOptions,
    ) -> SandboxResult<ActionReport>;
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
