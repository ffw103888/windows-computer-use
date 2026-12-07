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
    assert_eq!(tools.len(), 18);
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"desktop_app_script"));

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
