# win-cu-rs

Zero-Python, single-binary native Rust Windows Computer Use & UI/Design QA MCP engine for Antigravity.

## Workspace Crates

- `crates/cu-core`: Four-space geometry (`Last`/`Window`/`Desktop`/`Px`), DPI Aware V2, DWM window governance, deterministic RAII `InputGuard` + `KeyHold`, DXGI Desktop Duplication -> WGC -> GDI capture chain, physical Kill-Switch, Unicode clipboard, and dual-format clipboard image writing.
- `crates/cu-perception`: Cached `IUIAutomationCacheRequest` scanner, 3x3 `ElementFromPoint` region seeding, thread-safe `AdaptiveUiaCache`, native WinRT `Windows.Media.Ocr` with dark-theme inversion & CJK fuzzy match, sub-ms `compute_frame_mad`, `rayon` multi-core ZNCC icon matching + NMS, and `pixel_diff` heatmap QA.
- `crates/cu-sandbox`: Dual-track `ScriptRuntime` trait with persistent `RhaiRuntime` (default, 0 CPython dependency) and `monty` feature gate.
- `crates/cu-engine`: Central `DesktopEngine` implementing `CuaApi`.
- `crates/cu-mcp-server`: Zero-tokio synchronous stdio JSON-RPC 2.0 MCP server (`win-cu-mcp.exe`) exposing 17 tools.
- `plugin/`: Ready-to-register Antigravity plugin manifest, `mcp_config.json`, `AGENTS.md`, and `SKILL.md`.

## v0.1.0 MCP Highlights

- `desktop_windows`: list visible windows and optionally filter by `process_name` / `title_contains`. For `focus`, `close`, and `detect_modal`, pass `hwnd` directly or omit it to auto-resolve the first matching visible window; explicit `hwnd` always takes precedence. No match returns `WINDOW_NOT_FOUND`.
- `desktop_pixel_diff`: compare design and rendered rectangles with channel `tolerance`, returning diff ratio, MAE, and diff bbox. Set `save_heatmap_to` to write the diff heatmap PNG to disk, and/or `return_heatmap=true` to receive the heatmap as an MCP `image/png` content block in addition to the JSON summary.
- `desktop_clipboard`: `get`/`set` Unicode text, inspect all clipboard formats with `formats`, or use `set_image` with a PNG `path` to write image data once as both 32-bit BGRA `CF_DIB` (bottom-up DIB preserving alpha) and the registered `PNG` clipboard format (`CF_PNG`).
- `desktop_run_code`: persistent Rhai runtime for multi-step automation with `inspect()` selective projection, automatic LIFO input release on errors, and a wall-clock watchdog.

## Build & Test

```powershell
cargo test --workspace
cargo build --release --bin win-cu-mcp
```

See `CHANGELOG.md` for the v0.1.0 release scope and deferred items.
