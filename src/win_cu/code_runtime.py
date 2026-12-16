"""DeepSeek-style persistent in-memory Python runtime for programmatic Computer Use (`desktop_run_code`)."""

from __future__ import annotations

import ast
from contextlib import redirect_stdout
from dataclasses import dataclass, field
import io
import json
import operator
from pathlib import Path
import re
import string
import time
import traceback
from types import MappingProxyType, ModuleType
from typing import Any, Callable

from PIL import Image

from . import input_driver, vision
from .engine import DesktopEngine
from .models import IconMatch, Observation, Rect, TextMatch, WindowInfo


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
        strict: bool = False,
    ) -> WindowInfo | None:
        _ok, win, _msg = self._engine.manage_window(
            action=action,
            hwnd=hwnd,
            title_contains=title,
            process_name=process,
            strict=strict,
        )
        return win

    def close_window(
        self,
        title: str | None = None,
        process: str | None = None,
        hwnd: int | None = None,
        timeout_s: float = 3.0,
    ) -> bool:
        """Safely send WM_CLOSE to a window and wait for dismissal (False if save prompt blocks it)."""
        return self._engine.close_window(
            title_contains=title,
            process_name=process,
            hwnd=hwnd,
            timeout_s=timeout_s,
        )

    def handle_modal(
        self,
        buttons: tuple[str, ...] | list[str] = ("确认", "确定", "OK", "是", "继续"),
        process: str | None = None,
        title: str | None = None,
        hwnd: int | None = None,
        timeout_s: float = 0.5,
        wait_appear: bool = False,
        fuzzy: bool = True,
    ) -> str | None:
        """Zero-OCR Win32 modal probe; clicks first matching button if a dialog exists, else returns None (<2ms)."""
        return self._engine.handle_modal(
            buttons=buttons,
            process_name=process,
            title_contains=title,
            hwnd=hwnd,
            timeout_s=timeout_s,
            wait_appear=wait_appear,
            fuzzy=fuzzy,
        )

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

    def mouse_move_rel(
        self,
        dx: int,
        dy: int,
        steps: int = 1,
        duration_ms: int = 0,
    ) -> None:
        """Send pure relative Win32 mouse deltas (for mouse-locked 3D viewports, games, CAD, RDP)."""
        self._engine.mouse_move_rel(dx=dx, dy=dy, steps=steps, duration_ms=duration_ms)

    def wait_region_change(
        self,
        region: list[float] | tuple[float, ...],
        space: str = "window",
        min_diff: float = 0.02,
        timeout_s: float = 10.0,
        poll_ms: int = 80,
    ) -> bool:
        """Wait until a local region changes from its baseline (normalized MAD >= min_diff)."""
        return self._engine.wait_region_change(
            region=region,
            space=space,
            min_diff=min_diff,
            timeout_s=timeout_s,
            poll_ms=poll_ms,
        )

    def wait_region_settle(
        self,
        region: list[float] | tuple[float, ...],
        space: str = "window",
        stable_ms: int = 350,
        max_diff: float = 0.005,
        timeout_s: float = 10.0,
        poll_ms: int = 80,
    ) -> bool:
        """Wait until a local region stops changing (frame MAD < max_diff for stable_ms)."""
        return self._engine.wait_region_settle(
            region=region,
            space=space,
            stable_ms=stable_ms,
            max_diff=max_diff,
            timeout_s=timeout_s,
            poll_ms=poll_ms,
        )

    def crop_template(
        self,
        region: list[float] | tuple[float, ...],
        save_to: str,
        space: str = "window",
    ) -> str:
        """Crop a screen/window region and save it as an icon template image."""
        return self._engine.crop_template(region=region, save_to=save_to, space=space)

    def find_icon(
        self,
        template_path: str,
        region: list[float] | tuple[float, ...] | None = None,
        space: str = "window",
        threshold: float = 0.88,
        scales: tuple[float, ...] | list[float] = (1.0,),
        backend: str = "auto",
    ) -> list[IconMatch]:
        """Locate textless icon buttons via lightweight template matching (cv2 -> numpy -> pure Pillow)."""
        return self._engine.find_icon(
            template_path=template_path,
            region=region,
            space=space,
            threshold=threshold,
            scales=scales,
            backend=backend,
        )

    def click_icon(
        self,
        template_path: str,
        occurrence: int = 1,
        region: list[float] | tuple[float, ...] | None = None,
        space: str = "window",
        threshold: float = 0.88,
        scales: tuple[float, ...] | list[float] = (1.0,),
        button: str = "left",
        clicks: int = 1,
        offset_x: int = 0,
        offset_y: int = 0,
        modifiers: list[str] | None = None,
        hover_only: bool = False,
        hold_ms: int = 0,
        note: str | None = None,
        backend: str = "auto",
    ) -> IconMatch:
        """Find and click a textless icon button, returning the matched IconMatch."""
        return self._engine.click_icon(
            template_path=template_path,
            occurrence=occurrence,
            region=region,
            space=space,
            threshold=threshold,
            scales=scales,
            button=button,
            clicks=clicks,
            offset_x=offset_x,
            offset_y=offset_y,
            modifiers=modifiers,
            hover_only=hover_only,
            hold_ms=hold_ms,
            note=note,
            backend=backend,
        )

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
        """Non-activating HTTP check (e.g. poll whether a local dev server or REST service is online)."""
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


DEFAULT_MAX_OPERATIONS = 500_000
DEFAULT_MAX_CALL_LEVELS = 32
DEFAULT_TIMEOUT_S = 30.0
_MAX_EXPONENT = 10_000
_MAX_SHIFT = 1_024
_MAX_REPEAT_LEN = 1_000_000
_MAX_FORMAT_WIDTH = 10_000

_FORBIDDEN_NAMES = frozenset(
    {
        "__import__",
        "open",
        "eval",
        "exec",
        "compile",
        "breakpoint",
        "input",
        "setattr",
        "delattr",
        "vars",
        "dir",
        "locals",
        "type",
        "object",
        "super",
        "classmethod",
        "staticmethod",
        "property",
        "memoryview",
        "Path",
    }
)


class _SandboxControlError(Exception):
    """Base error for sandbox policy/resource violations (never catchable by user scripts)."""


class SandboxViolationError(_SandboxControlError, PermissionError):
    """Raised when a script attempts a disallowed operation inside the sandbox."""


class SandboxLimitError(_SandboxControlError, RuntimeError):
    """Raised when a script exceeds operation or call-depth limits."""


class SandboxTimeoutError(_SandboxControlError, TimeoutError):
    """Raised when a script exceeds the wall-clock execution timeout."""


