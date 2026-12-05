"""DeepSeek-style persistent in-memory Python runtime for programmatic Computer Use (`desktop_run_code`)."""

from __future__ import annotations

import ast
from contextlib import redirect_stdout
from dataclasses import dataclass, field
import io
import json
from pathlib import Path
import re
import time
import traceback
from typing import Any

from PIL import Image

from . import input_driver, vision
from .engine import DesktopEngine
from .models import Observation, Rect, TextMatch, WindowInfo


@dataclass
class RunCodeResult:
    ok: bool
    stdout: str
    inspected_texts: list[str] = field(default_factory=list)
    inspected_images: list[tuple[bytes, str]] = field(default_factory=list)  # (bytes, mime)
    held_inputs: list[str] = field(default_factory=list)
    released_on_error: list[str] = field(default_factory=list)
    elapsed_ms: int = 0
    error: str | None = None


class _DemoFacade:
    def __init__(self, engine: DesktopEngine) -> None:
        self._engine = engine

    def configure_tts(
        self,
        voice: str = "clone",
        model: str = "auto",
        voice_ref_path: str | None = None,
        style_prompt: str | None = None,
        api_key: str | None = None,
        base_url: str | None = None,
    ) -> str:
        cli = self._engine.demo.configure_tts(
            voice=voice,
            model=model,
            voice_ref_path=voice_ref_path,
            style_prompt=style_prompt,
            api_key=api_key,
            base_url=base_url,
        )
        return f"TTS configured: model={cli.model}, voice={cli.voice}, ref={cli.voice_ref_path}"

    def prepare_narrations(
        self,
        texts: list[str],
        style_prompt: str | None = None,
        max_workers: int = 3,
    ) -> dict[str, float]:
        return self._engine.demo_prepare_narrations(
            texts=texts, style_prompt=style_prompt, max_workers=max_workers
        )

    def start(
        self,
        output_dir: str,
        title: str = "软件操作实战手册",
        humanize: bool = True,
        step_pause_ms: int = 700,
        burn_caption: bool = False,
        record_video: bool = False,
        capture_scope: str = "window",
        fps: int = 30,
        tts_voice: str | None = None,
        tts_model: str = "auto",
        tts_voice_ref: str | None = None,
        tts_style: str | None = None,
    ) -> str:
        return self._engine.demo_start(
            output_dir=output_dir,
            title=title,
            humanize=humanize,
            step_pause_ms=step_pause_ms,
            burn_caption=burn_caption,
            record_video=record_video,
            capture_scope=capture_scope,
            fps=fps,
            tts_voice=tts_voice,
            tts_model=tts_model,
            tts_voice_ref=tts_voice_ref,
            tts_style=tts_style,
        )

    def narrate(
        self,
        text: str,
        wait: bool = True,
        subtitle: str | None = None,
        hold_extra_s: float = 0.25,
        style_prompt: str | None = None,
    ) -> str:
        return self._engine.demo_narrate(
            text=text,
            wait=wait,
            subtitle=subtitle,
            hold_extra_s=hold_extra_s,
            style_prompt=style_prompt,
        )

    def wait_narration(self, extra_s: float = 0.15) -> None:
        self._engine.demo_wait_narration(extra_s=extra_s)

    def step(
        self,
        description: str,
        action: str = "verify",
        region: list[float] | None = None,
    ) -> str:
        return self._engine.demo_capture_step(
            description=description, action=action, region=region
        )

    def stop(
        self,
        build_docx: bool = True,
        mux_audio: bool = True,
        burn_subtitles: bool = True,
    ) -> dict[str, Any]:
        return self._engine.demo_stop(
            build_docx=build_docx,
            mux_audio=mux_audio,
            burn_subtitles=burn_subtitles,
        )

    def status(self) -> dict[str, Any]:
        return self._engine.demo_status()


