"""Fast screen capture (mss), Set-of-Marks annotation, normalized grid, ROI crop, and pixel diff."""

from __future__ import annotations

import io
import itertools
import math
import operator
from pathlib import Path
import threading

import mss
from PIL import Image, ImageChops, ImageDraw, ImageFont

from . import win32_api
from .models import IconMatch, Rect, UIElement

_mss_tls = threading.local()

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


def _get_thread_mss():
    """Return a persistent thread-local mss screen capturer (avoids ~20ms GDI init per frame)."""
    mss_cls = getattr(mss, "MSS", mss.mss)
    sct = getattr(_mss_tls, "sct", None)
    cached_cls = getattr(_mss_tls, "mss_cls", None)
    if sct is None or cached_cls is not mss_cls:
        if sct is not None:
            try:
                sct.close()
            except Exception:
                pass
        sct = mss_cls()
        _mss_tls.sct = sct
        _mss_tls.mss_cls = mss_cls
    return sct


def _reset_thread_mss() -> None:
    sct = getattr(_mss_tls, "sct", None)
    if sct is not None:
        try:
            sct.close()
        except Exception:
            pass
    _mss_tls.sct = None
    _mss_tls.mss_cls = None


def capture_rect_image(rect: Rect) -> Image.Image:
    """Capture a physical pixel Rect using persistent thread-local mss and return RGB PIL Image."""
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
    try:
        shot = _get_thread_mss().grab(monitor)
        return Image.frombytes("RGB", shot.size, shot.bgra, "raw", "BGRX")
    except Exception:
        # Recreate thread-local DC once in case display geometry or monitor handle changed
        _reset_thread_mss()
        try:
            shot = _get_thread_mss().grab(monitor)
            return Image.frombytes("RGB", shot.size, shot.bgra, "raw", "BGRX")
        except Exception as exc:
            diag = win32_api.get_desktop_diagnostics()
            raise RuntimeError(
                f"Screen capture failed ({exc}). Desktop diagnostics: {diag}"
            ) from exc


def save_image_fast(img: Image.Image, path: str | Path) -> Path:
    """Fast extension-aware image writer (.png compress_level=1, .jpg quality=85, .webp method=0)."""
    out_path = Path(path)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    ext = out_path.suffix.lower()
    if ext in (".jpg", ".jpeg"):
        img.convert("RGB").save(out_path, format="JPEG", quality=85, subsampling=1)
    elif ext == ".webp":
        img.convert("RGB").save(out_path, format="WEBP", quality=80, method=0)
    else:
        img.save(out_path, format="PNG", compress_level=1)
    return out_path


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


def compute_frame_mad(
    img_a: Image.Image | None,
    img_b: Image.Image | None,
    max_side: int = 160,
) -> float:
    """Return normalized mean absolute grayscale difference in 0.0..1.0 using pure Pillow (< 2ms)."""
    if img_a is None or img_b is None:
        return 1.0
    w, h = img_a.size
    if w <= 0 or h <= 0:
        return 0.0
    if max(w, h) > max_side:
        scale = max_side / float(max(w, h))
        size = (max(1, int(round(w * scale))), max(1, int(round(h * scale))))
        a = img_a.convert("L").resize(size, Image.Resampling.BILINEAR)
        b = img_b.convert("L").resize(size, Image.Resampling.BILINEAR)
    else:
        a = img_a.convert("L")
        b = img_b.convert("L")
        if b.size != a.size:
            b = b.resize(a.size, Image.Resampling.BILINEAR)
    diff = ImageChops.difference(a, b)
    hist = diff.histogram()
    total = a.width * a.height
    if total <= 0:
        return 0.0
    weighted = sum(level * count for level, count in enumerate(hist))
    return weighted / (255.0 * total)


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


# ----------------------------------------------------------------------
# Lightweight Multi-Backend Icon Template Matching (cv2 -> numpy -> Pillow)
# ----------------------------------------------------------------------
_HAS_SUMPROD = hasattr(math, "sumprod")


def _dot_bytes(a: memoryview, b: memoryview) -> int:
    if _HAS_SUMPROD:
        return math.sumprod(a, b)
    return sum(x * y for x, y in zip(a, b))


def _next_fast_fft_len(n: int) -> int:
    """Return smallest 2^a * 3^b * 5^c >= n for fast NumPy rfft2."""
    if n <= 8:
        return max(2, n)
    cand = n
    while True:
        m = cand
        for p in (2, 3, 5):
            while m % p == 0:
                m //= p
        if m == 1:
            return cand
        cand += 1


