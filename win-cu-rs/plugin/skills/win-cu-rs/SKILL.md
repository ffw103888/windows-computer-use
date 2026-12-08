---
name: win-cu-rs
description: >-
  Native Rust Windows desktop automation & cross-app workflow MCP OS (`win-cu-rs` v3.1.4:
  `win-cu-mcp.exe` + stateless Chrome/Edge `win-cu-nm-shim.exe`). Provides capability-routed
  execution (`OfflineFile > COM > Plugin > CDP > UIA > Vision > GUI`), opt-in Job-Object
  `ScreenRecorder` (`record_start`/`record_status`/`record_stop` -> MP4+WebP with Privacy Guard),
  WAL offline `ArtifactPipeline` (CSV/XLSX/DOCX/PPTX/PDF/SRT/EDL), Chinese `ImeBroker`, `DialogBroker`,
  Design `CanvasModel` + CIEDE2000/SVG QA, Video `RationalTime` + `RenderSupervisor`,
  Self-Media `ContentPackage` + `DraftOnly` `PublishBoundaryGuard`, `WorkflowCheckpoint` +
  Human Handoff, `ActionTxnSupervisor` + CRC32 WAL, Job-Object COM Worker pool, MV3 OOPIF
  browser bridge, 3-path pre-encode redacting `FlightRecorder`, `PolicyGuard`, WGC capture,
  `WDA_EXCLUDEFROMCAPTURE` HUD, and deterministic RAII `InputGuard`.
---

# win-cu-rs Playbook

1. **Discover & Focus**: Call `desktop_windows(action="list")` to find visible windows and check `uipi_blocked`. Use `desktop_windows(action="focus", hwnd=..., strict=true)` when a handle is known, or omit `hwnd` and pass `process_name` / `title_contains` to auto-resolve the first matching visible window. The same resolution works for `close` and `detect_modal`; no match returns `WINDOW_NOT_FOUND`.
2. **Zero-Image Semantic Actions**: Prefer `desktop_click_text`, `desktop_find_text`, and `desktop_wait_text` (supports `|` OR queries like `"运行|确定"` and fuzzy fallback). For high-risk raw input, first call `desktop_click` / `desktop_type` / `desktop_hotkey` / `desktop_drag` with `dry_run=true` and inspect resolved coordinates/keys plus `win32_input_sent=false`. For click/type actions expected to alter pixels, use `verify=true` and inspect `verified`, `mad_diff`, `attempts`, and `diagnostic`.
3. **Persistent Rhai Automation**: Use `desktop_run_code` (Rhai syntax, persistent top-level `let` variables across calls, `inspect(val)` selective projection) for multi-step loops and waits in 1 round-trip.
4. **Designer QA & Atomic Drag**: Use `desktop_drag(modifiers=["space"])` / `["shift"]` (RAII LIFO guarded), `desktop_pick_color(x, y, space="px")`, and `desktop_pixel_diff(design_rect, rendered_rect)`. Add `save_heatmap_to="path/to/heatmap.png"` to export the diff heatmap and/or `return_heatmap=true` to receive the PNG inline with the JSON audit summary.
5. **Photoshop Semantic Adapter**: Use `desktop_app_script(app="photoshop", script=jsx, dry_run=true)` to preview JSX without invoking COM. Omit `dry_run` to execute through Photoshop COM `DoJavaScript`; Photoshop absence is reported cleanly as unavailable.
6. **Clipboard Formats & Images**: Use `desktop_clipboard(action="formats")` to list clipboard formats. Use `desktop_clipboard(action="set_image", path="image.png")` to write a PNG file as both alpha-preserving 32-bit BGRA `CF_DIB` and exact-byte registered `PNG` (`CF_PNG`), maximizing compatibility with Photoshop and other Windows applications.
7. **Opt-In Automatic Screen Recording (`v3.1.0`)**: Use `desktop_operate(action="record_start", hwnd=..., output_path="...", fps_num=15, crf=20)` (prefer per-window `hwnd`/`window_title` or `region` for privacy), inspect live progress via `record_status`, and finalize `+faststart` MP4 + looping WebP via `desktop_operate(action="record_stop", export_webp=true)`.
8. **Safety**: Moving cursor to `(0, 0)` or pressing `Pause` / `Ctrl+Alt+Shift+Q` triggers immediate emergency stop and releases all held inputs. Call `desktop_reset` to clear state.
