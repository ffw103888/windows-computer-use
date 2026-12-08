//! CorelDRAW COM automation adapter via late-bound `IDispatch` + ROT `GetActiveObject`.
//!
//! Strictly attaches to an already-running CorelDRAW instance (never cold-launches a hidden
//! empty COM instance), probes both the unversioned `CorelDRAW.Application` ProgID and
//! versioned ProgIDs (`CorelDRAW.Application.30` down to `.17`, covering CorelDRAW 2026
//! `CorelDRAW.Application.27` through X7), runs on an STA thread with hard wall-clock timeout
//! and `CoCancelCall`, and supports safe object-model queries (`version`, `active_document`,
//! `document_count`).

use std::time::Duration;

use windows::Win32::System::Com::IDispatch;

use crate::office::{
    attach_active_dispatch, get_dispatch_property, progid_clsid, run_on_sta_with_timeout,
    variant_to_string,
};
use crate::{AdapterError, AppAdapter};

const CORELDRAW_PROGID: &str = "CorelDRAW.Application";
const MIN_VERSIONED_PROGID: u32 = 17;
const MAX_VERSIONED_PROGID: u32 = 30;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);

/// Ordered candidate ProgIDs: unversioned first, then newest versioned ProgIDs down to X7.
pub(crate) fn candidate_coreldraw_progids() -> Vec<String> {
    let mut out = Vec::with_capacity((MAX_VERSIONED_PROGID - MIN_VERSIONED_PROGID + 2) as usize);
    out.push(CORELDRAW_PROGID.to_string());
    for ver in (MIN_VERSIONED_PROGID..=MAX_VERSIONED_PROGID).rev() {
        out.push(format!("{CORELDRAW_PROGID}.{ver}"));
    }
    out
}

/// Return all CorelDRAW ProgIDs actually registered on this Windows host.
pub fn registered_coreldraw_progids() -> Vec<String> {
    candidate_coreldraw_progids()
        .into_iter()
        .filter(|pid| progid_clsid(pid).is_ok())
        .collect()
}

fn attach_coreldraw_active() -> Result<(String, IDispatch), AdapterError> {
    let registered = registered_coreldraw_progids();
    if registered.is_empty() {
        return Err(AdapterError::Unavailable(format!(
            "CorelDRAW COM ProgID is not registered (probed {CORELDRAW_PROGID} and .{MAX_VERSIONED_PROGID}..=.{MIN_VERSIONED_PROGID})"
        )));
    }

    let mut last_err = String::new();
    for pid in &registered {
        match attach_active_dispatch(pid) {
            Ok(disp) => return Ok((pid.clone(), disp)),
            Err(e) => {
                last_err = e.to_string();
            }
        }
    }

    Err(AdapterError::Unavailable(format!(
        "CorelDRAW is installed (registered ProgIDs: {registered:?}), but no running interactive GUI instance is exposed in Windows ROT ({last_err}). Note: CorelDRAW 2026+ may not register its interactive GUI session in ROT (and CoCreateInstance would spawn a separate invisible empty instance with 0 documents); use UIA/Vision/Rhai tools to drive the visible CorelDRAW window."
    )))
}

#[derive(Debug, Clone, Copy)]
pub struct CorelDrawComAdapter {
    pub timeout: Duration,
}

impl Default for CorelDrawComAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl CorelDrawComAdapter {
    pub fn new() -> Self {
        Self {
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

impl AppAdapter for CorelDrawComAdapter {
    fn name(&self) -> &'static str {
        "coreldraw_com"
    }

    fn is_available(&self) -> bool {
        !registered_coreldraw_progids().is_empty()
    }

    fn run_script(&self, script: &str) -> Result<String, AdapterError> {
        let cmd = script.trim().to_lowercase();
        if cmd.is_empty() {
            return Err(AdapterError::InvalidInput(
                "coreldraw command must not be empty (supported: version, active_document, document_count)".into(),
            ));
        }
        if !matches!(
            cmd.as_str(),
            "version" | "active_document" | "document_count"
        ) {
            return Err(AdapterError::InvalidInput(format!(
                "unsupported coreldraw command {cmd:?}; supported: version, active_document, document_count"
            )));
        }

        run_on_sta_with_timeout("win-cu-cdr-sta", self.timeout, move || {
            let (_progid, app) = attach_coreldraw_active()?;
            let out = match cmd.as_str() {
                "version" => {
                    let v = get_dispatch_property(&app, "Version")?;
                    variant_to_string(&v)?
                }
                "active_document" => {
                    let doc_var = get_dispatch_property(&app, "ActiveDocument")?;
                    let doc: IDispatch = IDispatch::try_from(&doc_var).map_err(|_| {
                        AdapterError::UnexpectedResult("no ActiveDocument open".into())
                    })?;
                    let name_var = get_dispatch_property(&doc, "Name")?;
                    variant_to_string(&name_var)?
                }
                "document_count" => {
                    let docs_var = get_dispatch_property(&app, "Documents")?;
                    let docs: IDispatch = IDispatch::try_from(&docs_var).map_err(|_| {
                        AdapterError::UnexpectedResult("failed to read Documents collection".into())
                    })?;
                    let cnt_var = get_dispatch_property(&docs, "Count")?;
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
    fn coreldraw_adapter_rejects_empty_and_unknown_commands() {
        let cdr = CorelDrawComAdapter::new();
        assert!(matches!(
            cdr.run_script("").unwrap_err(),
            AdapterError::InvalidInput(_)
        ));
        assert!(matches!(
            cdr.run_script("bad_cmd").unwrap_err(),
            AdapterError::InvalidInput(_)
        ));
    }

    #[test]
    fn coreldraw_progid_candidates_include_unversioned_and_v27() {
        let candidates = candidate_coreldraw_progids();
        assert_eq!(
            candidates.first().map(String::as_str),
            Some("CorelDRAW.Application")
        );
        assert!(candidates.iter().any(|p| p == "CorelDRAW.Application.27"));
        assert!(candidates.iter().any(|p| p == "CorelDRAW.Application.26"));
        assert!(candidates.iter().any(|p| p == "CorelDRAW.Application.25"));
    }
}
