"""Zero-model-download native Windows 10/11 WinRT OCR engine with word-span bounding boxes."""

from __future__ import annotations

import asyncio
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
import difflib
import re
import time
from typing import Any

from PIL import Image

from .models import Rect

_CJK_SPACE_RE = re.compile(
    r"(?<=[\u4e00-\u9fff\u3000-\u303f\uff00-\uffef])\s+(?=[\u4e00-\u9fff\u3000-\u303f\uff00-\uffef])"
)
_COMPACT_SPACE_RE = re.compile(r"\s+")

_ocr_executor = ThreadPoolExecutor(max_workers=1, thread_name_prefix="win_cu_ocr")
_winrt_available: bool | None = None
_cached_engine: Any = None


@dataclass
class OCRWord:
    text: str
    rect: Rect  # Physical screen pixels


@dataclass
class OCRLine:
    text: str  # Cleaned display text (CJK inter-char spaces collapsed)
    rect: Rect  # Physical screen pixels
    words: list[OCRWord]
    norm_center: tuple[int, int] = (0, 0)

    def compact_line(self) -> str:
        clean = self.text.strip()
        if len(clean) > 64:
            clean = clean[:63] + "…"
        return f'"{clean}" ({self.norm_center[0]},{self.norm_center[1]})'


def is_available() -> bool:
    global _winrt_available
    if _winrt_available is not None:
        return _winrt_available
    try:
        from winrt.windows.media.ocr import OcrEngine  # noqa: F401
        _winrt_available = True
    except Exception:
        _winrt_available = False
    return _winrt_available


def _get_engine(language_tag: str | None = None):
    global _cached_engine
    from winrt.windows.globalization import Language
    from winrt.windows.media.ocr import OcrEngine

    if language_tag:
        eng = OcrEngine.try_create_from_language(Language(language_tag))
        if eng is not None:
            return eng

    if _cached_engine is not None:
        return _cached_engine

    eng = OcrEngine.try_create_from_user_profile_languages()
    if eng is None:
        langs = list(OcrEngine.available_recognizer_languages)
        if langs:
            eng = OcrEngine.try_create_from_language(langs[0])
    _cached_engine = eng
    return eng


async def _recognize_async(
    rgba_bytes: bytes, width: int, height: int, language_tag: str | None = None
):
    from winrt.windows.graphics.imaging import BitmapPixelFormat, SoftwareBitmap
    from winrt.windows.storage.streams import Buffer

    eng = _get_engine(language_tag=language_tag)
    if eng is None:
        raise RuntimeError(
            "Windows WinRT OcrEngine could not initialize (no OCR language pack installed)."
        )

    buf = Buffer(len(rgba_bytes))
    buf.length = len(rgba_bytes)
    memoryview(buf)[:] = rgba_bytes
    sb = SoftwareBitmap.create_copy_from_buffer(buf, BitmapPixelFormat.RGBA8, width, height)
    return await eng.recognize_async(sb)


def _run_ocr_on_worker(
    rgba_bytes: bytes, width: int, height: int, language_tag: str | None = None
):
    return asyncio.run(_recognize_async(rgba_bytes, width, height, language_tag=language_tag))


