//! `cu-engine`: Central `DesktopEngine` orchestrating `cu-core` and `cu-perception`.

pub mod benchmark;
pub mod engine;
pub mod flight_recorder;
pub mod layout_memory;
pub mod txn;

pub use benchmark::{
    BenchmarkHarness, FixtureSpec, PerfMetricRecord, SloGateThresholds, SuiteKind, SuiteReport,
};
pub use engine::{parse_hotkey, set_image_from_png_file, DesktopEngine};
pub use flight_recorder::{
    redact_bgra_in_place, strip_sensitive_tokens, FlightRecorder, TraceMode,
};
pub use layout_memory::{AnchorEdge, LayoutEntry, LayoutMemory};
pub use txn::{ActionTxnSupervisor, ChannelExecResult, RetryPolicy, TxnOutcome, TxnRequest};
