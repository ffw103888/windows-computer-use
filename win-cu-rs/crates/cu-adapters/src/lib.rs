//! Application semantic adapters for `win-cu-rs`.
//!
//! Adapters expose application-native scripting/object-model capabilities that are
//! semantically richer and safer than pixel-level input automation. v0.2 ships a
//! Photoshop COM `DoJavaScript` proof-of-concept adapter.

pub mod browser_bridge;
pub mod coreldraw;
pub mod office;
pub mod photoshop;
pub mod worker;

use thiserror::Error;

pub use browser_bridge::{
    check_browser_cmd_policy, css_box_to_screen_rect_restricted, read_nm_browser_message,
    validate_cdp_method_allowed, validate_nm_origin, write_nm_host_message, BridgeCallOutcome,
    BridgeState, BridgeWireRequest, BridgeWireResponse, BrowserBridgeCoordinator, BrowserCmd,
    CssBox, NativeOverlayReason, NmFrameError, NodeRef, ViewportMetrics,
    NM_MAX_HOST_TO_BROWSER_BYTES,
};
pub use coreldraw::CorelDrawComAdapter;
pub use office::{OfficeApp, OfficeComAdapter};
pub use photoshop::{probe_photoshop_com, PhotoshopComAdapter};
pub use worker::{
    check_process_integrity_match, run_com_worker_loop, ComApp, ComWorkerClient, ComWorkerManager,
    WorkerCallOutcome, WorkerCircuitBreaker, WorkerEvent, WorkerRequest,
};

/// Errors produced by application semantic adapters.
#[derive(Debug, Error)]
pub enum AdapterError {
    /// The target application or its automation interface is not installed/runnable.
    #[error("adapter unavailable: {0}")]
    Unavailable(String),

    /// The caller supplied an invalid script or adapter input.
    #[error("invalid adapter input: {0}")]
    InvalidInput(String),

    /// A COM/OLE call failed with the given HRESULT.
    #[error("COM call failed: {context} (hr {hr:#x})")]
    Com { context: &'static str, hr: i32 },

    /// The automation call succeeded but returned a type the adapter did not expect.
    #[error("unexpected automation result: {0}")]
    UnexpectedResult(String),

    /// The out-of-process COM automation call exceeded its hard wall-clock timeout
    /// (for example when Photoshop displays an unexpected modal dialog).
    #[error("adapter call timed out after {0:?}")]
    Timeout(std::time::Duration),

    /// A previous out-of-process COM call is still in flight on the persistent STA worker
    /// (for example after a timeout). New calls are rejected to prevent duplicate execution.
    #[error("adapter busy: {0}")]
    Busy(String),

    /// The application received the script and threw an in-script runtime or syntax exception
    /// (e.g. ExtendScript `__JSX_ERROR__:...`).
    #[error("script execution failed: {0}")]
    ScriptFailed(String),
}

/// Common interface implemented by application-specific semantic adapters.
pub trait AppAdapter {
    /// Stable machine-readable adapter name (for example `photoshop_com`).
    fn name(&self) -> &'static str;

    /// Fast availability probe. This must not mutate the desktop or send input.
    fn is_available(&self) -> bool;

    /// Execute an application-native script and return its string result.
    fn run_script(&self, script: &str) -> Result<String, AdapterError>;
}
