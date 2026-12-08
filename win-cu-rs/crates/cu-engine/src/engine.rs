//! `DesktopEngine`: implements `cu_sandbox::CuaApi` over `cu-core` + `cu-perception`.

use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::codecs::png::PngEncoder;
use image::{ColorType, ImageEncoder};
use parking_lot::Mutex;
use serde_json::json;

use cu_core::audit::AuditLog;
use cu_core::capture::{CaptureChain, RawFrame};
use cu_core::dpi::primary_monitor_rect;
use cu_core::events::{DesktopEvent, WinEventMonitor};
use cu_core::geometry::{CoordContext, Point, Rect, Space};
use cu_core::hud::HudOverlay;
use cu_core::input::{clipboard, keyboard, mouse, InputGuard, MouseButton};
use cu_core::journal::WalJournal;
use cu_core::safety::PolicyGuard;
use cu_core::window::WindowManager;

use crate::txn::ActionTxnSupervisor;

use cu_perception::ocr::preprocess::{frame_to_rgba, split_2x2_tiles};
use cu_perception::ocr::{filter_text_matches, OcrEngine, WinRtOcr};
use cu_perception::types::{IconMatch, MatchSource, TextMatch, UIElement};
use cu_perception::uia::{AdaptiveUiaCache, ScanConfig, UiaScanner, WinUiaScanner};
use cu_perception::vision::{
    annotate_frame, compute_frame_mad, compute_tiled_diff, match_template, pixel_diff,
    wait_region_change, wait_region_settle, PixelDiffReport,
};

use cu_sandbox::api::{
    ActionOptions, ActionReport, ClearMode, CuaApi, Observation, PixelDiffSummary, WindowSummary,
};
use cu_sandbox::error::{SandboxError, SandboxResult};

fn map_err(e: impl std::fmt::Display) -> SandboxError {
    SandboxError::Api(e.to_string())
}

fn parse_button(button: &str) -> MouseButton {
    match button.to_lowercase().as_str() {
        "right" => MouseButton::Right,
        "middle" => MouseButton::Middle,
        _ => MouseButton::Left,
    }
}

