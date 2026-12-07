//! `cu-core`: P0 Windows desktop automation primitives for `win-cu-rs`.
//!
//! Includes:
//! - Four-space coordinate geometry (`geometry`)
//! - Per-Monitor DPI Aware V2 (`dpi`)
//! - DWM window governance, strict focus, zero-OCR modal detection, UIPI elevation checks (`window`)
//! - Deterministic RAII `InputGuard` + `KeyHold` anti-stuck-key driver (`input`)
//! - DXGI Desktop Duplication -> WGC -> GDI capture chain (`capture`)
//! - Physical kill-switch guardrails (`safety`)

pub mod audit;
pub mod capture;
pub mod dialog;
pub mod dpi;
pub mod error;
pub mod events;
pub mod fault_inject;
pub mod geometry;
pub mod hud;
pub mod ime;
pub mod input;
pub mod journal;
pub mod recorder;
pub mod safety;
pub mod window;

pub use audit::{AuditEntry, AuditLog};
pub use capture::{CaptureBackend, CaptureChain, RawFrame};
pub use error::{CuError, CuResult};
pub use events::{DesktopEvent, WinEventMonitor};
pub use geometry::{CoordContext, NormPoint, Point, Rect, Space};
pub use hud::HudOverlay;
pub use input::{ClipboardSnapshot, HeldKey, InputGuard, KeyHold};
pub use journal::{
    Channel, CoordBasis, Evidence, EvidenceSource, Generation, JournalError, JournalRecord,
    OutcomeKind, RecordHealth, Trust, WalJournal,
};
pub use window::{WindowInfo, WindowManager};
