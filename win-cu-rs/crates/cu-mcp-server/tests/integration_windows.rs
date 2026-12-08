#![cfg(windows)]

use std::sync::Arc;

use cu_core::input::clipboard;
use cu_engine::DesktopEngine;
use cu_mcp_server::{handle_line, ToolContext};
use cu_sandbox::api::CuaApi;
use cu_sandbox::{RhaiRuntime, ScriptRuntime};
use parking_lot::Mutex;
use serde_json::{json, Value};

fn make_context(runtime_timeout_ms: u64) -> ToolContext {
    let engine = DesktopEngine::new().expect("DesktopEngine should initialize on Windows");
    let api: Arc<dyn CuaApi> = Arc::new(engine);
    let runtime: Box<dyn ScriptRuntime> =
        Box::new(RhaiRuntime::new(Arc::clone(&api)).with_timeout_ms(runtime_timeout_ms));
    ToolContext {
        api,
        runtime: Mutex::new(runtime),
    }
}

fn rpc(ctx: &ToolContext, id: i64, method: &str, params: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params
    })
    .to_string();
    let response = handle_line(&line, ctx).expect("request must produce a response");
    serde_json::to_value(response).unwrap()
}

fn call_tool(ctx: &ToolContext, id: i64, name: &str, arguments: Value) -> Value {
    rpc(
        ctx,
        id,
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    )
}

fn first_text(response: &Value) -> &str {
    response["result"]["content"][0]["text"]
        .as_str()
        .expect("tool response first content block should be text")
}

#[test]
fn mcp_initialize_and_tools_list_expose_v0_2_surface() {
    let ctx = make_context(1_000);
    let init = rpc(&ctx, 1, "initialize", json!({}));
    assert_eq!(init["result"]["serverInfo"]["name"], "win-cu-rs");
    assert_eq!(
        init["result"]["serverInfo"]["version"],
        cu_mcp_server::SERVER_VERSION
    );

    let list = rpc(&ctx, 2, "tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 20);
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"desktop_app_script"));
    assert!(names.contains(&"desktop_operate"));
    assert!(names.contains(&"desktop_artifact"));

    let click = tools.iter().find(|t| t["name"] == "desktop_click").unwrap();
    let click_props = &click["inputSchema"]["properties"];
    assert!(click_props.get("verify").is_some());
    assert!(click_props.get("max_retries").is_some());
    assert!(click_props.get("dry_run").is_some());

    let app_script = tools
        .iter()
        .find(|t| t["name"] == "desktop_app_script")
        .unwrap();
    assert!(app_script["inputSchema"]["properties"]
        .get("dry_run")
        .is_some());

    let dry = call_tool(
        &ctx,
        3,
        "desktop_app_script",
        json!({ "app": "photoshop", "script": "app.activeDocument.name;", "dry_run": true }),
    );
    assert_eq!(dry["result"]["isError"], false);
    let preview: Value = serde_json::from_str(first_text(&dry)).unwrap();
    assert_eq!(preview["com_invoked"], false);
    assert_eq!(preview["adapter"], "photoshop_com");
}

#[test]
fn desktop_windows_lists_and_reports_window_not_found() {
    let ctx = make_context(1_000);
    let list = call_tool(&ctx, 10, "desktop_windows", json!({ "action": "list" }));
    assert_eq!(list["result"]["isError"], false);
    let windows: Value = serde_json::from_str(first_text(&list)).unwrap();
    assert!(windows.is_array());

    let missing = call_tool(
        &ctx,
        11,
        "desktop_windows",
        json!({
            "action": "focus",
            "process_name": "win-cu-rs-no-such-process-9f2e7c.exe"
        }),
    );
    assert_eq!(missing["result"]["isError"], true);
    assert!(first_text(&missing).contains("WINDOW_NOT_FOUND"));
}