def _to_grayscale(img: Image.Image) -> Image.Image:
    if img.mode == "L":
        return img
    if img.mode in ("RGBA", "LA"):
        # Composite alpha cleanly onto mid-gray to keep transparent borders neutral
        bg = Image.new("RGB", img.size, (128, 128, 128))
        rgba = img.convert("RGBA")
        bg.paste(rgba, mask=rgba.split()[3])
        return bg.convert("L")
    return img.convert("L")


def _build_integral_images(gray_bytes: bytes, w: int, h: int) -> tuple[list[list[int]], list[list[int]]]:
    """Build 2D summed-area tables S (sum) and S2 (sum of squares) in pure Python C-loops."""
    add = operator.add
    acc = itertools.accumulate
    zero_row = [0] * (w + 1)
    S: list[list[int]] = [zero_row]
    S2: list[list[int]] = [zero_row]
    prev_s = zero_row
    prev_s2 = zero_row
    for y in range(h):
        off = y * w
        row = gray_bytes[off : off + w]
        rs = [0, *acc(row)]
        rs2 = [0, *acc(v * v for v in row)]
        cur_s = list(map(add, prev_s, rs))
        cur_s2 = list(map(add, prev_s2, rs2))
        S.append(cur_s)
        S2.append(cur_s2)
        prev_s = cur_s
        prev_s2 = cur_s2
    return S, S2


def _eval_zncc_patch_pillow(
    hay_rows: list[memoryview],
    tmpl_rows: list[memoryview],
    x: int,
    y: int,
    tw: int,
    th: int,
    n_pix: int,
    mean_t: float,
    var_t: float,
    is_flat_tmpl: bool,
) -> float:
    if is_flat_tmpl:
        t_val = int(round(mean_t))
        mad = 0
        for r in range(th):
            hr = hay_rows[y + r][x : x + tw]
            mad += sum(abs(v - t_val) for v in hr)
        return 1.0 - mad / (255.0 * n_pix)

    sum_p = 0
    sum_p2 = 0
    dot = 0
    dot_fn = _dot_bytes
    for r in range(th):
        hr = hay_rows[y + r][x : x + tw]
        sum_p += sum(hr)
        sum_p2 += dot_fn(hr, hr)
        dot += dot_fn(hr, tmpl_rows[r])
    var_p = sum_p2 - (sum_p * sum_p) / n_pix
    if var_p <= 1e-4 * n_pix:
        return 0.0
    num = dot - mean_t * sum_p
    return num / math.sqrt(var_p * var_t)


