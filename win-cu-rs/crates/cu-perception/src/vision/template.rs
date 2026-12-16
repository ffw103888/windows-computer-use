//! Rayon-accelerated multi-scale ZNCC icon template matching with 2D integral tables,
//! coarse-to-fine pyramid pruning, and IoU NMS.

use std::collections::HashMap;

use image::{imageops, RgbaImage};
use rayon::prelude::*;

use cu_core::capture::RawFrame;
use cu_core::geometry::Rect;

use crate::types::IconMatch;

fn frame_to_luma(frame: &RawFrame) -> (Vec<f32>, usize, usize) {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let mut out = vec![0.0f32; w * h];
    for y in 0..h {
        let row_off = y * (frame.stride as usize);
        for x in 0..w {
            let off = row_off + x * 4;
            if off + 2 < frame.data.len() {
                let b = frame.data[off] as f32;
                let g = frame.data[off + 1] as f32;
                let r = frame.data[off + 2] as f32;
                out[y * w + x] = 0.299 * r + 0.587 * g + 0.114 * b;
            }
        }
    }
    (out, w, h)
}

fn rgba_to_luma(img: &RgbaImage) -> (Vec<f32>, usize, usize) {
    let w = img.width() as usize;
    let h = img.height() as usize;
    let mut out = vec![0.0f32; w * h];
    for (x, y, px) in img.enumerate_pixels() {
        out[(y as usize) * w + (x as usize)] =
            0.299 * (px[0] as f32) + 0.587 * (px[1] as f32) + 0.114 * (px[2] as f32);
    }
    (out, w, h)
}

/// Build `(h + 1) x (w + 1)` 2D summed-area tables in `f64` for luma (`s`) and squared luma (`s2`).
/// Using `f64` avoids catastrophic cancellation in `sum_p2 - (sum_p * sum_p) / n` on 1080p/4K frames.
fn build_integral_tables(gray: &[f32], w: usize, h: usize) -> (Vec<f64>, Vec<f64>) {
    let iw = w + 1;
    let mut s = vec![0.0f64; (h + 1) * iw];
    let mut s2 = vec![0.0f64; (h + 1) * iw];

    for y in 0..h {
        let mut row_s = 0.0f64;
        let mut row_s2 = 0.0f64;
        let src_row = y * w;
        let prev_row = y * iw;
        let curr_row = (y + 1) * iw;
        for x in 0..w {
            let v = gray[src_row + x] as f64;
            row_s += v;
            row_s2 += v * v;
            s[curr_row + x + 1] = s[prev_row + x + 1] + row_s;
            s2[curr_row + x + 1] = s2[prev_row + x + 1] + row_s2;
        }
    }

    (s, s2)
}

/// Select coarse pyramid downsample factor matching `src/win_cu/vision.py` thresholds.
fn select_downsample_factor(hw: usize, hh: usize, tw: usize, th: usize) -> usize {
    let area = hw.saturating_mul(hh);
    let min_t = tw.min(th);
    if area > 400_000 && min_t >= 16 {
        4
    } else if area >= 30_000 && min_t >= 20 {
        3
    } else if area >= 12_000 && min_t >= 8 {
        2
    } else {
        1
    }
}

struct AxisTaps {
    left: usize,
    weights: Vec<f32>,
}

fn build_triangle_taps(src_len: usize, dst_len: usize) -> Vec<AxisTaps> {
    let scale = src_len as f32 / dst_len as f32;
    let radius = scale.max(1.0);
    let max_idx = src_len.saturating_sub(1);
    let mut taps = Vec::with_capacity(dst_len);

    for d in 0..dst_len {
        let center = (d as f32 + 0.5) * scale - 0.5;
        let left = (center - radius).floor().max(0.0) as usize;
        let right = (center + radius).ceil().min(max_idx as f32) as usize;
        let mut weights = Vec::with_capacity(right - left + 1);
        let mut wsum = 0.0f32;
        for s in left..=right {
            let w = (1.0 - (s as f32 - center).abs() / radius).max(0.0);
            weights.push(w);
            wsum += w;
        }
        if wsum > 0.0 {
            let inv = 1.0 / wsum;
            for w in &mut weights {
                *w *= inv;
            }
            taps.push(AxisTaps { left, weights });
        } else {
            let nearest = center.round().clamp(0.0, max_idx as f32) as usize;
            taps.push(AxisTaps {
                left: nearest,
                weights: vec![1.0],
            });
        }
    }

    taps
}