/// Parse a single key token (e.g. `"ctrl"`, `"shift"`, `"enter"`, `"f2"`, `"a"`) into a Win32 VK code.
pub fn parse_vk(token: &str) -> Option<u16> {
    let t = token.trim().to_lowercase();
    match t.as_str() {
        "backspace" | "bs" => Some(0x08),
        "tab" => Some(0x09),
        "enter" | "return" => Some(0x0D),
        "shift" => Some(0x10),
        "ctrl" | "control" => Some(0x11),
        "alt" | "menu" => Some(0x12),
        "pause" => Some(0x13),
        "esc" | "escape" => Some(0x1B),
        "space" => Some(0x20),
        "pageup" | "pgup" => Some(0x21),
        "pagedown" | "pgdn" => Some(0x22),
        "end" => Some(0x23),
        "home" => Some(0x24),
        "left" => Some(0x25),
        "up" => Some(0x26),
        "right" => Some(0x27),
        "down" => Some(0x28),
        "printscreen" | "prtsc" => Some(0x2C),
        "insert" | "ins" => Some(0x2D),
        "delete" | "del" => Some(0x2E),
        "win" | "lwin" => Some(0x5B),
        "rshift" => Some(0xA1),
        "rctrl" => Some(0xA3),
        "ralt" => Some(0xA5),
        "f1" => Some(0x70),
        "f2" => Some(0x71),
        "f3" => Some(0x72),
        "f4" => Some(0x73),
        "f5" => Some(0x74),
        "f6" => Some(0x75),
        "f7" => Some(0x76),
        "f8" => Some(0x77),
        "f9" => Some(0x78),
        "f10" => Some(0x79),
        "f11" => Some(0x7A),
        "f12" => Some(0x7B),
        _ if t.len() == 1 => {
            let b = t.as_bytes()[0];
            if b.is_ascii_alphanumeric() {
                Some(b.to_ascii_uppercase() as u16)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Parse a chord string like `"ctrl+shift+p"` into Win32 VK codes.
pub fn parse_hotkey(keys: &str) -> SandboxResult<Vec<u16>> {
    let mut vks = Vec::new();
    for part in keys.split('+') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let vk = parse_vk(p)
            .ok_or_else(|| SandboxError::Api(format!("unknown key token in hotkey: {p:?}")))?;
        vks.push(vk);
    }
    if vks.is_empty() {
        return Err(SandboxError::Api("empty hotkey string".into()));
    }
    Ok(vks)
}

fn encode_frame_png(
    frame: &RawFrame,
    elements: &[UIElement],
    draw_som: bool,
    draw_grid: bool,
) -> SandboxResult<Vec<u8>> {
    let mut rgba = frame_to_rgba(frame);
    if draw_som || draw_grid {
        annotate_frame(&mut rgba, frame.region, elements, draw_som, draw_grid);
    }
    encode_rgba_png(rgba.width(), rgba.height(), rgba.as_raw())
}

fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> SandboxResult<Vec<u8>> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| SandboxError::Api("heatmap dimensions overflow usize".into()))?;
    if rgba.len() != expected {
        return Err(SandboxError::Api(format!(
            "heatmap RGBA length mismatch for {width}x{height}: expected {expected} bytes, got {}",
            rgba.len()
        )));
    }
    let mut buf = Cursor::new(Vec::new());
    let encoder = PngEncoder::new(&mut buf);
    encoder
        .write_image(rgba, width, height, ColorType::Rgba8.into())
        .map_err(map_err)?;
    Ok(buf.into_inner())
}

fn validate_heatmap_save_path(path: &str) -> SandboxResult<()> {
    if path.trim().is_empty() {
        return Err(SandboxError::Api(
            "save_heatmap_to path must not be empty".into(),
        ));
    }
    let candidate = Path::new(path);
    if candidate.file_name().is_none() {
        return Err(SandboxError::Api(format!(
            "save_heatmap_to path has no file name: {path:?}"
        )));
    }
    if let Some(parent) = candidate.parent() {
        if !parent.as_os_str().is_empty() && !parent.is_dir() {
            return Err(SandboxError::Api(format!(
                "save_heatmap_to parent directory does not exist: {:?}",
                parent.display()
            )));
        }
    }
    Ok(())
}

fn finalize_pixel_diff_report(
    rep: PixelDiffReport,
    save_heatmap_to: Option<String>,
    return_heatmap: bool,
) -> SandboxResult<PixelDiffSummary> {
    if let Some(ref path) = save_heatmap_to {
        validate_heatmap_save_path(path)?;
    }

    let needs_png = save_heatmap_to.is_some() || return_heatmap;
    let encoded_png = if needs_png {
        Some(encode_rgba_png(rep.width, rep.height, &rep.heatmap_rgba)?)
    } else {
        None
    };

    let mut heatmap_saved_to = None;
    if let Some(path) = save_heatmap_to {
        if let Some(ref png) = encoded_png {
            fs::write(&path, png).map_err(|e| {
                SandboxError::Api(format!(
                    "failed to write pixel diff heatmap PNG to {path:?}: {e}"
                ))
            })?;
        }
        heatmap_saved_to = Some(path);
    }

    Ok(PixelDiffSummary {
        width: rep.width,
        height: rep.height,
        changed_pixels: rep.changed_pixels,
        diff_ratio: rep.diff_ratio,
        mean_abs_error: rep.mean_abs_error,
        diff_bbox: rep.diff_bbox.map(|b| [b.left, b.top, b.right, b.bottom]),
        heatmap_saved_to,
        heatmap_png: if return_heatmap { encoded_png } else { None },
    })
}

const VERIFY_MAD_THRESHOLD: f32 = 0.002;

#[derive(Debug, Clone, Copy, PartialEq)]
struct VerifyOutcome {
    verified: bool,
    mad_diff: f32,
    attempts: u32,
    diagnostic: &'static str,
}

/// Execute an action, measure its visual effect, and retry while the effect is absent.
///
/// `max_retries` counts additional attempts after the initial action. The measurement
/// closure owns the before/after comparison, which keeps this state machine unit-testable
/// without sending real OS input.
fn act_and_verify<A, M>(
    mut act: A,
    mut measure: M,
    max_retries: u32,
    settle: Duration,
) -> SandboxResult<VerifyOutcome>
where
    A: FnMut() -> SandboxResult<()>,
    M: FnMut() -> SandboxResult<f32>,
{
    let max_attempts = max_retries.saturating_add(1).max(1);
    let mut attempts = 0u32;

    loop {
        attempts = attempts.saturating_add(1);
        act()?;
        if !settle.is_zero() {
            std::thread::sleep(settle);
        }
        let mad_diff = measure()?;
        if mad_diff >= VERIFY_MAD_THRESHOLD || attempts >= max_attempts {
            let verified = mad_diff >= VERIFY_MAD_THRESHOLD;
            return Ok(VerifyOutcome {
                verified,
                mad_diff,
                attempts,
                diagnostic: if verified {
                    "visual_change_detected"
                } else {
                    "no_visual_change_detected"
                },
            });
        }
    }
}

/// Build a `width` x `height` ROI centered on `center`, shifted/clamped inside `bounds`.
fn roi_around_point(center: Point, width: i32, height: i32, bounds: Rect) -> Rect {
    let width = width.max(1).min(bounds.width().max(1));
    let height = height.max(1).min(bounds.height().max(1));
    let max_left = (bounds.right - width).max(bounds.left);
    let max_top = (bounds.bottom - height).max(bounds.top);
    let left = (center.x - width / 2).clamp(bounds.left, max_left);
    let top = (center.y - height / 2).clamp(bounds.top, max_top);
    Rect::new(left, top, left + width, top + height)
}

fn rect_array(rect: Rect) -> [i32; 4] {
    [rect.left, rect.top, rect.right, rect.bottom]
}

fn decode_png_file_as_bgra(path: &str) -> SandboxResult<(Vec<u8>, u32, u32, Vec<u8>)> {
    if path.trim().is_empty() {
        return Err(SandboxError::Api(
            "clipboard image path must not be empty".into(),
        ));
    }
    let png_bytes = fs::read(path).map_err(|e| {
        SandboxError::Api(format!("failed to read clipboard PNG file {path:?}: {e}"))
    })?;
    let image = image::load_from_memory(&png_bytes).map_err(|e| {
        SandboxError::Api(format!("failed to decode clipboard PNG file {path:?}: {e}"))
    })?;
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    let mut bgra = rgba.into_raw();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Ok((png_bytes, width, height, bgra))
}

/// Load a PNG file and place it on the Windows clipboard as both `CF_DIB` and `PNG`.
pub fn set_image_from_png_file(path: &str) -> SandboxResult<()> {
    let (png_bytes, width, height, bgra) = decode_png_file_as_bgra(path)?;
    clipboard::set_image_dual_format(&png_bytes, width, height, &bgra).map_err(map_err)
}

pub struct DesktopEngine {
    window_mgr: WindowManager,
    uia: Mutex<Option<WinUiaScanner>>,
    ocr: Mutex<Option<WinRtOcr>>,
    capture: Mutex<CaptureChain>,
    adaptive: Arc<AdaptiveUiaCache>,
    _events: Option<WinEventMonitor>,
    hud: Mutex<Option<HudOverlay>>,
    policy: PolicyGuard,
    audit: Arc<AuditLog>,
    txn: ActionTxnSupervisor,
    guard: InputGuard,
    coord: Mutex<CoordContext>,
    target_hwnd: Mutex<Option<isize>>,
    last_frame: Mutex<Option<RawFrame>>,
    frame_seq: AtomicU64,
    last_uia_elements: Mutex<Vec<UIElement>>,
}

impl DesktopEngine {
    pub fn new() -> SandboxResult<Self> {
        let window_mgr = WindowManager::new().map_err(map_err)?;
        let uia = match WinUiaScanner::new(ScanConfig::default()) {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::warn!(error = %e, "UIA scanner unavailable at init");
                None
            }
        };
        let ocr = match WinRtOcr::new() {
            Ok(o) => Some(o),
            Err(e) => {
                tracing::warn!(error = %e, "WinRT OCR unavailable; degrading to UIA + template");
                None
            }
        };
        let capture = CaptureChain::new().map_err(map_err)?;
        let desktop_rect = primary_monitor_rect();
        let adaptive = Arc::new(AdaptiveUiaCache::new());
        let adaptive_for_events = Arc::clone(&adaptive);
        let events = WinEventMonitor::spawn(move |ev| match ev {
            DesktopEvent::ForegroundChanged { pid, hwnd }
            | DesktopEvent::WindowDestroyed { pid, hwnd } => {
                adaptive_for_events.invalidate(pid, hwnd);
            }
        })
        .ok();

        let audit = Arc::new(AuditLog::new());
        let wal_path = std::env::temp_dir()
            .join("win-cu-rs")
            .join("txn_journal.jsonl");
        let journal = WalJournal::open(&wal_path).ok().map(Arc::new);
        let txn = ActionTxnSupervisor::new(journal, Arc::clone(&audit));
        let _recovered = txn.recover();

        Ok(Self {
            window_mgr,
            uia: Mutex::new(uia),
            ocr: Mutex::new(ocr),
            capture: Mutex::new(capture),
            adaptive,
            _events: events,
            hud: Mutex::new(None),
            policy: PolicyGuard::new(),
            audit,
            txn,
            guard: InputGuard::new(),
            coord: Mutex::new(CoordContext::new(desktop_rect)),
            target_hwnd: Mutex::new(None),
            last_frame: Mutex::new(None),
            frame_seq: AtomicU64::new(0),
            last_uia_elements: Mutex::new(Vec::new()),
        })
    }

    pub fn txn_supervisor(&self) -> &ActionTxnSupervisor {
        &self.txn
    }

    fn maybe_show_hud(&self, rect: Rect, enabled: bool) {
        if !enabled || !rect.is_valid() {
            return;
        }
        let mut slot = self.hud.lock();
        if slot.is_none() {
            if let Ok(overlay) = HudOverlay::spawn() {
                *slot = Some(overlay);
            }
        }
        if let Some(ref overlay) = *slot {
            overlay.highlight(rect, [0, 200, 255, 220], 3, Duration::from_millis(600));
        }
    }

    /// Re-query the active foreground `(hwnd, process_name)` right before input injection
    /// to mitigate TOCTOU window switches.
    fn foreground_policy_context(&self) -> (isize, String) {
        if let Ok(wins) = self.window_mgr.find(None, None) {
            if let Some(fg) = wins.into_iter().find(|w| w.is_foreground) {
                return (fg.hwnd, fg.process_name);
            }
        }
        (self.target_hwnd.lock().unwrap_or(0), String::new())
    }

    fn resolve_click_target(
        &self,
        x: i32,
        y: i32,
        space: Space,
        element_id: Option<u32>,
    ) -> SandboxResult<Point> {
        if let Some(id) = element_id {
            let elements = self.last_uia_elements.lock();
            elements
                .iter()
                .find(|e| e.element_id == id)
                .map(|e| e.rect.center())
                .ok_or_else(|| {
                    SandboxError::Api(format!(
                        "element_id {id} not found in latest desktop_observe UIA cache"
                    ))
                })
        } else {
            self.coord
                .lock()
                .resolve(space, Point::new(x, y))
                .map_err(map_err)
        }
    }

    fn execute_click_at(&self, px: Point, button: &str, clicks: u32) -> SandboxResult<()> {
        self.guard
            .run_guarded(|g| mouse::click(px, parse_button(button), clicks, &[], 0, g))
            .map_err(map_err)
    }

    fn execute_type_text(
        &self,
        text: &str,
        clear_first: bool,
        clear_mode: ClearMode,
        press_enter: bool,
    ) -> SandboxResult<()> {
        self.guard
            .run_guarded(|g| {
                if clear_first {
                    match clear_mode {
                        ClearMode::CtrlA => {
                            keyboard::hotkey(&[keyboard::vk::CTRL, keyboard::vk::KEY_A], g)?;
                            keyboard::hotkey(&[keyboard::vk::BACKSPACE], g)?;
                        }
                        ClearMode::HomeShiftEnd => {
                            // Safely clears only the focused single-line input box (e.g. CorelDRAW
                            // property bar X/Y/W/H) without firing global canvas `Ctrl+A`.
                            keyboard::hotkey(&[keyboard::vk::END], g)?;
                            keyboard::hotkey(&[keyboard::vk::SHIFT, keyboard::vk::HOME], g)?;
                            keyboard::hotkey(&[keyboard::vk::BACKSPACE], g)?;
                            keyboard::hotkey(&[keyboard::vk::HOME], g)?;
                            keyboard::hotkey(&[keyboard::vk::SHIFT, keyboard::vk::END], g)?;
                            keyboard::hotkey(&[keyboard::vk::BACKSPACE], g)?;
                        }
                    }
                }
                if text.len() > 40 || text.contains('\n') {
                    clipboard::type_via_clipboard(text, g)?;
                } else {
                    keyboard::type_unicode(text, g)?;
                }
                if press_enter {
                    keyboard::hotkey(&[keyboard::vk::ENTER], g)?;
                }
                Ok(())
            })
            .map_err(map_err)
    }

    fn active_capture_rect(&self, region: Option<Rect>) -> Rect {
        if let Some(r) = region {
            return r;
        }
        if let Some(hwnd) = *self.target_hwnd.lock() {
            if let Ok(r) = self.window_mgr.clean_rect(hwnd) {
                if r.is_valid() {
                    self.coord.lock().window_rect = Some(r);
                    return r;
                }
            }
        }
        primary_monitor_rect()
    }

    fn find_text_scoped(
        &self,
        explicit_hwnd: Option<isize>,
        query: &str,
        region: Option<Rect>,
        fuzzy: bool,
    ) -> SandboxResult<Vec<TextMatch>> {
        // Auto-scope to active owned modal (#32770 Save/Confirm dialog) first when caller targets
        // an owner HWND without an explicit region, so `click_text("不保存|Don't Save", hwnd=owner)`
        // hits the modal's UIA buttons directly instead of missing inside the disabled owner window.
        if region.is_none() {
            let modal_owner = explicit_hwnd.or_else(|| {
                let (fg, _) = self.foreground_policy_context();
                (fg != 0).then_some(fg)
            });
            if let Some(owner) = modal_owner {
                if let Ok(Some(modal_hwnd)) = self.window_mgr.detect_modal(owner) {
                    if modal_hwnd != owner {
                        if let Ok(hits) =
                            self.find_text_single_target(Some(modal_hwnd), query, None, fuzzy)
                        {
                            if !hits.is_empty() {
                                return Ok(hits);
                            }
                        }
                    }
                }
            }
        }
        self.find_text_single_target(explicit_hwnd, query, region, fuzzy)
    }

    fn find_text_single_target(
        &self,
        explicit_hwnd: Option<isize>,
        query: &str,
        region: Option<Rect>,
        fuzzy: bool,
    ) -> SandboxResult<Vec<TextMatch>> {
        let cap_rect = if let Some(r) = region {
            r
        } else if let Some(h) = explicit_hwnd {
            match self.window_mgr.clean_rect(h) {
                Ok(r) if r.is_valid() => {
                    self.coord.lock().window_rect = Some(r);
                    r
                }
                _ => self.active_capture_rect(None),
            }
        } else {
            self.active_capture_rect(None)
        };

        let mut all_lines: Vec<TextMatch> = Vec::new();

        // 1. UIA text pass strictly scoped to explicit_hwnd (never leaks foreground desktop text)
        if let Some(hwnd) = explicit_hwnd {
            if let Some(ref mut scanner) = *self.uia.lock() {
                let res = if region.is_some() {
                    scanner.seed_roots_in_region(hwnd, cap_rect)
                } else {
                    scanner.scan_window(hwnd, cap_rect)
                };
                if let Ok(elems) = res {
                    for e in elems {
                        let label = if !e.name.trim().is_empty() {
                            e.name
                        } else {
                            e.help_text
                        };
                        if !label.trim().is_empty() {
                            all_lines.push(TextMatch {
                                text: label.clone(),
                                line_text: label,
                                screen_center: e.rect.center(),
                                rect: e.rect,
                                source: MatchSource::Uia,
                                confidence: 1.0,
                            });
                        }
                    }
                }
            }
        }

        let uia_hits = filter_text_matches(&all_lines, query, fuzzy);
        if !uia_hits.is_empty() {
            return Ok(uia_hits);
        }

        // 2. WinRT OCR pass: use per-HWND capture_window when explicit_hwnd is supplied so
        // occluded/background windows do not accidentally OCR foreground desktop pixels.
        let frame = if let Some(hwnd) = explicit_hwnd {
            self.capture
                .lock()
                .capture_window(hwnd, cap_rect)
                .map_err(map_err)?
        } else {
            self.capture.lock().capture(cap_rect).map_err(map_err)?
        };
        if let Some(ref mut ocr) = *self.ocr.lock() {
            if let Ok(lines) = ocr.recognize_with_options(&frame, false, None) {
                let hits = filter_text_matches(&lines, query, fuzzy);
                if !hits.is_empty() {
                    return Ok(hits);
                }
            }
            // Reuse the existing cached WinRT OcrEngine for dark/upscaled retry instead of
            // allocating a fresh OcrEngine per miss.
            if let Ok(lines) = ocr.recognize_with_options(&frame, true, Some(2.5)) {
                let hits = filter_text_matches(&lines, query, fuzzy);
                if !hits.is_empty() {
                    return Ok(hits);
                }
            }
            // High-resolution / ultrawide fallback (e.g. 3440x1393 at 100% DPI): split into
            // 2x2 overlapping tiles so each quadrant stays small enough for genuine 2.0x Lanczos
            // upscaling, recovering small CJK menus and page tabs ("页 1", "文件", "编辑").
            if frame.width >= 2000 || frame.height >= 1400 {
                let mut tiled_lines = Vec::new();
                for tile in split_2x2_tiles(&frame, 64) {
                    if let Ok(lines) = ocr.recognize_with_options(&tile, true, Some(2.0)) {
                        tiled_lines.extend(lines);
                    }
                }
                let hits = filter_text_matches(&tiled_lines, query, fuzzy);
                if !hits.is_empty() {
                    return Ok(hits);
                }
            }
        }
        Ok(Vec::new())
    }
}

