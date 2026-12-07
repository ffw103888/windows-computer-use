//! Synchronous line-delimited stdio JSON-RPC 2.0 MCP server loop.

use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use serde_json::{json, Value};

use crate::protocol::{
    Request, Response, INVALID_PARAMS, INVALID_REQUEST, METHOD_NOT_FOUND, PARSE_ERROR,
};
use crate::tools::{call_tool, list_tools, ToolContext};

pub const SERVER_NAME: &str = "win-cu-rs";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PROTOCOL_VERSION: &str = "2024-11-05";

/// Handle a single JSON-RPC 2.0 request line and return an optional response.
pub fn handle_line(line: &str, ctx: &ToolContext) -> Option<Response> {
    let req: Request = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(e) => {
            return Some(Response::err(
                Value::Null,
                PARSE_ERROR,
                format!("parse error: {e}"),
            ))
        }
    };

    // Notifications (no `id`) must not produce a JSON-RPC response.
    let id = req.id?;
    if req.jsonrpc != "2.0" {
        return Some(Response::err(id, INVALID_REQUEST, "jsonrpc must be '2.0'"));
    }

    match req.method.as_str() {
        "initialize" => Some(Response::ok(
            id,
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false }
                },
                "serverInfo": {
                    "name": SERVER_NAME,
                    "version": SERVER_VERSION
                },
                "instructions": "win-cu-rs native Rust Windows Computer Use MCP server. Use desktop_run_code (persistent Rhai runtime) for multi-step flows, desktop_click_text/desktop_find_text for zero-image semantic actions, and desktop_pick_color/desktop_pixel_diff for UI/design QA. All held keys are RAII LIFO guarded."
            }),
        )),
        "ping" => Some(Response::ok(id, json!({}))),
        "tools/list" => Some(Response::ok(id, json!({ "tools": list_tools() }))),
        "tools/call" => {
            let params = req.params.unwrap_or(Value::Null);
            let Some(name) = params.get("name").and_then(|v| v.as_str()) else {
                return Some(Response::err(
                    id,
                    INVALID_PARAMS,
                    "tools/call missing 'name'",
                ));
            };
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let (content, is_error) = call_tool(name, &args, ctx);
            Some(Response::ok(
                id,
                json!({
                    "content": content,
                    "isError": is_error
                }),
            ))
        }
        other => Some(Response::err(
            id,
            METHOD_NOT_FOUND,
            format!("method not found: {other}"),
        )),
    }
}

/// Shared cancellation state updated by the reader thread on `notifications/cancelled`.
#[derive(Debug, Default, Clone)]
pub struct CancelState {
    cancelled: Arc<AtomicBool>,
}

impl CancelState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn request_cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub fn reset(&self) {
        self.cancelled.store(false, Ordering::SeqCst);
    }
}

/// Inspect a JSON-RPC notification line for MCP `notifications/cancelled`.
pub fn check_cancel_notification(line: &str, cancel: &CancelState) -> bool {
    if let Ok(req) = serde_json::from_str::<Request>(line) {
        if req.id.is_none() && req.method == "notifications/cancelled" {
            cancel.request_cancel();
            return true;
        }
    }
    false
}

