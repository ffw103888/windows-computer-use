//! Rayon-accelerated multi-scale ZNCC icon template matching with IoU NMS.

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
        let n = (tw * th) as f32;
        let mean_t = tmpl.iter().sum::<f32>() / n;
        let t_zero: Vec<f32> = tmpl.iter().map(|&v| v - mean_t).collect();
        let var_t: f32 = t_zero.iter().map(|&v| v * v).sum();
        if var_t <= 1e-4 * n {
            continue;
        }

        let max_y = hh - th;
        let max_x = hw - tw;

        let hits: Vec<(f32, usize, usize)> = (0..=max_y)
            .into_par_iter()
            .flat_map_iter(|y| {
                let mut row_hits = Vec::new();
                for x in 0..=max_x {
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
                            row_hits.push((score.min(1.0), x, y));
                        }
                    }
                }
                row_hits
            })
            .collect();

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
}
