//! Subprocess-isolated COM Worker (`v1.6.0`) managed by a Windows Job Object.
//!
//! Architecture & invariants (per Fable 5.2 v2.0 spec):
//! - **Job Object isolation**: wraps ONLY the worker subprocess (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`,
//!   `JOB_OBJECT_LIMIT_BREAKAWAY_OK`, 2 GB `JOB_OBJECT_LIMIT_PROCESS_MEMORY`, `JOB_OBJECT_UILIMIT_EXITWINDOWS`)
//!   so killing a hung worker NEVER kills user-owned Photoshop/Excel/Word processes.
//! - **Zero-race handshake barrier**: worker blocks on `WorkerRequest::Handshake { nonce }` before
//!   touching COM; parent sends `Handshake` ONLY AFTER `AssignProcessToJobObject` succeeds.
//! - **Full-duplex non-deadlocking I/O**: dedicated stdout reader thread + dedicated stderr drain
//!   thread (prevents 4 KB stderr buffer deadlock) + serialized stdin writer.
//! - **At-most-once `Started` receipt**: timeout BEFORE `Started` -> `SafeRetryableTimeout`;
//!   timeout AFTER `Started` -> `Cancel` -> 2s grace -> `TerminateJobObject` -> `KilledAfterStart`
//!   (maps to `UnknownEffect`, never blindly retried).
//! - **Integrity-level check**: `check_process_integrity_match` prevents medium-integrity workers
//!   from silently spawning duplicate elevated COM instances.
//! - **Circuit breaker**: 3 crashes within 5 minutes transitions an app worker to `Degraded` for
//!   10 minutes instead of crash-looping.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
};
use windows::Win32::System::Diagnostics::Debug::{
    SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicUIRestrictions,
    JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    JOBOBJECT_BASIC_UI_RESTRICTIONS, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOB_OBJECT_UILIMIT_EXITWINDOWS,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, WaitForSingleObject, INFINITE,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};

use crate::{AdapterError, AppAdapter, CorelDrawComAdapter, OfficeComAdapter, PhotoshopComAdapter};

const WORKER_MEMORY_LIMIT_BYTES: usize = 2 * 1024 * 1024 * 1024; // 2 GB
const DEFAULT_CANCEL_GRACE: Duration = Duration::from_secs(2);
const DEFAULT_IDLE_EVICT: Duration = Duration::from_secs(5 * 60);
const MAX_POOLED_WORKERS: usize = 4;
const CIRCUIT_WINDOW: Duration = Duration::from_secs(5 * 60);
const CIRCUIT_COOLDOWN: Duration = Duration::from_secs(10 * 60);
const CIRCUIT_MAX_CRASHES: usize = 3;
static NONCE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComApp {
    Photoshop,
    CorelDraw,
    Excel,
    Word,
}

impl ComApp {
    pub fn as_str(self) -> &'static str {
        match self {
            ComApp::Photoshop => "photoshop",
            ComApp::CorelDraw => "coreldraw",
            ComApp::Excel => "excel",
            ComApp::Word => "word",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "photoshop" => Some(ComApp::Photoshop),
            "coreldraw" => Some(ComApp::CorelDraw),
            "excel" => Some(ComApp::Excel),
            "word" => Some(ComApp::Word),
            _ => None,
        }
    }

    pub fn process_name(self) -> &'static str {
        match self {
            ComApp::Photoshop => "photoshop.exe",
            ComApp::CorelDraw => "coreldrw.exe",
            ComApp::Excel => "excel.exe",
            ComApp::Word => "winword.exe",
        }
    }
}

/// DTO-only parent -> worker JSON-RPC messages (never carries COM pointers).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerRequest {
    Handshake {
        nonce: String,
    },
    Ping,
    Call {
        txn_id: u64,
        script: String,
        timeout_ms: u64,
        #[serde(default)]
        launch_if_closed: bool,
    },
    Cancel {
        txn_id: u64,
    },
    Shutdown,
}

/// DTO-only worker -> parent JSON-RPC events.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerEvent {
    Ready {
        pid: u32,
        integrity_rid: u32,
    },
    Pong,
    /// Emitted immediately BEFORE entering COM Invoke; guarantees at-most-once semantics.
    Started {
        txn_id: u64,
    },
    Result {
        txn_id: u64,
        ok: bool,
        value: Option<String>,
        error: Option<String>,
    },
}