def _validate_format_string(fmt: str) -> None:
    if len(fmt) > _MAX_REPEAT_LEN:
        raise SandboxLimitError("Format string exceeds maximum allowed length.")
    formatter = string.Formatter()
    for _literal, field_name, format_spec, _conv in formatter.parse(fmt):
        if field_name:
            parts = [p for p in re.split(r"[.\[\]]+", field_name) if p]
            for part in parts:
                if part.startswith("_"):
                    raise SandboxViolationError(
                        f"Format string access to private/dunder field {field_name!r} is forbidden."
                    )
        if format_spec:
            for num_match in re.findall(r"\d+", format_spec):
                if int(num_match) > _MAX_FORMAT_WIDTH:
                    raise SandboxLimitError("Format width exceeds sandbox limit.")


def _safe_str_format(template: str) -> Callable[..., str]:
    def _fmt(*args: Any, **kwargs: Any) -> str:
        _validate_format_string(template)
        return template.format(*args, **kwargs)

    return _fmt


def _safe_str_format_map(template: str) -> Callable[[Any], str]:
    def _fmt_map(mapping: Any) -> str:
        _validate_format_string(template)
        return template.format_map(mapping)

    return _fmt_map


def _safe_format_builtin(value: Any, format_spec: str = "") -> str:
    if format_spec:
        for num_match in re.findall(r"\d+", format_spec):
            if int(num_match) > _MAX_FORMAT_WIDTH:
                raise SandboxLimitError("Format width exceeds sandbox limit.")
    return format(value, format_spec)


def _safe_getattr(obj: Any, name: str, *default: Any) -> Any:
    if len(default) > 1:
        raise TypeError(f"getattr expected at most 3 arguments, got {2 + len(default)}")
    if not isinstance(name, str):
        raise TypeError("attribute name must be string")
    if name.startswith("_"):
        raise SandboxViolationError(
            f"Access to private/dunder attribute {name!r} is forbidden in sandbox."
        )
    if isinstance(obj, ModuleType):
        raise SandboxViolationError("Direct access to Python module objects is forbidden in sandbox.")
    if isinstance(obj, str) and name == "format":
        return _safe_str_format(obj)
    if isinstance(obj, str) and name == "format_map":
        return _safe_str_format_map(obj)
    if default:
        return getattr(obj, name, default[0])
    return getattr(obj, name)


def _safe_hasattr(obj: Any, name: str) -> bool:
    if not isinstance(name, str):
        raise TypeError("attribute name must be string")
    if name.startswith("_") or isinstance(obj, ModuleType):
        return False
    return hasattr(obj, name)


def _safe_pow(base: Any, exp: Any, mod: Any = None) -> Any:
    if mod is None and isinstance(exp, (int, float)) and abs(exp) > _MAX_EXPONENT:
        raise SandboxLimitError(f"Exponent {exp} exceeds sandbox limit ({_MAX_EXPONENT}).")
    if mod is not None:
        return pow(base, exp, mod)
    return pow(base, exp)


def _safe_print(*args: Any, sep: str = " ", end: str = "\n", flush: bool = False) -> None:
    print(*args, sep=sep, end=end, flush=flush)


class _SafeTimeProxy:
    """Capability-restricted `time` facade honoring sandbox deadlines and safety guards."""

    def __init__(self, get_deadline: Callable[[], float | None]) -> None:
        self._get_deadline = get_deadline

    def time(self) -> float:
        return time.time()

    def monotonic(self) -> float:
        return time.monotonic()

    def perf_counter(self) -> float:
        return time.perf_counter()

    def strftime(self, fmt: str, t: Any = None) -> str:
        return time.strftime(fmt) if t is None else time.strftime(fmt, t)

    def gmtime(self, secs: float | None = None) -> time.struct_time:
        return time.gmtime(secs)

    def localtime(self, secs: float | None = None) -> time.struct_time:
        return time.localtime(secs)

    def sleep(self, seconds: float) -> None:
        dur = max(0.0, float(seconds))
        target = time.perf_counter() + dur
        while True:
            now = time.perf_counter()
            deadline = self._get_deadline()
            if deadline is not None and now >= deadline:
                raise SandboxTimeoutError("Execution timed out.")
            if now >= target:
                break
            input_driver.check_safety_guard()
            remaining = target - now
            if deadline is not None:
                remaining = min(remaining, max(0.0, deadline - now))
            time.sleep(min(0.1, remaining))


class _SafeJsonProxy:
    """Capability-restricted `json` facade exposing only in-memory serialization."""

    def loads(self, s: str | bytes | bytearray, **kwargs: Any) -> Any:
        return json.loads(s, **kwargs)

    def dumps(self, obj: Any, **kwargs: Any) -> str:
        return json.dumps(obj, **kwargs)


class _SafeReProxy:
    """Capability-restricted `re` facade exposing standard regex helpers."""

    IGNORECASE = re.IGNORECASE
    I = re.I
    MULTILINE = re.MULTILINE
    M = re.M
    DOTALL = re.DOTALL
    S = re.S
    ASCII = re.ASCII
    A = re.A
    VERBOSE = re.VERBOSE
    X = re.X

    def match(self, pattern: Any, string_val: str, flags: int = 0) -> Any:
        return re.match(pattern, string_val, flags=flags)

    def search(self, pattern: Any, string_val: str, flags: int = 0) -> Any:
        return re.search(pattern, string_val, flags=flags)

    def fullmatch(self, pattern: Any, string_val: str, flags: int = 0) -> Any:
        return re.fullmatch(pattern, string_val, flags=flags)

    def findall(self, pattern: Any, string_val: str, flags: int = 0) -> list[Any]:
        return re.findall(pattern, string_val, flags=flags)

    def finditer(self, pattern: Any, string_val: str, flags: int = 0) -> list[Any]:
        return list(re.finditer(pattern, string_val, flags=flags))

    def sub(self, pattern: Any, repl: Any, string_val: str, count: int = 0, flags: int = 0) -> str:
        return re.sub(pattern, repl, string_val, count=count, flags=flags)

    def subn(
        self, pattern: Any, repl: Any, string_val: str, count: int = 0, flags: int = 0
    ) -> tuple[str, int]:
        return re.subn(pattern, repl, string_val, count=count, flags=flags)

    def split(self, pattern: Any, string_val: str, maxsplit: int = 0, flags: int = 0) -> list[str]:
        return re.split(pattern, string_val, maxsplit=maxsplit, flags=flags)

    def compile(self, pattern: str, flags: int = 0) -> re.Pattern[str]:
        return re.compile(pattern, flags=flags)

    def escape(self, pattern: str) -> str:
        return re.escape(pattern)


