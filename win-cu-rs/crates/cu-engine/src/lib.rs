//! `cu-engine`: Central `DesktopEngine` orchestrating `cu-core` and `cu-perception`.

pub mod artifact;
pub mod benchmark;
pub mod capability;
pub mod content;
pub mod design;
pub mod engine;
pub mod flight_recorder;
pub mod layout_memory;
pub mod txn;
pub mod video;
pub mod workflow;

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
pub use content::{
    default_approval_requirement, guard_publish_commit, map_package_to_platform_draft,
    verify_uploads_ready_for_draft, ApprovalRequirement, CommitButtonProbe, CommitClass,
    ContentPackage, ContentPlatform, GroundedTarget, GroundingSource, PlatformDraft, UploadReceipt,
    UploadState,
};
pub use design::{
    audit_alignment_and_spacing, ciede2000_delta_e, count_alpha_fringe_pixels, sanitize_svg_markup,
    verify_canvas_anchors, AnchorVerificationReport, CanvasAnchor, CanvasAnchorKind,
    CanvasTransform, ClipboardOffer, DesignCheckKind, DesignQaIssue, ImagePyramidTier,
    LayoutNodeBox, PointF, SvgSanitizeReport,
};
pub use engine::{parse_hotkey, set_image_from_png_file, DesktopEngine};
pub use flight_recorder::{
    redact_bgra_in_place, strip_sensitive_tokens, FlightRecorder, TraceMode,
};
pub use layout_memory::{AnchorEdge, LayoutEntry, LayoutMemory};
pub use txn::{ActionTxnSupervisor, ChannelExecResult, RetryPolicy, TxnOutcome, TxnRequest};
pub use video::{
    check_project_write_allowed, evaluate_render_liveness, format_cmx3600_edl, format_srt,
    verify_playhead_readback, verify_render_output, write_open_video_artifact, EdlEvent,
    LongTaskState, RationalTime, RenderLivenessSignals, RenderLivenessVerdict,
    RenderOutputVerification, SubtitleCue, TimelineIdentity, TimelineViewport,
};
pub use workflow::{
    acquire_write_lease, handle_display_or_rdp_transition, plan_workflow_resume,
    trigger_human_handoff, ColorContext, ColorSpaceKind, ControlOwnership, DisplayEnvState,
    DisplayRecoveryPlan, HandoffDirective, HandoffTrigger, ResumeDecision, ResumePolicy,
    SessionLease, WorkflowCheckpoint,
};