/// Outcome of a supervised call through [`ComWorkerClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerCallOutcome {
    Completed(String),
    AdapterFailed(String),
    /// Timed out BEFORE `WorkerEvent::Started` was received -> safe to retry.
    SafeRetryableTimeout,
    /// Timed out AFTER `WorkerEvent::Started` -> worker was cancelled/killed via Job Object;
    /// target COM app state is unknown (`UnknownEffect`, MUST NOT blindly retry).
    KilledAfterStart {
        txn_id: u64,
        forensic: String,
    },
    /// Worker died unexpectedly mid-call -> maps to `UnknownEffect`.
    ChannelDied {
        txn_id: u64,
        started: bool,
        detail: String,
    },
    DegradedCooldown(String),
}

/// Circuit breaker: 3 crashes within 5 minutes transitions an app worker to `Degraded` for 10 min.
#[derive(Debug, Default)]
pub struct WorkerCircuitBreaker {
    crashes: Mutex<VecDeque<Instant>>,
    degraded_until: Mutex<Option<Instant>>,
}

impl WorkerCircuitBreaker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_degraded(&self) -> bool {
        let now = Instant::now();
        let mut slot = self.degraded_until.lock();
        if let Some(until) = *slot {
            if now < until {
                return true;
            }
            *slot = None;
        }
        false
    }

    /// Record a crash/forced-kill. Returns `true` if the breaker tripped into `Degraded`.
    pub fn record_crash(&self) -> bool {
        let now = Instant::now();
        let mut q = self.crashes.lock();
        while let Some(&front) = q.front() {
            if now.duration_since(front) > CIRCUIT_WINDOW {
                q.pop_front();
            } else {
                break;
            }
        }
        q.push_back(now);
        if q.len() >= CIRCUIT_MAX_CRASHES {
            *self.degraded_until.lock() = Some(now + CIRCUIT_COOLDOWN);
            return true;
        }
        false
    }
}

/// Query Windows Token Mandatory Integrity Level RID (e.g. Medium = 0x2000, High = 0x3000).
pub fn process_integrity_rid(handle: HANDLE) -> Option<u32> {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(handle, TOKEN_QUERY, &mut token).is_err() {
            return None;
        }
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut needed);
        if needed == 0 {
            let _ = CloseHandle(token);
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        let ok = GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr() as *mut c_void),
            needed,
            &mut needed,
        )
        .is_ok();
        let _ = CloseHandle(token);
        if !ok {
            return None;
        }
        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let sid = label.Label.Sid;
        let count_ptr = GetSidSubAuthorityCount(sid);
        if count_ptr.is_null() || *count_ptr == 0 {
            return None;
        }
        let sub_idx = (*count_ptr as u32) - 1;
        let rid_ptr = GetSidSubAuthority(sid, sub_idx);
        if rid_ptr.is_null() {
            return None;
        }
        Some(*rid_ptr)
    }
}

/// Compare current worker's integrity level against `target_pid`. Returns `Err(INTEGRITY_MISMATCH)`
/// if the target COM app is running at a higher integrity level (e.g. elevated Photoshop vs medium
/// worker), preventing silent duplicate `CoCreateInstance` launches.
pub fn check_process_integrity_match(target_pid: u32) -> Result<(), AdapterError> {
    let self_rid = process_integrity_rid(unsafe { GetCurrentProcess() }).unwrap_or(0x2000);
    let target_handle =
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, target_pid) }.map_err(
            |e| {
                AdapterError::Unavailable(format!(
                    "INTEGRITY_MISMATCH: cannot open target pid {target_pid} for integrity probe (hr {:#x})",
                    e.code().0
                ))
            },
        )?;
    let target_rid = process_integrity_rid(target_handle);
    unsafe {
        let _ = CloseHandle(target_handle);
    }
    if let Some(t_rid) = target_rid {
        if t_rid > self_rid {
            return Err(AdapterError::Unavailable(format!(
                "INTEGRITY_MISMATCH: target pid {target_pid} integrity {t_rid:#x} > worker {self_rid:#x}; refusing CoCreateInstance fallback"
            )));
        }
    }
    Ok(())
}

