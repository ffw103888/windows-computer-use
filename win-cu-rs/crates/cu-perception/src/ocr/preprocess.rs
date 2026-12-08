//! OCR image preprocessing: BGRA->RGBA conversion, dark-theme luminance inversion,
//! autocontrast, adaptive upscaling, and 2x2 overlapping quadrant tiling.

use image::{imageops, GrayImage, Luma, Rgba, RgbaImage};

use cu_core::capture::RawFrame;
use cu_core::geometry::Rect;

/// Convert a BGRA8 `RawFrame` into an `image::RgbaImage`.
pub fn frame_to_rgba(frame: &RawFrame) -> RgbaImage {
    let w = frame.width;
    let h = frame.height;
    let mut img = RgbaImage::new(w, h);
    for y in 0..h {
        let row_off = (y * frame.stride) as usize;
        for x in 0..w {
            let off = row_off + (x as usize) * 4;
            if off + 3 < frame.data.len() {
                let b = frame.data[off];
                let g = frame.data[off + 1];
                let r = frame.data[off + 2];
                let a = frame.data[off + 3];
                img.put_pixel(x, y, Rgba([r, g, b, a]));
            }
        }
    }
    img
}

/// Compute WinRT-safe upscale factor (2.5x for narrow small-font UI strips, 2.0x for <=1400px,
/// 1.5x for <=2400px, capped at 4096px — within WinRT `OcrEngine::MaxImageDimension`).
pub fn compute_upscale_factor(width: u32, height: u32, requested: Option<f32>) -> f32 {
    let max_side = width.max(height).max(1) as f32;
    let min_side = width.min(height).max(1) as f32;
    let mut scale = requested.unwrap_or_else(|| {
        if min_side <= 120.0 && max_side <= 1600.0 {
            2.5
        } else if max_side <= 1400.0 {
            2.0
        } else if max_side <= 2400.0 {
            1.5
        } else {
            1.0
        }
    });
    const MAX_ALLOWED: f32 = 4096.0;
    if max_side * scale > MAX_ALLOWED {
        scale = (MAX_ALLOWED / max_side).max(1.0);
    }
    scale
}

/// Dark-theme luminance inversion + 1% percentile autocontrast stretch for small UI text.
pub fn preprocess_for_ocr(rgba: &RgbaImage) -> RgbaImage {
    let w = rgba.width();
    let h = rgba.height();
    let mut gray = GrayImage::new(w, h);
    let mut sum_luma = 0u64;

    for (x, y, px) in rgba.enumerate_pixels() {
        let luma = ((px[0] as u32 * 299 + px[1] as u32 * 587 + px[2] as u32 * 114) / 1000) as u8;
        sum_luma += luma as u64;
        gray.put_pixel(x, y, Luma([luma]));
    }

    let total = (w as u64 * h as u64).max(1);
    let mean_luma = sum_luma as f64 / total as f64;
    let invert = mean_luma < 120.0;

    let mut hist = [0u64; 256];
    for p in gray.pixels_mut() {
        if invert {
            p.0[0] = 255 - p.0[0];
        }
        hist[p.0[0] as usize] += 1;
    }

    // 1% low/high cutoff autocontrast
    let cutoff = (total / 100).max(1);
    let mut lo = 0u8;
    let mut acc = 0u64;
    for (i, &c) in hist.iter().enumerate() {
        acc += c;
        if acc >= cutoff {
            lo = i as u8;
            break;
        }
    }
    let mut hi = 255u8;
    acc = 0;
    for (i, &c) in hist.iter().enumerate().rev() {
        acc += c;
        if acc >= cutoff {
            hi = i as u8;
            break;
        }
    }
    let mut out = RgbaImage::new(w, h);
    if hi <= lo {
        for (x, y, p) in gray.enumerate_pixels() {
            let v = p.0[0];
            out.put_pixel(x, y, Rgba([v, v, v, 255]));
        }
        return out;
    }
    let span = (hi - lo) as f32;
    for (x, y, p) in gray.enumerate_pixels() {
        let v = p.0[0];
        let stretched = if v <= lo {
            0
        } else if v >= hi {
            255
        } else {
            (((v - lo) as f32 * 255.0) / span).round().clamp(0.0, 255.0) as u8
        };
        out.put_pixel(x, y, Rgba([stretched, stretched, stretched, 255]));
    }
    out
}

