//! Unified error types for `cu-core`.

use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CuError {
    #[error("Win32 call failed: {api} (code {code:#x})")]
    Win32 { api: &'static str, code: u32 },

    #[error("COM call failed: {context} (hr {hr:#x})")]
    Com { context: &'static str, hr: i32 },

    #[error("Capture failed: {0}")]
    Capture(String),

    #[error("No capture backend available")]
    NoCaptureBackend,

    #[error("Window not found: {0}")]
    WindowNotFound(String),

    #[error("Window is covered by another window: {0}")]
    WindowCovered(String),

    #[error("Target window requires elevation (ADMIN_UIPI_BLOCKED): {0}")]
    AdminUipiBlocked(String),

    #[error("Emergency stop triggered: {0}")]
    EmergencyStop(String),

    #[error("Input guard poisoned: a held key could not be released")]
    GuardPoisoned,

    #[error("Invalid coordinate space conversion: {0}")]
    Geometry(String),

    #[error("Invalid input: {0}")]
    InvalidInput(String),

    #[error("Operation timed out after {0:?}")]
    Timeout(Duration),

    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type CuResult<T> = Result<T, CuError>;

/// Construct a `CuError::Win32` from `GetLastError()`.
pub(crate) fn win32_err(api: &'static str) -> CuError {
    CuError::Win32 {
        api,
        code: unsafe { windows::Win32::Foundation::GetLastError().0 },
    }
}

/// Convert a `windows_core::Error` into `CuError::Com`.
pub(crate) fn com_err(context: &'static str, err: windows_core::Error) -> CuError {
    CuError::Com {
        context,
        hr: err.code().0,
    }
}
