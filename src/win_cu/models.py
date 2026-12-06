"""Data models for Windows Desktop Computer Use."""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path
from typing import Any


@dataclass(frozen=True)
class Rect:
    """Rectangle in physical screen pixels."""

    left: int
    top: int
    right: int
    bottom: int

    @property
    def width(self) -> int:
        return max(0, self.right - self.left)

    @property
    def height(self) -> int:
        return max(0, self.bottom - self.top)

    @property
    def area(self) -> int:
        return self.width * self.height

    @property
    def center(self) -> tuple[int, int]:
        return ((self.left + self.right) // 2, (self.top + self.bottom) // 2)

    @property
    def is_valid(self) -> bool:
        return self.width > 0 and self.height > 0

    def intersects(self, other: Rect) -> bool:
        return not (
            self.right <= other.left
            or self.left >= other.right
            or self.bottom <= other.top
            or self.top >= other.bottom
        )

    def clip(self, bounds: Rect) -> Rect:
        return Rect(
            left=max(self.left, bounds.left),
            top=max(self.top, bounds.top),
            right=min(self.right, bounds.right),
            bottom=min(self.bottom, bounds.bottom),
        )

    def to_normalized(self, container: Rect) -> tuple[int, int, int, int]:
        """Convert this rect into 0..1000 coordinates relative to container."""
        cw = max(1, container.width)
        ch = max(1, container.height)
        x1 = int(round((self.left - container.left) * 1000 / cw))
        y1 = int(round((self.top - container.top) * 1000 / ch))
        x2 = int(round((self.right - container.left) * 1000 / cw))
        y2 = int(round((self.bottom - container.top) * 1000 / ch))
        return (
            max(0, min(1000, x1)),
            max(0, min(1000, y1)),
            max(0, min(1000, x2)),
            max(0, min(1000, y2)),
        )

    def point_to_normalized(self, px: int, py: int) -> tuple[int, int]:
        cw = max(1, self.width)
        ch = max(1, self.height)
        nx = int(round((px - self.left) * 1000 / cw))
        ny = int(round((py - self.top) * 1000 / ch))
        return (max(0, min(1000, nx)), max(0, min(1000, ny)))

    def normalized_to_point(self, nx: float, ny: float) -> tuple[int, int]:
        """Map 0..1000 normalized coordinates inside this rect to physical screen pixels."""
        clamped_x = max(0.0, min(1000.0, float(nx)))
        clamped_y = max(0.0, min(1000.0, float(ny)))
        px = int(round(self.left + (clamped_x / 1000.0) * max(1, self.width - 1)))
        py = int(round(self.top + (clamped_y / 1000.0) * max(1, self.height - 1)))
        return (px, py)

    def normalized_to_subrect(
        self, x1: float, y1: float, x2: float, y2: float
    ) -> Rect:
        nx1, nx2 = max(0.0, min(1000.0, min(x1, x2))), max(0.0, min(1000.0, max(x1, x2)))
        ny1, ny2 = max(0.0, min(1000.0, min(y1, y2))), max(0.0, min(1000.0, max(y1, y2)))
        left = int(round(self.left + (nx1 / 1000.0) * self.width))
        top = int(round(self.top + (ny1 / 1000.0) * self.height))
        right = int(round(self.left + (nx2 / 1000.0) * self.width))
        bottom = int(round(self.top + (ny2 / 1000.0) * self.height))
        return Rect(left, top, max(left + 1, right), max(top + 1, bottom))

    def to_dict(self) -> dict[str, int]:
        return {
            "left": self.left,
            "top": self.top,
            "right": self.right,
            "bottom": self.bottom,
            "width": self.width,
            "height": self.height,
        }


@dataclass
class MonitorInfo:
    index: int
    rect: Rect
    work_rect: Rect
    is_primary: bool


@dataclass
class WindowInfo:
    hwnd: int
    pid: int
    process_name: str
    title: str
    class_name: str
    rect: Rect
    is_minimized: bool
    is_maximized: bool
    is_foreground: bool
    is_elevated: bool
    uipi_blocked: bool = False
    is_tooltip: bool = False
    covered_by_title: str = ""
    covered_by_hwnd: int = 0

    def compact_line(self) -> str:
        flags: list[str] = []
        if self.is_foreground:
            flags.append("FG")
        if self.is_minimized:
            flags.append("MIN")
        elif self.is_maximized:
            flags.append("MAX")
        if self.uipi_blocked:
            flags.append("ADMIN_UIPI_BLOCKED")
        elif self.is_elevated:
            flags.append("ADMIN")
        if self.covered_by_hwnd and not self.is_foreground:
            cov = self.covered_by_title[:32] + ("…" if len(self.covered_by_title) > 32 else "")
            flags.append(f'COVERED_BY="{cov}"({self.covered_by_hwnd})')
        flag_str = f" [{','.join(flags)}]" if flags else ""
        title = self.title[:80] + ("…" if len(self.title) > 80 else "")
        return (
            f"hwnd={self.hwnd} pid={self.pid} proc={self.process_name} "
            f'"{title}" ({self.rect.width}x{self.rect.height}@{self.rect.left},{self.rect.top}){flag_str}'
        )


@dataclass
class UIElement:
    id: int
    name: str
    control_type: str
    short_type: str
    rect: Rect
    norm_rect: tuple[int, int, int, int]
    norm_center: tuple[int, int]
    automation_id: str = ""
    help_text: str = ""
    value: str = ""
    toggle_state: int | None = None  # 0=Off, 1=On, 2=Indeterminate
    is_selected: bool | None = None
    is_enabled: bool = True
    window_hwnd: int = 0
    is_popup: bool = False

    def compact_line(self) -> str:
        parts = [f"[{self.id}]", self.short_type]
        label = self.name.strip()
        if label:
            clean_label = " ".join(label.split())
            if len(clean_label) > 48:
                clean_label = clean_label[:47] + "…"
            parts.append(f'"{clean_label}"')
        elif self.automation_id:
            parts.append(f"#{self.automation_id[:24]}")

        parts.append(f"({self.norm_center[0]},{self.norm_center[1]})")

        states: list[str] = []
        if self.is_popup:
            states.append("POPUP")
        if not self.is_enabled:
            states.append("DISABLED")
        if self.toggle_state == 1:
            states.append("CHECKED")
        elif self.toggle_state == 0:
            states.append("UNCHECKED")
        if self.is_selected is True:
            states.append("SELECTED")
        if states:
            parts.append(f"<{','.join(states)}>")

        val = " ".join(self.value.split())
        if val and val != label:
            if len(val) > 36:
                val = val[:35] + "…"
            parts.append(f'val="{val}"')

        tip = " ".join(self.help_text.split())
        if tip and tip.lower() != label.lower():
            if len(tip) > 48:
                tip = tip[:47] + "…"
            parts.append(f"| {tip}")

        return " ".join(parts)


@dataclass
class TextMatch:
    text: str
    line_text: str
    rect: Rect
    norm_center: tuple[int, int]
    source: str = "OCR"  # "UIA" | "OCR"
    score: float = 1.0
    screen_center: tuple[int, int] = (0, 0)
    window_norm_center: tuple[int, int] | None = None

    def __post_init__(self) -> None:
        if self.screen_center == (0, 0) and self.rect.is_valid:
            self.screen_center = self.rect.center

    @property
    def bbox_px(self) -> tuple[int, int, int, int]:
        return (self.rect.left, self.rect.top, self.rect.right, self.rect.bottom)

    def compact_line(self, index: int) -> str:
        t = " ".join(self.text.split())
        if len(t) > 48:
            t = t[:47] + "…"
        extra = ""
        lt = " ".join(self.line_text.split())
        if lt and lt != t:
            if len(lt) > 56:
                lt = lt[:55] + "…"
            extra = f' | line="{lt}"'
        fuzzy_tag = f" ~fuzzy={self.score:.2f}" if self.score < 1.0 else ""
        win_tag = (
            f" win=({self.window_norm_center[0]},{self.window_norm_center[1]})"
            if self.window_norm_center is not None and self.window_norm_center != self.norm_center
            else ""
        )
        return (
            f'[{index}] <{self.source}> "{t}" ({self.norm_center[0]},{self.norm_center[1]}){win_tag} '
            f'px=({self.screen_center[0]},{self.screen_center[1]}){fuzzy_tag}{extra}'
        )


@dataclass
class IconMatch:
    score: float
    rect: Rect
    norm_center: tuple[int, int]
    screen_center: tuple[int, int] = (0, 0)
    window_norm_center: tuple[int, int] | None = None
    scale: float = 1.0
    template_path: str = ""

    def __post_init__(self) -> None:
        if self.screen_center == (0, 0) and self.rect.is_valid:
            self.screen_center = self.rect.center

    @property
    def bbox_px(self) -> tuple[int, int, int, int]:
        return (self.rect.left, self.rect.top, self.rect.right, self.rect.bottom)

    def compact_line(self, index: int) -> str:
        name = Path(self.template_path).name if self.template_path else "icon"
        win_tag = (
            f" win=({self.window_norm_center[0]},{self.window_norm_center[1]})"
            if self.window_norm_center is not None and self.window_norm_center != self.norm_center
            else ""
        )
        scale_tag = f" @{self.scale:.2f}x" if abs(self.scale - 1.0) > 1e-3 else ""
        return (
            f'[{index}] <ICON> "{name}" score={self.score:.3f}{scale_tag} '
            f'({self.norm_center[0]},{self.norm_center[1]}){win_tag} '
            f'px=({self.screen_center[0]},{self.screen_center[1]})'
        )


@dataclass
class Observation:
    timestamp: float
    capture_rect: Rect
    image_width: int
    image_height: int
    annotated_image_path: str
    annotated_image_bytes: bytes | None = None
    image_format: str = "jpeg"
    target_window: WindowInfo | None = None
    base_rect: Rect | None = None
    elements: list[UIElement] = field(default_factory=list)
    ocr_lines: list[Any] = field(default_factory=list)
    popup_count: int = 0
    uia_scan_ms: int = 0
    ocr_scan_ms: int = 0
    diff_percent: float | None = None
    unchanged: bool = False
    is_zoomed: bool = False
    note: str = ""
    _raw_image: Any = field(default=None, repr=False, compare=False)
    _lazy_max_dim: int = field(default=1280, repr=False, compare=False)
    _lazy_lossless: bool = field(default=False, repr=False, compare=False)

    def __repr__(self) -> str:
        img_tag = (
            f"<bytes: {len(self.annotated_image_bytes) / 1024.0:.1f}KB>"
            if self.annotated_image_bytes is not None
            else "None"
        )
        win_tag = self.target_window.process_name if self.target_window else None
        return (
            f"Observation(capture={self.capture_rect.width}x{self.capture_rect.height}"
            f"@{self.capture_rect.left},{self.capture_rect.top}, "
            f"window={win_tag!r}, elements={len(self.elements)}, ocr_lines={len(self.ocr_lines)}, "
            f"popups={self.popup_count}, zoomed={self.is_zoomed}, "
            f"image={self.image_width}x{self.image_height} {self.image_format} {img_tag}, "
            f"path={self.annotated_image_path!r})"
        )

    def element_by_id(self, element_id: int) -> UIElement | None:
        for elem in self.elements:
            if elem.id == element_id:
                return elem
        return None
