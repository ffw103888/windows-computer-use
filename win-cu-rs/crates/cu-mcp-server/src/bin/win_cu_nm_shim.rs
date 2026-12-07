//! `win-cu-nm-shim.exe`: Stateless Chrome / Edge Native Messaging Host Shim (`v1.8.0`).
//!
//! Architecture & safety invariants (per Fable 5.2 v2.0.0 spec):
//! - Runs as the browser's Native Messaging host so Chrome/Edge's exit Job Object terminates ONLY
//!   this tiny stateless shim — NEVER the main `win-cu-mcp.exe` server, WAL journal, COM workers,
//!   or HUD.
//! - Claims exclusive ownership of `std::io::stdout().lock()` at startup; all diagnostics go strictly
//!   to `stderr` so the 32-bit LE length-prefixed JSON stream is never corrupted.
//! - Enforces the hard `< 1_000_000` byte host->browser Native Messaging ceiling via
//!   `write_nm_host_message`.
//! - Validates caller origin (`args[1]`) against `WIN_CU_ALLOWED_ORIGINS` when configured.
//! - Exits immediately (well under 500ms) when stdin EOF / browser port disconnect occurs.

use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Write};

use cu_adapters::browser_bridge::{
    read_nm_browser_message, validate_nm_origin, write_nm_host_message, BridgeWireResponse,
    NmFrameError,
};

const DEFAULT_PIPE_PATH: &str = r"\\.\pipe\win-cu-rs-browser-bridge";

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let self_test = args.iter().any(|a| a == "--self-test");
    let stdin_raw = io::stdin();
    let mut stdin = stdin_raw.lock();

    // Optional origin check (Chrome/Edge pass caller origin as argv[1]).
    if let Ok(allowed_raw) = std::env::var("WIN_CU_ALLOWED_ORIGINS") {
        let allowed: Vec<&str> = allowed_raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !allowed.is_empty() {
            let caller = args.get(1).map(String::as_str);
            if !validate_nm_origin(caller, &allowed) {
                eprintln!(
                    "[win-cu-nm-shim] rejected unauthorized caller origin: {:?}",
                    caller
                );
                std::process::exit(3);
            }
        }
    }

    // Self-test mode: echoes framed JSON messages back with host->browser 1MB limit enforcement,
    // allowing end-to-end subprocess verification without a live Chrome instance.
    if self_test {
        let mut stdout = io::stdout().lock();
        loop {
            match read_nm_browser_message(&mut stdin) {
                Ok(raw) => {
                    let parsed: serde_json::Value = match serde_json::from_slice(&raw) {
                        Ok(v) => v,
                        Err(e) => {
                            eprintln!("[win-cu-nm-shim] invalid json: {e}");
                            std::process::exit(4);
                        }
                    };
                    if let Err(e) = write_nm_host_message(&mut stdout, &parsed) {
                        eprintln!("[win-cu-nm-shim] write rejected: {e}");
                        std::process::exit(5);
                    }
                }
                Err(NmFrameError::Eof) => std::process::exit(0),
                Err(e) => {
                    eprintln!("[win-cu-nm-shim] framing error: {e}");
                    std::process::exit(6);
                }
            }
        }
    }

    let pipe_path =
        std::env::var("WIN_CU_BRIDGE_PIPE").unwrap_or_else(|_| DEFAULT_PIPE_PATH.to_string());

    // Stateless relay between browser stdio (32-bit LE JSON) and main win-cu-mcp.exe named pipe (NDJSON).
    let mut pipe = match OpenOptions::new().read(true).write(true).open(&pipe_path) {
        Ok(f) => f,
        Err(e) => {
            let mut stdout = io::stdout().lock();
            let resp = BridgeWireResponse::Error {
                txn_id: 0,
                code: "BRIDGE_MAIN_UNAVAILABLE".into(),
                message: format!("cannot connect to {pipe_path}: {e}"),
            };
            let _ = write_nm_host_message(&mut stdout, &resp);
            std::process::exit(0);
        }
    };

    let Ok(pipe_read) = pipe.try_clone() else {
        std::process::exit(1);
    };

    // Thread A: exclusive owner of locked stdout; forwards NDJSON from main server pipe -> browser (< 1MB).
    let writer_handle = std::thread::spawn(move || {
        let mut stdout = io::stdout().lock();
        let mut reader = BufReader::new(pipe_read);
        let mut line = String::new();
        while let Ok(n) = reader.read_line(&mut line) {
            if n == 0 {
                break;
            }
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(line.trim()) {
                if let Err(e) = write_nm_host_message(&mut stdout, &val) {
                    eprintln!("[win-cu-nm-shim] host->browser frame error: {e}");
                    break;
                }
            }
            line.clear();
        }
    });

    // Main thread: forward 32-bit LE frames from browser stdin -> main server pipe (NDJSON).
    loop {
        match read_nm_browser_message(&mut stdin) {
            Ok(raw) => {
                if pipe.write_all(&raw).is_err()
                    || pipe.write_all(b"\n").is_err()
                    || pipe.flush().is_err()
                {
                    break;
                }
            }
            Err(NmFrameError::Eof) => break,
            Err(e) => {
                eprintln!("[win-cu-nm-shim] stdin frame error: {e}");
                break;
            }
        }
    }

    drop(pipe);
    let _ = writer_handle.join();
}
