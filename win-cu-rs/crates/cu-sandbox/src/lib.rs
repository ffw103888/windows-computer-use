//! `cu-sandbox`: Persistent scripting runtime (`desktop_run_code`) decoupled via `CuaApi` & `ScriptRuntime`.

pub mod api;
pub mod error;
pub mod monty_rt;
pub mod rhai_rt;
pub mod runtime;

pub use api::{ActionOptions, ActionReport, CuaApi, Observation, PixelDiffSummary, WindowSummary};
pub use error::{SandboxError, SandboxResult};
pub use rhai_rt::RhaiRuntime;
pub use runtime::{RunCodeResult, ScriptRuntime, API_REFERENCE_DOC};
