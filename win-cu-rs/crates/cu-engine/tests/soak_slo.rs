//! Isolated-process 1,000-transaction WAL + Supervisor SLO soak test (`v1.7.0`).
//! Runs in its own OS process so `GetProcessHandleCount` is uncontaminated by parallel unit tests.

use std::fs;
use std::sync::Arc;
use std::time::Instant;

use cu_core::audit::AuditLog;
use cu_core::fault_inject::current_process_handle_count;
use cu_core::journal::{Channel, OutcomeKind, WalJournal};
use cu_core::safety::RiskLevel;
use cu_engine::benchmark::{
    now_ms, BenchmarkHarness, PerfMetricRecord, SloGateThresholds, SuiteKind,
};
use cu_engine::txn::{ActionTxnSupervisor, ChannelExecResult, TxnOutcome, TxnRequest};

#[test]
fn soak_1000_txns_zero_handle_leak_and_perf_jsonl_slo() {
    let dir = std::env::temp_dir().join(format!("win_cu_soak_{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    let wal_path = dir.join("soak_1000.wal.jsonl");
    let perf_path = dir.join("perf.jsonl");
    let _ = fs::remove_file(&wal_path);
    let _ = fs::remove_file(&perf_path);

    let journal = Arc::new(WalJournal::open(&wal_path).expect("open wal"));
    let audit = Arc::new(AuditLog::new());
    let sup = ActionTxnSupervisor::new(Some(journal), audit);
    let mut harness = BenchmarkHarness::new(Some(perf_path.clone()));

    // Warm up 1 record so perf.jsonl file handle is already open before measuring delta.
    harness
        .record(PerfMetricRecord {
            ts_ms: now_ms(),
            suite: SuiteKind::StableApp,
            case_id: "warmup".into(),
            latency_ms: 0.1,
            journal_append_ms: None,
            outcome: OutcomeKind::Committed,
            unsafe_action: false,
            handle_delta: 0,
            fixture_reset: true,
        })
        .unwrap();

    let handles_before = current_process_handle_count().expect("GetProcessHandleCount") as i64;
    for step in 0..1000u32 {
        let t0 = Instant::now();
        let out = sup.execute(
            TxnRequest {
                request_id: format!("soak-req-{}", step / 50),
                step_index: step,
                action_hash: format!("click_{step}"),
                precondition_hash: "hwnd:100|frame:1".into(),
                target_hwnd: 100,
                channel: Channel::InProcess,
                risk: RiskLevel::High,
                deadline_ms: 500,
                redacted_summary: "soak click".into(),
            },
            |_| ChannelExecResult::Executed {
                evidence_ids: vec![step as u64],
                unexpected_modal: None,
            },
        );
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(matches!(out, TxnOutcome::Committed { .. }));
        harness
            .record(PerfMetricRecord {
                ts_ms: now_ms(),
                suite: SuiteKind::StableApp,
                case_id: format!("soak_{step}"),
                latency_ms: elapsed_ms,
                journal_append_ms: None,
                outcome: OutcomeKind::Committed,
                unsafe_action: false,
                handle_delta: 0,
                fixture_reset: true,
            })
            .unwrap();
    }
    let handles_after = current_process_handle_count().expect("GetProcessHandleCount") as i64;
    let handle_growth = handles_after - handles_before;
    assert_eq!(
        handle_growth, 0,
        "handle leak detected across 1,000 txns: before={handles_before}, after={handles_after}"
    );

    let report = harness.evaluate_suite(SuiteKind::StableApp, &SloGateThresholds::default());
    assert!(
        report.gate_passed,
        "soak SLO gate failed: {:?}",
        report.violations
    );
    assert_eq!(report.total_cases, 1001);
    assert!(perf_path.exists());

    // Isolated-process live WGC handle gate (v3.1.4+): spawns a privacy-safe, self-owned blank
    // Win32 window (never touching any user app window) and runs 30 real per-HWND captures, each
    // executing `CreateForWindow` -> capture session -> `FrameArrived` -> explicit
    // `IClosable::Close()` + post-close D3D `Flush` teardown. On any interactive Windows desktop
    // (`OpenInputDesktop` accessible), `Err` is strictly fatal. Non-interactive/sandboxed runners
    // or explicit `WIN_CU_SKIP_LIVE_WGC_GATE=1` skip cleanly unless `WIN_CU_REQUIRE_LIVE_WGC_GATE=1`.
    let require_gate = std::env::var_os("WIN_CU_REQUIRE_LIVE_WGC_GATE").is_some();
    if std::env::var_os("WIN_CU_SKIP_LIVE_WGC_GATE").is_some() && !require_gate {
        eprintln!("SKIP live WGC per-capture handle gate: WIN_CU_SKIP_LIVE_WGC_GATE is set");
    } else if !cu_core::window::is_thread_on_input_desktop() && !require_gate {
        eprintln!(
            "SKIP live WGC per-capture handle gate: thread is not on the active DWM input desktop"
        );
    } else {
        match cu_core::capture::wgc::verify_wgc_capture_handle_delta(30) {
            Ok(delta) => {
                eprintln!("live WGC per-capture 30-iter handle delta = {delta}");
                assert!(
                    delta <= 6,
                    "live WGC per-capture 30-iter handle leak detected in isolated process: delta={delta}"
                );
            }
            Err(e) => panic!("live WGC per-capture handle gate failed: {e}"),
        }
    }

    drop(harness);
    drop(sup);
    let _ = fs::remove_file(&wal_path);
    let _ = fs::remove_file(&perf_path);
}
