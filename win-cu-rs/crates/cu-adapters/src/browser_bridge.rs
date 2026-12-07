//! Chrome / Edge Native Messaging Browser Bridge (`v1.8.0`).
//!
//! Strictly implements Fable 5.2's v2.0.0 browser bridge specification:
//! - **Stateless host shim architecture**: `win-cu-nm-shim.exe` is the Native Messaging host;
//!   main `win-cu-mcp.exe` NEVER runs inside Chrome/Edge's Job Object.
//! - **1 MB hard host->browser payload assertion**: `NM_MAX_HOST_TO_BROWSER_BYTES = 1_000_000`.
//! - **32-bit native-endian length-prefixed UTF-8 JSON framing** over exclusive binary stdout.
//! - **Three-state `BridgeState::{Connected, Reconnecting, Unavailable}`** with automatic WGC/UIA
//!   fallback when the MV3 Service Worker is reclaimed or enterprise `runtime_blocked_hosts` blocks attach.
//! - **6 high-level commands** (`SnapshotAxTree`, `QueryElements`, `ClickElement`, `TypeInto`,
//!   `WaitReady`, `GetBox`, plus `GetPasswordBoxes` for CDP redaction); `Fetch.*` is hard-blocked.
//! - **No generic `css_to_screen()`**: viewport-to-screen conversion is type-restricted exclusively
//!   to [`NativeOverlayReason`] (`FileDialog`, `DownloadBar`, `PermissionPrompt`, `PasswordRedaction`).
//! - **Zero `Committed` false positives**: `onDetach` / `onDisconnect` mid-command always returns
//!   [`BridgeCallOutcome::DetachedUnknownEffect`].

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

/// Chrome/Edge Native Messaging host -> browser single-message ceiling (1 MB).
pub const NM_MAX_HOST_TO_BROWSER_BYTES: usize = 1_000_000;

/// Safety cap for browser -> host messages (protocol allows 4 GB; cap at 32 MB to bound RAM).
pub const NM_MAX_BROWSER_TO_HOST_BYTES: usize = 32 * 1024 * 1024;