/// Resize an `RgbaImage` by `scale` using Lanczos3 when `scale > 1.01`.
pub fn upscale_rgba(img: &RgbaImage, scale: f32) -> (RgbaImage, f32) {
    if scale <= 1.01 {
        return (img.clone(), 1.0);
    }
    let nw = ((img.width() as f32 * scale).round() as u32).max(1);
    let nh = ((img.height() as f32 * scale).round() as u32).max(1);
    let resized = imageops::resize(img, nw, nh, imageops::FilterType::Lanczos3);
    (resized, scale)
}

/// Split a large `RawFrame` into 4 overlapping 2x2 quadrant sub-frames for high-res tiled OCR.
pub fn split_2x2_tiles(frame: &RawFrame, overlap_px: u32) -> Vec<RawFrame> {
    let w = frame.width;
    let h = frame.height;
    let mid_x = w / 2;
    let mid_y = h / 2;
    let ov_x = overlap_px.min(mid_x);
    let ov_y = overlap_px.min(mid_y);

    let boxes = [
        (0, 0, (mid_x + ov_x).min(w), (mid_y + ov_y).min(h)),
        (mid_x.saturating_sub(ov_x), 0, w, (mid_y + ov_y).min(h)),
        (0, mid_y.saturating_sub(ov_y), (mid_x + ov_x).min(w), h),
        (mid_x.saturating_sub(ov_x), mid_y.saturating_sub(ov_y), w, h),
    ];

    let mut tiles = Vec::with_capacity(4);
    for (x1, y1, x2, y2) in boxes {
        let tw = x2.saturating_sub(x1);
        let th = y2.saturating_sub(y1);
        if tw == 0 || th == 0 {
            continue;
        }
        let t_stride = tw * 4;
        let mut data = vec![0u8; (t_stride * th) as usize];
        for row in 0..th {
            let src_off = ((y1 + row) * frame.stride + x1 * 4) as usize;
            let dst_off = (row * t_stride) as usize;
            data[dst_off..dst_off + t_stride as usize]
                .copy_from_slice(&frame.data[src_off..src_off + t_stride as usize]);
        }
        tiles.push(RawFrame {
            width: tw,
            height: th,
            stride: t_stride,
            data,
            region: Rect::new(
                frame.region.left + x1 as i32,
                frame.region.top + y1 as i32,
                frame.region.left + x2 as i32,
                frame.region.top + y2 as i32,
            ),
        });
    }
    tiles
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_theme_image_gets_inverted() {
        let mut img = RgbaImage::from_pixel(16, 16, Rgba([20, 20, 20, 255]));
        img.put_pixel(8, 8, Rgba([240, 240, 240, 255]));
        let proc = preprocess_for_ocr(&img);
        // Dark background should become bright (>= 200), bright text pixel should become dark (<= 30)
        assert!(proc.get_pixel(0, 0)[0] >= 200);
        assert!(proc.get_pixel(8, 8)[0] <= 30);
    }

    #[test]
    fn split_tiles_covers_full_frame() {
        let frame = RawFrame {
            width: 100,
            height: 80,
            stride: 400,
            data: vec![0u8; 100 * 80 * 4],
            region: Rect::new(10, 20, 110, 100),
        };
        let tiles = split_2x2_tiles(&frame, 10);
        assert_eq!(tiles.len(), 4);
        assert_eq!(tiles[0].region.left, 10);
        assert_eq!(tiles[0].region.top, 20);
        assert_eq!(tiles[3].region.right, 110);
        assert_eq!(tiles[3].region.bottom, 100);
    }
}