class CuaFacade:
    """Ergonomic Python object exposed as global `cua` inside `desktop_run_code`."""

    def __init__(self, engine: DesktopEngine) -> None:
        self._engine = engine
        self.demo = _DemoFacade(engine)

    def windows(
        self,
        process: str | None = None,
        title: str | None = None,
    ) -> list[WindowInfo]:
        return self._engine.list_windows(process_filter=process, title_filter=title)

    def focus(
        self,
        process: str | None = None,
        title: str | None = None,
        hwnd: int | None = None,
        action: str = "focus",
    ) -> WindowInfo | None:
        _ok, win, _msg = self._engine.manage_window(
            action=action, hwnd=hwnd, title_contains=title, process_name=process
        )
        return win

    def observe(
        self,
        region: list[float] | None = None,
        scope: str = "window",
        include_uia: bool = True,
        include_ocr: str | bool = "auto",
        draw_grid: bool = False,
        save_clean_to: str | None = None,
    ) -> Observation:
        return self._engine.observe(
            scope=scope,
            region=region,
            include_uia=include_uia,
            include_ocr=include_ocr,
            draw_grid=draw_grid,
            save_clean_to=save_clean_to,
        )

    def find_text(
        self,
        query: str,
        region: list[float] | None = None,
        process: str | None = None,
        title: str | None = None,
        hwnd: int | None = None,
        fuzzy: bool = True,
        include_uia: bool = True,
        include_ocr: bool = True,
    ) -> list[TextMatch]:
        matches, _rect, _stats = self._engine.find_text(
            query=query,
            region=region,
            process_name=process,
            title_contains=title,
            hwnd=hwnd,
            fuzzy=fuzzy,
            include_uia=include_uia,
            include_ocr=include_ocr,
        )
        return matches

    def click(
        self,
        element_id: int | None = None,
        x: float | None = None,
        y: float | None = None,
        space: str = "last",
        button: str = "left",
        clicks: int = 1,
        modifiers: list[str] | None = None,
        hover_only: bool = False,
        hold_ms: int = 0,
        note: str | None = None,
    ) -> str:
        return self._engine.click(
            element_id=element_id,
            x=x,
            y=y,
            space=space,
            button=button,
            clicks=clicks,
            modifiers=modifiers,
            hover_only=hover_only,
            hold_ms=hold_ms,
            note=note,
        )

    def click_px(
        self,
        x: float,
        y: float,
        button: str = "left",
        clicks: int = 1,
        modifiers: list[str] | None = None,
        hover_only: bool = False,
        hold_ms: int = 0,
        note: str | None = None,
    ) -> str:
        """Click directly at physical screen pixel coordinates (immune to ROI/window/popup shifts)."""
        return self._engine.click(
            x=x,
            y=y,
            space="px",
            button=button,
            clicks=clicks,
            modifiers=modifiers,
            hover_only=hover_only,
            hold_ms=hold_ms,
            note=note,
        )

    def click_text(
        self,
        query: str,
        occurrence: int = 1,
        region: list[float] | None = None,
        process: str | None = None,
        title: str | None = None,
        hwnd: int | None = None,
        button: str = "left",
        clicks: int = 1,
        offset_x: int = 0,
        offset_y: int = 0,
        hold_ms: int = 0,
        fuzzy: bool = True,
        note: str | None = None,
    ) -> str:
        return self._engine.click_text(
            query=query,
            occurrence=occurrence,
            region=region,
            process_name=process,
            title_contains=title,
            hwnd=hwnd,
            button=button,
            clicks=clicks,
            offset_x=offset_x,
            offset_y=offset_y,
            hold_ms=hold_ms,
            fuzzy=fuzzy,
            note=note,
        )

    def type(
        self,
        text: str,
        element_id: int | None = None,
        x: float | None = None,
        y: float | None = None,
        space: str = "last",
        clear_first: bool = False,
        press_enter: bool = False,
        method: str = "auto",
        note: str | None = None,
    ) -> str:
        return self._engine.type_text(
            text=text,
            element_id=element_id,
            x=x,
            y=y,
            space=space,
            clear_first=clear_first,
            press_enter=press_enter,
            method=method,
            note=note,
        )

    def type_px(
        self,
        text: str,
        x: float,
        y: float,
        clear_first: bool = False,
        press_enter: bool = False,
        method: str = "auto",
        note: str | None = None,
    ) -> str:
        """Click at physical screen pixel (x, y) and type text."""
        return self._engine.type_text(
            text=text,
            x=x,
            y=y,
            space="px",
            clear_first=clear_first,
            press_enter=press_enter,
            method=method,
            note=note,
        )

    def hotkey(self, keys: list[str] | str, note: str | None = None) -> str:
        return self._engine.hotkey(keys, note=note)

    def drag(
        self,
        from_x: float | None = None,
        from_y: float | None = None,
        to_x: float | None = None,
        to_y: float | None = None,
        from_element_id: int | None = None,
        to_element_id: int | None = None,
        space: str = "last",
        button: str = "left",
        duration_ms: int = 400,
        modifiers: list[str] | None = None,
        note: str | None = None,
    ) -> str:
        return self._engine.drag(
            from_element_id=from_element_id,
            from_x=from_x,
            from_y=from_y,
            to_element_id=to_element_id,
            to_x=to_x,
            to_y=to_y,
            space=space,
            button=button,
            duration_ms=duration_ms,
            modifiers=modifiers,
            note=note,
        )

    def drag_px(
        self,
        from_x: float,
        from_y: float,
        to_x: float,
        to_y: float,
        button: str = "left",
        duration_ms: int = 400,
        modifiers: list[str] | None = None,
        note: str | None = None,
    ) -> str:
        """Drag directly between physical screen pixel coordinates."""
        return self._engine.drag(
            from_x=from_x,
            from_y=from_y,
            to_x=to_x,
            to_y=to_y,
            space="px",
            button=button,
            duration_ms=duration_ms,
            modifiers=modifiers,
            note=note,
        )

    def scroll(
        self,
        delta_y: int = 0,
        delta_x: int = 0,
        element_id: int | None = None,
        x: float | None = None,
        y: float | None = None,
        space: str = "last",
    ) -> str:
        return self._engine.scroll(
            delta_y=delta_y, delta_x=delta_x, element_id=element_id, x=x, y=y, space=space
        )

    def scroll_px(
        self,
        delta_y: int = 0,
        x: float | None = None,
        y: float | None = None,
        delta_x: int = 0,
    ) -> str:
        """Scroll at physical screen pixel (x, y) or current cursor."""
        return self._engine.scroll(
            delta_y=delta_y, delta_x=delta_x, x=x, y=y, space="px"
        )

    def toggle_mouse(self, button: str, direction: str) -> str:
        self._engine._preflight_target()
        input_driver.toggle_mouse(button, direction)
        return f"Mouse {button} {direction}"

    def toggle_key(self, key: str, direction: str) -> str:
        self._engine._preflight_target()
        input_driver.toggle_key(key, direction)
        return f"Key {key} {direction}"

    def release_held(self) -> list[str]:
        return input_driver.release_all_held_inputs()

    def wait_text(
        self,
        query: str,
        region: list[float] | None = None,
        process: str | None = None,
        wait_until: str = "appear",
        timeout_s: float = 30.0,
        fuzzy: bool = False,
    ) -> str:
        return self._engine.wait_text(
            query=query,
            region=region,
            process_name=process,
            wait_until=wait_until,
            timeout_s=timeout_s,
            fuzzy=fuzzy,
        )

    def wait_stable(self, timeout_s: float = 10.0) -> str:
        return self._engine.wait_visual(mode="stable", timeout_s=timeout_s)

    def sleep(self, seconds: float) -> None:
        end = time.perf_counter() + max(0.0, float(seconds))
        while time.perf_counter() < end:
            input_driver.check_safety_guard()
            time.sleep(min(0.15, max(0.0, end - time.perf_counter())))

    def clipboard(self, action: str = "get", text: str | None = None) -> str:
        return self._engine.clipboard(action=action, text=text)

    def bg_find_text(
        self,
        query: str,
        process: str | None = None,
        title: str | None = None,
        hwnd: int | None = None,
        region: list[float] | None = None,
    ) -> list[TextMatch]:
        """Inspect UIA text in a background window WITHOUT stealing foreground focus."""
        return self._engine.bg_find_text(
            query=query,
            process_name=process,
            title_contains=title,
            hwnd=hwnd,
            region=region,
        )

    def is_url_ready(
        self,
        url: str,
        timeout_s: float = 4.0,
        expect_text: str | None = None,
        verify_ssl: bool = False,
    ) -> bool:
        """Non-activating HTTP check (e.g. poll whether a published GIS REST service is online)."""
        import ssl
        import urllib.request

        ctx = None if verify_ssl else ssl._create_unverified_context()
        try:
            req = urllib.request.Request(url, method="GET")
            with urllib.request.urlopen(req, context=ctx, timeout=timeout_s) as resp:
                if resp.status < 200 or resp.status >= 400:
                    return False
                if expect_text:
                    body = resp.read().decode("utf-8", errors="ignore")
                    return expect_text in body
                return True
        except Exception:
            return False