impl CuaApi for DesktopEngine {
    fn windows(
        &self,
        process: Option<&str>,
        title: Option<&str>,
    ) -> SandboxResult<Vec<WindowSummary>> {
        let wins = self.window_mgr.find(process, title).map_err(map_err)?;
        Ok(wins
            .into_iter()
            .map(|w| WindowSummary {
                hwnd: w.hwnd,
                pid: w.pid,
                process_name: w.process_name,
                title: w.title,
                class_name: w.class_name,
                left: w.rect.left,
                top: w.rect.top,
                right: w.rect.right,
                bottom: w.rect.bottom,
                is_foreground: w.is_foreground,
                uipi_blocked: w.uipi_blocked,
            })
            .collect())
    }

    fn focus(&self, hwnd: isize, strict: bool) -> SandboxResult<()> {
        self.window_mgr.focus(hwnd, strict).map_err(map_err)?;
        *self.target_hwnd.lock() = Some(hwnd);
        if let Ok(r) = self.window_mgr.clean_rect(hwnd) {
            self.coord.lock().window_rect = Some(r);
        }
        Ok(())
    }

    fn close_window(&self, hwnd: isize, timeout_ms: u64) -> SandboxResult<bool> {
        self.window_mgr
            .close(hwnd, Duration::from_millis(timeout_ms))
            .map_err(map_err)
    }

