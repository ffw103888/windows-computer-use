//! Office (Excel / Word) COM automation adapters via late-bound `IDispatch` + ROT `GetActiveObject`.
//!
//! Strictly attaches to already-running Office instances (never cold-launches Excel/Word),
//! executes on an STA thread with hard wall-clock timeout and `CoCancelCall`, and supports
//! safe read-only / semantic object-model queries (`version`, `active_name`, `count`) without
//! triggering VBA macro security prompts.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use windows::core::{Interface, BSTR, GUID, PCWSTR, VARIANT};
use windows::Win32::System::Com::{
    CLSIDFromProgID, CoCancelCall, CoDisableCallCancellation, CoEnableCallCancellation,
    CoInitializeEx, CoUninitialize, IDispatch, COINIT_APARTMENTTHREADED, DISPATCH_PROPERTYGET,
    DISPPARAMS, EXCEPINFO,
};
use windows::Win32::System::Ole::GetActiveObject;
use windows::Win32::System::Threading::GetCurrentThreadId;

use crate::{AdapterError, AppAdapter};

const LOCALE_USER_DEFAULT: u32 = 0x0400;
const RPC_E_CHANGED_MODE: i32 = 0x80010106u32 as i32;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(crate) fn progid_clsid(progid: &'static str) -> Result<GUID, AdapterError> {
    let w = wide_null(progid);
    unsafe { CLSIDFromProgID(PCWSTR::from_raw(w.as_ptr())) }.map_err(|e| {
        AdapterError::Unavailable(format!(
            "{progid} ProgID is not registered (hr {:#x})",
            e.code().0
        ))
    })
}

pub(crate) fn attach_active_dispatch(progid: &'static str) -> Result<IDispatch, AdapterError> {
    let clsid = progid_clsid(progid)?;
    unsafe {
        let mut active: Option<windows::core::IUnknown> = None;
        GetActiveObject(&clsid, None, &mut active).map_err(|e| {
            AdapterError::Unavailable(format!(
                "no running {progid} instance found in ROT (hr {:#x}); open the app first",
                e.code().0
            ))
        })?;
        let unknown = active.ok_or_else(|| {
            AdapterError::Unavailable(format!("no running {progid} instance found in ROT"))
        })?;
        unknown.cast::<IDispatch>().map_err(|e| AdapterError::Com {
            context: "IUnknown::cast<IDispatch>",
            hr: e.code().0,
        })
    }
}

pub(crate) fn get_dispatch_property(
    obj: &IDispatch,
    prop_name: &str,
) -> Result<VARIANT, AdapterError> {
    let w = wide_null(prop_name);
    let names = [PCWSTR::from_raw(w.as_ptr())];
    let mut dispid = 0i32;
    unsafe {
        obj.GetIDsOfNames(
            &GUID::zeroed(),
            names.as_ptr(),
            1,
            LOCALE_USER_DEFAULT,
            &mut dispid,
        )
        .map_err(|e| AdapterError::Com {
            context: "IDispatch::GetIDsOfNames",
            hr: e.code().0,
        })?;
    }
    let params = DISPPARAMS::default();
    let mut result = VARIANT::new();
    let mut excep = EXCEPINFO::default();
    let mut arg_err = 0u32;
    unsafe {
        obj.Invoke(
            dispid,
            &GUID::zeroed(),
            LOCALE_USER_DEFAULT,
            DISPATCH_PROPERTYGET,
            &params,
            Some(&mut result),
            Some(&mut excep),
            Some(&mut arg_err),
        )
        .map_err(|e| {
            let desc = excep.bstrDescription.to_string();
            if !desc.is_empty() {
                AdapterError::UnexpectedResult(format!("COM property {prop_name} failed: {desc}"))
            } else {
                AdapterError::Com {
                    context: "IDispatch::Invoke(PROPERTYGET)",
                    hr: e.code().0,
                }
            }
        })?;
    }
    Ok(result)
}

pub(crate) fn variant_to_string(v: &VARIANT) -> Result<String, AdapterError> {
    if v.is_empty() {
        return Ok(String::new());
    }
    if let Ok(b) = BSTR::try_from(v) {
        return Ok(b.to_string());
    }
    if let Ok(i) = i32::try_from(v) {
        return Ok(i.to_string());
    }
    if let Ok(f) = f64::try_from(v) {
        return Ok(f.to_string());
    }
    Err(AdapterError::UnexpectedResult(
        "COM property did not return a string or numeric VARIANT".into(),
    ))
}

