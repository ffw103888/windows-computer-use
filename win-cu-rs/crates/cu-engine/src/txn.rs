//! Action Transaction Supervisor (`v1.5.0`) with two-phase Write-Ahead Journal durability,
//! 4-tuple idempotency, negative postcondition checks, `AuditLog` bidirectional hash linking,
//! and strict `UnknownEffect` freeze semantics.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const MAX_SEEN_KEYS: usize = 4096;
const MAX_FROZEN_REQUESTS: usize = 1024;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use cu_core::audit::AuditLog;
use cu_core::journal::{Channel, JournalRecord, OutcomeKind, WalJournal};
use cu_core::safety::RiskLevel;

/// Data-driven retry policy: `UnknownEffect`, `AbortedPolicy`, and `AbortedPrecondition` are
/// structurally forbidden from blind retry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub backoff_ms: u64,
    pub retry_on: Vec<OutcomeKind>,
    pub never_on: Vec<OutcomeKind>,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 2,
            backoff_ms: 150,
            retry_on: vec![OutcomeKind::FailedTransient],
            never_on: vec![
                OutcomeKind::UnknownEffect,
                OutcomeKind::AbortedPolicy,
                OutcomeKind::AbortedPrecondition,
            ],
        }
    }
}

impl RetryPolicy {
    pub fn should_retry(&self, outcome: OutcomeKind, attempt: u32) -> bool {
        if attempt >= self.max_attempts {
            return false;
        }
        if self.never_on.contains(&outcome) {
            return false;
        }
        self.retry_on.contains(&outcome)
    }
}

#[derive(Debug, Clone)]
pub struct TxnRequest {
    pub request_id: String,
    pub step_index: u32,
    pub action_hash: String,
    pub precondition_hash: String,
    pub target_hwnd: isize,
    pub channel: Channel,
    pub risk: RiskLevel,
    pub deadline_ms: u64,
    pub redacted_summary: String,
}

