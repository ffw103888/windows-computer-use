//! Photoshop COM automation adapter using `IDispatch::Invoke("DoJavaScript")`.
//!
//! This is intentionally a small proof-of-concept semantic adapter: it validates input,
//! resolves `Photoshop.Application`, attaches to the running object when present, and
//! otherwise creates the local COM server. No Win32 input is sent.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use windows::core::{implement, Interface, BSTR, GUID, PCWSTR, VARIANT};
use windows::Win32::Foundation::HWND;
use windows::Win32::Media::Audio::{CoRegisterMessageFilter, IMessageFilter, IMessageFilter_Impl};
use windows::Win32::Media::HTASK;
use windows::Win32::System::Com::{
    CoCancelCall, CoCreateInstance, CoDisableCallCancellation, CoEnableCallCancellation,
    CoInitializeEx, CoUninitialize, IDispatch, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED,
    DISPATCH_METHOD, DISPPARAMS, EXCEPINFO, INTERFACEINFO, PENDINGMSG_WAITDEFPROCESS,
    SERVERCALL_ISHANDLED, SERVERCALL_RETRYLATER,
};
use windows::Win32::System::Ole::GetActiveObject;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MsgWaitForMultipleObjectsEx, PeekMessageW, TranslateMessage, MSG,
    MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT,
};

use crate::{AdapterError, AppAdapter};

const PHOTOSHOP_PROGID: &str = "Photoshop.Application";
const LOCALE_USER_DEFAULT: u32 = 0x0400;
const RPC_E_CHANGED_MODE: i32 = 0x80010106u32 as i32;
const DISP_E_EXCEPTION: i32 = 0x80020009u32 as i32;
const MAX_SCRIPT_CHARS: usize = 1_048_576;
const DEFAULT_COM_TIMEOUT: Duration = Duration::from_secs(30);
static TEMP_SCRIPT_SEQ: AtomicU64 = AtomicU64::new(1);

fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn com_error(context: &'static str, err: windows::core::Error) -> AdapterError {
    AdapterError::Com {
        context,
        hr: err.code().0,
    }
}

struct ComInit {
    uninitialize: bool,
}

impl ComInit {
    fn new_sta() -> Result<Self, AdapterError> {
        unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            if hr.is_ok() {
                Ok(Self { uninitialize: true })
            } else if hr.0 == RPC_E_CHANGED_MODE {
                Ok(Self {
                    uninitialize: false,
                })
            } else {
                Err(AdapterError::Com {
                    context: "CoInitializeEx(STA)",
                    hr: hr.0,
                })
            }
        }
    }
}

/// Wrap user JSX inline (used for dry-run previews and single-undo `suspendHistory`).
/// Live COM execution prefers [`wrap_photoshop_jsx_file`] with `$.evalFile` to avoid double-eval escaping.
pub fn wrap_photoshop_jsx(script: &str, history_name: &str) -> String {
    let escaped_name = history_name
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\r', "")
        .replace('\n', " ");
    let escaped_script = script
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    format!(
        "(function(){{var __prev=app.displayDialogs;app.displayDialogs=DialogModes.NO;var __res=\"\";try{{var __run=function(){{try{{var __v=eval(\"{escaped_script}\");__res=(__v===undefined||__v===null)?\"\":String(__v);}}catch(__e){{__res=\"__JSX_ERROR__:\"+String(__e)+\" (line \"+(__e.line||0)+\")\";}}}};if(app.documents.length>0){{app.activeDocument.suspendHistory(\"{escaped_name}\",\"__run()\");}}else{{__run();}}return __res;}}finally{{app.displayDialogs=__prev;}}}})();"
    )
}

/// Detect Photoshop JSX calls that mutate document lifecycle or invoke `saveAs`, which can
/// deadlock Photoshop's history lock if wrapped inside `activeDocument.suspendHistory(...)`.
pub fn script_should_skip_suspend_history(script: &str) -> bool {
    let low = script.to_ascii_lowercase();
    low.contains(".saveas(")
        || low.contains(".save(")
        || low.contains("documents.add(")
        || low.contains("documents.open(")
        || low.contains(".close(")
}