def recognize_image(
    img: Image.Image,
    origin_rect: Rect,
    scale: float | None = None,
    language_tag: str | None = None,
) -> tuple[list[OCRLine], int]:
    """Run native Windows WinRT OCR on a PIL Image captured from `origin_rect`.

    Automatically upscales small UI captures (2x for <=1100px, 1.5x for <=2200px) so
    12px Chinese/English desktop UI fonts recognize accurately.
    Returns (lines_in_reading_order, elapsed_ms).
    """
    t0 = time.perf_counter()
    if not is_available():
        return [], 0

    src_w, src_h = img.size
    if src_w < 4 or src_h < 4:
        return [], 0

    if scale is None:
        max_side = max(src_w, src_h)
        if max_side <= 1100:
            scale = 2.0
        elif max_side <= 2200:
            scale = 1.5
        else:
            scale = 1.0

    # WinRT OcrEngine max supported dimension is typically 2600..4096 depending on OS build;
    # cap safely at 3200px so we never hit empty results on ultra-wide screens.
    max_allowed = 3200.0
    if max(src_w, src_h) * scale > max_allowed:
        scale = max(1.0, max_allowed / float(max(src_w, src_h)))

    if scale > 1.01:
        proc_w = max(1, int(round(src_w * scale)))
        proc_h = max(1, int(round(src_h * scale)))
        work = img.resize((proc_w, proc_h), Image.Resampling.LANCZOS).convert("RGBA")
    else:
        scale = 1.0
        proc_w, proc_h = src_w, src_h
        work = img.convert("RGBA")

    rgba_bytes = work.tobytes()
    future = _ocr_executor.submit(_run_ocr_on_worker, rgba_bytes, proc_w, proc_h, language_tag)
    result = future.result(timeout=10.0)

    # Map scaled image pixels back to exact physical screen pixels in origin_rect
    px_per_img_x = origin_rect.width / max(1.0, float(src_w))
    px_per_img_y = origin_rect.height / max(1.0, float(src_h))

    lines: list[OCRLine] = []
    for ln in result.lines:
        ocr_words: list[OCRWord] = []
        for w in ln.words:
            br = w.bounding_rect
            left = origin_rect.left + int(round((br.x / scale) * px_per_img_x))
            top = origin_rect.top + int(round((br.y / scale) * px_per_img_y))
            right = origin_rect.left + int(round(((br.x + br.width) / scale) * px_per_img_x))
            bottom = origin_rect.top + int(round(((br.y + br.height) / scale) * px_per_img_y))
            w_rect = Rect(left, top, max(left + 1, right), max(top + 1, bottom))
            ocr_words.append(OCRWord(text=str(w.text), rect=w_rect))

        if not ocr_words:
            continue

        line_rect = Rect(
            min(w.rect.left for w in ocr_words),
            min(w.rect.top for w in ocr_words),
            max(w.rect.right for w in ocr_words),
            max(w.rect.bottom for w in ocr_words),
        )
        clean_text = _CJK_SPACE_RE.sub("", str(ln.text)).strip()
        norm_center = origin_rect.point_to_normalized(*line_rect.center)
        lines.append(
            OCRLine(
                text=clean_text,
                rect=line_rect,
                words=ocr_words,
                norm_center=norm_center,
            )
        )

    lines.sort(key=lambda l: (l.rect.top // 16, l.rect.left))
    elapsed_ms = int((time.perf_counter() - t0) * 1000)
    return lines, elapsed_ms


_PUNCT_TRANS = str.maketrans({
    "，": ".",
    ",": ".",
    "。": ".",
    "：": ":",
    "（": "(",
    "）": ")",
    "【": "[",
    "】": "]",
    "—": "-",
    "－": "-",
})


def _normalize_for_match(text: str) -> str:
    return _COMPACT_SPACE_RE.sub("", text).translate(_PUNCT_TRANS).lower()


def find_query_in_lines(
    lines: list[OCRLine],
    query: str,
    match: str = "contains",  # "contains" | "exact"
) -> list[tuple[str, Rect, str]]:
    """Locate `query` inside OCR lines, returning exact word-span tight Rects.

    Returns list of (matched_text, tight_rect_px, full_line_text).
    """
    q_norm = _normalize_for_match(query)
    if not q_norm:
        return []

    hits: list[tuple[str, Rect, str]] = []
    for ln in lines:
        # Build character-to-word mapping over compact normalized line text
        compact_chars: list[str] = []
        char_word_idx: list[int] = []
        for w_idx, w in enumerate(ln.words):
            w_norm = _normalize_for_match(w.text)
            for ch in w_norm:
                compact_chars.append(ch)
                char_word_idx.append(w_idx)

        line_norm = "".join(compact_chars)
        if not line_norm:
            continue

        if match == "exact":
            if line_norm == q_norm:
                hits.append((ln.text, ln.rect, ln.text))
            else:
                # Also allow exact match against a single word token
                for w in ln.words:
                    if _normalize_for_match(w.text) == q_norm:
                        hits.append((w.text, w.rect, ln.text))
            continue

        # Substring ("contains") search — find all non-overlapping spans in the line
        pos = 0
        while True:
            idx = line_norm.find(q_norm, pos)
            if idx < 0:
                break
            end = idx + len(q_norm)
            word_indices = sorted(set(char_word_idx[idx:end]))
            span_words = [ln.words[i] for i in word_indices]
            tight_rect = Rect(
                min(w.rect.left for w in span_words),
                min(w.rect.top for w in span_words),
                max(w.rect.right for w in span_words),
                max(w.rect.bottom for w in span_words),
            )
            matched_display = _CJK_SPACE_RE.sub(
                "", " ".join(w.text for w in span_words)
            ).strip()
            hits.append((matched_display, tight_rect, ln.text))
            pos = end

    return hits


def fuzzy_find_in_lines(
    lines: list[OCRLine],
    query: str,
    min_ratio: float = 0.66,
) -> list[tuple[str, Rect, str, float]]:
    """Fuzzy sliding-window OCR fallback for queries with len(normalized) >= 3.

    Slides character windows of lengths L-1, L, L+1 over each line's compact normalized text
    using difflib.SequenceMatcher and returns the best tight word-span match per line with
    ratio >= min_ratio: (matched_text, tight_rect_px, full_line_text, score).
    """
    q_norm = _normalize_for_match(query)
    q_len = len(q_norm)
    if q_len < 3:
        return []

    hits: list[tuple[str, Rect, str, float]] = []
    for ln in lines:
        compact_chars: list[str] = []
        char_word_idx: list[int] = []
        for w_idx, w in enumerate(ln.words):
            w_norm = _normalize_for_match(w.text)
            for ch in w_norm:
                compact_chars.append(ch)
                char_word_idx.append(w_idx)

        line_norm = "".join(compact_chars)
        n = len(line_norm)
        if n < 2:
            continue

        best_ratio = 0.0
        best_span: tuple[int, int] | None = None
        win_lens = sorted({wl for wl in (q_len - 1, q_len, q_len + 1) if 1 <= wl <= n})
        for wl in win_lens:
            for start in range(0, n - wl + 1):
                end = start + wl
                window = line_norm[start:end]
                ratio = difflib.SequenceMatcher(None, q_norm, window).ratio()
                if ratio > best_ratio or (
                    ratio == best_ratio
                    and best_span is not None
                    and abs(wl - q_len) < abs((best_span[1] - best_span[0]) - q_len)
                ):
                    best_ratio = ratio
                    best_span = (start, end)

        if best_span is not None and best_ratio >= min_ratio:
            start, end = best_span
            word_indices = sorted(set(char_word_idx[start:end]))
            span_words = [ln.words[i] for i in word_indices]
            tight_rect = Rect(
                min(w.rect.left for w in span_words),
                min(w.rect.top for w in span_words),
                max(w.rect.right for w in span_words),
                max(w.rect.bottom for w in span_words),
            )
            matched_display = _CJK_SPACE_RE.sub(
                "", " ".join(w.text for w in span_words)
            ).strip()
            hits.append((matched_display, tight_rect, ln.text, round(best_ratio, 4)))

    hits.sort(key=lambda item: (-item[3], item[1].top // 16, item[1].left))
    return hits