def _scan_grid_pillow(
    hay_l: Image.Image,
    tmpl_l: Image.Image,
    min_score: float,
    top_k: int,
) -> list[tuple[float, int, int]]:
    hw, hh = hay_l.size
    tw, th = tmpl_l.size
    if tw > hw or th > hh or tw <= 0 or th <= 0:
        return []

    hay_bytes = hay_l.tobytes()
    tmpl_bytes = tmpl_l.tobytes()
    hay_mv = memoryview(hay_bytes)
    tmpl_mv = memoryview(tmpl_bytes)
    hay_rows = [hay_mv[r * hw : (r + 1) * hw] for r in range(hh)]
    tmpl_rows = [tmpl_mv[r * tw : (r + 1) * tw] for r in range(th)]

    n_pix = tw * th
    sum_t = sum(tmpl_bytes)
    mean_t = sum_t / n_pix
    sum_t2 = _dot_bytes(tmpl_mv, tmpl_mv)
    var_t = max(0.0, sum_t2 - (sum_t * sum_t) / n_pix)
    is_flat_tmpl = var_t <= 1e-4 * n_pix

    S, S2 = _build_integral_images(hay_bytes, hw, hh)
    max_x = hw - tw
    max_y = hh - th
    dot_fn = _dot_bytes
    inv_n = 1.0 / n_pix
    flat_var_floor = 1e-4 * n_pix

    hits: list[tuple[float, int, int]] = []
    for y in range(max_y + 1):
        s_top = S[y]
        s_bot = S[y + th]
        s2_top = S2[y]
        s2_bot = S2[y + th]
        row_pairs = tuple(zip(hay_rows[y : y + th], tmpl_rows))
        for x in range(max_x + 1):
            if is_flat_tmpl:
                score = _eval_zncc_patch_pillow(
                    hay_rows, tmpl_rows, x, y, tw, th, n_pix, mean_t, var_t, True
                )
            else:
                x2 = x + tw
                sum_p = s_bot[x2] - s_top[x2] - s_bot[x] + s_top[x]
                sum_p2 = s2_bot[x2] - s2_top[x2] - s2_bot[x] + s2_top[x]
                var_p = sum_p2 - (sum_p * sum_p) * inv_n
                if var_p <= flat_var_floor:
                    continue
                dot = 0
                for h_row, t_row in row_pairs:
                    dot += dot_fn(h_row[x:x2], t_row)
                score = (dot - mean_t * sum_p) / math.sqrt(var_p * var_t)
            if score >= min_score:
                hits.append((score, x, y))

    if not hits:
        return []
    hits.sort(key=lambda item: item[0], reverse=True)
    # Spatial pre-pruning so top_k covers distinct peaks rather than 1 cluster
    pruned: list[tuple[float, int, int]] = []
    min_dist_x = max(2, tw // 2)
    min_dist_y = max(2, th // 2)
    for sc, x, y in hits:
        if any(abs(x - px) < min_dist_x and abs(y - py) < min_dist_y for _, px, py in pruned):
            continue
        pruned.append((sc, x, y))
        if len(pruned) >= top_k:
            break
    return pruned


def _match_scale_pillow(
    hay_l: Image.Image,
    tmpl_l: Image.Image,
    threshold: float,
    max_results: int,
) -> list[tuple[float, int, int]]:
    hw, hh = hay_l.size
    tw, th = tmpl_l.size
    if tw > hw or th > hh:
        return []

    area = hw * hh
    min_t = min(tw, th)
    if area > 400_000 and min_t >= 16:
        ds = 4
    elif area >= 30_000 and min_t >= 20:
        ds = 3
    elif area >= 12_000 and min_t >= 8:
        ds = 2
    else:
        ds = 1

    if ds == 1:
        return _scan_grid_pillow(hay_l, tmpl_l, min_score=threshold, top_k=max_results * 4)

    # Stage 1: Coarse scan on downsampled grayscale image
    c_hay = hay_l.resize((max(1, hw // ds), max(1, hh // ds)), Image.Resampling.BILINEAR)
    c_tmpl = tmpl_l.resize((max(1, tw // ds), max(1, th // ds)), Image.Resampling.BILINEAR)
    coarse_floor = max(0.45, threshold - 0.30)
    coarse_hits = _scan_grid_pillow(c_hay, c_tmpl, min_score=coarse_floor, top_k=max(12, min(24, max_results)))
    if not coarse_hits:
        return []

    # Stage 2: Exact full-resolution refinement around top coarse peaks
    hay_bytes = hay_l.tobytes()
    tmpl_bytes = tmpl_l.tobytes()
    hay_mv = memoryview(hay_bytes)
    tmpl_mv = memoryview(tmpl_bytes)
    hay_rows = [hay_mv[r * hw : (r + 1) * hw] for r in range(hh)]
    tmpl_rows = [tmpl_mv[r * tw : (r + 1) * tw] for r in range(th)]

    n_pix = tw * th
    sum_t = sum(tmpl_bytes)
    mean_t = sum_t / n_pix
    sum_t2 = _dot_bytes(tmpl_mv, tmpl_mv)
    var_t = max(0.0, sum_t2 - (sum_t * sum_t) / n_pix)
    is_flat_tmpl = var_t <= 1e-4 * n_pix

    max_x = hw - tw
    max_y = hh - th
    visited: dict[tuple[int, int], float] = {}
    refined: list[tuple[float, int, int]] = []

    def _eval_cached(fx: int, fy: int) -> float:
        key = (fx, fy)
        val = visited.get(key)
        if val is None:
            val = _eval_zncc_patch_pillow(
                hay_rows, tmpl_rows, fx, fy, tw, th, n_pix, mean_t, var_t, is_flat_tmpl
            )
            visited[key] = val
        return val

    for _cscore, cx, cy in coarse_hits:
        bx, by = cx * ds, cy * ds
        y0 = max(0, by - 2)
        y1 = min(max_y, by + ds + 1)
        x0 = max(0, bx - 2)
        x1 = min(max_x, bx + ds + 1)

        best_local: tuple[float, int, int] = (-1.0, bx, by)
        if ds >= 3:
            # 2-step fine search: stride-2 sweep + 3x3 exact hill-climb around best
            for fy in range(y0, y1 + 1, 2):
                for fx in range(x0, x1 + 1, 2):
                    sc = _eval_cached(fx, fy)
                    if sc > best_local[0]:
                        best_local = (sc, fx, fy)
            px0, py0 = best_local[1], best_local[2]
            for fy in range(max(y0, py0 - 1), min(y1, py0 + 1) + 1):
                for fx in range(max(x0, px0 - 1), min(x1, px0 + 1) + 1):
                    sc = _eval_cached(fx, fy)
                    if sc > best_local[0]:
                        best_local = (sc, fx, fy)
        else:
            for fy in range(y0, y1 + 1):
                for fx in range(x0, x1 + 1):
                    sc = _eval_cached(fx, fy)
                    if sc > best_local[0]:
                        best_local = (sc, fx, fy)

        if best_local[0] >= threshold:
            refined.append(best_local)

    refined.sort(key=lambda item: item[0], reverse=True)
    return refined


def _match_scale_numpy(
    hay_l: Image.Image,
    tmpl_l: Image.Image,
    threshold: float,
    max_results: int,
) -> list[tuple[float, int, int]]:
    import numpy as np

    H = np.asarray(hay_l, dtype=np.float64)
    T = np.asarray(tmpl_l, dtype=np.float64)
    hh, hw = H.shape
    th, tw = T.shape
    if tw > hw or th > hh:
        return []

    n_pix = float(tw * th)
    t_mean = float(T.mean())
    T0 = T - t_mean
    var_t = float(np.sum(T0 * T0))

    if var_t <= 1e-4 * n_pix:
        # Solid-color template fallback: normalized MAD similarity
        abs_diff = np.abs(H - t_mean)
        ps_d = np.pad(abs_diff, ((1, 0), (1, 0))).cumsum(axis=0).cumsum(axis=1)
        mad = (ps_d[th:, tw:] - ps_d[:-th, tw:] - ps_d[th:, :-tw] + ps_d[:-th, :-tw]) / (255.0 * n_pix)
        scores = 1.0 - mad
    else:
        fh = _next_fast_fft_len(hh)
        fw = _next_fast_fft_len(hw)
        H_pad = np.zeros((fh, fw), dtype=np.float64)
        T_pad = np.zeros((fh, fw), dtype=np.float64)
        H_pad[:hh, :hw] = H
        T_pad[:th, :tw] = T0[::-1, ::-1]
        corr_full = np.fft.irfft2(np.fft.rfft2(H_pad) * np.fft.rfft2(T_pad), s=(fh, fw))
        dot = corr_full[th - 1 : hh, tw - 1 : hw]

        ps = np.pad(H, ((1, 0), (1, 0))).cumsum(axis=0).cumsum(axis=1)
        ps2 = np.pad(H * H, ((1, 0), (1, 0))).cumsum(axis=0).cumsum(axis=1)
        sum_p = ps[th:, tw:] - ps[:-th, tw:] - ps[th:, :-tw] + ps[:-th, :-tw]
        sum_p2 = ps2[th:, tw:] - ps2[:-th, tw:] - ps2[th:, :-tw] + ps2[:-th, :-tw]
        var_p = np.maximum(0.0, sum_p2 - (sum_p * sum_p) / n_pix)
        denom = np.sqrt(var_p * var_t)
        scores = np.where(var_p > 1e-4 * n_pix, dot / np.where(denom > 0.0, denom, 1.0), 0.0)

    ys, xs = np.where(scores >= threshold)
    if len(ys) == 0:
        return []
    vals = scores[ys, xs]
    cap = max(64, max_results * 12)
    if len(vals) > cap:
        top_idx = np.argpartition(vals, -cap)[-cap:]
        ys, xs, vals = ys[top_idx], xs[top_idx], vals[top_idx]
    order = np.argsort(-vals)
    return [(float(vals[i]), int(xs[i]), int(ys[i])) for i in order]


def _match_scale_cv2(
    hay_l: Image.Image,
    tmpl_l: Image.Image,
    threshold: float,
    max_results: int,
) -> list[tuple[float, int, int]]:
    import cv2
    import numpy as np

    H = np.asarray(hay_l, dtype=np.uint8)
    T = np.asarray(tmpl_l, dtype=np.uint8)
    hh, hw = H.shape
    th, tw = T.shape
    if tw > hw or th > hh:
        return []
    if float(np.var(T)) <= 1e-4:
        return _match_scale_numpy(hay_l, tmpl_l, threshold=threshold, max_results=max_results)

    res = cv2.matchTemplate(H, T, cv2.TM_CCOEFF_NORMED)
    ys, xs = np.where(res >= threshold)
    if len(ys) == 0:
        return []
    vals = res[ys, xs]
    cap = max(64, max_results * 12)
    if len(vals) > cap:
        top_idx = np.argpartition(vals, -cap)[-cap:]
        ys, xs, vals = ys[top_idx], xs[top_idx], vals[top_idx]
    order = np.argsort(-vals)
    return [(float(vals[i]), int(xs[i]), int(ys[i])) for i in order]


def _resolve_template_backend(backend: str = "auto") -> str:
    req = (backend or "auto").lower().strip()
    if req in ("pillow", "pil"):
        return "pillow"
    if req == "numpy":
        import numpy  # noqa: F401
        return "numpy"
    if req == "cv2":
        import cv2  # noqa: F401
        import numpy  # noqa: F401
        return "cv2"
    if req != "auto":
        raise ValueError(f"Unknown template matching backend {backend!r} (expected auto|cv2|numpy|pillow).")
    try:
        import cv2  # noqa: F401
        import numpy  # noqa: F401
        return "cv2"
    except Exception:
        pass
    try:
        import numpy  # noqa: F401
        return "numpy"
    except Exception:
        return "pillow"


def _box_iou(a: Rect, b: Rect) -> float:
    ix1 = max(a.left, b.left)
    iy1 = max(a.top, b.top)
    ix2 = min(a.right, b.right)
    iy2 = min(a.bottom, b.bottom)
    if ix2 <= ix1 or iy2 <= iy1:
        return 0.0
    inter = (ix2 - ix1) * (iy2 - iy1)
    union = a.area + b.area - inter
    return inter / float(union) if union > 0 else 0.0


def match_template(
    haystack_img: Image.Image,
    template_img: Image.Image,
    capture_rect: Rect,
    base_rect: Rect | None = None,
    threshold: float = 0.88,
    scales: tuple[float, ...] | list[float] = (1.0,),
    template_path: str = "",
    max_results: int = 20,
    backend: str = "auto",
) -> list[IconMatch]:
    """Find icon template matches using ZNCC across cv2 -> numpy -> pure Pillow with NMS."""
    chosen_backend = _resolve_template_backend(backend)
    hay_l = _to_grayscale(haystack_img)
    tmpl_orig = _to_grayscale(template_img)
    hw, hh = hay_l.size
    orig_tw, orig_th = tmpl_orig.size
    if hw <= 0 or hh <= 0 or orig_tw <= 0 or orig_th <= 0:
        return []

    matcher = {
        "cv2": _match_scale_cv2,
        "numpy": _match_scale_numpy,
        "pillow": _match_scale_pillow,
    }[chosen_backend]

    raw_candidates: list[tuple[float, Rect, float]] = []
    scale_list = [float(s) for s in (scales or (1.0,)) if float(s) > 0.0]
    if not scale_list:
        scale_list = [1.0]

    for sc in scale_list:
        tw = max(1, int(round(orig_tw * sc)))
        th = max(1, int(round(orig_th * sc)))
        if tw < 4 or th < 4 or tw > hw or th > hh:
            continue
        tmpl_s = (
            tmpl_orig
            if (tw == orig_tw and th == orig_th)
            else tmpl_orig.resize((tw, th), Image.Resampling.LANCZOS)
        )
        hits = matcher(hay_l, tmpl_s, threshold=float(threshold), max_results=max_results)
        for score, x, y in hits:
            rect = Rect(
                capture_rect.left + x,
                capture_rect.top + y,
                capture_rect.left + x + tw,
                capture_rect.top + y + th,
            )
            raw_candidates.append((min(1.0, float(score)), rect, sc))

    if not raw_candidates:
        return []

    # Non-Maximum Suppression across all scales
    raw_candidates.sort(key=lambda item: item[0], reverse=True)
    kept: list[tuple[float, Rect, float]] = []
    for score, rect, sc in raw_candidates:
        cx, cy = rect.center
        suppressed = False
        for _, krect, _ in kept:
            if _box_iou(rect, krect) > 0.35:
                suppressed = True
                break
            kcx, kcy = krect.center
            if abs(cx - kcx) < max(rect.width, krect.width) * 0.5 and abs(cy - kcy) < max(rect.height, krect.height) * 0.5:
                suppressed = True
                break
        if not suppressed:
            kept.append((score, rect, sc))
            if len(kept) >= max_results:
                break

    ref_base = base_rect or capture_rect
    matches: list[IconMatch] = []
    for score, rect, sc in kept:
        cx, cy = rect.center
        matches.append(
            IconMatch(
                score=round(score, 4),
                rect=rect,
                norm_center=capture_rect.point_to_normalized(cx, cy),
                screen_center=(cx, cy),
                window_norm_center=ref_base.point_to_normalized(cx, cy),
                scale=sc,
                template_path=template_path,
            )
        )
    return matches
