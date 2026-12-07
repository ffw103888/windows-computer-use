//! `win-cu-mcp.exe`: Single-binary native Rust MCP server for Windows Computer Use.

use std::io;
use std::sync::Arc;

use parking_lot::Mutex;
use tracing_subscriber::EnvFilter;

use cu_engine::DesktopEngine;
use cu_sandbox::api::CuaApi;
use cu_sandbox::{RhaiRuntime, ScriptRuntime};

use cu_mcp_server::{run_stdio, ToolContext};

fn main() {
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
