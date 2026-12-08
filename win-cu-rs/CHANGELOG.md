# Changelog

## [3.1.4] - 2026-12-08

Major stability, CorelDRAW 2026 ultrawide audit, WGC handle-leak root-cause fix, and test-determinism release:

### Fixed

- **Per-HWND WGC Capture 2nd-Call `E_UNEXPECTED (0x8000FFFF)` & ~2 Handles/Call Leak (`cu-core/src/capture/wgc.rs`)**:
  - The `v3.1.3` pooling rework reused one `Direct3D11CaptureFramePool` across multiple captures, causing the second `CreateCaptureSession` on any GPU/HDR window falling back to WGC to fail with `E_UNEXPECTED (0x8000FFFF)`.
  - Switched to one frame pool per capture closed by RAII `PoolCloser`, cached `GraphicsCaptureItem` per HWND (`CreateForWindow` retains ~1 DWM handle/call; cache auto-evicts on capture failure or recycled HWND), and reordered teardown to `session -> pool -> ClearState + Flush` so D3D11 deferred destruction returns the pool's kernel handles immediately (`30` live per-HWND WGC captures = **0 handle delta**, down from `+61`).
- **P0 Extended-Key & Heavyweight-App Hotkey Reliability (`cu-core/src/input/keyboard.rs`, `cu-engine/src/engine.rs`)**:
  - Added `key_event_spec(vk)` using `MAPVK_VK_TO_VSC_EX` with deterministic AT set-1 scan code fallback (`VK_DELETE -> 0x53`, `VK_INSERT -> 0x52`, arrows/Home/End/PgUp/PgDn) and mandatory `KEYEVENTF_EXTENDEDKEY` on both keydown and keyup, surfaced in `desktop_hotkey(dry_run=true)` (`key_specs`). Added `insert`/`ins`/`printscreen`/`rshift`/`rctrl`/`ralt` to `parse_vk`.
  - Updated `disable_ime_on_foreground()` to query `IMC_GETOPENSTATUS` first and only send `IMC_SETOPENSTATUS(0)` (with a 15ms settle pause) when the IME is actually open, eliminating focus/keystroke swallowing in native C++/MFC apps (CorelDRAW 2026).
  - Hardened `hotkey()` pacing (`22ms` inter-key / `35ms` hold / `16ms` release / `25ms` post-chord cooldown) and wired `verify=true` + `max_retries` visual MAD verification into `desktop_hotkey`.
- **P0 Owned-Modal TOCTOU False-Positive (`cu-core/src/window.rs`, `cu-engine/src/engine.rs`, `cu-sandbox/src/api.rs`)**:
  - Added `WindowManager::is_owned_modal_of(candidate, owner)` walking the `GW_OWNER` chain, `GetLastActivePopup`, and same-PID disabled-owner modal checks. Pre-click TOCTOU verification now allows clicks on owned modal/popup dialogs of `target_hwnd` by default (`allow_owned_modal: true`, configurable on `desktop_click`) instead of aborting with `TOCTOU_WINDOW_CHANGED`.
- **P0 CorelDRAW Versioned ProgID Fallback (`cu-adapters/src/coreldraw.rs`, `cu-adapters/src/office.rs`)**:
  - `CorelDrawComAdapter` now probes unversioned `CorelDRAW.Application` plus versioned ProgIDs `.30` down to `.17` (discovering `CorelDRAW.Application.27` on CorelDRAW 2026) and returns an explicit diagnostic when CorelDRAW is installed but its interactive GUI session is not registered in Windows ROT (`MK_E_UNAVAILABLE 0x800401E3`).
- **P1 `desktop_observe(include_ocr=true)` Missing OCR Body (`cu-mcp-server/src/tools.rs`)**:
  - `desktop_observe` now prints recognized OCR lines (`[OCR i] "text" px=(x,y) rect=(...) conf=1.00`) in the response body whenever `include_ocr=true`, matching UIA output behavior.
- **P1 Ultrawide Small-Font OCR Recovery (`cu-perception/src/ocr/preprocess.rs`, `cu-engine/src/engine.rs`)**:
  - Raised WinRT upscale ceiling from `3200px` to `4096px`, added `2.5x` automatic upscale for narrow small-font UI strips (`height <= 120`), and added automatic 2×2 overlapping tiled OCR fallback for high-res/ultrawide captures (`>= 2000px` wide, e.g. `3440×1393` at 100% DPI) so small CJK menu items and page tabs receive genuine `2.0x` upscaling.
- **P2 Clipboard `Win32 1418 (ERROR_CLIPBOARD_NOT_OPEN)` Test Flake (`cu-core/src/input/clipboard.rs`)**:
  - Added process-wide `CLIPBOARD_LOCK` mutex and full-operation retry (`with_open_clipboard`, up to 8× with backoff on Win32 `1418`/`5`), eliminating concurrent-thread and background clipboard-manager flakes deterministically.

### Added & Changed

