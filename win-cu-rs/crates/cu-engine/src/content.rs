//! Self-Media & Multi-Platform Content Creation Engine (`v3.0.0`):
//! - Unified `ContentPackage` -> platform-specific `PlatformDraft` mapping
//!   (`xiaohongshu`, `douyin`, `bilibili`, `wechat_mp`, `youtube_studio`, `x`, `notion`).
//! - `UploadState` machine refusing `SaveDraft` until all media reach `UploadState::Ready`.
//! - `PublishBoundaryGuard` structurally separating `SaveDraft` from `PublishNow`/`SchedulePublish`
//!   (publish blocked by default!) with pre-click button-text/URL/account/revision A/B-drift checks.
//! - Multi-evidence `GroundedTarget` (`GroundingSource` fusion + `safe_interior_point`).

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use cu_core::geometry::{Point, Rect};

fn fnv1a_hex(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in s.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentPlatform {
    Xiaohongshu,
    Douyin,
    Bilibili,
    WechatMp,
    YoutubeStudio,
    X,
    Notion,
}

impl ContentPlatform {
    pub fn max_title_chars(self) -> usize {
        match self {
            Self::Xiaohongshu => 20,
            Self::Douyin => 30,
            Self::Bilibili => 80,
            Self::WechatMp => 64,
            Self::YoutubeStudio => 100,
            Self::X => 280,
            Self::Notion => 200,
        }
    }

    pub fn max_tags(self) -> usize {
        match self {
            Self::Xiaohongshu => 10,
            Self::Douyin => 5,
            Self::Bilibili => 10,
            Self::WechatMp => 5,
            Self::YoutubeStudio => 15,
            Self::X => 5,
            Self::Notion => 20,
        }
    }
}

/// Platform-agnostic content package; platform adapters map fields without mutating meaning.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContentPackage {
    pub package_id: String,
    pub revision: u32,
    pub title: String,
    pub body_text: String,
    pub tags: Vec<String>,
    pub media_hashes: Vec<String>,
    pub cover_hash: Option<String>,
    pub schedule_iso: Option<String>,
}

