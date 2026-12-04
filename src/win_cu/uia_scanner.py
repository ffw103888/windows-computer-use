"""Fast, pruned, cache-backed Windows UI Automation scanner via native UIAutomationCore.dll."""

from __future__ import annotations

from collections import deque
from ctypes import wintypes
import threading
import time
from typing import Any

import comtypes
import comtypes.client

from .models import Rect, UIElement

# UIA Property IDs
UIA_BoundingRectanglePropertyId = 30001
UIA_ControlTypePropertyId = 30003
UIA_NamePropertyId = 30005
UIA_IsKeyboardFocusablePropertyId = 30009
UIA_IsEnabledPropertyId = 30010
UIA_AutomationIdPropertyId = 30011
UIA_HelpTextPropertyId = 30013
UIA_IsOffscreenPropertyId = 30022
UIA_ValueValuePropertyId = 30045
UIA_SelectionItemIsSelectedPropertyId = 30079
UIA_ToggleToggleStatePropertyId = 30086

# UIA ControlType IDs
CONTROL_TYPE_MAP: dict[int, tuple[str, str]] = {
    50000: ("Button", "Btn"),
    50001: ("Calendar", "Cal"),
    50002: ("CheckBox", "Chk"),
    50003: ("ComboBox", "Cmb"),
    50004: ("Edit", "Edit"),
    50005: ("Hyperlink", "Link"),
    50006: ("Image", "Img"),
    50007: ("ListItem", "LItem"),
    50008: ("List", "List"),
    50009: ("Menu", "Menu"),
    50010: ("MenuBar", "MBar"),
    50011: ("MenuItem", "MItem"),
    50012: ("ProgressBar", "Prog"),
    50013: ("RadioButton", "Radio"),
    50014: ("ScrollBar", "Scroll"),
    50015: ("Slider", "Slide"),
    50016: ("Spinner", "Spin"),
    50017: ("StatusBar", "Stat"),
    50018: ("Tab", "Tab"),
    50019: ("TabItem", "Tab"),
    50020: ("Text", "Txt"),
    50021: ("ToolBar", "TBar"),
    50022: ("ToolTip", "Tip"),
    50023: ("Tree", "Tree"),
    50024: ("TreeItem", "TItem"),
    50025: ("Custom", "Cust"),
    50026: ("Group", "Grp"),
    50027: ("Thumb", "Thumb"),
    50028: ("DataGrid", "Grid"),
    50029: ("DataItem", "DItem"),
    50030: ("Document", "Doc"),
    50031: ("SplitButton", "SBtn"),
    50032: ("Window", "Win"),
    50033: ("Pane", "Pane"),
    50034: ("Header", "Hdr"),
    50035: ("HeaderItem", "HItem"),
    50036: ("Table", "Tbl"),
    50037: ("TitleBar", "Title"),
    50038: ("Separator", "Sep"),
}

INTERACTIVE_CONTROL_IDS = {
    50000,  # Button
    50002,  # CheckBox
    50003,  # ComboBox
    50004,  # Edit
    50005,  # Hyperlink
    50007,  # ListItem
    50011,  # MenuItem
    50013,  # RadioButton
    50015,  # Slider
    50016,  # Spinner
    50019,  # TabItem
    50024,  # TreeItem
    50029,  # DataItem
    50031,  # SplitButton
    50035,  # HeaderItem
}

SKIP_SUBTREE_CONTROL_IDS = {
    50014,  # ScrollBar (noisy tiny pieces)
    50022,  # ToolTip
    50038,  # Separator
}

_tls = threading.local()
_uia_mod_lock = threading.Lock()
_uia_module: Any = None


def _get_uia_module():
    global _uia_module
    if _uia_module is None:
        with _uia_mod_lock:
            if _uia_module is None:
                _uia_module = comtypes.client.GetModule("UIAutomationCore.dll")
    return _uia_module


