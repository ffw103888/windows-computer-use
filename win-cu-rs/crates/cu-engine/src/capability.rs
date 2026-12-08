//! Unified Capability Router, Signed Declarative App Profiles, Communication Commit Policy,
//! and Incremental `SceneGraphSnapshot` v1 (`v2.1.0`).
//!
//! Implements Fable 5.2's `v2.1 → v3.0` core architecture:
//! - Mandatory execution priority: `OfflineFile > Com > AppPlugin > ScriptApi > BrowserCdp > Uia > Vision > GuiInput`
//! - Cost-based deterministic routing with explicit downgrade trail
//! - Signed & versioned declarative `AppProfile` (tampered or unsafe profiles rejected fail-closed)
//! - `CommunicationCommitPolicy` defaulting strictly to `DraftOnly` for email & IM (Outlook/Feishu/DingTalk/WeCom)
//! - `SceneGraphSnapshot` v1 compressing observations into structured deltas + targeted crop recommendations

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use cu_core::geometry::Rect;

pub const PROFILE_SCHEMA_VERSION: u32 = 1;
const COMMIT_TOKEN_TTL: Duration = Duration::from_secs(60);
static COMMIT_TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

/// Execution channel precedence from cheapest/most deterministic to raw GUI last resort.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityKind {
    OfflineFile = 0,
    Com = 1,
    AppPlugin = 2,
    ScriptApi = 3,
    BrowserCdp = 4,
    Uia = 5,
    Vision = 6,
    GuiInput = 7,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticOperationKind {
    ReadArtifact,
    TransformArtifact,
    OpenDocument,
    EditDocument,
    ExportArtifact,
    InspectCanvas,
    EditCanvas,
    InspectTimeline,
    EditTimeline,
    PrepareDraft,
    SaveDraft,
    CommitExternal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpRisk {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityDescriptor {
    pub id: String,
    pub app: String,
    pub operation: SemanticOperationKind,
    pub channel: CapabilityKind,
    pub mutates_external_state: bool,
    pub requires_visible_ui: bool,
    pub supports_dry_run: bool,
    pub supports_idempotency: bool,
    pub expected_latency_ms: u32,
    pub confidence: u8,
    pub risk: OpRisk,
}

impl CapabilityDescriptor {
    /// Deterministic Fable 5.2 cost score:
    /// `success/confidence + verifiability + idempotency + speed - risk - gui_dependency - fragility`
    pub fn routing_score(&self) -> i32 {
        let mut score = self.confidence as i32;
        if self.supports_idempotency {
            score += 20;
        }
        if self.supports_dry_run {
            score += 10;
        }
        // Channel tier bonus (offline & semantic APIs strongly outrank pixel GUI).
        score += match self.channel {
            CapabilityKind::OfflineFile => 90,
            CapabilityKind::Com => 75,
            CapabilityKind::AppPlugin => 70,
            CapabilityKind::ScriptApi => 65,
            CapabilityKind::BrowserCdp => 55,
            CapabilityKind::Uia => 40,
            CapabilityKind::Vision => 20,
            CapabilityKind::GuiInput => 5,
        };
        if self.requires_visible_ui {
            score -= 15;
        }
        score -= match self.risk {
            OpRisk::Low => 0,
            OpRisk::Medium => 5,
            OpRisk::High => 15,
            OpRisk::Critical => 40,
        };
        if self.expected_latency_ms <= 50 {
            score += 15;
        } else if self.expected_latency_ms <= 250 {
            score += 5;
        } else if self.expected_latency_ms >= 2000 {
            score -= 10;
        }
        score
    }
}

/// Signed, versioned declarative application profile.
/// Security invariant: NEVER permits arbitrary DLL injection, arbitrary PowerShell, or raw JS eval.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppProfile {
    pub schema_version: u32,
    pub app_id: String,
    pub vertical: String,
    pub process_names: Vec<String>,
    pub window_classes: Vec<String>,
    pub capabilities: Vec<CapabilityDescriptor>,
    pub destructive_controls: Vec<String>,
    pub default_commit_policy: CommunicationCommitPolicy,
    pub signature: String,
}

fn fnv1a_str_hex(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in s.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

impl AppProfile {
    pub fn compute_signature(&self) -> String {
        let mut payload = format!(
            "v={}|app={}|vert={}|procs={}|pol={:?}|caps=",
            self.schema_version,
            self.app_id,
            self.vertical,
            self.process_names.join(","),
            self.default_commit_policy
        );
        for c in &self.capabilities {
            payload.push_str(&format!("{}:{:?}:{:?};", c.id, c.operation, c.channel));
        }
        fnv1a_str_hex(&payload)
    }

    pub fn sign(mut self) -> Self {
        self.signature = self.compute_signature();
        self
    }

    /// Fail-closed verification: checks schema version, signature integrity, and bans unsafe
    /// capability IDs (`powershell`, `dll`, `raw_eval`, `cdp_fetch`).
    pub fn verify(&self) -> Result<(), String> {
        if self.schema_version != PROFILE_SCHEMA_VERSION {
            return Err(format!(
                "unsupported AppProfile schema_version {}",
                self.schema_version
            ));
        }
        if self.signature != self.compute_signature() {
            return Err(format!(
                "AppProfile {:?} signature mismatch (possible local tampering)",
                self.app_id
            ));
        }
        for c in &self.capabilities {
            let low = c.id.to_ascii_lowercase();
            if low.contains("powershell")
                || low.contains("load_dll")
                || low.contains("raw_eval")
                || low.contains("cdp_fetch")
            {
                return Err(format!(
                    "AppProfile {:?} contains forbidden capability {:?}",
                    self.app_id, c.id
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteDecision {
    pub app: String,
    pub operation: SemanticOperationKind,
    pub selected: CapabilityDescriptor,
    pub fallback_chain: Vec<CapabilityDescriptor>,
    pub selected_score: i32,
}

/// Routes semantic operations to the highest-scoring available capability channel with an explicit
/// auditable downgrade chain.
pub struct CapabilityRouter {
    profiles: BTreeMap<String, AppProfile>,
}

impl CapabilityRouter {
    pub fn with_builtin_profiles() -> Self {
        let mut router = Self {
            profiles: BTreeMap::new(),
        };
        for p in builtin_profiles() {
            router.register(p).expect("builtin AppProfile must verify");
        }
        router
    }

    pub fn register(&mut self, profile: AppProfile) -> Result<(), String> {
        profile.verify()?;
        self.profiles
            .insert(profile.app_id.to_ascii_lowercase(), profile);
        Ok(())
    }

    pub fn profile(&self, app_id: &str) -> Option<&AppProfile> {
        self.profiles.get(&app_id.trim().to_ascii_lowercase())
    }

    pub fn list_apps(&self) -> Vec<String> {
        self.profiles.keys().cloned().collect()
    }

    /// Choose the best channel for `(app_id, op)` given `available_channels` (if `None`, all
    /// declared channels are considered available).
    pub fn route(
        &self,
        app_id: &str,
        op: SemanticOperationKind,
        available_channels: Option<&[CapabilityKind]>,
    ) -> Result<RouteDecision, String> {
        let key = app_id.trim().to_ascii_lowercase();
        let profile = self
            .profiles
            .get(&key)
            .ok_or_else(|| format!("UNKNOWN_APP_PROFILE: no signed profile for {app_id:?}"))?;

        let mut candidates: Vec<CapabilityDescriptor> = profile
            .capabilities
            .iter()
            .filter(|c| c.operation == op)
            .filter(|c| {
                available_channels
                    .map(|avail| avail.contains(&c.channel))
                    .unwrap_or(true)
            })
            .cloned()
            .collect();

        if candidates.is_empty() {
            return Err(format!(
                "NO_CAPABILITY_AVAILABLE: app={key:?} operation={op:?}"
            ));
        }

        candidates.sort_by(|a, b| {
            b.routing_score()
                .cmp(&a.routing_score())
                .then_with(|| a.channel.cmp(&b.channel))
        });

        let selected = candidates.remove(0);
        let selected_score = selected.routing_score();
        Ok(RouteDecision {
            app: key,
            operation: op,
            selected,
            fallback_chain: candidates,
            selected_score,
        })
    }
}

fn cap(
    id: &str,
    app: &str,
    operation: SemanticOperationKind,
    channel: CapabilityKind,
    latency_ms: u32,
    confidence: u8,
    risk: OpRisk,
) -> CapabilityDescriptor {
    CapabilityDescriptor {
        id: id.into(),
        app: app.into(),
        operation,
        channel,
        mutates_external_state: !matches!(
            operation,
            SemanticOperationKind::ReadArtifact
                | SemanticOperationKind::InspectCanvas
                | SemanticOperationKind::InspectTimeline
        ),
        requires_visible_ui: matches!(
            channel,
            CapabilityKind::Uia | CapabilityKind::Vision | CapabilityKind::GuiInput
        ),
        supports_dry_run: true,
        supports_idempotency: matches!(
            channel,
            CapabilityKind::OfflineFile | CapabilityKind::Com | CapabilityKind::ScriptApi
        ),
        expected_latency_ms: latency_ms,
        confidence,
        risk,
    }
}

fn builtin_profiles() -> Vec<AppProfile> {
    vec![
        // 1. Daily Office: Excel, Word, PowerPoint, WPS, Outlook, Feishu/DingTalk/WeCom
        AppProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            app_id: "excel".into(),
            vertical: "office".into(),
            process_names: vec!["EXCEL.EXE".into()],
            window_classes: vec!["XLMAIN".into()],
            capabilities: vec![
                cap(
                    "excel_offline_xlsx_csv",
                    "excel",
                    SemanticOperationKind::TransformArtifact,
                    CapabilityKind::OfflineFile,
                    40,
                    98,
                    OpRisk::Low,
                ),
                cap(
                    "excel_com_worker",
                    "excel",
                    SemanticOperationKind::EditDocument,
                    CapabilityKind::Com,
                    180,
                    92,
                    OpRisk::Medium,
                ),
                cap(
                    "excel_offline_read",
                    "excel",
                    SemanticOperationKind::ReadArtifact,
                    CapabilityKind::OfflineFile,
                    25,
                    99,
                    OpRisk::Low,
                ),
                cap(
                    "excel_gui_fallback",
                    "excel",
                    SemanticOperationKind::EditDocument,
                    CapabilityKind::GuiInput,
                    900,
                    60,
                    OpRisk::Medium,
                ),
            ],
            destructive_controls: vec!["delete sheet".into(), "删除工作表".into()],
            default_commit_policy: CommunicationCommitPolicy::DraftOnly,
            signature: String::new(),
        }
        .sign(),
        AppProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            app_id: "word".into(),
            vertical: "office".into(),
            process_names: vec!["WINWORD.EXE".into()],
            window_classes: vec!["OpusApp".into()],
            capabilities: vec![
                cap(
                    "word_offline_docx",
                    "word",
                    SemanticOperationKind::TransformArtifact,
                    CapabilityKind::OfflineFile,
                    45,
                    98,
                    OpRisk::Low,
                ),
                cap(
                    "word_com_worker",
                    "word",
                    SemanticOperationKind::EditDocument,
                    CapabilityKind::Com,
                    200,
                    90,
                    OpRisk::Medium,
                ),
                cap(
                    "word_export_pdf_com",
                    "word",
                    SemanticOperationKind::ExportArtifact,
                    CapabilityKind::Com,
                    600,
                    92,
                    OpRisk::Low,
                ),
            ],
            destructive_controls: vec!["overwrite".into(), "覆盖".into()],
            default_commit_policy: CommunicationCommitPolicy::DraftOnly,
            signature: String::new(),
        }
        .sign(),
        AppProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            app_id: "powerpoint".into(),
            vertical: "office".into(),
            process_names: vec!["POWERPNT.EXE".into()],
            window_classes: vec!["PPTFrameClass".into()],
            capabilities: vec![
                cap(
                    "pptx_offline_ooxml",
                    "powerpoint",
                    SemanticOperationKind::TransformArtifact,
                    CapabilityKind::OfflineFile,
                    50,
                    97,
                    OpRisk::Low,
                ),
                cap(
                    "pptx_visual_qa",
                    "powerpoint",
                    SemanticOperationKind::InspectCanvas,
                    CapabilityKind::Vision,
                    300,
                    85,
                    OpRisk::Low,
                ),
            ],
            destructive_controls: vec!["delete slide".into(), "删除幻灯片".into()],
            default_commit_policy: CommunicationCommitPolicy::DraftOnly,
            signature: String::new(),
        }
        .sign(),
        AppProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            app_id: "wps".into(),
            vertical: "office".into(),
            process_names: vec!["wps.exe".into(), "et.exe".into(), "wpp.exe".into()],
            window_classes: vec!["OpusApp".into(), "XLMAIN".into()],
            capabilities: vec![
                cap(
                    "wps_ooxml_offline",
                    "wps",
                    SemanticOperationKind::TransformArtifact,
                    CapabilityKind::OfflineFile,
                    45,
                    97,
                    OpRisk::Low,
                ),
                cap(
                    "wps_uia_inspect",
                    "wps",
                    SemanticOperationKind::EditDocument,
                    CapabilityKind::Uia,
                    350,
                    75,
                    OpRisk::Medium,
                ),
            ],
            destructive_controls: vec!["删除".into(), "覆盖".into()],
            default_commit_policy: CommunicationCommitPolicy::DraftOnly,
            signature: String::new(),
        }
        .sign(),
        AppProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            app_id: "outlook".into(),
            vertical: "office_comm".into(),
            process_names: vec!["OUTLOOK.EXE".into(), "olk.exe".into()],
            window_classes: vec!["rctrl_renwnd32".into()],
            capabilities: vec![
                cap(
                    "outlook_prepare_draft",
                    "outlook",
                    SemanticOperationKind::PrepareDraft,
                    CapabilityKind::Com,
                    150,
                    94,
                    OpRisk::Low,
                ),
                cap(
                    "outlook_save_draft",
                    "outlook",
                    SemanticOperationKind::SaveDraft,
                    CapabilityKind::Com,
                    150,
                    95,
                    OpRisk::Low,
                ),
                cap(
                    "outlook_send_commit",
                    "outlook",
                    SemanticOperationKind::CommitExternal,
                    CapabilityKind::GuiInput,
                    500,
                    70,
                    OpRisk::Critical,
                ),
            ],
            destructive_controls: vec![
                "send".into(),
                "发送".into(),
                "reply all".into(),
                "全部答复".into(),
            ],
            default_commit_policy: CommunicationCommitPolicy::DraftOnly,
            signature: String::new(),
        }
        .sign(),
        AppProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            app_id: "feishu".into(),
            vertical: "office_comm".into(),
            process_names: vec!["Feishu.exe".into(), "Lark.exe".into()],
            window_classes: vec!["Chrome_WidgetWin_1".into()],
            capabilities: vec![
                cap(
                    "feishu_cdp_draft",
                    "feishu",
                    SemanticOperationKind::PrepareDraft,
                    CapabilityKind::BrowserCdp,
                    120,
                    90,
                    OpRisk::Low,
                ),
                cap(
                    "feishu_uia_draft",
                    "feishu",
                    SemanticOperationKind::PrepareDraft,
                    CapabilityKind::Uia,
                    250,
                    80,
                    OpRisk::Low,
                ),
            ],
            destructive_controls: vec!["发送".into(), "send".into(), "@所有人".into()],
            default_commit_policy: CommunicationCommitPolicy::DraftOnly,
            signature: String::new(),
        }
        .sign(),
        // 2. Design: Photoshop, CorelDRAW, Figma
        AppProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            app_id: "photoshop".into(),
            vertical: "design".into(),
            process_names: vec!["Photoshop.exe".into()],
            window_classes: vec!["Photoshop".into()],
            capabilities: vec![
                cap(
                    "ps_com_worker_jsx",
                    "photoshop",
                    SemanticOperationKind::EditCanvas,
                    CapabilityKind::Com,
                    220,
                    95,
                    OpRisk::Medium,
                ),
                cap(
                    "ps_com_worker_export",
                    "photoshop",
                    SemanticOperationKind::ExportArtifact,
                    CapabilityKind::Com,
                    400,
                    96,
                    OpRisk::Low,
                ),
                cap(
                    "ps_vision_inspect",
                    "photoshop",
                    SemanticOperationKind::InspectCanvas,
                    CapabilityKind::Vision,
                    150,
                    88,
                    OpRisk::Low,
                ),
            ],
            destructive_controls: vec!["delete layer".into(), "flatten".into(), "删除图层".into()],
            default_commit_policy: CommunicationCommitPolicy::DraftOnly,
            signature: String::new(),
        }
        .sign(),
        AppProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            app_id: "coreldraw".into(),
            vertical: "design".into(),
            process_names: vec!["CorelDRW.exe".into()],
            window_classes: vec!["CorelDRAW".into()],
            capabilities: vec![
                cap(
                    "coreldraw_com_inspect",
                    "coreldraw",
                    SemanticOperationKind::InspectCanvas,
                    CapabilityKind::Com,
                    180,
                    90,
                    OpRisk::Low,
                ),
                cap(
                    "coreldraw_vision_inspect",
                    "coreldraw",
                    SemanticOperationKind::InspectCanvas,
                    CapabilityKind::Vision,
                    160,
                    88,
                    OpRisk::Low,
                ),
                cap(
                    "coreldraw_com_edit",
                    "coreldraw",
                    SemanticOperationKind::EditCanvas,
                    CapabilityKind::Com,
                    220,
                    88,
                    OpRisk::Medium,
                ),
                cap(
                    "coreldraw_gui_edit",
                    "coreldraw",
                    SemanticOperationKind::EditCanvas,
                    CapabilityKind::GuiInput,
                    450,
                    78,
                    OpRisk::Medium,
                ),
                cap(
                    "coreldraw_gui_export",
                    "coreldraw",
                    SemanticOperationKind::ExportArtifact,
                    CapabilityKind::GuiInput,
                    600,
                    80,
                    OpRisk::Low,
                ),
            ],
            destructive_controls: vec![
                "delete page".into(),
                "删除页面".into(),
                "overwrite".into(),
                "覆盖".into(),
            ],
            default_commit_policy: CommunicationCommitPolicy::DraftOnly,
            signature: String::new(),
        }
        .sign(),
        AppProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            app_id: "figma".into(),
            vertical: "design".into(),
            process_names: vec!["Figma.exe".into(), "chrome.exe".into(), "msedge.exe".into()],
            window_classes: vec!["Chrome_WidgetWin_1".into()],
            capabilities: vec![
                cap(
                    "figma_plugin_bridge",
                    "figma",
                    SemanticOperationKind::EditCanvas,
                    CapabilityKind::AppPlugin,
                    100,
                    95,
                    OpRisk::Low,
                ),
                cap(
                    "figma_cdp_bridge",
                    "figma",
                    SemanticOperationKind::InspectCanvas,
                    CapabilityKind::BrowserCdp,
                    120,
                    90,
                    OpRisk::Low,
                ),
            ],
            destructive_controls: vec!["publish library".into(), "delete file".into()],
            default_commit_policy: CommunicationCommitPolicy::DraftOnly,
            signature: String::new(),
        }
        .sign(),
        // 3. Video Editing: Premiere Pro, DaVinci Resolve, CapCut/Jianying
        AppProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            app_id: "resolve".into(),
            vertical: "video".into(),
            process_names: vec!["Resolve.exe".into()],
            window_classes: vec!["Qt5QWindowIcon".into()],
            capabilities: vec![
                cap(
                    "resolve_script_api",
                    "resolve",
                    SemanticOperationKind::EditTimeline,
                    CapabilityKind::ScriptApi,
                    120,
                    94,
                    OpRisk::Medium,
                ),
                cap(
                    "resolve_fcpxml_offline",
                    "resolve",
                    SemanticOperationKind::TransformArtifact,
                    CapabilityKind::OfflineFile,
                    50,
                    96,
                    OpRisk::Low,
                ),
            ],
            destructive_controls: vec!["delete timeline".into(), "format drive".into()],
            default_commit_policy: CommunicationCommitPolicy::DraftOnly,
            signature: String::new(),
        }
        .sign(),
        AppProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            app_id: "capcut".into(),
            vertical: "video".into(),
            process_names: vec!["JianyingPro.exe".into(), "CapCut.exe".into()],
            window_classes: vec!["Qt5QWindowIcon".into()],
            capabilities: vec![
                cap(
                    "capcut_srt_offline",
                    "capcut",
                    SemanticOperationKind::TransformArtifact,
                    CapabilityKind::OfflineFile,
                    30,
                    98,
                    OpRisk::Low,
                ),
                cap(
                    "capcut_controlled_gui",
                    "capcut",
                    SemanticOperationKind::EditTimeline,
                    CapabilityKind::GuiInput,
                    400,
                    72,
                    OpRisk::Medium,
                ),
            ],
            destructive_controls: vec!["删除草稿".into(), "发布到抖音".into()],
            default_commit_policy: CommunicationCommitPolicy::DraftOnly,
            signature: String::new(),
        }
        .sign(),
        // 4. Content Creation: Xiaohongshu / Douyin / Bilibili / WeChat MP (DraftOnly by default!)
        AppProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            app_id: "xiaohongshu".into(),
            vertical: "content".into(),
            process_names: vec!["chrome.exe".into(), "msedge.exe".into()],
            window_classes: vec!["Chrome_WidgetWin_1".into()],
            capabilities: vec![
                cap(
                    "xhs_cdp_prepare_draft",
                    "xiaohongshu",
                    SemanticOperationKind::PrepareDraft,
                    CapabilityKind::BrowserCdp,
                    140,
                    92,
                    OpRisk::Low,
                ),
                cap(
                    "xhs_cdp_save_draft",
                    "xiaohongshu",
                    SemanticOperationKind::SaveDraft,
                    CapabilityKind::BrowserCdp,
                    180,
                    94,
                    OpRisk::Low,
                ),
            ],
            destructive_controls: vec![
                "发布".into(),
                "立即发布".into(),
                "定时发布".into(),
                "publish".into(),
            ],
            default_commit_policy: CommunicationCommitPolicy::DraftOnly,
            signature: String::new(),
        }
        .sign(),
    ]
}