    fn detect_modal(&self, hwnd: isize) -> SandboxResult<Option<isize>> {
        self.window_mgr.detect_modal(hwnd).map_err(map_err)
    }

    fn observe(
        &self,
        region: Option<Rect>,
        include_uia: bool,
        include_ocr: bool,
        include_image: bool,
        draw_som: bool,
        draw_grid: bool,
    ) -> SandboxResult<Observation> {
        let cap_rect = self.active_capture_rect(region);
        let frame = self.capture.lock().capture(cap_rect).map_err(map_err)?;
        self.coord.lock().last_rect = Some(cap_rect);

        let is_black_frame = frame
            .data
            .chunks_exact(4)
            .step_by(17)
            .all(|px| px[0] == 0 && px[1] == 0 && px[2] == 0);
        let frame_id = self.frame_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let (diff_pct, unchanged, tile_note) = {
            let mut prev = self.last_frame.lock();
            if is_black_frame {
                (
                    None,
                    false,
                    format!("frame_id={frame_id} warning=black_or_secure_frame"),
                )
            } else {
                let res = if let Some(p) = prev.as_ref() {
                    let tiled = compute_tiled_diff(p, &frame, 32, 0.04);
                    let unchanged = tiled.dirty_tiles == 0 && tiled.global_mad <= 0.0025;
                    let note = format!(
                        "frame_id={frame_id} base_frame_id={} tiled_diff(max_tile={:.3},dirty_tiles={}/{})",
                        frame_id.saturating_sub(1),
                        tiled.max_tile_mad,
                        tiled.dirty_tiles,
                        tiled.total_tiles
                    );
                    (Some(tiled.global_mad * 100.0), unchanged, note)
                } else {
                    (None, false, format!("frame_id={frame_id} keyframe=true"))
                };
                *prev = Some(frame.clone());
                res
            }
        };

        let mut uia_elements: Vec<UIElement> = Vec::new();
        if include_uia {
            if let Some(hwnd) = *self.target_hwnd.lock() {
                if let Some(ref mut scanner) = *self.uia.lock() {
                    let res = if region.is_some() {
                        scanner.seed_roots_in_region(hwnd, cap_rect)
                    } else {
                        scanner.scan_window(hwnd, cap_rect)
                    };
                    if let Ok(elems) = res {
                        uia_elements = elems;
                    }
                }
            }
        }

        *self.last_uia_elements.lock() = uia_elements.clone();

        let mut text_matches = Vec::new();
        if include_ocr {
            if let Some(ref mut ocr) = *self.ocr.lock() {
                if let Ok(lines) = ocr.recognize(&frame) {
                    text_matches = lines;
                }
            }
        }

        let png_bytes = if include_image && !unchanged {
            Some(encode_frame_png(
                &frame,
                &uia_elements,
                draw_som,
                draw_grid,
            )?)
        } else {
            None
        };

        Ok(Observation {
            capture_rect: cap_rect,
            uia_elements,
            text_matches,
            png_bytes,
            diff_percent: diff_pct,
            unchanged,
            note: tile_note,
        })
    }

    fn observe_window(
        &self,
        hwnd: isize,
        region: Option<Rect>,
        include_uia: bool,
        include_ocr: bool,
        include_image: bool,
        draw_som: bool,
        draw_grid: bool,
    ) -> SandboxResult<Observation> {
        let cap_rect = match region {
            Some(r) => r,
            None => self.window_mgr.clean_rect(hwnd).map_err(map_err)?,
        };
        let frame = self
            .capture
            .lock()
            .capture_window(hwnd, cap_rect)
            .map_err(map_err)?;
        self.coord.lock().window_rect = Some(cap_rect);
        self.coord.lock().last_rect = Some(frame.region);

        let mut uia_elements: Vec<UIElement> = Vec::new();
        if include_uia {
            if let Some(ref mut scanner) = *self.uia.lock() {
                let res = if region.is_some() {
                    scanner.seed_roots_in_region(hwnd, frame.region)
                } else {
                    scanner.scan_window(hwnd, frame.region)
                };
                if let Ok(elems) = res {
                    uia_elements = elems;
                }
            }
        }
        *self.last_uia_elements.lock() = uia_elements.clone();

        let mut text_matches = Vec::new();
        if include_ocr {
            if let Some(ref mut ocr) = *self.ocr.lock() {
                if let Ok(lines) = ocr.recognize(&frame) {
                    text_matches = lines;
                }
            }
        }

        let png_bytes = if include_image {
            Some(encode_frame_png(
                &frame,
                &uia_elements,
                draw_som,
                draw_grid,
            )?)
        } else {
            None
        };

        Ok(Observation {
            capture_rect: frame.region,
            uia_elements,
            text_matches,
            png_bytes,
            diff_percent: None,
            unchanged: false,
            note: format!("per_window_capture hwnd={hwnd}"),
        })
    }