/// Wrap a temp `.jsx` file path using ExtendScript `$.evalFile(new File(...))` so user code
/// is never double-escaped through nested `eval(...)`, while still enforcing `DialogModes.NO`,
/// optional `suspendHistory` (skipped automatically for `saveAs`/doc-lifecycle scripts to avoid
/// Photoshop history-lock deadlocks), and structured `try/catch` error reporting.
pub fn wrap_photoshop_jsx_file_with_history(
    script_path: &Path,
    history_name: &str,
    use_suspend_history: bool,
) -> String {
    let normalized = script_path.to_string_lossy().replace('\\', "/");
    let escaped_path = normalized.replace('"', "\\\"");
    let escaped_name = history_name
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\r', "")
        .replace('\n', " ");
    let exec_block = if use_suspend_history {
        format!(
            "if(app.documents.length>0){{app.activeDocument.suspendHistory(\"{escaped_name}\",\"__run()\");}}else{{__run();}}"
        )
    } else {
        "__run();".to_string()
    };
    format!(
        "(function(){{var __prev=app.displayDialogs;app.displayDialogs=DialogModes.NO;var __res=\"\";try{{var __run=function(){{try{{var __v=$.evalFile(new File(\"{escaped_path}\"));__res=(__v===undefined||__v===null)?\"\":String(__v);}}catch(__e){{__res=\"__JSX_ERROR__:\"+String(__e)+\" (line \"+(__e.line||0)+\")\";}}}};{exec_block}return __res;}}finally{{app.displayDialogs=__prev;}}}})();"
    )
}

/// Wrap a temp `.jsx` file path with `suspendHistory` enabled (backward-compatible helper).
pub fn wrap_photoshop_jsx_file(script_path: &Path, history_name: &str) -> String {
    wrap_photoshop_jsx_file_with_history(script_path, history_name, true)
}

struct TempScriptFile {
    path: PathBuf,
}

impl TempScriptFile {
    fn create(script: &str) -> Result<Self, AdapterError> {
        let seq = TEMP_SCRIPT_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("win_cu_ps_{pid}_{seq}.jsx"));
        std::fs::write(&path, script).map_err(|e| {
            AdapterError::Unavailable(format!(
                "failed to write temp JSX file {}: {e}",
                path.display()
            ))
        })?;
        Ok(Self { path })
    }
}

impl Drop for TempScriptFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for ComInit {
    fn drop(&mut self) {
        if self.uninitialize {
            unsafe { CoUninitialize() };
        }
    }
}

fn validate_script(script: &str) -> Result<(), AdapterError> {
    if script.trim().is_empty() {
        return Err(AdapterError::InvalidInput(
            "script must not be empty or whitespace".into(),
        ));
    }
    if script.chars().count() > MAX_SCRIPT_CHARS {
        return Err(AdapterError::InvalidInput(format!(
            "script exceeds {MAX_SCRIPT_CHARS} characters"
        )));
    }
    Ok(())
}

fn photoshop_clsid() -> Result<GUID, AdapterError> {
    let progid = wide_null(PHOTOSHOP_PROGID);
    unsafe { windows::Win32::System::Com::CLSIDFromProgID(PCWSTR::from_raw(progid.as_ptr())) }
        .map_err(|e| {
            AdapterError::Unavailable(format!(
                "{PHOTOSHOP_PROGID} ProgID is not registered (hr {:#x})",
                e.code().0
            ))
        })
}

/// Attach to a running Photoshop COM server when possible; only launch a cold Photoshop instance
/// via `CoCreateInstance` when `launch_if_closed == true` (otherwise fail fast with `Unavailable`
/// in `<15ms` instead of blocking for 30s on Photoshop's splash screen).
///
/// The caller must keep COM initialized on this thread while the returned object is used.
fn connect_photoshop_dispatch(launch_if_closed: bool) -> Result<IDispatch, AdapterError> {
    let clsid = photoshop_clsid()?;
    unsafe {
        let mut active: Option<windows::core::IUnknown> = None;
        if GetActiveObject(&clsid, None, &mut active).is_ok() {
            if let Some(unknown) = active {
                return unknown
                    .cast::<IDispatch>()
                    .map_err(|e| com_error("IUnknown::cast<IDispatch>(active Photoshop)", e));
            }
        }

        if !launch_if_closed {
            return Err(AdapterError::Unavailable(format!(
                "no running {PHOTOSHOP_PROGID} instance found in ROT; open Photoshop first or pass launch_if_closed=true"
            )));
        }

        CoCreateInstance(&clsid, None, CLSCTX_LOCAL_SERVER).map_err(|e| {
            AdapterError::Unavailable(format!(
                "failed to create {PHOTOSHOP_PROGID} COM server (hr {:#x})",
                e.code().0
            ))
        })
    }
}