def _get_thread_uia():
    """Return thread-local (IUIAutomation, CacheRequest, ControlViewWalker)."""
    if getattr(_tls, "uia", None) is not None:
        return _tls.uia, _tls.cache_req, _tls.walker

    comtypes.CoInitialize()
    mod = _get_uia_module()
    uia = comtypes.client.CreateObject(
        "{ff48dba4-60ef-4201-aa87-54103eef594e}",  # CLSID_CUIAutomation
        interface=mod.IUIAutomation,
    )
    cache_req = uia.CreateCacheRequest()
    for prop_id in (
        UIA_BoundingRectanglePropertyId,
        UIA_ControlTypePropertyId,
        UIA_NamePropertyId,
        UIA_IsKeyboardFocusablePropertyId,
        UIA_IsEnabledPropertyId,
        UIA_AutomationIdPropertyId,
        UIA_HelpTextPropertyId,
        UIA_IsOffscreenPropertyId,
        UIA_ValueValuePropertyId,
        UIA_SelectionItemIsSelectedPropertyId,
        UIA_ToggleToggleStatePropertyId,
    ):
        cache_req.AddProperty(prop_id)
    cache_req.TreeScope = 1  # TreeScope_Element
    walker = uia.ControlViewWalker

    _tls.uia = uia
    _tls.cache_req = cache_req
    _tls.walker = walker
    return uia, cache_req, walker


def _safe_prop(elem: Any, prop_id: int, default: Any = None) -> Any:
    try:
        val = elem.GetCachedPropertyValue(prop_id)
        if val is None:
            return default
        # COM NotSupported sentinel comes back as COM pointer / object
        if isinstance(val, (str, int, float, bool)):
            return val
        return default
    except Exception:
        return default


def _extract_rect(elem: Any) -> Rect | None:
    try:
        br = elem.CachedBoundingRectangle
        r = Rect(int(br.left), int(br.top), int(br.right), int(br.bottom))
        return r if r.is_valid else None
    except Exception:
        return None


def _seed_roots_in_region(
    uia: Any,
    cache_req: Any,
    walker: Any,
    capture_rect: Rect,
    deadline: float,
) -> list[Any]:
    """Jump straight into deep WPF/docked panes via ElementFromPoint probing inside `capture_rect`."""
    roots: list[Any] = []
    seen_rects: set[tuple[int, int, int, int]] = set()
    mod = _get_uia_module()
    point_cls = getattr(mod, "tagPOINT", wintypes.POINT)
    probe_failures = 0

    # 3x3 interior sample points inside capture_rect
    xs = [
        capture_rect.left + int(capture_rect.width * f)
        for f in (0.2, 0.5, 0.8)
    ]
    ys = [
        capture_rect.top + int(capture_rect.height * f)
        for f in (0.2, 0.5, 0.8)
    ]
    for py in ys:
        for px in xs:
            if time.perf_counter() >= deadline:
                return roots
            try:
                pt = point_cls(px, py)
                elem = uia.ElementFromPointBuildCache(pt, cache_req)
            except Exception:
                probe_failures += 1
                continue
            if not elem:
                continue
            # Walk up 2..5 levels while parent remains meaningfully localized (avoids jumping to huge root)
            curr = elem
            best = elem
            for _ in range(5):
                try:
                    parent = walker.GetParentElementBuildCache(curr, cache_req)
                except Exception:
                    break
                if not parent:
                    break
                prect = _extract_rect(parent)
                if prect is None or prect.area > capture_rect.area * 2.5:
                    break
                best = parent
                curr = parent
            brect = _extract_rect(best)
            key = (
                (brect.left, brect.top, brect.right, brect.bottom)
                if brect is not None
                else (px, py, 0, 0)
            )
            if key not in seen_rects:
                seen_rects.add(key)
                roots.append(best)
    _ = probe_failures
    return roots