SAFE_BUILTINS: dict[str, Any] = {
    "None": None,
    "True": True,
    "False": False,
    "bool": bool,
    "int": int,
    "float": float,
    "str": str,
    "bytes": bytes,
    "bytearray": bytearray,
    "list": list,
    "dict": dict,
    "tuple": tuple,
    "set": set,
    "frozenset": frozenset,
    "len": len,
    "range": range,
    "min": min,
    "max": max,
    "sum": sum,
    "abs": abs,
    "round": round,
    "divmod": divmod,
    "pow": _safe_pow,
    "enumerate": enumerate,
    "zip": zip,
    "map": map,
    "filter": filter,
    "sorted": sorted,
    "reversed": reversed,
    "all": all,
    "any": any,
    "slice": slice,
    "iter": iter,
    "next": next,
    "print": _safe_print,
    "repr": repr,
    "ascii": ascii,
    "chr": chr,
    "ord": ord,
    "hex": hex,
    "oct": oct,
    "bin": bin,
    "format": _safe_format_builtin,
    "isinstance": isinstance,
    "hasattr": _safe_hasattr,
    "getattr": _safe_getattr,
    "callable": callable,
    "hash": hash,
    "Exception": Exception,
    "ValueError": ValueError,
    "TypeError": TypeError,
    "KeyError": KeyError,
    "IndexError": IndexError,
    "RuntimeError": RuntimeError,
    "LookupError": LookupError,
    "PermissionError": PermissionError,
    "TimeoutError": TimeoutError,
    "ZeroDivisionError": ZeroDivisionError,
    "AssertionError": AssertionError,
    "StopIteration": StopIteration,
    "AttributeError": AttributeError,
    "NameError": NameError,
}

SAFE_BUILTINS_PROXY = MappingProxyType(SAFE_BUILTINS)


class _BreakSignal(Exception):
    pass


class _ContinueSignal(Exception):
    pass


class _ReturnSignal(Exception):
    def __init__(self, value: Any) -> None:
        self.value = value


class _SandboxASTValidator(ast.NodeVisitor):
    """Static AST validator rejecting imports, dunder/private access, classes, and unsafe constructs."""

    _DISALLOWED_NODES = (
        ast.Import,
        ast.ImportFrom,
        ast.ClassDef,
        ast.With,
        ast.AsyncWith,
        ast.AsyncFunctionDef,
        ast.AsyncFor,
        ast.Await,
        ast.Yield,
        ast.YieldFrom,
        ast.Global,
        ast.Nonlocal,
    )

    def generic_visit(self, node: ast.AST) -> None:
        if isinstance(node, self._DISALLOWED_NODES):
            raise SandboxViolationError(
                f"Disallowed Python syntax in sandbox: {type(node).__name__}"
            )
        super().generic_visit(node)

    def visit_Attribute(self, node: ast.Attribute) -> None:
        if node.attr.startswith("_"):
            raise SandboxViolationError(
                f"Access to private/dunder attribute {node.attr!r} is forbidden in sandbox."
            )
        if isinstance(node.ctx, (ast.Store, ast.Del)):
            raise SandboxViolationError(
                f"Modifying or deleting attribute {node.attr!r} is forbidden in sandbox."
            )
        self.generic_visit(node)

    def visit_Name(self, node: ast.Name) -> None:
        if node.id.startswith("__"):
            raise SandboxViolationError(
                f"Access to dunder identifier {node.id!r} is forbidden in sandbox."
            )
        if node.id in _FORBIDDEN_NAMES:
            raise SandboxViolationError(
                f"Identifier {node.id!r} is forbidden in sandbox."
            )
        self.generic_visit(node)

    def visit_FunctionDef(self, node: ast.FunctionDef) -> None:
        if node.name.startswith("__") or node.name in _FORBIDDEN_NAMES:
            raise SandboxViolationError(f"Function name {node.name!r} is forbidden in sandbox.")
        if node.decorator_list:
            raise SandboxViolationError("Decorators are forbidden in sandbox.")
        for arg in (
            list(node.args.posonlyargs)
            + list(node.args.args)
            + list(node.args.kwonlyargs)
            + ([node.args.vararg] if node.args.vararg else [])
            + ([node.args.kwarg] if node.args.kwarg else [])
        ):
            if arg.arg.startswith("__") or arg.arg in _FORBIDDEN_NAMES:
                raise SandboxViolationError(
                    f"Parameter name {arg.arg!r} is forbidden in sandbox."
                )
        self.generic_visit(node)

    def visit_ExceptHandler(self, node: ast.ExceptHandler) -> None:
        if node.name and (node.name.startswith("__") or node.name in _FORBIDDEN_NAMES):
            raise SandboxViolationError(
                f"Exception variable name {node.name!r} is forbidden in sandbox."
            )
        self.generic_visit(node)


class _SandboxedFunction:
    """User-defined function or lambda executed inside the active `_SandboxedEvaluator`."""

    def __init__(
        self,
        get_evaluator: Callable[[], _SandboxedEvaluator],
        name: str,
        args_spec: ast.arguments,
        body: list[ast.stmt] | ast.expr,
        defaults: list[Any],
        kw_defaults: dict[str, Any],
        closure_scopes: list[dict[str, Any]],
        is_lambda: bool = False,
    ) -> None:
        self._get_evaluator = get_evaluator
        self._name = name
        self._args_spec = args_spec
        self._body = body
        self._defaults = defaults
        self._kw_defaults = kw_defaults
        self._closure_scopes = closure_scopes
        self._is_lambda = is_lambda

    def __call__(self, *args: Any, **kwargs: Any) -> Any:
        return self._get_evaluator()._call_user_function(self, args, kwargs)

    def __repr__(self) -> str:
        return f"<sandboxed function {self._name}>"