class PersistentCodeRuntime:
    """In-memory Python REPL preserving `cua` + user variables across `desktop_run_code` calls."""

    def __init__(self, engine: DesktopEngine) -> None:
        self._engine = engine
        self._cua = CuaFacade(engine)
        self._ns: dict[str, Any] = {}
        self._init_namespace()

    def _init_namespace(self) -> None:
        self._ns.clear()
        self._ns.update(
            {
                "__name__": "__win_cu_repl__",
                "cua": self._cua,
                "time": time,
                "json": json,
                "re": re,
                "Path": Path,
            }
        )

    def reset(self) -> str:
        released = input_driver.release_all_held_inputs()
        self._engine.reset_adaptive_cache()
        demo_msg = ""
        if self._engine.demo.active:
            info = self._engine.demo.stop(build_docx=False)
            demo_msg = f" Demo stopped ({info.get('step_count', 0)} steps)."
        self._init_namespace()
        rel_msg = f" Released held inputs: {released}." if released else ""
        return f"CUA runtime reset (namespace cleared, fresh `cua` ready).{rel_msg}{demo_msg}"

    def run(self, code: str, max_images: int = 4) -> RunCodeResult:
        t0 = time.perf_counter()
        inspected_texts: list[str] = []
        inspected_images: list[tuple[bytes, str]] = []

        def _inspect(*values: Any) -> None:
            for val in values:
                if isinstance(val, Observation):
                    inspected_texts.append(self._engine.format_observation_text(val))
                    if val.annotated_image_bytes and len(inspected_images) < max_images:
                        mime = "image/png" if val.image_format == "png" else "image/jpeg"
                        inspected_images.append((val.annotated_image_bytes, mime))
                elif isinstance(val, Image.Image):
                    if len(inspected_images) < max_images:
                        img = val
                        if max(img.size) > 1280:
                            scale = 1280.0 / float(max(img.size))
                            img = img.resize(
                                (max(1, int(img.width * scale)), max(1, int(img.height * scale))),
                                Image.Resampling.LANCZOS,
                            )
                        data, fmt = vision.encode_image(img.convert("RGB"), fmt="jpeg", quality=82)
                        inspected_images.append((data, f"image/{fmt}"))
                elif isinstance(val, list) and val and isinstance(val[0], TextMatch):
                    inspected_texts.append(
                        "\n".join(m.compact_line(i) for i, m in enumerate(val[:30], start=1))
                    )
                elif isinstance(val, list) and val and isinstance(val[0], WindowInfo):
                    inspected_texts.append("\n".join(w.compact_line() for w in val[:30]))
                else:
                    inspected_texts.append(str(val))

        self._ns["inspect"] = _inspect
        # Ensure user never accidentally overwrote `cua`
        self._ns["cua"] = self._cua

        stdout_buf = io.StringIO()
        try:
            tree = ast.parse(code, filename="<desktop_run_code>", mode="exec")
            with redirect_stdout(stdout_buf):
                if tree.body and isinstance(tree.body[-1], ast.Expr):
                    last_expr = ast.Expression(tree.body.pop().value)
                    if tree.body:
                        exec(compile(tree, "<desktop_run_code>", "exec"), self._ns)
                    val = eval(compile(last_expr, "<desktop_run_code>", "eval"), self._ns)
                    if val is not None:
                        print(repr(val))
                else:
                    exec(compile(tree, "<desktop_run_code>", "exec"), self._ns)

            return RunCodeResult(
                ok=True,
                stdout=stdout_buf.getvalue(),
                inspected_texts=inspected_texts,
                inspected_images=inspected_images,
                held_inputs=input_driver.get_held_inputs(),
                elapsed_ms=int((time.perf_counter() - t0) * 1000),
            )
        except Exception as exc:
            released = input_driver.release_all_held_inputs()
            tb = traceback.format_exc(limit=6)
            return RunCodeResult(
                ok=False,
                stdout=stdout_buf.getvalue(),
                inspected_texts=inspected_texts,
                inspected_images=inspected_images,
                held_inputs=input_driver.get_held_inputs(),
                released_on_error=released,
                elapsed_ms=int((time.perf_counter() - t0) * 1000),
                error=f"{type(exc).__name__}: {exc}\n{tb}",
            )


