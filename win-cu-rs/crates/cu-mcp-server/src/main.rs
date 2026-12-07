//! `win-cu-mcp.exe`: Single-binary native Rust MCP server for Windows Computer Use.

use std::io;
use std::sync::Arc;

use parking_lot::Mutex;
use tracing_subscriber::EnvFilter;

use cu_engine::DesktopEngine;
use cu_sandbox::api::CuaApi;
use cu_sandbox::{RhaiRuntime, ScriptRuntime};

use cu_mcp_server::{run_stdio, ToolContext};

fn maybe_run_com_worker() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    if !args.iter().any(|a| a == "--com-worker") {
        return None;
    }
    let mut app_str = None;
    let mut parent_pid: u32 = 0;
    let mut nonce = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--app" if i + 1 < args.len() => {
                app_str = Some(args[i + 1].as_str());
                i += 2;
            }
            "--parent-pid" if i + 1 < args.len() => {
                parent_pid = args[i + 1].parse().unwrap_or(0);
                i += 2;
            }
            "--session-nonce" if i + 1 < args.len() => {
                nonce = Some(args[i + 1].as_str());
                i += 2;
            }
            _ => i += 1,
        }
    }
    let Some(app) = app_str.and_then(cu_adapters::ComApp::parse) else {
        eprintln!("--com-worker requires valid --app <photoshop|coreldraw|excel|word>");
        return Some(2);
    };
    let Some(nonce) = nonce else {
        eprintln!("--com-worker requires --session-nonce");
        return Some(2);
    };
    Some(cu_adapters::run_com_worker_loop(app, parent_pid, nonce))
}

fn main() {
    if let Some(code) = maybe_run_com_worker() {
        std::process::exit(code);
    }

    // Log strictly to stderr so stdout remains clean JSON-RPC 2.0.
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_env_filter(EnvFilter::from_default_env())
        .with_ansi(false)
        .init();

    let engine = match DesktopEngine::new() {
        Ok(e) => e,
        Err(err) => {
            eprintln!("Fatal: failed to initialize DesktopEngine: {err}");
            std::process::exit(1);
        }
    };

    let api: Arc<dyn CuaApi> = Arc::new(engine);

    // Install a panic hook so abnormal termination never leaves modifier keys stuck.
    let api_for_panic = Arc::clone(&api);
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = api_for_panic.release_held();
        prev_hook(info);
    }));

    let runtime: Box<dyn ScriptRuntime> = Box::new(RhaiRuntime::new(Arc::clone(&api)));
    let ctx = ToolContext {
        api,
        runtime: Mutex::new(runtime),
    };

    let stdin = io::BufReader::new(io::stdin());
    let stdout = io::stdout();
    if let Err(err) = run_stdio(stdin, stdout, &ctx) {
        tracing::error!(error = %err, "stdio loop terminated with error");
        std::process::exit(1);
    }
}
