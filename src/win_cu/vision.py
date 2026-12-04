"""Fast screen capture (mss), Set-of-Marks annotation, normalized grid, ROI crop, and pixel diff."""

from __future__ import annotations

import io
from pathlib import Path

import mss
from PIL import Image, ImageChops, ImageDraw, ImageFont

from . import win32_api
from .models import Rect, UIElement

CATEGORY_COLORS: dict[str, tuple[int, int, int]] = {
    "Btn": (230, 57, 70),      # Red
    "SBtn": (230, 57, 70),
    "MItem": (244, 140, 6),    # Orange
    "Tab": (42, 157, 143),     # Teal
    "Edit": (29, 112, 184),    # Blue
    "Cmb": (29, 112, 184),
    "Chk": (123, 44, 191),     # Purple
    "Radio": (123, 44, 191),
    "TItem": (123, 44, 191),
    "LItem": (123, 44, 191),
    "DItem": (123, 44, 191),
    "Link": (0, 119, 182),
}


def _load_font(size: int) -> ImageFont.FreeTypeFont | ImageFont.ImageFont:
    for candidate in (
        "C:/Windows/Fonts/consolab.ttf",
        "C:/Windows/Fonts/arialbd.ttf",
        "C:/Windows/Fonts/segoeui.ttf",
    ):
        if Path(candidate).exists():
            try:
                return ImageFont.truetype(candidate, size=size)
            except Exception:
                pass
    return ImageFont.load_default()


def capture_rect_image(rect: Rect) -> Image.Image:
    """Capture a physical pixel Rect using mss and return RGB PIL Image."""
    win32_api.enable_dpi_awareness()
    vs = win32_api.get_virtual_screen_rect()
    clipped = rect.clip(vs)
    if not clipped.is_valid:
        clipped = win32_api.get_primary_monitor_rect()

    monitor = {
        "left": clipped.left,
        "top": clipped.top,
        "width": clipped.width,
        "height": clipped.height,
    }
    mss_cls = getattr(mss, "MSS", mss.mss)
    try:
        with mss_cls() as sct:
            shot = sct.grab(monitor)
            return Image.frombytes("RGB", shot.size, shot.bgra, "raw", "BGRX")
    except Exception as exc:
        diag = win32_api.get_desktop_diagnostics()
        raise RuntimeError(
            f"Screen capture failed ({exc}). Desktop diagnostics: {diag}"
        ) from exc


def compute_image_diff(img_a: Image.Image | None, img_b: Image.Image | None) -> float:
    """Return percentage (0.0..100.0) of significantly changed pixels between two frames."""
    if img_a is None or img_b is None:
        return 100.0
    size = (256, 256)
    a = img_a.convert("L").resize(size, Image.Resampling.BILINEAR)
    b = img_b.convert("L").resize(size, Image.Resampling.BILINEAR)
    diff = ImageChops.difference(a, b)
    hist = diff.histogram()
    total = size[0] * size[1]
    # Count pixels whose luminance changed by > 12 (out of 255)
    changed = sum(hist[13:])
    return round((changed * 100.0) / total, 2)


