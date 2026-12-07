//! Photoshop COM automation adapter using `IDispatch::Invoke("DoJavaScript")`.
//!
//! This is intentionally a small proof-of-concept semantic adapter: it validates input,
//! resolves `Photoshop.Application`, attaches to the running object when present, and
//! otherwise creates the local COM server. No Win32 input is sent.

use std::sync::mpsc;
use std::time::Duration;

use windows::core::{Interface, BSTR, GUID, PCWSTR, VARIANT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch, CLSCTX_LOCAL_SERVER,
    COINIT_APARTMENTTHREADED, DISPATCH_METHOD, DISPPARAMS,
};
use windows::Win32::System::Ole::GetActiveObject;

use crate::{AdapterError, AppAdapter};

const PHOTOSHOP_PROGID: &str = "Photoshop.Application";
const LOCALE_USER_DEFAULT: u32 = 0x0400;
const RPC_E_CHANGED_MODE: i32 = 0x80010106u32 as i32;
const MAX_SCRIPT_CHARS: usize = 1_048_576;
const DEFAULT_COM_TIMEOUT: Duration = Duration::from_secs(15);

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

/// Wrap user JSX so Photoshop suppresses blocking dialogs (`DialogModes.NO`) and groups
/// document mutations into a single undo entry via `suspendHistory`.
pub fn wrap_photoshop_jsx(script: &str, history_name: &str) -> String {
    let escaped_name = history_name.replace('\\', "\\\\").replace('"', "\\\"");
    let escaped_script = script
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\r', "\\r")
        .replace('\n', "\\n");
    format!(
        "(function(){{var __prev=app.displayDialogs;app.displayDialogs=DialogModes.NO;var __res=\"\";try{{var __run=function(){{__res=String(eval(\"{escaped_script}\"));}};if(app.documents.length>0){{app.activeDocument.suspendHistory(\"{escaped_name}\",\"__run()\");}}else{{__run();}}return __res;}}finally{{app.displayDialogs=__prev;}}}})();"
    )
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
    let mut arg_error = 0u32;
    unsafe {
        app.Invoke(
            dispid,
            &GUID::zeroed(),
            LOCALE_USER_DEFAULT,
            DISPATCH_METHOD,
            &params,
            Some(&mut result),
            None,
            Some(&mut arg_error),
        )
        .map_err(|e| com_error("IDispatch::Invoke(DoJavaScript)", e))?;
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

impl AppAdapter for PhotoshopComAdapter {
    fn name(&self) -> &'static str {
        "photoshop_com"
    }

    fn is_available(&self) -> bool {
        photoshop_clsid().is_ok()
    }

    fn run_script(&self, script: &str) -> Result<String, AdapterError> {
        validate_script(script)?;
        let payload = if self.wrap_history {
            wrap_photoshop_jsx(script, "win-cu-rs action")
        } else {
            script.to_string()
        };
        let timeout = self.timeout;
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("win-cu-ps-sta".into())
            .spawn(move || {
                let res = (|| -> Result<String, AdapterError> {
                    let _com = ComInit::new_sta()?;
                    let app = connect_photoshop_dispatch()?;
                    invoke_do_javascript(&app, &payload)
                })();
                let _ = tx.send(res);
            })
            .map_err(|e| {
                AdapterError::Unavailable(format!("failed to spawn PS STA thread: {e}"))
            })?;

        match rx.recv_timeout(timeout) {
            Ok(res) => res,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(AdapterError::Timeout(timeout)),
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
    }
}
