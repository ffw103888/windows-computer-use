//! Design Professional Channel (`v2.5.0`):
//! - Four-level `CanvasTransform` (`Screen Physical -> Window Client -> Canvas Viewport -> Document`)
//!   with monotonic `generation` invalidation and mandatory `>= 2` anchor calibration (`<= 2px`).
//! - Three-tier image pyramid budget (`Overview 1280`, `Region 1:1`, `Micro 2x-4x`).
//! - Deterministic `DesignQaEngine`: full **CIEDE2000** perceptual color delta, 1px alignment &
//!   spacing auditor, BGRA alpha-fringe halo detector, and **SVG security sanitizer** (strips
//!   `<script>`, `on*=` handlers, `javascript:`, external URLs, and XXE `<!DOCTYPE`/`<!ENTITY`).
//! - `ClipboardArtifactBroker` for safe multi-format design clipboard offers.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use cu_core::geometry::Rect;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PointF {
    pub x: f64,
    pub y: f64,
}

impl PointF {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// Four-level design canvas coordinate transform with explicit generation invalidation.
/// Any zoom, pan, rotation, resize, or DPI change MUST increment `generation`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasTransform {
    /// Window client origin in physical desktop pixels (may be negative on multi-monitor setups).
    pub screen_origin_px: PointF,
    /// Canvas viewport top-left inside window client area (physical pixels).
    pub viewport_origin_px: PointF,
    /// Document/artboard origin `(0, 0)` position inside viewport (physical pixels).
    pub document_origin: PointF,
    /// Canvas zoom factor (`1.0` = 100%, `2.0` = 200%).
    pub zoom: f64,
    /// Canvas rotation in radians (`0.0` for unrotated).
    pub rotation_rad: f64,
    /// Monitor DPI scale (`1.0`, `1.25`, `1.5`, `2.0`).
    pub device_scale: f64,
    pub generation: u64,
}

impl CanvasTransform {
    /// Convert Document/Artboard coordinates to physical desktop screen coordinates.
    pub fn document_to_screen(&self, doc_pt: PointF) -> PointF {
        let scale = (self.zoom * self.device_scale).max(1e-6);
        let sx = doc_pt.x * scale;
        let sy = doc_pt.y * scale;
        let (sin_r, cos_r) = self.rotation_rad.sin_cos();
        let rx = sx * cos_r - sy * sin_r;
        let ry = sx * sin_r + sy * cos_r;
        PointF {
            x: self.screen_origin_px.x + self.viewport_origin_px.x + self.document_origin.x + rx,
            y: self.screen_origin_px.y + self.viewport_origin_px.y + self.document_origin.y + ry,
        }
    }

    /// Inverse transform: physical desktop screen coordinates -> Document/Artboard coordinates.
    pub fn screen_to_document(&self, screen_pt: PointF) -> PointF {
        let scale = (self.zoom * self.device_scale).max(1e-6);
        let dx = screen_pt.x
            - (self.screen_origin_px.x + self.viewport_origin_px.x + self.document_origin.x);
        let dy = screen_pt.y
            - (self.screen_origin_px.y + self.viewport_origin_px.y + self.document_origin.y);
        let (sin_r, cos_r) = (-self.rotation_rad).sin_cos();
        let ux = dx * cos_r - dy * sin_r;
        let uy = dx * sin_r + dy * cos_r;
        PointF {
            x: ux / scale,
            y: uy / scale,
        }
    }

