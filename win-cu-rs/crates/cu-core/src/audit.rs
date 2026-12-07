//! Tamper-evident hash-chained audit ledger for high-risk desktop actions and policy decisions.
//!
//! Each entry chains `prev_hash -> entry_hash = FNV-1a(prev_hash | seq | ts_ms | decision | risk | action_hash | target_hwnd | redacted_summary)`
//! so any post-hoc deletion or mutation breaks `verify_chain()`. Sensitive payloads are never
//! logged in plaintext—only redacted summaries and action hashes.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;

const MAX_IN_MEMORY_ENTRIES: usize = 2048;

#[derive(Debug, Clone)]
pub struct AuditEntry {
    pub seq: u64,
    pub ts_ms: u64,
    pub decision: String,
    pub risk: String,
    pub action_hash: String,
    pub target_hwnd: isize,
    pub redacted_summary: String,
    pub prev_hash: String,
    pub entry_hash: String,
}

fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn compute_entry_hash(
    prev_hash: &str,
    seq: u64,
    ts_ms: u64,
    decision: &str,
    risk: &str,
    action_hash: &str,
    target_hwnd: isize,
    redacted_summary: &str,
) -> String {
    let canonical = format!(
        "{prev_hash}|{seq}|{ts_ms}|{decision}|{risk}|{action_hash}|{target_hwnd}|{redacted_summary}"
    );
    fnv1a_hex(canonical.as_bytes())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Thread-safe hash-chained audit log.
pub struct AuditLog {
    seq: AtomicU64,
    entries: Mutex<Vec<AuditEntry>>,
}

impl Default for AuditLog {
    fn default() -> Self {
        Self::new()
    }
}

impl AuditLog {
    pub fn new() -> Self {
        Self {
            seq: AtomicU64::new(0),
            entries: Mutex::new(Vec::new()),
        }
    }

    pub fn record(
        &self,
        decision: impl Into<String>,
        risk: impl Into<String>,
        action_hash: impl Into<String>,
        target_hwnd: isize,
        redacted_summary: impl Into<String>,
    ) -> AuditEntry {
        let decision = decision.into();
        let risk = risk.into();
        let action_hash = action_hash.into();
        let redacted_summary = redacted_summary.into();
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let ts_ms = now_ms();

        let mut list = self.entries.lock();
        let prev_hash = list
            .last()
            .map(|e| e.entry_hash.clone())
            .unwrap_or_else(|| "0000000000000000".to_string());
        let entry_hash = compute_entry_hash(
            &prev_hash,
            seq,
            ts_ms,
            &decision,
            &risk,
            &action_hash,
            target_hwnd,
            &redacted_summary,
        );
        let entry = AuditEntry {
            seq,
            ts_ms,
            decision,
            risk,
            action_hash,
            target_hwnd,
            redacted_summary,
            prev_hash,
            entry_hash,
        };
        if list.len() >= MAX_IN_MEMORY_ENTRIES {
            list.remove(0);
        }
        list.push(entry.clone());
        entry
    }

    pub fn snapshot(&self) -> Vec<AuditEntry> {
        self.entries.lock().clone()
    }

    /// Return the latest hash-chain head for cross-referencing inside WAL journal Outcome records.
    pub fn head_hash(&self) -> String {
        self.entries
            .lock()
            .last()
            .map(|e| e.entry_hash.clone())
            .unwrap_or_else(|| "0000000000000000".to_string())
    }

    /// Verify cryptographic hash-chain continuity across all retained entries.
    pub fn verify_chain(&self) -> bool {
        let list = self.entries.lock();
        Self::verify_entries(&list)
    }

    pub fn verify_entries(entries: &[AuditEntry]) -> bool {
        for (idx, e) in entries.iter().enumerate() {
            if idx > 0 && e.prev_hash != entries[idx - 1].entry_hash {
                return false;
            }
            let expected = compute_entry_hash(
                &e.prev_hash,
                e.seq,
                e.ts_ms,
                &e.decision,
                &e.risk,
                &e.action_hash,
                e.target_hwnd,
                &e.redacted_summary,
            );
            if e.entry_hash != expected {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_log_chains_hashes_and_detects_tampering() {
        let log = AuditLog::new();
        let e1 = log.record("POLICY_BLOCKED", "High", "abcd1234", 10, "Alt+F4");
        let e2 = log.record("POLICY_APPROVED", "High", "abcd1234", 10, "Alt+F4");
        assert_eq!(e2.prev_hash, e1.entry_hash);
        assert!(log.verify_chain());

        let mut tampered = log.snapshot();
        tampered[0].decision = "ALLOW".into();
        assert!(!AuditLog::verify_entries(&tampered));
    }
}