- **Rhai Runtime API Parity (`cu-sandbox/src/rhai_rt.rs`, `runtime.rs`)**: Added `cua_find_text(query, hwnd, fuzzy)`, `cua_find_text(query, hwnd, l, t, r, b, fuzzy)`, `cua_find_text_region(...)`, `cua_click_text(query, hwnd, fuzzy)`, `cua_click_verified(...)`, `cua_type_mode(text, clear_first, clear_mode, press_enter)`, `cua_type_verified(...)`, `cua_hotkey_verified(keys, max_retries)`, and `cua_hotkey_delayed(keys, delay_ms)`.
- **CAD/Design-Safe `clear_mode` on `desktop_type`**: Added `clear_mode: "ctrl_a" | "home_shift_end"` so clearing property-bar numeric inputs (e.g. CorelDRAW `X`/`Y`/`W`/`H`) does not trigger global canvas `Ctrl+A`.
- **Signed `coreldraw` `AppProfile` & Schema Enums (`cu-engine/src/capability.rs`, `cu-mcp-server/src/tools.rs`)**: Added signed builtin `coreldraw` profile (**12** profiles total), enumerated `available_channels` (`offline_file`..`gui_input`), and documented `UploadState` tagged variants (`bytes_sent` on `uploading`) in `desktop_operate` schema.
- **Privacy-Safe Self-Owned Live WGC Handle Gate (`cu-core/src/capture/wgc.rs`, `cu-engine/tests/soak_slo.rs`)**: `soak_slo` and unit tests now spawn an ephemeral, non-activating blank Win32 window (`TempWgcGateWindow`) for 30-iter live WGC verification—never capturing any personal user application window—and fail strictly on error (`WIN_CU_SKIP_LIVE_WGC_GATE=1` opts out on non-desktop CI).
- **Reproducible Portable Build Script (`scripts/build.ps1`)**: Auto-discovers `cargo` and local `llvm-mingw` without hardcoded user paths (`-Action build|release|test|check|fmt`).

## [3.1.3] - 2026-12-08

Critical P1 handle-leak mitigation & alignment release addressing the independent 1,216-call multi-app A/B audit of `v3.1.2` *(note: post-release root-cause isolation in `v3.1.4` confirmed the live WGC path on this host leaked ~2.03 handles/call from `CreateForWindow` + pre-close `Flush` order and fixed the reused-pool `E_UNEXPECTED` defect)*:

### Fixed

- **P1 Per-HWND Handle Leak Eliminated (`cu-core/src/capture/`, `cu-perception/src/ocr/winrt.rs`, `cu-engine/src/engine.rs`)**:
  - Updated `CaptureChain::capture_window` to prefer zero-leak `PrintWindow(PW_RENDERFULLCONTENT)` (~5ms, strictly 0 OS handle growth) with automatic pure-black-frame detection (`RawFrame::is_all_black`) falling back to WGC for hardware GPU/HDR surfaces.
  - Replaced per-call `D3D11CreateDevice` + `CreateDirect3D11DeviceFromDXGIDevice` + `Direct3D11CaptureFramePool::CreateFreeThreaded` inside `capture_window_wgc` with a process-wide cached `WgcSharedDevice` + reused `Direct3D11CaptureFramePool` (`Recreate` only on window resize), eliminating the `~8.3 handles/call` WDDM/DXGI/WGC handle leak discovered in A/B scoped `find_text(hwnd)` stress testing.
  - Added RAII `FrameCloser` calling explicit `IClosable::Close()` on both `Direct3D11CaptureFrame` and `IDirect3DSurface`, plus `d3d_context.ClearState()` + `d3d_context.Flush()` before tearing down WGC `GraphicsCaptureSession` and `Direct3D11CaptureFramePool`.
  - Added explicit `IClosable::Close()` RAII guards on WinRT `SoftwareBitmap` and `DataWriter` in `WinRtOcr::recognize_rgba`, and reused the cached `OcrEngine` via `recognize_with_options` instead of constructing a fresh `WinRtOcr::new()` on every OCR retry.
  - Added automated 30-iteration handle-leak regression tests for both WGC `Direct3D11CaptureFramePool` and 60-pass `WinRtOcr`.
- **Self-Media `publish_guard` Uploads-Ready Alignment (`cu-mcp-server/src/tools.rs`)**: When `uploads` receipts are supplied to `desktop_operate(action="publish_guard")`, non-`Ready` media (`Uploading`/`ServerProcessing`/`Failed`) now consistently block `SaveDraft` with `UPLOAD_NOT_READY`, matching `content_draft` and CHANGELOG semantics.

## [3.1.2] - 2026-12-08

Polish release implementing all 4 engineering recommendations from the independent 1,650-call real-machine audit of `v3.1.1`:

### Improved & Fixed