    fn find_text(
        &self,
        query: &str,
        region: Option<Rect>,
        fuzzy: bool,
    ) -> SandboxResult<Vec<TextMatch>> {
        let target = *self.target_hwnd.lock();
        self.find_text_scoped(target, query, region, fuzzy)
    }

    fn find_text_in_window(
        &self,
        hwnd: isize,
        query: &str,
        region: Option<Rect>,
        fuzzy: bool,
    ) -> SandboxResult<Vec<TextMatch>> {
        self.find_text_scoped(Some(hwnd), query, region, fuzzy)
    }

    fn find_icon(
        &self,
        template_path: &str,
        region: Option<Rect>,
        threshold: f32,
    ) -> SandboxResult<Vec<IconMatch>> {
        let cap_rect = self.active_capture_rect(region);
        let frame = self.capture.lock().capture(cap_rect).map_err(map_err)?;
        let tmpl = image::open(template_path).map_err(map_err)?.to_rgba8();
        Ok(match_template(&frame, &tmpl, threshold, &[1.0], 20))
    }

    fn click(
        &self,
        x: i32,
        y: i32,
        space: Space,
        button: &str,
        clicks: u32,
        element_id: Option<u32>,
        options: ActionOptions,
    ) -> SandboxResult<ActionReport> {
        let px = self.resolve_click_target(x, y, space, element_id)?;
        let summary = if let Some(id) = element_id {
            format!(
                "Clicked element [{id}] {button} x{clicks} at px=({},{})",
                px.x, px.y
            )
        } else {
            format!("Clicked {button} x{clicks} at px=({},{})", px.x, px.y)
        };
        let verify_roi = roi_around_point(px, 120, 80, primary_monitor_rect());

        if options.dry_run {
            return Ok(ActionReport::dry_run(
                format!("DRY_RUN preview: {summary}"),
                json!({
                    "action": "desktop_click",
                    "target": { "x": px.x, "y": px.y },
                    "input": { "x": x, "y": y, "space": format!("{space:?}").to_lowercase() },
                    "element_id": element_id,
                    "button": button,
                    "clicks": clicks,
                    "verify_roi": rect_array(verify_roi),
                    "win32_input_sent": false
                }),
            ));
        }

        if let Some(expected_fid) = options.expected_frame_id {
            let current_fid = self.frame_seq.load(Ordering::SeqCst);
            if current_fid != expected_fid {
                self.audit.record(
                    "STALE_FRAME_ABORT",
                    "Medium",
                    "click",
                    self.target_hwnd.lock().unwrap_or(0),
                    format!("expected_frame_id={expected_fid} current={current_fid}"),
                );
                return Err(SandboxError::Api(format!(
                    "STALE_FRAME_ABORT: expected frame_id={expected_fid}, current frame_id={current_fid}; re-observe before clicking"
                )));
            }
        }
        // Pre-click TOCTOU check: verify the top-level window under `px` has not been replaced
        // by an unexpected dialog/window since `target_hwnd` was focused. Same-process owned
        // modals/popups of `expected_hwnd` (e.g. Import / Font Substitution dialogs) are allowed
        // when `options.allow_owned_modal` is true (default).
        if let Some(expected_hwnd) = *self.target_hwnd.lock() {
            if let Some(actual_root) = self.window_mgr.root_window_at_point(px) {
                if actual_root != expected_hwnd {
                    if options.allow_owned_modal
                        && self
                            .window_mgr
                            .is_owned_modal_of(actual_root, expected_hwnd)
                    {
                        self.audit.record(
                            "TOCTOU_OWNED_MODAL_ALLOWED",
                            "Low",
                            "click",
                            actual_root,
                            format!("expected_hwnd={expected_hwnd} owned_modal={actual_root}"),
                        );
                    } else {
                        self.audit.record(
                            "TOCTOU_WINDOW_CHANGED",
                            "High",
                            "click",
                            actual_root,
                            format!("expected_hwnd={expected_hwnd} actual_root={actual_root}"),
                        );
                        return Err(SandboxError::Api(format!(
                            "TOCTOU_WINDOW_CHANGED: point ({},{}) now hits hwnd={actual_root} instead of target hwnd={expected_hwnd}",
                            px.x, px.y
                        )));
                    }
                }
            }
        }

        self.maybe_show_hud(verify_roi, options.hud);

        let act = || self.execute_click_at(px, button, clicks);
        if !options.verify {
            act()?;
            return Ok(ActionReport::executed(summary));
        }

        let before = self.capture.lock().capture(verify_roi).map_err(map_err)?;
        let measure = || {
            let after = self.capture.lock().capture(verify_roi).map_err(map_err)?;
            Ok(compute_frame_mad(&before, &after, 120))
        };
        let outcome = act_and_verify(
            act,
            measure,
            options.max_retries,
            Duration::from_millis(120),
        )?;
        if !outcome.verified {
            if let Some(target) = *self.target_hwnd.lock() {
                if let Ok(Some(modal_hwnd)) = self.window_mgr.detect_modal(target) {
                    return Ok(ActionReport::unexpected_modal(
                        summary,
                        modal_hwnd,
                        outcome.mad_diff,
                        outcome.attempts,
                    ));
                }
            }
        }
        Ok(ActionReport::verification(
            summary,
            outcome.verified,
            outcome.mad_diff,
            outcome.attempts,
            outcome.diagnostic,
        ))
    }

    fn click_text(&self, query: &str, region: Option<Rect>, fuzzy: bool) -> SandboxResult<String> {
        let hits = self.find_text(query, region, fuzzy)?;
        let first = hits
            .first()
            .ok_or_else(|| SandboxError::Api(format!("text not found: {query:?}")))?;
        let px = first.screen_center;
        self.guard
            .run_guarded(|g| mouse::click(px, MouseButton::Left, 1, &[], 0, g))
            .map_err(map_err)?;
        Ok(format!(
            "Clicked \"{}\" at px=({},{}) [{:?}]",
            first.text, px.x, px.y, first.source
        ))
    }