pub(crate) fn run_on_sta_with_timeout<F>(
    thread_name: &'static str,
    timeout: Duration,
    f: F,
) -> Result<String, AdapterError>
where
    F: FnOnce() -> Result<String, AdapterError> + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    let tid = Arc::new(AtomicU32::new(0));
    let tid_w = Arc::clone(&tid);
    std::thread::Builder::new()
        .name(thread_name.into())
        .spawn(move || {
            tid_w.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
            let uninit = unsafe {
                let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                if hr.is_ok() {
                    true
                } else if hr.0 == RPC_E_CHANGED_MODE {
                    false
                } else {
                    let _ = tx.send(Err(AdapterError::Com {
                        context: "CoInitializeEx(STA)",
                        hr: hr.0,
                    }));
                    return;
                }
            };
            let cancel_enabled = unsafe { CoEnableCallCancellation(None) }.is_ok();
            let res = f();
            if cancel_enabled {
                let _ = unsafe { CoDisableCallCancellation(None) };
            }
            if uninit {
                unsafe { CoUninitialize() };
            }
            let _ = tx.send(res);
        })
        .map_err(|e| AdapterError::Unavailable(format!("failed to spawn {thread_name}: {e}")))?;

    match rx.recv_timeout(timeout) {
        Ok(res) => res,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            let t = tid.load(Ordering::SeqCst);
            if t != 0 {
                let _ = unsafe { CoCancelCall(t, 0) };
            }
            Err(AdapterError::Timeout(timeout))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(AdapterError::Unavailable(format!(
            "{thread_name} disconnected"
        ))),
    }
}

#[derive(Debug, Clone, Copy)]
pub enum OfficeApp {
    Excel,
    Word,
}

impl OfficeApp {
    pub fn progid(self) -> &'static str {
        match self {
            OfficeApp::Excel => "Excel.Application",
            OfficeApp::Word => "Word.Application",
        }
    }

    fn adapter_name(self) -> &'static str {
        match self {
            OfficeApp::Excel => "excel_com",
            OfficeApp::Word => "word_com",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct OfficeComAdapter {
    pub app: OfficeApp,
    pub timeout: Duration,
}

impl OfficeComAdapter {
    pub fn excel() -> Self {
        Self {
            app: OfficeApp::Excel,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    pub fn word() -> Self {
        Self {
            app: OfficeApp::Word,
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

impl AppAdapter for OfficeComAdapter {
    fn name(&self) -> &'static str {
        self.app.adapter_name()
    }

    fn is_available(&self) -> bool {
        progid_clsid(self.app.progid()).is_ok()
    }

    fn run_script(&self, script: &str) -> Result<String, AdapterError> {
        let cmd = script.trim().to_lowercase();
        if cmd.is_empty() {
            return Err(AdapterError::InvalidInput(
                "office command must not be empty (supported: version, active_name, count)".into(),
            ));
        }
        if !matches!(cmd.as_str(), "version" | "active_name" | "count") {
            return Err(AdapterError::InvalidInput(format!(
                "unsupported office command {cmd:?}; supported: version, active_name, count"
            )));
        }
        let app_kind = self.app;
        run_on_sta_with_timeout("win-cu-office-sta", self.timeout, move || {
            let app = attach_active_dispatch(app_kind.progid())?;
            let out = match cmd.as_str() {
                "version" => {
                    let v = get_dispatch_property(&app, "Version")?;
                    variant_to_string(&v)?
                }
                "active_name" => {
                    let prop = match app_kind {
                        OfficeApp::Excel => "ActiveWorkbook",
                        OfficeApp::Word => "ActiveDocument",
                    };
                    let doc_var = get_dispatch_property(&app, prop)?;
                    let doc: IDispatch = IDispatch::try_from(&doc_var)
                        .map_err(|_| AdapterError::UnexpectedResult(format!("no {prop} open")))?;
                    let name_var = get_dispatch_property(&doc, "Name")?;
                    variant_to_string(&name_var)?
                }
                "count" => {
                    let prop = match app_kind {
                        OfficeApp::Excel => "Workbooks",
                        OfficeApp::Word => "Documents",
                    };
                    let col_var = get_dispatch_property(&app, prop)?;
                    let col: IDispatch = IDispatch::try_from(&col_var).map_err(|_| {
                        AdapterError::UnexpectedResult(format!("failed to read {prop} collection"))
                    })?;
                    let cnt_var = get_dispatch_property(&col, "Count")?;
                    variant_to_string(&cnt_var)?
                }
                _ => unreachable!(),
            };
            drop(app);
            Ok(out)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn office_adapter_rejects_empty_and_unknown_commands() {
        let excel = OfficeComAdapter::excel();
        assert!(matches!(
            excel.run_script("  ").unwrap_err(),
            AdapterError::InvalidInput(_)
        ));
        assert!(matches!(
            excel.run_script("delete_everything").unwrap_err(),
            AdapterError::InvalidInput(_)
        ));
    }
}
