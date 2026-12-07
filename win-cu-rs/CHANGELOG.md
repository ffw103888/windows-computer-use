# Changelog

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
