//! `cu-engine`: Central `DesktopEngine` orchestrating `cu-core` and `cu-perception`.

pub mod artifact;
pub mod benchmark;
pub mod capability;
pub mod engine;
pub mod flight_recorder;
pub mod layout_memory;
pub mod txn;

pub use artifact::{
    sanitize_spreadsheet_cell, validate_slide_layout, ArtifactKind, ArtifactManifest,
    ArtifactPipeline, SlideBox, SlideLayoutSpec, SlideQaIssue, SlideQaKind,
};
pub use benchmark::{
    BenchmarkHarness, FixtureSpec, PerfMetricRecord, SloGateThresholds, SuiteKind, SuiteReport,
};
pub use capability::{
    AppProfile, CapabilityDescriptor, CapabilityKind, CapabilityRouter, CommunicationCommitPolicy,
    CommunicationDraft, CommunicationGuard, DraftLifecycleState, OpRisk, RouteDecision,
    SceneChange, SceneControlNode, SceneGraphSnapshot, SceneWindowNode, SemanticOperationKind,
    VisualBudgetMode,
};
pub use engine::{parse_hotkey, set_image_from_png_file, DesktopEngine};
pub use flight_recorder::{
    redact_bgra_in_place, strip_sensitive_tokens, FlightRecorder, TraceMode,
};
pub use layout_memory::{AnchorEdge, LayoutEntry, LayoutMemory};
pub use txn::{ActionTxnSupervisor, ChannelExecResult, RetryPolicy, TxnOutcome, TxnRequest};
