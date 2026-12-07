# `win-cu-rs` v1.0.0 — Native Rust Windows Computer Use MCP Engine

Zero-Python, zero-`tokio`, single-binary (`~2.9 MB`) native Rust Windows desktop automation & UI/Design QA MCP server (`win-cu-mcp.exe`).

## Architecture (6 Unidirectional Crates)

```text
cu-mcp-server  (sync stdio JSON-RPC 2.0, per-requestId CancelRegistry, reader-thread ping fast-path)
  └─ cu-engine      (DesktopEngine: CuaApi, ActionVerdict, PolicyGuard, AuditLog, LayoutMemory)
       ├─ cu-sandbox    (CuaApi trait + persistent Rhai runtime: 500k ops cap + 30s wall-clock watchdog)
       ├─ cu-adapters   (Photoshop STA+IMessageFilter+CoCancelCall+$.evalFile, CorelDRAW, Excel, Word)
       ├─ cu-perception (per-HWND AdaptiveUiaCache, WinRT OCR, rayon ZNCC, 32x32 tiled diff, SoM)
       └─ cu-core       (4-space geometry, Per-Monitor V2 DPI, WGC/PrintWindow/DXGI/GDI, RAII InputGuard,
                         PolicyGuard, AuditLog, SetWinEventHook, WDA_EXCLUDEFROMCAPTURE HUD)
```

## Key Capabilities (v1.0.0)

- **Capture & Perception**:
  - Per-HWND synchronous `Windows.Graphics.Capture` (`CreateFreeThreaded` + `RemoveFrameArrived` teardown + `RowPitch` staging readback + `DWMWA_EXTENDED_FRAME_BOUNDS` crop) → `PrintWindow(PW_RENDERFULLCONTENT + WM_NULL liveness)` → `DXGI` / `GDI` fallback.
  - `32x32` block-tiled frame diff (`compute_tiled_diff`) preventing small popups/checkboxes on `3440x1440` displays from being diluted below global MAD thresholds, plus black-frame cache protection and `frame_id` / `base_frame_id` tracking.
  - Native `Windows.Media.Ocr` + `rayon` ZNCC template matching + per-HWND `AdaptiveUiaCache` with `SetWinEventHook` event-driven invalidation.
- **Safety, Audit & Input Determinism**:
  - Deterministic RAII `InputGuard` (`press()` lock-held + non-blocking `release()` + panic hook & stdin-EOF `release_held()`).
  - Unified `PolicyGuard` covering `desktop_type` (with 128-char rolling per-HWND buffer + zero-width/fullwidth/caret normalization), `desktop_hotkey`, `desktop_clipboard`, and `desktop_app_script` (ExtendScript `system.callSystem` / `app.system()` / `.remove()`), issuing server-bound one-time approval tokens (`action_hash`, `hwnd`, 60s TTL) and permanently blocking `RiskLevel::Critical` actions (UAC `consent.exe`, `format c:`, `diskpart`, `bcdedit`).
  - Pre-click TOCTOU (`WindowFromPoint` + `GetAncestor(GA_ROOT)`) and `expected_frame_id` stale-frame abort, untrusted screen provenance tagging (`[UNTRUSTED_DESKTOP_CONTENT]`), and tamper-evident FNV-1a hash-chained `AuditLog`.
  - Capture-excluded click-through HUD (`WDA_EXCLUDEFROMCAPTURE`, `WM_NCHITTEST -> HTTRANSPARENT`, `WM_MOUSEACTIVATE -> MA_NOACTIVATE`).
- **18 MCP Tools**: `desktop_windows`, `desktop_observe` (with `hwnd`), `desktop_find_text`, `desktop_click_text`, `desktop_wait_text`, `desktop_click` (`dry_run`, `verify`, `hud`, `expected_frame_id`), `desktop_type` (`dry_run`, `verify`, `approval_token`), `desktop_hotkey` (`dry_run`, `approval_token`), `desktop_drag` (`modifiers`, `dry_run`, `hud`), `desktop_scroll`, `desktop_batch`, `desktop_wait`, `desktop_clipboard` (dual-format `CF_DIB` + `PNG`), `desktop_run_code` (Rhai), `desktop_reset`, `desktop_app_script` (`photoshop`, `coreldraw`, `excel`, `word`), `desktop_pick_color`, `desktop_pixel_diff`.

## Build & Test

Toolchain: `stable-x86_64-pc-windows-gnullvm` + `llvm-mingw` (configured in `rust-toolchain.toml`, no MSVC runtime dependency).

```powershell
cargo fmt --all -- --check
cargo test --workspace
cargo build --release --bin win-cu-mcp
```

Interactive desktop acceptance test (run in a normal desktop PowerShell session):

```powershell
cargo test -p cu-core --test v030_live_acceptance -- --ignored --nocapture
```