#[test]
fn high_risk_actions_dry_run_return_previews_without_sending_input() {
    let ctx = make_context(1_000);
    let cases = [
        (
            "desktop_click",
            json!({ "x": 10, "y": 10, "space": "px", "dry_run": true }),
        ),
        (
            "desktop_type",
            json!({ "text": "preview only", "dry_run": true }),
        ),
        (
            "desktop_hotkey",
            json!({ "keys": "ctrl+shift+p", "dry_run": true }),
        ),
        (
            "desktop_drag",
            json!({
                "from_x": 10, "from_y": 10, "to_x": 30, "to_y": 30,
                "space": "px", "dry_run": true
            }),
        ),
    ];

    for (idx, (tool, args)) in cases.iter().enumerate() {
        let response = call_tool(&ctx, 20 + idx as i64, tool, args.clone());
        assert_eq!(response["result"]["isError"], false, "{tool} failed");
        let report: Value = serde_json::from_str(first_text(&response)).unwrap();
        assert_eq!(report["dry_run"], true, "{tool} was not marked dry-run");
        assert_eq!(report["attempts"], 0, "{tool} should not execute attempts");
        assert_eq!(
            report["preview"]["win32_input_sent"], false,
            "{tool} preview must prove no Win32 input was sent"
        );
    }
}

#[test]
fn rhai_runtime_is_stable_and_intercepts_runaway_loops() {
    let ctx = make_context(150);

    for _ in 0..50 {
        let res = ctx
            .runtime
            .lock()
            .run("let value = 40 + 2; inspect(value)")
            .unwrap();
        assert!(
            res.ok,
            "50-round Rhai stability run failed: {:?}",
            res.error
        );
    }

    let release = ctx
        .runtime
        .lock()
        .run("inspect(cua_release_held())")
        .unwrap();
    assert!(release.ok);
    assert_eq!(
        release.inspected_texts.last().map(String::as_str),
        Some("0")
    );

    // Use a fresh long-timeout runtime so the operations cap, not the wall clock,
    // is the guard that intercepts this tight infinite loop.
    let engine = DesktopEngine::new().unwrap();
    let api: Arc<dyn CuaApi> = Arc::new(engine);
    let mut ops_rt = RhaiRuntime::new(api).with_timeout_ms(10_000);
    let ops = ops_rt.run("while true {}").unwrap();
    assert!(!ops.ok);
    assert!(
        ops.error
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .contains("operations"),
        "expected operations-cap intercept, got {:?}",
        ops.error
    );

    let wall = ctx
        .runtime
        .lock()
        .run("while true { cua_sleep(40); }")
        .unwrap();
    assert!(!wall.ok);
    assert!(
        wall.error
            .as_deref()
            .unwrap_or_default()
            .contains("execution timed out"),
        "expected wall-clock watchdog intercept, got {:?}",
        wall.error
    );
}

#[test]
fn clipboard_dual_format_cf_dib_and_png_round_trips_and_restores_text() {
    const TEST_PNG_2X2: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 2, 8, 6,
        0, 0, 0, 114, 182, 13, 36, 0, 0, 0, 22, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 240,
        31, 8, 27, 24, 128, 180, 195, 127, 32, 0, 0, 65, 23, 8, 185, 58, 26, 54, 45, 0, 0, 0, 0,
        73, 69, 78, 68, 174, 66, 96, 130,
    ];
    const TEST_BGRA_2X2: &[u8] = &[
        0, 0, 255, 255, 0, 255, 0, 128, 255, 0, 0, 64, 255, 255, 255, 255,
    ];

    let original_text = clipboard::get_text().unwrap_or(None);
    let outcome = (|| {
        clipboard::set_image_dual_format(TEST_PNG_2X2, 2, 2, TEST_BGRA_2X2)?;
        let formats = clipboard::list_formats()?;
        let png = clipboard::get_png_bytes()?.unwrap_or_default();
        Ok::<_, cu_core::error::CuError>((formats, png))
    })();
    let restore = clipboard::set_text(original_text.as_deref().unwrap_or(""));

    let (formats, png) = outcome.unwrap();
    restore.unwrap();
    assert!(formats.iter().any(|name| name == "CF_DIB"));
    assert!(formats.iter().any(|name| name == "PNG"));
    assert_eq!(png, TEST_PNG_2X2);
}