    fn type_text(
        &self,
        text: &str,
        clear_first: bool,
        press_enter: bool,
        options: ActionOptions,
    ) -> SandboxResult<ActionReport> {
        let char_count = text.chars().count();
        let summary = format!("Typed {char_count} chars");
        let verify_roi = self.active_capture_rect(None);

        if options.dry_run {
            return Ok(ActionReport::dry_run(
                format!("DRY_RUN preview: {summary}"),
                json!({
                    "action": "desktop_type",
                    "text": text,
                    "text_chars": char_count,
                    "clear_first": clear_first,
                    "clear_mode": options.clear_mode,
                    "press_enter": press_enter,
                    "target_rect": rect_array(verify_roi),
                    "win32_input_sent": false
                }),
            ));
        }

        let (fg_hwnd, fg_proc) = self.foreground_policy_context();
        if let Err(block) =
            self.policy
                .check_type_text(text, fg_hwnd, &fg_proc, options.approval_token.as_deref())
        {
            return Err(SandboxError::Api(format!(
                "POLICY_BLOCKED [{:?}]: {} (hwnd={}, action_hash={}, pending_token={})",
                block.risk,
                block.reason,
                block.target_hwnd,
                block.action_hash,
                block
                    .pending_token
                    .as_deref()
                    .unwrap_or("NONE_ALWAYS_BLOCK")
            )));
        }

        let act = || self.execute_type_text(text, clear_first, options.clear_mode, press_enter);
        if !options.verify {
            act()?;
            return Ok(ActionReport::executed(summary));
        }

        let before = self.capture.lock().capture(verify_roi).map_err(map_err)?;
        let measure = || {
            let after = self.capture.lock().capture(verify_roi).map_err(map_err)?;
            Ok(compute_frame_mad(&before, &after, 120))
        };
        // Non-idempotent guard: never auto-retry typing to prevent duplicated text entry.
        let outcome = act_and_verify(act, measure, 0, Duration::from_millis(120))?;
        if !outcome.verified {
            if let Some(target) = *self.target_hwnd.lock() {
                if let Ok(Some(modal_hwnd)) = self.window_mgr.detect_modal(target) {
                    return Ok(ActionReport::unexpected_modal(
                        summary,
                        modal_hwnd,
                        outcome.mad_diff,
                        outcome.attempts,
                    ));
                }
            }
        }
        Ok(ActionReport::verification(
            summary,
            outcome.verified,
            outcome.mad_diff,
            outcome.attempts,
            outcome.diagnostic,
        ))
    }

    fn hotkey(&self, keys: &str, options: ActionOptions) -> SandboxResult<ActionReport> {
        let vks = parse_hotkey(keys)?;
        let summary = format!("Hotkey sent: {keys}");
        if options.dry_run {
            let specs: Vec<_> = vks
                .iter()
                .map(|&vk| {
                    let (hw_vk, scan, extended) = keyboard::key_event_spec(vk);
                    json!({
                        "vk": format!("0x{vk:02X}"),
                        "hw_vk": format!("0x{hw_vk:02X}"),
                        "scan_code": format!("0x{scan:02X}"),
                        "extended": extended
                    })
                })
                .collect();
            return Ok(ActionReport::dry_run(
                format!("DRY_RUN preview: {summary}"),
                json!({
                    "action": "desktop_hotkey",
                    "keys": keys,
                    "vk_codes": vks.iter().map(|vk| format!("0x{vk:02X}")).collect::<Vec<_>>(),
                    "key_specs": specs,
                    "win32_input_sent": false
                }),
            ));
        }

        let (fg_hwnd, fg_proc) = self.foreground_policy_context();
        if let Err(block) =
            self.policy
                .check_hotkey(keys, fg_hwnd, &fg_proc, options.approval_token.as_deref())
        {
            return Err(SandboxError::Api(format!(
                "POLICY_BLOCKED [{:?}]: {} (hwnd={}, action_hash={}, pending_token={})",
                block.risk,
                block.reason,
                block.target_hwnd,
                block.action_hash,
                block
                    .pending_token
                    .as_deref()
                    .unwrap_or("NONE_ALWAYS_BLOCK")
            )));
        }

        let send_once = || -> SandboxResult<()> {
            let txn_req = crate::txn::TxnRequest {
                request_id: format!("hotkey-{}", self.frame_seq.load(Ordering::Relaxed)),
                step_index: 0,
                action_hash: cu_core::safety::action_fingerprint("hotkey", keys, fg_hwnd),
                precondition_hash: format!("hwnd:{fg_hwnd}:proc:{fg_proc}"),
                target_hwnd: fg_hwnd,
                channel: cu_core::journal::Channel::InProcess,
                risk: cu_core::safety::RiskLevel::High,
                deadline_ms: 3000,
                redacted_summary: format!("hotkey({keys})"),
            };
            let mut exec_err: Option<SandboxError> = None;
            let outcome = self.txn.execute(txn_req, |_txn_id| {
                match self.guard.run_guarded(|g| keyboard::hotkey(&vks, g)) {
                    Ok(()) => crate::txn::ChannelExecResult::Executed {
                        evidence_ids: vec![],
                        unexpected_modal: None,
                    },
                    Err(e) => {
                        exec_err = Some(map_err(e));
                        crate::txn::ChannelExecResult::TransientError {
                            detail: "hotkey_send_failed".into(),
                        }
                    }
                }
            });
            if let Some(e) = exec_err {
                return Err(e);
            }
            if let crate::txn::TxnOutcome::AbortedPrecondition { reason } = outcome {
                return Err(SandboxError::Api(reason));
            }
            Ok(())
        };

        if !options.verify {
            send_once()?;
            return Ok(ActionReport::executed(summary));
        }

        let verify_roi = self.active_capture_rect(None);
        let before = self.capture.lock().capture(verify_roi).map_err(map_err)?;
        let measure = || {
            let after = self.capture.lock().capture(verify_roi).map_err(map_err)?;
            Ok(compute_frame_mad(&before, &after, 120))
        };
        let outcome = act_and_verify(
            send_once,
            measure,
            options.max_retries,
            Duration::from_millis(140),
        )?;
        if !outcome.verified {
            if let Some(target) = *self.target_hwnd.lock() {
                if let Ok(Some(modal_hwnd)) = self.window_mgr.detect_modal(target) {
                    return Ok(ActionReport::unexpected_modal(
                        summary,
                        modal_hwnd,
                        outcome.mad_diff,
                        outcome.attempts,
                    ));
                }
            }
        }
        Ok(ActionReport::verification(
            summary,
            outcome.verified,
            outcome.mad_diff,
            outcome.attempts,
            outcome.diagnostic,
        ))
    }

    fn drag(
        &self,
        from: Point,
        to: Point,
        space: Space,
        button: &str,
        modifiers: &[String],
        duration_ms: u64,
        options: ActionOptions,
    ) -> SandboxResult<ActionReport> {
        let (p_from, p_to) = {
            let ctx = self.coord.lock();
            (
                ctx.resolve(space, from).map_err(map_err)?,
                ctx.resolve(space, to).map_err(map_err)?,
            )
        };
        let mut mod_vks = Vec::new();
        for m in modifiers {
            if let Some(vk) = parse_vk(m) {
                mod_vks.push(vk);
            }
        }
        let summary = format!(
            "Dragged ({},{}) -> ({},{})",
            p_from.x, p_from.y, p_to.x, p_to.y
        );
        if options.dry_run {
            return Ok(ActionReport::dry_run(
                format!("DRY_RUN preview: {summary}"),
                json!({
                    "action": "desktop_drag",
                    "from": { "x": p_from.x, "y": p_from.y },
                    "to": { "x": p_to.x, "y": p_to.y },
                    "input": {
                        "from_x": from.x,
                        "from_y": from.y,
                        "to_x": to.x,
                        "to_y": to.y,
                        "space": format!("{space:?}").to_lowercase()
                    },
                    "button": button,
                    "modifiers": modifiers,
                    "modifier_vk_codes": mod_vks.iter().map(|vk| format!("0x{vk:02X}")).collect::<Vec<_>>(),
                    "duration_ms": duration_ms,
                    "win32_input_sent": false
                }),
            ));
        }

        let drag_box = Rect::new(
            p_from.x.min(p_to.x) - 8,
            p_from.y.min(p_to.y) - 8,
            p_from.x.max(p_to.x) + 8,
            p_from.y.max(p_to.y) + 8,
        );
        self.maybe_show_hud(drag_box, options.hud);

        self.guard
            .run_guarded(|g| {
                mouse::drag(p_from, p_to, parse_button(button), &mod_vks, duration_ms, g)
            })
            .map_err(map_err)?;
        Ok(ActionReport::executed(summary))
    }