def scan_hwnds(
    hwnds: list[tuple[int, bool]],
    capture_rect: Rect,
    max_elements: int = 100,
    timeout_ms: int = 750,
    max_visit: int = 2500,
    max_depth: int = 22,
    seed_from_region: bool = False,
) -> tuple[list[UIElement], int]:
    """Scan a Z-ordered list of (hwnd, is_popup) windows and return pruned UIElements + scan_ms.

    Uses BFS with IUIAutomationCacheRequest so complex WPF apps (like GeoScene Pro) stay fast.
    When `seed_from_region=True`, uses ElementFromPoint probing inside `capture_rect` to jump
    directly into deep WPF docked panes, and falls back to normal per-hwnd BFS if seeding yields
    no roots or collects no candidates.
    """
    t0 = time.perf_counter()
    if not hwnds:
        return [], 0

    try:
        uia, cache_req, walker = _get_thread_uia()
    except Exception:
        return [], int((time.perf_counter() - t0) * 1000)

    # Start timeout budget AFTER one-time COM / typelib initialization
    deadline = time.perf_counter() + (timeout_ms / 1000.0)
    raw_candidates: list[UIElement] = []
    visited = 0

    def _run_bfs(seeds: list[tuple[Any, bool, int, int]], bfs_deadline: float) -> None:
        nonlocal visited
        for root, is_popup, hwnd, start_depth in seeds:
            if time.perf_counter() >= bfs_deadline or visited >= max_visit:
                break

            queue: deque[tuple[Any, int]] = deque([(root, start_depth)])
            while queue and visited < max_visit and time.perf_counter() < bfs_deadline:
                elem, depth = queue.popleft()
                visited += 1

                try:
                    ctrl_id = int(elem.CachedControlType)
                except Exception:
                    continue

                if ctrl_id in SKIP_SUBTREE_CONTROL_IDS:
                    continue

                is_offscreen = bool(_safe_prop(elem, UIA_IsOffscreenPropertyId, False))
                rect = _extract_rect(elem)

                # Prune completely off-screen subtrees (except root window itself)
                if depth > 0:
                    if is_offscreen:
                        continue
                    if rect is not None and not rect.intersects(capture_rect):
                        continue

                # Collect interactive (or clearly useful named) leaf/control elements
                if depth > 0 and rect is not None:
                    clipped = rect.clip(capture_rect)
                    if clipped.width >= 6 and clipped.height >= 6:
                        # Skip huge full-window overlays unless they are Edit/Document
                        area_ratio = clipped.area / max(1, capture_rect.area)
                        is_interactive = ctrl_id in INTERACTIVE_CONTROL_IDS
                        name = str(_safe_prop(elem, UIA_NamePropertyId, "") or "").strip()
                        help_text = str(_safe_prop(elem, UIA_HelpTextPropertyId, "") or "").strip()
                        auto_id = str(_safe_prop(elem, UIA_AutomationIdPropertyId, "") or "").strip()
                        focusable = bool(_safe_prop(elem, UIA_IsKeyboardFocusablePropertyId, False))

                        keep = False
                        if is_interactive and (area_ratio < 0.7 or ctrl_id in (50004, 50003)):
                            # Keep interactive controls even if unlabeled (icon buttons!) when reasonably sized
                            if name or help_text or auto_id or (clipped.width <= 120 and clipped.height <= 80):
                                keep = True
                        elif (
                            ctrl_id in (50025, 50030, 50033)  # Custom/Document/Pane
                            and focusable
                            and (name or help_text)
                            and area_ratio < 0.25
                        ):
                            keep = True

                        if keep:
                            full_type, short_type = CONTROL_TYPE_MAP.get(ctrl_id, ("Control", "Ctrl"))
                            is_enabled = bool(_safe_prop(elem, UIA_IsEnabledPropertyId, True))
                            value_raw = _safe_prop(elem, UIA_ValueValuePropertyId, "")
                            value = str(value_raw).strip() if isinstance(value_raw, str) else ""
                            toggle_raw = _safe_prop(elem, UIA_ToggleToggleStatePropertyId, None)
                            toggle_state = int(toggle_raw) if isinstance(toggle_raw, int) else None
                            sel_raw = _safe_prop(elem, UIA_SelectionItemIsSelectedPropertyId, None)
                            is_selected = bool(sel_raw) if isinstance(sel_raw, bool) else None

                            norm_rect = clipped.to_normalized(capture_rect)
                            norm_center = capture_rect.point_to_normalized(*clipped.center)

                            raw_candidates.append(
                                UIElement(
                                    id=0,
                                    name=name,
                                    control_type=full_type,
                                    short_type=short_type,
                                    rect=clipped,
                                    norm_rect=norm_rect,
                                    norm_center=norm_center,
                                    automation_id=auto_id,
                                    help_text=help_text,
                                    value=value,
                                    toggle_state=toggle_state,
                                    is_selected=is_selected,
                                    is_enabled=is_enabled,
                                    window_hwnd=hwnd,
                                    is_popup=is_popup,
                                )
                            )

                # Enqueue children up to max_depth
                if depth < max_depth:
                    try:
                        child = walker.GetFirstChildElementBuildCache(elem, cache_req)
                    except Exception:
                        child = None
                    sibling_cap = 0
                    while child is not None and sibling_cap < 180:
                        queue.append((child, depth + 1))
                        sibling_cap += 1
                        try:
                            child = walker.GetNextSiblingElementBuildCache(child, cache_req)
                        except Exception:
                            break

    def _build_hwnd_seeds(seed_deadline: float) -> list[tuple[Any, bool, int, int]]:
        seeds: list[tuple[Any, bool, int, int]] = []
        for hwnd, is_popup in hwnds:
            if time.perf_counter() >= seed_deadline:
                break
            try:
                root = uia.ElementFromHandleBuildCache(hwnd, cache_req)
            except Exception:
                continue
            if root:
                seeds.append((root, is_popup, hwnd, 0))
        return seeds

    if seed_from_region:
        primary_hwnd = hwnds[0][0]
        seeded_roots: list[tuple[Any, bool, int, int]] = []
        for seeded in _seed_roots_in_region(uia, cache_req, walker, capture_rect, deadline):
            # start_depth=1 so the seeded element itself is also eligible for collection
            seeded_roots.append((seeded, False, primary_hwnd, 1))
        # Still scan any popups overlapping the ROI
        for hwnd, is_popup in hwnds:
            if is_popup and time.perf_counter() < deadline:
                try:
                    p_root = uia.ElementFromHandleBuildCache(hwnd, cache_req)
                    if p_root:
                        seeded_roots.insert(0, (p_root, True, hwnd, 0))
                except Exception:
                    pass

        if seeded_roots:
            _run_bfs(seeded_roots, deadline)

        # Fallback: if seeding yielded 0 roots or collected 0 candidates, run standard per-hwnd BFS
        if not seeded_roots or not raw_candidates:
            fb_deadline = max(deadline, time.perf_counter() + 0.40)
            fb_seeds = _build_hwnd_seeds(fb_deadline)
            if fb_seeds:
                _run_bfs(fb_seeds, fb_deadline)
    else:
        _run_bfs(_build_hwnd_seeds(deadline), deadline)

    # Deduplicate overlapping elements with nearly identical centers (prefer popup / smaller / named)
    deduped: list[UIElement] = []
    # Sort so higher-priority elements win deduplication
    raw_candidates.sort(
        key=lambda e: (
            0 if e.is_popup else 1,
            0 if e.is_enabled else 1,
            0 if (e.name or e.help_text) else 1,
            e.rect.area,
        )
    )
    for cand in raw_candidates:
        cx, cy = cand.rect.center
        duplicate = False
        for kept in deduped:
            kx, ky = kept.rect.center
            if abs(cx - kx) <= 8 and abs(cy - ky) <= 8:
                duplicate = True
                break
        if not duplicate:
            deduped.append(cand)

    # Cap to max_elements while prioritizing popups, enabled interactive controls, then reading order
    if len(deduped) > max_elements:
        deduped.sort(
            key=lambda e: (
                0 if e.is_popup else 1,
                0 if e.is_enabled else 1,
                0 if (e.name or e.help_text) else 1,
                e.rect.top // 24,
                e.rect.left,
            )
        )
        deduped = deduped[:max_elements]

    # Final human-friendly reading order (popups first, then top-to-bottom, left-to-right)
    deduped.sort(key=lambda e: (0 if e.is_popup else 1, e.rect.top // 20, e.rect.left))
    for idx, elem in enumerate(deduped, start=1):
        elem.id = idx

    elapsed_ms = int((time.perf_counter() - t0) * 1000)
    return deduped, elapsed_ms