- **Photoshop Fast `Unavailable` Path (<15ms vs 30s timeout)**: `PhotoshopComAdapter` now attaches to running `Photoshop.Application` instances in ROT first and fails fast with `AdapterError::Unavailable` when Photoshop is not running, instead of cold-launching Photoshop for 30s on every probe. Pass `launch_if_closed: true` on `desktop_app_script` to explicitly opt into COM cold launch.
- **Automatic `#32770` Owned Modal Scoping for `find_text` / `click_text`**: When `region` is omitted and the target/foreground window owns an active modal dialog (e.g. Notepad's `#32770` Save prompt), `find_text_scoped` automatically scans the modal's UIA tree and per-HWND capture first so `click_text("不保存|Don't Save", hwnd=owner)` hits reliably in milliseconds.
- **Bounded Soak Memory & `desktop_reset` Reclamation**: Bounded `ActionTxnSupervisor`'s in-memory `seen_keys` (`4,096` FIFO cap) and `frozen_requests` (`1,024` cap) for O(1) long-soak RAM, and enhanced `desktop_reset` to reclaim `last_frame`, shrink `last_uia_elements`, and drop idle HUD handles.
- **Explicit `OpenInputDesktop` Interactive Session Probe**: Added `cu_core::window::is_input_desktop_accessible()` (`OpenInputDesktop` + `CloseDesktop`), surfaced on `ime_probe` and `record_status`, and checked upfront in `ScreenRecorder::start()` (`INPUT_DESKTOP_UNAVAILABLE`) for clean locked-screen / UAC / disconnected-RDP diagnostics.

## [3.1.1] - 2026-12-08

Hardening & bug-fix release addressing **8 real-machine defects** uncovered during multi-app, long-duration stress testing across Windows 11 Calculator, Paint, Settings, Adobe Photoshop 2026 (`27.10.0`), WPS/Excel/Word/CorelDRAW COM, and 100k-row Office CSV workloads.

### Fixed

- **P0 Memory Safety (`cu-perception/src/ocr/winrt.rs`, `uia/scanner.rs`)**: Added process-wide MTA anchor (`ensure_process_mta_anchored`) so short-lived thread exits never tear down the Windows MTA and leave `windows-rs`'s global WinRT `FactoryCache` (`IOcrEngineStatics`) pointing into an unloaded DLL (`0xc0000005 STATUS_ACCESS_VIOLATION`).
- **P0 Security (`cu-engine/src/artifact.rs`)**: Replaced naive `split(',')` in `stream_sanitize_csv` with an RFC 4180 CSV record parser (`sanitize_csv_line`) so double-quoted formula payloads (`"=CMD|' /C calc'!A0"`, `"+SUM(...)"`, `"@HYPERLINK(...)"`) are properly neutralized inside quotes without breaking embedded commas or escaped `""`.
- **P1 Window Scoping (`cu-sandbox`, `cu-engine`, `cu-mcp-server`)**: Wired `hwnd` into `desktop_find_text` and `desktop_click_text` via `find_text_in_window` / `click_text_in_window` using per-HWND UIA scanning and `capture_window` WGC/PrintWindow OCR so background/occluded window queries never leak foreground desktop text.
- **P1 WinUI 3 Modifier Drag (`cu-core/src/input/`)**: Normalized generic `VK_SHIFT`/`VK_CONTROL`/`VK_MENU` to left-hand hardware VKs (`VK_LSHIFT`/`VK_LCONTROL`/`VK_LMENU`) with scan codes and refined press/release settle timing in `mouse::drag` so `Shift+Drag` constraints register reliably in WinUI 3 apps (e.g. Windows 11 Paint).
- **P1 Photoshop 2026 COM Deadlock & Error Semantics (`cu-adapters/src/photoshop.rs`)**:
  - Automatically bypasses `activeDocument.suspendHistory(...)` when JSX invokes `saveAs`, `save`, `documents.add`, `documents.open`, or `.close(...)`, eliminating the Photoshop 2026 `PNGSaveOptions` + `suspendHistory` history-lock deadlock.
  - Maps ExtendScript `__JSX_ERROR__:` payloads to `Err(AdapterError::ScriptFailed(...))` so broken JSX returns `isError: true` instead of `ok: true`.
  - Raised default Photoshop COM timeout from `15s` to `30s` and exposed `timeout_ms` on `desktop_app_script`.
- **P1 COM Worker Pool Resource Hygiene (`cu-adapters/src/worker.rs`)**:
  - Added a background 30s idle-reaper thread (`win-cu-com-reaper`) so idle `--com-worker` subprocesses are evicted promptly at 5 minutes even with zero subsequent COM traffic.
  - Immediately evicts workers when a COM call returns `AdapterError::Unavailable` (never keeps dead-weight processes pooled for uninstalled/unrunning apps).
- **P1 Windows 11 WinUI 3 Modal Detection (`cu-core/src/dialog.rs`, `cu-mcp-server`)**: Added `DialogKind::WinUiContentDialog` fallback in `desktop_operate(action="detect_dialog")` to detect in-process WinUI 3 `ContentDialog` prompts (`保存`/`不保存`/`取消`, `Save`/`Don't save`/`Cancel`) that do not spawn a separate Win32 `#32770` HWND.
- **P2 MCP Schema Clarity (`cu-mcp-server/src/tools.rs`)**: Expanded inner field descriptions and `enum` constraints for `desktop_operate`, `desktop_artifact`, and `desktop_app_script`.

## [3.1.0] - 2026-12-07

Native Opt-In Automatic Screen Recorder (`cu-core/src/recorder.rs` + `desktop_operate(action="record_start" | "record_stop" | "record_status")`) with Job-Object orphan prevention, privacy guardrails, `ddagrab` / `gdigrab` region/window/desktop support, MP4 header verification, and one-click GitHub-ready animated WebP export.

### Added

- **Opt-In Automatic `ScreenRecorder` (`cu-core/src/recorder.rs`)**:
  - Zero overhead when idle; spawns `ffmpeg` inside a Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) with a dedicated stderr drain thread so crashing/exiting the MCP server never leaves orphan background recorders.
  - Supports privacy-safe exact `Region` crops (`gdigrab`), single `WindowTitle` capture, and hardware `FullDesktop` (`ddagrab` DXGI Desktop Duplication / `gdigrab`).
  - Built-in privacy guard blocking password managers (`1Password`, `Bitwarden`, `KeePass`), UAC (`consent.exe`), and banking/payment windows unless explicitly overridden.
  - Clean `q\n` MP4 finalization (`+faststart`), container header verification (`ftyp`), and optional one-click `export_webp: true` (`libwebp_anim`) for inline README embeds.
- **MCP Integration**: added `record_start`, `record_stop`, and `record_status` actions to `desktop_operate` (maintaining 20 tools total).

## [3.0.0] - 2026-12-07

Major cross-application workflow OS release completing the entire Fable 5.2 `v2.1 → v3.0` roadmap for **Daily Office, Design, Video Editing, and Self-Media Content Creation** with **111/111 tests passing, 0 warnings**, and SHA-256 verified dual release binaries.

### Added (`v3.0.0`)

- **Self-Media & Multi-Platform Content Engine (`cu-engine/src/content.rs`)**:
  - Unified `ContentPackage` -> `PlatformDraft` mapper for **Xiaohongshu, Douyin, Bilibili, WeChat MP, YouTube Studio, X, and Notion** enforcing title/tag limits cleanly without altering content semantics.
  - `UploadState` state machine (`Selected -> Reading -> Uploading -> ServerProcessing -> Ready`) refusing `SaveDraft` until all media finish server processing.
  - `PublishBoundaryGuard` structurally separating `SaveDraft` from `PublishNow`/`SchedulePublish` (publish disabled by default!) with pre-click A/B-test semantic drift defense (blocks when button text unexpectedly swaps to `"发布"` / `"Publish"`).
  - Multi-evidence `GroundedTarget` (`GroundingSource` fusion + `safe_interior_point`) rejecting single-visual high-risk execution.
