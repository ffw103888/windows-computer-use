//! Async bounded `.cu_trace` Flight Recorder with mandatory in-place pre-encoding redaction
//! and one-time approval token stripping (`v1.5.0`).
//!
//! Security & performance invariants:
//! - **In-place redaction BEFORE PNG encoding**: `redact_bgra_in_place` paints sensitive/password
//!   rectangles solid black `[0, 0, 0, 255]` directly on the BGRA buffer before PNG compression so
//!   unredacted pixels never touch disk.
//! - **Replay-attack prevention**: `strip_sensitive_tokens` scrubs `cu_ok_*`, `pending_token=...`,
//!   `approval_token=...`, and `nonce=...` from every trace record before writing.
//! - **Zero backpressure on execution thread**: uses a bounded `mpsc::sync_channel(64)` feeding a
//!   dedicated background writer thread; queue overflow drops frames and increments
//!   `dropped_frames()`.
//! - **Size budget**: automatically degrades from `RedactedVisual` to `MetadataOnly` when a trace
//!   exceeds `max_trace_bytes` (default 200 MB).

use std::fs::{self, OpenOptions};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;

use image::codecs::png::PngEncoder;
use image::{ColorType, ImageEncoder};
use serde::{Deserialize, Serialize};

use cu_core::capture::RawFrame;
use cu_core::geometry::Rect;

const TRACE_QUEUE_BOUND: usize = 64;
const DEFAULT_MAX_TRACE_BYTES: u64 = 200 * 1024 * 1024;
const TRACE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceMode {
    Off,
    MetadataOnly,
    RedactedVisual,
}

/// Paint all sensitive rectangles (e.g., UIA `IsPassword`, CDP `input[type=password]`, or entire
/// sensitive process window) solid opaque black `[0, 0, 0, 255]` directly in-place on `frame`
/// BEFORE PNG encoding so raw sensitive pixels never leave RAM.
pub fn redact_bgra_in_place(frame: &mut RawFrame, redact_rects_screen: &[Rect]) {
    if frame.width == 0 || frame.height == 0 {
        return;
    }
    for r in redact_rects_screen {
        let x0 = (r.left - frame.region.left).clamp(0, frame.width as i32) as u32;
        let y0 = (r.top - frame.region.top).clamp(0, frame.height as i32) as u32;
        let x1 = (r.right - frame.region.left).clamp(0, frame.width as i32) as u32;
        let y1 = (r.bottom - frame.region.top).clamp(0, frame.height as i32) as u32;
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        for y in y0..y1 {
            let row_off = (y * frame.stride) as usize;
            for x in x0..x1 {
                let off = row_off + (x as usize) * 4;
                if off + 3 < frame.data.len() {
                    frame.data[off] = 0;
                    frame.data[off + 1] = 0;
                    frame.data[off + 2] = 0;
                    frame.data[off + 3] = 255;
                }
            }
        }
    }
}

/// Scrub server-issued one-time approval tokens / nonces from trace strings (both `key=value`,
/// raw `cu_ok_*`/`cu_tok_*`/`cu_w_*`, and JSON `"key":"value"` forms) so exported traces cannot
/// be used for replay attacks.
pub fn strip_sensitive_tokens(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &input[i..];

        // 1. Raw token/nonce prefixes (`cu_ok_*`, `cu_tok_*`, `cu_w_*`).
        if let Some(prefix) = ["cu_ok_", "cu_tok_", "cu_w_"]
            .iter()
            .find(|p| rest.starts_with(*p))
        {
            out.push_str("[REDACTED_TOKEN]");
            i += prefix.len();
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
            {
                i += 1;
            }
            continue;
        }

        // 2. JSON string fields: `"approval_token":"..."`, `"pending_token": "..."`, `"session_nonce":"..."`, `"nonce":"..."`.
        if let Some(json_key) = [
            "\"approval_token\"",
            "\"pending_token\"",
            "\"session_nonce\"",
            "\"nonce\"",
        ]
        .iter()
        .find(|k| rest.starts_with(*k))
        {
            let after_key = &rest[json_key.len()..];
            let trimmed_colon = after_key.trim_start();
            if let Some(after_colon) = trimmed_colon.strip_prefix(':') {
                let after_ws = after_colon.trim_start();
                if let Some(after_quote) = after_ws.strip_prefix('"') {
                    let consumed_prefix = input.len() - i - after_quote.len();
                    out.push_str(&input[i..i + consumed_prefix]);
                    out.push_str("[REDACTED_TOKEN]");
                    i += consumed_prefix;
                    while i < bytes.len() && bytes[i] != b'"' {
                        i += 1;
                    }
                    continue;
                }
            }
        }

        // 3. `key=value` log forms.
        if let Some(prefix) = [
            "pending_token=",
            "approval_token=",
            "session_nonce=",
            "nonce=",
        ]
        .iter()
        .find(|p| rest.starts_with(*p))
        {
            out.push_str(prefix);
            out.push_str("[REDACTED]");
            i += prefix.len();
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b')' | b',' | b'"' | b'}' | b']')
            {
                i += 1;
            }
            continue;
        }

        let ch = rest.chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