class _SandboxedEvaluator:
    """AST-walking Python interpreter with operation count, call depth, and timeout enforcement."""

    _BIN_OPS: dict[type[ast.operator], Callable[[Any, Any], Any]] = {
        ast.Add: operator.add,
        ast.Sub: operator.sub,
        ast.Mult: operator.mul,
        ast.Div: operator.truediv,
        ast.FloorDiv: operator.floordiv,
        ast.Mod: operator.mod,
        ast.Pow: _safe_pow,
        ast.LShift: operator.lshift,
        ast.RShift: operator.rshift,
        ast.BitOr: operator.or_,
        ast.BitXor: operator.xor,
        ast.BitAnd: operator.and_,
    }

    _UNARY_OPS: dict[type[ast.unaryop], Callable[[Any], Any]] = {
        ast.UAdd: operator.pos,
        ast.USub: operator.neg,
        ast.Not: operator.not_,
        ast.Invert: operator.invert,
    }

    _CMP_OPS: dict[type[ast.cmpop], Callable[[Any, Any], bool]] = {
        ast.Eq: operator.eq,
        ast.NotEq: operator.ne,
        ast.Lt: operator.lt,
        ast.LtE: operator.le,
        ast.Gt: operator.gt,
        ast.GtE: operator.ge,
        ast.Is: operator.is_,
        ast.IsNot: operator.is_not,
        ast.In: lambda a, b: a in b,
        ast.NotIn: lambda a, b: a not in b,
    }

    def __init__(
        self,
        ns: dict[str, Any],
        builtins_map: dict[str, Any],
        *,
        get_active_evaluator: Callable[[], _SandboxedEvaluator] | None = None,
        max_operations: int = DEFAULT_MAX_OPERATIONS,
        max_call_levels: int = DEFAULT_MAX_CALL_LEVELS,
        deadline: float | None = None,
    ) -> None:
        self._ns = ns
        self._builtins = builtins_map
        self._get_active_evaluator = get_active_evaluator or (lambda: self)
        self._max_operations = max_operations
        self._max_call_levels = max_call_levels
        self._deadline = deadline
        self._ops = 0
        self._call_depth = 0
        self._active_exc: BaseException | None = None

    def _tick(self) -> None:
        self._ops += 1
        if self._ops > self._max_operations:
            raise SandboxLimitError(
                f"Execution exceeded maximum operation limit ({self._max_operations})."
            )
        if self._deadline is not None and time.perf_counter() >= self._deadline:
            raise SandboxTimeoutError("Execution timed out.")

    def exec_module(self, tree: ast.Module) -> Any:
        scopes: list[dict[str, Any]] = [self._ns]
        body = list(tree.body)
        last_expr_val: Any = None
        has_last_expr = bool(body and isinstance(body[-1], ast.Expr))
        last_stmt = body.pop() if has_last_expr else None
        for stmt in body:
            self._exec_stmt(stmt, scopes)
        if last_stmt is not None:
            assert isinstance(last_stmt, ast.Expr)
            last_expr_val = self._eval_expr(last_stmt.value, scopes)
        return last_expr_val if has_last_expr else None

    def _lookup_name(self, name: str, scopes: list[dict[str, Any]]) -> Any:
        for scope in reversed(scopes):
            if name in scope:
                return scope[name]
        if name in self._builtins:
            return self._builtins[name]
        raise NameError(f"name {name!r} is not defined")

    def _assign_target(self, target: ast.AST, value: Any, scopes: list[dict[str, Any]]) -> None:
        self._tick()
        if isinstance(target, ast.Name):
            scopes[-1][target.id] = value
            return
        if isinstance(target, (ast.Tuple, ast.List)):
            elts = target.elts
            starred_idx = next(
                (i for i, e in enumerate(elts) if isinstance(e, ast.Starred)), None
            )
            items = list(value)
            if starred_idx is None:
                if len(items) != len(elts):
                    raise ValueError(
                        f"not enough/too many values to unpack (expected {len(elts)}, got {len(items)})"
                    )
                for sub_t, sub_v in zip(elts, items):
                    self._assign_target(sub_t, sub_v, scopes)
            else:
                if len(items) < len(elts) - 1:
                    raise ValueError(
                        f"not enough values to unpack (expected at least {len(elts) - 1}, got {len(items)})"
                    )
                before = elts[:starred_idx]
                after = elts[starred_idx + 1 :]
                starred_target = elts[starred_idx]
                assert isinstance(starred_target, ast.Starred)
                for sub_t, sub_v in zip(before, items[: len(before)]):
                    self._assign_target(sub_t, sub_v, scopes)
                end_idx = len(items) - len(after)
                self._assign_target(starred_target.value, items[len(before) : end_idx], scopes)
                for sub_t, sub_v in zip(after, items[end_idx:]):
                    self._assign_target(sub_t, sub_v, scopes)
            return
        if isinstance(target, ast.Subscript):
            container = self._eval_expr(target.value, scopes)
            key = self._eval_slice_or_expr(target.slice, scopes)
            container[key] = value
            return
        raise SandboxViolationError(
            f"Unsupported assignment target in sandbox: {type(target).__name__}"
        )

    def _exec_stmt(self, stmt: ast.stmt, scopes: list[dict[str, Any]]) -> None:
        self._tick()
        if isinstance(stmt, ast.Expr):
            self._eval_expr(stmt.value, scopes)
            return
        if isinstance(stmt, ast.Assign):
            val = self._eval_expr(stmt.value, scopes)
            for tgt in stmt.targets:
                self._assign_target(tgt, val, scopes)
            return
        if isinstance(stmt, ast.AnnAssign):
            if stmt.value is not None:
                val = self._eval_expr(stmt.value, scopes)
                self._assign_target(stmt.target, val, scopes)
            return
        if isinstance(stmt, ast.AugAssign):
            cur = self._eval_target_value(stmt.target, scopes)
            rhs = self._eval_expr(stmt.value, scopes)
            new_val = self._apply_binop(stmt.op, cur, rhs)
            self._assign_target(stmt.target, new_val, scopes)
            return
        if isinstance(stmt, ast.Pass):
            return
        if isinstance(stmt, ast.Break):
            raise _BreakSignal()
        if isinstance(stmt, ast.Continue):
            raise _ContinueSignal()
        if isinstance(stmt, ast.Return):
            val = self._eval_expr(stmt.value, scopes) if stmt.value is not None else None
            raise _ReturnSignal(val)
        if isinstance(stmt, ast.If):
            branch = stmt.body if self._eval_expr(stmt.test, scopes) else stmt.orelse
            for s in branch:
                self._exec_stmt(s, scopes)
            return
        if isinstance(stmt, ast.For):
            iterable = self._eval_expr(stmt.iter, scopes)
            broke = False
            for item in iterable:
                self._tick()
                self._assign_target(stmt.target, item, scopes)
                try:
                    for s in stmt.body:
                        self._exec_stmt(s, scopes)
                except _ContinueSignal:
                    continue
                except _BreakSignal:
                    broke = True
                    break
            if not broke:
                for s in stmt.orelse:
                    self._exec_stmt(s, scopes)
            return
        if isinstance(stmt, ast.While):
            broke = False
            while self._eval_expr(stmt.test, scopes):
                self._tick()
                try:
                    for s in stmt.body:
                        self._exec_stmt(s, scopes)
                except _ContinueSignal:
                    continue
                except _BreakSignal:
                    broke = True
                    break
            if not broke:
                for s in stmt.orelse:
                    self._exec_stmt(s, scopes)
            return
        if isinstance(stmt, ast.FunctionDef):
            defaults = [self._eval_expr(d, scopes) for d in stmt.args.defaults]
            kw_defaults = {
                arg.arg: self._eval_expr(d, scopes)
                for arg, d in zip(stmt.args.kwonlyargs, stmt.args.kw_defaults)
                if d is not None
            }
            fn = _SandboxedFunction(
                get_evaluator=self._get_active_evaluator,
                name=stmt.name,
                args_spec=stmt.args,
                body=list(stmt.body),
                defaults=defaults,
                kw_defaults=kw_defaults,
                closure_scopes=list(scopes),
                is_lambda=False,
            )
            scopes[-1][stmt.name] = fn
            return
        if isinstance(stmt, ast.Try):
            self._exec_try(stmt, scopes)
            return
        if isinstance(stmt, ast.Raise):
            if stmt.exc is None:
                if self._active_exc is not None:
                    raise self._active_exc
                raise RuntimeError("No active exception to reraise")
            exc_obj = self._eval_expr(stmt.exc, scopes)
            if isinstance(exc_obj, type) and issubclass(exc_obj, BaseException):
                exc_obj = exc_obj()
            if not isinstance(exc_obj, BaseException):
                raise TypeError("exceptions must derive from BaseException")
            raise exc_obj
        if isinstance(stmt, ast.Assert):
            if not self._eval_expr(stmt.test, scopes):
                msg = self._eval_expr(stmt.msg, scopes) if stmt.msg is not None else ""
                raise AssertionError(msg)
            return
        if isinstance(stmt, ast.Delete):
            for tgt in stmt.targets:
                if isinstance(tgt, ast.Name):
                    if tgt.id in scopes[-1]:
                        del scopes[-1][tgt.id]
                    else:
                        raise NameError(f"name {tgt.id!r} is not defined")
                elif isinstance(tgt, ast.Subscript):
                    container = self._eval_expr(tgt.value, scopes)
                    key = self._eval_slice_or_expr(tgt.slice, scopes)
                    del container[key]
                else:
                    raise SandboxViolationError(
                        f"Disallowed delete target in sandbox: {type(tgt).__name__}"
                    )
            return
        raise SandboxViolationError(
            f"Unsupported statement in sandbox: {type(stmt).__name__}"
        )

    def _exec_try(self, stmt: ast.Try, scopes: list[dict[str, Any]]) -> None:
        handled = False
        emergency_exc = getattr(input_driver, "EmergencyStopError", ())
        try:
            for s in stmt.body:
                self._exec_stmt(s, scopes)
        except (_SandboxControlError, _BreakSignal, _ContinueSignal, _ReturnSignal):
            raise
        except Exception as exc:
            if emergency_exc and isinstance(exc, emergency_exc):
                raise
            for handler in stmt.handlers:
                if handler.type is None:
                    matches = True
                else:
                    exc_type = self._eval_expr(handler.type, scopes)
                    matches = isinstance(exc, exc_type)
                if matches:
                    handled = True
                    prev_exc = self._active_exc
                    self._active_exc = exc
                    bound_name = handler.name
                    had_prev = bound_name is not None and bound_name in scopes[-1]
                    prev_val = scopes[-1].get(bound_name) if had_prev else None
                    if bound_name is not None:
                        scopes[-1][bound_name] = exc
                    try:
                        for hs in handler.body:
                            self._exec_stmt(hs, scopes)
                    finally:
                        self._active_exc = prev_exc
                        if bound_name is not None:
                            if had_prev:
                                scopes[-1][bound_name] = prev_val
                            else:
                                scopes[-1].pop(bound_name, None)
                    break
            if not handled:
                raise
        else:
            for es in stmt.orelse:
                self._exec_stmt(es, scopes)
        finally:
            for fs in stmt.finalbody:
                self._exec_stmt(fs, scopes)

    def _eval_target_value(self, target: ast.AST, scopes: list[dict[str, Any]]) -> Any:
        if isinstance(target, ast.Name):
            return self._lookup_name(target.id, scopes)
        if isinstance(target, ast.Subscript):
            container = self._eval_expr(target.value, scopes)
            key = self._eval_slice_or_expr(target.slice, scopes)
            return container[key]
        raise SandboxViolationError(
            f"Unsupported augmented assignment target: {type(target).__name__}"
        )

    def _apply_binop(self, op: ast.operator, left: Any, right: Any) -> Any:
        if isinstance(op, ast.Pow):
            return _safe_pow(left, right)
        if isinstance(op, ast.LShift) and isinstance(right, int) and right > _MAX_SHIFT:
            raise SandboxLimitError(f"Shift count {right} exceeds sandbox limit ({_MAX_SHIFT}).")
        if isinstance(op, ast.Mult):
            if isinstance(left, (str, bytes, bytearray, list, tuple)) and isinstance(right, int):
                if len(left) * max(0, right) > _MAX_REPEAT_LEN:
                    raise SandboxLimitError("Sequence repetition exceeds sandbox memory limit.")
            elif isinstance(right, (str, bytes, bytearray, list, tuple)) and isinstance(left, int):
                if len(right) * max(0, left) > _MAX_REPEAT_LEN:
                    raise SandboxLimitError("Sequence repetition exceeds sandbox memory limit.")
        fn = self._BIN_OPS.get(type(op))
        if fn is None:
            raise SandboxViolationError(f"Unsupported binary operator: {type(op).__name__}")
        return fn(left, right)

    def _eval_slice_or_expr(self, node: ast.AST, scopes: list[dict[str, Any]]) -> Any:
        if isinstance(node, ast.Slice):
            lower = self._eval_expr(node.lower, scopes) if node.lower is not None else None
            upper = self._eval_expr(node.upper, scopes) if node.upper is not None else None
            step = self._eval_expr(node.step, scopes) if node.step is not None else None
            return slice(lower, upper, step)
        return self._eval_expr(node, scopes)

    def _eval_expr(self, node: ast.AST, scopes: list[dict[str, Any]]) -> Any:
        self._tick()
        if isinstance(node, ast.Constant):
            return node.value
        if isinstance(node, ast.Name):
            return self._lookup_name(node.id, scopes)
        if isinstance(node, ast.List):
            out: list[Any] = []
            for elt in node.elts:
                if isinstance(elt, ast.Starred):
                    out.extend(self._eval_expr(elt.value, scopes))
                else:
                    out.append(self._eval_expr(elt, scopes))
            return out
        if isinstance(node, ast.Tuple):
            out_t: list[Any] = []
            for elt in node.elts:
                if isinstance(elt, ast.Starred):
                    out_t.extend(self._eval_expr(elt.value, scopes))
                else:
                    out_t.append(self._eval_expr(elt, scopes))
            return tuple(out_t)
        if isinstance(node, ast.Set):
            out_s: set[Any] = set()
            for elt in node.elts:
                if isinstance(elt, ast.Starred):
                    out_s.update(self._eval_expr(elt.value, scopes))
                else:
                    out_s.add(self._eval_expr(elt, scopes))
            return out_s
        if isinstance(node, ast.Dict):
            out_d: dict[Any, Any] = {}
            for k, v in zip(node.keys, node.values):
                if k is None:
                    out_d.update(self._eval_expr(v, scopes))
                else:
                    out_d[self._eval_expr(k, scopes)] = self._eval_expr(v, scopes)
            return out_d
        if isinstance(node, ast.BinOp):
            left = self._eval_expr(node.left, scopes)
            right = self._eval_expr(node.right, scopes)
            return self._apply_binop(node.op, left, right)
        if isinstance(node, ast.UnaryOp):
            operand = self._eval_expr(node.operand, scopes)
            fn = self._UNARY_OPS.get(type(node.op))
            if fn is None:
                raise SandboxViolationError(f"Unsupported unary operator: {type(node.op).__name__}")
            return fn(operand)
        if isinstance(node, ast.BoolOp):
            if isinstance(node.op, ast.And):
                val: Any = True
                for v in node.values:
                    val = self._eval_expr(v, scopes)
                    if not val:
                        return val
                return val
            if isinstance(node.op, ast.Or):
                val = False
                for v in node.values:
                    val = self._eval_expr(v, scopes)
                    if val:
                        return val
                return val
        if isinstance(node, ast.Compare):
            left = self._eval_expr(node.left, scopes)
            for op, comp in zip(node.ops, node.comparators):
                right = self._eval_expr(comp, scopes)
                fn = self._CMP_OPS.get(type(op))
                if fn is None:
                    raise SandboxViolationError(f"Unsupported comparison: {type(op).__name__}")
                if not fn(left, right):
                    return False
                left = right
            return True
        if isinstance(node, ast.IfExp):
            return (
                self._eval_expr(node.body, scopes)
                if self._eval_expr(node.test, scopes)
                else self._eval_expr(node.orelse, scopes)
            )
        if isinstance(node, ast.Subscript):
            container = self._eval_expr(node.value, scopes)
            key = self._eval_slice_or_expr(node.slice, scopes)
            return container[key]
        if isinstance(node, ast.Attribute):
            obj = self._eval_expr(node.value, scopes)
            return _safe_getattr(obj, node.attr)
        if isinstance(node, ast.Call):
            fn = self._eval_expr(node.func, scopes)
            pos_args: list[Any] = []
            for a in node.args:
                if isinstance(a, ast.Starred):
                    pos_args.extend(self._eval_expr(a.value, scopes))
                else:
                    pos_args.append(self._eval_expr(a, scopes))
            kw_args: dict[str, Any] = {}
            for kw in node.keywords:
                if kw.arg is None:
                    mapping = self._eval_expr(kw.value, scopes)
                    for mk, mv in mapping.items():
                        kw_args[mk] = mv
                else:
                    kw_args[kw.arg] = self._eval_expr(kw.value, scopes)
            if not callable(fn):
                raise TypeError(f"{type(fn).__name__!r} object is not callable")
            return fn(*pos_args, **kw_args)
        if isinstance(node, ast.Lambda):
            defaults = [self._eval_expr(d, scopes) for d in node.args.defaults]
            kw_defaults = {
                arg.arg: self._eval_expr(d, scopes)
                for arg, d in zip(node.args.kwonlyargs, node.args.kw_defaults)
                if d is not None
            }
            return _SandboxedFunction(
                get_evaluator=self._get_active_evaluator,
                name="<lambda>",
                args_spec=node.args,
                body=node.body,
                defaults=defaults,
                kw_defaults=kw_defaults,
                closure_scopes=list(scopes),
                is_lambda=True,
            )
        if isinstance(node, ast.ListComp):
            return list(self._eval_comprehension(node.generators, lambda s: self._eval_expr(node.elt, s), scopes))
        if isinstance(node, ast.SetComp):
            return set(self._eval_comprehension(node.generators, lambda s: self._eval_expr(node.elt, s), scopes))
        if isinstance(node, ast.GeneratorExp):
            return iter(
                self._eval_comprehension(node.generators, lambda s: self._eval_expr(node.elt, s), scopes)
            )
        if isinstance(node, ast.DictComp):
            pairs = self._eval_comprehension(
                node.generators,
                lambda s: (self._eval_expr(node.key, s), self._eval_expr(node.value, s)),
                scopes,
            )
            return dict(pairs)
        if isinstance(node, ast.JoinedStr):
            parts: list[str] = []
            for v in node.values:
                if isinstance(v, ast.Constant) and isinstance(v.value, str):
                    parts.append(v.value)
                elif isinstance(v, ast.FormattedValue):
                    val = self._eval_expr(v.value, scopes)
                    if v.conversion == 115:  # !s
                        val = str(val)
                    elif v.conversion == 114:  # !r
                        val = repr(val)
                    elif v.conversion == 97:  # !a
                        val = ascii(val)
                    spec = (
                        self._eval_expr(v.format_spec, scopes)
                        if v.format_spec is not None
                        else ""
                    )
                    parts.append(_safe_format_builtin(val, spec))
                else:
                    parts.append(str(self._eval_expr(v, scopes)))
            return "".join(parts)
        if isinstance(node, ast.NamedExpr):
            val = self._eval_expr(node.value, scopes)
            self._assign_target(node.target, val, scopes)
            return val
        raise SandboxViolationError(
            f"Unsupported expression in sandbox: {type(node).__name__}"
        )

    def _eval_comprehension(
        self,
        generators: list[ast.comprehension],
        emit: Callable[[list[dict[str, Any]]], Any],
        scopes: list[dict[str, Any]],
    ) -> list[Any]:
        results: list[Any] = []
        comp_scope: dict[str, Any] = {}
        comp_scopes = scopes + [comp_scope]

        def _recurse(idx: int) -> None:
            if idx >= len(generators):
                results.append(emit(comp_scopes))
                return
            gen = generators[idx]
            iterable = self._eval_expr(gen.iter, comp_scopes if idx > 0 else scopes)
            for item in iterable:
                self._tick()
                self._assign_target(gen.target, item, comp_scopes)
                if all(self._eval_expr(cond, comp_scopes) for cond in gen.ifs):
                    _recurse(idx + 1)

        _recurse(0)
        return results

    def _call_user_function(
        self,
        fn: _SandboxedFunction,
        pos_args: tuple[Any, ...],
        kw_args: dict[str, Any],
    ) -> Any:
        if self._call_depth >= self._max_call_levels:
            raise SandboxLimitError(
                f"Maximum call depth ({self._max_call_levels}) exceeded."
            )
        spec = fn._args_spec
        local_scope: dict[str, Any] = {}
        pos_params = list(spec.posonlyargs) + list(spec.args)
        posonly_names = {a.arg for a in spec.posonlyargs}
        n_pos = len(pos_params)
        n_defaults = len(fn._defaults)
        first_default_idx = n_pos - n_defaults

        # Bind positional arguments
        extra_pos: list[Any] = []
        for idx, val in enumerate(pos_args):
            if idx < n_pos:
                local_scope[pos_params[idx].arg] = val
            elif spec.vararg is not None:
                extra_pos.append(val)
            else:
                raise TypeError(
                    f"{fn._name}() takes at most {n_pos} positional arguments ({len(pos_args)} given)"
                )
        if spec.vararg is not None:
            local_scope[spec.vararg.arg] = tuple(extra_pos)

        # Bind keyword arguments
        kwonly_names = {a.arg for a in spec.kwonlyargs}
        pos_names = {a.arg for a in spec.args}
        extra_kw: dict[str, Any] = {}
        for k, v in kw_args.items():
            if k in pos_names or k in kwonly_names:
                if k in local_scope:
                    raise TypeError(f"{fn._name}() got multiple values for argument {k!r}")
                local_scope[k] = v
            elif k in posonly_names and spec.kwarg is None:
                raise TypeError(f"{fn._name}() got positional-only argument as keyword {k!r}")
            elif spec.kwarg is not None:
                extra_kw[k] = v
            else:
                raise TypeError(f"{fn._name}() got an unexpected keyword argument {k!r}")
        if spec.kwarg is not None:
            local_scope[spec.kwarg.arg] = extra_kw

        # Apply defaults and check required params
        for idx, param in enumerate(pos_params):
            if param.arg not in local_scope:
                if idx >= first_default_idx:
                    local_scope[param.arg] = fn._defaults[idx - first_default_idx]
                else:
                    raise TypeError(f"{fn._name}() missing required argument {param.arg!r}")
        for param in spec.kwonlyargs:
            if param.arg not in local_scope:
                if param.arg in fn._kw_defaults:
                    local_scope[param.arg] = fn._kw_defaults[param.arg]
                else:
                    raise TypeError(
                        f"{fn._name}() missing required keyword-only argument {param.arg!r}"
                    )

        call_scopes = fn._closure_scopes + [local_scope]
        self._call_depth += 1
        try:
            if fn._is_lambda:
                assert isinstance(fn._body, ast.expr)
                return self._eval_expr(fn._body, call_scopes)
            assert isinstance(fn._body, list)
            for stmt in fn._body:
                self._exec_stmt(stmt, call_scopes)
            return None
        except _ReturnSignal as ret:
            return ret.value
        finally:
            self._call_depth -= 1