struct JobGuard(HANDLE);
unsafe impl Send for JobGuard {}
impl JobGuard {
    fn create() -> Result<Self, AdapterError> {
        unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null()).map_err(|e| AdapterError::Com {
                context: "CreateJobObjectW",
                hr: e.code().0,
            })?;
            let mut ext = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            ext.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_BREAKAWAY_OK
                | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
            ext.ProcessMemoryLimit = WORKER_MEMORY_LIMIT_BYTES;
            if let Err(e) = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &ext as *const _ as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) {
                let _ = CloseHandle(job);
                return Err(AdapterError::Com {
                    context: "SetInformationJobObject(ExtendedLimit)",
                    hr: e.code().0,
                });
            }

            let mut ui = JOBOBJECT_BASIC_UI_RESTRICTIONS::default();
            ui.UIRestrictionsClass = JOB_OBJECT_UILIMIT_EXITWINDOWS;
            let _ = SetInformationJobObject(
                job,
                JobObjectBasicUIRestrictions,
                &ui as *const _ as *const c_void,
                std::mem::size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
            );
            Ok(Self(job))
        }
    }

    fn assign(&self, child: &Child) -> Result<(), AdapterError> {
        let proc_h = HANDLE(child.as_raw_handle() as *mut c_void);
        unsafe { AssignProcessToJobObject(self.0, proc_h) }.map_err(|e| AdapterError::Com {
            context: "AssignProcessToJobObject",
            hr: e.code().0,
        })
    }

    fn terminate(&self) {
        unsafe {
            let _ = TerminateJobObject(self.0, 1);
        }
    }
}
impl Drop for JobGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Parent-side handle to a Job-Object-contained COM worker subprocess.
pub struct ComWorkerClient {
    app: ComApp,
    pid: u32,
    job: JobGuard,
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    events_rx: Mutex<mpsc::Receiver<WorkerEvent>>,
    alive: Arc<AtomicBool>,
    cancel_grace: Duration,
}

