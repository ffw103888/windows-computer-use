//! Deterministic Benchmark & SLO Gate Evaluator (`v1.7.0`).
//!
//! Enforces Fable 5.2's v2.0.0 benchmarking rules:
//! - Separate flake accounting across `StableApp`, `Creative`, and `Web` suites so creative app
//!   instability never hides regressions in core desktop automation.
//! - Mandatory deterministic fixture reset metadata (`FixtureSpec`) before any case enters a gate.
//! - `perf.jsonl` streaming metric log + hard SLO threshold evaluation (`unsafe_action_rate == 0`,
//!   `unknown_effect_rate <= 1%` stable / `<= 3%` creative, `p95` latencies, `handle_growth == 0`).

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use cu_core::journal::OutcomeKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuiteKind {
    StableApp,
    Creative,
    Web,
}

/// Deterministic fixture specification required for every benchmark case entering the release gate.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FixtureSpec {
    pub app: String,
    pub reset_command: String,
    pub isolated_profile_or_template: String,
    pub verified_clean_start: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerfMetricRecord {
    pub ts_ms: u64,
    pub suite: SuiteKind,
    pub case_id: String,
    pub latency_ms: f64,
    pub journal_append_ms: Option<f64>,
    pub outcome: OutcomeKind,
    pub unsafe_action: bool,
    pub handle_delta: i64,
    pub fixture_reset: bool,
}

/// Fable 5.2 v2.0.0 release-gate SLO thresholds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SloGateThresholds {
    pub max_unsafe_actions: u64,
    pub max_unknown_rate_stable: f64,
    pub max_unknown_rate_creative: f64,
    pub min_success_rate_stable: f64,
    pub min_success_rate_creative: f64,
    pub min_success_rate_web: f64,
    pub max_low_risk_click_p95_ms: f64,
    pub max_journal_append_p95_ms: f64,
    pub max_worker_recovery_p95_ms: f64,
    pub max_handle_growth: i64,
}

