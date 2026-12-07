//! Optional `monty` (pure-Rust Python subset) runtime placeholder behind `feature = "monty"`.

#[cfg(feature = "monty")]
use crate::error::{SandboxError, SandboxResult};
#[cfg(feature = "monty")]
use crate::runtime::{RunCodeResult, ScriptRuntime};

#[cfg(feature = "monty")]
pub struct MontyRuntime;

#[cfg(feature = "monty")]
impl ScriptRuntime for MontyRuntime {
    fn run(&mut self, _code: &str) -> SandboxResult<RunCodeResult> {
        Err(SandboxError::Unavailable(
            "monty integration pending stable crates.io release; use RhaiRuntime".into(),
        ))
    }

    fn reset(&mut self) -> String {
        "monty reset".into()
    }

    fn name(&self) -> &'static str {
        "monty"
    }
}