impl ComWorkerClient {
    /// Spawn `worker_exe --com-worker --app <app> --parent-pid <pid> --session-nonce <nonce>`
    /// inside a dedicated Job Object and complete the zero-race handshake.
    pub fn spawn(worker_exe: &Path, app: ComApp) -> Result<Self, AdapterError> {
        let job = JobGuard::create()?;
        let parent_pid = std::process::id();
        let nonce = format!(
            "cu_w_{}_{}",
            parent_pid,
            NONCE_SEQ.fetch_add(1, Ordering::SeqCst)
        );

        let mut child = Command::new(worker_exe)
            .arg("--com-worker")
            .arg("--app")
            .arg(app.as_str())
            .arg("--parent-pid")
            .arg(parent_pid.to_string())
            .arg("--session-nonce")
            .arg(&nonce)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                AdapterError::Unavailable(format!(
                    "failed to spawn COM worker {}: {e}",
                    worker_exe.display()
                ))
            })?;

        // Bind child into Job Object BEFORE sending Handshake so worker cannot touch COM first.
        job.assign(&child)?;
        let pid = child.id();
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| AdapterError::Unavailable("worker stdin missing".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AdapterError::Unavailable("worker stdout missing".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| AdapterError::Unavailable("worker stderr missing".into()))?;

        // Drain stderr continuously on a dedicated thread to prevent 4 KB pipe deadlocks.
        std::thread::Builder::new()
            .name(format!("win-cu-w-{}-err", app.as_str()))
            .spawn(move || {
                let reader = BufReader::new(stderr);
                for _ in reader.lines() {}
            })
            .ok();

        let (ev_tx, ev_rx) = mpsc::channel::<WorkerEvent>();
        let alive = Arc::new(AtomicBool::new(true));
        let alive_r = Arc::clone(&alive);
        std::thread::Builder::new()
            .name(format!("win-cu-w-{}-out", app.as_str()))
            .spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(ev) = serde_json::from_str::<WorkerEvent>(trimmed) {
                        if ev_tx.send(ev).is_err() {
                            break;
                        }
                    }
                }
                alive_r.store(false, Ordering::SeqCst);
            })
            .map_err(|e| AdapterError::Unavailable(format!("spawn stdout reader: {e}")))?;

        // Complete zero-race Handshake.
        let hs = serde_json::to_string(&WorkerRequest::Handshake { nonce })
            .map_err(|e| AdapterError::Unavailable(e.to_string()))?;
        writeln!(stdin, "{hs}")
            .and_then(|_| stdin.flush())
            .map_err(|e| {
                job.terminate();
                AdapterError::Unavailable(format!("worker handshake write failed: {e}"))
            })?;

        match ev_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(WorkerEvent::Ready { .. }) => {}
            other => {
                job.terminate();
                return Err(AdapterError::Unavailable(format!(
                    "worker handshake did not produce Ready: {other:?}"
                )));
            }
        }

        Ok(Self {
            app,
            pid,
            job,
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            events_rx: Mutex::new(ev_rx),
            alive,
            cancel_grace: DEFAULT_CANCEL_GRACE,
        })
    }

    pub fn with_cancel_grace(mut self, grace: Duration) -> Self {
        self.cancel_grace = grace;
        self
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    fn send_req(&self, req: &WorkerRequest) -> Result<(), AdapterError> {
        let line =
            serde_json::to_string(req).map_err(|e| AdapterError::Unavailable(e.to_string()))?;
        let mut stdin = self.stdin.lock();
        writeln!(*stdin, "{line}")
            .and_then(|_| stdin.flush())
            .map_err(|e| AdapterError::Unavailable(format!("worker stdin write: {e}")))
    }

    pub fn ping(&self, timeout: Duration) -> bool {
        if self.send_req(&WorkerRequest::Ping).is_err() {
            return false;
        }
        matches!(
            self.events_rx.lock().recv_timeout(timeout),
            Ok(WorkerEvent::Pong)
        )
    }

    /// Execute a COM call with strict `Started` at-most-once receipt and cancellation ladder:
    /// `timeout -> Cancel -> grace -> TerminateJobObject -> KilledAfterStart (UnknownEffect)`.
    pub fn call(&self, txn_id: u64, script: &str, timeout: Duration) -> WorkerCallOutcome {
        self.call_with_options(txn_id, script, timeout, false)
    }

    /// Execute a COM call with optional `launch_if_closed` control (default `false` fails fast with
    /// `Unavailable` in `<15ms` when the target desktop app is not running).
    pub fn call_with_options(
        &self,
        txn_id: u64,
        script: &str,
        timeout: Duration,
        launch_if_closed: bool,
    ) -> WorkerCallOutcome {
        if let Err(e) = self.send_req(&WorkerRequest::Call {
            txn_id,
            script: script.to_string(),
            timeout_ms: timeout.as_millis() as u64,
            launch_if_closed,
        }) {
            return WorkerCallOutcome::ChannelDied {
                txn_id,
                started: false,
                detail: e.to_string(),
            };
        }

        let deadline = Instant::now() + timeout;
        let mut started = false;
        let rx = self.events_rx.lock();

        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            match rx.recv_timeout(rem) {
                Ok(WorkerEvent::Started { txn_id: id }) if id == txn_id => {
                    started = true;
                }
                Ok(WorkerEvent::Result {
                    txn_id: id,
                    ok,
                    value,
                    error,
                }) if id == txn_id => {
                    return if ok {
                        WorkerCallOutcome::Completed(value.unwrap_or_default())
                    } else {
                        WorkerCallOutcome::AdapterFailed(
                            error.unwrap_or_else(|| "unknown adapter error".into()),
                        )
                    };
                }
                Ok(_) => continue,
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return WorkerCallOutcome::ChannelDied {
                        txn_id,
                        started,
                        detail: format!(
                            "COM worker ({:?}, pid={}) disconnected",
                            self.app, self.pid
                        ),
                    };
                }
            }
        }

        // Timeout reached: execute cancellation ladder.
        if !started {
            let _ = self.send_req(&WorkerRequest::Cancel { txn_id });
            return WorkerCallOutcome::SafeRetryableTimeout;
        }

        let _ = self.send_req(&WorkerRequest::Cancel { txn_id });
        let grace_deadline = Instant::now() + self.cancel_grace;
        loop {
            let rem = grace_deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            match rx.recv_timeout(rem) {
                Ok(WorkerEvent::Result {
                    txn_id: id,
                    ok,
                    value,
                    error,
                }) if id == txn_id => {
                    return if ok {
                        WorkerCallOutcome::Completed(value.unwrap_or_default())
                    } else {
                        WorkerCallOutcome::AdapterFailed(
                            error.unwrap_or_else(|| "cancelled adapter call".into()),
                        )
                    };
                }
                Ok(_) => continue,
                Err(_) => break,
            }
        }

        // Worker refused to unwind after CoCancelCall + grace -> hard-kill Job Object ONLY.
        self.job.terminate();
        let _ = self.child.lock().wait();
        self.alive.store(false, Ordering::SeqCst);
        WorkerCallOutcome::KilledAfterStart {
            txn_id,
            forensic: format!(
                "worker {:?} (pid={}) killed via TerminateJobObject after {}ms grace; target app untouched and state unknown",
                self.app,
                self.pid,
                self.cancel_grace.as_millis()
            ),
        }
    }

    pub fn shutdown(&self) {
        let _ = self.send_req(&WorkerRequest::Shutdown);
        let _ = self.child.lock().try_wait();
    }
}