API_REFERENCE_DOC = """# windows-computer-use v0.4 `cua` Python API Reference (`desktop_run_code`)

Persistent Python session: variables and `cua` stay alive across calls.
Use `inspect(*values)` to show ONLY selected text, `Observation`, `TextMatch` lists, or `PIL.Image` to the LLM (keeps context tiny!).

## Coordinate Spaces (`space` parameter — v0.4)
- `space="last"` (default): 0..1000 relative to the latest `observe()` capture rect (non-interactive tooltips no longer shift `capture_rect`).
- `space="window"`: 0..1000 relative to the active target window's clean base rect (NEVER polluted by prior `region=` ROI zooms or tooltips).
- `space="desktop"`: 0..1000 relative to the primary monitor rect.
- `space="px"`: raw physical screen pixels (or use `click_px` / `drag_px` / `type_px` / `scroll_px` directly!).
- Every `TextMatch` returned by `find_text` carries `.screen_center` (`(px, py)`), `.window_norm_center` (`(wx, wy)`), and `.norm_center`.

## Core Methods on `cua`
- `cua.windows(process=None, title=None) -> list[WindowInfo]`
- `cua.focus(process=None, title=None, hwnd=None, action="focus"|"maximize"|"restore") -> WindowInfo | None`
- `cua.observe(region=None, scope="window", include_uia=True, include_ocr="auto", draw_grid=False, save_clean_to=None) -> Observation`
  (Adaptive zero-UIA probing automatically skips main HWNDs proven to expose 0 UIA elements after 2 probes while still scanning popups/dialogs.)
- `cua.find_text(query, region=None, process=None, fuzzy=True) -> list[TextMatch]`  (supports '|' OR queries + automatic high-contrast upscaled/tiled OCR retry on miss)
- `cua.click(element_id=None, x=None, y=None, space="last"|"window"|"desktop"|"px", button="left", clicks=1, modifiers=None, hover_only=False, hold_ms=0, note=None)`
- `cua.click_px(x, y, button="left", clicks=1, modifiers=None, hover_only=False, hold_ms=0, note=None)`
- `cua.click_text(query, occurrence=1, region=None, process=None, button="left", clicks=1, offset_x=0, offset_y=0, hold_ms=0, fuzzy=True, note=None)`
- `cua.type(text, element_id=None, x=None, y=None, space="last", clear_first=False, press_enter=False, method="auto", note=None)` / `cua.type_px(text, x, y, ...)`
- `cua.hotkey(keys, note=None)`  (auto-switches IME to English; e.g. 'ctrl+s', 'f2', 'enter')
- `cua.drag(from_x, from_y, to_x, to_y, space="last", button="left", duration_ms=400, modifiers=None, note=None)` / `cua.drag_px(from_x, from_y, to_x, to_y, ...)`
- `cua.scroll(delta_y=0, delta_x=0, x=None, y=None, space="last")` / `cua.scroll_px(delta_y=0, x=None, y=None, delta_x=0)`
- `cua.toggle_mouse(button, "down"|"up")` / `cua.toggle_key(key, "down"|"up")` / `cua.release_held()`
- `cua.wait_text(query, region=None, process=None, wait_until="appear"|"disappear", timeout_s=30.0, fuzzy=False)`
- `cua.wait_stable(timeout_s=10.0)` / `cua.sleep(seconds)` / `cua.clipboard("get"|"set", text=None)`

## Opt-In Demo / Tutorial Recording (`cua.demo` — OFF by default)
- `cua.demo.configure_tts(voice="clone"|"白桦"|"design", model="auto", voice_ref_path=..., style_prompt=...)`
- `cua.demo.prepare_narrations(texts)`  (parallel pre-synthesis into local cache)
- `cua.demo.start(output_dir, title="...", capture_scope="window"|"screen", humanize=True, step_pause_ms=700, burn_caption=False, record_video=False, fps=30, tts_voice=None)`
- `cua.demo.narrate(text, wait=True|False, subtitle=None, hold_extra_s=0.25)` / `cua.demo.wait_narration(extra_s=0.15)`
- `cua.demo.step(description, action="verify", region=None)`
- `cua.demo.stop(build_docx=True, mux_audio=True, burn_subtitles=True) -> dict`

## Background Non-Activating Helpers
- `cua.bg_find_text(query, process=..., title=..., region=...) -> list[TextMatch]`
- `cua.is_url_ready(url, timeout_s=4.0, expect_text=None, verify_ssl=False) -> bool`
"""