fn invoke_do_javascript(app: &IDispatch, script: &str) -> Result<String, AdapterError> {
    let method_name = wide_null("DoJavaScript");
    let names = [PCWSTR::from_raw(method_name.as_ptr())];
    let mut dispid = 0i32;
    unsafe {
        app.GetIDsOfNames(
            &GUID::zeroed(),
            names.as_ptr(),
            1,
            LOCALE_USER_DEFAULT,
            &mut dispid,
        )
        .map_err(|e| com_error("IDispatch::GetIDsOfNames(DoJavaScript)", e))?;
    }

    // A single positional argument; reverse-order DISPPARAMS rules are irrelevant for one arg.
    let mut args = [VARIANT::from(script)];
    let params = DISPPARAMS {
        rgvarg: args.as_mut_ptr(),
        rgdispidNamedArgs: std::ptr::null_mut(),
        cArgs: 1,
        cNamedArgs: 0,
    };
    let mut result = VARIANT::new();
    let mut excep_info = EXCEPINFO::default();
    let mut arg_error = 0u32;
    let invoke_res = unsafe {
        app.Invoke(
            dispid,
            &GUID::zeroed(),
            LOCALE_USER_DEFAULT,
            DISPATCH_METHOD,
            &params,
            Some(&mut result),
            Some(&mut excep_info),
            Some(&mut arg_error),
        )
    };
    if let Err(e) = invoke_res {
        if e.code().0 == DISP_E_EXCEPTION {
            let desc = excep_info.bstrDescription.to_string();
            let src = excep_info.bstrSource.to_string();
            if !desc.is_empty() || !src.is_empty() {
                return Err(AdapterError::UnexpectedResult(format!(
                    "Photoshop COM exception [{src}]: {desc}"
                )));
            }
        }
        return Err(com_error("IDispatch::Invoke(DoJavaScript)", e));
    }

    if result.is_empty() {
        return Ok(String::new());
    }
    let bstr = BSTR::try_from(&result).map_err(|e| {
        AdapterError::UnexpectedResult(format!(
            "DoJavaScript did not return a BSTR-compatible VARIANT (hr {:#x})",
            e.code().0
        ))
    })?;
    Ok(bstr.to_string())
}

/// Photoshop COM adapter executing JSX on a dedicated STA thread with hard timeout,
/// `DialogModes.NO`, and `suspendHistory` single-undo wrapping.
#[derive(Debug, Clone, Copy)]
pub struct PhotoshopComAdapter {
    pub timeout: Duration,
    pub wrap_history: bool,
    pub launch_if_closed: bool,
}

