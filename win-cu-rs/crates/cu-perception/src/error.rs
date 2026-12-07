//! Unified error types for `cu-perception`.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum PerceptionError {
    #[error(transparent)]
    Core(#[from] cu_core::CuError),

    #[error("UIA error ({context}): {detail}")]
    Uia {
        context: &'static str,
        detail: String,
    },

    #[error("OCR unavailable: {0}")]
    OcrUnavailable(String),

    #[error("OCR failed: {0}")]
    OcrFailed(String),

    #[error("Image error: {0}")]
    Image(#[from] image::ImageError),

    #[error("Invalid argument: {0}")]
    InvalidArg(String),
}

pub type PerceptionResult<T> = Result<T, PerceptionError>;