/// Downsample a luma buffer using separable bilinear (triangle) filtering.
fn downsample_luma_bilinear(src: &[f32], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<f32> {
    if dw == sw && dh == sh {
        return src.to_vec();
    }
    let x_taps = build_triangle_taps(sw, dw);
    let y_taps = build_triangle_taps(sh, dh);

    // Horizontal pass: sh x sw -> sh x dw
    let mut tmp = vec![0.0f32; sh * dw];
    for y in 0..sh {
        let src_row = &src[y * sw..(y + 1) * sw];
        let dst_row = &mut tmp[y * dw..(y + 1) * dw];
        for (dx, tap) in x_taps.iter().enumerate() {
            let mut acc = 0.0f32;
            let slice = &src_row[tap.left..tap.left + tap.weights.len()];
            for (&v, &w) in slice.iter().zip(tap.weights.iter()) {
                acc += v * w;
            }
            dst_row[dx] = acc;
        }
    }

    // Vertical pass: sh x dw -> dh x dw
    let mut out = vec![0.0f32; dh * dw];
    for (dy, tap) in y_taps.iter().enumerate() {
        let dst_row = &mut out[dy * dw..(dy + 1) * dw];
        for (k, &w) in tap.weights.iter().enumerate() {
            if w == 0.0 {
                continue;
            }
            let src_row = &tmp[(tap.left + k) * dw..(tap.left + k + 1) * dw];
            for (dst, &v) in dst_row.iter_mut().zip(src_row.iter()) {
                *dst += v * w;
            }
        }
    }

    out
}

/// Compute zero-mean template and variance (`f64`). Returns `None` if the template is flat.
fn prepare_template(tmpl: &[f32]) -> Option<(Vec<f32>, f64)> {
    let n = tmpl.len() as f64;
    if n <= 0.0 {
        return None;
    }
    let mean_t = (tmpl.iter().map(|&v| v as f64).sum::<f64>() / n) as f32;
    let t_zero: Vec<f32> = tmpl.iter().map(|&v| v - mean_t).collect();
    let var_t: f64 = t_zero.iter().map(|&v| (v as f64) * (v as f64)).sum();
    if var_t <= 1e-4 * n {
        None
    } else {
        Some((t_zero, var_t))
    }
}

/// Scan a luma grid with Rayon using `f64` 2D integral tables for O(1) flat-patch rejection.
/// When `top_k` is `Some(k)`, applies spatial pre-pruning to keep at most `k` distinct peaks.
#[allow(clippy::too_many_arguments)]
fn scan_grid(
    hay: &[f32],
    hw: usize,
    hh: usize,
    s: &[f64],
    s2: &[f64],
    t_zero: &[f32],
    var_t: f64,
    tw: usize,
    th: usize,
    min_score: f32,
    top_k: Option<usize>,
) -> Vec<(f32, usize, usize)> {
    if tw > hw || th > hh || tw == 0 || th == 0 {
        return Vec::new();
    }

    let n = (tw * th) as f64;
    let inv_n = 1.0 / n;
    let flat_var_floor = 1e-4 * n;
    let iw = hw + 1;
    let max_y = hh - th;
    let max_x = hw - tw;

    let mut hits: Vec<(f32, usize, usize)> = (0..=max_y)
        .into_par_iter()
        .flat_map_iter(|y| {
            let mut row_hits = Vec::new();
            let s_top = y * iw;
            let s_bot = (y + th) * iw;
            for x in 0..=max_x {
                let x2 = x + tw;
                let sum_p = s[s_bot + x2] - s[s_top + x2] - s[s_bot + x] + s[s_top + x];
                let sum_p2 = s2[s_bot + x2] - s2[s_top + x2] - s2[s_bot + x] + s2[s_top + x];
                let var_p = (sum_p2 - (sum_p * sum_p) * inv_n).max(0.0);
                if var_p <= flat_var_floor {
                    continue;
                }
                let mut dot = 0.0f32;
                for ty in 0..th {
                    let h_row = &hay[(y + ty) * hw + x..(y + ty) * hw + x + tw];
                    let t_row = &t_zero[ty * tw..(ty + 1) * tw];
                    for tx in 0..tw {
                        dot += h_row[tx] * t_row[tx];
                    }
                }
                let score = (dot as f64 / (var_p * var_t).sqrt()) as f32;
                if score >= min_score {
                    row_hits.push((score.min(1.0), x, y));
                }
            }
            row_hits
        })
        .collect();

    if let Some(k) = top_k {
        if hits.is_empty() || k == 0 {
            return Vec::new();
        }
        hits.sort_by(|a, b| b.0.total_cmp(&a.0));
        let min_dist_x = (tw / 2).max(2);
        let min_dist_y = (th / 2).max(2);
        let mut pruned: Vec<(f32, usize, usize)> = Vec::with_capacity(k.min(hits.len()));
        for (sc, x, y) in hits {
            if pruned
                .iter()
                .any(|&(_, px, py)| x.abs_diff(px) < min_dist_x && y.abs_diff(py) < min_dist_y)
            {
                continue;
            }
            pruned.push((sc, x, y));
            if pruned.len() >= k {
                break;
            }
        }
        pruned
    } else {
        hits
    }
}

/// Evaluate exact ZNCC at full resolution for a single candidate `(x, y)`.
fn eval_zncc_patch(
    hay: &[f32],
    hw: usize,
    t_zero: &[f32],
    var_t: f64,
    tw: usize,
    th: usize,
    x: usize,
    y: usize,
) -> f32 {
    let n = (tw * th) as f64;
    let mut sum_p = 0.0f64;
    let mut sum_p2 = 0.0f64;
    let mut dot = 0.0f32;
    for ty in 0..th {
        let h_row = &hay[(y + ty) * hw + x..(y + ty) * hw + x + tw];
        let t_row = &t_zero[ty * tw..(ty + 1) * tw];
        for tx in 0..tw {
            let p = h_row[tx];
            let pf = p as f64;
            sum_p += pf;
            sum_p2 += pf * pf;
            dot += p * t_row[tx];
        }
    }
    let var_p = (sum_p2 - (sum_p * sum_p) / n).max(0.0);
    if var_p <= 1e-4 * n {
        0.0
    } else {
        (dot as f64 / (var_p * var_t).sqrt()) as f32
    }
}

/// Refine coarse peaks at full resolution over `[cx * ds - 2 ..= cx * ds + ds + 1]`
/// with exact ZNCC and a visited-coordinate cache.
#[allow(clippy::too_many_arguments)]
fn refine_coarse_peaks(
    hay: &[f32],
    hw: usize,
    hh: usize,
    t_zero: &[f32],
    var_t: f64,
    tw: usize,
    th: usize,
    ds: usize,
    coarse_hits: &[(f32, usize, usize)],
    threshold: f32,
) -> Vec<(f32, usize, usize)> {
    let max_x = hw - tw;
    let max_y = hh - th;
    let mut visited: HashMap<(usize, usize), f32> = HashMap::new();
    let mut refined: Vec<(f32, usize, usize)> = Vec::new();

    for &(_, cx, cy) in coarse_hits {
        let bx = cx * ds;
        let by = cy * ds;
        let x0 = bx.saturating_sub(2).min(max_x);
        let x1 = (bx + ds + 1).min(max_x);
        let y0 = by.saturating_sub(2).min(max_y);
        let y1 = (by + ds + 1).min(max_y);

        let mut best_score = f32::NEG_INFINITY;
        let mut best_x = x0;
        let mut best_y = y0;

        for fy in y0..=y1 {
            for fx in x0..=x1 {
                let score = *visited
                    .entry((fx, fy))
                    .or_insert_with(|| eval_zncc_patch(hay, hw, t_zero, var_t, tw, th, fx, fy));
                if score > best_score {
                    best_score = score;
                    best_x = fx;
                    best_y = fy;
                }
            }
        }

        if best_score >= threshold {
            refined.push((best_score.min(1.0), best_x, best_y));
        }
    }

    refined
}

fn box_iou(a: Rect, b: Rect) -> f32 {
    let ix1 = a.left.max(b.left);
    let iy1 = a.top.max(b.top);
    let ix2 = a.right.min(b.right);
    let iy2 = a.bottom.min(b.bottom);
    if ix2 <= ix1 || iy2 <= iy1 {
        return 0.0;
    }
    let inter = (ix2 - ix1) as f64 * (iy2 - iy1) as f64;
    let union = (a.area() + b.area()) as f64 - inter;
    if union <= 0.0 {
        0.0
    } else {
        (inter / union) as f32
    }
}

/// Find icon matches in `haystack` using multi-threaded ZNCC + Non-Maximum Suppression.
pub fn match_template(
    haystack: &RawFrame,
    template: &RgbaImage,
    threshold: f32,
    scales: &[f32],
    max_results: usize,
) -> Vec<IconMatch> {
    let (hay, hw, hh) = frame_to_luma(haystack);
    if hw == 0 || hh == 0 || template.width() < 4 || template.height() < 4 {
        return Vec::new();
    }

    let scale_list: Vec<f32> = if scales.is_empty() {
        vec![1.0]
    } else {
        scales.iter().copied().filter(|&s| s > 0.0).collect()
    };

    let mut raw_candidates: Vec<(f32, Rect, f32)> = Vec::new();
    let mut full_integral: Option<(Vec<f64>, Vec<f64>)> = None;
    let mut coarse_cache: HashMap<usize, (Vec<f32>, usize, usize, Vec<f64>, Vec<f64>)> =
        HashMap::new();

    for sc in scale_list {
        let tw = ((template.width() as f32 * sc).round() as usize).max(1);
        let th = ((template.height() as f32 * sc).round() as usize).max(1);
        if tw < 4 || th < 4 || tw > hw || th > hh {
            continue;
        }
        let scaled = if (tw as u32) == template.width() && (th as u32) == template.height() {
            template.clone()
        } else {
            imageops::resize(
                template,
                tw as u32,
                th as u32,
                imageops::FilterType::Lanczos3,
            )
        };
        let (tmpl, _, _) = rgba_to_luma(&scaled);
        let Some((t_zero, var_t)) = prepare_template(&tmpl) else {
            continue;
        };

        let ds = select_downsample_factor(hw, hh, tw, th);
        let hits = if ds > 1 {
            let c_tw = (tw / ds).max(1);
            let c_th = (th / ds).max(1);
            let c_tmpl = downsample_luma_bilinear(&tmpl, tw, th, c_tw, c_th);

            if let Some((c_t_zero, c_var_t)) = prepare_template(&c_tmpl) {
                let (c_hay, c_hw, c_hh, c_s, c_s2) = coarse_cache.entry(ds).or_insert_with(|| {
                    let c_hw = (hw / ds).max(1);
                    let c_hh = (hh / ds).max(1);
                    let c_hay = downsample_luma_bilinear(&hay, hw, hh, c_hw, c_hh);
                    let (c_s, c_s2) = build_integral_tables(&c_hay, c_hw, c_hh);
                    (c_hay, c_hw, c_hh, c_s, c_s2)
                });

                let coarse_floor = (threshold - 0.30).max(0.45);
                let coarse_top_k = max_results.saturating_mul(2).max(24);
                let coarse_hits = scan_grid(
                    c_hay,
                    *c_hw,
                    *c_hh,
                    c_s,
                    c_s2,
                    &c_t_zero,
                    c_var_t,
                    c_tw,
                    c_th,
                    coarse_floor,
                    Some(coarse_top_k),
                );
                refine_coarse_peaks(
                    &hay,
                    hw,
                    hh,
                    &t_zero,
                    var_t,
                    tw,
                    th,
                    ds,
                    &coarse_hits,
                    threshold,
                )
            } else {
                // High-frequency template became flat when downsampled; fall back to full-res integral scan.
                let (s, s2) =
                    full_integral.get_or_insert_with(|| build_integral_tables(&hay, hw, hh));
                scan_grid(&hay, hw, hh, s, s2, &t_zero, var_t, tw, th, threshold, None)
            }
        } else {
            let (s, s2) = full_integral.get_or_insert_with(|| build_integral_tables(&hay, hw, hh));
            scan_grid(&hay, hw, hh, s, s2, &t_zero, var_t, tw, th, threshold, None)
        };

        for (score, x, y) in hits {
            let rect = Rect::new(
                haystack.region.left + x as i32,
                haystack.region.top + y as i32,
                haystack.region.left + (x + tw) as i32,
                haystack.region.top + (y + th) as i32,
            );
            raw_candidates.push((score, rect, sc));
        }
    }

    raw_candidates.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut kept: Vec<IconMatch> = Vec::new();
    for (score, rect, scale) in raw_candidates {
        let c = rect.center();
        let suppressed = kept.iter().any(|k| {
            let kc = k.screen_center;
            box_iou(rect, k.rect) > 0.35
                || ((c.x - kc.x).abs() * 2 < rect.width().max(k.rect.width())
                    && (c.y - kc.y).abs() * 2 < rect.height().max(k.rect.height()))
        });
        if !suppressed {
            kept.push(IconMatch {
                rect,
                screen_center: c,
                score,
                scale,
            });
            if kept.len() >= max_results {
                break;
            }
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn make_icon(size: u32) -> RgbaImage {
        let mut tmpl = RgbaImage::from_pixel(size, size, Rgba([30, 30, 30, 255]));
        for y in 0..size {
            for x in 0..size {
                if x == y || x + y == size - 1 || x == 0 || y == 0 || x == size - 1 || y == size - 1
                {
                    tmpl.put_pixel(x, y, Rgba([235, 235, 235, 255]));
                } else if x > size / 4 && x < (3 * size) / 4 && y > size / 4 && y < (3 * size) / 4 {
                    let v = (((x * 13 + y * 29) % 180) + 50) as u8;
                    tmpl.put_pixel(x, y, Rgba([v, 220u8.saturating_sub(v / 2), 90, 255]));
                }
            }
        }
        tmpl
    }

    fn stamp_rgba(frame: &mut [u8], fw: u32, img: &RgbaImage, ox: u32, oy: u32) {
        for ty in 0..img.height() {
            for tx in 0..img.width() {
                let p = img.get_pixel(tx, ty);
                let off = (((oy + ty) * fw + (ox + tx)) * 4) as usize;
                frame[off] = p[2]; // B
                frame[off + 1] = p[1]; // G
                frame[off + 2] = p[0]; // R
                frame[off + 3] = 255;
            }
        }
    }

    fn brute_force_zncc(
        haystack: &RawFrame,
        template: &RgbaImage,
        threshold: f32,
        scales: &[f32],
        max_results: usize,
    ) -> Vec<IconMatch> {
        let (hay, hw, hh) = frame_to_luma(haystack);
        let mut raw_candidates: Vec<(f32, Rect, f32)> = Vec::new();
        for &sc in scales {
            let tw = ((template.width() as f32 * sc).round() as usize).max(1);
            let th = ((template.height() as f32 * sc).round() as usize).max(1);
            if tw < 4 || th < 4 || tw > hw || th > hh {
                continue;
            }
            let scaled = if (tw as u32) == template.width() && (th as u32) == template.height() {
                template.clone()
            } else {
                imageops::resize(
                    template,
                    tw as u32,
                    th as u32,
                    imageops::FilterType::Lanczos3,
                )
            };
            let (tmpl, _, _) = rgba_to_luma(&scaled);
            let n = (tw * th) as f32;
            let mean_t = tmpl.iter().sum::<f32>() / n;
            let t_zero: Vec<f32> = tmpl.iter().map(|&v| v - mean_t).collect();
            let var_t: f32 = t_zero.iter().map(|&v| v * v).sum();
            if var_t <= 1e-4 * n {
                continue;
            }
            for y in 0..=(hh - th) {
                for x in 0..=(hw - tw) {
                    let mut sum_p = 0.0f32;
                    let mut sum_p2 = 0.0f32;
                    let mut dot = 0.0f32;
                    for ty in 0..th {
                        let h_row = &hay[(y + ty) * hw + x..(y + ty) * hw + x + tw];
                        let t_row = &t_zero[ty * tw..(ty + 1) * tw];
                        for tx in 0..tw {
                            let p = h_row[tx];
                            sum_p += p;
                            sum_p2 += p * p;
                            dot += p * t_row[tx];
                        }
                    }
                    let var_p = (sum_p2 - (sum_p * sum_p) / n).max(0.0);
                    if var_p > 1e-4 * n {
                        let score = dot / (var_p * var_t).sqrt();
                        if score >= threshold {
                            let rect = Rect::new(
                                haystack.region.left + x as i32,
                                haystack.region.top + y as i32,
                                haystack.region.left + (x + tw) as i32,
                                haystack.region.top + (y + th) as i32,
                            );
                            raw_candidates.push((score.min(1.0), rect, sc));
                        }
                    }
                }
            }
        }
        raw_candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut kept: Vec<IconMatch> = Vec::new();
        for (score, rect, scale) in raw_candidates {
            let c = rect.center();
            let suppressed = kept.iter().any(|k| {
                let kc = k.screen_center;
                box_iou(rect, k.rect) > 0.35
                    || ((c.x - kc.x).abs() * 2 < rect.width().max(k.rect.width())
                        && (c.y - kc.y).abs() * 2 < rect.height().max(k.rect.height()))
            });
            if !suppressed {
                kept.push(IconMatch {
                    rect,
                    screen_center: c,
                    score,
                    scale,
                });
                if kept.len() >= max_results {
                    break;
                }
            }
        }
        kept
    }

    #[test]
    fn zncc_finds_two_icons_with_nms() {
        let w = 80u32;
        let h = 50u32;
        let mut data = vec![30u8; (w * h * 4) as usize];

        // Build a 10x10 high-contrast diagonal template
        let mut tmpl = RgbaImage::from_pixel(10, 10, Rgba([30, 30, 30, 255]));
        for i in 0..10 {
            tmpl.put_pixel(i, i, Rgba([240, 240, 240, 255]));
            tmpl.put_pixel(i, 9 - i, Rgba([200, 100, 50, 255]));
        }

        // Stamp template at (12, 10) and (52, 28)
        for &(ox, oy) in &[(12u32, 10u32), (52u32, 28u32)] {
            for ty in 0..10 {
                for tx in 0..10 {
                    let p = tmpl.get_pixel(tx, ty);
                    let off = (((oy + ty) * w + (ox + tx)) * 4) as usize;
                    data[off] = p[2]; // B
                    data[off + 1] = p[1]; // G
                    data[off + 2] = p[0]; // R
                    data[off + 3] = 255;
                }
            }
        }

        let hay = RawFrame {
            width: w,
            height: h,
            stride: w * 4,
            data,
            region: Rect::new(100, 200, 100 + w as i32, 200 + h as i32),
        };

        let matches = match_template(&hay, &tmpl, 0.95, &[1.0], 10);
        assert_eq!(matches.len(), 2);
        let rects: Vec<(i32, i32)> = matches.iter().map(|m| (m.rect.left, m.rect.top)).collect();
        assert!(rects.contains(&(112, 210)));
        assert!(rects.contains(&(152, 228)));
    }

    #[test]
    fn zncc_1080p_32x32_pyramid() {
        let w = 1920u32;
        let h = 1080u32;
        let mut data = vec![40u8; (w * h * 4) as usize];
        let tmpl = make_icon(32);

        let positions = [(123u32, 456u32), (1401u32, 777u32), (900u32, 500u32)];
        for &(ox, oy) in &positions {
            stamp_rgba(&mut data, w, &tmpl, ox, oy);
        }

        let hay = RawFrame {
            width: w,
            height: h,
            stride: w * 4,
            data,
            region: Rect::new(10, 20, 10 + w as i32, 20 + h as i32),
        };

        let matches = match_template(&hay, &tmpl, 0.95, &[1.0], 10);
        assert_eq!(matches.len(), 3);
        let coords: Vec<(i32, i32)> = matches.iter().map(|m| (m.rect.left, m.rect.top)).collect();
        for &(ox, oy) in &positions {
            assert!(
                coords.contains(&(10 + ox as i32, 20 + oy as i32)),
                "missing icon at ({}, {}), got {:?}",
                ox,
                oy,
                coords
            );
        }
        for m in &matches {
            assert!(m.score > 0.999 && m.score <= 1.0);
        }
    }

    #[test]
    fn zncc_multi_scale_matches() {
        let w = 640u32;
        let h = 400u32;
        let mut data = vec![50u8; (w * h * 4) as usize];
        let tmpl = make_icon(24);
        let scaled_up = imageops::resize(&tmpl, 30, 30, imageops::FilterType::Lanczos3);

        stamp_rgba(&mut data, w, &tmpl, 80, 60);
        stamp_rgba(&mut data, w, &scaled_up, 420, 220);

        let hay = RawFrame {
            width: w,
            height: h,
            stride: w * 4,
            data,
            region: Rect::new(0, 0, w as i32, h as i32),
        };

        let matches = match_template(&hay, &tmpl, 0.90, &[1.0, 1.25], 10);
        assert_eq!(matches.len(), 2);
        let found_1x = matches
            .iter()
            .any(|m| m.rect.left == 80 && m.rect.top == 60 && (m.scale - 1.0).abs() < 1e-4);
        let found_125x = matches
            .iter()
            .any(|m| m.rect.left == 420 && m.rect.top == 220 && (m.scale - 1.25).abs() < 1e-4);
        assert!(found_1x, "expected 1.0x match, got {:?}", matches);
        assert!(found_125x, "expected 1.25x match, got {:?}", matches);
    }

    #[test]
    fn zncc_flat_regions_skipped() {
        let w = 800u32;
        let h = 600u32;
        let data = vec![128u8; (w * h * 4) as usize];
        let tmpl = make_icon(24);

        let hay = RawFrame {
            width: w,
            height: h,
            stride: w * 4,
            data,
            region: Rect::new(0, 0, w as i32, h as i32),
        };

        let matches = match_template(&hay, &tmpl, 0.5, &[1.0], 10);
        assert!(matches.is_empty());
    }

    #[test]
    fn zncc_border_icons() {
        // Non-multiple-of-4 dimensions to stress refinement clamping at edges
        let w = 903u32;
        let h = 507u32;
        let mut data = vec![35u8; (w * h * 4) as usize];
        let tmpl = make_icon(24);

        let positions = [(0u32, 0u32), (w - 24, 0), (0, h - 24), (w - 24, h - 24)];
        for &(ox, oy) in &positions {
            stamp_rgba(&mut data, w, &tmpl, ox, oy);
        }

        let hay = RawFrame {
            width: w,
            height: h,
            stride: w * 4,
            data,
            region: Rect::new(0, 0, w as i32, h as i32),
        };

        let matches = match_template(&hay, &tmpl, 0.95, &[1.0], 10);
        assert_eq!(matches.len(), 4);
        let coords: Vec<(i32, i32)> = matches.iter().map(|m| (m.rect.left, m.rect.top)).collect();
        for &(ox, oy) in &positions {
            assert!(
                coords.contains(&(ox as i32, oy as i32)),
                "missing border icon at ({}, {}), got {:?}",
                ox,
                oy,
                coords
            );
        }
    }

    #[test]
    fn zncc_exact_parity_with_brute_force() {
        // Test both ds=1 (small frame) and ds=2/3 (larger frame with textured background)
        for &(w, h, icon_sz) in &[(100u32, 80u32, 12u32), (240u32, 180u32, 20u32)] {
            let mut data = vec![0u8; (w * h * 4) as usize];
            for y in 0..h {
                for x in 0..w {
                    let off = ((y * w + x) * 4) as usize;
                    let v = ((x * 7 + y * 11) % 70 + 20) as u8;
                    data[off] = v;
                    data[off + 1] = v.wrapping_add(15);
                    data[off + 2] = v.wrapping_add(30);
                    data[off + 3] = 255;
                }
            }
            let tmpl = make_icon(icon_sz);
            stamp_rgba(&mut data, w, &tmpl, 17, 23);
            stamp_rgba(&mut data, w, &tmpl, w - icon_sz - 11, h - icon_sz - 9);

            let hay = RawFrame {
                width: w,
                height: h,
                stride: w * 4,
                data,
                region: Rect::new(50, 75, 50 + w as i32, 75 + h as i32),
            };

            let fast = match_template(&hay, &tmpl, 0.90, &[1.0], 10);
            let brute = brute_force_zncc(&hay, &tmpl, 0.90, &[1.0], 10);
            assert_eq!(fast.len(), brute.len(), "mismatch for {}x{}", w, h);
            for (f, b) in fast.iter().zip(brute.iter()) {
                assert_eq!(f.rect, b.rect);
                assert_eq!(f.screen_center, b.screen_center);
                assert!(
                    (f.score - b.score).abs() < 1e-4,
                    "score diff: fast={} brute={}",
                    f.score,
                    b.score
                );
            }
        }
    }

    #[test]
    fn zncc_scales_coarse_budget_above_24() {
        let w = 960u32;
        let h = 540u32;
        let mut data = vec![25u8; (w * h * 4) as usize];
        let tmpl = make_icon(24);

        let mut expected = Vec::new();
        for row in 0..5u32 {
            for col in 0..6u32 {
                let ox = 30 + col * 150;
                let oy = 30 + row * 100;
                stamp_rgba(&mut data, w, &tmpl, ox, oy);
                expected.push((ox as i32, oy as i32));
            }
        }
        assert_eq!(expected.len(), 30);

        let hay = RawFrame {
            width: w,
            height: h,
            stride: w * 4,
            data,
            region: Rect::new(0, 0, w as i32, h as i32),
        };

        let matches = match_template(&hay, &tmpl, 0.85, &[1.0], 35);
        assert_eq!(matches.len(), 30);
    }
}