class PersistentCodeRuntime:
    """In-memory Python REPL preserving `cua` + user variables across `desktop_run_code` calls.

    Runs inside a capability-restricted AST-validated sandbox by default (no `import`, `open`,
    `Path`, `exec`, `eval`, or private/dunder attribute access; bounded operations, call depth,
    and wall-clock timeout). Set `allow_unsandboxed=True` only via explicit local opt-in.
    """

    def __init__(
        self,
        engine: DesktopEngine,
        *,
        allow_unsandboxed: bool = False,
        max_operations: int = DEFAULT_MAX_OPERATIONS,
        max_call_levels: int = DEFAULT_MAX_CALL_LEVELS,
        timeout_s: float = DEFAULT_TIMEOUT_S,
    ) -> None:
        self._engine = engine
        self._cua = CuaFacade(engine)
        self._allow_unsandboxed = bool(allow_unsandboxed)
        self._max_operations = int(max_operations)
        self._max_call_levels = int(max_call_levels)
        self._timeout_s = float(timeout_s)
        self._active_deadline: float | None = None
        self._active_evaluator: _SandboxedEvaluator | None = None
        self._safe_time = _SafeTimeProxy(lambda: self._active_deadline)
        self._safe_json = _SafeJsonProxy()
        self._safe_re = _SafeReProxy()
        self._ns: dict[str, Any] = {}
        self._init_namespace()

    @property
    def allow_unsandboxed(self) -> bool:
        return self._allow_unsandboxed

    def _safe_globals(self) -> dict[str, Any]:
        return {k: v for k, v in self._ns.items() if not k.startswith("__")}

    def _init_namespace(self) -> None:
        self._ns.clear()
        if self._allow_unsandboxed:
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
            return

        self._ns.update(
            {
                "__name__": "__win_cu_repl__",
                "__builtins__": SAFE_BUILTINS_PROXY,
                "cua": self._cua,
                "time": self._safe_time,
                "json": self._safe_json,
                "re": self._safe_re,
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
                    if not val.unchanged and val.annotated_image_bytes is None and len(inspected_images) < max_images:
                        self._engine.ensure_observation_bytes(val)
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
                elif isinstance(val, IconMatch):
                    inspected_texts.append(val.compact_line(1))
                elif isinstance(val, list) and val and isinstance(val[0], (TextMatch, IconMatch)):
                    inspected_texts.append(
                        "\n".join(m.compact_line(i) for i, m in enumerate(val[:30], start=1))
                    )
                elif isinstance(val, list) and val and isinstance(val[0], WindowInfo):
                    inspected_texts.append("\n".join(w.compact_line() for w in val[:30]))
                else:
                    inspected_texts.append(str(val))

        self._ns["inspect"] = _inspect
        # Ensure user never accidentally overwrote protected runtime objects
        self._ns["cua"] = self._cua
        if not self._allow_unsandboxed:
            self._ns["__builtins__"] = SAFE_BUILTINS_PROXY
            self._ns["time"] = self._safe_time
            self._ns["json"] = self._safe_json
            self._ns["re"] = self._safe_re

        stdout_buf = io.StringIO()
        try:
            tree = ast.parse(code, filename="<desktop_run_code>", mode="exec")
            with redirect_stdout(stdout_buf):
                if self._allow_unsandboxed:
                    if tree.body and isinstance(tree.body[-1], ast.Expr):
                        last_expr = ast.Expression(tree.body.pop().value)
                        if tree.body:
                            exec(compile(tree, "<desktop_run_code>", "exec"), self._ns)
                        val = eval(compile(last_expr, "<desktop_run_code>", "eval"), self._ns)
                        if val is not None:
                            print(repr(val))
                    else:
                        exec(compile(tree, "<desktop_run_code>", "exec"), self._ns)
                else:
                    _SandboxASTValidator().visit(tree)
                    deadline = (
                        time.perf_counter() + self._timeout_s
                        if self._timeout_s > 0
                        else None
                    )
                    self._active_deadline = deadline
                    builtins_map = dict(SAFE_BUILTINS)
                    builtins_map["globals"] = self._safe_globals

                    def _current_eval() -> _SandboxedEvaluator:
                        if self._active_evaluator is None:
                            raise RuntimeError("No active sandbox evaluator.")
                        return self._active_evaluator

                    evaluator = _SandboxedEvaluator(
                        self._ns,
                        builtins_map,
                        get_active_evaluator=_current_eval,
                        max_operations=self._max_operations,
                        max_call_levels=self._max_call_levels,
                        deadline=deadline,
                    )
                    self._active_evaluator = evaluator
                    try:
                        val = evaluator.exec_module(tree)
                        if val is not None:
                            print(repr(val))
                    finally:
                        self._active_evaluator = None
                        self._active_deadline = None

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


API_REFERENCE_DOC = """# windows-computer-use v0.5 `cua` Python API Reference (`desktop_run_code`)

Persistent sandboxed Python session: variables and `cua` stay alive across calls.
Sandbox policy (default): no `import`, `open`, `Path`, `exec`, `eval`, `compile`, or private/dunder attribute access; safe `time`, `json`, `re` helpers are pre-loaded; bounded by 500,000 operations, 32 call levels, and 30s timeout.
Use `inspect(*values)` to show ONLY selected text, `Observation`, `TextMatch`/`IconMatch` lists, or `PIL.Image` to the LLM (keeps context tiny!).

## Coordinate Spaces (`space` parameter — v0.4+)
- `space="last"` (default for click/drag/type/scroll): 0..1000 relative to the latest `observe()` capture rect (hover tooltips never shift `capture_rect`).
- `space="window"` (default for `wait_region_*`, `find_icon`, `click_icon`, `crop_template`): 0..1000 relative to the active target window's clean base rect (immune to ROI zooms/tooltips).
- `space="desktop"`: 0..1000 relative to the primary monitor rect.
- `space="px"`: raw physical screen pixels (or use `click_px` / `drag_px` / `type_px` / `scroll_px` directly!).
- Both `TextMatch` and `IconMatch` expose `.score`, `.rect`, `.bbox_px`, `.screen_center`, `.window_norm_center`, and `.norm_center`.

## Window Focus, Closing & Zero-Cost Modal Handling (v0.5)
- `cua.windows(process=None, title=None) -> list[WindowInfo]`
- `cua.focus(process=None, title=None, hwnd=None, action="focus"|"maximize"|"restore"|"minimize"|"close", strict=False) -> WindowInfo | None`
  - Verifies real `GetForegroundWindow() == target.hwnd` (auto-retries via `AttachThreadInput` + `SetWindowPos(HWND_TOP)`).
  - If still covered by another window, `win.is_foreground` is `False` with `win.covered_by_title` / `win.covered_by_hwnd` populated (raises `RuntimeError` when `strict=True`).
- `cua.close_window(title=None, process=None, hwnd=None, timeout_s=3.0) -> bool`  (sends Win32 `WM_CLOSE` and polls `IsWindow`; returns `False` if a save dialog blocks close)
- `cua.handle_modal(buttons=("确认", "确定", "OK", "是", "继续"), process=None, title=None, hwnd=None, timeout_s=0.5, wait_appear=False, fuzzy=True) -> str | None`
  - `< 2ms` Win32 probe (`GetLastActivePopup` / `GW_OWNER` / `#32770` / disabled owner): **0 OCR and 0 screenshots when no modal exists**.

## Fast Capture & Semantic / Icon Grounding
- `cua.observe(region=None, scope="window", include_uia=True, include_ocr="auto"|"never", draw_grid=False, save_clean_to=None) -> Observation`
  - **Ultra-fast path (`< 40ms`)**: pass `include_uia=False, include_ocr="never", draw_grid=False` to reuse cached HWND + persistent `mss` and skip SoM/encoding (lazily encoded only if passed to `inspect(obs)`; `save_clean_to` uses fast extension-aware encoding).
  - Adaptive zero-UIA probing automatically skips main HWNDs proven to expose 0 UIA elements after 2 probes while still scanning popups/dialogs.
- `cua.find_text(query, region=None, process=None, fuzzy=True) -> list[TextMatch]`  (supports '|' OR queries + high-contrast upscaled/tiled OCR retry)
- `cua.find_icon(template_path, region=None, space="window", threshold=0.88, scales=(1.0,)) -> list[IconMatch]`  (textless icon ZNCC matching: auto `cv2` -> `numpy` -> pure Pillow coarse-to-fine)
- `cua.click_icon(template_path, occurrence=1, region=None, space="window", threshold=0.88, scales=(1.0,), button="left", clicks=1, offset_x=0, offset_y=0, note=None) -> IconMatch`
- `cua.crop_template(region, save_to, space="window") -> str`  (capture a toolbar/button icon crop for reuse with `find_icon` / `click_icon`)

## Actions, Relative Mouse & Local Region Waits
- `cua.click(element_id=None, x=None, y=None, space="last"|"window"|"desktop"|"px", button="left", clicks=1, modifiers=None, hover_only=False, hold_ms=0, note=None)`
- `cua.click_px(x, y, button="left", clicks=1, modifiers=None, hover_only=False, hold_ms=0, note=None)`
- `cua.click_text(query, occurrence=1, region=None, process=None, button="left", clicks=1, offset_x=0, offset_y=0, hold_ms=0, fuzzy=True, note=None)`
- `cua.type(text, element_id=None, x=None, y=None, space="last", clear_first=False, press_enter=False, method="auto", note=None)` / `cua.type_px(text, x, y, ...)`
- `cua.hotkey(keys, note=None)`  (auto-switches IME to English; e.g. 'ctrl+s', 'f2', 'enter')
- `cua.drag(from_x, from_y, to_x, to_y, space="last", button="left", duration_ms=400, modifiers=None, note=None)` / `cua.drag_px(from_x, from_y, to_x, to_y, ...)`
- `cua.scroll(delta_y=0, delta_x=0, x=None, y=None, space="last")` / `cua.scroll_px(delta_y=0, x=None, y=None, delta_x=0)`
- `cua.mouse_move_rel(dx, dy, steps=1, duration_ms=0) -> None`  (pure Win32 `MOUSEEVENTF_MOVE` relative deltas for mouse-locked 3D viewports, games, CAD orbit, RDP)
- `cua.toggle_mouse(button, "down"|"up")` / `cua.toggle_key(key, "down"|"up")` / `cua.release_held()`
- `cua.wait_region_change(region, space="window", min_diff=0.02, timeout_s=10.0, poll_ms=80) -> bool`  (local ROI change detection, immune to taskbar/background motion)
- `cua.wait_region_settle(region, space="window", stable_ms=350, max_diff=0.005, timeout_s=10.0, poll_ms=80) -> bool`  (local ROI settle wait; prefer over `cua.sleep()`)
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
