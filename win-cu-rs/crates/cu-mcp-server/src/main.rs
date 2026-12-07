//! `win-cu-mcp.exe`: Single-binary native Rust MCP server for Windows Computer Use.

mod protocol;
mod server;
mod tools;

use std::io;
use std::sync::Arc;

use parking_lot::Mutex;
use tracing_subscriber::EnvFilter;

use cu_engine::DesktopEngine;
use cu_sandbox::api::CuaApi;
use cu_sandbox::{RhaiRuntime, ScriptRuntime};

use crate::tools::ToolContext;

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
    let runtime: Box<dyn ScriptRuntime> = Box::new(RhaiRuntime::new(Arc::clone(&api)));
    let ctx = ToolContext {
        api,
        runtime: Mutex::new(runtime),
    };

    let stdin = io::stdin();
    let stdout = io::stdout();
    if let Err(err) = server::run_stdio(stdin.lock(), stdout.lock(), &ctx) {
        tracing::error!(error = %err, "stdio loop terminated with error");
        std::process::exit(1);
    }
}