impl Default for PhotoshopComAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl PhotoshopComAdapter {
    pub fn new() -> Self {
        Self {
            timeout: DEFAULT_COM_TIMEOUT,
            wrap_history: true,
            launch_if_closed: false,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_launch_if_closed(mut self, launch: bool) -> Self {
        self.launch_if_closed = launch;
        self
    }
}

/// STA COM message filter that retries `SERVERCALL_RETRYLATER` up to a bounded deadline
/// while honoring the shared cancellation flag, and immediately rejects `SERVERCALL_REJECTED`.
#[implement(IMessageFilter)]
struct RetryMessageFilter {
    cancel_flag: Arc<AtomicBool>,
}

impl IMessageFilter_Impl for RetryMessageFilter_Impl {
    fn HandleInComingCall(
        &self,
        _dwcalltype: u32,
        _htaskcaller: HTASK,
        _dwtickcount: u32,
        _lpinterfaceinfo: *const INTERFACEINFO,
    ) -> u32 {
        SERVERCALL_ISHANDLED.0 as u32
    }

    fn RetryRejectedCall(&self, _htaskcallee: HTASK, dwtickcount: u32, dwrejecttype: u32) -> u32 {
        if self.cancel_flag.load(Ordering::SeqCst) {
            return u32::MAX; // Caller timed out / cancelled: stop retrying immediately.
        }
        if dwrejecttype == SERVERCALL_RETRYLATER.0 as u32 && dwtickcount < 5_000 {
            250 // Retry after 250ms while Photoshop finishes transient UI work.
        } else {
            u32::MAX // Cancel call (COM interprets -1 / 0xFFFFFFFF as cancel).
        }
    }

    fn MessagePending(&self, _htaskcallee: HTASK, _dwtickcount: u32, _dwpendingtype: u32) -> u32 {
        PENDINGMSG_WAITDEFPROCESS.0 as u32
    }
}

struct CallCancelScope {
    enabled: bool,
}
impl CallCancelScope {
    fn enter() -> Self {
        let enabled = unsafe { CoEnableCallCancellation(None) }.is_ok();
        Self { enabled }
    }
}
impl Drop for CallCancelScope {
    fn drop(&mut self) {
        if self.enabled {
            let _ = unsafe { CoDisableCallCancellation(None) };
        }
    }
}

struct StaJob {
    call_id: u64,
    payload: String,
    launch_if_closed: bool,
    _temp_file: Option<TempScriptFile>,
    reply: mpsc::Sender<Result<String, AdapterError>>,
}

struct BusyGuard {
    busy: Arc<AtomicBool>,
    active_call: Arc<Mutex<u64>>,
    cancel_flag: Arc<AtomicBool>,
}
impl Drop for BusyGuard {
    fn drop(&mut self) {
        if let Ok(mut id) = self.active_call.lock() {
            *id = 0;
        }
        self.cancel_flag.store(false, Ordering::SeqCst);
        self.busy.store(false, Ordering::SeqCst);
    }
}

struct PsStaWorker {
    tx: mpsc::SyncSender<StaJob>,
    busy: Arc<AtomicBool>,
    poisoned: Arc<AtomicBool>,
    sta_tid: Arc<AtomicU32>,
    active_call: Arc<Mutex<u64>>,
    cancel_flag: Arc<AtomicBool>,
}

static NEXT_CALL_ID: AtomicU64 = AtomicU64::new(1);
static WORKER_SLOT: Mutex<Option<Arc<PsStaWorker>>> = Mutex::new(None);
const CANCEL_GRACE_PERIOD: Duration = Duration::from_millis(500);

fn spawn_sta_worker() -> Result<Arc<PsStaWorker>, AdapterError> {
    let (tx, rx) = mpsc::sync_channel::<StaJob>(1);
    let busy = Arc::new(AtomicBool::new(false));
    let poisoned = Arc::new(AtomicBool::new(false));
    let sta_tid = Arc::new(AtomicU32::new(0));
    let active_call = Arc::new(Mutex::new(0u64));
    let cancel_flag = Arc::new(AtomicBool::new(false));

    let busy_w = Arc::clone(&busy);
    let poisoned_w = Arc::clone(&poisoned);
    let sta_tid_w = Arc::clone(&sta_tid);
    let active_call_w = Arc::clone(&active_call);
    let cancel_flag_w = Arc::clone(&cancel_flag);

    std::thread::Builder::new()
        .name("win-cu-ps-sta".into())
        .spawn(move || {
            sta_tid_w.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
            let _com = match ComInit::new_sta() {
                Ok(c) => c,
                Err(e) => {
                    for job in rx {
                        let _ = job.reply.send(Err(AdapterError::Com {
                            context: "persistent STA CoInitializeEx",
                            hr: match e {
                                AdapterError::Com { hr, .. } => hr,
                                _ => -1,
                            },
                        }));
                        busy_w.store(false, Ordering::SeqCst);
                    }
                    return;
                }
            };

            let filter: IMessageFilter = RetryMessageFilter {
                cancel_flag: Arc::clone(&cancel_flag_w),
            }
            .into();
            let mut prev_filter: Option<IMessageFilter> = None;
            unsafe {
                let _ = CoRegisterMessageFilter(&filter, Some(&mut prev_filter));
            }

            // STA message-pumping loop: MsgWaitForMultipleObjectsEx + PeekMessageW keeps the
            // COM apartment responsive while idle instead of blocking on channel recv().
            loop {
                if poisoned_w.load(Ordering::SeqCst) {
                    break;
                }
                match rx.try_recv() {
                    Ok(job) => {
                        if let Ok(mut id) = active_call_w.lock() {
                            *id = job.call_id;
                        }
                        let _guard = BusyGuard {
                            busy: Arc::clone(&busy_w),
                            active_call: Arc::clone(&active_call_w),
                            cancel_flag: Arc::clone(&cancel_flag_w),
                        };
                        let outcome = (|| -> Result<String, AdapterError> {
                            let app = connect_photoshop_dispatch(job.launch_if_closed)?;
                            let _cancel_scope = CallCancelScope::enter();
                            let out = invoke_do_javascript(&app, &job.payload);
                            drop(app);
                            out
                        })();
                        let _ = job.reply.send(outcome);
                    }
                    Err(mpsc::TryRecvError::Disconnected) => break,
                    Err(mpsc::TryRecvError::Empty) => unsafe {
                        let mut msg = MSG::default();
                        while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                        let _ =
                            MsgWaitForMultipleObjectsEx(None, 15, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                    },
                }
            }

            // Restore previous message filter before CoUninitialize drops.
            unsafe {
                let _ = CoRegisterMessageFilter(prev_filter.as_ref(), None);
            }
        })
        .map_err(|e| AdapterError::Unavailable(format!("failed to spawn PS STA thread: {e}")))?;

    Ok(Arc::new(PsStaWorker {
        tx,
        busy,
        poisoned,
        sta_tid,
        active_call,
        cancel_flag,
    }))
}

fn acquire_sta_worker() -> Result<Arc<PsStaWorker>, AdapterError> {
    let mut slot = WORKER_SLOT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = slot.as_ref() {
        if !existing.poisoned.load(Ordering::SeqCst) {
            return Ok(Arc::clone(existing));
        }
    }
    let fresh = spawn_sta_worker()?;
    *slot = Some(Arc::clone(&fresh));
    Ok(fresh)
}

impl AppAdapter for PhotoshopComAdapter {
    fn name(&self) -> &'static str {
        "photoshop_com"
    }

    fn is_available(&self) -> bool {
        photoshop_clsid().is_ok()
    }

    fn run_script(&self, script: &str) -> Result<String, AdapterError> {
        validate_script(script)?;
        if !self.is_available() {
            return Err(AdapterError::Unavailable(format!(
                "{PHOTOSHOP_PROGID} ProgID is not registered"
            )));
        }

        let worker = acquire_sta_worker()?;
        if worker
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(AdapterError::Busy(
                "a previous Photoshop COM call is still in flight on the STA worker; refusing concurrent/duplicate execution until it finishes".into(),
            ));
        }
        worker.cancel_flag.store(false, Ordering::SeqCst);

        let (payload, temp_file) = if self.wrap_history {
            let tf = match TempScriptFile::create(script) {
                Ok(t) => t,
                Err(e) => {
                    worker.busy.store(false, Ordering::SeqCst);
                    return Err(e);
                }
            };
            let use_history = !script_should_skip_suspend_history(script);
            let p = wrap_photoshop_jsx_file_with_history(&tf.path, "win-cu-rs action", use_history);
            (p, Some(tf))
        } else {
            (script.to_string(), None)
        };

        let call_id = NEXT_CALL_ID.fetch_add(1, Ordering::SeqCst);
        let (reply_tx, reply_rx) = mpsc::channel();
        let job = StaJob {
            call_id,
            payload,
            launch_if_closed: self.launch_if_closed,
            _temp_file: temp_file,
            reply: reply_tx,
        };
        if worker.tx.send(job).is_err() {
            worker.busy.store(false, Ordering::SeqCst);
            worker.poisoned.store(true, Ordering::SeqCst);
            return Err(AdapterError::Unavailable(
                "persistent Photoshop STA worker channel closed".into(),
            ));
        }

        match reply_rx.recv_timeout(self.timeout) {
            Ok(Ok(val)) => {
                if let Some(err_detail) = val.strip_prefix("__JSX_ERROR__:") {
                    Err(AdapterError::ScriptFailed(err_detail.trim().to_string()))
                } else {
                    Ok(val)
                }
            }
            Ok(Err(e)) => Err(e),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Signal message filter to stop retrying and issue CoCancelCall ONLY if this
                // exact call_id is still active (prevents cancelling a subsequent call).
                worker.cancel_flag.store(true, Ordering::SeqCst);
                if let Ok(active) = worker.active_call.lock() {
                    if *active == call_id {
                        let tid = worker.sta_tid.load(Ordering::SeqCst);
                        if tid != 0 {
                            let _ = unsafe { CoCancelCall(tid, 0) };
                        }
                    }
                }
                // Best-effort grace period: if STA still does not unwind, poison it so future
                // calls isolate and spawn a fresh STA instead of piling onto a hung apartment.
                if reply_rx.recv_timeout(CANCEL_GRACE_PERIOD).is_err() {
                    worker.poisoned.store(true, Ordering::SeqCst);
                    if let Ok(mut slot) = WORKER_SLOT.lock() {
                        if slot
                            .as_ref()
                            .map(|w| Arc::ptr_eq(w, &worker))
                            .unwrap_or(false)
                        {
                            *slot = None;
                        }
                    }
                }
                Err(AdapterError::Timeout(self.timeout))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                worker.poisoned.store(true, Ordering::SeqCst);
                Err(AdapterError::Unavailable(
                    "Photoshop COM STA worker disconnected unexpectedly".into(),
                ))
            }
        }
    }
}

