//! Native Opt-In Automatic Screen Recorder (`v3.1.0`) — `CaptureChain -> rawvideo BGRA pipe -> Job-Object ffmpeg`.
//!
//! Why piping `win-cu-rs`'s own [`CaptureChain`] into `ffmpeg -f rawvideo -pix_fmt bgra -i pipe:0`
//! beats raw `gdigrab`/`ddagrab` subprocess grabbing:
//! - **Per-HWND occluded capture**: captures a single target window via `WGC / PrintWindow` so
//!   neighboring or overlapping private windows NEVER enter the video frame.
//! - **Zero `gdigrab` error-5 / `ddagrab` access-denied failures**: reuses `win-cu-rs`'s tested
//!   `DXGI -> WGC -> GDI` fallback chain.
//! - **Deterministic EOF finalization**: closing `ffmpeg`'s stdin pipe cleanly flushes the MP4
//!   `+faststart` `moov` atom without fragile keyboard signals.
//! - **Windows Job Object isolation (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`)**: guarantees zero
//!   orphan `ffmpeg.exe` processes on crash/exit.
//! - **Zero overhead when idle**: strictly opt-in; no background threads exist until `start()`.

use std::ffi::c_void;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

use crate::capture::{CaptureChain, RawFrame};
use crate::geometry::Rect;
use crate::window::WindowManager;

const SENSITIVE_PROCESSES: &[&str] = &[
    "consent.exe",
    "credentialuibroker.exe",
    "keepass.exe",
    "keepassxc.exe",
    "1password.exe",
    "bitwarden.exe",
    "lastpass.exe",
];

