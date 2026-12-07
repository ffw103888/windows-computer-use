//! Write-Ahead Log (WAL) transaction journal with IEEE CRC32 integrity, `FlushFileBuffers`
//! durability, torn-tail crash recovery, and explicit-trust `Evidence` model (`v1.5.0`).
//!
//! Invariants enforced:
//! - Every side-effecting transaction appends `JournalRecord::Intent` and calls `File::sync_data()`
//!   (`FlushFileBuffers` on Windows) BEFORE the side effect executes.
//! - Each record is written in a single `write_all` call as a JSONL envelope containing
//!   `schema_version` and IEEE `crc32` over the canonical payload.
//! - On crash recovery (`replay()`), a corrupt trailing line is classified as a torn write and
//!   discarded without losing prior committed records; any `Intent` lacking a matching `Outcome`
//!   is returned by `uncommitted_intents()` so the supervisor marks it `UnknownEffect` and freezes
//!   the owning `request_id`.
//! - `Evidence::trust` intentionally has NO `Default` implementation so callers must declare trust.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const JOURNAL_SCHEMA_VERSION: u32 = 1;

/// Explicit trust classification for every piece of evidence (intentionally NO `Default`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    UserIntent,
    ServerPolicy,
    LocalState,
    UntrustedScreen,
    UntrustedDom,
    UntrustedDocument,
}