/// Diagnostic probe that reports whether the Photoshop ProgID is registered and whether
/// a running object is present in the ROT. It never creates/launches Photoshop.
pub fn probe_photoshop_com() -> Result<String, AdapterError> {
    let _com = ComInit::new_sta()?;
    let clsid = photoshop_clsid()?;
    let active = unsafe {
        let mut active: Option<windows::core::IUnknown> = None;
        GetActiveObject(&clsid, None, &mut active)
            .ok()
            .and_then(|_| active)
            .is_some()
    };
    Ok(format!(
        "{PHOTOSHOP_PROGID}: progid_registered=true active_object={active}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_whitespace_scripts_are_rejected_before_com() {
        let adapter = PhotoshopComAdapter::new();
        for script in ["", "   ", "\n\t"] {
            let err = adapter.run_script(script).unwrap_err();
            assert!(
                matches!(err, AdapterError::InvalidInput(_)),
                "expected InvalidInput for {script:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn oversized_script_is_rejected_before_com() {
        let adapter = PhotoshopComAdapter::new();
        let script = "x".repeat(MAX_SCRIPT_CHARS + 1);
        let err = adapter.run_script(&script).unwrap_err();
        assert!(matches!(err, AdapterError::InvalidInput(_)));
    }

    #[test]
    fn unavailable_photoshop_is_reported_gracefully() {
        let adapter = PhotoshopComAdapter::new();
        if !adapter.is_available() {
            let err = adapter.run_script("1+1").unwrap_err();
            assert!(
                matches!(err, AdapterError::Unavailable(_)),
                "expected Unavailable on hosts without Photoshop, got {err:?}"
            );
        }
    }

    #[test]
    fn probe_never_crashes_and_matches_registration_state() {
        let adapter = PhotoshopComAdapter::new();
        match probe_photoshop_com() {
            Ok(report) => {
                assert!(adapter.is_available());
                assert!(report.contains("progid_registered=true"));
                assert!(report.contains("active_object="));
            }
            Err(AdapterError::Unavailable(_)) => assert!(!adapter.is_available()),
            Err(other) => panic!("unexpected probe error: {other}"),
        }
    }

    #[test]
    fn wrap_photoshop_jsx_sets_dialog_modes_and_suspend_history() {
        let wrapped = wrap_photoshop_jsx("app.activeDocument.name", "win-cu-rs test");
        assert!(wrapped.contains("DialogModes.NO"));
        assert!(wrapped.contains("suspendHistory"));
        assert!(wrapped.contains("win-cu-rs test"));
        assert!(wrapped.contains("finally{app.displayDialogs=__prev;}"));
        assert!(wrapped.contains("__JSX_ERROR__:"));
    }

    #[test]
    fn wrap_photoshop_jsx_file_uses_eval_file_without_double_eval() {
        let wrapped =
            wrap_photoshop_jsx_file(Path::new(r"C:\temp\test_script.jsx"), "win-cu-rs test");
        assert!(wrapped.contains("$.evalFile(new File(\"C:/temp/test_script.jsx\"))"));
        assert!(!wrapped.contains("eval(\""));
        assert!(wrapped.contains("DialogModes.NO"));
        assert!(wrapped.contains("suspendHistory"));
    }

    #[test]
    fn saveas_and_doc_lifecycle_scripts_skip_suspend_history_to_avoid_ps_deadlock() {
        assert!(script_should_skip_suspend_history(
            "doc.saveAs(outFile, new PNGSaveOptions(), true);"
        ));
        assert!(script_should_skip_suspend_history(
            "app.documents.add(800, 600);"
        ));
        assert!(script_should_skip_suspend_history(
            "app.activeDocument.close(SaveOptions.DONOTSAVECHANGES);"
        ));
        assert!(!script_should_skip_suspend_history(
            "app.activeDocument.activeLayer.applyGaussianBlur(4.0);"
        ));
        let unwrapped = wrap_photoshop_jsx_file_with_history(
            Path::new(r"C:\temp\save.jsx"),
            "win-cu-rs action",
            false,
        );
        assert!(unwrapped.contains("DialogModes.NO"));
        assert!(!unwrapped.contains("suspendHistory"));
    }
}