- **Cross-App Long-Task OS (`cu-engine/src/workflow.rs`)**:
  - Atomic checksum-sealed `WorkflowCheckpoint` store resuming strictly from postcondition-verified steps while skipping already-completed `irreversible_completed_steps` (`0%` duplicate side effects) and blocking blind resume when `pending_unknown_txns` exist.
  - Human-Agent `ControlOwnership` (`Agent | Human | SharedObserveOnly`) handoff protocol releasing all held modifiers, freezing active transactions, and requiring full re-observation before resuming, plus `SessionLease` (`Observe | AgentWrite | HumanWrite`) preventing concurrent COM/Plugin + Human GUI document writes.
  - `ColorContext` & `DisplayEnvironmentGuard` for HDR/mixed-DPI/RDP reconnect recovery (incrementing `display_generation` + `dpi_generation`, rebuilding capture, clearing `LayoutMemory` hot cache, aborting pending inputs).
- **Zero-Bloat MCP Surface**: exposed `content_draft`, `publish_guard`, `workflow_resume`, and `handoff` under `desktop_operate` (still 20 tools total, 100% backward compatible).

## [2.5.0] - 2026-12-07

Stage 2 of the Fable 5.2 `v2.1 → v3.0` workflow roadmap: Design & Video Professional Channels (`CanvasModel` 4-level coordinates, 3-tier image pyramid, deterministic CIEDE2000/alignment/spacing/SVG-security Design QA, `RationalTime` `TimelineModel`, open SRT/EDL exchange generators, private project write guard, and multi-signal `RenderSupervisor`).

### Added

- **Design Professional Channel (`cu-engine/src/design.rs`)**:
  - 4-level `CanvasTransform` (`Screen Physical -> Window Client -> Canvas Viewport -> Document`) with rotation/zoom/DPI/multi-monitor negative origin support, monotonic `generation` invalidation, and `>= 2` anchor calibration (`<= 2px` verified across 4 DPI scales × 3 zooms).
  - 3-tier image pyramid budget (`Overview 1280`, `Region 1:1`, `Micro 2x-4x`), full **CIEDE2000** perceptual color delta (`ciede2000_delta_e`), 1px alignment & spacing auditor (`audit_alignment_and_spacing`), BGRA alpha-fringe halo counter, SVG XXE/`<script>`/`on*=`/external-URL sanitizer (`sanitize_svg_markup`), and focus-drift guarded `ClipboardOffer`.
- **Video Professional Channel (`cu-engine/src/video.rs`)**:
  - Exact `RationalTime` (23.976 / 29.97 / 30 / 60 fps + SMPTE `HH:MM:SS:FF` / drop-frame), `TimelineViewport::time_to_screen_x`, mandatory `<= 1`-frame playhead readback verification (`verify_playhead_readback`).
  - WAL-supervised open video exchange generators (**SRT** subtitles & **CMX 3600 EDL**) plus `check_project_write_allowed` blocking undocumented private project writes (`.prproj`, `.aep`, `.drp`, CapCut `draft_content.json`) unless explicitly `experimental + verified backup`.
  - Multi-signal `RenderSupervisor` (`evaluate_render_liveness`: API heartbeat > output file growth > CPU/GPU/IO > UI progress — never killing an active encoder on static UI) and deterministic post-render media container verification (`verify_render_output`: MP4/MOV `ftyp`, MKV/WebM EBML, AVI/WAV RIFF).
- **MCP Integration (`cu-mcp-server/src/tools.rs`)**: exposed `canvas_map`, `design_qa`, `timeline_seek_calc`, `render_supervise` under `desktop_operate` and `generate_srt` / `generate_edl` under `desktop_artifact` with zero MCP tool bloat (still 20 tools).

## [2.1.0] - 2026-12-07

Stage 1 of the Fable 5.2 `v2.1 → v3.0` workflow-optimization roadmap: Unified Capability Layer (`CapabilityRouter` + signed declarative `AppProfile`s), WAL-supervised offline `ArtifactPipeline` (CSV/XLSX/DOCX/PPTX/PDF), Chinese `ImeBroker`, `DialogBroker`, `CommunicationCommitPolicy` (`DraftOnly` default), `SceneGraphSnapshot` v1, and high-level `desktop_operate` / `desktop_artifact` MCP tools.

### Added

- **Unified `CapabilityRouter` & Signed Declarative `AppProfile` (`cu-engine/src/capability.rs`)**: enforces deterministic cost-based channel precedence (`OfflineFile > Com > AppPlugin > ScriptApi > BrowserCdp > Uia > Vision > GuiInput`) across 11 signed built-in profiles spanning Daily Office (`excel`, `word`, `powerpoint`, `wps`, `outlook`, `feishu`), Design (`photoshop`, `figma`), Video (`resolve`, `capcut`), and Content Creation (`xiaohongshu`), with fail-closed tamper & forbidden-capability rejection.
- **WAL-Supervised Offline `ArtifactPipeline` (`cu-engine/src/artifact.rs`)**: zero-external-dep pure-Rust streaming CSV (100k+ rows in O(1) RAM) + Office/WPS-compatible OOXML `.xlsx`/`.docx`/`.pptx` generation & inspection + PDF validation, mandatory spreadsheet formula-injection sanitization (`=`, `+`, `-`, `@`, `\t`, `\r`), atomic `.tmp -> validate -> replace` writes supervised by `ActionTxnSupervisor`, and deterministic PPTX `SlideLayoutSpec` QA catching text overflow, bounding-box overlaps, safe-margin violations, and undersized fonts.
- **Chinese `ImeBroker` & `DialogBroker` (`cu-core/src/ime.rs`, `cu-core/src/dialog.rs`)**: live Win32 IMM32 composition-state probing (`ImmGetContext`/`ImmGetCompositionStringW`) blocking accidental `Enter`/`Tab`/`Esc` commits during active CJK composition, plus unified `#32770` / Common Item Dialog classification and path traversal / unapproved-overwrite guards.
- **`CommunicationCommitPolicy` & `SceneGraphSnapshot` v1 (`cu-engine/src/capability.rs`)**: locks Outlook/IM/Social workflows to `DraftOnly` by default with 60s single-use commit tokens invalidated on any recipient/subject/body/attachment mutation; computes incremental structural scene diffs & `VisualBudgetMode` (`NoImageDeltaOnly` / `TargetedLocalCrops` / `FullKeyframePlusTarget`).
- **High-Level MCP Tools (`cu-mcp-server/src/tools.rs`)**: added `desktop_operate` and `desktop_artifact` alongside all 18 existing tools (20 tools total, 100% backward compatible).