impl Trust {
    /// Only trusted user/server/local sources may authorize high-risk operations.
    pub fn can_authorize_risk(self) -> bool {
        matches!(
            self,
            Trust::UserIntent | Trust::ServerPolicy | Trust::LocalState
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceSource {
    Wgc,
    PrintWindow,
    Dxgi,
    Gdi,
    Uia,
    WinEvent,
    Ocr,
    Dom,
    AxTree,
    ComDoc,
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Generation {
    pub foreground_gen: u64,
    pub display_gen: u64,
    pub frame_or_dom_id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordBasis {
    ScreenPhysical,
    WindowClientPhysical,
    CssViewport { dpr: f32, ui_offset_y: i32 },
}

/// First-class evidence record binding source, explicit trust, generation, and coordinate basis.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Evidence {
    pub id: u64,
    pub source: EvidenceSource,
    pub trust: Trust,
    pub generation: Generation,
    pub coord: CoordBasis,
    pub redacted: bool,
    pub summary: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    InProcess,
    ComWorkerPhotoshop,
    ComWorkerCorelDraw,
    ComWorkerExcel,
    ComWorkerWord,
    BrowserBridge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeKind {
    Committed,
    NoOp,
    AbortedPrecondition,
    AbortedPolicy,
    FailedTransient,
    UnknownEffect,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JournalRecord {
    Intent {
        txn_id: u64,
        request_id: String,
        step_index: u32,
        action_hash: String,
        precondition_hash: String,
        deadline_ms: u64,
        channel: Channel,
    },
    ChannelStarted {
        txn_id: u64,
        channel: Channel,
    },
    Outcome {
        txn_id: u64,
        outcome: OutcomeKind,
        audit_head: String,
        evidence_ids: Vec<u64>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordHealth {
    Valid,
    TornTailIgnored,
}

#[derive(Debug, Error)]
pub enum JournalError {
    #[error("journal unavailable (fail-closed): {0}")]
    Unavailable(String),
    #[error("journal serialization error: {0}")]
    Serialize(String),
}

#[derive(Debug, Serialize, Deserialize)]
struct JournalEnvelope {
    v: u32,
    crc32: u32,
    payload: String,
}

/// Standard IEEE 802.3 CRC32 (tableless bitwise for minimal binary footprint).
pub fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Thread-safe append-only Write-Ahead Journal backed by a single NTFS file with `FlushFileBuffers`.
pub struct WalJournal {
    path: PathBuf,
    file: Mutex<File>,
}

impl WalJournal {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, JournalError> {
        let p = path.as_ref().to_path_buf();
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| JournalError::Unavailable(format!("create_dir_all: {e}")))?;
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .map_err(|e| JournalError::Unavailable(format!("open {}: {e}", p.display())))?;
        Ok(Self {
            path: p,
            file: Mutex::new(file),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Serialize `record`, write the entire JSONL line in one `write_all` call, and flush to disk
    /// (`FlushFileBuffers` on Windows via `File::sync_data`).
    pub fn append_sync(&self, record: &JournalRecord) -> Result<(), JournalError> {
        let payload =
            serde_json::to_string(record).map_err(|e| JournalError::Serialize(e.to_string()))?;
        let env = JournalEnvelope {
            v: JOURNAL_SCHEMA_VERSION,
            crc32: crc32_ieee(payload.as_bytes()),
            payload,
        };
        let mut line =
            serde_json::to_string(&env).map_err(|e| JournalError::Serialize(e.to_string()))?;
        line.push('\n');

        let mut f = self.file.lock();
        f.write_all(line.as_bytes())
            .map_err(|e| JournalError::Unavailable(format!("write_all: {e}")))?;
        f.sync_data()
            .map_err(|e| JournalError::Unavailable(format!("sync_data/FlushFileBuffers: {e}")))?;
        Ok(())
    }

    /// Replay all valid records from disk, gracefully tolerating a torn final line on crash.
    pub fn replay(&self) -> Result<(Vec<JournalRecord>, usize), JournalError> {
        Self::replay_file(&self.path)
    }

    pub fn replay_file(path: &Path) -> Result<(Vec<JournalRecord>, usize), JournalError> {
        if !path.exists() {
            return Ok((Vec::new(), 0));
        }
        let f = File::open(path)
            .map_err(|e| JournalError::Unavailable(format!("open for replay: {e}")))?;
        let lines: Vec<String> = BufReader::new(f)
            .lines()
            .collect::<Result<_, _>>()
            .map_err(|e| JournalError::Unavailable(format!("read replay lines: {e}")))?;

        let total = lines.len();
        let mut records = Vec::with_capacity(total);
        let mut torn_ignored = 0usize;

        for (idx, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let is_last = idx + 1 == total;
            let parsed = serde_json::from_str::<JournalEnvelope>(trimmed)
                .ok()
                .filter(|env| {
                    env.v == JOURNAL_SCHEMA_VERSION
                        && env.crc32 == crc32_ieee(env.payload.as_bytes())
                })
                .and_then(|env| serde_json::from_str::<JournalRecord>(&env.payload).ok());

            match parsed {
                Some(rec) => records.push(rec),
                None if is_last => {
                    // Crash torn-tail write: discard partial trailing line, preserve prior WAL.
                    torn_ignored += 1;
                }
                None => {
                    return Err(JournalError::Unavailable(format!(
                        "corrupt non-tail journal record at line {}",
                        idx + 1
                    )));
                }
            }
        }
        Ok((records, torn_ignored))
    }

    /// Compute all `(request_id, txn_id)` pairs that recorded `Intent` without a matching `Outcome`
    /// (crashed mid-flight -> must be classified `UnknownEffect` and frozen on recovery).
    pub fn uncommitted_intents(records: &[JournalRecord]) -> Vec<(String, u64)> {
        let mut intents: HashMap<u64, String> = HashMap::new();
        let mut completed: HashSet<u64> = HashSet::new();
        let mut order: Vec<u64> = Vec::new();

        for rec in records {
            match rec {
                JournalRecord::Intent {
                    txn_id, request_id, ..
                } => {
                    if !intents.contains_key(txn_id) {
                        order.push(*txn_id);
                    }
                    intents.insert(*txn_id, request_id.clone());
                }
                JournalRecord::Outcome { txn_id, .. } => {
                    completed.insert(*txn_id);
                }
                JournalRecord::ChannelStarted { .. } => {}
            }
        }

        order
            .into_iter()
            .filter(|id| !completed.contains(id))
            .filter_map(|id| intents.get(&id).map(|req| (req.clone(), id)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wal_journal_recovers_torn_tail_and_flags_100_uncommitted_crashes() {
        let dir = std::env::temp_dir().join(format!("win_cu_wal_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("txn_journal.jsonl");

        let journal = WalJournal::open(&path).unwrap();
        // Simulate 100 transactions: even txn_ids crash after Intent, odd txn_ids commit cleanly.
        for i in 1u64..=100 {
            journal
                .append_sync(&JournalRecord::Intent {
                    txn_id: i,
                    request_id: format!("req-{i}"),
                    step_index: 0,
                    action_hash: format!("hash-{i}"),
                    precondition_hash: "pre-1".into(),
                    deadline_ms: 5000,
                    channel: Channel::InProcess,
                })
                .unwrap();
            if i % 2 == 1 {
                journal
                    .append_sync(&JournalRecord::Outcome {
                        txn_id: i,
                        outcome: OutcomeKind::Committed,
                        audit_head: "deadbeef".into(),
                        evidence_ids: vec![i],
                    })
                    .unwrap();
            }
        }
        // Append a simulated torn write at EOF.
        {
            let mut f = OpenOptions::new().append(true).open(&path).unwrap();
            f.write_all(b"{\"v\":1,\"crc32\":123,\"payload\":\"{trunc")
                .unwrap();
        }

        let (records, torn) = WalJournal::replay_file(&path).unwrap();
        assert_eq!(torn, 1, "torn tail line must be tolerated and counted");
        assert_eq!(records.len(), 150);

        let uncommitted = WalJournal::uncommitted_intents(&records);
        assert_eq!(uncommitted.len(), 50);
        for (req_id, txn_id) in &uncommitted {
            assert_eq!(txn_id % 2, 0);
            assert_eq!(req_id, &format!("req-{txn_id}"));
        }

        assert!(Trust::UserIntent.can_authorize_risk());
        assert!(!Trust::UntrustedDom.can_authorize_risk());
        assert!(!Trust::UntrustedScreen.can_authorize_risk());

        let _ = fs::remove_dir_all(&dir);
    }
}