/// Run the 2-thread (Reader + Worker) cancelable stdio MCP JSON-RPC loop until EOF (zero tokio).
pub fn run_stdio<R: BufRead + Send + 'static, W: Write>(
    mut reader: R,
    mut writer: W,
    ctx: &ToolContext,
) -> std::io::Result<()> {
    let (tx, rx) = mpsc::channel::<String>();
    let cancel = CancelState::new();
    let cancel_reader = cancel.clone();

    let reader_handle = std::thread::Builder::new()
        .name("win-cu-mcp-reader".into())
        .spawn(move || -> std::io::Result<()> {
            let mut line = String::new();
            loop {
                line.clear();
                let n = reader.read_line(&mut line)?;
                if n == 0 {
                    break;
                }
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if check_cancel_notification(trimmed, &cancel_reader) {
                    continue;
                }
                if tx.send(trimmed.to_string()).is_err() {
                    break;
                }
            }
            Ok(())
        })?;

    for trimmed in rx {
        cancel.reset();
        if let Some(resp) = handle_line(&trimmed, ctx) {
            let encoded = serde_json::to_string(&resp)
                .unwrap_or_else(|e| format!("{{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{{\"code\":-32603,\"message\":\"{e}\"}}}}"));
            writeln!(writer, "{encoded}")?;
            writer.flush()?;
        }
    }

    let _ = reader_handle.join();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cu_core::geometry::{Point, Rect, Space};
    use cu_perception::types::{IconMatch, TextMatch};
    use cu_sandbox::api::{
        ActionOptions, ActionReport, CuaApi, Observation, PixelDiffSummary, WindowSummary,
    };
    use cu_sandbox::error::SandboxResult;
    use cu_sandbox::RhaiRuntime;
    use parking_lot::Mutex;
    use std::sync::Arc;

    struct MockApi;
    impl CuaApi for MockApi {
        fn windows(&self, _: Option<&str>, _: Option<&str>) -> SandboxResult<Vec<WindowSummary>> {
            Ok(vec![])
        }
        fn focus(&self, _: isize, _: bool) -> SandboxResult<()> {
            Ok(())
        }
        fn close_window(&self, _: isize, _: u64) -> SandboxResult<bool> {
            Ok(true)
        }
        fn detect_modal(&self, _: isize) -> SandboxResult<Option<isize>> {
            Ok(None)
        }
        fn observe(
            &self,
            _: Option<Rect>,
            _: bool,
            _: bool,
            _: bool,
            _: bool,
            _: bool,
        ) -> SandboxResult<Observation> {
            Ok(Observation {
                capture_rect: Rect::new(0, 0, 10, 10),
                uia_elements: vec![],
                text_matches: vec![],
                png_bytes: None,
                diff_percent: None,
                unchanged: false,
                note: String::new(),
            })
        }
        fn find_text(&self, _: &str, _: Option<Rect>, _: bool) -> SandboxResult<Vec<TextMatch>> {
            Ok(vec![])
        }
        fn find_icon(&self, _: &str, _: Option<Rect>, _: f32) -> SandboxResult<Vec<IconMatch>> {
            Ok(vec![])
        }
        fn click(
            &self,
            _: i32,
            _: i32,
            _: Space,
            _: &str,
            _: u32,
            _: Option<u32>,
            _: ActionOptions,
        ) -> SandboxResult<ActionReport> {
            Ok(ActionReport::executed("ok".into()))
        }
        fn click_text(&self, _: &str, _: Option<Rect>, _: bool) -> SandboxResult<String> {
            Ok("ok".into())
        }
        fn type_text(
            &self,
            _: &str,
            _: bool,
            _: bool,
            _: ActionOptions,
        ) -> SandboxResult<ActionReport> {
            Ok(ActionReport::executed("ok".into()))
        }
        fn hotkey(&self, _: &str, _: ActionOptions) -> SandboxResult<ActionReport> {
            Ok(ActionReport::executed("ok".into()))
        }
        fn drag(
            &self,
            _: Point,
            _: Point,
            _: Space,
            _: &str,
            _: &[String],
            _: u64,
            _: ActionOptions,
        ) -> SandboxResult<ActionReport> {
            Ok(ActionReport::executed("ok".into()))
        }
        fn scroll(&self, _: i32, _: i32) -> SandboxResult<String> {
            Ok("ok".into())
        }
        fn mouse_move_rel(&self, _: i32, _: i32, _: u32, _: u64) -> SandboxResult<()> {
            Ok(())
        }
        fn wait_region_change(&self, _: Rect, _: f32, _: u64) -> SandboxResult<bool> {
            Ok(true)
        }
        fn wait_region_settle(&self, _: Rect, _: u64, _: u64) -> SandboxResult<bool> {
            Ok(true)
        }
        fn wait_text(&self, _: &str, _: Option<Rect>, _: u64, _: bool) -> SandboxResult<bool> {
            Ok(true)
        }
        fn sleep(&self, _: u64) -> SandboxResult<()> {
            Ok(())
        }
        fn clipboard_get(&self) -> SandboxResult<Option<String>> {
            Ok(Some("clip".into()))
        }
        fn clipboard_set(&self, _: &str) -> SandboxResult<()> {
            Ok(())
        }
        fn clipboard_formats(&self) -> SandboxResult<Vec<String>> {
            Ok(vec!["CF_UNICODETEXT".into(), "PNG".into()])
        }
        fn clipboard_set_image_file(&self, _: &str) -> SandboxResult<()> {
            Ok(())
        }
        fn pick_color(&self, _: i32, _: i32, _: Space) -> SandboxResult<(u8, u8, u8)> {
            Ok((0xAA, 0xBB, 0xCC))
        }
        fn pixel_diff(
            &self,
            _: Rect,
            _: Rect,
            _: u8,
            _: Option<String>,
            _: bool,
        ) -> SandboxResult<PixelDiffSummary> {
            Ok(PixelDiffSummary {
                width: 10,
                height: 10,
                changed_pixels: 2,
                diff_ratio: 0.02,
                mean_abs_error: 1.5,
                diff_bbox: Some([0, 0, 2, 1]),
                heatmap_saved_to: None,
                heatmap_png: None,
            })
        }
        fn release_held(&self) -> usize {
            0
        }
        fn reset_state(&self) -> String {
            "reset".into()
        }
    }

    #[test]
    fn mcp_handshake_and_tools_list_and_call() {
        let api: Arc<dyn CuaApi> = Arc::new(MockApi);
        let rt: Box<dyn cu_sandbox::ScriptRuntime> = Box::new(RhaiRuntime::new(Arc::clone(&api)));
        let ctx = ToolContext {
            api,
            runtime: Mutex::new(rt),
        };

        let init = handle_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            &ctx,
        )
        .unwrap();
        assert!(init.error.is_none());
        assert_eq!(init.result.unwrap()["serverInfo"]["name"], "win-cu-rs");

        let list = handle_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#, &ctx).unwrap();
        let tools = list.result.unwrap()["tools"].as_array().unwrap().len();
        assert_eq!(tools, 18);

        let call = handle_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"desktop_pick_color","arguments":{"x":10,"y":20,"space":"px"}}}"#,
            &ctx,
        ).unwrap();
        let txt = call.result.unwrap()["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(txt.contains("#AABBCC"));

        let click_element = handle_line(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"desktop_click","arguments":{"element_id":7}}}"#,
            &ctx,
        ).unwrap();
        assert_eq!(click_element.result.unwrap()["isError"], false);

        let formats = handle_line(
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"desktop_clipboard","arguments":{"action":"formats"}}}"#,
            &ctx,
        ).unwrap();
        let formats_txt = formats.result.unwrap()["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(formats_txt.contains("CF_UNICODETEXT"));
        assert!(formats_txt.contains("PNG"));
    }
}
