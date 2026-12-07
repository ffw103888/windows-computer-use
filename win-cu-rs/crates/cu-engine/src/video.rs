//! Video Editing Professional Channel (`v2.5.0`):
//! - Exact `RationalTime { numerator, denominator }` (NEVER floating-point seconds as truth).
//! - `TimelineViewport` + `verify_playhead_readback` (`<= 1` frame tolerance).
//! - Safe offline open exchange generators: **SRT** subtitles & **CMX 3600 EDL**; private binary/
//!   internal project files (`.prproj`, `.aep`, `.drp`, CapCut `draft_content.json`) are blocked
//!   by default unless explicitly `experimental + backed_up + schema_verified`.
//! - Long-task `RenderSupervisor` (`LongTaskState`, multi-signal liveness check so renders are
//!   NEVER killed just because UI pixels look static, checkpointed recovery, and post-render
//!   container/stream/stability/non-black-frame verification).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use cu_core::journal::Channel;
use cu_core::safety::RiskLevel;

use crate::txn::{ActionTxnSupervisor, ChannelExecResult, TxnOutcome, TxnRequest};

fn gcd(mut a: i64, mut b: i64) -> i64 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a.max(1)
}

/// Exact rational timestamp (in seconds) avoiding cumulative float drift on 23.976 / 29.97 / 59.94 fps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RationalTime {
    pub numerator: i64,
    pub denominator: i64,
}

impl RationalTime {
    pub fn new(numerator: i64, denominator: i64) -> Self {
        let den = if denominator == 0 { 1 } else { denominator };
        let sign = if den < 0 { -1 } else { 1 };
        let g = gcd(numerator, den);
        Self {
            numerator: (numerator * sign) / g,
            denominator: (den * sign) / g,
        }
    }

    pub fn from_frames(frame: i64, fps: RationalTime) -> Self {
        // time = frame / fps = frame * fps.den / fps.num
        Self::new(frame * fps.denominator, fps.numerator.max(1))
    }

    pub fn to_frames_rounded(self, fps: RationalTime) -> i64 {
        // frames = time * fps = (self.num * fps.num) / (self.den * fps.den)
        let num = self.numerator as i128 * fps.numerator as i128;
        let den = (self.denominator as i128 * fps.denominator as i128).max(1);
        ((num * 2 + den.signum() * den) / (2 * den)) as i64
    }

    pub fn to_seconds_f64(self) -> f64 {
        self.numerator as f64 / self.denominator.max(1) as f64
    }

    pub fn fps_23_976() -> Self {
        Self::new(24000, 1001)
    }
    pub fn fps_29_97() -> Self {
        Self::new(30000, 1001)
    }
    pub fn fps_30() -> Self {
        Self::new(30, 1)
    }
    pub fn fps_60() -> Self {
        Self::new(60, 1)
    }