## [2.0.0] - 2026-12-07

Major architecture release completing the 6-stage reliability, isolation, browser-bridge, and observability roadmap: frozen `schema_version = 1` WAL / `.cu_trace` / Native Messaging contracts, exhaustive `UnknownEffect` specification, pooled Job-Object COM Workers, stateless Chrome/Edge Native Messaging shim + MV3 OOPIF extension, 3-path pre-encode redaction, and verified SLO gates (**88/88 tests passed, 0 warnings**).

### Added & Frozen (`v1.7.0` → `v2.0.0`)

- **Pooled Subprocess COM Workers (`v1.7.0`, `cu-adapters/src/worker.rs`, `cu-mcp-server/src/tools.rs`)**: migrated all 4 COM adapters (`photoshop`, `coreldraw`, `excel`, `word`) in `desktop_app_script` into `ComWorkerManager` (max 4 workers, 5m idle eviction, per-app `WorkerCircuitBreaker`, `ActionTxnSupervisor` WAL + post-kill window/modal forensic report).
- **5-Point Release-Stripped Fault Injection (`v1.7.0`, `cu-core/src/fault_inject.rs`)**: `capture_black_frame`, `worker_hang`, `foreground_steal`, `nm_port_disconnect`, `cdp_detach` — compiled out to unconditional `const fn` no-ops in release builds; added Win32 `GetProcessHandleCount` sampler.
- **Deterministic Benchmark & SLO Harness (`v1.7.0` & `v1.9.0`, `cu-engine/src/benchmark.rs`, `tests/soak_slo.rs`)**: isolated `StableApp`, `Creative`, and `Web` suite accounting, mandatory deterministic fixture reset enforcement, `perf.jsonl` output, and isolated-process 1,000-txn WAL + Supervisor soak test proving **0 OS handle growth**.
- **Chrome / Edge Native Messaging Bridge + MV3 Extension (`v1.8.0`, `cu-adapters/src/browser_bridge.rs`, `win-cu-nm-shim.exe`, `browser-extension/`)**: stateless `~344 KB` `win-cu-nm-shim.exe` host isolated from browser Job termination, exclusive binary stdout + 32-bit LE framing, hard `< 1_000_000` byte host->browser assertion, `allowed_origins` check, `BridgeState::{Connected, Reconnecting, Unavailable}` auto-fallback to WGC/UIA, permanent `Fetch.*` block, `onDetach`/`onDisconnect` -> `UnknownEffect`, recursive OOPIF `Target.setAutoAttach(flatten: true)`, HKCU zero-admin installer, and type-restricted overlay coordinate mapping (`<= 2px` accuracy across 4 DPI scales × bookmarks bar × zoom; no generic `css_to_screen()`).
- **3-Path In-Place Redaction & JSON Token Scrubbing (`v1.9.0`, `cu-engine/src/flight_recorder.rs`)**: `record_frame_with_cdp_password_boxes` merges UIA `IsPassword`, CDP OOPIF `input[type=password]`/`cc-*` rects, and sensitive-process full-window masks in RAM before PNG encoding; hardened `strip_sensitive_tokens` to scrub JSON `"approval_token"`/`"pending_token"`/`"session_nonce"`/`"nonce"` and `cu_ok_*`/`cu_tok_*`/`cu_w_*` prefixes.
- **Frozen Schemas & `UnknownEffect` Reference (`v2.0.0`, `docs/v2.0.0-schemas-and-unknown-effect.md`)**: froze `schema_version = 1` WAL, `.cu_trace` manifest, and wire contracts and documented all 7 `UnknownEffect` failure/recovery paths.

## [1.6.0] - 2026-12-07

Stage 2 of the v2.0 roadmap: Subprocess-isolated COM Worker (`win-cu-mcp.exe --com-worker`) managed by a Windows Job Object with `Started` at-most-once receipts, `CoCancelCall -> grace -> TerminateJobObject` cancellation ladder, integrity-level verification, and circuit-breaker cooldown.

### Added

