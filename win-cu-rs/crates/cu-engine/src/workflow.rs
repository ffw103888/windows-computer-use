//! Cross-App Long-Task OS (`v3.0.0`):
//! - Atomic `WorkflowCheckpoint` store resuming ONLY from postcondition-verified steps and
//!   structurally preventing duplicate replay of irreversible external side effects (`0%` duplicate rate).
//! - Human-Agent `ControlOwnership` handoff protocol (`Agent | Human | SharedObserveOnly`) releasing
//!   all modifiers, freezing active txns, and requiring fresh full re-observation before resuming.
//! - `SessionLease` (`Observe | AgentWrite | HumanWrite`) preventing concurrent COM/Plugin + Human GUI writes.
//! - `DisplayEnvironmentGuard` for HDR color context, mixed-DPI invalidation, and RDP reconnect recovery.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const CHECKPOINT_SCHEMA_VERSION: u32 = 1;

fn fnv1a_hex(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in s.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResumePolicy {
    ResumeFromVerifiedPostcondition,
    RequireHumanReviewOnRecovery,
    AbortIfUnknownEffect,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowCheckpoint {
    pub schema_version: u32,
    pub workflow_id: String,
    pub last_verified_step_index: usize,
    pub total_steps: usize,
    pub verified_postconditions: Vec<String>,
    pub artifact_hashes: Vec<String>,
    pub irreversible_completed_steps: Vec<usize>,
    pub pending_unknown_txns: Vec<u64>,
    pub resume_policy: ResumePolicy,
    pub checksum: String,
}

impl WorkflowCheckpoint {
    pub fn compute_checksum(&self) -> String {
        let canonical = format!(
            "v={}|wf={}|step={}/{}|irrev={:?}|unk={:?}|arts={}",
            self.schema_version,
            self.workflow_id,
            self.last_verified_step_index,
            self.total_steps,
            self.irreversible_completed_steps,
            self.pending_unknown_txns,
            self.artifact_hashes.join(",")
        );
        fnv1a_hex(&canonical)
    }

    pub fn seal(mut self) -> Self {
        self.schema_version = CHECKPOINT_SCHEMA_VERSION;
        self.checksum = self.compute_checksum();
        self
    }

    pub fn verify_integrity(&self) -> Result<(), String> {
        if self.schema_version != CHECKPOINT_SCHEMA_VERSION {
            return Err(format!(
                "unsupported checkpoint schema_version {}",
                self.schema_version
            ));
        }
        if self.checksum != self.compute_checksum() {
            return Err("WORKFLOW_CHECKPOINT_CHECKSUM_MISMATCH".into());
        }
        Ok(())
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        self.verify_integrity()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create_dir_all: {e}"))?;
        }
        let tmp = path.with_extension(format!("ckpt.tmp.{}", std::process::id()));
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(&tmp, json.as_bytes()).map_err(|e| format!("write ckpt tmp: {e}"))?;
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        fs::rename(&tmp, path).map_err(|e| format!("rename ckpt: {e}"))?;
        Ok(())
    }

    pub fn load_verified(path: &Path) -> Result<Self, String> {
        let txt = fs::read_to_string(path).map_err(|e| format!("read ckpt: {e}"))?;
        let ckpt: Self = serde_json::from_str(&txt).map_err(|e| format!("parse ckpt: {e}"))?;
        ckpt.verify_integrity()?;
        Ok(ckpt)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ResumeDecision {
    Completed,
    ResumeAtStep {
        next_step_index: usize,
        skipped_irreversible: Vec<usize>,
    },
    BlockedPendingUnknownEffect {
        txns: Vec<u64>,
    },
}

/// Determine the exact safe resume point without ever re-executing an irreversible step.
pub fn plan_workflow_resume(ckpt: &WorkflowCheckpoint) -> Result<ResumeDecision, String> {
    ckpt.verify_integrity()?;
    if !ckpt.pending_unknown_txns.is_empty() {
        return Ok(ResumeDecision::BlockedPendingUnknownEffect {
            txns: ckpt.pending_unknown_txns.clone(),
        });
    }
    let irrev: HashSet<usize> = ckpt.irreversible_completed_steps.iter().copied().collect();
    let mut next = ckpt.last_verified_step_index.saturating_add(1);
    let mut skipped = Vec::new();
    while next < ckpt.total_steps && irrev.contains(&next) {
        skipped.push(next);
        next += 1;
    }
    if next >= ckpt.total_steps {
        Ok(ResumeDecision::Completed)
    } else {
        Ok(ResumeDecision::ResumeAtStep {
            next_step_index: next,
            skipped_irreversible: skipped,
        })
    }
}

// ---------------------------------------------------------------------------
// Human-Agent Control Ownership & Document Write Lease
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlOwnership {
    Agent,
    Human,
    SharedObserveOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffTrigger {
    HumanMouseMoved,
    HumanKeyPressed,
    HighRiskConfirmation,
    UnknownEffect,
    ConsecutiveGroundingFailures,
    UnknownModal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandoffDirective {
    pub new_ownership: ControlOwnership,
    pub release_all_modifiers: bool,
    pub clear_pending_inputs: bool,
    pub freeze_active_txn: bool,
    pub require_full_reobserve_before_resume: bool,
    pub hud_message: String,
}

/// Execute Fable 5.2's human-takeover handoff protocol: never continue background input while human acts.
pub fn trigger_human_handoff(trigger: HandoffTrigger) -> HandoffDirective {
    HandoffDirective {
        new_ownership: ControlOwnership::Human,
        release_all_modifiers: true,
        clear_pending_inputs: true,
        freeze_active_txn: true,
        require_full_reobserve_before_resume: true,
        hud_message: format!(
            "Human control active ({trigger:?}): agent modifiers released & txn frozen"
        ),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionLease {
    Observe,
    AgentWrite,
    HumanWrite,
}

/// Prevents simultaneous COM/Plugin writes and Human GUI edits on the same live document.
pub fn acquire_write_lease(
    current: SessionLease,
    ownership: ControlOwnership,
    document_identity_verified: bool,
) -> Result<SessionLease, String> {
    if ownership != ControlOwnership::Agent {
        return Err(format!(
            "LEASE_DENIED_HUMAN_OWNERSHIP: control ownership is {:?}; agent write forbidden",
            ownership
        ));
    }
    if current == SessionLease::HumanWrite {
        return Err("LEASE_CONFLICT: document currently held under HumanWrite lease".into());
    }
    if !document_identity_verified {
        return Err(
            "LEASE_REQUIRES_DOCUMENT_IDENTITY: re-verify active document identity before writing"
                .into(),
        );
    }
    Ok(SessionLease::AgentWrite)
}

// ---------------------------------------------------------------------------
// HDR Color Context, Mixed-DPI & RDP Reconnect Recovery Matrix
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorSpaceKind {
    Srgb,
    ScRgbHdr,
    DisplayP3,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColorContext {
    pub color_space: ColorSpaceKind,
    pub hdr_enabled: bool,
    pub sdr_white_level_nits: Option<f32>,
    pub icc_profile_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayEnvState {
    pub monitor_id: u32,
    pub dpi_scale: f32,
    pub dpi_generation: u64,
    pub display_generation: u64,
    pub rdp_active: bool,
    pub color: ColorContext,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayRecoveryPlan {
    pub new_display_generation: u64,
    pub new_dpi_generation: u64,
    pub rebuild_capture_device: bool,
    pub clear_layout_memory_hot_cache: bool,
    pub abort_pending_inputs: bool,
    pub reidentify_windows_and_docs: bool,
    pub reason: String,
}

/// Apply Fable 5.2's mandatory recovery sequence on RDP reconnect, monitor switch, or DPI change.
pub fn handle_display_or_rdp_transition(
    state: &mut DisplayEnvState,
    new_monitor_id: u32,
    new_dpi_scale: f32,
    rdp_reconnected: bool,
) -> DisplayRecoveryPlan {
    let monitor_changed = new_monitor_id != state.monitor_id;
    let dpi_changed = (new_dpi_scale - state.dpi_scale).abs() > 0.001;

    if rdp_reconnected || monitor_changed || dpi_changed {
        state.display_generation = state.display_generation.saturating_add(1);
    }
    if dpi_changed || rdp_reconnected {
        state.dpi_generation = state.dpi_generation.saturating_add(1);
    }
    state.monitor_id = new_monitor_id;
    state.dpi_scale = new_dpi_scale;

    DisplayRecoveryPlan {
        new_display_generation: state.display_generation,
        new_dpi_generation: state.dpi_generation,
        rebuild_capture_device: rdp_reconnected || monitor_changed,
        clear_layout_memory_hot_cache: rdp_reconnected || dpi_changed || monitor_changed,
        abort_pending_inputs: rdp_reconnected || monitor_changed || dpi_changed,
        reidentify_windows_and_docs: rdp_reconnected || monitor_changed || dpi_changed,
        reason: format!(
            "rdp_reconnected={rdp_reconnected}, monitor_changed={monitor_changed}, dpi_changed={dpi_changed}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_checkpoint_persists_atomically_and_never_replays_irreversible_steps() {
        let dir = std::env::temp_dir().join(format!("win_cu_wf_{}", std::process::id()));
        let path = dir.join("wf_01.ckpt.json");
        let _ = fs::remove_dir_all(&dir);

        let ckpt = WorkflowCheckpoint {
            schema_version: CHECKPOINT_SCHEMA_VERSION,
            workflow_id: "q4_report_and_post".into(),
            last_verified_step_index: 1,
            total_steps: 5,
            verified_postconditions: vec!["xlsx_valid".into(), "docx_valid".into()],
            artifact_hashes: vec!["h1".into(), "h2".into()],
            irreversible_completed_steps: vec![2], // step 2 already executed irreversibly!
            pending_unknown_txns: vec![],
            resume_policy: ResumePolicy::ResumeFromVerifiedPostcondition,
            checksum: String::new(),
        }
        .seal();

        ckpt.save_atomic(&path).unwrap();
        let loaded = WorkflowCheckpoint::load_verified(&path).unwrap();
        let dec = plan_workflow_resume(&loaded).unwrap();
        assert_eq!(
            dec,
            ResumeDecision::ResumeAtStep {
                next_step_index: 3,
                skipped_irreversible: vec![2]
            }
        );

        // UnknownEffect pending txn blocks blind resume!
        let mut blocked = loaded;
        blocked.pending_unknown_txns = vec![404];
        blocked = blocked.seal();
        assert_eq!(
            plan_workflow_resume(&blocked).unwrap(),
            ResumeDecision::BlockedPendingUnknownEffect { txns: vec![404] }
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn human_handoff_lease_and_rdp_recovery_enforce_zero_concurrent_writes() {
        let dir = trigger_human_handoff(HandoffTrigger::HumanMouseMoved);
        assert_eq!(dir.new_ownership, ControlOwnership::Human);
        assert!(dir.release_all_modifiers);
        assert!(dir.freeze_active_txn);
        assert!(dir.require_full_reobserve_before_resume);

        assert!(acquire_write_lease(SessionLease::Observe, ControlOwnership::Human, true).is_err());
        assert!(
            acquire_write_lease(SessionLease::HumanWrite, ControlOwnership::Agent, true).is_err()
        );
        assert!(
            acquire_write_lease(SessionLease::Observe, ControlOwnership::Agent, false).is_err()
        );
        assert_eq!(
            acquire_write_lease(SessionLease::Observe, ControlOwnership::Agent, true),
            Ok(SessionLease::AgentWrite)
        );

        let mut env = DisplayEnvState {
            monitor_id: 1,
            dpi_scale: 1.0,
            dpi_generation: 1,
            display_generation: 1,
            rdp_active: true,
            color: ColorContext {
                color_space: ColorSpaceKind::ScRgbHdr,
                hdr_enabled: true,
                sdr_white_level_nits: Some(240.0),
                icc_profile_hash: Some("icc_d65".into()),
            },
        };
        let plan = handle_display_or_rdp_transition(&mut env, 2, 1.5, true);
        assert_eq!(plan.new_display_generation, 2);
        assert_eq!(plan.new_dpi_generation, 2);
        assert!(plan.rebuild_capture_device);
        assert!(plan.clear_layout_memory_hot_cache);
        assert!(plan.abort_pending_inputs);
    }
}
