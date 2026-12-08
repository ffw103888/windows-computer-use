# `win-cu-rs` v3.1.4 — Native Rust Windows Desktop & Cross-App Workflow MCP OS

![win-cu-rs v3.1.0 Live Desktop Automation & Screen Recording](https://github.com/ffw103888/windows-computer-use/releases/download/v3.1.0/win-cu-rs-v3.1.0-live-desktop-demo.webp)

> 🎬 **[Watch Live Desktop Recording (1080p MP4)](https://github.com/ffw103888/windows-computer-use/releases/download/v3.1.0/win-cu-rs-v3.1.0-live-desktop-demo.mp4)** · **[4-Vertical Launch Showcase (MP4)](https://github.com/ffw103888/windows-computer-use/releases/download/v3.1.0/win-cu-rs-v3.0.0-showcase.mp4)** · 📖 **[Workflow & Screen Recording Guide](docs/v3.0.0-workflow-guide.md)** · 🔒 **[Frozen Schemas & UnknownEffect Spec](docs/v2.0.0-schemas-and-unknown-effect.md)**

Zero-Python, zero-`tokio`, native Rust Windows automation & multi-vertical workflow engine (**Daily Office · Design · Video Editing · Self-Media Creation · Opt-In Automatic Screen Recording**) shipping two minimal release binaries:
- **`win-cu-mcp.exe`** (`~3.48 MB`): synchronous stdio JSON-RPC 2.0 MCP server + `--com-worker` Job-Object isolated COM subprocess runner.
- **`win-cu-nm-shim.exe`** (`~344 KB`): stateless Chrome/Edge Native Messaging host shim (isolated from Chrome's exit Job Object so closing the browser never kills WAL/COM/HUD).

## Architecture (6 Unidirectional Crates + MV3 Browser Extension)

```text
cu-mcp-server      (win-cu-mcp.exe MCP stdio + --com-worker | win-cu-nm-shim.exe stateless NM shim)
  └─ cu-engine     (DesktopEngine, CapabilityRouter + 12 signed AppProfiles, ArtifactPipeline,
                    Design CanvasModel/CIEDE2000/SVG-QA, Video RationalTime/SRT-EDL/RenderSupervisor,
                    ContentPackage/PublishBoundaryGuard, WorkflowCheckpoint/HumanHandoff/RDP-Guard,
                    ActionTxnSupervisor, FlightRecorder, BenchmarkHarness, LayoutMemory)
       ├─ cu-sandbox     (CuaApi trait + persistent Rhai runtime: 500k ops cap + 30s wall-clock watchdog)
       ├─ cu-adapters    (ComWorkerManager + Job-Object subprocess pool for Photoshop/CorelDRAW/Excel/Word,
       │                  BrowserBridgeCoordinator + 32-bit LE Native Messaging framing)
       ├─ cu-perception  (per-HWND AdaptiveUiaCache, WinRT OCR, rayon ZNCC, 32x32 tiled diff, SoM)
       └─ cu-core        (WalJournal + CRC32 + Evidence Trust, PolicyGuard, AuditLog, ImeBroker, DialogBroker,
                          WGC/PrintWindow/DXGI/GDI, 4-space DPI V2 geometry, RAII InputGuard,
                          SetWinEventHook, WDA_EXCLUDEFROMCAPTURE HUD, release-stripped fault_inject)
browser-extension/ (Chrome & Edge MV3 Service Worker + recursive OOPIF Target.setAutoAttach + HKCU installer)
```

## Key Capabilities (v3.1.0)

- **Opt-In Automatic Screen Recording (`desktop_operate`: `record_start` / `record_status` / `record_stop`)**:
  - Zero overhead by default — only starts when explicitly requested. Captures `Region`, single `WindowHwnd` / `WindowTitle` (per-HWND WGC/PrintWindow), or `FullDesktop` BGRA frames directly from `win-cu-rs`'s `CaptureChain` and streams them into a Windows Job-Object-contained (`KILL_ON_JOB_CLOSE`) `ffmpeg` H.264 `+faststart` encoder with automatic `ftyp` MP4 verification and one-call looping WebP export (`export_webp=true`).
  - Built-in Privacy Guard refuses to record password managers (`1Password`, `Bitwarden`, `KeePass`), UAC (`consent.exe`), or banking screens unless explicitly overridden (`allow_sensitive_screen=true`).

- **Capability-First Routing (`OfflineFile > COM > Plugin > ScriptApi > CDP > UIA > Vision > GUI`)**:
  - `CapabilityRouter` + 12 signed declarative `AppProfile`s spanning **Office** (`excel`, `word`, `powerpoint`, `wps`, `outlook`, `feishu`), **Design** (`photoshop`, `coreldraw`, `figma`), **Video** (`resolve`, `capcut`), and **Self-Media** (`xiaohongshu`); incremental `SceneGraphSnapshot` v1 compresses observations into structural deltas + targeted crop budgets.
- **Daily Office Closed-Loop**:
  - WAL-supervised offline `ArtifactPipeline` (100k+ row O(1)-RAM streaming CSV with formula-injection neutralization, Microsoft Office & WPS compatible OOXML `.xlsx`/`.docx`/`.pptx` generation, PDF inspection, deterministic PPTX layout QA).
  - Win32 IMM32 Chinese `ImeBroker` (blocks accidental `Enter`/`Tab`/`Esc` during active Pinyin composition), native `DialogBroker` (`#32770` / Common Item Dialog / overwrite guard), and `DraftOnly`-default `CommunicationGuard` for email & IM.
- **Design & Video Professional Channels**:
  - 4-level `CanvasTransform` (`<= 2px` across 4 DPI × 3 zooms), 3-tier image pyramid, full **CIEDE2000** color delta, 1px alignment/spacing QA, BGRA alpha-fringe counter, SVG XXE/`<script>`/external-URL sanitizer, and focus-drift guarded `ClipboardOffer`.
  - Exact `RationalTime` (23.976/29.97/30/60 fps + SMPTE), `<= 1`-frame playhead readback verification, WAL-supervised open **SRT / CMX 3600 EDL** generators, private NLE project write block, and multi-signal `RenderSupervisor` with post-render container verification.
- **Self-Media Draft Engine & Cross-App Workflow OS**:
  - `ContentPackage` -> multi-platform `PlatformDraft` (Xiaohongshu, Douyin, Bilibili, WeChat MP, YouTube Studio, X, Notion), `UploadState` readiness gate, `PublishBoundaryGuard` (publish disabled by default + anti-A/B-swap button verification), and multi-evidence `GroundedTarget`.
  - Atomic checksum-sealed `WorkflowCheckpoint` (0% duplicate replay of irreversible steps), `ControlOwnership` human-takeover handoff, `SessionLease` write exclusion, and HDR / mixed-DPI / RDP reconnect recovery.
- **Transactional Safety & Process Isolation (v2.0 Frozen Foundation)**:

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
- **Capture, Perception, Safety & 20 MCP Tools**:
  - Synchronous per-HWND `Windows.Graphics.Capture` -> `PrintWindow(PW_RENDERFULLCONTENT)` -> `DXGI` / `GDI`, `32x32` block-tiled diff, native `Windows.Media.Ocr`, `rayon` ZNCC, per-HWND `AdaptiveUiaCache` + `SetWinEventHook`, `WDA_EXCLUDEFROMCAPTURE` HUD, RAII `InputGuard`, `PolicyGuard` one-time approval tokens + `RiskLevel::Critical` AlwaysBlock, and atomic anchor-based `LayoutMemory`.

## Demo Video (v3.0.0)

> 3-minute live showcase: cross-app Office artifact generation -> Design pixel QA -> Video timeline ops -> Self-media draft with publish boundary -> crash-recovery replay. Full shot list: [`docs/v3.0.0-demo-script.md`](docs/v3.0.0-demo-script.md).

| Scene | Highlight |
|---|---|
| S1 Cold start & policy | `win-cu-mcp.exe` boots -> MCP `initialize` -> `Alt+F4` blocked by `PolicyGuard` with one-time `pending_token` |
| S2 Office artifacts | `desktop_artifact` generates `report.xlsx` (formula-injection neutralized) + `deck.pptx` with layout QA |
| S3 Design QA | `desktop_operate(canvas_map)` 4-level canvas coordinates -> `design_qa` CIEDE2000 + 1px alignment audit |
| S4 Video ops | `timeline_seek_calc` exact `RationalTime` -> `generate_srt`/`generate_edl` -> `render_supervise` liveness |
| S5 Self-media draft | `content_draft` maps to 7 platforms -> `PublishBoundaryGuard` keeps `PublishNow` disabled |
| S6 Crash recovery | Kill mid-transaction -> `workflow_resume` skips completed irreversible steps (0% duplicate) |
| S7 Handoff | `handoff` releases modifiers + freezes txns -> human types -> `AgentWrite` lease resumes cleanly |

## Quick Start

### 1. Download / Build

```powershell
# Prebuilt: win-cu-mcp.exe (~3.5 MB) + win-cu-nm-shim.exe (~344 KB), zero runtime deps
.\scripts\build.ps1 -Action release   # auto-discovers cargo + portable llvm-mingw
.\scripts\build.ps1 -Action test      # runs full workspace suite + live WGC handle gate
```

### 2. Register as MCP Server

```json
{
  "mcpServers": {
    "win-cu-rs": {
      "command": "C:\\path\\to\\win-cu-mcp.exe",
      "args": [],
      "env": { "RUST_LOG": "info" }
    }
  }
}
```

### 3. 20 MCP Tools (100% backward compatible)

| Group | Tools |
|---|---|
| Windows & perception | `desktop_windows`, `desktop_observe`, `desktop_find_text`, `desktop_click_text`, `desktop_wait_text` |
| Precision input | `desktop_click`, `desktop_type`, `desktop_hotkey`, `desktop_drag`, `desktop_scroll`, `desktop_batch`, `desktop_wait` |
| Orchestration | `desktop_run_code`, `desktop_reset`, `desktop_app_script`, `desktop_clipboard` |
| Design QA | `desktop_pick_color`, `desktop_pixel_diff` |
| High-level workflow (v2.1+) | `desktop_operate` (capability router: canvas_map / design_qa / timeline_seek_calc / render_supervise / content_draft / publish_guard / workflow_resume / handoff) |
| Offline artifacts (v2.1+) | `desktop_artifact` (CSV/XLSX/DOCX/PPTX/PDF inspect + generate_srt / generate_edl) |

## Security & Scope

- **No privilege escalation**: elevated/UAC windows surface `ADMIN_UIPI_BLOCKED`; Windows UIPI is never bypassed.
- **Publish-safe by default**: `DraftOnly` communication commits and disabled-by-default `PublishNow`/`SchedulePublish` with anti-A/B-swap button verification.
- **Physical kill-switch**: cursor to `(0,0)`, `Pause`, or `Ctrl+Alt+Shift+Q` -> emergency stop + LIFO release of all held inputs.
- **Denylist honesty**: `PolicyGuard` prevents accidental high-risk actions; it is a guardrail, not an adversarial sandbox.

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