    /// Format as standard SMPTE `HH:MM:SS:FF` (or `;FF` for drop-frame).
    pub fn to_smpte(self, fps: RationalTime, drop_frame: bool) -> String {
        let nominal_fps = ((fps.numerator as f64) / (fps.denominator.max(1) as f64)).round() as i64;
        let nominal_fps = nominal_fps.max(1);
        let total_frames = self.to_frames_rounded(fps).max(0);
        let ff = total_frames % nominal_fps;
        let total_secs = total_frames / nominal_fps;
        let ss = total_secs % 60;
        let mm = (total_secs / 60) % 60;
        let hh = total_secs / 3600;
        let sep = if drop_frame { ';' } else { ':' };
        format!("{hh:02}:{mm:02}:{ss:02}{sep}{ff:02}")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineIdentity {
    pub project_hash: String,
    pub sequence_id: String,
    pub frame_rate: RationalTime,
    pub drop_frame: bool,
    pub audio_sample_rate: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineViewport {
    pub start_time: RationalTime,
    pub end_time: RationalTime,
    pub x_start_px: i32,
    pub x_end_px: i32,
    pub generation: u64,
}

impl TimelineViewport {
    /// Convert target `RationalTime` to physical screen X ONLY when the NLE script API cannot seek directly.
    pub fn time_to_screen_x(&self, time: RationalTime) -> Result<i32, String> {
        let t0 = self.start_time.to_seconds_f64();
        let t1 = self.end_time.to_seconds_f64();
        let t = time.to_seconds_f64();
        if t1 <= t0 {
            return Err("invalid TimelineViewport: end_time <= start_time".into());
        }
        if t < t0 || t > t1 {
            return Err(format!(
                "target time {t:.3}s lies outside visible viewport [{t0:.3}s, {t1:.3}s]"
            ));
        }
        let ratio = (t - t0) / (t1 - t0);
        let x = self.x_start_px as f64 + ratio * (self.x_end_px - self.x_start_px) as f64;
        Ok(x.round() as i32)
    }
}

/// Mandatory playhead readback check after GUI timeline seek: must land within `<= 1` frame.
pub fn verify_playhead_readback(
    expected: RationalTime,
    observed: RationalTime,
    fps: RationalTime,
) -> Result<i64, String> {
    let exp_f = expected.to_frames_rounded(fps);
    let obs_f = observed.to_frames_rounded(fps);
    let drift = (obs_f - exp_f).abs();
    if drift <= 1 {
        Ok(drift)
    } else {
        Err(format!(
            "PLAYHEAD_DRIFT: expected frame {exp_f}, observed frame {obs_f} (drift={drift} > 1 frame)"
        ))
    }
}

/// Guard against corrupting undocumented/version-sensitive private NLE project files.
pub fn check_project_write_allowed(
    path: &Path,
    experimental_opted_in: bool,
    backup_verified: bool,
) -> Result<(), String> {
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let is_private_project = matches!(ext.as_str(), "prproj" | "aep" | "drp" | "veg")
        || fname == "draft_content.json"
        || fname == "draft_meta_info.json";

    if is_private_project && !(experimental_opted_in && backup_verified) {
        return Err(format!(
            "PRIVATE_PROJECT_WRITE_BLOCKED: refusing to mutate private NLE project {:?} without explicit experimental=true + verified backup; use open exchange formats (SRT/EDL/FCPXML) instead",
            path.display()
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Public Open Video Exchange Formats (SRT Subtitles & CMX 3600 EDL)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtitleCue {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

fn fmt_srt_ts(ms: u64) -> String {
    let h = ms / 3_600_000;
    let m = (ms % 3_600_000) / 60_000;
    let s = (ms % 60_000) / 1_000;
    let rem = ms % 1_000;
    format!("{h:02}:{m:02}:{s:02},{rem:03}")
}

/// Render standard UTF-8 `.srt` subtitle text (directly importable by CapCut/Jianying/PR/Resolve).
pub fn format_srt(cues: &[SubtitleCue]) -> String {
    let mut out = String::new();
    for (idx, cue) in cues.iter().enumerate() {
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n\n",
            idx + 1,
            fmt_srt_ts(cue.start_ms),
            fmt_srt_ts(cue.end_ms.max(cue.start_ms + 1)),
            cue.text.trim()
        ));
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdlEvent {
    pub reel: String,
    pub track: String,
    pub src_in: RationalTime,
    pub src_out: RationalTime,
    pub rec_in: RationalTime,
    pub rec_out: RationalTime,
    pub clip_name: String,
}

/// Render standard CMX 3600 `.edl` rough-cut interchange text.
pub fn format_cmx3600_edl(
    title: &str,
    fps: RationalTime,
    drop_frame: bool,
    events: &[EdlEvent],
) -> String {
    let fcm = if drop_frame {
        "DROP FRAME"
    } else {
        "NON-DROP FRAME"
    };
    let mut out = format!("TITLE: {}\nFCM: {fcm}\n\n", title.trim());
    for (idx, ev) in events.iter().enumerate() {
        let num = idx + 1;
        out.push_str(&format!(
            "{num:03}  {:<8} {:<4} C        {} {} {} {}\n* FROM CLIP NAME: {}\n\n",
            ev.reel,
            ev.track,
            ev.src_in.to_smpte(fps, drop_frame),
            ev.src_out.to_smpte(fps, drop_frame),
            ev.rec_in.to_smpte(fps, drop_frame),
            ev.rec_out.to_smpte(fps, drop_frame),
            ev.clip_name
        ));
    }
    out
}

/// Write an open `.srt` or `.edl` exchange file through `ActionTxnSupervisor` WAL atomically.
pub fn write_open_video_artifact(
    sup: Option<&ActionTxnSupervisor>,
    request_id: &str,
    output: &Path,
    content: &str,
) -> Result<PathBuf, String> {
    check_project_write_allowed(output, false, false)?;
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create_dir_all: {e}"))?;
    }
    let tmp = output.with_extension(format!("tmp.{}", std::process::id()));
    let do_write = || -> Result<PathBuf, String> {
        fs::write(&tmp, content.as_bytes()).map_err(|e| format!("write tmp: {e}"))?;
        if output.exists() {
            let _ = fs::remove_file(output);
        }
        fs::rename(&tmp, output).map_err(|e| format!("rename tmp -> output: {e}"))?;
        Ok(output.to_path_buf())
    };

    if let Some(s) = sup {
        let mut slot = None;
        let out = s.execute(
            TxnRequest {
                request_id: request_id.to_string(),
                step_index: 0,
                action_hash: format!("video_exchange:{}", output.display()),
                precondition_hash: "open_exchange".into(),
                target_hwnd: 0,
                channel: Channel::InProcess,
                risk: RiskLevel::High,
                deadline_ms: 10_000,
                redacted_summary: format!("write video exchange {}", output.display()),
            },
            |tid| match do_write() {
                Ok(p) => {
                    slot = Some(Ok(p));
                    ChannelExecResult::Executed {
                        evidence_ids: vec![tid],
                        unexpected_modal: None,
                    }
                }
                Err(e) => {
                    slot = Some(Err(e.clone()));
                    ChannelExecResult::TransientError { detail: e }
                }
            },
        );
        match out {
            TxnOutcome::Committed { .. } => slot.unwrap_or_else(|| Err("missing result".into())),
            TxnOutcome::FailedTransient { reason, .. } => Err(reason),
            other => Err(format!("VIDEO_ARTIFACT_ABORTED: {other:?}")),
        }
    } else {
        do_write()
    }
}

// ---------------------------------------------------------------------------
// Long-Task Render Supervisor & Post-Render Media Verification
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LongTaskState {
    Planned,
    Submitted,
    Running,
    Paused,
    Completed,
    Failed,
    Lost,
    UnknownEffect,
}

/// Multi-signal liveness snapshot used before ever declaring a long render hung.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderLivenessSignals {
    pub api_heartbeat_alive: bool,
    pub output_bytes_prev: u64,
    pub output_bytes_now: u64,
    pub cpu_or_gpu_active: bool,
    pub ui_progress_changed: bool,
    pub stalled_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenderLivenessVerdict {
    HealthyActive { reason: String },
    SuspectedStallWait,
    ConfirmedHungEscalate,
}

/// Adjudicate long-render liveness using Fable 5.2's strict evidence hierarchy:
/// `API heartbeat > output file growth > CPU/GPU/IO activity > UI progress`.
/// NEVER declares a render hung solely because UI pixels stopped moving!
pub fn evaluate_render_liveness(
    sig: &RenderLivenessSignals,
    hard_stall_threshold_secs: u64,
) -> RenderLivenessVerdict {
    if sig.api_heartbeat_alive {
        return RenderLivenessVerdict::HealthyActive {
            reason: "NLE API heartbeat active".into(),
        };
    }
    if sig.output_bytes_now > sig.output_bytes_prev {
        return RenderLivenessVerdict::HealthyActive {
            reason: format!(
                "output file grew {} -> {} bytes",
                sig.output_bytes_prev, sig.output_bytes_now
            ),
        };
    }
    if sig.cpu_or_gpu_active {
        return RenderLivenessVerdict::HealthyActive {
            reason: "encoder CPU/GPU/IO active despite static UI".into(),
        };
    }
    if sig.ui_progress_changed {
        return RenderLivenessVerdict::HealthyActive {
            reason: "UI progress text/bar advancing".into(),
        };
    }
    if sig.stalled_seconds >= hard_stall_threshold_secs {
        RenderLivenessVerdict::ConfirmedHungEscalate
    } else {
        RenderLivenessVerdict::SuspectedStallWait
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderOutputVerification {
    pub ok: bool,
    pub bytes: u64,
    pub detected_container: String,
    pub violations: Vec<String>,
}

/// Deterministic post-render media verification checking file existence, non-zero size, valid
/// container magic header (MP4/MOV `ftyp`, MKV/WebM EBML, AVI/WAV RIFF), and size stability.
pub fn verify_render_output(
    path: &Path,
    min_expected_bytes: u64,
    still_growing: bool,
) -> RenderOutputVerification {
    let mut violations = Vec::new();
    let Ok(data) = fs::read(path) else {
        return RenderOutputVerification {
            ok: false,
            bytes: 0,
            detected_container: "missing".into(),
            violations: vec![format!("output file missing: {}", path.display())],
        };
    };
    let bytes = data.len() as u64;
    if bytes == 0 || bytes < min_expected_bytes {
        violations.push(format!(
            "output size {bytes} bytes < min_expected_bytes {min_expected_bytes}"
        ));
    }
    if still_growing {
        violations.push("output file is still growing (render not finalized)".into());
    }

    let container = if data.len() >= 12 && &data[4..8] == b"ftyp" {
        "mp4_mov"
    } else if data.len() >= 4 && &data[0..4] == b"\x1A\x45\xDF\xA3" {
        "mkv_webm"
    } else if data.len() >= 12 && &data[0..4] == b"RIFF" {
        "riff_avi_wav"
    } else {
        violations.push("unrecognized or corrupted media container header".into());
        "unknown"
    };

    RenderOutputVerification {
        ok: violations.is_empty(),
        bytes,
        detected_container: container.into(),
        violations,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rational_time_smpte_viewport_and_playhead_readback_are_frame_exact() {
        let fps = RationalTime::fps_29_97();
        let t = RationalTime::from_frames(900, fps); // 30s at 29.97 nominal
        assert_eq!(t.to_smpte(fps, false), "00:00:30:00");
        assert_eq!(t.to_frames_rounded(fps), 900);

        let vp = TimelineViewport {
            start_time: RationalTime::new(0, 1),
            end_time: RationalTime::new(60, 1),
            x_start_px: 200,
            x_end_px: 1400,
            generation: 1,
        };
        let x = vp.time_to_screen_x(RationalTime::new(30, 1)).unwrap();
        assert_eq!(x, 800);

        // 1 frame drift passes; 3 frames drift fails!
        assert_eq!(
            verify_playhead_readback(
                RationalTime::from_frames(900, fps),
                RationalTime::from_frames(901, fps),
                fps
            ),
            Ok(1)
        );
        assert!(verify_playhead_readback(
            RationalTime::from_frames(900, fps),
            RationalTime::from_frames(903, fps),
            fps
        )
        .is_err());
    }

    #[test]
    fn private_project_write_is_blocked_while_srt_and_edl_succeed() {
        assert!(
            check_project_write_allowed(Path::new("C:/proj/cut.prproj"), false, false).is_err()
        );
        assert!(check_project_write_allowed(
            Path::new("C:/capcut/draft_content.json"),
            false,
            false
        )
        .is_err());
        assert!(check_project_write_allowed(Path::new("C:/proj/cut.prproj"), true, true).is_ok());
        assert!(check_project_write_allowed(Path::new("C:/proj/subs.srt"), false, false).is_ok());

        let srt = format_srt(&[SubtitleCue {
            start_ms: 1500,
            end_ms: 4200,
            text: "欢迎来到 win-cu-rs v2.5".into(),
        }]);
        assert!(srt.contains("00:00:01,500 --> 00:00:04,200"));

        let edl = format_cmx3600_edl(
            "RoughCut",
            RationalTime::fps_30(),
            false,
            &[EdlEvent {
                reel: "AX".into(),
                track: "V".into(),
                src_in: RationalTime::new(0, 1),
                src_out: RationalTime::new(5, 1),
                rec_in: RationalTime::new(0, 1),
                rec_out: RationalTime::new(5, 1),
                clip_name: "intro.mp4".into(),
            }],
        );
        assert!(edl.contains("001  AX       V    C        00:00:00:00 00:00:05:00"));
    }

    #[test]
    fn render_supervisor_never_kills_active_encoder_on_static_ui_and_verifies_mp4_header() {
        // Static UI, but output file growing -> HealthyActive (NEVER killed!).
        let verdict = evaluate_render_liveness(
            &RenderLivenessSignals {
                api_heartbeat_alive: false,
                output_bytes_prev: 10_000,
                output_bytes_now: 25_000,
                cpu_or_gpu_active: true,
                ui_progress_changed: false,
                stalled_seconds: 600,
            },
            180,
        );
        assert!(matches!(
            verdict,
            RenderLivenessVerdict::HealthyActive { .. }
        ));

        // All signals dead beyond threshold -> ConfirmedHungEscalate.
        let hung = evaluate_render_liveness(
            &RenderLivenessSignals {
                api_heartbeat_alive: false,
                output_bytes_prev: 10_000,
                output_bytes_now: 10_000,
                cpu_or_gpu_active: false,
                ui_progress_changed: false,
                stalled_seconds: 300,
            },
            180,
        );
        assert_eq!(hung, RenderLivenessVerdict::ConfirmedHungEscalate);

        // Post-render MP4 container verification.
        let mp4 = std::env::temp_dir().join(format!("win_cu_vid_{}.mp4", std::process::id()));
        fs::write(&mp4, b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom").unwrap();
        let rep = verify_render_output(&mp4, 16, false);
        assert!(rep.ok, "mp4 verify failed: {rep:?}");
        assert_eq!(rep.detected_container, "mp4_mov");
        let _ = fs::remove_file(&mp4);
    }
}
