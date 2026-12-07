---
name: win-cu-rs
description: >-
  Native Rust single-binary Windows desktop automation and UI/Design QA MCP engine
  (`win-cu-mcp.exe`). Provides DPI-aware DWM window governance, deterministic RAII
  `InputGuard` anti-stuck-key protection, cached UIA + WinRT OCR, rayon ZNCC icon
  matching, persistent Rhai `desktop_run_code`, eyedropper `desktop_pick_color`,
  heatmap-exporting `desktop_pixel_diff`, and dual-format clipboard image placement.
---

# win-cu-rs Playbook

1. **Discover & Focus**: Call `desktop_windows(action="list")` to find visible windows and check `uipi_blocked`. Use `desktop_windows(action="focus", hwnd=..., strict=true)` when a handle is known, or omit `hwnd` and pass `process_name` / `title_contains` to auto-resolve the first matching visible window. The same resolution works for `close` and `detect_modal`; no match returns `WINDOW_NOT_FOUND`.
2. **Zero-Image Semantic Actions**: Prefer `desktop_click_text`, `desktop_find_text`, and `desktop_wait_text` (supports `|` OR queries like `"运行|确定"` and fuzzy fallback).
3. **Persistent Rhai Automation**: Use `desktop_run_code` (Rhai syntax, persistent top-level `let` variables across calls, `inspect(val)` selective projection) for multi-step loops and waits in 1 round-trip.
4. **Designer QA & Atomic Drag**: Use `desktop_drag(modifiers=["space"])` / `["shift"]` (RAII LIFO guarded), `desktop_pick_color(x, y, space="px")`, and `desktop_pixel_diff(design_rect, rendered_rect)`. Add `save_heatmap_to="path/to/heatmap.png"` to export the diff heatmap and/or `return_heatmap=true` to receive the PNG inline with the JSON audit summary.
5. **Clipboard Formats & Images**: Use `desktop_clipboard(action="formats")` to list clipboard formats. Use `desktop_clipboard(action="set_image", path="image.png")` to write a PNG file as both alpha-preserving 32-bit BGRA `CF_DIB` and exact-byte registered `PNG` (`CF_PNG`), maximizing compatibility with Photoshop and other Windows applications.
6. **Safety**: Moving cursor to `(0, 0)` or pressing `Pause` / `Ctrl+Alt+Shift+Q` triggers immediate emergency stop and releases all held inputs. Call `desktop_reset` to clear state.
