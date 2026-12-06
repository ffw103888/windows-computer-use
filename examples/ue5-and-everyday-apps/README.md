# Everyday Windows Apps + Zero-UIA Unreal Engine 5.5 Examples

Two real, reproducible workflows demonstrating how `windows-computer-use` v0.5.0 handles both standard UIA desktop apps and custom dark GPU UIs (`UIA = 0`) in a single lightweight stack (`mss + Pillow + Win32 ctypes + WinRT OCR`):

1. **Everyday Apps (Calculator + Notepad)**:
   - Native UIA Set-of-Marks grounding (`46` live boxes)
   - Multi-step arithmetic in 1 persistent `desktop_run_code` turn
   - `cua.focus(..., strict=True)` + lossless Unicode CJK typing
   - Safe `cua.close_window()` triggering Windows' Save dialog, dismissed automatically by `cua.handle_modal(("不保存", "Don't Save"))` (~1.4 ms zero-OCR probe when no modal exists)
2. **Zero-UIA Unreal Engine 5.5**:
   - Live 3D Transform edits & Blueprint compilation (`cua.click_text("编译")` -> `cua.close_window()`)
   - Pure-Pillow ZNCC toolbar icon matching (`cua.click_icon("play.png")`, ~28 ms, zero OpenCV)
   - Pure Win32 relative mouse aiming inside Play-In-Editor (`cua.mouse_move_rel(dx, dy)`)

See [`pure_gui_example.py`](pure_gui_example.py) for the runnable `desktop_run_code` patterns.
