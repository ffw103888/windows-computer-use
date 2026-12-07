//! Abstract `ScriptRuntime` trait and concise Rhai `cua` API reference cheat sheet.

use crate::error::SandboxResult;

#[derive(Debug, Clone)]
pub struct RunCodeResult {
    pub ok: bool,
    pub stdout: String,
    pub inspected_texts: Vec<String>,
    pub elapsed_ms: u64,
    pub released_on_error: usize,
    pub error: Option<String>,
}

/// Abstract persistent script runtime (v1: `RhaiRuntime`; future feature: `MontyRuntime`).
pub trait ScriptRuntime: Send {
    fn run(&mut self, code: &str) -> SandboxResult<RunCodeResult>;
    fn reset(&mut self) -> String;
    fn name(&self) -> &'static str;
}

pub const API_REFERENCE_DOC: &str = r##"# win-cu-rs `desktop_run_code` Rhai API Reference (v0.1)

Persistent Rhai session: top-level `let` variables survive across calls!
Call `inspect(val)` to project ONLY selected results back into LLM context.
On any script error, all held keys/mouse buttons are automatically released in LIFO order.

## Pre-loaded Functions
- `inspect(val)` / `print(msg)`
- `cua_windows(process, title)` -> JSON string of visible windows (pass "" for no filter)
- `cua_focus(hwnd, strict)` -> bool
- `cua_close_window(hwnd, timeout_ms)` -> bool
- `cua_detect_modal(hwnd)` -> i64 (modal hwnd or 0)
- `cua_find_text(query, fuzzy)` -> JSON string of matches (supports '|' OR queries)
- `cua_click(x, y, space, button, clicks)` -> string (`space`: "last"|"window"|"desktop"|"px")
- `cua_click_px(x, y)` -> string
- `cua_click_text(query, fuzzy)` -> string
- `cua_type(text, clear_first, press_enter)` -> string
- `cua_hotkey(keys)` -> string (e.g. "ctrl+s", "ctrl+shift+p")
- `cua_drag(fx, fy, tx, ty, space, duration_ms)` -> string
- `cua_scroll(delta_y, delta_x)` -> string
- `cua_mouse_move_rel(dx, dy, steps, duration_ms)` -> ()
- `cua_wait_text(query, timeout_ms, fuzzy)` -> bool
- `cua_sleep(ms)` -> ()
- `cua_clipboard_get()` / `cua_clipboard_set(text)`
- `cua_pick_color(x, y, space)` -> "#RRGGBB"
- `cua_release_held()` -> i64
"##;