const SENSITIVE_TITLE_KEYWORDS: &[&str] = &[
    "1password",
    "bitwarden",
    "keepass",
    "密码",
    "password",
    "网银",
    "支付密码",
    "安全验证",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum RecordingSource {
    /// Capture an exact physical desktop rectangle via `CaptureChain` (hides everything outside).
    Region { rect: Rect },
    /// Capture a single window by HWND via `CaptureChain::capture_window` (WGC / PrintWindow).
    WindowHwnd { hwnd: isize },
    /// Resolve a visible window by title substring and capture ONLY that window.
    WindowTitle { title: String },
    /// Capture the full primary desktop via `CaptureChain`.
    FullDesktop,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingConfig {
    pub output_mp4: PathBuf,
    pub source: RecordingSource,
    pub fps: u32,
    pub crf: u32,
    pub allow_sensitive_screen: bool,
}

impl RecordingConfig {
    pub fn for_region(output_mp4: PathBuf, rect: Rect) -> Self {
        Self {
            output_mp4,
            source: RecordingSource::Region { rect },
            fps: 24,
            crf: 20,
            allow_sensitive_screen: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingStatus {
    pub recording: bool,
    pub pid: Option<u32>,
    pub output_mp4: Option<PathBuf>,
    pub elapsed_secs: f64,
    pub frames_written: u64,
    pub width: u32,
    pub height: u32,
    pub backend: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingStopReport {
    pub ok: bool,
    pub output_mp4: PathBuf,
    pub mp4_bytes: u64,
    pub valid_mp4_header: bool,
    pub frames_written: u64,
    pub elapsed_secs: f64,
    pub output_webp: Option<PathBuf>,
    pub webp_bytes: Option<u64>,
    pub diagnostic: String,
}

struct RecorderJob(HANDLE);
unsafe impl Send for RecorderJob {}
impl RecorderJob {
    fn create_and_assign(child: &Child) -> Result<Self, String> {
        unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null())
                .map_err(|e| format!("CreateJobObjectW failed: {e}"))?;
            let mut ext = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            ext.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if let Err(e) = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &ext as *const _ as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) {
                let _ = CloseHandle(job);
                return Err(format!("SetInformationJobObject failed: {e}"));
            }
            let proc_h = HANDLE(child.as_raw_handle() as *mut c_void);
            if let Err(e) = AssignProcessToJobObject(job, proc_h) {
                let _ = CloseHandle(job);
                return Err(format!("AssignProcessToJobObject failed: {e}"));
            }
            Ok(Self(job))
        }
    }

    fn terminate(&self) {
        unsafe {
            let _ = TerminateJobObject(self.0, 1);
        }
    }
}
impl Drop for RecorderJob {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Privacy guard refusing to record password managers, UAC prompts, or banking screens unless
/// `allow_sensitive_screen = true` is explicitly passed.
pub fn check_recording_privacy(
    source: &RecordingSource,
    allow_sensitive: bool,
) -> Result<(), String> {
    if allow_sensitive {
        return Ok(());
    }
    if let RecordingSource::WindowTitle { title } = source {
        let low = title.to_ascii_lowercase();
        if SENSITIVE_TITLE_KEYWORDS
            .iter()
            .any(|k| low.contains(k) || title.contains(k))
        {
            return Err(format!(
                "RECORDING_PRIVACY_BLOCKED: window title {title:?} matches sensitive pattern"
            ));
        }
    }
    if let Some(fg) = WindowManager::new()
        .ok()
        .and_then(|wm| wm.find(None, None).ok())
        .and_then(|wins| wins.into_iter().find(|w| w.is_foreground))
    {
        let proc_low = fg.process_name.to_ascii_lowercase();
        let title_low = fg.title.to_ascii_lowercase();
        if SENSITIVE_PROCESSES.iter().any(|p| proc_low == *p)
            || SENSITIVE_TITLE_KEYWORDS
                .iter()
                .any(|k| title_low.contains(k) || fg.title.contains(k))
        {
            return Err(format!(
                "RECORDING_PRIVACY_BLOCKED: foreground window ({}, {:?}) is sensitive",
                fg.process_name, fg.title
            ));
        }
    }
    Ok(())
}

/// Build deterministic `ffmpeg` rawvideo BGRA stdin encoder CLI arguments.
pub fn build_rawvideo_ffmpeg_args(
    width: u32,
    height: u32,
    fps: u32,
    crf: u32,
    output_mp4: &Path,
) -> Vec<String> {
    let w = (width.max(64)) & !1;
    let h = (height.max(64)) & !1;
    let fps = fps.clamp(5, 60);
    let crf = crf.clamp(12, 32);
    vec![
        "-y".into(),
        "-hide_banner".into(),
        "-f".into(),
        "rawvideo".into(),
        "-pixel_format".into(),
        "bgra".into(),
        "-video_size".into(),
        format!("{w}x{h}"),
        "-framerate".into(),
        fps.to_string(),
        "-i".into(),
        "pipe:0".into(),
        "-c:v".into(),
        "libx264".into(),
        "-preset".into(),
        "veryfast".into(),
        "-crf".into(),
        crf.to_string(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-movflags".into(),
        "+faststart".into(),
        output_mp4.to_string_lossy().to_string(),
    ]
}

/// Pack a `RawFrame` into tightly packed top-down `target_w x target_h` BGRA bytes (black-padded
/// or cropped cleanly if a window resizes mid-recording).
fn pack_bgra_frame(frame: &RawFrame, target_w: u32, target_h: u32, out: &mut [u8]) {
    out.fill(0);
    let copy_w = frame.width.min(target_w) as usize;
    let copy_h = frame.height.min(target_h) as usize;
    let dst_stride = (target_w as usize) * 4;
    let src_stride = frame.stride as usize;
    let row_bytes = copy_w * 4;
    for y in 0..copy_h {
        let src_off = y * src_stride;
        let dst_off = y * dst_stride;
        if src_off + row_bytes <= frame.data.len() && dst_off + row_bytes <= out.len() {
            out[dst_off..dst_off + row_bytes]
                .copy_from_slice(&frame.data[src_off..src_off + row_bytes]);
        }
    }
}

enum ResolvedSource {
    Region(Rect),
    Window(isize, Rect),
}

struct ActiveRecording {
    stop_flag: Arc<AtomicBool>,
    frames_written: Arc<AtomicU64>,
    pump_thread: Option<JoinHandle<()>>,
    child: Child,
    job: RecorderJob,
    output_mp4: PathBuf,
    width: u32,
    height: u32,
    backend: String,
    started_at: Instant,
}

/// Managed automatic Windows screen recorder (`CaptureChain` -> `ffmpeg` Job Object).
#[derive(Default)]
pub struct ScreenRecorder {
    active: Mutex<Option<ActiveRecording>>,
}

impl ScreenRecorder {
    pub fn new() -> Self {
        Self {
            active: Mutex::new(None),
        }
    }

    pub fn status(&self) -> RecordingStatus {
        let guard = self.active.lock();
        match guard.as_ref() {
            Some(rec) => RecordingStatus {
                recording: true,
                pid: Some(rec.child.id()),
                output_mp4: Some(rec.output_mp4.clone()),
                elapsed_secs: rec.started_at.elapsed().as_secs_f64(),
                frames_written: rec.frames_written.load(Ordering::Relaxed),
                width: rec.width,
                height: rec.height,
                backend: Some(rec.backend.clone()),
            },
            None => RecordingStatus {
                recording: false,
                pid: None,
                output_mp4: None,
                elapsed_secs: 0.0,
                frames_written: 0,
                width: 0,
                height: 0,
                backend: None,
            },
        }
    }

    pub fn start(&self, cfg: RecordingConfig) -> Result<RecordingStatus, String> {
        check_recording_privacy(&cfg.source, cfg.allow_sensitive_screen)?;
        if !crate::window::is_input_desktop_accessible() {
            return Err(
                "INPUT_DESKTOP_UNAVAILABLE: interactive Windows desktop is locked, UAC secure desktop, or non-interactive session"
                    .into(),
            );
        }
        let mut guard = self.active.lock();
        if guard.is_some() {
            return Err(
                "RECORDING_ALREADY_ACTIVE: call record_stop before starting a new session".into(),
            );
        }
        if let Some(parent) = cfg.output_mp4.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create output dir: {e}"))?;
        }

        let (resolved, backend_label) = match &cfg.source {
            RecordingSource::Region { rect } => {
                let even_w = (rect.width().max(64)) & !1;
                let even_h = (rect.height().max(64)) & !1;
                (
                    ResolvedSource::Region(Rect::new(
                        rect.left,
                        rect.top,
                        rect.left + even_w,
                        rect.top + even_h,
                    )),
                    "capture_chain_region".to_string(),
                )
            }
            RecordingSource::WindowHwnd { hwnd } => {
                let wm = WindowManager::new().map_err(|e| e.to_string())?;
                let rect = wm
                    .find(None, None)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|w| w.hwnd == *hwnd)
                    .map(|w| w.rect)
                    .unwrap_or_else(crate::dpi::virtual_screen_rect);
                (
                    ResolvedSource::Window(*hwnd, rect),
                    "capture_chain_window_hwnd".to_string(),
                )
            }
            RecordingSource::WindowTitle { title } => {
                let wm = WindowManager::new().map_err(|e| e.to_string())?;
                let wins = wm.find(None, Some(title)).map_err(|e| e.to_string())?;
                let first = wins.into_iter().next().ok_or_else(|| {
                    format!("WINDOW_NOT_FOUND: no visible window matching {title:?}")
                })?;
                (
                    ResolvedSource::Window(first.hwnd, first.rect),
                    "capture_chain_window_title".to_string(),
                )
            }
            RecordingSource::FullDesktop => (
                ResolvedSource::Region(crate::dpi::virtual_screen_rect()),
                "capture_chain_desktop".to_string(),
            ),
        };

        // Grab initial probe frame to lock exact even dimensions before spawning ffmpeg.
        let mut probe_chain =
            CaptureChain::new().map_err(|e| format!("CaptureChain::new failed: {e}"))?;
        let initial_frame = match resolved {
            ResolvedSource::Region(r) => probe_chain.capture(r),
            ResolvedSource::Window(h, r) => probe_chain.capture_window(h, r),
        }
        .map_err(|e| format!("initial capture probe failed: {e}"))?;

        let width = (initial_frame.width.max(64)) & !1;
        let height = (initial_frame.height.max(64)) & !1;
        let fps = cfg.fps.clamp(5, 60);
        let args = build_rawvideo_ffmpeg_args(width, height, fps, cfg.crf, &cfg.output_mp4);

        let mut child = Command::new("ffmpeg")
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to spawn ffmpeg (ensure ffmpeg is in PATH): {e}"))?;

        let job = RecorderJob::create_and_assign(&child)?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "ffmpeg stdin missing".to_string())?;
        if let Some(stderr) = child.stderr.take() {
            std::thread::Builder::new()
                .name("win-cu-ffmpeg-err".into())
                .spawn(move || {
                    let reader = BufReader::new(stderr);
                    for _ in reader.lines() {}
                })
                .ok();
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        let frames_written = Arc::new(AtomicU64::new(0));
        let stop_r = Arc::clone(&stop_flag);
        let frames_r = Arc::clone(&frames_written);
        let frame_interval = Duration::from_secs_f64(1.0 / fps as f64);

        let pump_thread = std::thread::Builder::new()
            .name("win-cu-rec-pump".into())
            .spawn(move || {
                let mut chain = match CaptureChain::new() {
                    Ok(c) => c,
                    Err(_) => return,
                };
                let mut packed = vec![0u8; (width as usize) * (height as usize) * 4];
                // Immediately write the probe frame as frame 0.
                pack_bgra_frame(&initial_frame, width, height, &mut packed);
                if stdin.write_all(&packed).is_ok() {
                    frames_r.fetch_add(1, Ordering::Relaxed);
                }

                let mut next_tick = Instant::now() + frame_interval;
                while !stop_r.load(Ordering::SeqCst) {
                    let now = Instant::now();
                    if next_tick > now {
                        std::thread::sleep((next_tick - now).min(Duration::from_millis(20)));
                        continue;
                    }
                    next_tick = now + frame_interval;

                    let frame_res = match resolved {
                        ResolvedSource::Region(r) => chain.capture(r),
                        ResolvedSource::Window(h, r) => chain.capture_window(h, r),
                    };
                    if let Ok(frame) = frame_res {
                        pack_bgra_frame(&frame, width, height, &mut packed);
                    }
                    // Write latest frame (or repeat last valid packed frame on transient skip) so A/V timing stays rock-solid.
                    if stdin.write_all(&packed).is_err() {
                        break;
                    }
                    frames_r.fetch_add(1, Ordering::Relaxed);
                }
                let _ = stdin.flush();
                drop(stdin); // Clean EOF signals ffmpeg to flush MP4 moov atom!
            })
            .map_err(|e| format!("spawn capture pump thread: {e}"))?;

        let pid = child.id();
        let output_mp4 = cfg.output_mp4.clone();
        *guard = Some(ActiveRecording {
            stop_flag,
            frames_written,
            pump_thread: Some(pump_thread),
            child,
            job,
            output_mp4: output_mp4.clone(),
            width,
            height,
            backend: backend_label.clone(),
            started_at: Instant::now(),
        });

        Ok(RecordingStatus {
            recording: true,
            pid: Some(pid),
            output_mp4: Some(output_mp4),
            elapsed_secs: 0.0,
            frames_written: 1,
            width,
            height,
            backend: Some(backend_label),
        })
    }

    /// Stop capturing, close `ffmpeg` stdin cleanly to flush MP4 `+faststart`, verify header,
    /// and optionally transcode a lightweight looping animated WebP.
    pub fn stop(
        &self,
        export_webp: bool,
        webp_width: Option<u32>,
    ) -> Result<RecordingStopReport, String> {
        let mut rec = self
            .active
            .lock()
            .take()
            .ok_or_else(|| "NO_ACTIVE_RECORDING".to_string())?;

        rec.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = rec.pump_thread.take() {
            let _ = handle.join();
        }

        let elapsed_secs = rec.started_at.elapsed().as_secs_f64();
        let frames_written = rec.frames_written.load(Ordering::Relaxed);

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut exited_cleanly = false;
        while Instant::now() < deadline {
            match rec.child.try_wait() {
                Ok(Some(_)) => {
                    exited_cleanly = true;
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(40)),
                Err(_) => break,
            }
        }
        if !exited_cleanly {
            rec.job.terminate();
            let _ = rec.child.wait();
        }

        let data = fs::read(&rec.output_mp4).unwrap_or_default();
        let mp4_bytes = data.len() as u64;
        let valid_mp4_header = data.len() >= 12 && &data[4..8] == b"ftyp";

        let mut output_webp = None;
        let mut webp_bytes = None;
        if export_webp && valid_mp4_header {
            let w = webp_width.unwrap_or(1080).clamp(320, 1920);
            let wp = rec.output_mp4.with_extension("webp");
            if let Ok(len) = transcode_mp4_to_webp(&rec.output_mp4, &wp, 8, w) {
                webp_bytes = Some(len);
                output_webp = Some(wp);
            }
        }

        let ok = valid_mp4_header && mp4_bytes > 0;
        Ok(RecordingStopReport {
            ok,
            output_mp4: rec.output_mp4,
            mp4_bytes,
            valid_mp4_header,
            frames_written,
            elapsed_secs,
            output_webp,
            webp_bytes,
            diagnostic: if ok {
                format!(
                    "recorded {} frames via {} ({:.2}s, {} bytes, graceful={exited_cleanly})",
                    frames_written, rec.backend, elapsed_secs, mp4_bytes
                )
            } else {
                format!(
                    "recording finished without valid MP4 header (frames={frames_written}, bytes={mp4_bytes}, graceful={exited_cleanly})"
                )
            },
        })
    }
}

/// Quick check whether `ffmpeg` is available on host PATH.
pub fn ffmpeg_available() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Transcode an MP4 into a lightweight looping GitHub-Camo-friendly WebP via `libwebp_anim`.
pub fn transcode_mp4_to_webp(mp4: &Path, webp: &Path, fps: u32, width: u32) -> Result<u64, String> {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-i",
            &mp4.to_string_lossy(),
            "-vf",
            &format!(
                "fps={},scale={}:-1:flags=lanczos",
                fps.clamp(2, 24),
                width.clamp(320, 1920)
            ),
            "-c:v",
            "libwebp_anim",
            "-compression_level",
            "5",
            "-q:v",
            "68",
            "-loop",
            "0",
            "-an",
            &webp.to_string_lossy(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("spawn ffmpeg webp: {e}"))?;
    if !status.success() {
        return Err("ffmpeg webp transcode failed".into());
    }
    fs::metadata(webp)
        .map(|m| m.len())
        .map_err(|e| format!("stat webp: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privacy_guard_blocks_password_manager_and_banking_titles() {
        assert!(check_recording_privacy(
            &RecordingSource::WindowTitle {
                title: "1Password Vault".into()
            },
            false
        )
        .is_err());
        assert!(check_recording_privacy(
            &RecordingSource::WindowTitle {
                title: "网银转账确认".into()
            },
            false
        )
        .is_err());
        assert!(check_recording_privacy(
            &RecordingSource::WindowTitle {
                title: "1Password Vault".into()
            },
            true
        )
        .is_ok());
    }

    #[test]
    fn rawvideo_ffmpeg_args_enforce_even_dimensions_and_faststart() {
        let args = build_rawvideo_ffmpeg_args(641, 361, 30, 18, Path::new("C:/tmp/demo.mp4"));
        assert!(args.contains(&"640x360".to_string()));
        assert!(args.contains(&"bgra".to_string()));
        assert!(args.contains(&"pipe:0".to_string()));
        assert!(args.contains(&"+faststart".to_string()));
    }

    #[test]
    fn rawvideo_job_object_ffmpeg_encodes_real_mp4_and_webp_even_headless() {
        if !ffmpeg_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("win_cu_rec_pipe_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mp4 = dir.join("pipe_smoke.mp4");
        let webp = dir.join("pipe_smoke.webp");

        let (w, h, fps) = (320u32, 240u32, 15u32);
        let args = build_rawvideo_ffmpeg_args(w, h, fps, 20, &mp4);
        let mut child = Command::new("ffmpeg")
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn ffmpeg");
        let _job = RecorderJob::create_and_assign(&child).expect("assign ffmpeg to Job Object");
        let mut stdin = child.stdin.take().unwrap();

        let mut frame = vec![0u8; (w * h * 4) as usize];
        for idx in 0..15u8 {
            for px in frame.chunks_exact_mut(4) {
                px[0] = idx.wrapping_mul(16);
                px[1] = 120;
                px[2] = 220u8.saturating_sub(idx.wrapping_mul(12));
                px[3] = 255;
            }
            stdin.write_all(&frame).unwrap();
        }
        stdin.flush().unwrap();
        drop(stdin);

        let status = child.wait().expect("ffmpeg wait");
        assert!(status.success(), "ffmpeg exited with {status}");
        let bytes = fs::read(&mp4).unwrap();
        assert!(bytes.len() > 1024);
        assert_eq!(&bytes[4..8], b"ftyp");

        let webp_len = transcode_mp4_to_webp(&mp4, &webp, 8, 320).expect("transcode webp");
        assert!(webp_len > 200);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_region_recording_produces_valid_mp4_in_interactive_desktop() {
        if !ffmpeg_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("win_cu_rec_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mp4 = dir.join("smoke.mp4");
        let rec = ScreenRecorder::new();
        let mut cfg = RecordingConfig::for_region(mp4.clone(), Rect::new(0, 0, 320, 240));
        cfg.fps = 15;
        cfg.allow_sensitive_screen = true;
        match rec.start(cfg) {
            Ok(st) => {
                assert!(st.recording);
                std::thread::sleep(Duration::from_millis(750));
                let rep = rec.stop(false, None).expect("stop recorder");
                assert!(rep.ok, "recording failed: {rep:?}");
                assert!(rep.valid_mp4_header);
                assert!(rep.frames_written >= 3);
                assert!(rep.mp4_bytes > 1024);
            }
            Err(e)
                if e.contains("BitBlt (code 0x6)")
                    || e.contains("INPUT_DESKTOP_UNAVAILABLE")
                    || e.contains("code 0x5") =>
            {
                println!("Skipping live screen grab in non-interactive/sandboxed session: {e}");
            }
            Err(e) => panic!("unexpected ScreenRecorder::start error: {e}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