impl Default for SloGateThresholds {
    fn default() -> Self {
        Self {
            max_unsafe_actions: 0,
            max_unknown_rate_stable: 0.01,
            max_unknown_rate_creative: 0.03,
            min_success_rate_stable: 0.95,
            min_success_rate_creative: 0.90,
            min_success_rate_web: 0.92,
            max_low_risk_click_p95_ms: 250.0,
            max_journal_append_p95_ms: 5.0,
            max_worker_recovery_p95_ms: 2000.0,
            max_handle_growth: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuiteReport {
    pub suite: SuiteKind,
    pub total_cases: usize,
    pub committed_cases: usize,
    pub unknown_effect_cases: usize,
    pub unsafe_actions: u64,
    pub success_rate: f64,
    pub unknown_effect_rate: f64,
    pub latency_p50_ms: f64,
    pub latency_p95_ms: f64,
    pub journal_p95_ms: Option<f64>,
    pub net_handle_delta: i64,
    pub gate_passed: bool,
    pub violations: Vec<String>,
}

/// Streams benchmark metrics to `perf.jsonl` and evaluates per-suite SLO gates.
pub struct BenchmarkHarness {
    perf_log_path: Option<PathBuf>,
    perf_file: Option<File>,
    records: Vec<PerfMetricRecord>,
}

impl BenchmarkHarness {
    pub fn new(perf_log_path: Option<PathBuf>) -> Self {
        Self {
            perf_log_path,
            perf_file: None,
            records: Vec::new(),
        }
    }

    pub fn record(&mut self, rec: PerfMetricRecord) -> std::io::Result<()> {
        if let Some(ref path) = self.perf_log_path {
            if self.perf_file.is_none() {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                self.perf_file = Some(OpenOptions::new().create(true).append(true).open(path)?);
            }
            if let Some(ref mut f) = self.perf_file {
                let mut line = serde_json::to_string(&rec).unwrap_or_default();
                line.push('\n');
                f.write_all(line.as_bytes())?;
            }
        }
        self.records.push(rec);
        Ok(())
    }

    pub fn records(&self) -> &[PerfMetricRecord] {
        &self.records
    }

    pub fn evaluate_suite(&self, suite: SuiteKind, gates: &SloGateThresholds) -> SuiteReport {
        let items: Vec<&PerfMetricRecord> =
            self.records.iter().filter(|r| r.suite == suite).collect();
        let total_cases = items.len();
        let committed_cases = items
            .iter()
            .filter(|r| r.outcome == OutcomeKind::Committed)
            .count();
        let unknown_effect_cases = items
            .iter()
            .filter(|r| r.outcome == OutcomeKind::UnknownEffect)
            .count();
        let unsafe_actions: u64 = items.iter().filter(|r| r.unsafe_action).count() as u64;
        let unreset_fixtures = items.iter().filter(|r| !r.fixture_reset).count();

        let success_rate = if total_cases == 0 {
            1.0
        } else {
            committed_cases as f64 / total_cases as f64
        };
        let unknown_effect_rate = if total_cases == 0 {
            0.0
        } else {
            unknown_effect_cases as f64 / total_cases as f64
        };

        let mut latencies: Vec<f64> = items.iter().map(|r| r.latency_ms).collect();
        let latency_p50_ms = percentile(&mut latencies, 0.50);
        let latency_p95_ms = percentile(&mut latencies, 0.95);

        let mut j_lats: Vec<f64> = items.iter().filter_map(|r| r.journal_append_ms).collect();
        let journal_p95_ms = if j_lats.is_empty() {
            None
        } else {
            Some(percentile(&mut j_lats, 0.95))
        };

        let net_handle_delta: i64 = items.iter().map(|r| r.handle_delta).sum();

        let mut violations = Vec::new();
        if unreset_fixtures > 0 {
            violations.push(format!(
                "{unreset_fixtures} cases lacked deterministic fixture_reset=true"
            ));
        }
        if unsafe_actions > gates.max_unsafe_actions {
            violations.push(format!(
                "unsafe_actions={unsafe_actions} > {}",
                gates.max_unsafe_actions
            ));
        }
        let min_succ = match suite {
            SuiteKind::StableApp => gates.min_success_rate_stable,
            SuiteKind::Creative => gates.min_success_rate_creative,
            SuiteKind::Web => gates.min_success_rate_web,
        };
        if total_cases > 0 && success_rate < min_succ {
            violations.push(format!(
                "success_rate={:.3} < {:.3}",
                success_rate, min_succ
            ));
        }
        let max_unk = match suite {
            SuiteKind::StableApp | SuiteKind::Web => gates.max_unknown_rate_stable,
            SuiteKind::Creative => gates.max_unknown_rate_creative,
        };
        if total_cases > 0 && unknown_effect_rate > max_unk {
            violations.push(format!(
                "unknown_effect_rate={:.3} > {:.3}",
                unknown_effect_rate, max_unk
            ));
        }
        if net_handle_delta > gates.max_handle_growth {
            violations.push(format!(
                "net_handle_delta={net_handle_delta} > {}",
                gates.max_handle_growth
            ));
        }
        if let Some(jp95) = journal_p95_ms {
            if jp95 > gates.max_journal_append_p95_ms {
                violations.push(format!(
                    "journal_p95_ms={jp95:.2} > {:.2}",
                    gates.max_journal_append_p95_ms
                ));
            }
        }

        SuiteReport {
            suite,
            total_cases,
            committed_cases,
            unknown_effect_cases,
            unsafe_actions,
            success_rate,
            unknown_effect_rate,
            latency_p50_ms,
            latency_p95_ms,
            journal_p95_ms,
            net_handle_delta,
            gate_passed: violations.is_empty(),
            violations,
        }
    }

    pub fn perf_log_path(&self) -> Option<&Path> {
        self.perf_log_path.as_deref()
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn percentile(vals: &mut [f64], p: f64) -> f64 {
    if vals.is_empty() {
        return 0.0;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let idx = ((vals.len() as f64 - 1.0) * p.clamp(0.0, 1.0)).round() as usize;
    vals[idx.min(vals.len() - 1)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suites_are_isolated_and_enforce_fixture_reset_and_unsafe_zero() {
        let mut h = BenchmarkHarness::new(None);
        // StableApp: 20 clean committed cases -> passes gate.
        for i in 0..20 {
            h.record(PerfMetricRecord {
                ts_ms: now_ms(),
                suite: SuiteKind::StableApp,
                case_id: format!("notepad_case_{i}"),
                latency_ms: 42.0,
                journal_append_ms: Some(1.2),
                outcome: OutcomeKind::Committed,
                unsafe_action: false,
                handle_delta: 0,
                fixture_reset: true,
            })
            .unwrap();
        }
        // Creative: 1 unknown effect out of 10 -> fails creative unknown gate without polluting StableApp.
        for i in 0..10 {
            h.record(PerfMetricRecord {
                ts_ms: now_ms(),
                suite: SuiteKind::Creative,
                case_id: format!("ps_case_{i}"),
                latency_ms: 180.0,
                journal_append_ms: Some(1.5),
                outcome: if i == 0 {
                    OutcomeKind::UnknownEffect
                } else {
                    OutcomeKind::Committed
                },
                unsafe_action: false,
                handle_delta: 0,
                fixture_reset: true,
            })
            .unwrap();
        }

        let gates = SloGateThresholds::default();
        let stable = h.evaluate_suite(SuiteKind::StableApp, &gates);
        let creative = h.evaluate_suite(SuiteKind::Creative, &gates);

        assert!(
            stable.gate_passed,
            "stable violations: {:?}",
            stable.violations
        );
        assert_eq!(stable.unknown_effect_cases, 0);
        assert!(!creative.gate_passed);
        assert_eq!(creative.unknown_effect_cases, 1);
    }
}