    fn scroll(&self, delta_y: i32, delta_x: i32) -> SandboxResult<String> {
        mouse::scroll(delta_y, delta_x).map_err(map_err)?;
        Ok(format!("Scrolled dy={delta_y}, dx={delta_x}"))
    }

    fn mouse_move_rel(&self, dx: i32, dy: i32, steps: u32, duration_ms: u64) -> SandboxResult<()> {
        self.guard
            .run_guarded(|g| mouse::move_rel(dx, dy, steps, duration_ms, g))
            .map_err(map_err)
    }

    fn wait_region_change(
        &self,
        region: Rect,
        min_diff: f32,
        timeout_ms: u64,
    ) -> SandboxResult<bool> {
        let mut cap = self.capture.lock();
        wait_region_change(
            &mut cap,
            region,
            min_diff,
            Duration::from_millis(timeout_ms),
            Duration::from_millis(80),
            &self.guard,
        )
        .map_err(map_err)
    }

    fn wait_region_settle(
        &self,
        region: Rect,
        stable_ms: u64,
        timeout_ms: u64,
    ) -> SandboxResult<bool> {
        let mut cap = self.capture.lock();
        wait_region_settle(
            &mut cap,
            region,
            Duration::from_millis(stable_ms),
            0.005,
            Duration::from_millis(timeout_ms),
            Duration::from_millis(80),
            &self.guard,
        )
        .map_err(map_err)
    }