/// Default Native Messaging host name registered under HKCU for Chrome & Edge.
pub const NM_HOST_NAME: &str = "com.wincu.rs.bridge";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeState {
    Connected { since: Instant },
    Reconnecting,
    Unavailable { reason: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeRef {
    pub frame_id: String,
    pub backend_node_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CssBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub frame_id: String,
    pub is_oopif: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ViewportMetrics {
    pub window_left_px: i32,
    pub window_top_px: i32,
    /// Browser chrome top inset (tab strip + address bar + optional bookmarks bar) in physical px.
    pub ui_offset_top_px: f64,
    pub ui_offset_left_px: f64,
    pub device_pixel_ratio: f64,
    pub page_zoom: f64,
    pub visual_viewport_offset_x: f64,
    pub visual_viewport_offset_y: f64,
}

/// Strictly enumerated reasons where CSS viewport coordinates may be mapped to desktop physical px.
/// Per Fable 5.2's cut list, NO generic `css_to_screen()` function exists; normal DOM clicks MUST
/// stay inside CDP `ClickElement`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeOverlayReason {
    FileDialog,
    DownloadBar,
    PermissionPrompt,
    PasswordRedaction,
}

/// Convert a CSS box to physical desktop pixel rectangle `(left, top, right, bottom)` ONLY for
/// one of the 4 explicitly permitted native-overlay / redaction reasons.
pub fn css_box_to_screen_rect_restricted(
    box_css: &CssBox,
    vp: &ViewportMetrics,
    _reason: NativeOverlayReason,
) -> (i32, i32, i32, i32) {
    let scale = (vp.device_pixel_ratio * vp.page_zoom).max(0.25);
    let left = vp.window_left_px as f64
        + vp.ui_offset_left_px
        + (box_css.x + vp.visual_viewport_offset_x) * scale;
    let top = vp.window_top_px as f64
        + vp.ui_offset_top_px
        + (box_css.y + vp.visual_viewport_offset_y) * scale;
    let right = left + box_css.width * scale;
    let bottom = top + box_css.height * scale;
    (
        left.round() as i32,
        top.round() as i32,
        right.round() as i32,
        bottom.round() as i32,
    )
}

/// High-level Browser Bridge commands (CDP implementation details stay inside the MV3 extension).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum BrowserCmd {
    SnapshotAxTree {
        tab_id: i64,
        max_nodes: u32,
    },
    QueryElements {
        tab_id: i64,
        selector: String,
    },
    ClickElement {
        tab_id: i64,
        node: NodeRef,
    },
    TypeInto {
        tab_id: i64,
        node: NodeRef,
        text: String,
    },
    WaitReady {
        tab_id: i64,
        idle_ms: u32,
        max_ms: u32,
    },
    GetBox {
        tab_id: i64,
        node: NodeRef,
    },
    /// Recursively locates `input[type=password]` and payment fields across main frame & OOPIFs.
    GetPasswordBoxes {
        tab_id: i64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeWireRequest {
    pub txn_id: u64,
    pub session_nonce: String,
    pub command: BrowserCmd,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum BridgeWireResponse {
    Ok {
        txn_id: u64,
        dom_generation: u64,
        data: serde_json::Value,
    },
    EnterpriseBlocked {
        txn_id: u64,
        host: String,
        detail: String,
    },
    Detached {
        txn_id: u64,
        reason: String,
    },
    Error {
        txn_id: u64,
        code: String,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum BridgeCallOutcome {
    /// Completed with DOM payload strictly tagged as `UntrustedDom` by callers.
    Completed {
        dom_generation: u64,
        data: serde_json::Value,
    },
    /// Bridge is unavailable or blocked by enterprise `runtime_blocked_hosts` -> degrade to WGC/UIA.
    FallbackToDesktopCapture { code: String, reason: String },
    /// `onDetach` / `onDisconnect` occurred mid-command -> MUST map to `UnknownEffect`!
    DetachedUnknownEffect { txn_id: u64, reason: String },
    /// Blocked by PolicyGuard (e.g., `Fetch.*`, forbidden CDP script/input).
    PolicyBlocked { reason: String },
}

#[derive(Debug, thiserror::Error)]
pub enum NmFrameError {
    #[error("NM host->browser payload {len} bytes exceeds hard 1MB limit ({NM_MAX_HOST_TO_BROWSER_BYTES})")]
    HostPayloadTooLarge { len: usize },
    #[error(
        "NM browser->host payload {len} bytes exceeds safety cap ({NM_MAX_BROWSER_TO_HOST_BYTES})"
    )]
    BrowserPayloadTooLarge { len: usize },
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("EOF on Native Messaging stream")]
    Eof,
}

/// Write one 32-bit native-endian length-prefixed UTF-8 JSON frame from host -> browser.
/// Enforces the hard `< 1_000_000` byte Native Messaging limit BEFORE emitting a single byte.
pub fn write_nm_host_message<W: Write, T: Serialize>(
    writer: &mut W,
    msg: &T,
) -> Result<usize, NmFrameError> {
    let payload = serde_json::to_vec(msg)?;
    if payload.len() >= NM_MAX_HOST_TO_BROWSER_BYTES {
        return Err(NmFrameError::HostPayloadTooLarge { len: payload.len() });
    }
    let len_u32 = payload.len() as u32;
    writer.write_all(&len_u32.to_ne_bytes())?;
    writer.write_all(&payload)?;
    writer.flush()?;
    Ok(payload.len())
}

/// Read one 32-bit native-endian length-prefixed UTF-8 JSON frame from browser -> host.
pub fn read_nm_browser_message<R: Read>(reader: &mut R) -> Result<Vec<u8>, NmFrameError> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Err(NmFrameError::Eof),
        Err(e) => return Err(NmFrameError::Io(e)),
    }
    let len = u32::from_ne_bytes(len_buf) as usize;
    if len == 0 || len > NM_MAX_BROWSER_TO_HOST_BYTES {
        return Err(NmFrameError::BrowserPayloadTooLarge { len });
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    Ok(buf)
}

/// Validate Chrome/Edge Native Messaging caller origin against `allowed_origins`.
pub fn validate_nm_origin(caller_arg: Option<&str>, allowed_origins: &[&str]) -> bool {
    let Some(origin) = caller_arg else {
        return false;
    };
    let normalized = origin.trim().to_ascii_lowercase();
    allowed_origins
        .iter()
        .any(|allowed| allowed.trim().to_ascii_lowercase() == normalized)
}

/// Policy check for CDP / Browser Bridge operations:
/// - `Fetch.*` network interception is unconditionally disabled in v2.0.
/// - Dangerous JS/shell/exfiltration patterns in `TypeInto` or selectors are blocked.
pub fn check_browser_cmd_policy(cmd: &BrowserCmd) -> Result<(), String> {
    match cmd {
        BrowserCmd::QueryElements { selector, .. } => {
            let low = selector.to_ascii_lowercase();
            if low.contains("javascript:") || low.contains("fetch.") {
                return Err("CDP_POLICY_BLOCKED: disallowed selector payload".into());
            }
            Ok(())
        }
        BrowserCmd::TypeInto { text, .. } => {
            let low = text.to_ascii_lowercase();
            if low.contains("fetch.enable")
                || low.contains("runtime.evaluate")
                || low.contains("format c:")
                || low.contains("rm -rf")
            {
                return Err(
                    "CDP_POLICY_BLOCKED: dangerous command text rejected in browser bridge".into(),
                );
            }
            Ok(())
        }
        BrowserCmd::SnapshotAxTree { .. }
        | BrowserCmd::ClickElement { .. }
        | BrowserCmd::WaitReady { .. }
        | BrowserCmd::GetBox { .. }
        | BrowserCmd::GetPasswordBoxes { .. } => Ok(()),
    }
}

/// Reject any raw CDP method in the forbidden `Fetch.*` domain.
pub fn validate_cdp_method_allowed(method: &str) -> Result<(), String> {
    let trimmed = method.trim();
    if trimmed.to_ascii_lowercase().starts_with("fetch.") {
        return Err(format!(
            "CDP_FETCH_DISABLED: method {trimmed:?} is permanently disabled in v2.0"
        ));
    }
    Ok(())
}

/// Main-process coordinator tracking MV3 bridge availability and translating wire outcomes
/// into strict transaction semantics (`UntrustedDom`, auto-fallback, or `UnknownEffect`).
pub struct BrowserBridgeCoordinator {
    state: Mutex<BridgeState>,
    session_nonce: String,
}

impl BrowserBridgeCoordinator {
    pub fn new(session_nonce: impl Into<String>) -> Self {
        Self {
            state: Mutex::new(BridgeState::Unavailable {
                reason: "native messaging shim not connected".into(),
            }),
            session_nonce: session_nonce.into(),
        }
    }

    pub fn session_nonce(&self) -> &str {
        &self.session_nonce
    }

    pub fn state(&self) -> BridgeState {
        self.state.lock().clone()
    }

    pub fn mark_connected(&self) {
        *self.state.lock() = BridgeState::Connected {
            since: Instant::now(),
        };
    }

    pub fn mark_reconnecting(&self) {
        *self.state.lock() = BridgeState::Reconnecting;
    }

    pub fn mark_unavailable(&self, reason: impl Into<String>) {
        *self.state.lock() = BridgeState::Unavailable {
            reason: reason.into(),
        };
    }

    /// Evaluate a command through PolicyGuard, `BridgeState`, and a transport closure.
    /// Guarantees:
    /// 1. `Unavailable` / `Reconnecting` -> `FallbackToDesktopCapture` (WGC/UIA) immediately.
    /// 2. `Detached` / transport disconnect mid-flight -> `DetachedUnknownEffect` (never Committed!).
    /// 3. `EnterpriseBlocked` (`runtime_blocked_hosts`) -> explicit code + WGC/UIA fallback.
    pub fn execute_via<F>(&self, txn_id: u64, cmd: BrowserCmd, transport: F) -> BridgeCallOutcome
    where
        F: FnOnce(&BridgeWireRequest) -> Result<BridgeWireResponse, String>,
    {
        if let Err(reason) = check_browser_cmd_policy(&cmd) {
            return BridgeCallOutcome::PolicyBlocked { reason };
        }

        match self.state() {
            BridgeState::Unavailable { reason } => {
                return BridgeCallOutcome::FallbackToDesktopCapture {
                    code: "BRIDGE_UNAVAILABLE".into(),
                    reason,
                };
            }
            BridgeState::Reconnecting => {
                return BridgeCallOutcome::FallbackToDesktopCapture {
                    code: "BRIDGE_RECONNECTING".into(),
                    reason: "MV3 service worker reconnecting; degrade to WGC/UIA".into(),
                };
            }
            BridgeState::Connected { .. } => {}
        }

        let req = BridgeWireRequest {
            txn_id,
            session_nonce: self.session_nonce.clone(),
            command: cmd,
        };

        match transport(&req) {
            Ok(BridgeWireResponse::Ok {
                dom_generation,
                data,
                ..
            }) => BridgeCallOutcome::Completed {
                dom_generation,
                data,
            },
            Ok(BridgeWireResponse::EnterpriseBlocked { host, detail, .. }) => {
                BridgeCallOutcome::FallbackToDesktopCapture {
                    code: "ENTERPRISE_RUNTIME_BLOCKED_HOST".into(),
                    reason: format!("host={host}: {detail}"),
                }
            }
            Ok(BridgeWireResponse::Detached { reason, .. }) => {
                self.mark_reconnecting();
                BridgeCallOutcome::DetachedUnknownEffect {
                    txn_id,
                    reason: format!("CDP onDetach mid-command: {reason}"),
                }
            }
            Ok(BridgeWireResponse::Error { code, message, .. }) => {
                BridgeCallOutcome::FallbackToDesktopCapture {
                    code,
                    reason: message,
                }
            }
            Err(disconnect_err) => {
                self.mark_unavailable(disconnect_err.clone());
                BridgeCallOutcome::DetachedUnknownEffect {
                    txn_id,
                    reason: format!("NM port onDisconnect mid-command: {disconnect_err}"),
                }
            }
        }
    }

    /// Parse `GetPasswordBoxes` JSON output into restricted desktop pixel rects for
    /// `FlightRecorder` in-place BGRA redaction (including OOPIF payment iframes).
    pub fn extract_password_redaction_rects(
        data: &serde_json::Value,
        vp: &ViewportMetrics,
    ) -> Vec<(i32, i32, i32, i32)> {
        let Some(arr) = data.get("boxes").and_then(|v| v.as_array()) else {
            return Vec::new();
        };
        arr.iter()
            .filter_map(|v| serde_json::from_value::<CssBox>(v.clone()).ok())
            .map(|b| {
                css_box_to_screen_rect_restricted(&b, vp, NativeOverlayReason::PasswordRedaction)
            })
            .collect()
    }
}

/// Default disconnect grace exit delay for stateless Native Messaging shim (500ms per Fable 5.2).
pub const NM_SHIM_EXIT_GRACE: Duration = Duration::from_millis(500);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_to_browser_framing_enforces_hard_1mb_limit_and_roundtrips() {
        let mut wire = Vec::new();
        let req = BridgeWireRequest {
            txn_id: 42,
            session_nonce: "nonce_123".into(),
            command: BrowserCmd::WaitReady {
                tab_id: 7,
                idle_ms: 150,
                max_ms: 2000,
            },
        };
        let written = write_nm_host_message(&mut wire, &req).expect("small message ok");
        assert_eq!(wire.len(), 4 + written);
        let decoded = read_nm_browser_message(&mut wire.as_slice()).expect("decode ok");
        let parsed: BridgeWireRequest = serde_json::from_slice(&decoded).unwrap();
        assert_eq!(parsed.txn_id, 42);

        // Oversized >= 1_000_000 byte host->browser payload MUST be rejected before writing!
        let giant = serde_json::json!({ "blob": "x".repeat(1_000_050) });
        let mut blocked_wire = Vec::new();
        let err = write_nm_host_message(&mut blocked_wire, &giant).unwrap_err();
        assert!(matches!(err, NmFrameError::HostPayloadTooLarge { .. }));
        assert!(
            blocked_wire.is_empty(),
            "zero bytes may be written when payload exceeds 1MB"
        );
    }

    #[test]
    fn bridge_state_fallback_and_detach_unknown_effect_and_fetch_block() {
        assert!(validate_cdp_method_allowed("Fetch.enable").is_err());
        assert!(validate_cdp_method_allowed("DOM.getBoxModel").is_ok());
        assert!(validate_nm_origin(
            Some("chrome-extension://abcdefghijklmnopabcdefghijklmnop/"),
            &["chrome-extension://abcdefghijklmnopabcdefghijklmnop/"]
        ));
        assert!(!validate_nm_origin(
            Some("chrome-extension://evil0000000000000000000000000000/"),
            &["chrome-extension://abcdefghijklmnopabcdefghijklmnop/"]
        ));

        let coord = BrowserBridgeCoordinator::new("sess_abc");
        // 1. Unavailable -> graceful WGC/UIA fallback.
        let fb = coord.execute_via(
            1,
            BrowserCmd::SnapshotAxTree {
                tab_id: 1,
                max_nodes: 200,
            },
            |_| unreachable!(),
        );
        assert!(matches!(
            fb,
            BridgeCallOutcome::FallbackToDesktopCapture { .. }
        ));

        // 2. Connected + CDP onDetach mid-command -> DetachedUnknownEffect (NEVER Committed!).
        coord.mark_connected();
        let det = coord.execute_via(
            2,
            BrowserCmd::ClickElement {
                tab_id: 1,
                node: NodeRef {
                    frame_id: "main".into(),
                    backend_node_id: 99,
                },
            },
            |_| {
                Ok(BridgeWireResponse::Detached {
                    txn_id: 2,
                    reason: "canceled_by_user".into(),
                })
            },
        );
        assert!(matches!(
            det,
            BridgeCallOutcome::DetachedUnknownEffect { txn_id: 2, .. }
        ));
        assert!(matches!(coord.state(), BridgeState::Reconnecting));

        // 3. Connected + Enterprise runtime_blocked_hosts -> explicit error code + fallback.
        coord.mark_connected();
        let ent = coord.execute_via(3, BrowserCmd::GetPasswordBoxes { tab_id: 5 }, |_| {
            Ok(BridgeWireResponse::EnterpriseBlocked {
                txn_id: 3,
                host: "ebank.example.com".into(),
                detail: "runtime_blocked_hosts policy".into(),
            })
        });
        match ent {
            BridgeCallOutcome::FallbackToDesktopCapture { code, .. } => {
                assert_eq!(code, "ENTERPRISE_RUNTIME_BLOCKED_HOST");
            }
            other => panic!("expected EnterpriseBlocked fallback, got {other:?}"),
        }

        // 4. Connected + NM port onDisconnect mid-command -> DetachedUnknownEffect + Unavailable.
        let disc = coord.execute_via(
            4,
            BrowserCmd::ClickElement {
                tab_id: 5,
                node: NodeRef {
                    frame_id: "oopif_pay".into(),
                    backend_node_id: 12,
                },
            },
            |_| Err("named pipe broken".into()),
        );
        assert!(matches!(
            disc,
            BridgeCallOutcome::DetachedUnknownEffect { txn_id: 4, .. }
        ));
        assert!(matches!(coord.state(), BridgeState::Unavailable { .. }));
    }

    #[test]
    fn restricted_css_to_screen_accuracy_across_4_dpi_scales_and_bookmarks_bar() {
        // Verify <= 2px error across 4 DPI scales (100%, 125%, 150%, 200%) x bookmarks bar on/off x zoom 100/125%.
        let css_box = CssBox {
            x: 120.0,
            y: 240.0,
            width: 260.0,
            height: 36.0,
            frame_id: "oopif_payment".into(),
            is_oopif: true,
        };
        for &dpr in &[1.0_f64, 1.25, 1.5, 2.0] {
            for &bookmarks_bar in &[false, true] {
                for &zoom in &[1.0_f64, 1.25] {
                    let ui_top = if bookmarks_bar {
                        116.0 * dpr
                    } else {
                        82.0 * dpr
                    };
                    let vp = ViewportMetrics {
                        window_left_px: -1920, // multi-monitor negative coordinate!
                        window_top_px: 0,
                        ui_offset_top_px: ui_top,
                        ui_offset_left_px: 0.0,
                        device_pixel_ratio: dpr,
                        page_zoom: zoom,
                        visual_viewport_offset_x: 0.0,
                        visual_viewport_offset_y: 0.0,
                    };
                    let (l, t, r, b) = css_box_to_screen_rect_restricted(
                        &css_box,
                        &vp,
                        NativeOverlayReason::PasswordRedaction,
                    );
                    let expected_l = -1920.0 + 120.0 * dpr * zoom;
                    let expected_t = ui_top + 240.0 * dpr * zoom;
                    let expected_r = expected_l + 260.0 * dpr * zoom;
                    let expected_b = expected_t + 36.0 * dpr * zoom;
                    assert!((l as f64 - expected_l).abs() <= 1.0);
                    assert!((t as f64 - expected_t).abs() <= 1.0);
                    assert!((r as f64 - expected_r).abs() <= 1.0);
                    assert!((b as f64 - expected_b).abs() <= 1.0);
                }
            }
        }
    }
}