- **Job-Object Subprocess COM Worker (`cu-adapters/src/worker.rs`, `cu-mcp-server/src/main.rs`)**: single-binary multi-mode `--com-worker --app <photoshop|coreldraw|excel|word> --parent-pid <pid> --session-nonce <nonce>` isolated inside a per-worker Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK | 2GB PROCESS_MEMORY | UILIMIT_EXITWINDOWS`) so killing a hung worker never kills user-owned Photoshop/Excel/Word processes.
- **Zero-race handshake & non-deadlocking I/O**: worker blocks on `WorkerRequest::Handshake { nonce }` until `AssignProcessToJobObject` completes; dedicated stdout reader and stderr drain threads prevent 4 KB pipe deadlocks; `SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX)` suppresses blocking WER dialogs; parent-death watchdog ensures clean worker exit.
- **At-most-once `Started` receipt & kill ladder**: timeouts before `Started` return `SafeRetryableTimeout`; timeouts after `Started` send `Cancel`, wait the grace period, then `TerminateJobObject` and return `KilledAfterStart` (`UnknownEffect`, never blindly retried).
- **Integrity-level verification & circuit breaker**: `check_process_integrity_match` prevents medium-integrity workers from silently launching duplicate elevated COM servers; `WorkerCircuitBreaker` trips into 10-minute `Degraded` cooldown after 3 crashes in 5 minutes.

## [1.5.0] - 2026-12-07

Stage 1 of the v2.0 roadmap: Write-Ahead Transaction Supervisor (`ActionTxnSupervisor`), CRC32 NTFS-flushed WAL `Journal`, explicit-trust `Evidence` model, and async in-place redacting `.cu_trace` `FlightRecorder`.

### Added

- **Write-Ahead `WalJournal` & Explicit-Trust `Evidence` (`cu-core/src/journal.rs`)**: two-phase `Intent -> FlushFileBuffers -> Execute -> Outcome -> FlushFileBuffers` WAL with `schema_version=1`, IEEE CRC32 per line, torn-tail crash recovery, `uncommitted_intents()` recovery scan, and non-`Default` `Evidence::trust` (`UserIntent | ServerPolicy | LocalState | UntrustedScreen | UntrustedDom | UntrustedDocument`).
- **`ActionTxnSupervisor` (`cu-engine/src/txn.rs`)**: 4-tuple idempotency key `(request_id, step_index, action_hash, precondition_hash)`, frozen-request enforcement after `UnknownEffect`, negative postcondition modal checking, data-driven `RetryPolicy` (forbidding blind retries on `UnknownEffect`/`AbortedPolicy`/`AbortedPrecondition`), and bidirectional hash linking with `AuditLog` (`head_hash()`). Verified with 100-crash recovery stress test.
- **Async `.cu_trace` `FlightRecorder` (`cu-engine/src/flight_recorder.rs`)**: mandatory in-place BGRA redaction (`redact_bgra_in_place`) BEFORE PNG encoding, `strip_sensitive_tokens` replay-prevention scrubbing (`cu_ok_*`, `pending_token`, `approval_token`, `nonce`), bounded `sync_channel(64)` writer with `dropped_frames` counter, `manifest.json` FNV-1a file hashes, and automatic 200 MB size-budget degradation to `MetadataOnly`.

## [1.0.0] - 2026-12-07

Production v1.0.0 release: unified side-effect policy enforcement, pre-click TOCTOU & stale-frame guards, untrusted screen provenance framing, tamper-evident hash-chained audit ledger, and synchronized documentation.

### Added

- **Hash-chained `AuditLog` (`cu-core/src/audit.rs`)**: records policy blocks, stale-frame aborts, and TOCTOU interventions in a tamper-evident FNV-1a hash chain (`verify_chain()`) with redacted summaries.
- **Unified `PolicyGuard::check_app_script`**: `desktop_app_script` (Photoshop ExtendScript / CorelDRAW / Office COM) now passes through the same policy gate, blocking `system.callSystem`, `app.system()`, `.execute()`, and `.remove()` unless explicitly authorized (and permanently blocking `RiskLevel::Critical` shell execution).
- **Pre-click TOCTOU & stale-frame protection**: `desktop_click` verifies `expected_frame_id` (`STALE_FRAME_ABORT`) and checks `WindowFromPoint` + `GetAncestor(GA_ROOT)` (`TOCTOU_WINDOW_CHANGED`) right before sending input.
- **Untrusted screen content provenance**: `desktop_observe` explicitly frames UIA/OCR output with `[UNTRUSTED_DESKTOP_CONTENT]` to isolate screen data from instructions.

## [0.5.1] - 2026-12-07

PolicyGuard clipboard-paste & UAC Critical AlwaysBlock hardening, plus black-frame cache guard and `frame_id`/`base_frame_id` tracking.

### Fixed

- **Clipboard paste bypass & UAC `RiskLevel::Critical` AlwaysBlock (`cu-core/src/safety.rs`, `cu-engine`)**: `DesktopEngine::clipboard_set` now enforces `PolicyGuard::check_clipboard_text` (blocking obfuscated `powershell -enc` / `rm -rf` / `format` clipboard writes), and UAC/secure-desktop processes (`consent.exe`, `credentialuibroker.exe`) plus disk/boot destruction commands are `RiskLevel::Critical` (`pending_token = NONE_ALWAYS_BLOCK`, never overridable).
- **Black-frame cache guard & `frame_id` protocol (`cu-engine`)**: `DesktopEngine::observe` never overwrites `last_frame` with an all-black/secure-desktop frame, never marks black frames `unchanged`, and emits `frame_id` / `base_frame_id` in observation metadata.

## [0.5.0] - 2026-12-07

Server-side high-risk policy guardrail with one-time approval tokens, 32x32 block-tiled frame diff, and atomic anchor-based cross-session layout memory.

### Added

- **Server-side high-risk `PolicyGuard` (`cu-core/src/safety.rs` & `cu-engine`)**: blocks destructive hotkeys (`Alt+F4`, `Win+R`, `Win+X`, `Shift+Delete`, `Ctrl+Shift+Esc`, `Ctrl+Alt+Del`), obfuscated/split-typed destructive commands (`rm -rf`, `format`, `powershell -e/-ec/-enc`, `iex`, fullwidth/zero-width/caret normalization + 128-char rolling per-HWND session buffer), and sensitive password-manager/credential processes. Returns `POLICY_BLOCKED` with a server-issued one-time `pending_token` bound to `(action_hash, target_hwnd, 60s TTL)` — never trusting a self-certified model boolean — and logs structured audit entries (`win_cu_audit`).
- **32x32 block-tiled frame diff (`cu-perception/src/vision/frame_diff.rs`)**: `compute_tiled_diff` prevents small UI changes (popups, checkboxes, toasts on 3440x1440 ultrawide displays) from being diluted below a global MAD threshold, wired directly into `DesktopEngine::observe`.
- **Atomic anchor-based `LayoutMemory` (`cu-engine/src/layout_memory.rs`)**: keys by `(exe_hash, window_class, integer_dpi, width_bucket, height_bucket, control_name)`, stores nearest-corner `AnchorEdge` + pixel offsets relative to `DWMWA_EXTENDED_FRAME_BOUNDS` for resize resilience, refuses destructive/financial controls, decays confidence on misses, enforces LRU cap (512), and persists atomically via `.tmp -> rename` with `schema_version = 1` and FNV-1a integrity verification.

## [0.4.0] - 2026-12-07

End-to-end MCP exposure for per-HWND WGC capture, capture-excluded HUD highlights, `SetWinEventHook` event-driven UIA invalidation, and CorelDRAW/Office COM adapters.

### Added

- **Per-HWND WGC `desktop_observe(hwnd=...)`**: `desktop_observe` now accepts an optional `hwnd` parameter wired through `CuaApi::observe_window` -> `CaptureChain::capture_window` (`WGC -> PrintWindow(PW_RENDERFULLCONTENT) -> DXGI/GDI`) so MCP callers can capture occluded/GPU-composited windows directly.
- **Optional `hud=true` on `desktop_click` / `desktop_drag`**: lazy-initializes the `WDA_EXCLUDEFROMCAPTURE` `HudOverlay` inside `DesktopEngine` to highlight target ROIs without ever polluting screen captures or OCR.
- **Event-driven UIA cache invalidation (`cu-core/src/events.rs`)**: `WinEventMonitor` subscribes to `EVENT_SYSTEM_FOREGROUND` and `EVENT_OBJECT_DESTROY` via `SetWinEventHook(WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)` on a dedicated message-pump thread, immediately invalidating `(pid, hwnd)` entries in `AdaptiveUiaCache`.
- **CorelDRAW & Office (Excel / Word) COM adapters (`cu-adapters`)**: `CorelDrawComAdapter` (`CorelDRAW.Application`) and `OfficeComAdapter` (`Excel.Application` / `Word.Application`) attach via ROT `GetActiveObject` (never cold-launching), run on STA threads with hard timeout and `CoCancelCall`, and are exposed through `desktop_app_script(app="photoshop" | "coreldraw" | "excel" | "word", ...)`.

## [0.3.0] - 2026-12-07

Real `Windows.Graphics.Capture` (WGC) per-HWND capture, Photoshop COM `IMessageFilter` + `CoCancelCall`, and `WDA_EXCLUDEFROMCAPTURE` click-through HUD overlay.

### Added

- **Synchronous zero-tokio `Windows.Graphics.Capture` (`cu-core/src/capture/wgc.rs`)**: `capture_window_wgc(hwnd, region)` uses `IGraphicsCaptureItemInterop::CreateForWindow` + `Direct3D11CaptureFramePool::CreateFreeThreaded` + `FrameArrived` signaled via `(Mutex<bool>, Condvar)` and D3D11 staging readback, disabling the Win11 yellow border & cursor (best-effort) and cropping cleanly to `DWMWA_EXTENDED_FRAME_BOUNDS`. Wired into `CaptureChain::capture_window(hwnd, region)` with priority `WGC -> PrintWindow(PW_RENDERFULLCONTENT) -> DXGI/GDI`.
- **COM `IMessageFilter` + `CoCancelCall` (`cu-adapters/src/photoshop.rs`)**: registers `RetryMessageFilter` on the persistent Photoshop STA thread (`SERVERCALL_RETRYLATER` auto-retries every 200ms up to 5s instead of failing immediately with `RPC_E_CALL_REJECTED`), enables `CoEnableCallCancellation`, and actively invokes `CoCancelCall(sta_tid, 0)` on wall-clock timeout.
- **Capture-excluded click-through HUD (`cu-core/src/hud.rs`)**: `HudOverlay` runs a dedicated Win32 message-pump thread creating a `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` overlay that strictly enforces `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` before showing, rendering translucent premultiplied-BGRA target highlights via `UpdateLayeredWindow` without ever polluting DXGI/WGC/OCR/pixel-diff captures.

## [0.2.1] - 2026-12-07

P0 concurrency, coordinate alignment, COM STA safety, and UIA scoping hardening.

### Fixed

- **Per-`requestId` MCP cancellation (`cu-mcp-server`)**: replaced the global `AtomicBool` with `CancelRegistry` (`HashMap<RequestId, Arc<AtomicBool>>`) so cancelling a queued request never kills an in-flight request and late cancellations never hit subsequent requests. Added reader-thread fast-path for `ping` (single synchronized writer + flush), bounded `sync_channel(64)`, `catch_unwind` around `handle_line`, and panic-hook + stdin-EOF `release_held()` cleanup.
- **Persistent Photoshop COM STA worker & `$.evalFile` (`cu-adapters`)**: replaced per-call STA thread spawning with a single persistent STA worker + `AtomicBool` busy guard (`AdapterError::Busy`) to prevent thread leaks and duplicate non-idempotent retries after timeout. Switched live JSX execution to temp `.jsx` + `$.evalFile(new File(...))` with structured `try/catch` error reporting and `EXCEPINFO` extraction on `DISP_E_EXCEPTION`, dropping `IDispatch` before `CoUninitialize`.
- **`PrintWindow` coordinate alignment & hung-window guard (`cu-core`)**: added `IsIconic` and `SendMessageTimeoutW(WM_NULL, SMTO_ABORTIFHUNG, 500ms)` liveness check before `PrintWindow`, render at `GetWindowRect` and crop precisely to `DWMWA_EXTENDED_FRAME_BOUNDS` (eliminating ~7px DWM shadow-border click drift), deselect `HBITMAP` before `GetDIBits`, force alpha=255, and RAII-guard all GDI handles (`HDC`, memory `HDC`, `HBITMAP`).
- **`InputGuard` lock race & non-blocking key-up (`cu-core`)**: `press()` now holds `self.held.lock()` across `send_down` + push to eliminate concurrent `release_all()` races; `release()`/`release_all()` pop under lock and send `send_up` outside the lock, re-recording failed keys on `poisoned` for retry/diagnostics.
- **Per-HWND `AdaptiveUiaCache` (`cu-perception`)**: switched cache keys from `(pid, class_name)` to `(pid, hwnd)` so one loading Chromium/Electron tab cannot blacklist sibling browser windows, added a 500ms minimum interval between consecutive 0-element probes, excluded errored/timed-out scans and minimized/hidden windows (allowing maximized GPU apps to cache), and added bounded capacity eviction.

## [0.2.0] - 2026-12-07

Application semantic adapters, perceptual action verification, dry-run previews, and Windows integration CI.

### Added

- **Application semantic adapter layer**: new workspace crate `crates/cu-adapters` with a thread-safe `AppAdapter` abstraction and graceful `AdapterError` taxonomy for application-native scripting interfaces.
- **Photoshop COM proof of concept**: `PhotoshopComAdapter` resolves `Photoshop.Application`, prefers an already-running ROT instance via `GetActiveObject`, falls back to `CoCreateInstance`, invokes `DoJavaScript` through late-bound `IDispatch`, validates empty/oversized JSX before COM, and cleanly reports `Unavailable` on machines without Photoshop. `probe_photoshop_com()` exposes registration/ROT diagnostics.
- **`desktop_app_script` MCP tool** (18 tools total): `app="photoshop"`, `script`, and `dry_run`. Dry-run returns a structured preview with `com_invoked=false` and never touches COM; unsupported apps and blank scripts fail explicitly.
- **High-risk input dry-runs**: `desktop_click`, `desktop_type`, `desktop_hotkey`, and `desktop_drag` now accept `dry_run` and return structured `ActionReport` JSON containing resolved physical coordinates/target rectangles, key/modifier VK codes, `attempts=0`, and `win32_input_sent=false` without sending OS input.
- **Perceive-act-verify loop**: `desktop_click` and `desktop_type` now accept `verify` and `max_retries`. Verification captures a local ROI before acting (`120x80` around click targets, clamped to the primary monitor; active/target window rect for typing), executes, settles for 120ms, captures the same ROI, compares frames using normalized grayscale MAD, retries only while no visual change is detected, and returns `{ ok, verified, mad_diff, attempts, diagnostic }`.
- **Windows integration suite**: `crates/cu-mcp-server/tests/integration_windows.rs` exercises MCP initialize/tools-list, window resolution errors, dry-run previews, 50-round Rhai stability, operations-cap and wall-clock watchdog interception, held-input release state, and dual-format clipboard round-trip/restore.
- **Windows CI**: `.github/workflows/ci-win-cu-rs.yml` runs `cargo fmt --all -- --check`, `cargo test --workspace`, and `cargo build --release --bin win-cu-mcp` on `windows-latest`.

### Changed

- Workspace version is now `0.2.0`; `cu-mcp-server` exposes a reusable library surface for integration tests while keeping the same single-file `win-cu-mcp.exe` binary.
- Input action MCP responses are now structured `ActionReport` JSON instead of plain summary strings. `ok` and `summary` remain stable; verification and dry-run fields are additive.

### Packaging notes

- No tokio, Python, or new heavy runtime dependencies were added. `cu-adapters` uses only the existing `windows`/`thiserror` workspace dependency stack.
- Compiler warning budget remains zero.

## [0.1.0] - 2026-12-07

Initial release-ready native Rust Windows Computer Use MCP engine.

### Added

- **Window targeting ergonomics**: `desktop_windows(action="focus" | "close" | "detect_modal")` now accepts either an explicit `hwnd` or automatic resolution through `process_name` / `title_contains`. Explicit `hwnd` values take precedence; auto-resolution selects the first visible match and reports its `hwnd` and title. No-match failures return a clear `WINDOW_NOT_FOUND` error.
- **Pixel-diff heatmap export**: `desktop_pixel_diff` now supports `save_heatmap_to` for writing the RGBA diff heatmap as a PNG file and `return_heatmap` for attaching the heatmap PNG as an MCP image content block alongside the JSON summary. Empty paths and missing parent directories are rejected explicitly; PNG encoding and filesystem errors are propagated.
- **Dual-format clipboard images**: `cu-core` now writes clipboard images in one clipboard open/empty/write cycle as both:
  - `CF_DIB`: 40-byte `BITMAPINFOHEADER`, 32-bit BGRA, `BI_RGB`, positive bottom-up `biHeight`, with alpha bytes preserved; and
  - the registered `PNG` clipboard format (`CF_PNG`) containing the exact source PNG bytes.
  `desktop_clipboard(action="set_image", path="...")` loads a PNG file and publishes both formats; `action="formats"` enumerates clipboard formats for verification.
- **Watchdog regression coverage**: added `rhai_wallclock_watchdog_stops_slow_loop_and_releases_held`, proving slow Rhai loops using `cua_sleep` are stopped by the wall-clock watchdog (not the operations cap) and held inputs are released.
- **Release verification tests**: unit coverage for window resolution precedence/no-match behavior, heatmap export for diff/no-diff/invalid-path cases, DIB alpha-preserving row order, live clipboard `CF_DIB` + `PNG` round-trip, and MCP heatmap image attachment.

### Deferred

- Photoshop COM `DoJavaScript` integration is explicitly **deferred to v0.2.0** and is not part of the v0.1.0 release scope. v0.1.0 Photoshop workflows use the native window, input, clipboard, eyedropper, and pixel-audit primitives.

### Packaging notes

- No new crate dependencies were added for the v0.1.0 release-readiness items.
- Release binary target: `win-cu-mcp.exe` (`cargo build --release --bin win-cu-mcp`).
