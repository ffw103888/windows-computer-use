# `win-cu-rs` v2.0.0 — Native Rust Windows Computer Use MCP Engine

Zero-Python, zero-`tokio`, native Rust Windows desktop automation & UI/Design QA MCP engine shipping two minimal release binaries:
- **`win-cu-mcp.exe`** (`~3.1 MB`): synchronous stdio JSON-RPC 2.0 MCP server + `--com-worker` Job-Object isolated COM subprocess runner.
- **`win-cu-nm-shim.exe`** (`~344 KB`): stateless Chrome/Edge Native Messaging host shim (isolated from Chrome's exit Job Object so closing the browser never kills WAL/COM/HUD).

## Architecture (6 Unidirectional Crates + MV3 Browser Extension)

```text
cu-mcp-server      (win-cu-mcp.exe MCP stdio + --com-worker | win-cu-nm-shim.exe stateless NM shim)
  └─ cu-engine     (DesktopEngine, ActionTxnSupervisor, FlightRecorder, BenchmarkHarness, LayoutMemory)
       ├─ cu-sandbox     (CuaApi trait + persistent Rhai runtime: 500k ops cap + 30s wall-clock watchdog)
       ├─ cu-adapters    (ComWorkerManager + Job-Object subprocess pool for Photoshop/CorelDRAW/Excel/Word,
       │                  BrowserBridgeCoordinator + 32-bit LE Native Messaging framing)
       ├─ cu-perception  (per-HWND AdaptiveUiaCache, WinRT OCR, rayon ZNCC, 32x32 tiled diff, SoM)
       └─ cu-core        (WalJournal + CRC32 + Evidence Trust, PolicyGuard, AuditLog, WGC/PrintWindow/DXGI/GDI,
                          4-space DPI V2 geometry, RAII InputGuard, SetWinEventHook, WDA_EXCLUDEFROMCAPTURE HUD,
                          release-stripped fault_inject)
browser-extension/ (Chrome & Edge MV3 Service Worker + recursive OOPIF Target.setAutoAttach + HKCU installer)
```

## Key Capabilities (v2.0.0)

- **Write-Ahead Action Transaction Supervisor (`ActionTxnSupervisor` + `WalJournal`)**:
  - Two-phase WAL (`Intent` -> `FlushFileBuffers` -> channel execution -> `Outcome` -> `FlushFileBuffers`), `schema_version = 1` + IEEE CRC32 per line, torn-tail crash recovery, 4-tuple idempotency `(request_id, step_index, action_hash, precondition_hash)`, negative postcondition modal guard, bidirectional hash linking with `AuditLog`, and strict `UnknownEffect` freeze semantics.
  - Exhaustive schema & `UnknownEffect` specification: [`docs/v2.0.0-schemas-and-unknown-effect.md`](docs/v2.0.0-schemas-and-unknown-effect.md).
- **Subprocess-Isolated Pooled COM Workers (`ComWorkerManager`)**:
  - All 4 COM adapters (`photoshop`, `coreldraw`, `excel`, `word`) execute inside dedicated `--com-worker` subprocesses contained by per-worker Windows Job Objects (`KILL_ON_JOB_CLOSE | BREAKAWAY_OK | 2GB PROCESS_MEMORY | UILIMIT_EXITWINDOWS`) — killing a hung worker never kills user-owned Photoshop/Excel/Word processes.
  - Zero-race `Handshake { nonce }` after `AssignProcessToJobObject`, `Started` at-most-once receipt, `Cancel -> grace -> TerminateJobObject -> KilledAfterStart (UnknownEffect)` ladder + post-kill window/modal forensic check, `TokenIntegrityLevel` mismatch guard, 5-minute idle eviction (max 4 pooled workers), and per-app `WorkerCircuitBreaker` (3 crashes/5m -> 10m `DegradedCooldown`).
- **Chrome / Edge Native Messaging Bridge + MV3 Extension**:
  - Stateless `win-cu-nm-shim.exe` with exclusive binary stdout, 32-bit native-endian length prefix, hard `< 1_000_000` byte host->browser assertion, and `allowed_origins` validation; HKCU zero-admin installer (`browser-extension/install-native-host.ps1`).
  - `BrowserBridgeCoordinator` three-state machine (`Connected`, `Reconnecting`, `Unavailable`) with automatic WGC/UIA fallback, `UntrustedDom` evidence tagging, permanent `Fetch.*` prohibition, `onDetach`/`onDisconnect` -> `UnknownEffect`, recursive OOPIF `Target.setAutoAttach(flatten: true)` password-box discovery, and type-restricted overlay coordinate conversion (`<= 2px` accuracy across 4 DPI scales × bookmarks bar × zoom; no generic `css_to_screen()`).
- **In-Place 3-Path Redacting Flight Recorder & Deterministic SLO Benchmarks**:
  - `FlightRecorder` merges UIA `IsPassword`, CDP OOPIF `input[type=password]`/`cc-*` rects, and sensitive-process full-window masks directly on BGRA RAM BEFORE PNG encoding, strips one-time tokens/nonces in both `key=value` and JSON formats (`strip_sensitive_tokens`), hashes every trace artifact in `manifest.json`, and uses a bounded `sync_channel(64)` writer with 200 MB degradation budget.
  - `BenchmarkHarness` evaluates isolated `StableApp`, `Creative`, and `Web` suites against v2.0 SLO gates (`unsafe_actions = 0`, `handle_growth = 0` across 1,000-txn isolated-process soak test).
- **Capture, Perception, Safety & 18 MCP Tools**:
  - Synchronous per-HWND `Windows.Graphics.Capture` -> `PrintWindow(PW_RENDERFULLCONTENT)` -> `DXGI` / `GDI`, `32x32` block-tiled diff, native `Windows.Media.Ocr`, `rayon` ZNCC, per-HWND `AdaptiveUiaCache` + `SetWinEventHook`, `WDA_EXCLUDEFROMCAPTURE` HUD, RAII `InputGuard`, `PolicyGuard` one-time approval tokens + `RiskLevel::Critical` AlwaysBlock, and atomic anchor-based `LayoutMemory`.

## Build & Verification

Toolchain: `stable-x86_64-pc-windows-gnullvm` + `llvm-mingw` (configured in `rust-toolchain.toml`, zero MSVC runtime dependency).

```powershell
cargo fmt --all -- --check
cargo test --workspace
cargo build --release --bins
```

Interactive desktop acceptance tests (run in an active Windows desktop session):

```powershell
cargo test -p cu-core --test v030_live_acceptance -- --ignored --nocapture
```
