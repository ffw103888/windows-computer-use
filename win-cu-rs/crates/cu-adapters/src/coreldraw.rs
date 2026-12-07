//! CorelDRAW COM automation adapter via late-bound `IDispatch` + ROT `GetActiveObject`.
//!
//! Strictly attaches to an already-running `CorelDRAW.Application` instance (never cold-launches
//! CorelDRAW), runs on an STA thread with hard wall-clock timeout and `CoCancelCall`, and supports
//! safe object-model queries (`version`, `active_document`, `document_count`).

use std::time::Duration;

use windows::Win32::System::Com::IDispatch;

use crate::office::{
    attach_active_dispatch, get_dispatch_property, progid_clsid, run_on_sta_with_timeout,
    variant_to_string,
};
use crate::{AdapterError, AppAdapter};

const CORELDRAW_PROGID: &str = "CorelDRAW.Application";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);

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
        progid_clsid(CORELDRAW_PROGID).is_ok()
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
            let app = attach_active_dispatch(CORELDRAW_PROGID)?;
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
}