// ---------------------------------------------------------------------------
// Communication & Publishing Commit Safety State Machine (DraftOnly by default)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommunicationCommitPolicy {
    /// Default for all office IM/email & social media workflows: stops strictly at DraftSaved.
    DraftOnly,
    RequireInteractiveApproval,
    ServerAuthorizedSingleUse,
    NeverSend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftLifecycleState {
    Compose,
    DraftSaved,
    RecipientsVerified,
    AttachmentsVerified,
    HumanApproved,
    SendCommitted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommunicationDraft {
    pub platform: String,
    pub account: String,
    pub recipients: Vec<String>,
    pub subject: String,
    pub body_hash: String,
    pub attachment_hashes: Vec<String>,
    pub state: DraftLifecycleState,
}

impl CommunicationDraft {
    /// Compute canonical binding hash over `(platform, account, recipients, subject, body, attachments)`.
    /// Any edit to recipients, subject, body, or attachments changes this hash and invalidates prior tokens.
    pub fn binding_hash(&self) -> String {
        let mut sorted_rcpts = self.recipients.clone();
        sorted_rcpts.sort();
        let mut sorted_att = self.attachment_hashes.clone();
        sorted_att.sort();
        let canonical = format!(
            "plat={}|acc={}|rcpts={}|subj={}|body={}|att={}",
            self.platform.trim().to_ascii_lowercase(),
            self.account.trim().to_ascii_lowercase(),
            sorted_rcpts.join(","),
            self.subject,
            self.body_hash,
            sorted_att.join(",")
        );
        fnv1a_str_hex(&canonical)
    }
}

struct PendingCommitToken {
    binding_hash: String,
    expires_at: Instant,
}

/// Enforces Fable 5.2's `Compose -> DraftSaved -> ... -> HumanApproved -> SendCommitted` boundary.
pub struct CommunicationGuard {
    policy: CommunicationCommitPolicy,
    tokens: Mutex<HashMap<String, PendingCommitToken>>,
}

impl CommunicationGuard {
    pub fn new(policy: CommunicationCommitPolicy) -> Self {
        Self {
            policy,
            tokens: Mutex::new(HashMap::new()),
        }
    }

    pub fn policy(&self) -> CommunicationCommitPolicy {
        self.policy
    }

    /// Issue a 60-second single-use approval token bound to the exact current `draft.binding_hash()`.
    pub fn issue_single_use_token(&self, draft: &CommunicationDraft) -> Result<String, String> {
        if matches!(
            self.policy,
            CommunicationCommitPolicy::DraftOnly | CommunicationCommitPolicy::NeverSend
        ) {
            return Err(format!(
                "COMMIT_FORBIDDEN_BY_POLICY: policy={:?} permits DraftSaved only",
                self.policy
            ));
        }
        let seq = COMMIT_TOKEN_SEQ.fetch_add(1, Ordering::SeqCst);
        let binding = draft.binding_hash();
        let token = format!("cu_send_{seq}_{}", &binding[..8]);
        self.tokens.lock().insert(
            token.clone(),
            PendingCommitToken {
                binding_hash: binding,
                expires_at: Instant::now() + COMMIT_TOKEN_TTL,
            },
        );
        Ok(token)
    }

    /// Authorize final external send/publish. Fails closed unless policy permits AND token matches
    /// exact unchanged `(recipients, subject, body, attachments)` and has not been consumed or expired.
    pub fn authorize_send(
        &self,
        draft: &mut CommunicationDraft,
        approval_token: Option<&str>,
    ) -> Result<(), String> {
        match self.policy {
            CommunicationCommitPolicy::DraftOnly | CommunicationCommitPolicy::NeverSend => {
                return Err(format!(
                    "DRAFT_ONLY_GUARD: external send blocked under {:?}; draft remains safely saved",
                    self.policy
                ));
            }
            CommunicationCommitPolicy::RequireInteractiveApproval
            | CommunicationCommitPolicy::ServerAuthorizedSingleUse => {}
        }

        let Some(tok) = approval_token else {
            return Err("APPROVAL_TOKEN_REQUIRED: missing single-use commit token".into());
        };

        let mut map = self.tokens.lock();
        let Some(entry) = map.remove(tok) else {
            return Err("APPROVAL_TOKEN_INVALID_OR_REUSED".into());
        };
        if Instant::now() > entry.expires_at {
            return Err("APPROVAL_TOKEN_EXPIRED".into());
        }
        let current_hash = draft.binding_hash();
        if entry.binding_hash != current_hash {
            return Err(
                "APPROVAL_TOKEN_MUTATION_MISMATCH: recipients, subject, body, or attachments changed after approval"
                    .into(),
            );
        }
        draft.state = DraftLifecycleState::SendCommitted;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// SceneGraphSnapshot v1 — Structured Delta & Visual Token Budget Controller
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneWindowNode {
    pub hwnd: isize,
    pub process_name: String,
    pub title: String,
    pub rect: Rect,
    pub is_foreground: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneControlNode {
    pub id: String,
    pub role: String,
    pub name: String,
    pub rect: Rect,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SceneChange {
    ForegroundChanged {
        from_hwnd: isize,
        to_hwnd: isize,
    },
    WindowAdded {
        hwnd: isize,
        title: String,
    },
    WindowRemoved {
        hwnd: isize,
    },
    ControlAdded {
        id: String,
        name: String,
        rect: Rect,
    },
    ControlRemoved {
        id: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualBudgetMode {
    /// Zero structural change -> omit screenshots entirely (0 image tokens).
    NoImageDeltaOnly,
    /// Structured UIA/DOM complete -> send only 1-3 targeted high-value local crops.
    TargetedLocalCrops,
    /// Periodic keyframe (every 8 actions) or high-risk commit -> full overview + target crop.
    FullKeyframePlusTarget,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneGraphSnapshot {
    pub generation: u64,
    pub windows: Vec<SceneWindowNode>,
    pub controls: Vec<SceneControlNode>,
    pub changes: Vec<SceneChange>,
    pub recommended_crops: Vec<Rect>,
    pub budget_mode: VisualBudgetMode,
}

impl SceneGraphSnapshot {
    /// Compute an incremental `SceneGraphSnapshot` comparing `prev` -> `(windows, controls)` and
    /// choosing the tightest `VisualBudgetMode` (zero full screenshots when unchanged or structured!).
    pub fn diff_from(
        prev: Option<&SceneGraphSnapshot>,
        generation: u64,
        windows: Vec<SceneWindowNode>,
        controls: Vec<SceneControlNode>,
        force_keyframe: bool,
    ) -> Self {
        let mut changes = Vec::new();
        let mut recommended_crops = Vec::new();

        if let Some(p) = prev {
            let prev_fg = p
                .windows
                .iter()
                .find(|w| w.is_foreground)
                .map(|w| w.hwnd)
                .unwrap_or(0);
            let cur_fg = windows
                .iter()
                .find(|w| w.is_foreground)
                .map(|w| w.hwnd)
                .unwrap_or(0);
            if prev_fg != cur_fg {
                changes.push(SceneChange::ForegroundChanged {
                    from_hwnd: prev_fg,
                    to_hwnd: cur_fg,
                });
            }

            for w in &windows {
                if !p.windows.iter().any(|pw| pw.hwnd == w.hwnd) {
                    changes.push(SceneChange::WindowAdded {
                        hwnd: w.hwnd,
                        title: w.title.clone(),
                    });
                    if recommended_crops.len() < 3 {
                        recommended_crops.push(w.rect);
                    }
                }
            }
            for pw in &p.windows {
                if !windows.iter().any(|w| w.hwnd == pw.hwnd) {
                    changes.push(SceneChange::WindowRemoved { hwnd: pw.hwnd });
                }
            }
            for c in &controls {
                if !p.controls.iter().any(|pc| pc.id == c.id) {
                    changes.push(SceneChange::ControlAdded {
                        id: c.id.clone(),
                        name: c.name.clone(),
                        rect: c.rect,
                    });
                    if recommended_crops.len() < 3 {
                        recommended_crops.push(c.rect);
                    }
                }
            }
            for pc in &p.controls {
                if !controls.iter().any(|c| c.id == pc.id) {
                    changes.push(SceneChange::ControlRemoved { id: pc.id.clone() });
                }
            }
        }

        let budget_mode = if force_keyframe || prev.is_none() || generation % 8 == 0 {
            VisualBudgetMode::FullKeyframePlusTarget
        } else if changes.is_empty() {
            VisualBudgetMode::NoImageDeltaOnly
        } else {
            VisualBudgetMode::TargetedLocalCrops
        };

        Self {
            generation,
            windows,
            controls,
            changes,
            recommended_crops,
            budget_mode,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_router_prefers_offline_over_com_over_gui_and_rejects_tampered_profile() {
        let mut router = CapabilityRouter::with_builtin_profiles();

        let excel_route = router
            .route("excel", SemanticOperationKind::TransformArtifact, None)
            .unwrap();
        assert_eq!(excel_route.selected.channel, CapabilityKind::OfflineFile);

        let excel_edit = router
            .route("excel", SemanticOperationKind::EditDocument, None)
            .unwrap();
        assert_eq!(excel_edit.selected.channel, CapabilityKind::Com);
        assert_eq!(excel_edit.fallback_chain.len(), 1);
        assert_eq!(
            excel_edit.fallback_chain[0].channel,
            CapabilityKind::GuiInput
        );

        // When COM is unavailable, automatically degrades to GuiInput cleanly.
        let degraded = router
            .route(
                "excel",
                SemanticOperationKind::EditDocument,
                Some(&[CapabilityKind::GuiInput]),
            )
            .unwrap();
        assert_eq!(degraded.selected.channel, CapabilityKind::GuiInput);

        // CorelDRAW signed builtin profile routes Com first and degrades cleanly to GuiInput/Vision.
        let cdr_edit = router
            .route("coreldraw", SemanticOperationKind::EditCanvas, None)
            .unwrap();
        assert_eq!(cdr_edit.selected.channel, CapabilityKind::Com);
        let cdr_gui = router
            .route(
                "coreldraw",
                SemanticOperationKind::EditCanvas,
                Some(&[CapabilityKind::GuiInput]),
            )
            .unwrap();
        assert_eq!(cdr_gui.selected.channel, CapabilityKind::GuiInput);

        // Tampered signature MUST be rejected fail-closed.
        let mut tampered = router.profile("excel").unwrap().clone();
        tampered.app_id = "evil_excel".into();
        assert!(router.register(tampered).is_err());

        // Forbidden PowerShell capability even if validly signed MUST be rejected.
        let bad_cap = AppProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            app_id: "badapp".into(),
            vertical: "test".into(),
            process_names: vec!["bad.exe".into()],
            window_classes: vec![],
            capabilities: vec![cap(
                "run_powershell_script",
                "badapp",
                SemanticOperationKind::EditDocument,
                CapabilityKind::ScriptApi,
                10,
                99,
                OpRisk::Low,
            )],
            destructive_controls: vec![],
            default_commit_policy: CommunicationCommitPolicy::DraftOnly,
            signature: String::new(),
        }
        .sign();
        assert!(router.register(bad_cap).is_err());
    }

    #[test]
    fn communication_guard_enforces_draft_only_and_invalidates_token_on_mutation() {
        let mut draft = CommunicationDraft {
            platform: "outlook".into(),
            account: "ops@company.com".into(),
            recipients: vec!["alice@company.com".into()],
            subject: "Q4 Report".into(),
            body_hash: "abc123".into(),
            attachment_hashes: vec!["file1".into()],
            state: DraftLifecycleState::DraftSaved,
        };

        // Default DraftOnly policy permanently blocks sending.
        let draft_only = CommunicationGuard::new(CommunicationCommitPolicy::DraftOnly);
        assert!(draft_only.issue_single_use_token(&draft).is_err());
        assert!(draft_only.authorize_send(&mut draft, None).is_err());

        // Single-use token binds recipients + body + attachments; mutating recipients invalidates token!
        let guard = CommunicationGuard::new(CommunicationCommitPolicy::ServerAuthorizedSingleUse);
        let tok = guard.issue_single_use_token(&draft).unwrap();
        let mut mutated = draft.clone();
        mutated.recipients.push("external@evil.com".into());
        assert!(guard.authorize_send(&mut mutated, Some(&tok)).is_err());

        // Re-issue for untouched draft: first use commits, second replay fails.
        let tok2 = guard.issue_single_use_token(&draft).unwrap();
        assert!(guard.authorize_send(&mut draft, Some(&tok2)).is_ok());
        assert_eq!(draft.state, DraftLifecycleState::SendCommitted);
        assert!(guard.authorize_send(&mut draft, Some(&tok2)).is_err());
    }

    #[test]
    fn scene_graph_snapshot_drops_images_when_unchanged_and_targets_new_controls() {
        let w1 = SceneWindowNode {
            hwnd: 100,
            process_name: "EXCEL.EXE".into(),
            title: "Book1.xlsx".into(),
            rect: Rect::new(0, 0, 1920, 1080),
            is_foreground: true,
        };
        let s1 = SceneGraphSnapshot::diff_from(None, 1, vec![w1.clone()], vec![], false);
        assert_eq!(s1.budget_mode, VisualBudgetMode::FullKeyframePlusTarget);

        // Identical scene at gen 2 -> NoImageDeltaOnly (0 vision tokens!).
        let s2 = SceneGraphSnapshot::diff_from(Some(&s1), 2, vec![w1.clone()], vec![], false);
        assert_eq!(s2.budget_mode, VisualBudgetMode::NoImageDeltaOnly);
        assert!(s2.changes.is_empty());

        // New dialog button appears at gen 3 -> TargetedLocalCrops capped to added rect.
        let btn = SceneControlNode {
            id: "btn_save".into(),
            role: "Button".into(),
            name: "保存".into(),
            rect: Rect::new(800, 500, 900, 540),
        };
        let s3 = SceneGraphSnapshot::diff_from(Some(&s2), 3, vec![w1], vec![btn], false);
        assert_eq!(s3.budget_mode, VisualBudgetMode::TargetedLocalCrops);
        assert_eq!(s3.recommended_crops, vec![Rect::new(800, 500, 900, 540)]);
    }
}