    fn wait_text(
        &self,
        query: &str,
        region: Option<Rect>,
        timeout_ms: u64,
        fuzzy: bool,
    ) -> SandboxResult<bool> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        while Instant::now() < deadline {
            self.guard.check_emergency().map_err(map_err)?;
            if !self.find_text(query, region, fuzzy)?.is_empty() {
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(400));
        }
        Ok(false)
    }

    fn sleep(&self, ms: u64) -> SandboxResult<()> {
        let deadline = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < deadline {
            self.guard.check_emergency().map_err(map_err)?;
            let rem = deadline.saturating_duration_since(Instant::now());
            std::thread::sleep(rem.min(Duration::from_millis(120)));
        }
        Ok(())
    }

    fn clipboard_get(&self) -> SandboxResult<Option<String>> {
        clipboard::get_text().map_err(map_err)
    }

    fn clipboard_set(&self, text: &str) -> SandboxResult<()> {
        let (fg_hwnd, fg_proc) = self.foreground_policy_context();
        if let Err(block) = self
            .policy
            .check_clipboard_text(text, fg_hwnd, &fg_proc, None)
        {
            return Err(SandboxError::Api(format!(
                "POLICY_BLOCKED [{:?}]: {} (hwnd={}, action_hash={}, pending_token={})",
                block.risk,
                block.reason,
                block.target_hwnd,
                block.action_hash,
                block
                    .pending_token
                    .as_deref()
                    .unwrap_or("NONE_ALWAYS_BLOCK")
            )));
        }
        clipboard::set_text(text).map_err(map_err)
    }

    fn clipboard_formats(&self) -> SandboxResult<Vec<String>> {
        clipboard::list_formats().map_err(map_err)
    }

    fn clipboard_set_image_file(&self, path: &str) -> SandboxResult<()> {
        set_image_from_png_file(path)
    }

    fn pick_color(&self, x: i32, y: i32, space: Space) -> SandboxResult<(u8, u8, u8)> {
        let px = self
            .coord
            .lock()
            .resolve(space, Point::new(x, y))
            .map_err(map_err)?;
        let region = Rect::new(px.x, px.y, px.x + 1, px.y + 1);
        let frame = self.capture.lock().capture(region).map_err(map_err)?;
        frame.pick_color(px).ok_or_else(|| {
            SandboxError::Api(format!("failed to pick color at ({},{})", px.x, px.y))
        })
    }

    fn pixel_diff(
        &self,
        design: Rect,
        rendered: Rect,
        tolerance: u8,
        save_heatmap_to: Option<String>,
        return_heatmap: bool,
    ) -> SandboxResult<PixelDiffSummary> {
        let mut cap = self.capture.lock();
        let f_design = cap.capture(design).map_err(map_err)?;
        let f_rendered = cap.capture(rendered).map_err(map_err)?;
        let rep = pixel_diff(&f_design, &f_rendered, tolerance);
        finalize_pixel_diff_report(rep, save_heatmap_to, return_heatmap)
    }

    fn release_held(&self) -> usize {
        self.guard.release_all()
    }

    fn reset_state(&self) -> String {
        let released = self.guard.release_all();
        self.guard.clear_emergency();
        self.adaptive.clear();
        *self.last_frame.lock() = None;
        {
            let mut elems = self.last_uia_elements.lock();
            elems.clear();
            elems.shrink_to_fit();
        }
        *self.hud.lock() = None;
        format!("DesktopEngine reset (released {released} held inputs, adaptive/frame/UIA/HUD buffers reclaimed).")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_parser_handles_chords() {
        assert_eq!(
            parse_hotkey("ctrl+shift+p").unwrap(),
            vec![0x11, 0x10, 0x50]
        );
        assert_eq!(parse_hotkey("alt+f4").unwrap(), vec![0x12, 0x73]);
        assert!(parse_hotkey("unknown_key").is_err());
    }

    #[test]
    fn encode_frame_png_applies_requested_grid_annotation() {
        let width = 32u32;
        let height = 24u32;
        let stride = width * 4;
        let mut data = vec![0u8; (stride * height) as usize];
        for px in data.chunks_exact_mut(4) {
            px.copy_from_slice(&[0x30, 0x20, 0x10, 0xFF]);
        }
        let frame = RawFrame {
            width,
            height,
            stride,
            data,
            region: Rect::new(100, 100, 132, 124),
        };

        let plain = encode_frame_png(&frame, &[], false, false).unwrap();
        let gridded = encode_frame_png(&frame, &[], false, true).unwrap();
        const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
        assert_eq!(&plain[..8], PNG_SIGNATURE);
        assert_eq!(&gridded[..8], PNG_SIGNATURE);
        assert_ne!(plain, gridded);
    }

    fn solid_test_frame(width: u32, height: u32, bgra: [u8; 4]) -> RawFrame {
        let stride = width * 4;
        let mut data = vec![0u8; (stride * height) as usize];
        for px in data.chunks_exact_mut(4) {
            px.copy_from_slice(&bgra);
        }
        RawFrame {
            width,
            height,
            stride,
            data,
            region: Rect::new(0, 0, width as i32, height as i32),
        }
    }

    fn unique_temp_path(file_name: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "win-cu-rs-{}-{}-{file_name}",
            std::process::id(),
            nanos
        ))
    }

    #[test]
    fn pixel_diff_finalize_exports_heatmap_when_diff_present() {
        let mut design = solid_test_frame(3, 2, [10, 20, 30, 255]);
        let rendered = design.clone();
        design.data[2] = 200; // alter one blue channel beyond tolerance
        let rep = pixel_diff(&design, &rendered, 8);
        assert_eq!(rep.changed_pixels, 1);
        assert!(rep.diff_bbox.is_some());

        let path = unique_temp_path("diff-present.png");
        let path_string = path.to_string_lossy().into_owned();
        let summary = finalize_pixel_diff_report(rep, Some(path_string.clone()), true).unwrap();
        assert_eq!(summary.changed_pixels, 1);
        assert!(summary.diff_bbox.is_some());
        assert_eq!(
            summary.heatmap_saved_to.as_deref(),
            Some(path_string.as_str())
        );

        const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
        let returned_png = summary.heatmap_png.as_deref().unwrap();
        assert_eq!(&returned_png[..8], PNG_SIGNATURE);
        let disk_png = fs::read(&path).unwrap();
        assert_eq!(disk_png, returned_png);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn pixel_diff_finalize_returns_png_for_zero_diff() {
        let design = solid_test_frame(2, 2, [1, 2, 3, 255]);
        let rendered = design.clone();
        let rep = pixel_diff(&design, &rendered, 8);
        assert_eq!(rep.changed_pixels, 0);
        assert_eq!(rep.diff_ratio, 0.0);
        assert_eq!(rep.diff_bbox, None);

        let summary = finalize_pixel_diff_report(rep, None, true).unwrap();
        assert_eq!(summary.changed_pixels, 0);
        assert_eq!(summary.diff_bbox, None);
        assert!(summary.heatmap_saved_to.is_none());
        const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
        assert_eq!(&summary.heatmap_png.as_deref().unwrap()[..8], PNG_SIGNATURE);
    }

    #[test]
    fn png_file_decoder_produces_top_down_bgra_with_alpha() {
        let rgba = vec![
            255, 0, 0, 255, // red
            0, 255, 0, 128, // green, alpha 128
            0, 0, 255, 64, // blue, alpha 64
            255, 255, 255, 255, // white
        ];
        let png = encode_rgba_png(2, 2, &rgba).unwrap();
        let path = unique_temp_path("clipboard-image.png");
        fs::write(&path, &png).unwrap();
        let path_string = path.to_string_lossy().into_owned();

        let decoded = decode_png_file_as_bgra(&path_string);
        let _ = fs::remove_file(&path);
        let (roundtrip_png, width, height, bgra) = decoded.unwrap();

        assert_eq!(roundtrip_png, png);
        assert_eq!((width, height), (2, 2));
        assert_eq!(
            bgra,
            vec![
                0, 0, 255, 255, // red
                0, 255, 0, 128, // green, alpha 128
                255, 0, 0, 64, // blue, alpha 64
                255, 255, 255, 255, // white
            ]
        );
    }

    #[test]
    fn pixel_diff_finalize_rejects_invalid_heatmap_path() {
        let design = solid_test_frame(2, 2, [1, 2, 3, 255]);
        let rendered = design.clone();
        let rep = pixel_diff(&design, &rendered, 8);

        let empty_err = finalize_pixel_diff_report(rep.clone(), Some(String::new()), false)
            .unwrap_err()
            .to_string();
        assert!(empty_err.contains("must not be empty"));

        let missing_dir = unique_temp_path("missing-parent")
            .parent()
            .unwrap()
            .join(format!("win-cu-rs-no-such-dir-{}", std::process::id()))
            .join("heatmap.png");
        let missing_string = missing_dir.to_string_lossy().into_owned();
        let err = finalize_pixel_diff_report(rep, Some(missing_string), false)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("parent directory does not exist"),
            "unexpected error: {err}"
        );
    }
    #[test]
    fn act_and_verify_detects_visual_change_on_first_attempt() {
        let mut actions = 0u32;
        let outcome = act_and_verify(
            || {
                actions += 1;
                Ok(())
            },
            || Ok(0.01),
            1,
            Duration::ZERO,
        )
        .unwrap();
        assert_eq!(actions, 1);
        assert_eq!(outcome.attempts, 1);
        assert!(outcome.verified);
        assert_eq!(outcome.mad_diff, 0.01);
        assert_eq!(outcome.diagnostic, "visual_change_detected");
    }

    #[test]
    fn act_and_verify_retries_until_retry_budget_is_exhausted() {
        let mut actions = 0u32;
        let outcome = act_and_verify(
            || {
                actions += 1;
                Ok(())
            },
            || Ok(0.0),
            2,
            Duration::ZERO,
        )
        .unwrap();
        assert_eq!(actions, 3);
        assert_eq!(outcome.attempts, 3);
        assert!(!outcome.verified);
        assert_eq!(outcome.diagnostic, "no_visual_change_detected");
    }

    #[test]
    fn click_verify_roi_is_centered_and_clamped_to_screen_bounds() {
        let bounds = Rect::new(0, 0, 1920, 1080);
        assert_eq!(
            roi_around_point(Point::new(100, 100), 120, 80, bounds),
            Rect::new(40, 60, 160, 140)
        );
        assert_eq!(
            roi_around_point(Point::new(0, 0), 120, 80, bounds),
            Rect::new(0, 0, 120, 80)
        );
        assert_eq!(
            roi_around_point(Point::new(1919, 1079), 120, 80, bounds),
            Rect::new(1800, 1000, 1920, 1080)
        );
    }

    #[test]
    fn high_risk_dry_run_actions_return_previews_without_input() {
        let engine = DesktopEngine::new().unwrap();
        let dry = ActionOptions {
            dry_run: true,
            ..ActionOptions::default()
        };

        let click = engine
            .click(10, 10, Space::Px, "left", 1, None, dry.clone())
            .unwrap();
        assert!(click.dry_run);
        assert_eq!(click.attempts, 0);
        assert_eq!(click.preview.as_ref().unwrap()["win32_input_sent"], false);

        let typed = engine
            .type_text("hello", false, false, dry.clone())
            .unwrap();
        assert!(typed.dry_run);
        assert_eq!(typed.attempts, 0);
        assert_eq!(typed.preview.as_ref().unwrap()["win32_input_sent"], false);

        let hotkey = engine.hotkey("ctrl+shift+p", dry.clone()).unwrap();
        assert!(hotkey.dry_run);
        assert_eq!(hotkey.attempts, 0);
        assert_eq!(hotkey.preview.as_ref().unwrap()["win32_input_sent"], false);

        let drag = engine
            .drag(
                Point::new(10, 10),
                Point::new(20, 20),
                Space::Px,
                "left",
                &[],
                100,
                dry,
            )
            .unwrap();
        assert!(drag.dry_run);
        assert_eq!(drag.attempts, 0);
        assert_eq!(drag.preview.as_ref().unwrap()["win32_input_sent"], false);
    }
}