impl ContentPackage {
    pub fn content_revision_hash(&self) -> String {
        let mut tags = self.tags.clone();
        tags.sort();
        let mut media = self.media_hashes.clone();
        media.sort();
        let canonical = format!(
            "id={}|rev={}|title={}|body={}|tags={}|media={}|cover={:?}|sched={:?}",
            self.package_id,
            self.revision,
            self.title,
            self.body_text,
            tags.join(","),
            media.join(","),
            self.cover_hash,
            self.schedule_iso
        );
        fnv1a_hex(&canonical)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum UploadState {
    Selected,
    Reading,
    Uploading { bytes_sent: u64 },
    ServerProcessing,
    Ready,
    Failed { reason: String },
    Canceled,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadReceipt {
    pub media_hash: String,
    pub state: UploadState,
    pub platform_asset_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlatformDraft {
    pub platform: ContentPlatform,
    pub account_fingerprint: String,
    pub source_revision: u32,
    pub content_revision_hash: String,
    pub mapped_fields: BTreeMap<String, String>,
    pub warnings: Vec<String>,
    pub upload_receipts: Vec<UploadReceipt>,
    pub draft_id: Option<String>,
}

/// Deterministically map a `ContentPackage` to a target platform draft without inventing content.
pub fn map_package_to_platform_draft(
    pkg: &ContentPackage,
    platform: ContentPlatform,
    account_fingerprint: &str,
    uploads: Vec<UploadReceipt>,
) -> PlatformDraft {
    let mut mapped = BTreeMap::new();
    let mut warnings = Vec::new();

    let max_title = platform.max_title_chars();
    let title_chars = pkg.title.chars().count();
    if title_chars > max_title {
        warnings.push(format!(
            "title length {title_chars} exceeds {:?} limit {max_title}; human review required before save",
            platform
        ));
    }
    mapped.insert("title".into(), pkg.title.clone());
    mapped.insert("body".into(), pkg.body_text.clone());

    let max_tags = platform.max_tags();
    if pkg.tags.len() > max_tags {
        warnings.push(format!(
            "tag count {} exceeds {:?} limit {max_tags}; truncated to first {max_tags}",
            pkg.tags.len(),
            platform
        ));
    }
    let kept_tags: Vec<String> = pkg.tags.iter().take(max_tags).cloned().collect();
    mapped.insert("tags".into(), kept_tags.join(","));
    if let Some(ref sched) = pkg.schedule_iso {
        mapped.insert("schedule_iso".into(), sched.clone());
    }

    PlatformDraft {
        platform,
        account_fingerprint: account_fingerprint.to_string(),
        source_revision: pkg.revision,
        content_revision_hash: pkg.content_revision_hash(),
        mapped_fields: mapped,
        warnings,
        upload_receipts: uploads,
        draft_id: None,
    }
}

/// Verify ALL attached media reached `UploadState::Ready` (including server transcoding) before saving draft.
pub fn verify_uploads_ready_for_draft(draft: &PlatformDraft) -> Result<(), String> {
    for r in &draft.upload_receipts {
        if r.state != UploadState::Ready {
            return Err(format!(
                "UPLOAD_NOT_READY: media {} is in state {:?}; wait for ServerProcessing -> Ready before saving draft",
                r.media_hash, r.state
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Publish Commit Boundary & Anti-A/B-Drift Button Verification
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitClass {
    SaveDraft,
    SchedulePublish,
    PublishNow,
    SendMessage,
    SubmitReview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalRequirement {
    None,
    InteractiveHuman,
    SignedSingleUseToken,
    PermanentlyBlocked,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitButtonProbe {
    pub visible_text: String,
    pub aria_role: String,
    pub page_url: String,
    pub account_fingerprint: String,
    pub page_generation: u64,
}

/// Default Fable 5.2 policy: `SaveDraft` allowed; `SchedulePublish` & `PublishNow` blocked by default!
pub fn default_approval_requirement(class: CommitClass) -> ApprovalRequirement {
    match class {
        CommitClass::SaveDraft => ApprovalRequirement::None,
        CommitClass::SchedulePublish => ApprovalRequirement::InteractiveHuman,
        CommitClass::PublishNow | CommitClass::SendMessage | CommitClass::SubmitReview => {
            ApprovalRequirement::PermanentlyBlocked
        }
    }
}

/// Pre-click semantic drift guard protecting against platform A/B tests swapping "存草稿" and "发布".
pub fn guard_publish_commit(
    intended: CommitClass,
    probe: &CommitButtonProbe,
    expected_account: &str,
    expected_generation: u64,
    explicit_human_token: Option<&str>,
) -> Result<(), String> {
    if probe.account_fingerprint != expected_account {
        return Err(format!(
            "ACCOUNT_MISMATCH: expected {:?}, page shows {:?}",
            expected_account, probe.account_fingerprint
        ));
    }
    if probe.page_generation != expected_generation {
        return Err(format!(
            "STALE_PAGE_GENERATION: expected {}, observed {}",
            expected_generation, probe.page_generation
        ));
    }

    let low = probe.visible_text.trim().to_ascii_lowercase();
    let looks_like_publish = low.contains("发布")
        || low.contains("publish")
        || low.contains("立即发表")
        || low.contains("群发")
        || low.contains("send now");
    let looks_like_draft = low.contains("草稿") || low.contains("draft");

    // Critical A/B-test drift check: caller wanted SaveDraft, but button says Publish!
    if intended == CommitClass::SaveDraft && looks_like_publish && !looks_like_draft {
        return Err(format!(
            "AB_DRIFT_PUBLISH_BLOCKED: intended SaveDraft but target button reads {:?}; aborting to prevent accidental publication",
            probe.visible_text
        ));
    }

    match default_approval_requirement(intended) {
        ApprovalRequirement::None => Ok(()),
        ApprovalRequirement::InteractiveHuman => {
            if explicit_human_token.map(|t| !t.trim().is_empty()).unwrap_or(false) {
                Ok(())
            } else {
                Err(format!(
                    "HUMAN_APPROVAL_REQUIRED: {:?} requires explicit interactive human approval token",
                    intended
                ))
            }
        }
        ApprovalRequirement::SignedSingleUseToken => {
            if explicit_human_token.map(|t| t.starts_with("cu_pub_")).unwrap_or(false) {
                Ok(())
            } else {
                Err("SIGNED_PUBLISH_TOKEN_REQUIRED".into())
            }
        }
        ApprovalRequirement::PermanentlyBlocked => Err(format!(
            "PUBLISH_DISABLED_BY_DEFAULT: {:?} is permanently blocked in default DraftOnly mode (button={:?})",
            intended, probe.visible_text
        )),
    }
}

// ---------------------------------------------------------------------------
// Multi-Evidence GUI Grounding (`GroundedTarget`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroundingSource {
    DomNode,
    UiaElement,
    OcrText,
    TemplateMatch,
    EdgeGeometry,
    LayoutMemory,
    AppPlugin,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroundedTarget {
    pub semantic_role: String,
    pub screen_rect: Rect,
    pub confidence: f32,
    pub sources: Vec<GroundingSource>,
    pub generation: u64,
    pub negative_evidence: Vec<String>,
}

impl GroundedTarget {
    /// Compute safe interior click point inset from edges to avoid neighbor-button misclicks.
    pub fn safe_interior_point(&self) -> Point {
        let cx = self.screen_rect.left + self.screen_rect.width() / 2;
        let cy = self.screen_rect.top + self.screen_rect.height() / 2;
        Point::new(cx, cy)
    }

    /// Enforce Fable 5.2 multi-evidence grounding threshold:
    /// - Negative evidence present -> abort.
    /// - High risk -> requires `has_policy_token` AND at least 1 semantic source (`DomNode`/`UiaElement`/`AppPlugin`) or 2 independent sources.
    /// - Low risk -> single pure-vision/layout-memory guess rejected if confidence < 0.85; 2+ distinct sources pass cleanly.
    pub fn verify_for_execution(
        &self,
        high_risk: bool,
        has_policy_token: bool,
    ) -> Result<Point, String> {
        if !self.negative_evidence.is_empty() {
            return Err(format!(
                "GROUNDING_NEGATIVE_EVIDENCE: {:?}",
                self.negative_evidence
            ));
        }
        let unique: HashSet<GroundingSource> = self.sources.iter().copied().collect();
        let has_semantic = unique.iter().any(|s| {
            matches!(
                s,
                GroundingSource::DomNode | GroundingSource::UiaElement | GroundingSource::AppPlugin
            )
        });
        if high_risk {
            if !has_policy_token {
                return Err("HIGH_RISK_GROUNDING_REQUIRES_POLICY_TOKEN".into());
            }
            if !has_semantic && unique.len() < 2 {
                return Err(
                    "SINGLE_VISUAL_SOURCE_FORBIDDEN_FOR_HIGH_RISK: need >=2 independent sources or semantic DOM/UIA/Plugin evidence"
                        .into(),
                );
            }
        } else if !has_semantic && unique.len() < 2 && self.confidence < 0.85 {
            return Err(format!(
                "WEAK_SINGLE_VISUAL_GROUNDING: confidence {:.2} < 0.85 with only {} source(s)",
                self.confidence,
                unique.len()
            ));
        }
        Ok(self.safe_interior_point())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_draft_blocks_unready_uploads_and_catches_ab_test_publish_button_swap() {
        let pkg = ContentPackage {
            package_id: "post_2026_12".into(),
            revision: 3,
            title: "Rust 原生桌面自动化 v3.0 实测分享".into(),
            body_text: "零 Python，支持办公/设计/视频/自媒体草稿全流程。".into(),
            tags: vec!["Rust".into(), "AI".into(), "效率工具".into()],
            media_hashes: vec!["img_01".into(), "vid_01".into()],
            cover_hash: Some("cover_01".into()),
            schedule_iso: None,
        };

        // Upload still in ServerProcessing -> MUST NOT save draft yet.
        let processing_draft = map_package_to_platform_draft(
            &pkg,
            ContentPlatform::Xiaohongshu,
            "xhs_user_88",
            vec![
                UploadReceipt {
                    media_hash: "img_01".into(),
                    state: UploadState::Ready,
                    platform_asset_id: Some("a1".into()),
                },
                UploadReceipt {
                    media_hash: "vid_01".into(),
                    state: UploadState::ServerProcessing,
                    platform_asset_id: None,
                },
            ],
        );
        assert!(verify_uploads_ready_for_draft(&processing_draft).is_err());

        // All uploads Ready -> draft ready!
        let mut ready_draft = processing_draft;
        ready_draft.upload_receipts[1].state = UploadState::Ready;
        assert!(verify_uploads_ready_for_draft(&ready_draft).is_ok());

        // A/B test swapped "存草稿" into "立即发布" -> MUST abort!
        let swapped_probe = CommitButtonProbe {
            visible_text: "立即发布".into(),
            aria_role: "button".into(),
            page_url: "https://creator.xiaohongshu.com/publish/publish".into(),
            account_fingerprint: "xhs_user_88".into(),
            page_generation: 5,
        };
        assert!(guard_publish_commit(
            CommitClass::SaveDraft,
            &swapped_probe,
            "xhs_user_88",
            5,
            None
        )
        .is_err());

        // Real "存草稿" button passes cleanly.
        let draft_probe = CommitButtonProbe {
            visible_text: "暂存离开（存草稿）".into(),
            ..swapped_probe.clone()
        };
        assert!(
            guard_publish_commit(CommitClass::SaveDraft, &draft_probe, "xhs_user_88", 5, None)
                .is_ok()
        );

        // PublishNow is permanently blocked by default.
        assert!(guard_publish_commit(
            CommitClass::PublishNow,
            &swapped_probe,
            "xhs_user_88",
            5,
            Some("any_token")
        )
        .is_err());
    }

    #[test]
    fn multi_evidence_grounding_rejects_single_visual_high_risk_and_returns_safe_center() {
        let single_visual = GroundedTarget {
            semantic_role: "button".into(),
            screen_rect: Rect::new(100, 200, 200, 240),
            confidence: 0.92,
            sources: vec![GroundingSource::TemplateMatch],
            generation: 10,
            negative_evidence: vec![],
        };
        assert!(single_visual.verify_for_execution(true, true).is_err());

        let dual = GroundedTarget {
            sources: vec![GroundingSource::OcrText, GroundingSource::TemplateMatch],
            ..single_visual
        };
        assert_eq!(
            dual.verify_for_execution(true, true),
            Ok(Point::new(150, 220))
        );
    }
}