def annotate_image(
    raw_img: Image.Image,
    capture_rect: Rect,
    elements: list[UIElement],
    max_dim: int = 1280,
    draw_som: bool = True,
    draw_grid: bool = False,
) -> Image.Image:
    """Scale screenshot to token-friendly size and draw crisp SoM tags and/or 0..1000 coordinate grid."""
    src_w, src_h = raw_img.size
    scale = 1.0
    if max_dim > 0 and max(src_w, src_h) > max_dim:
        scale = max_dim / float(max(src_w, src_h))
        dst_w = max(1, int(round(src_w * scale)))
        dst_h = max(1, int(round(src_h * scale)))
        canvas = raw_img.resize((dst_w, dst_h), Image.Resampling.LANCZOS).convert("RGBA")
    else:
        dst_w, dst_h = src_w, src_h
        canvas = raw_img.convert("RGBA")

    overlay = Image.new("RGBA", (dst_w, dst_h), (0, 0, 0, 0))
    draw = ImageDraw.Draw(overlay)

    # 1. Optional subtle 10x10 normalized (0..1000) reference grid for GPU canvases / non-UIA zones
    if draw_grid:
        grid_font = _load_font(11)
        for step in range(100, 1000, 100):
            gx = int(round((step / 1000.0) * (dst_w - 1)))
            gy = int(round((step / 1000.0) * (dst_h - 1)))
            draw.line([(gx, 0), (gx, dst_h)], fill=(0, 210, 255, 70), width=1)
            draw.line([(0, gy), (dst_w, gy)], fill=(0, 210, 255, 70), width=1)
            # Edge ticks
            draw.rectangle([gx + 2, 2, gx + 28, 15], fill=(0, 0, 0, 150))
            draw.text((gx + 4, 2), str(step), fill=(0, 240, 255, 235), font=grid_font)
            draw.rectangle([2, gy + 2, 28, gy + 15], fill=(0, 0, 0, 150))
            draw.text((4, gy + 2), str(step), fill=(0, 240, 255, 235), font=grid_font)

    # 2. Set-of-Marks (SoM) bounding boxes + smart non-overlapping number tags
    if draw_som and elements:
        tag_font = _load_font(11)
        placed_badges: list[tuple[int, int, int, int]] = []

        for elem in elements:
            x1 = int(round((elem.rect.left - capture_rect.left) * scale))
            y1 = int(round((elem.rect.top - capture_rect.top) * scale))
            x2 = int(round((elem.rect.right - capture_rect.left) * scale))
            y2 = int(round((elem.rect.bottom - capture_rect.top) * scale))
            x1, y1 = max(0, x1), max(0, y1)
            x2, y2 = min(dst_w - 1, x2), min(dst_h - 1, y2)
            if x2 <= x1 + 2 or y2 <= y1 + 2:
                continue

            rgb = (255, 0, 128) if elem.is_popup else CATEGORY_COLORS.get(elem.short_type, (34, 139, 34))
            draw.rectangle([x1, y1, x2, y2], outline=(*rgb, 210), width=1)

            label = str(elem.id)
            bbox = draw.textbbox((0, 0), label, font=tag_font)
            tw = bbox[2] - bbox[0]
            th = bbox[3] - bbox[1]
            bw = tw + 6
            bh = th + 4

            # Try candidate anchor positions to minimize obscuring adjacent tags
            candidates = [
                (x1, max(0, y1 - bh)),
                (x1, y1),
                (max(0, x2 - bw), max(0, y1 - bh)),
                (max(0, x2 - bw), y1),
                (x1, min(dst_h - bh, y2)),
            ]
            chosen = candidates[0]
            for cx, cy in candidates:
                cx = max(0, min(dst_w - bw, cx))
                cy = max(0, min(dst_h - bh, cy))
                box = (cx, cy, cx + bw, cy + bh)
                overlaps = any(
                    not (box[2] <= p[0] or box[0] >= p[2] or box[3] <= p[1] or box[1] >= p[3])
                    for p in placed_badges
                )
                if not overlaps:
                    chosen = (cx, cy)
                    break

            bx, by = max(0, min(dst_w - bw, chosen[0])), max(0, min(dst_h - bh, chosen[1]))
            placed_badges.append((bx, by, bx + bw, by + bh))
            draw.rectangle([bx, by, bx + bw, by + bh], fill=(*rgb, 230))
            draw.text((bx + 3, by + 1), label, fill=(255, 255, 255, 255), font=tag_font)

    composited = Image.alpha_composite(canvas, overlay).convert("RGB")
    return composited


def encode_image(
    img: Image.Image, fmt: str = "jpeg", quality: int = 82
) -> tuple[bytes, str]:
    buf = io.BytesIO()
    f = fmt.lower()
    if f in ("jpg", "jpeg"):
        img.save(buf, format="JPEG", quality=quality, optimize=True)
        return buf.getvalue(), "jpeg"
    img.save(buf, format="PNG", optimize=True)
    return buf.getvalue(), "png"