impl Drop for ComWorkerClient {
    fn drop(&mut self) {
        let _ = self.send_req(&WorkerRequest::Shutdown);
        self.job.terminate();
        let _ = self.child.lock().wait();
    }
}

struct PooledWorker {
    client: ComWorkerClient,
    last_used: Instant,
}

/// Pooled per-application COM Worker manager (`v1.7.0`):
/// - At most 1 isolated Job-Object worker per `ComApp` (`Photoshop`, `CorelDraw`, `Excel`, `Word`)
/// - Global cap of `MAX_POOLED_WORKERS` (4) + automatic 5-minute idle eviction
/// - Per-app [`WorkerCircuitBreaker`] (3 crashes / 5 min -> 10 min `DegradedCooldown`)
pub struct ComWorkerManager {
    worker_exe: PathBuf,
    workers: Arc<Mutex<HashMap<ComApp, PooledWorker>>>,
    breakers: Mutex<HashMap<ComApp, Arc<WorkerCircuitBreaker>>>,
    idle_evict: Arc<Mutex<Duration>>,
    cancel_grace: Duration,
}

impl ComWorkerManager {
    pub fn new(worker_exe: PathBuf) -> Self {
        let workers: Arc<Mutex<HashMap<ComApp, PooledWorker>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let idle_evict = Arc::new(Mutex::new(DEFAULT_IDLE_EVICT));
        // Lightweight background idle reaper (sweeps every 30s) so idle COM workers are reaped
        // promptly after `idle_evict` even if no further COM calls arrive for hours.
        let weak_workers = Arc::downgrade(&workers);
        let weak_idle = Arc::downgrade(&idle_evict);
        std::thread::Builder::new()
            .name("win-cu-com-reaper".into())
            .spawn(move || loop {
                std::thread::sleep(Duration::from_secs(30));
                let (Some(w_arc), Some(i_arc)) = (weak_workers.upgrade(), weak_idle.upgrade())
                else {
                    break;
                };
                let max_idle = *i_arc.lock();
                let now = Instant::now();
                let mut pool = w_arc.lock();
                let stale: Vec<ComApp> = pool
                    .iter()
                    .filter(|(_, w)| {
                        !w.client.is_alive() || now.duration_since(w.last_used) >= max_idle
                    })
                    .map(|(k, _)| *k)
                    .collect();
                for app in stale {
                    pool.remove(&app);
                }
            })
            .ok();

        Self {
            worker_exe,
            workers,
            breakers: Mutex::new(HashMap::new()),
            idle_evict,
            cancel_grace: DEFAULT_CANCEL_GRACE,
        }
    }

    pub fn with_idle_evict(self, idle: Duration) -> Self {
        *self.idle_evict.lock() = idle;
        self
    }

    pub fn with_cancel_grace(mut self, grace: Duration) -> Self {
        self.cancel_grace = grace;
        self
    }

    fn breaker_for(&self, app: ComApp) -> Arc<WorkerCircuitBreaker> {
        let mut map = self.breakers.lock();
        Arc::clone(
            map.entry(app)
                .or_insert_with(|| Arc::new(WorkerCircuitBreaker::new())),
        )
    }

