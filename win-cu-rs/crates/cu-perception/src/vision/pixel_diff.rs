//! Design-to-Web pixel-level UI audit primitive (reserved for MoGao/PS vs Browser visual QA).

use cu_core::capture::RawFrame;
use cu_core::geometry::Rect;

#[derive(Debug, Clone)]
pub struct PixelDiffReport {
    pub width: u32,
    pub height: u32,
    pub total_pixels: u64,
    pub changed_pixels: u64,
    /// Fraction of pixels exceeding `channel_tolerance` (`0.0..=1.0`).
    pub diff_ratio: f32,
    /// Mean absolute RGB channel error (`0.0..=255.0`).
    pub mean_abs_error: f32,
    /// Bounding box of changed pixels in local `(0..width, 0..height)` coords.
    pub diff_bbox: Option<Rect>,
    /// RGBA8 difference heatmap (matching pixels dimmed, mismatched pixels highlighted in red).
    pub heatmap_rgba: Vec<u8>,
}

/// Compare two same-sized (or overlapping-sized) BGRA8 frames and produce a pixel diff report + heatmap.
pub fn pixel_diff(
    design: &RawFrame,
    rendered: &RawFrame,
    channel_tolerance: u8,
) -> PixelDiffReport {
    let w = design.width.min(rendered.width);
    let h = design.height.min(rendered.height);
    let total = (w as u64) * (h as u64);
    let mut changed = 0u64;
    let mut sum_err = 0u64;
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    let mut heatmap = vec![0u8; (w * h * 4) as usize];

    for y in 0..h {
        let ra = (y * design.stride) as usize;
        let rb = (y * rendered.stride) as usize;
        for x in 0..w {
            let oa = ra + (x as usize) * 4;
            let ob = rb + (x as usize) * 4;
            let dst = ((y * w + x) * 4) as usize;

            let db = design.data[oa].abs_diff(rendered.data[ob]);
            let dg = design.data[oa + 1].abs_diff(rendered.data[ob + 1]);
            let dr = design.data[oa + 2].abs_diff(rendered.data[ob + 2]);
            let max_d = dr.max(dg).max(db);
            sum_err += (dr as u64 + dg as u64 + db as u64) / 3;

            if max_d > channel_tolerance {
                changed += 1;
                min_x = min_x.min(x as i32);
                min_y = min_y.min(y as i32);
                max_x = max_x.max(x as i32 + 1);
                max_y = max_y.max(y as i32 + 1);
                heatmap[dst] = 255; // R
                heatmap[dst + 1] = 40; // G
                heatmap[dst + 2] = 40; // B
                heatmap[dst + 3] = 255; // A
            } else {
                heatmap[dst] = rendered.data[ob + 2] / 3;
                heatmap[dst + 1] = rendered.data[ob + 1] / 3;
                heatmap[dst + 2] = rendered.data[ob] / 3;
                heatmap[dst + 3] = 255;
            }
        }
    }

    let diff_bbox = if changed > 0 {
        Some(Rect::new(min_x, min_y, max_x, max_y))
    } else {
        None
    };

    PixelDiffReport {
        width: w,
        height: h,
        total_pixels: total,
        changed_pixels: changed,
        diff_ratio: if total > 0 {
            changed as f32 / total as f32
        } else {
            0.0
        },
        mean_abs_error: if total > 0 {
            sum_err as f32 / total as f32
        } else {
            0.0
        },
        diff_bbox,
        heatmap_rgba: heatmap,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_diff_locates_changed_box() {
        let mut a = RawFrame {
            width: 10,
            height: 10,
            stride: 40,
            data: vec![100u8; 400],
            region: Rect::new(0, 0, 10, 10),
        };
        let b = a.clone();
        // Mutate pixel (3, 4)
        let off = (4 * 10 + 3) * 4;
        a.data[off + 2] = 250;

        let rep = pixel_diff(&a, &b, 10);
        assert_eq!(rep.changed_pixels, 1);
        assert_eq!(rep.diff_bbox, Some(Rect::new(3, 4, 4, 5)));
    }
}