#[derive(Debug, Clone)]
pub enum ChannelExecResult {
    /// Side effect executed cleanly; includes evidence IDs and optional unexpected modal HWND.
    Executed {
        evidence_ids: Vec<u64>,
        unexpected_modal: Option<isize>,
    },
    /// Channel died, worker was killed, NM/CDP detached mid-flight, or SendInput partially succeeded.
    /// Always maps to `UnknownEffect` and freezes the request.
    ChannelDied { detail: String },
    /// Failed before side effect took hold (safe for bounded retry if `RetryPolicy` allows).
    TransientError { detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TxnOutcome {
    Committed {
        txn_id: u64,
        evidence_ids: Vec<u64>,
        audit_head: String,
    },
    NoOp {
        reason: &'static str,
    },
    AbortedPrecondition {
        reason: String,
    },
    AbortedPolicy {
        reason: String,
    },
    FailedTransient {
        txn_id: u64,
        reason: String,
    },
    UnknownEffect {
        txn_id: u64,
        channel: Channel,
        reason: String,
        audit_head: String,
    },
}

impl TxnOutcome {
    pub fn kind(&self) -> OutcomeKind {
        match self {
            TxnOutcome::Committed { .. } => OutcomeKind::Committed,
            TxnOutcome::NoOp { .. } => OutcomeKind::NoOp,
            TxnOutcome::AbortedPrecondition { .. } => OutcomeKind::AbortedPrecondition,
            TxnOutcome::AbortedPolicy { .. } => OutcomeKind::AbortedPolicy,
            TxnOutcome::FailedTransient { .. } => OutcomeKind::FailedTransient,
            TxnOutcome::UnknownEffect { .. } => OutcomeKind::UnknownEffect,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct IdempotencyKey {
    request_id: String,
    step_index: u32,
    action_hash: String,
    precondition_hash: String,
}

/// Supervises side-effecting desktop transactions with write-ahead durability and crash recovery.
pub struct ActionTxnSupervisor {
    journal: Option<Arc<WalJournal>>,
    audit: Arc<AuditLog>,
    next_txn_id: AtomicU64,
    seen_keys: Mutex<HashSet<IdempotencyKey>>,
    seen_order: Mutex<VecDeque<IdempotencyKey>>,
    frozen_requests: Mutex<HashSet<String>>,
    frozen_order: Mutex<VecDeque<String>>,
}

impl ActionTxnSupervisor {
    pub fn new(journal: Option<Arc<WalJournal>>, audit: Arc<AuditLog>) -> Self {
        Self {
            journal,
            audit,
            next_txn_id: AtomicU64::new(1),
            seen_keys: Mutex::new(HashSet::new()),
            seen_order: Mutex::new(VecDeque::new()),
            frozen_requests: Mutex::new(HashSet::new()),
            frozen_order: Mutex::new(VecDeque::new()),
        }
    }

    fn record_seen_key(&self, key: IdempotencyKey) {
        let mut set = self.seen_keys.lock();
        let mut order = self.seen_order.lock();
        if set.insert(key.clone()) {
            order.push_back(key);
            while order.len() > MAX_SEEN_KEYS {
                if let Some(old) = order.pop_front() {
                    set.remove(&old);
                }
            }
        }
    }

    fn record_frozen_request(&self, req_id: String) {
        let mut set = self.frozen_requests.lock();
        let mut order = self.frozen_order.lock();
        if set.insert(req_id.clone()) {
            order.push_back(req_id);
            while order.len() > MAX_FROZEN_REQUESTS {
                if let Some(old) = order.pop_front() {
                    set.remove(&old);
                }
            }
        }
    }

    /// Replay the WAL on startup: every `Intent` without a matching `Outcome` is classified
    /// `UnknownEffect` and its `request_id` is frozen until explicitly unfrozen after re-observe.
    pub fn recover(&self) -> Vec<(String, u64)> {
        let Some(ref journal) = self.journal else {
            return Vec::new();
        };
        let Ok((records, torn_tail)) = journal.replay() else {
            return Vec::new();
        };
        if torn_tail > 0 {
            tracing::warn!(torn_tail, "WAL replay discarded torn trailing record");
        }
        let mut max_id = 0u64;
        for rec in &records {
            let tid = match rec {
                JournalRecord::Intent { txn_id, .. }
                | JournalRecord::ChannelStarted { txn_id, .. }
                | JournalRecord::Outcome { txn_id, .. } => *txn_id,
            };
            max_id = max_id.max(tid);
        }
        self.next_txn_id.fetch_max(max_id + 1, Ordering::SeqCst);

        let uncommitted = WalJournal::uncommitted_intents(&records);
        for (req_id, txn_id) in &uncommitted {
            self.record_frozen_request(req_id.clone());
            let audit_entry = self.audit.record(
                "RECOVERED_UNKNOWN_EFFECT",
                "High",
                format!("txn:{txn_id}"),
                0,
                format!("request_id={req_id} uncommitted_intent_frozen"),
            );
            let _ = journal.append_sync(&JournalRecord::Outcome {
                txn_id: *txn_id,
                outcome: OutcomeKind::UnknownEffect,
                audit_head: audit_entry.entry_hash,
                evidence_ids: vec![],
            });
        }
        uncommitted
    }

    pub fn is_request_frozen(&self, request_id: &str) -> bool {
        self.frozen_requests.lock().contains(request_id)
    }

    pub fn freeze_request(&self, request_id: &str) {
        self.record_frozen_request(request_id.to_string());
    }

    /// Execute a side effect through the strict 2-phase WAL transaction protocol:
    /// 1. Check frozen request + 4-tuple idempotency key.
    /// 2. Append `JournalRecord::Intent` + `FlushFileBuffers` (fail-closed if journal fails).
    /// 3. Execute channel side effect.
    /// 4. Evaluate negative postcondition (unexpected modal) + channel death -> `UnknownEffect`.
    /// 5. Cross-link `AuditLog` head hash into `JournalRecord::Outcome` + `FlushFileBuffers`.
    pub fn execute<F>(&self, req: TxnRequest, exec_fn: F) -> TxnOutcome
    where
        F: FnOnce(u64) -> ChannelExecResult,
    {
        if self.is_request_frozen(&req.request_id) {
            return TxnOutcome::AbortedPrecondition {
                reason: format!(
                    "request_id {:?} is frozen after an UnknownEffect; fresh perception required",
                    req.request_id
                ),
            };
        }

        let idem_key = IdempotencyKey {
            request_id: req.request_id.clone(),
            step_index: req.step_index,
            action_hash: req.action_hash.clone(),
            precondition_hash: req.precondition_hash.clone(),
        };
        if self.seen_keys.lock().contains(&idem_key) {
            return TxnOutcome::NoOp {
                reason: "idempotent_duplicate_4tuple",
            };
        }

        let txn_id = self.next_txn_id.fetch_add(1, Ordering::SeqCst);

        // Phase 1: Write-ahead Intent + FlushFileBuffers BEFORE touching the desktop/COM/CDP.
        if let Some(ref journal) = self.journal {
            if let Err(err) = journal.append_sync(&JournalRecord::Intent {
                txn_id,
                request_id: req.request_id.clone(),
                step_index: req.step_index,
                action_hash: req.action_hash.clone(),
                precondition_hash: req.precondition_hash.clone(),
                deadline_ms: req.deadline_ms,
                channel: req.channel,
            }) {
                return TxnOutcome::AbortedPrecondition {
                    reason: format!("JournalUnavailable (fail-closed): {err}"),
                };
            }
        }

        // Phase 2: Execute side effect on channel.
        let exec_res = exec_fn(txn_id);

        // Phase 3: Negative postcondition & channel-death classification + AuditLog cross-link.
        let outcome = match exec_res {
            ChannelExecResult::Executed {
                evidence_ids,
                unexpected_modal: None,
            } => {
                self.record_seen_key(idem_key);
                let audit_entry = self.audit.record(
                    "TXN_COMMITTED",
                    format!("{:?}", req.risk),
                    format!("txn:{txn_id}:{}", req.action_hash),
                    req.target_hwnd,
                    req.redacted_summary.clone(),
                );
                TxnOutcome::Committed {
                    txn_id,
                    evidence_ids,
                    audit_head: audit_entry.entry_hash,
                }
            }
            ChannelExecResult::Executed {
                unexpected_modal: Some(modal_hwnd),
                ..
            } => {
                self.freeze_request(&req.request_id);
                let audit_entry = self.audit.record(
                    "TXN_UNEXPECTED_MODAL_UNKNOWN",
                    "High",
                    format!("txn:{txn_id}:{}", req.action_hash),
                    modal_hwnd,
                    format!(
                        "unexpected modal hwnd={modal_hwnd} after {}",
                        req.redacted_summary
                    ),
                );
                TxnOutcome::UnknownEffect {
                    txn_id,
                    channel: req.channel,
                    reason: format!(
                        "negative postcondition failed: unexpected modal hwnd={modal_hwnd}"
                    ),
                    audit_head: audit_entry.entry_hash,
                }
            }
            ChannelExecResult::ChannelDied { detail } => {
                self.freeze_request(&req.request_id);
                let audit_entry = self.audit.record(
                    "TXN_CHANNEL_DIED_UNKNOWN",
                    "High",
                    format!("txn:{txn_id}:{}", req.action_hash),
                    req.target_hwnd,
                    format!("channel={:?} died: {detail}", req.channel),
                );
                TxnOutcome::UnknownEffect {
                    txn_id,
                    channel: req.channel,
                    reason: detail,
                    audit_head: audit_entry.entry_hash,
                }
            }
            ChannelExecResult::TransientError { detail } => TxnOutcome::FailedTransient {
                txn_id,
                reason: detail,
            },
        };

        // Phase 4: Append Outcome + FlushFileBuffers with bidirectional AuditLog chain head.
        if let Some(ref journal) = self.journal {
            let (kind, audit_head, evidence_ids) = match &outcome {
                TxnOutcome::Committed {
                    evidence_ids,
                    audit_head,
                    ..
                } => (
                    OutcomeKind::Committed,
                    audit_head.clone(),
                    evidence_ids.clone(),
                ),
                TxnOutcome::UnknownEffect { audit_head, .. } => {
                    (OutcomeKind::UnknownEffect, audit_head.clone(), vec![])
                }
                TxnOutcome::FailedTransient { .. } => {
                    (OutcomeKind::FailedTransient, self.audit.head_hash(), vec![])
                }
                _ => (outcome.kind(), self.audit.head_hash(), vec![]),
            };
            let _ = journal.append_sync(&JournalRecord::Outcome {
                txn_id,
                outcome: kind,
                audit_head,
                evidence_ids,
            });
        }

        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supervisor_enforces_4tuple_idempotency_channel_death_freeze_and_recovery() {
        let dir = std::env::temp_dir().join(format!("win_cu_txn_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let jpath = dir.join("txn_journal.jsonl");

        let journal = Arc::new(WalJournal::open(&jpath).unwrap());
        let audit = Arc::new(AuditLog::new());
        let sup = ActionTxnSupervisor::new(Some(Arc::clone(&journal)), Arc::clone(&audit));

        let req = TxnRequest {
            request_id: "req-A".into(),
            step_index: 0,
            action_hash: "click_812_400".into(),
            precondition_hash: "hwnd10_frame1".into(),
            target_hwnd: 10,
            channel: Channel::InProcess,
            risk: RiskLevel::High,
            deadline_ms: 3000,
            redacted_summary: "click_button".into(),
        };

        // First call commits cleanly.
        let r1 = sup.execute(req.clone(), |_| ChannelExecResult::Executed {
            evidence_ids: vec![1],
            unexpected_modal: None,
        });
        assert!(matches!(r1, TxnOutcome::Committed { .. }));

        // Exact 4-tuple replay returns NoOp.
        let r2 = sup.execute(req.clone(), |_| panic!("duplicate must not execute"));
        assert_eq!(
            r2,
            TxnOutcome::NoOp {
                reason: "idempotent_duplicate_4tuple"
            }
        );

        // Next step_index with same action_hash IS allowed (legitimate repeated click).
        let mut req_step1 = req.clone();
        req_step1.step_index = 1;
        let r3 = sup.execute(req_step1, |_| ChannelExecResult::ChannelDied {
            detail: "COM worker killed".into(),
        });
        assert!(matches!(r3, TxnOutcome::UnknownEffect { .. }));
        assert!(sup.is_request_frozen("req-A"));

        // Retry policy must NEVER retry UnknownEffect.
        let retry = RetryPolicy::default();
        assert!(!retry.should_retry(OutcomeKind::UnknownEffect, 1));
        assert!(retry.should_retry(OutcomeKind::FailedTransient, 1));

        // Subsequent call on frozen request aborts immediately.
        let mut req_step2 = req;
        req_step2.step_index = 2;
        let r4 = sup.execute(req_step2, |_| panic!("frozen request must not execute"));
        assert!(matches!(r4, TxnOutcome::AbortedPrecondition { .. }));
        assert!(audit.verify_chain());

        // Simulate 100 hard crashes (Intent written without Outcome) and verify 100% recovery.
        for c in 0u64..100 {
            journal
                .append_sync(&JournalRecord::Intent {
                    txn_id: 1000 + c,
                    request_id: format!("crash-req-{c}"),
                    step_index: 0,
                    action_hash: "act".into(),
                    precondition_hash: "pre".into(),
                    deadline_ms: 1000,
                    channel: Channel::ComWorkerPhotoshop,
                })
                .unwrap();
        }
        let sup_restarted = ActionTxnSupervisor::new(Some(journal), Arc::clone(&audit));
        let recovered = sup_restarted.recover();
        assert_eq!(recovered.len(), 100);
        for c in 0u64..100 {
            assert!(sup_restarted.is_request_frozen(&format!("crash-req-{c}")));
        }
        assert!(audit.verify_chain());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