    /// Evict workers idle longer than `idle_evict` or already dead. Returns number evicted.
    pub fn evict_idle(&self) -> usize {
        let max_idle = *self.idle_evict.lock();
        let now = Instant::now();
        let mut pool = self.workers.lock();
        let stale: Vec<ComApp> = pool
            .iter()
            .filter(|(_, w)| !w.client.is_alive() || now.duration_since(w.last_used) >= max_idle)
            .map(|(k, _)| *k)
            .collect();
        let n = stale.len();
        for app in stale {
            pool.remove(&app);
        }
        n
    }

    pub fn active_worker_count(&self) -> usize {
        self.workers.lock().len()
    }

    /// Execute a COM script inside the dedicated Job-Object worker for `app`.
    /// Returns `(outcome, worker_pid)`.
    pub fn call_app(
        &self,
        app: ComApp,
        txn_id: u64,
        script: &str,
        timeout: Duration,
    ) -> (WorkerCallOutcome, Option<u32>) {
        self.call_app_with_options(app, txn_id, script, timeout, false)
    }

    /// Execute a COM script inside the dedicated Job-Object worker for `app` with `launch_if_closed`.
    pub fn call_app_with_options(
        &self,
        app: ComApp,
        txn_id: u64,
        script: &str,
        timeout: Duration,
        launch_if_closed: bool,
    ) -> (WorkerCallOutcome, Option<u32>) {
        self.evict_idle();
        let breaker = self.breaker_for(app);
        if breaker.is_degraded() {
            return (
                WorkerCallOutcome::DegradedCooldown(format!(
                    "COM worker {:?} in 10m DegradedCooldown after repeated crashes",
                    app
                )),
                None,
            );
        }

        let mut pool = self.workers.lock();
        // Enforce pool cap by evicting LRU if needed.
        if !pool.contains_key(&app) && pool.len() >= MAX_POOLED_WORKERS {
            if let Some(oldest_app) = pool
                .iter()
                .min_by_key(|(_, w)| w.last_used)
                .map(|(k, _)| *k)
            {
                pool.remove(&oldest_app);
            }
        }

        if !pool.contains_key(&app) {
            match ComWorkerClient::spawn(&self.worker_exe, app) {
                Ok(client) => {
                    pool.insert(
                        app,
                        PooledWorker {
                            client: client.with_cancel_grace(self.cancel_grace),
                            last_used: Instant::now(),
                        },
                    );
                }
                Err(e) => {
                    breaker.record_crash();
                    return (
                        WorkerCallOutcome::ChannelDied {
                            txn_id,
                            started: false,
                            detail: format!("failed to spawn {:?} worker: {e}", app),
                        },
                        None,
                    );
                }
            }
        }

        let Some(entry) = pool.get_mut(&app) else {
            return (
                WorkerCallOutcome::ChannelDied {
                    txn_id,
                    started: false,
                    detail: "worker vanished from pool".into(),
                },
                None,
            );
        };
        let pid = entry.client.pid();
        entry.last_used = Instant::now();
        let outcome = entry
            .client
            .call_with_options(txn_id, script, timeout, launch_if_closed);
        entry.last_used = Instant::now();

        match &outcome {
            WorkerCallOutcome::KilledAfterStart { .. } | WorkerCallOutcome::ChannelDied { .. } => {
                breaker.record_crash();
                pool.remove(&app);
            }
            WorkerCallOutcome::AdapterFailed(msg)
                if msg.to_ascii_lowercase().contains("unavailable") =>
            {
                // Never keep dead-weight worker processes pooled for uninstalled/unrunning apps.
                pool.remove(&app);
            }
            _ => {}
        }

        (outcome, Some(pid))
    }
}