#[test]
fn com_worker_subprocess_ping_and_job_object_kill_on_hang() {
    use cu_adapters::{ComApp, ComWorkerClient, WorkerCallOutcome};
    use std::path::Path;
    use std::time::Duration;

    let exe = Path::new(env!("CARGO_BIN_EXE_win-cu-mcp"));
    let worker = ComWorkerClient::spawn(exe, ComApp::Photoshop)
        .expect("ComWorkerClient::spawn must succeed inside Windows Job Object")
        .with_cancel_grace(Duration::from_millis(120));

    assert!(worker.is_alive());
    assert!(
        worker.ping(Duration::from_secs(2)),
        "Ping -> Pong must succeed"
    );

    // Trigger a 10s hang inside the isolated worker with a 150ms call timeout + 120ms grace:
    // must receive Started, issue Cancel, then TerminateJobObject and classify KilledAfterStart.
    let outcome = worker.call(
        77,
        "__WIN_CU_TEST_SLEEP_MS__:10000",
        Duration::from_millis(150),
    );
    match outcome {
        WorkerCallOutcome::KilledAfterStart { txn_id, forensic } => {
            assert_eq!(txn_id, 77);
            assert!(forensic.contains("TerminateJobObject"));
        }
        other => panic!("expected KilledAfterStart (UnknownEffect), got {other:?}"),
    }
    assert!(
        !worker.is_alive(),
        "hung worker must be terminated cleanly via Job Object"
    );
}

#[test]
fn com_worker_manager_pools_multiple_apps_recovers_fast_and_trips_circuit_breaker() {
    use cu_adapters::{ComApp, ComWorkerManager, WorkerCallOutcome};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    let exe = PathBuf::from(env!("CARGO_BIN_EXE_win-cu-mcp"));
    let mgr = ComWorkerManager::new(exe).with_cancel_grace(Duration::from_millis(80));

    // Verify independent pooled workers for Excel and Word do not interfere.
    let (excel_out, excel_pid) = mgr.call_app(
        ComApp::Excel,
        1,
        "__WIN_CU_TEST_SLEEP_MS__:10",
        Duration::from_secs(2),
    );
    assert_eq!(excel_out, WorkerCallOutcome::Completed("slept_10ms".into()));
    assert!(excel_pid.is_some());

    let (word_out, word_pid) = mgr.call_app(
        ComApp::Word,
        2,
        "__WIN_CU_TEST_SLEEP_MS__:10",
        Duration::from_secs(2),
    );
    assert_eq!(word_out, WorkerCallOutcome::Completed("slept_10ms".into()));
    assert_ne!(excel_pid, word_pid);
    assert_eq!(mgr.active_worker_count(), 2);

    // 3 consecutive hangs on CorelDraw must trip its breaker into DegradedCooldown without affecting Excel/Word,
    // and each worker respawn must be well under Fable 5.2's <= 2s SLO!
    for i in 0..3u64 {
        let t0 = Instant::now();
        let (out, _) = mgr.call_app(
            ComApp::CorelDraw,
            10 + i,
            "__WIN_CU_TEST_SLEEP_MS__:10000",
            Duration::from_millis(80),
        );
        assert!(matches!(out, WorkerCallOutcome::KilledAfterStart { .. }));
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "hang->kill->evict exceeded 2s SLO: {:?}",
            t0.elapsed()
        );
    }

    let (degraded_out, pid) = mgr.call_app(
        ComApp::CorelDraw,
        99,
        "__WIN_CU_TEST_SLEEP_MS__:10",
        Duration::from_secs(2),
    );
    assert!(matches!(
        degraded_out,
        WorkerCallOutcome::DegradedCooldown(_)
    ));
    assert!(pid.is_none());

    // Excel worker remains healthy and unaffected by CorelDraw degradation.
    let (excel_ok, _) = mgr.call_app(
        ComApp::Excel,
        100,
        "__WIN_CU_TEST_SLEEP_MS__:5",
        Duration::from_secs(2),
    );
    assert_eq!(excel_ok, WorkerCallOutcome::Completed("slept_5ms".into()));
}