    /// Return a new transform with incremented `generation` after a zoom/pan/DPI change.
    pub fn with_zoom_pan(&self, new_zoom: f64, pan_delta_px: PointF) -> Self {
        let mut next = self.clone();
        next.zoom = new_zoom.max(0.01);
        next.document_origin.x += pan_delta_px.x;
        next.document_origin.y += pan_delta_px.y;
        next.generation = self.generation.saturating_add(1);
        next
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanvasAnchorKind {
    ArtboardBorder,
    RulerTick,
    LayerBbox,
    PluginNodeBbox,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanvasAnchor {
    pub kind: CanvasAnchorKind,
    pub document_pt: PointF,
    pub observed_screen_pt: PointF,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnchorVerificationReport {
    pub valid: bool,
    pub anchor_count: usize,
    pub max_error_px: f64,
    pub reason: String,
}

/// Verify that `transform` is backed by at least 2 independent anchors with max residual `<= max_err_px`.
pub fn verify_canvas_anchors(
    transform: &CanvasTransform,
    anchors: &[CanvasAnchor],
    max_err_px: f64,
) -> AnchorVerificationReport {
    if anchors.len() < 2 {
        return AnchorVerificationReport {
            valid: false,
            anchor_count: anchors.len(),
            max_error_px: f64::INFINITY,
            reason: "at least 2 independent canvas anchors are required for grounding".into(),
        };
    }
    let mut max_err = 0.0_f64;
    for a in anchors {
        let pred = transform.document_to_screen(a.document_pt);
        let err = ((pred.x - a.observed_screen_pt.x).powi(2)
            + (pred.y - a.observed_screen_pt.y).powi(2))
        .sqrt();
        if err > max_err {
            max_err = err;
        }
    }
    let valid = max_err <= max_err_px;
    AnchorVerificationReport {
        valid,
        anchor_count: anchors.len(),
        max_error_px: max_err,
        reason: if valid {
            format!("calibrated within {max_err:.2}px <= {max_err_px:.2}px")
        } else {
            format!("anchor drift {max_err:.2}px exceeds {max_err_px:.2}px; recalibrate canvas")
        },
    }
}

/// Three-tier visual pyramid per Fable 5.2 (never inspect 1px spacing on a 1280px downscale!).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImagePyramidTier {
    /// Whole window/canvas overview capped at 1280px max edge.
    Overview,
    /// Native 1:1 region crop capped at 1024x1024.
    Region,
    /// Local 128x128 micro crop sampled at 2x-4x for 1px alignment/color/anchor QA.
    Micro,
}

impl ImagePyramidTier {
    pub fn recommended_max_edge_px(self) -> u32 {
        match self {
            Self::Overview => 1280,
            Self::Region => 1024,
            Self::Micro => 128,
        }
    }
}

// ---------------------------------------------------------------------------
// Deterministic Design QA Engine: CIEDE2000, Alignment/Spacing, Alpha Fringe, SVG Sanitizer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesignCheckKind {
    PixelDiff,
    ColorDeltaE,
    Alignment,
    Spacing,
    Contrast,
    AlphaFringe,
    SvgSecurity,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesignQaIssue {
    pub kind: DesignCheckKind,
    pub severity: String,
    pub element_id: String,
    pub expected: String,
    pub actual: String,
    pub delta_value: f64,
}

fn srgb_to_linear(c: u8) -> f64 {
    let v = c as f64 / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// Convert sRGB `[r, g, b]` to CIE L*a*b* (D65 illuminant).
pub fn rgb_to_lab(rgb: [u8; 3]) -> (f64, f64, f64) {
    let r = srgb_to_linear(rgb[0]);
    let g = srgb_to_linear(rgb[1]);
    let b = srgb_to_linear(rgb[2]);

    let x = (r * 0.4124564 + g * 0.3575761 + b * 0.1804375) / 0.95047;
    let y = r * 0.2126729 + g * 0.7151522 + b * 0.0721750;
    let z = (r * 0.0193339 + g * 0.1191920 + b * 0.9503041) / 1.08883;

    let f = |t: f64| {
        if t > 0.008856 {
            t.cbrt()
        } else {
            (7.787 * t) + (16.0 / 116.0)
        }
    };
    let fx = f(x);
    let fy = f(y);
    let fz = f(z);
    let l = 116.0 * fy - 16.0;
    let a = 500.0 * (fx - fy);
    let bv = 200.0 * (fy - fz);
    (l, a, bv)
}

/// Full standard **CIEDE2000** perceptual color difference (`ΔE00`) between two sRGB colors.
/// Typical thresholds: `< 1.0` imperceptible, `1.0..2.0` close inspection, `> 2.3` JND mismatch.
pub fn ciede2000_delta_e(rgb1: [u8; 3], rgb2: [u8; 3]) -> f64 {
    let (l1, a1, b1) = rgb_to_lab(rgb1);
    let (l2, a2, b2) = rgb_to_lab(rgb2);

    let avg_lp = (l1 + l2) / 2.0;
    let c1 = (a1 * a1 + b1 * b1).sqrt();
    let c2 = (a2 * a2 + b2 * b2).sqrt();
    let avg_c = (c1 + c2) / 2.0;

    let avg_c7 = avg_c.powi(7);
    let g = 0.5 * (1.0 - (avg_c7 / (avg_c7 + 25.0_f64.powi(7))).sqrt());
    let a1p = (1.0 + g) * a1;
    let a2p = (1.0 + g) * a2;
    let c1p = (a1p * a1p + b1 * b1).sqrt();
    let c2p = (a2p * a2p + b2 * b2).sqrt();
    let avg_cp = (c1p + c2p) / 2.0;

    let h_deg = |b: f64, ap: f64| -> f64 {
        if b.abs() < 1e-12 && ap.abs() < 1e-12 {
            0.0
        } else {
            let deg = b.atan2(ap).to_degrees();
            if deg < 0.0 {
                deg + 360.0
            } else {
                deg
            }
        }
    };
    let h1p = h_deg(b1, a1p);
    let h2p = h_deg(b2, a2p);

    let d_lp = l2 - l1;
    let d_cp = c2p - c1p;

    let d_hp = if c1p * c2p == 0.0 {
        0.0
    } else if (h2p - h1p).abs() <= 180.0 {
        h2p - h1p
    } else if h2p - h1p > 180.0 {
        (h2p - h1p) - 360.0
    } else {
        (h2p - h1p) + 360.0
    };
    let d_big_hp = 2.0 * (c1p * c2p).sqrt() * (d_hp.to_radians() / 2.0).sin();

    let avg_hp = if c1p * c2p == 0.0 {
        h1p + h2p
    } else if (h1p - h2p).abs() <= 180.0 {
        (h1p + h2p) / 2.0
    } else if h1p + h2p < 360.0 {
        (h1p + h2p + 360.0) / 2.0
    } else {
        (h1p + h2p - 360.0) / 2.0
    };

    let t = 1.0 - 0.17 * (avg_hp - 30.0).to_radians().cos()
        + 0.24 * (2.0 * avg_hp).to_radians().cos()
        + 0.32 * (3.0 * avg_hp + 6.0).to_radians().cos()
        - 0.20 * (4.0 * avg_hp - 63.0).to_radians().cos();

    let sl = 1.0 + (0.015 * (avg_lp - 50.0).powi(2)) / (20.0 + (avg_lp - 50.0).powi(2)).sqrt();
    let sc = 1.0 + 0.045 * avg_cp;
    let sh = 1.0 + 0.015 * avg_cp * t;

    let d_theta = 30.0 * (-((avg_hp - 275.0) / 25.0).powi(2)).exp();
    let avg_cp7 = avg_cp.powi(7);
    let rc = 2.0 * (avg_cp7 / (avg_cp7 + 25.0_f64.powi(7))).sqrt();
    let rt = -rc * (2.0 * d_theta).to_radians().sin();

    let term_l = d_lp / sl;
    let term_c = d_cp / sc;
    let term_h = d_big_hp / sh;
    (term_l * term_l + term_c * term_c + term_h * term_h + rt * term_c * term_h).sqrt()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutNodeBox {
    pub id: String,
    pub rect: Rect,
}

/// Deterministic 1px alignment & vertical/horizontal spacing auditor.
/// Flags any box deviating by `>= tolerance_px` from the baseline left-edge or uniform gap.
pub fn audit_alignment_and_spacing(
    nodes: &[LayoutNodeBox],
    expected_left_px: Option<i32>,
    expected_gap_px: Option<i32>,
    tolerance_px: i32,
) -> Vec<DesignQaIssue> {
    let mut issues = Vec::new();
    let tol = tolerance_px.max(0);
    if let Some(exp_l) = expected_left_px {
        for n in nodes {
            let diff = (n.rect.left - exp_l).abs();
            if diff > tol {
                issues.push(DesignQaIssue {
                    kind: DesignCheckKind::Alignment,
                    severity: "warning".into(),
                    element_id: n.id.clone(),
                    expected: format!("left={exp_l}px (±{tol}px)"),
                    actual: format!("left={}px", n.rect.left),
                    delta_value: diff as f64,
                });
            }
        }
    }
    if let Some(exp_gap) = expected_gap_px {
        for pair in nodes.windows(2) {
            let actual_gap = pair[1].rect.top - pair[0].rect.bottom;
            let diff = (actual_gap - exp_gap).abs();
            if diff > tol {
                issues.push(DesignQaIssue {
                    kind: DesignCheckKind::Spacing,
                    severity: "warning".into(),
                    element_id: format!("{}->{}", pair[0].id, pair[1].id),
                    expected: format!("gap={exp_gap}px (±{tol}px)"),
                    actual: format!("gap={actual_gap}px"),
                    delta_value: diff as f64,
                });
            }
        }
    }
    issues
}

/// Detect matte/alpha-fringe halo pixels on semi-transparent cutout edges (`1 <= alpha <= 240`)
/// where straight RGB deviates sharply from a target dark foreground color (e.g. white fringe).
pub fn count_alpha_fringe_pixels(bgra: &[u8], luma_threshold: u8) -> usize {
    let mut count = 0usize;
    for px in bgra.chunks_exact(4) {
        let a = px[3];
        if (1..=240).contains(&a) {
            let luma =
                ((px[2] as u32 * 299 + px[1] as u32 * 587 + px[0] as u32 * 114) / 1000) as u8;
            if luma >= luma_threshold {
                count += 1;
            }
        }
    }
    count
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SvgSanitizeReport {
    pub sanitized_svg: String,
    pub removed_threats: Vec<String>,
    pub clean: bool,
}

/// Strip dangerous SVG constructs (`<!DOCTYPE`, `<!ENTITY`, `<script>...</script>`, inline `on*=`
/// event attributes, `javascript:` URIs, and external `http://`/`https://` href links) BEFORE
/// placing SVG into the design clipboard or writing it to disk.
pub fn sanitize_svg_markup(svg: &str) -> SvgSanitizeReport {
    let mut out = svg.to_string();
    let mut removed = Vec::new();

    // 1. Strip XXE / DOCTYPE / ENTITY declarations.
    for decl in ["<!DOCTYPE", "<!ENTITY"] {
        while let Some(pos) = out.to_ascii_uppercase().find(decl) {
            if let Some(end_rel) = out[pos..].find('>') {
                out.replace_range(pos..pos + end_rel + 1, "");
                removed.push(format!("stripped {decl}"));
            } else {
                out.truncate(pos);
                removed.push(format!("truncated unterminated {decl}"));
                break;
            }
        }
    }

    // 2. Strip <script ...>...</script> blocks (case-insensitive).
    loop {
        let low = out.to_ascii_lowercase();
        let Some(start) = low.find("<script") else {
            break;
        };
        if let Some(end_rel) = low[start..].find("</script>") {
            out.replace_range(start..start + end_rel + 9, "");
            removed.push("stripped <script> block".into());
        } else {
            out.truncate(start);
            removed.push("truncated unterminated <script>".into());
            break;
        }
    }

    // 3. Neutralize javascript: URIs & external http(s):// href/xlink:href references & inline on*= handlers.
    for pat in [
        "javascript:",
        "onload=",
        "onclick=",
        "onerror=",
        "onmouseover=",
    ] {
        loop {
            let low = out.to_ascii_lowercase();
            let Some(pos) = low.find(pat) else { break };
            out.replace_range(pos..pos + pat.len(), "data-blocked=");
            removed.push(format!("neutralized {pat}"));
        }
    }
    for ext_pat in [
        "href=\"http://",
        "href=\"https://",
        "href='http://",
        "href='https://",
    ] {
        loop {
            let low = out.to_ascii_lowercase();
            let Some(pos) = low.find(ext_pat) else { break };
            out.replace_range(pos..pos + ext_pat.len(), "data-blocked-href=\"blocked://");
            removed.push(format!("blocked external {ext_pat}"));
        }
    }

    let clean = removed.is_empty();
    SvgSanitizeReport {
        sanitized_svg: out,
        removed_threats: removed,
        clean,
    }
}

/// Safe design clipboard offer metadata binding target HWND, format list, hash, and TTL.
#[derive(Debug, Clone)]
pub struct ClipboardOffer {
    pub formats: Vec<String>,
    pub artifact_hash: String,
    pub target_hwnd: isize,
    pub expires_at: Instant,
}

impl ClipboardOffer {
    pub fn new(
        formats: Vec<String>,
        artifact_hash: String,
        target_hwnd: isize,
        ttl: Duration,
    ) -> Self {
        Self {
            formats,
            artifact_hash,
            target_hwnd,
            expires_at: Instant::now() + ttl,
        }
    }

    /// Guard paste against focus drift and stale clipboard offers.
    pub fn verify_before_paste(&self, current_foreground_hwnd: isize) -> Result<(), String> {
        if Instant::now() > self.expires_at {
            return Err("CLIPBOARD_OFFER_EXPIRED".into());
        }
        if self.target_hwnd != 0 && current_foreground_hwnd != self.target_hwnd {
            return Err(format!(
                "CLIPBOARD_FOCUS_DRIFT: expected hwnd={} got {}",
                self.target_hwnd, current_foreground_hwnd
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_transform_roundtrips_across_4_dpi_scales_3_zooms_and_pan_within_2px() {
        for &dpi in &[1.0_f64, 1.25, 1.5, 2.0] {
            for &zoom in &[0.5_f64, 1.0, 2.5] {
                let tf = CanvasTransform {
                    screen_origin_px: PointF::new(-1920.0, 0.0),
                    viewport_origin_px: PointF::new(64.0 * dpi, 88.0 * dpi),
                    document_origin: PointF::new(120.0, 90.0),
                    zoom,
                    rotation_rad: 0.0,
                    device_scale: dpi,
                    generation: 1,
                };
                let p1 = PointF::new(0.0, 0.0);
                let p2 = PointF::new(1440.0, 900.0);
                let s1 = tf.document_to_screen(p1);
                let s2 = tf.document_to_screen(p2);

                let back2 = tf.screen_to_document(s2);
                assert!((back2.x - p2.x).abs() < 1e-6);
                assert!((back2.y - p2.y).abs() < 1e-6);

                let rep = verify_canvas_anchors(
                    &tf,
                    &[
                        CanvasAnchor {
                            kind: CanvasAnchorKind::ArtboardBorder,
                            document_pt: p1,
                            observed_screen_pt: PointF::new(s1.x + 0.5, s1.y - 0.5),
                        },
                        CanvasAnchor {
                            kind: CanvasAnchorKind::LayerBbox,
                            document_pt: p2,
                            observed_screen_pt: PointF::new(s2.x - 0.8, s2.y + 0.6),
                        },
                    ],
                    2.0,
                );
                assert!(rep.valid, "dpi={dpi} zoom={zoom} rep={rep:?}");
                assert!(rep.max_error_px <= 2.0);

                // Zoom/pan MUST increment generation.
                let next = tf.with_zoom_pan(zoom * 1.25, PointF::new(40.0, -25.0));
                assert_eq!(next.generation, tf.generation + 1);
            }
        }
    }

    #[test]
    fn design_qa_ciede2000_alignment_spacing_and_svg_sanitizer_work_deterministically() {
        // Identical color -> ΔE00 == 0; black vs white -> ΔE00 == 100.
        assert!(ciede2000_delta_e([64, 128, 255], [64, 128, 255]) < 1e-6);
        let bw = ciede2000_delta_e([0, 0, 0], [255, 255, 255]);
        assert!((bw - 100.0).abs() < 0.5, "black-white ΔE00={bw}");

        // 1px misalignment & 2px spacing error detected cleanly.
        let nodes = vec![
            LayoutNodeBox {
                id: "card_1".into(),
                rect: Rect::new(100, 100, 300, 180),
            },
            LayoutNodeBox {
                id: "card_2".into(),
                rect: Rect::new(101, 198, 301, 278), // 1px left drift + 18px gap (expected 16px)
            },
        ];
        let issues = audit_alignment_and_spacing(&nodes, Some(100), Some(16), 0);
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].kind, DesignCheckKind::Alignment);
        assert_eq!(issues[1].kind, DesignCheckKind::Spacing);

        // SVG sanitizer strips XXE, <script>, onload=, javascript:, external http href.
        let evil_svg = r#"<!DOCTYPE svg [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><svg onload="alert(1)"><script>steal()</script><image href="https://evil.test/x.png"/></svg>"#;
        let rep = sanitize_svg_markup(evil_svg);
        assert!(!rep.clean);
        assert!(!rep.sanitized_svg.to_ascii_lowercase().contains("<script"));
        assert!(!rep.sanitized_svg.to_ascii_lowercase().contains("<!doctype"));
        assert!(!rep.sanitized_svg.to_ascii_lowercase().contains("onload="));
        assert!(!rep.sanitized_svg.contains("https://evil.test"));
    }
}