/// Entrypoint executed inside `win-cu-mcp.exe --com-worker --app <app> --parent-pid <pid> --session-nonce <nonce>`.
pub fn run_com_worker_loop(app: ComApp, parent_pid: u32, expected_nonce: &str) -> i32 {
    // Never show blocking Windows Error Reporting dialogs if a COM extension crashes.
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
    }

    // Parent death watchdog: exit cleanly if parent MCP server dies unexpectedly.
    if parent_pid != 0 {
        std::thread::Builder::new()
            .name("win-cu-parent-watch".into())
            .spawn(move || unsafe {
                if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, parent_pid) {
                    let _ = WaitForSingleObject(h, INFINITE);
                    let _ = CloseHandle(h);
                    std::process::exit(0);
                }
            })
            .ok();
    }

    let stdin = std::io::stdin();
    let stdout = Arc::new(Mutex::new(std::io::stdout()));
    let emit = |ev: &WorkerEvent| {
        if let Ok(line) = serde_json::to_string(ev) {
            let mut out = stdout.lock();
            let _ = writeln!(*out, "{line}");
            let _ = out.flush();
        }
    };

    let mut lines = stdin.lock().lines();
    // Step 1: Require exact nonce Handshake before touching COM.
    let Some(Ok(first_line)) = lines.next() else {
        return 2;
    };
    match serde_json::from_str::<WorkerRequest>(first_line.trim()) {
        Ok(WorkerRequest::Handshake { nonce }) if nonce == expected_nonce => {
            let rid = process_integrity_rid(unsafe { GetCurrentProcess() }).unwrap_or(0x2000);
            emit(&WorkerEvent::Ready {
                pid: std::process::id(),
                integrity_rid: rid,
            });
        }
        _ => return 3,
    }

    // Step 2: Process commands over stdio JSON-RPC.
    for line in lines.map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<WorkerRequest>(trimmed) else {
            continue;
        };
        match req {
            WorkerRequest::Ping => emit(&WorkerEvent::Pong),
            WorkerRequest::Shutdown => break,
            WorkerRequest::Cancel { .. } => {
                // Cooperative cancel signal; if blocked inside Call, parent enforces grace -> TerminateJobObject.
            }
            WorkerRequest::Call {
                txn_id,
                script,
                timeout_ms,
                launch_if_closed,
            } => {
                // Emit at-most-once Started receipt BEFORE touching COM.
                emit(&WorkerEvent::Started { txn_id });

                // Debug/test-only fault injection hook (compiled out completely in release builds).
                #[cfg(any(debug_assertions, test))]
                if let Some(ms) = std::env::var("WIN_CU_INJECT_WORKER_HANG_MS")
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .filter(|&v| v > 0)
                {
                    std::thread::sleep(Duration::from_millis(ms));
                }

                // Built-in deterministic test hook for subprocess hang/kill verification.
                if let Some(ms_str) = script.strip_prefix("__WIN_CU_TEST_SLEEP_MS__:") {
                    let ms: u64 = ms_str.trim().parse().unwrap_or(5_000);
                    std::thread::sleep(Duration::from_millis(ms));
                    emit(&WorkerEvent::Result {
                        txn_id,
                        ok: true,
                        value: Some(format!("slept_{ms}ms")),
                        error: None,
                    });
                    continue;
                }

                let timeout = Duration::from_millis(timeout_ms.max(500));
                let res = match app {
                    ComApp::Photoshop => PhotoshopComAdapter::new()
                        .with_timeout(timeout)
                        .with_launch_if_closed(launch_if_closed)
                        .run_script(&script),
                    ComApp::CorelDraw => CorelDrawComAdapter::new().run_script(&script),
                    ComApp::Excel => OfficeComAdapter::excel().run_script(&script),
                    ComApp::Word => OfficeComAdapter::word().run_script(&script),
                };
                match res {
                    Ok(val) => emit(&WorkerEvent::Result {
                        txn_id,
                        ok: true,
                        value: Some(val),
                        error: None,
                    }),
                    Err(e) => emit(&WorkerEvent::Result {
                        txn_id,
                        ok: false,
                        value: None,
                        error: Some(e.to_string()),
                    }),
                }
            }
            WorkerRequest::Handshake { .. } => {}
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circuit_breaker_trips_after_three_crashes_in_window() {
        let cb = WorkerCircuitBreaker::new();
        assert!(!cb.is_degraded());
        assert!(!cb.record_crash());
        assert!(!cb.record_crash());
        assert!(cb.record_crash());
        assert!(cb.is_degraded());
    }

    #[test]
    fn integrity_check_matches_own_process() {
        let pid = std::process::id();
        assert!(check_process_integrity_match(pid).is_ok());
    }
}
