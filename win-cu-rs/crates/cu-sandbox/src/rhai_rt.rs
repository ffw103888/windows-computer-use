//! Default persistent `RhaiRuntime` binding `CuaApi` functions with `inspect()` projection
//! and automatic LIFO `release_held()` on error.

use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use rhai::{Dynamic, Engine, EvalAltResult, Scope};

use cu_core::geometry::{Point, Rect, Space};

use crate::api::{ActionOptions, ClearMode, CuaApi};
use crate::error::SandboxResult;
use crate::runtime::{RunCodeResult, ScriptRuntime};

fn parse_space(s: &str) -> Space {
    match s.to_lowercase().as_str() {
        "window" => Space::Window,
        "desktop" => Space::Desktop,
        "px" => Space::Px,
        _ => Space::Last,
    }
}

fn to_eval_err(e: impl std::fmt::Display) -> Box<EvalAltResult> {
    e.to_string().into()
}

fn format_text_matches(matches: &[cu_perception::types::TextMatch]) -> String {
    matches
        .iter()
        .enumerate()
        .map(|(i, m)| {
            format!(
                "[{}] \"{}\" px=({},{}) conf={:.2}",
                i + 1,
                m.text,
                m.screen_center.x,
                m.screen_center.y,
                m.confidence
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;

pub struct RhaiRuntime {
    api: Arc<dyn CuaApi>,
    engine: Engine,
    scope: Scope<'static>,
    stdout_buf: Arc<Mutex<Vec<String>>>,
    inspect_buf: Arc<Mutex<Vec<String>>>,
    deadline: Arc<Mutex<Option<Instant>>>,
    pub timeout_ms: u64,
}

impl RhaiRuntime {
    pub fn new(api: Arc<dyn CuaApi>) -> Self {
        let stdout_buf = Arc::new(Mutex::new(Vec::new()));
        let inspect_buf = Arc::new(Mutex::new(Vec::new()));
        let deadline = Arc::new(Mutex::new(None));
        let mut engine = Engine::new();
        engine.set_max_operations(500_000);
        engine.set_max_call_levels(32);
        {
            let deadline = Arc::clone(&deadline);
            engine.on_progress(move |_| {
                if let Some(end) = *deadline.lock() {
                    if Instant::now() >= end {
                        return Some(Dynamic::from("execution timed out"));
                    }
                }
                None
            });
        }

        // print / inspect
        {
            let buf = Arc::clone(&stdout_buf);
            engine.on_print(move |s| {
                buf.lock().push(s.to_string());
            });
        }
        {
            let ibuf = Arc::clone(&inspect_buf);
            engine.register_fn("inspect", move |val: Dynamic| {
                ibuf.lock().push(val.to_string());
            });
        }

        // Window helpers
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_windows",
                move |proc_name: &str, title: &str| -> Result<String, Box<EvalAltResult>> {
                    let p = (!proc_name.is_empty()).then_some(proc_name);
                    let t = (!title.is_empty()).then_some(title);
                    let wins = a.windows(p, t).map_err(to_eval_err)?;
                    serde_json::to_string(&wins).map_err(to_eval_err)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_focus",
                move |hwnd: i64, strict: bool| -> Result<bool, Box<EvalAltResult>> {
                    a.focus(hwnd as isize, strict).map_err(to_eval_err)?;
                    Ok(true)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_close_window",
                move |hwnd: i64, timeout_ms: i64| -> Result<bool, Box<EvalAltResult>> {
                    a.close_window(hwnd as isize, timeout_ms.max(0) as u64)
                        .map_err(to_eval_err)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_detect_modal",
                move |hwnd: i64| -> Result<i64, Box<EvalAltResult>> {
                    let m = a.detect_modal(hwnd as isize).map_err(to_eval_err)?;
                    Ok(m.unwrap_or(0) as i64)
                },
            );
        }

        // Text / interaction helpers
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_find_text",
                move |query: &str, fuzzy: bool| -> Result<String, Box<EvalAltResult>> {
                    let matches = a.find_text(query, None, fuzzy).map_err(to_eval_err)?;
                    Ok(format_text_matches(&matches))
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_find_text",
                move |query: &str, hwnd: i64, fuzzy: bool| -> Result<String, Box<EvalAltResult>> {
                    let matches = if hwnd != 0 {
                        a.find_text_in_window(hwnd as isize, query, None, fuzzy)
                            .map_err(to_eval_err)?
                    } else {
                        a.find_text(query, None, fuzzy).map_err(to_eval_err)?
                    };
                    Ok(format_text_matches(&matches))
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_find_text",
                move |query: &str,
                      hwnd: i64,
                      left: i64,
                      top: i64,
                      right: i64,
                      bottom: i64,
                      fuzzy: bool|
                      -> Result<String, Box<EvalAltResult>> {
                    let rect = Rect::new(left as i32, top as i32, right as i32, bottom as i32);
                    let matches = if hwnd != 0 {
                        a.find_text_in_window(hwnd as isize, query, Some(rect), fuzzy)
                            .map_err(to_eval_err)?
                    } else {
                        a.find_text(query, Some(rect), fuzzy).map_err(to_eval_err)?
                    };
                    Ok(format_text_matches(&matches))
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_find_text_region",
                move |query: &str,
                      left: i64,
                      top: i64,
                      right: i64,
                      bottom: i64,
                      fuzzy: bool|
                      -> Result<String, Box<EvalAltResult>> {
                    let rect = Rect::new(left as i32, top as i32, right as i32, bottom as i32);
                    let matches = a.find_text(query, Some(rect), fuzzy).map_err(to_eval_err)?;
                    Ok(format_text_matches(&matches))
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_click",
                move |x: i64,
                      y: i64,
                      space: &str,
                      button: &str,
                      clicks: i64|
                      -> Result<String, Box<EvalAltResult>> {
                    a.click(
                        x as i32,
                        y as i32,
                        parse_space(space),
                        button,
                        clicks.max(1) as u32,
                        None,
                        ActionOptions::default(),
                    )
                    .map_err(to_eval_err)
                    .map(|report| report.summary)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_click_verified",
                move |x: i64,
                      y: i64,
                      space: &str,
                      max_retries: i64|
                      -> Result<String, Box<EvalAltResult>> {
                    let opts = ActionOptions {
                        verify: true,
                        max_retries: max_retries.max(0) as u32,
                        ..ActionOptions::default()
                    };
                    let report = a
                        .click(
                            x as i32,
                            y as i32,
                            parse_space(space),
                            "left",
                            1,
                            None,
                            opts,
                        )
                        .map_err(to_eval_err)?;
                    serde_json::to_string(&report).map_err(to_eval_err)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_click_px",
                move |x: i64, y: i64| -> Result<String, Box<EvalAltResult>> {
                    a.click(
                        x as i32,
                        y as i32,
                        Space::Px,
                        "left",
                        1,
                        None,
                        ActionOptions::default(),
                    )
                    .map_err(to_eval_err)
                    .map(|report| report.summary)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_click_text",
                move |query: &str, fuzzy: bool| -> Result<String, Box<EvalAltResult>> {
                    a.click_text(query, None, fuzzy).map_err(to_eval_err)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_click_text",
                move |query: &str, hwnd: i64, fuzzy: bool| -> Result<String, Box<EvalAltResult>> {
                    if hwnd != 0 {
                        a.click_text_in_window(hwnd as isize, query, None, fuzzy)
                            .map_err(to_eval_err)
                    } else {
                        a.click_text(query, None, fuzzy).map_err(to_eval_err)
                    }
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_type",
                move |text: &str,
                      clear_first: bool,
                      press_enter: bool|
                      -> Result<String, Box<EvalAltResult>> {
                    a.type_text(text, clear_first, press_enter, ActionOptions::default())
                        .map_err(to_eval_err)
                        .map(|report| report.summary)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_type_mode",
                move |text: &str,
                      clear_first: bool,
                      clear_mode: &str,
                      press_enter: bool|
                      -> Result<String, Box<EvalAltResult>> {
                    let mode = match clear_mode.trim().to_ascii_lowercase().as_str() {
                        "home_shift_end" => ClearMode::HomeShiftEnd,
                        _ => ClearMode::CtrlA,
                    };
                    let opts = ActionOptions {
                        clear_mode: mode,
                        ..ActionOptions::default()
                    };
                    a.type_text(text, clear_first, press_enter, opts)
                        .map_err(to_eval_err)
                        .map(|report| report.summary)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_type_verified",
                move |text: &str,
                      clear_first: bool,
                      press_enter: bool,
                      max_retries: i64|
                      -> Result<String, Box<EvalAltResult>> {
                    let opts = ActionOptions {
                        verify: true,
                        max_retries: max_retries.max(0) as u32,
                        ..ActionOptions::default()
                    };
                    let report = a
                        .type_text(text, clear_first, press_enter, opts)
                        .map_err(to_eval_err)?;
                    serde_json::to_string(&report).map_err(to_eval_err)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_hotkey",
                move |keys: &str| -> Result<String, Box<EvalAltResult>> {
                    a.hotkey(keys, ActionOptions::default())
                        .map_err(to_eval_err)
                        .map(|report| report.summary)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_hotkey_verified",
                move |keys: &str, max_retries: i64| -> Result<String, Box<EvalAltResult>> {
                    let opts = ActionOptions {
                        verify: true,
                        max_retries: max_retries.max(0) as u32,
                        ..ActionOptions::default()
                    };
                    let report = a.hotkey(keys, opts).map_err(to_eval_err)?;
                    serde_json::to_string(&report).map_err(to_eval_err)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_hotkey_delayed",
                move |keys: &str, delay_ms: i64| -> Result<String, Box<EvalAltResult>> {
                    let rep = a
                        .hotkey(keys, ActionOptions::default())
                        .map_err(to_eval_err)?;
                    if delay_ms > 0 {
                        a.sleep(delay_ms as u64).map_err(to_eval_err)?;
                    }
                    Ok(rep.summary)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_drag",
                move |fx: i64,
                      fy: i64,
                      tx: i64,
                      ty: i64,
                      space: &str,
                      duration_ms: i64|
                      -> Result<String, Box<EvalAltResult>> {
                    a.drag(
                        Point::new(fx as i32, fy as i32),
                        Point::new(tx as i32, ty as i32),
                        parse_space(space),
                        "left",
                        &[],
                        duration_ms.max(50) as u64,
                        ActionOptions::default(),
                    )
                    .map_err(to_eval_err)
                    .map(|report| report.summary)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_scroll",
                move |dy: i64, dx: i64| -> Result<String, Box<EvalAltResult>> {
                    a.scroll(dy as i32, dx as i32).map_err(to_eval_err)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_mouse_move_rel",
                move |dx: i64,
                      dy: i64,
                      steps: i64,
                      duration_ms: i64|
                      -> Result<(), Box<EvalAltResult>> {
                    a.mouse_move_rel(
                        dx as i32,
                        dy as i32,
                        steps.max(1) as u32,
                        duration_ms.max(0) as u64,
                    )
                    .map_err(to_eval_err)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_wait_text",
                move |query: &str,
                      timeout_ms: i64,
                      fuzzy: bool|
                      -> Result<bool, Box<EvalAltResult>> {
                    a.wait_text(query, None, timeout_ms.max(0) as u64, fuzzy)
                        .map_err(to_eval_err)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_sleep",
                move |ms: i64| -> Result<(), Box<EvalAltResult>> {
                    a.sleep(ms.max(0) as u64).map_err(to_eval_err)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_clipboard_get",
                move || -> Result<String, Box<EvalAltResult>> {
                    Ok(a.clipboard_get().map_err(to_eval_err)?.unwrap_or_default())
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_clipboard_set",
                move |text: &str| -> Result<(), Box<EvalAltResult>> {
                    a.clipboard_set(text).map_err(to_eval_err)
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn(
                "cua_pick_color",
                move |x: i64, y: i64, space: &str| -> Result<String, Box<EvalAltResult>> {
                    let (r, g, b) = a
                        .pick_color(x as i32, y as i32, parse_space(space))
                        .map_err(to_eval_err)?;
                    Ok(format!("#{r:02X}{g:02X}{b:02X}"))
                },
            );
        }
        {
            let a = Arc::clone(&api);
            engine.register_fn("cua_release_held", move || -> i64 {
                a.release_held() as i64
            });
        }

        Self {
            api,
            engine,
            scope: Scope::new(),
            stdout_buf,
            inspect_buf,
            deadline,
            timeout_ms: DEFAULT_TIMEOUT_MS,
        }
    }

    pub fn with_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.set_timeout_ms(timeout_ms);
        self
    }

    pub fn set_timeout_ms(&mut self, timeout_ms: u64) {
        self.timeout_ms = timeout_ms.max(1);
    }
}

impl ScriptRuntime for RhaiRuntime {
    fn name(&self) -> &'static str {
        "rhai"
    }

    fn run(&mut self, code: &str) -> SandboxResult<RunCodeResult> {
        let t0 = Instant::now();
        self.stdout_buf.lock().clear();
        self.inspect_buf.lock().clear();
        *self.deadline.lock() = Some(t0 + Duration::from_millis(self.timeout_ms.max(1)));

        let result = self
            .engine
            .eval_with_scope::<Dynamic>(&mut self.scope, code);
        *self.deadline.lock() = None;

        match result {
            Ok(val) => {
                let mut stdout = self.stdout_buf.lock().join("\n");
                if !val.is_unit() {
                    if !stdout.is_empty() {
                        stdout.push('\n');
                    }
                    stdout.push_str(&val.to_string());
                }
                Ok(RunCodeResult {
                    ok: true,
                    stdout,
                    inspected_texts: self.inspect_buf.lock().clone(),
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    released_on_error: 0,
                    error: None,
                })
            }
            Err(err) => {
                let released = self.api.release_held();
                let error = match err.as_ref() {
                    EvalAltResult::ErrorTerminated(token, pos) => {
                        format!("Script terminated: {token} ({pos})")
                    }
                    _ => err.to_string(),
                };
                Ok(RunCodeResult {
                    ok: false,
                    stdout: self.stdout_buf.lock().join("\n"),
                    inspected_texts: self.inspect_buf.lock().clone(),
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    released_on_error: released,
                    error: Some(error),
                })
            }
        }
    }

    fn reset(&mut self) -> String {
        self.scope.clear();
        self.stdout_buf.lock().clear();
        self.inspect_buf.lock().clear();
        self.api.reset_state()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Observation, PixelDiffSummary, WindowSummary};
    use cu_core::geometry::Rect;
    use cu_perception::types::{IconMatch, TextMatch};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct DummyApi {
        released: AtomicUsize,
    }

    impl CuaApi for DummyApi {
        fn windows(&self, _p: Option<&str>, _t: Option<&str>) -> SandboxResult<Vec<WindowSummary>> {
            Ok(vec![])
        }
        fn focus(&self, _h: isize, _s: bool) -> SandboxResult<()> {
            Ok(())
        }
        fn close_window(&self, _h: isize, _t: u64) -> SandboxResult<bool> {
            Ok(true)
        }
        fn detect_modal(&self, _h: isize) -> SandboxResult<Option<isize>> {
            Ok(None)
        }
        fn observe(
            &self,
            _r: Option<Rect>,
            _u: bool,
            _o: bool,
            _i: bool,
            _s: bool,
            _g: bool,
        ) -> SandboxResult<Observation> {
            Ok(Observation {
                capture_rect: Rect::new(0, 0, 100, 100),
                uia_elements: vec![],
                text_matches: vec![],
                png_bytes: None,
                diff_percent: None,
                unchanged: false,
                note: String::new(),
            })
        }
        fn find_text(&self, q: &str, _r: Option<Rect>, _f: bool) -> SandboxResult<Vec<TextMatch>> {
            if q == "OK" {
                return Ok(vec![TextMatch {
                    text: "OK".into(),
                    line_text: "OK".into(),
                    screen_center: Point::new(50, 50),
                    rect: Rect::new(40, 40, 60, 60),
                    source: cu_perception::types::MatchSource::Uia,
                    confidence: 1.0,
                }]);
            }
            Ok(vec![])
        }
        fn find_icon(&self, _p: &str, _r: Option<Rect>, _t: f32) -> SandboxResult<Vec<IconMatch>> {
            Ok(vec![])
        }
        fn click(
            &self,
            x: i32,
            y: i32,
            _s: Space,
            _b: &str,
            _c: u32,
            _e: Option<u32>,
            _o: ActionOptions,
        ) -> SandboxResult<crate::api::ActionReport> {
            Ok(crate::api::ActionReport::executed(format!(
                "clicked({x},{y})"
            )))
        }
        fn click_text(&self, _q: &str, _r: Option<Rect>, _f: bool) -> SandboxResult<String> {
            Ok("ok".into())
        }
        fn type_text(
            &self,
            _t: &str,
            _c: bool,
            _e: bool,
            _o: ActionOptions,
        ) -> SandboxResult<crate::api::ActionReport> {
            Ok(crate::api::ActionReport::executed("ok".into()))
        }
        fn hotkey(&self, _k: &str, _o: ActionOptions) -> SandboxResult<crate::api::ActionReport> {
            Ok(crate::api::ActionReport::executed("ok".into()))
        }
        fn drag(
            &self,
            _f: Point,
            _t: Point,
            _s: Space,
            _b: &str,
            _m: &[String],
            _d: u64,
            _o: ActionOptions,
        ) -> SandboxResult<crate::api::ActionReport> {
            Ok(crate::api::ActionReport::executed("ok".into()))
        }
        fn scroll(&self, _dy: i32, _dx: i32) -> SandboxResult<String> {
            Ok("ok".into())
        }
        fn mouse_move_rel(&self, _dx: i32, _dy: i32, _s: u32, _d: u64) -> SandboxResult<()> {
            Ok(())
        }
        fn wait_region_change(&self, _r: Rect, _m: f32, _t: u64) -> SandboxResult<bool> {
            Ok(true)
        }
        fn wait_region_settle(&self, _r: Rect, _s: u64, _t: u64) -> SandboxResult<bool> {
            Ok(true)
        }
        fn wait_text(&self, _q: &str, _r: Option<Rect>, _t: u64, _f: bool) -> SandboxResult<bool> {
            Ok(true)
        }
        fn sleep(&self, ms: u64) -> SandboxResult<()> {
            std::thread::sleep(Duration::from_millis(ms));
            Ok(())
        }
        fn clipboard_get(&self) -> SandboxResult<Option<String>> {
            Ok(Some("hello".into()))
        }
        fn clipboard_set(&self, _t: &str) -> SandboxResult<()> {
            Ok(())
        }
        fn clipboard_formats(&self) -> SandboxResult<Vec<String>> {
            Ok(vec!["CF_UNICODETEXT".into()])
        }
        fn clipboard_set_image_file(&self, _path: &str) -> SandboxResult<()> {
            Ok(())
        }
        fn pick_color(&self, _x: i32, _y: i32, _s: Space) -> SandboxResult<(u8, u8, u8)> {
            Ok((0x12, 0x34, 0x56))
        }
        fn pixel_diff(
            &self,
            _d: Rect,
            _r: Rect,
            _t: u8,
            _save_heatmap_to: Option<String>,
            _return_heatmap: bool,
        ) -> SandboxResult<PixelDiffSummary> {
            Ok(PixelDiffSummary {
                width: 10,
                height: 10,
                changed_pixels: 0,
                diff_ratio: 0.0,
                mean_abs_error: 0.0,
                diff_bbox: None,
                heatmap_saved_to: None,
                heatmap_png: None,
            })
        }
        fn release_held(&self) -> usize {
            self.released.fetch_add(1, Ordering::SeqCst) + 1
        }
        fn reset_state(&self) -> String {
            "reset ok".into()
        }
    }

    #[test]
    fn rhai_persists_scope_and_releases_on_error() {
        let api = Arc::new(DummyApi {
            released: AtomicUsize::new(0),
        });
        let mut rt = RhaiRuntime::new(api.clone());

        let r1 = rt
            .run("let counter = 10; inspect(cua_pick_color(1, 2, \"px\"));")
            .unwrap();
        assert!(r1.ok);
        assert_eq!(r1.inspected_texts, vec!["#123456"]);

        let r2 = rt.run("counter += 5; counter").unwrap();
        assert!(r2.ok);
        assert_eq!(r2.stdout, "15");

        let r3 = rt.run("throw \"boom\";").unwrap();
        assert!(!r3.ok);
        assert_eq!(r3.released_on_error, 1);
    }

    #[test]
    fn rhai_blocks_infinite_loop_and_releases_held() {
        let api = Arc::new(DummyApi {
            released: AtomicUsize::new(0),
        });
        let mut rt = RhaiRuntime::new(api).with_timeout_ms(5_000);

        let res = rt.run("while true {}").unwrap();
        assert!(!res.ok);
        assert!(res.released_on_error >= 1);
        assert!(res.error.is_some());
    }

    #[test]
    fn rhai_wallclock_timeout_is_configurable() {
        let api = Arc::new(DummyApi {
            released: AtomicUsize::new(0),
        });
        let mut rt = RhaiRuntime::new(api).with_timeout_ms(1);

        let res = rt.run("while true {}").unwrap();
        assert!(!res.ok);
        assert!(
            res.error
                .as_deref()
                .unwrap_or_default()
                .contains("execution timed out"),
            "expected wall-clock timeout error, got {:?}",
            res.error
        );
    }

    #[test]
    fn rhai_wallclock_watchdog_stops_slow_loop_and_releases_held() {
        let api = Arc::new(DummyApi {
            released: AtomicUsize::new(0),
        });
        let mut rt = RhaiRuntime::new(api).with_timeout_ms(120);

        // Each iteration sleeps 40ms, so only a few operations execute before the
        // wall-clock watchdog fires; the max-operations guard is not what stops it.
        let res = rt.run("while true { cua_sleep(40); }").unwrap();
        assert!(!res.ok);
        assert!(
            res.error
                .as_deref()
                .unwrap_or_default()
                .contains("execution timed out"),
            "expected wall-clock timeout error, got {:?}",
            res.error
        );
        assert!(res.released_on_error >= 1);
    }

    #[test]
    fn rhai_supports_hwnd_region_and_verified_parity_helpers() {
        let api = Arc::new(DummyApi {
            released: AtomicUsize::new(0),
        });
        let mut rt = RhaiRuntime::new(api);
        let code = r#"
            let f1 = cua_find_text("页 1", 12345, true);
            let f2 = cua_find_text("文件", 12345, 0, 0, 1000, 100, true);
            let f3 = cua_find_text_region("编辑", 0, 0, 1000, 100, true);
            let ct = cua_click_text("OK", 12345, true);
            let cv = cua_click_verified(10, 20, "px", 2);
            let tm = cua_type_mode("120", true, "home_shift_end", true);
            let tv = cua_type_verified("abc", false, false, 1);
            let hv = cua_hotkey_verified("delete", 2);
            let hd = cua_hotkey_delayed("ctrl+i", 1);
            inspect(cv);
            inspect(hv);
            ct + "|" + tm + "|" + hd + "|" + f1 + f2 + f3 + tv
        "#;
        let res = rt.run(code).unwrap();
        assert!(res.ok, "unexpected rhai error: {:?}", res.error);
        assert_eq!(res.inspected_texts.len(), 2);
        assert!(res.inspected_texts[0].contains("\"ok\":true"));
        assert!(res.inspected_texts[1].contains("\"ok\":true"));
    }
}