enum TraceEvent {
    JsonLine {
        file: &'static str,
        line: String,
    },
    RedactedFrame {
        frame_id: u64,
        /// Already redacted in-place before enqueuing!
        redacted_frame: RawFrame,
    },
    FlushAndExit,
}

#[derive(Debug, Serialize, Deserialize)]
struct TraceManifest {
    schema_version: u32,
    request_id: String,
    dropped_frames: u64,
    files: Vec<ManifestFileEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ManifestFileEntry {
    rel_path: String,
    bytes: u64,
    fnv1a: String,
}

fn encode_bgra_png(frame: &RawFrame) -> Option<Vec<u8>> {
    let mut rgba = Vec::with_capacity((frame.width * frame.height * 4) as usize);
    for y in 0..frame.height {
        let row = (y * frame.stride) as usize;
        for x in 0..frame.width {
            let off = row + (x as usize) * 4;
            if off + 3 < frame.data.len() {
                rgba.push(frame.data[off + 2]); // R
                rgba.push(frame.data[off + 1]); // G
                rgba.push(frame.data[off]); // B
                rgba.push(255); // A
            }
        }
    }
    let mut out = Vec::new();
    let enc = PngEncoder::new(Cursor::new(&mut out));
    enc.write_image(&rgba, frame.width, frame.height, ColorType::Rgba8.into())
        .ok()?;
    Some(out)
}

/// Background async `.cu_trace` flight recorder.
pub struct FlightRecorder {
    mode: TraceMode,
    trace_dir: PathBuf,
    tx: Option<mpsc::SyncSender<TraceEvent>>,
    dropped_frames: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

impl FlightRecorder {
    pub fn start(
        base_dir: impl AsRef<Path>,
        request_id: &str,
        mode: TraceMode,
        max_trace_bytes: Option<u64>,
    ) -> std::io::Result<Self> {
        let safe_id: String = request_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let trace_dir = base_dir.as_ref().join(format!("{safe_id}.cu_trace"));
        let dropped_frames = Arc::new(AtomicU64::new(0));

        if mode == TraceMode::Off {
            return Ok(Self {
                mode,
                trace_dir,
                tx: None,
                dropped_frames,
                thread: None,
            });
        }

        fs::create_dir_all(trace_dir.join("frames"))?;
        let (tx, rx) = mpsc::sync_channel::<TraceEvent>(TRACE_QUEUE_BOUND);
        let dir_w = trace_dir.clone();
        let req_id_owned = request_id.to_string();
        let dropped_w = Arc::clone(&dropped_frames);
        let budget = max_trace_bytes.unwrap_or(DEFAULT_MAX_TRACE_BYTES);

        let handle = std::thread::Builder::new()
            .name("win-cu-trace-writer".into())
            .spawn(move || {
                let mut written_bytes = 0u64;
                for ev in rx {
                    match ev {
                        TraceEvent::JsonLine { file, line } => {
                            let sanitized = strip_sensitive_tokens(&line);
                            let path = dir_w.join(file);
                            if let Ok(mut f) =
                                OpenOptions::new().create(true).append(true).open(&path)
                            {
                                let bytes = format!("{sanitized}\n");
                                if f.write_all(bytes.as_bytes()).is_ok() {
                                    written_bytes =
                                        written_bytes.saturating_add(bytes.len() as u64);
                                }
                            }
                        }
                        TraceEvent::RedactedFrame {
                            frame_id,
                            redacted_frame,
                        } => {
                            if written_bytes >= budget {
                                dropped_w.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            if let Some(png) = encode_bgra_png(&redacted_frame) {
                                let p = dir_w
                                    .join("frames")
                                    .join(format!("frame_{frame_id:06}.png"));
                                if fs::write(&p, &png).is_ok() {
                                    written_bytes = written_bytes.saturating_add(png.len() as u64);
                                }
                            }
                        }
                        TraceEvent::FlushAndExit => break,
                    }
                }

                // Write manifest.json with FNV-1a hashes for every file in the trace directory.
                let mut files = Vec::new();
                for sub in [
                    "policy.jsonl",
                    "txn_journal.jsonl",
                    "perf.jsonl",
                    "evidence.jsonl",
                ] {
                    let p = dir_w.join(sub);
                    if let Ok(data) = fs::read(&p) {
                        files.push(ManifestFileEntry {
                            rel_path: sub.to_string(),
                            bytes: data.len() as u64,
                            fnv1a: fnv1a_hex(&data),
                        });
                    }
                }
                if let Ok(rd) = fs::read_dir(dir_w.join("frames")) {
                    for entry in rd.flatten() {
                        if let Ok(data) = fs::read(entry.path()) {
                            let name = entry.file_name().to_string_lossy().to_string();
                            files.push(ManifestFileEntry {
                                rel_path: format!("frames/{name}"),
                                bytes: data.len() as u64,
                                fnv1a: fnv1a_hex(&data),
                            });
                        }
                    }
                }
                let manifest = TraceManifest {
                    schema_version: TRACE_SCHEMA_VERSION,
                    request_id: req_id_owned,
                    dropped_frames: dropped_w.load(Ordering::Relaxed),
                    files,
                };
                if let Ok(json) = serde_json::to_string_pretty(&manifest) {
                    let _ = fs::write(dir_w.join("manifest.json"), json);
                }
            })?;

        Ok(Self {
            mode,
            trace_dir,
            tx: Some(tx),
            dropped_frames,
            thread: Some(handle),
        })
    }

    pub fn trace_dir(&self) -> &Path {
        &self.trace_dir
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames.load(Ordering::Relaxed)
    }

    /// Record a JSONL event (automatically strips one-time tokens/nonces before disk write).
    pub fn record_jsonl(&self, file: &'static str, json_line: String) {
        if self.mode == TraceMode::Off {
            return;
        }
        if let Some(ref tx) = self.tx {
            if tx
                .try_send(TraceEvent::JsonLine {
                    file,
                    line: json_line,
                })
                .is_err()
            {
                self.dropped_frames.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Record a frame after MANDATORY in-place redaction merging ALL THREE redaction sources:
    /// 1. UIA `IsPassword` rects (`uia_redact_rects`)
    /// 2. CDP `input[type=password]` / OOPIF payment box rects (`cdp_password_rects_screen`)
    /// 3. Sensitive-process full-window redaction (`redact_entire_window`)
    /// All masking completes in RAM BEFORE PNG encoding or disk write.
    pub fn record_frame_with_cdp_password_boxes(
        &self,
        frame_id: u64,
        frame: RawFrame,
        uia_redact_rects: &[Rect],
        cdp_password_rects_screen: &[(i32, i32, i32, i32)],
        redact_entire_window: bool,
    ) {
        let mut combined =
            Vec::with_capacity(uia_redact_rects.len() + cdp_password_rects_screen.len());
        combined.extend_from_slice(uia_redact_rects);
        for &(l, t, r, b) in cdp_password_rects_screen {
            combined.push(Rect::new(l, t, r, b));
        }
        self.record_frame(frame_id, frame, &combined, redact_entire_window);
    }

    /// Record a frame after MANDATORY in-place redaction of `redact_rects_screen` BEFORE encoding.
    pub fn record_frame(
        &self,
        frame_id: u64,
        mut frame: RawFrame,
        redact_rects_screen: &[Rect],
        redact_entire_window: bool,
    ) {
        if self.mode != TraceMode::RedactedVisual {
            return;
        }
        if redact_entire_window {
            let full = frame.region;
            redact_bgra_in_place(&mut frame, &[full]);
        } else if !redact_rects_screen.is_empty() {
            redact_bgra_in_place(&mut frame, redact_rects_screen);
        }
        if let Some(ref tx) = self.tx {
            if tx
                .try_send(TraceEvent::RedactedFrame {
                    frame_id,
                    redacted_frame: frame,
                })
                .is_err()
            {
                self.dropped_frames.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

impl Drop for FlightRecorder {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(TraceEvent::FlushAndExit);
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flight_recorder_redacts_in_place_and_strips_tokens_before_disk_write() {
        let base = std::env::temp_dir().join(format!("win_cu_trace_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);

        // 16x16 pure white frame with a 4x4 password box at (4,4)..(8,8).
        let mut frame = RawFrame {
            width: 16,
            height: 16,
            stride: 16 * 4,
            data: vec![255u8; 16 * 16 * 4],
            region: Rect::new(0, 0, 16, 16),
        };
        redact_bgra_in_place(&mut frame, &[Rect::new(4, 4, 8, 8)]);
        // Inside redacted box must be black [0, 0, 0, 255].
        let inside = (5 * 16 + 5) * 4;
        assert_eq!(&frame.data[inside..inside + 4], &[0, 0, 0, 255]);
        // Outside box remains white [255, 255, 255, 255].
        assert_eq!(&frame.data[0..4], &[255, 255, 255, 255]);

        let trace_dir;
        {
            let rec = FlightRecorder::start(&base, "req-secret-1", TraceMode::RedactedVisual, None)
                .unwrap();
            trace_dir = rec.trace_dir().to_path_buf();
            rec.record_jsonl(
                "policy.jsonl",
                r#"{"msg":"POLICY_BLOCKED pending_token=cu_ok_ab055fba_42 nonce=supersecret99"}"#
                    .into(),
            );
            rec.record_frame(1, frame, &[], false);
        } // Drop flushes writer thread and writes manifest.json.

        let policy_txt = fs::read_to_string(trace_dir.join("policy.jsonl")).unwrap();
        assert!(!policy_txt.contains("cu_ok_ab055fba_42"));
        assert!(!policy_txt.contains("supersecret99"));
        assert!(policy_txt.contains("[REDACTED]"));

        let manifest_txt = fs::read_to_string(trace_dir.join("manifest.json")).unwrap();
        assert!(manifest_txt.contains("frames/frame_000001.png"));
        assert!(trace_dir.join("frames/frame_000001.png").exists());

        let _ = fs::remove_dir_all(&base);
    }
}
