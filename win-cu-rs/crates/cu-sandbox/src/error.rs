//! Unified sandbox error types.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum SandboxError {
    #[error("Script execution failed: {0}")]
    Eval(String),

    #[error("CUA API error: {0}")]
    Api(String),

    #[error("Sandbox runtime unavailable: {0}")]
    Unavailable(String),
}

pub type SandboxResult<T> = Result<T, SandboxError>;