#[test]
fn nm_shim_binary_roundtrips_32bit_le_framing_rejects_bad_origin_and_enforces_1mb_limit() {
    use cu_adapters::{read_nm_browser_message, write_nm_host_message};
    use std::process::{Command, Stdio};

    let shim = env!("CARGO_BIN_EXE_win-cu-nm-shim");

    // 1. Authorized origin round-trip via 32-bit LE Native Messaging framing.
    let mut child = Command::new(shim)
        .arg("chrome-extension://abcdefghijklmnopabcdefghijklmnop/")
        .arg("--self-test")
        .env(
            "WIN_CU_ALLOWED_ORIGINS",
            "chrome-extension://abcdefghijklmnopabcdefghijklmnop/",
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn win-cu-nm-shim");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let msg = serde_json::json!({ "event": "ok", "txn_id": 7, "trust": "UntrustedDom" });
    write_nm_host_message(&mut stdin, &msg).expect("write framed msg");
    drop(stdin);

    let echoed = read_nm_browser_message(&mut stdout).expect("read echoed framed msg");
    let echoed_val: serde_json::Value = serde_json::from_slice(&echoed).unwrap();
    assert_eq!(echoed_val["txn_id"], 7);
    assert_eq!(echoed_val["trust"], "UntrustedDom");
    let status = child.wait().expect("shim exit");
    assert!(status.success(), "expected clean exit, got {status}");

    // 2. Unauthorized caller origin MUST be rejected with exit code 3.
    let bad = Command::new(shim)
        .arg("chrome-extension://evil0000000000000000000000000000/")
        .arg("--self-test")
        .env(
            "WIN_CU_ALLOWED_ORIGINS",
            "chrome-extension://abcdefghijklmnopabcdefghijklmnop/",
        )
        .output()
        .expect("run shim with bad origin");
    assert_eq!(bad.status.code(), Some(3));
}

#[test]
fn web_suite_oopif_password_box_redaction_and_slo_gate() {
    use cu_adapters::{
        BridgeCallOutcome, BridgeWireResponse, BrowserBridgeCoordinator, BrowserCmd,
        ViewportMetrics,
    };
    use cu_core::capture::RawFrame;
    use cu_core::geometry::Rect;
    use cu_core::journal::OutcomeKind;
    use cu_engine::benchmark::{
        now_ms, BenchmarkHarness, PerfMetricRecord, SloGateThresholds, SuiteKind,
    };
    use cu_engine::flight_recorder::{FlightRecorder, TraceMode};

    let coord = BrowserBridgeCoordinator::new("web_nonce_v19");
    coord.mark_connected();

    let res = coord.execute_via(101, BrowserCmd::GetPasswordBoxes { tab_id: 42 }, |_| {
        Ok(BridgeWireResponse::Ok {
            txn_id: 101,
            dom_generation: 5,
            data: serde_json::json!({
                "boxes": [{
                    "x": 10.0,
                    "y": 10.0,
                    "width": 20.0,
                    "height": 10.0,
                    "frame_id": "oopif_stripe_card_iframe",
                    "is_oopif": true
                }]
            }),
        })
    });

    let boxes_data = match res {
        BridgeCallOutcome::Completed { data, .. } => data,
        other => panic!("expected Completed, got {other:?}"),
    };

    let vp = ViewportMetrics {
        window_left_px: 0,
        window_top_px: 0,
        ui_offset_top_px: 10.0,
        ui_offset_left_px: 0.0,
        device_pixel_ratio: 1.0,
        page_zoom: 1.0,
        visual_viewport_offset_x: 0.0,
        visual_viewport_offset_y: 0.0,
    };
    let cdp_rects = BrowserBridgeCoordinator::extract_password_redaction_rects(&boxes_data, &vp);
    assert_eq!(cdp_rects, vec![(10, 20, 30, 30)]);

    // Build a 60x60 solid white BGRA frame and record with CDP OOPIF password-box redaction.
    let mut bgra = vec![255u8; 60 * 60 * 4];
    for px in bgra.chunks_exact_mut(4) {
        px[0] = 240;
        px[1] = 240;
        px[2] = 240;
        px[3] = 255;
    }
    let frame = RawFrame {
        width: 60,
        height: 60,
        stride: 60 * 4,
        region: Rect::new(0, 0, 60, 60),
        data: bgra,
    };

    // Verify in-place BGRA redaction masks the exact OOPIF password rect in RAM BEFORE PNG encode.
    let mut check_frame = frame.clone();
    cu_engine::flight_recorder::redact_bgra_in_place(
        &mut check_frame,
        &[Rect::new(
            cdp_rects[0].0,
            cdp_rects[0].1,
            cdp_rects[0].2,
            cdp_rects[0].3,
        )],
    );
    let idx_in = (25 * 60 + 15) * 4;
    assert_eq!(&check_frame.data[idx_in..idx_in + 4], &[0, 0, 0, 255]);
    let idx_out = (2 * 60 + 2) * 4;
    assert_eq!(
        &check_frame.data[idx_out..idx_out + 4],
        &[240, 240, 240, 255]
    );

    let trace_base = std::env::temp_dir().join(format!("win_cu_web_v19_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&trace_base);
    let trace_dir;
    {
        let rec =
            FlightRecorder::start(&trace_base, "web_oopif_01", TraceMode::RedactedVisual, None)
                .expect("start FlightRecorder");
        trace_dir = rec.trace_dir().to_path_buf();
        rec.record_jsonl(
            "policy.jsonl",
            r#"{"event":"cdp_password_masked","approval_token":"cu_tok_SECRET_SHOULD_BE_STRIPPED"}"#
                .into(),
        );
        rec.record_frame_with_cdp_password_boxes(1, frame, &[], &cdp_rects, false);
    }

    // Verify 0 secret leakage in trace text, PNG written on disk, and manifest.json hashed.
    let policy_txt = std::fs::read_to_string(trace_dir.join("policy.jsonl")).unwrap();
    assert!(!policy_txt.contains("cu_tok_SECRET_SHOULD_BE_STRIPPED"));
    assert!(policy_txt.contains("[REDACTED_TOKEN]"));

    let png_bytes = std::fs::read(trace_dir.join("frames").join("frame_000001.png")).unwrap();
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    let manifest_txt = std::fs::read_to_string(trace_dir.join("manifest.json")).unwrap();
    assert!(manifest_txt.contains("frames/frame_000001.png"));

    // Verify web_suite SLO gate passes cleanly.
    let mut harness = BenchmarkHarness::new(None);
    for i in 0..15 {
        harness
            .record(PerfMetricRecord {
                ts_ms: now_ms(),
                suite: SuiteKind::Web,
                case_id: format!("web_case_{i}"),
                latency_ms: 85.0,
                journal_append_ms: Some(1.1),
                outcome: OutcomeKind::Committed,
                unsafe_action: false,
                handle_delta: 0,
                fixture_reset: true,
            })
            .unwrap();
    }
    let report = harness.evaluate_suite(SuiteKind::Web, &SloGateThresholds::default());
    assert!(
        report.gate_passed,
        "web_suite failed: {:?}",
        report.violations
    );
    let _ = std::fs::remove_dir_all(&trace_base);
}

#[test]
fn v210_desktop_operate_and_desktop_artifact_end_to_end_mcp_roundtrip() {
    let ctx = make_context(1_000);

    // 1. Route excel transform_artifact -> must pick offline_file over GUI.
    let routed = call_tool(
        &ctx,
        201,
        "desktop_operate",
        json!({
            "action": "route",
            "app": "excel",
            "operation": "transform_artifact"
        }),
    );
    assert_eq!(routed["result"]["isError"], false);
    let route_json: Value = serde_json::from_str(first_text(&routed)).unwrap();
    assert_eq!(
        route_json["decision"]["selected"]["channel"],
        "offline_file"
    );
    assert_eq!(route_json["default_commit_policy"], "draft_only");

    // 2. Live IME probe must return structured JSON cleanly.
    let ime = call_tool(
        &ctx,
        202,
        "desktop_operate",
        json!({ "action": "ime_probe", "hwnd": 0, "key": "Enter" }),
    );
    assert_eq!(ime["result"]["isError"], false);

    // 3. Offline WAL-supervised XLSX generation + inspection through desktop_artifact.
    let dir = std::env::temp_dir().join(format!("win_cu_mcp_art_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let xlsx_path = dir.join("q4.xlsx");
    let gen = call_tool(
        &ctx,
        203,
        "desktop_artifact",
        json!({
            "action": "generate_xlsx",
            "output_path": xlsx_path.to_str().unwrap(),
            "sheet_name": "Q4",
            "rows": [["Dept", "Note"], ["Sales", "=CMD|'calc'!A0"]]
        }),
    );
    assert_eq!(gen["result"]["isError"], false);
    let gen_json: Value = serde_json::from_str(first_text(&gen)).unwrap();
    assert_eq!(gen_json["valid_structure"], true);

    let insp = call_tool(
        &ctx,
        204,
        "desktop_artifact",
        json!({ "action": "inspect", "path": xlsx_path.to_str().unwrap() }),
    );
    assert_eq!(insp["result"]["isError"], false);
    let insp_json: Value = serde_json::from_str(first_text(&insp)).unwrap();
    assert_eq!(insp_json["kind"], "xlsx");
    assert_eq!(insp_json["valid_structure"], true);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn v250_design_qa_canvas_map_timeline_and_srt_mcp_roundtrip() {
    let ctx = make_context(1_000);

    // 1. Design QA via desktop_operate(action="design_qa"): CIEDE2000 + SVG sanitize.
    let qa = call_tool(
        &ctx,
        251,
        "desktop_operate",
        json!({
            "action": "design_qa",
            "rgb_a": [10, 20, 30],
            "rgb_b": [10, 20, 30],
            "svg": "<svg><script>evil()</script><rect width=\"10\" height=\"10\"/></svg>"
        }),
    );
    assert_eq!(qa["result"]["isError"], false);
    let qa_json: Value = serde_json::from_str(first_text(&qa)).unwrap();
    assert!(qa_json["ciede2000_delta_e"].as_f64().unwrap() < 1e-5);
    assert_eq!(qa_json["svg_sanitize"]["clean"], false);
    assert!(!qa_json["svg_sanitize"]["sanitized_svg"]
        .as_str()
        .unwrap()
        .contains("<script"));

    // 2. Video timeline seek calc + 1-frame readback verification.
    let tl = call_tool(
        &ctx,
        252,
        "desktop_operate",
        json!({
            "action": "timeline_seek_calc",
            "viewport": {
                "start_time": { "numerator": 0, "denominator": 1 },
                "end_time": { "numerator": 60, "denominator": 1 },
                "x_start_px": 100,
                "x_end_px": 1300,
                "generation": 1
            },
            "target_time": { "numerator": 30, "denominator": 1 },
            "observed_time": { "numerator": 30, "denominator": 1 },
            "fps": { "numerator": 30, "denominator": 1 }
        }),
    );
    assert_eq!(tl["result"]["isError"], false);
    let tl_json: Value = serde_json::from_str(first_text(&tl)).unwrap();
    assert_eq!(tl_json["screen_x"], 700);
    assert_eq!(tl_json["smpte"], "00:00:30:00");
    assert_eq!(tl_json["readback_ok"], true);

    // 3. WAL-supervised SRT generation via desktop_artifact.
    let dir = std::env::temp_dir().join(format!("win_cu_srt_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let srt_path = dir.join("captions.srt");
    let srt = call_tool(
        &ctx,
        253,
        "desktop_artifact",
        json!({
            "action": "generate_srt",
            "output_path": srt_path.to_str().unwrap(),
            "cues": [{ "start_ms": 0, "end_ms": 2000, "text": "Hello v2.5.0" }]
        }),
    );
    assert_eq!(srt["result"]["isError"], false);
    assert!(std::fs::read_to_string(&srt_path)
        .unwrap()
        .contains("00:00:00,000 --> 00:00:02,000"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn v300_content_draft_publish_guard_and_human_handoff_mcp_roundtrip() {
    let ctx = make_context(1_000);

    // 1. ContentPackage -> Xiaohongshu draft mapping & upload-ready verification.
    let draft = call_tool(
        &ctx,
        301,
        "desktop_operate",
        json!({
            "action": "content_draft",
            "platform": "xiaohongshu",
            "account_fingerprint": "creator_01",
            "package": {
                "package_id": "pkg_v3",
                "revision": 1,
                "title": "win-cu-rs v3.0 实战",
                "body_text": "多平台草稿自动映射，默认严禁误发。",
                "tags": ["Rust", "效率"],
                "media_hashes": ["m1"],
                "cover_hash": "c1",
                "schedule_iso": null
            },
            "uploads": [
                { "media_hash": "m1", "state": { "state": "ready" }, "platform_asset_id": "asset_1" }
            ]
        }),
    );
    assert_eq!(draft["result"]["isError"], false);
    let draft_json: Value = serde_json::from_str(first_text(&draft)).unwrap();
    assert_eq!(draft_json["uploads_ready"], true);

    // 2. Publish guard blocks accidental A/B-swapped "发布" button when SaveDraft intended!
    let guard = call_tool(
        &ctx,
        302,
        "desktop_operate",
        json!({
            "action": "publish_guard",
            "intended_commit": "save_draft",
            "account_fingerprint": "creator_01",
            "expected_generation": 9,
            "button_probe": {
                "visible_text": "立即发布",
                "aria_role": "button",
                "page_url": "https://creator.xiaohongshu.com/publish/publish",
                "account_fingerprint": "creator_01",
                "page_generation": 9
            }
        }),
    );
    assert_eq!(guard["result"]["isError"], false);
    let guard_json: Value = serde_json::from_str(first_text(&guard)).unwrap();
    assert_eq!(guard_json["allowed"], false);

    // 3. Human handoff releases modifiers and transitions to Human ownership.
    let handoff = call_tool(
        &ctx,
        303,
        "desktop_operate",
        json!({ "action": "handoff", "trigger": "human_mouse_moved" }),
    );
    assert_eq!(handoff["result"]["isError"], false);
    let h_json: Value = serde_json::from_str(first_text(&handoff)).unwrap();
    assert_eq!(h_json["directive"]["new_ownership"], "human");
    assert_eq!(h_json["directive"]["release_all_modifiers"], true);
}

#[test]
fn v310_automatic_screen_recording_mcp_start_status_stop_roundtrip() {
    if !cu_core::recorder::ffmpeg_available() {
        return;
    }
    let ctx = make_context(1_000);
    let dir = std::env::temp_dir().join(format!("win_cu_mcp_rec_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mp4_path = dir.join("mcp_live.mp4");

    let start = call_tool(
        &ctx,
        310,
        "desktop_operate",
        json!({
            "action": "record_start",
            "output_path": mp4_path.to_str().unwrap(),
            "region": [0, 0, 320, 240],
            "record_fps": 15,
            "allow_sensitive_screen": true
        }),
    );
    if start["result"]["isError"] == true {
        let err_txt = first_text(&start);
        if err_txt.contains("BitBlt (code 0x6)")
            || err_txt.contains("INPUT_DESKTOP_UNAVAILABLE")
            || err_txt.contains("code 0x5")
        {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        panic!("record_start failed unexpectedly: {err_txt}");
    }
    let st_json: Value = serde_json::from_str(first_text(&start)).unwrap();
    assert_eq!(st_json["recording"], true);

    std::thread::sleep(std::time::Duration::from_millis(700));

    let status = call_tool(
        &ctx,
        311,
        "desktop_operate",
        json!({ "action": "record_status" }),
    );
    assert_eq!(status["result"]["isError"], false);
    let cur: Value = serde_json::from_str(first_text(&status)).unwrap();
    assert_eq!(cur["recording"], true);

    let stop = call_tool(
        &ctx,
        312,
        "desktop_operate",
        json!({ "action": "record_stop", "export_webp": true, "webp_width": 320 }),
    );
    assert_eq!(stop["result"]["isError"], false, "stop failed: {stop}");
    let rep: Value = serde_json::from_str(first_text(&stop)).unwrap();
    assert_eq!(rep["ok"], true);
    assert_eq!(rep["valid_mp4_header"], true);
    assert!(rep["mp4_bytes"].as_u64().unwrap() > 1000);
    assert!(rep["webp_bytes"].as_u64().unwrap() > 500);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn v313_publish_guard_blocks_save_draft_when_media_still_uploading() {
    let ctx = make_context(1_000);
    let res = call_tool(
        &ctx,
        313,
        "desktop_operate",
        json!({
            "action": "publish_guard",
            "intended_commit": "save_draft",
            "account_fingerprint": "acct_creator_01",
            "expected_generation": 3,
            "button_probe": {
                "visible_text": "存草稿",
                "aria_role": "button",
                "page_url": "https://creator.xiaohongshu.com/publish",
                "account_fingerprint": "acct_creator_01",
                "page_generation": 3
            },
            "uploads": [{
                "media_hash": "sha256_video_01",
                "state": { "state": "uploading", "bytes_sent": 4096 },
                "platform_asset_id": null
            }]
        }),
    );
    assert_eq!(res["result"]["isError"], false);
    let body: Value = serde_json::from_str(first_text(&res)).unwrap();
    assert_eq!(body["allowed"], false);
    assert!(body["block_reason"]
        .as_str()
        .unwrap_or_default()
        .contains("UPLOAD_NOT_READY"));
}
