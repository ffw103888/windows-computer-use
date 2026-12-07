//! Photoshop COM automation adapter using `IDispatch::Invoke("DoJavaScript")`.
//!
//! This is intentionally a small proof-of-concept semantic adapter: it validates input,
//! resolves `Photoshop.Application`, attaches to the running object when present, and
//! otherwise creates the local COM server. No Win32 input is sent.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::Duration;

use windows::core::{Interface, BSTR, GUID, PCWSTR, VARIANT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch, CLSCTX_LOCAL_SERVER,
    COINIT_APARTMENTTHREADED, DISPATCH_METHOD, DISPPARAMS, EXCEPINFO,
};
use windows::Win32::System::Ole::GetActiveObject;

use crate::{AdapterError, AppAdapter};

const PHOTOSHOP_PROGID: &str = "Photoshop.Application";
const LOCALE_USER_DEFAULT: u32 = 0x0400;
const RPC_E_CHANGED_MODE: i32 = 0x80010106u32 as i32;
const DISP_E_EXCEPTION: i32 = 0x80020009u32 as i32;
const MAX_SCRIPT_CHARS: usize = 1_048_576;
const DEFAULT_COM_TIMEOUT: Duration = Duration::from_secs(15);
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

/// Wrap a temp `.jsx` file path using ExtendScript `$.evalFile(new File(...))` so user code
/// is never double-escaped through nested `eval(...)`, while still enforcing `DialogModes.NO`,
/// `suspendHistory` (when a document is open), and structured `try/catch` error reporting.
pub fn wrap_photoshop_jsx_file(script_path: &Path, history_name: &str) -> String {
    let normalized = script_path.to_string_lossy().replace('\\', "/");
    let escaped_path = normalized.replace('"', "\\\"");
    let escaped_name = history_name
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\r', "")
        .replace('\n', " ");
    format!(
        "(function(){{var __prev=app.displayDialogs;app.displayDialogs=DialogModes.NO;var __res=\"\";try{{var __run=function(){{try{{var __v=$.evalFile(new File(\"{escaped_path}\"));__res=(__v===undefined||__v===null)?\"\":String(__v);}}catch(__e){{__res=\"__JSX_ERROR__:\"+String(__e)+\" (line \"+(__e.line||0)+\")\";}}}};if(app.documents.length>0){{app.activeDocument.suspendHistory(\"{escaped_name}\",\"__run()\");}}else{{__run();}}return __res;}}finally{{app.displayDialogs=__prev;}}}})();"
    )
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

/// Attach to a running Photoshop COM server when possible, otherwise create it.
///
/// The caller must keep COM initialized on this thread while the returned object is used.
fn connect_photoshop_dispatch() -> Result<IDispatch, AdapterError> {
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
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

struct StaJob {
    payload: String,
    _temp_file: Option<TempScriptFile>,
    reply: mpsc::Sender<Result<String, AdapterError>>,
}

struct BusyGuard(Arc<AtomicBool>);
impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

struct PsStaWorker {
    tx: mpsc::SyncSender<StaJob>,
    busy: Arc<AtomicBool>,
}

fn sta_worker() -> Result<&'static PsStaWorker, AdapterError> {
    static WORKER: OnceLock<Result<PsStaWorker, String>> = OnceLock::new();
    let res = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<StaJob>(1);
        let busy = Arc::new(AtomicBool::new(false));
        let busy_worker = Arc::clone(&busy);
        std::thread::Builder::new()
            .name("win-cu-ps-sta".into())
            .spawn(move || {
                // Keep a single STA thread for the lifetime of the process.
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
                            busy_worker.store(false, Ordering::SeqCst);
                        }
                        return;
                    }
                };
                for job in rx {
                    let _guard = BusyGuard(Arc::clone(&busy_worker));
                    let outcome = (|| -> Result<String, AdapterError> {
                        let app = connect_photoshop_dispatch()?;
                        let out = invoke_do_javascript(&app, &job.payload);
                        // Ensure COM interface drops before any future CoUninitialize.
                        drop(app);
                        out
                    })();
                    let _ = job.reply.send(outcome);
                    // _temp_file and _guard drop right after COM call finishes.
                }
            })
            .map_err(|e| format!("failed to spawn persistent PS STA thread: {e}"))?;
        Ok(PsStaWorker { tx, busy })
    });
    res.as_ref()
        .map_err(|msg| AdapterError::Unavailable(msg.clone()))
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

        let worker = sta_worker()?;
        if worker
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(AdapterError::Busy(
                "a previous Photoshop COM call is still in flight on the STA worker; refusing concurrent/duplicate execution until it finishes".into(),
            ));
        }

        let (payload, temp_file) = if self.wrap_history {
            let tf = match TempScriptFile::create(script) {
                Ok(t) => t,
                Err(e) => {
                    worker.busy.store(false, Ordering::SeqCst);
                    return Err(e);
                }
            };
            let p = wrap_photoshop_jsx_file(&tf.path, "win-cu-rs action");
            (p, Some(tf))
        } else {
            (script.to_string(), None)
        };

        let (reply_tx, reply_rx) = mpsc::channel();
        let job = StaJob {
            payload,
            _temp_file: temp_file,
            reply: reply_tx,
        };
        if worker.tx.send(job).is_err() {
            worker.busy.store(false, Ordering::SeqCst);
            return Err(AdapterError::Unavailable(
                "persistent Photoshop STA worker channel closed".into(),
            ));
        }

        match reply_rx.recv_timeout(self.timeout) {
            Ok(res) => res,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(AdapterError::Timeout(self.timeout)),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(AdapterError::Unavailable(
                "Photoshop COM STA worker disconnected unexpectedly".into(),
            )),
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
}
