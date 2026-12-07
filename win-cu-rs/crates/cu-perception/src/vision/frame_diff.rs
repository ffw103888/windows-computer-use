//! Sub-millisecond normalized grayscale MAD frame diff and local region waits.

use std::time::{Duration, Instant};

use cu_core::capture::{CaptureChain, RawFrame};
use cu_core::geometry::Rect;
use cu_core::input::InputGuard;

use crate::error::PerceptionResult;

/// Compute normalized Mean Absolute Difference (`0.0..=1.0`) between two BGRA8 `RawFrame`s
/// with automatic stride subsampling so large frames run in `< 0.5ms`.
pub fn compute_frame_mad(a: &RawFrame, b: &RawFrame, max_side: u32) -> f32 {
    let w = a.width.min(b.width);
    let h = a.height.min(b.height);
    if w == 0 || h == 0 {
        return 0.0;
    }
    let step = (w.max(h) / max_side.max(1)).max(1);
    let mut sum_diff = 0u64;
    let mut samples = 0u64;

    let mut y = 0;
    while y < h {
        let ra = (y * a.stride) as usize;
        let rb = (y * b.stride) as usize;
        let mut x = 0;
        while x < w {
            let oa = ra + (x as usize) * 4;
            let ob = rb + (x as usize) * 4;
            if oa + 2 < a.data.len() && ob + 2 < b.data.len() {
                let la = (a.data[oa + 2] as i32 * 299
                    + a.data[oa + 1] as i32 * 587
                    + a.data[oa] as i32 * 114)
                    / 1000;
                let lb = (b.data[ob + 2] as i32 * 299
                    + b.data[ob + 1] as i32 * 587
                    + b.data[ob] as i32 * 114)
                    / 1000;
                sum_diff += la.abs_diff(lb) as u64;
                samples += 1;
            }
            x += step;
        }
        y += step;
    }
    if samples == 0 {
        return 0.0;
    }
    (sum_diff as f64 / (255.0 * samples as f64)) as f32
}

/// Block-tiled diff summary preventing small UI changes (popups, checkboxes, toast alerts)
/// on ultrawide 3440x1440 monitors from being diluted below a global MAD threshold.
#[derive(Debug, Clone)]
pub struct TiledDiffReport {
    pub global_mad: f32,
    pub max_tile_mad: f32,
    pub dirty_tiles: usize,
    pub total_tiles: usize,
    pub dirty_area_ratio: f32,
    /// Bounding box in frame-local pixel coordinates covering all dirty tiles, if any.
    pub dirty_bbox: Option<Rect>,
}

/// Compute `tile_size x tile_size` (e.g. 32x32) block-level MAD between two BGRA8 `RawFrame`s.
pub fn compute_tiled_diff(
    a: &RawFrame,
    b: &RawFrame,
    tile_size: u32,
    tile_threshold: f32,
) -> TiledDiffReport {
    let w = a.width.min(b.width);
    let h = a.height.min(b.height);
    let ts = tile_size.max(8);
    if w == 0 || h == 0 {
        return TiledDiffReport {
            global_mad: 0.0,
            max_tile_mad: 0.0,
            dirty_tiles: 0,
            total_tiles: 0,
            dirty_area_ratio: 0.0,
            dirty_bbox: None,
        };
    }

    let tiles_x = w.div_ceil(ts);
    let tiles_y = h.div_ceil(ts);
    let total_tiles = (tiles_x * tiles_y) as usize;
    let mut dirty_tiles = 0usize;
    let mut max_tile_mad = 0.0f32;
    let mut total_diff = 0u64;
    let mut total_samples = 0u64;

    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;

    for ty in 0..tiles_y {
        let y0 = ty * ts;
        let y1 = (y0 + ts).min(h);
        for tx in 0..tiles_x {
            let x0 = tx * ts;
            let x1 = (x0 + ts).min(w);

            let mut tile_diff = 0u64;
            let mut tile_samples = 0u64;
            let mut y = y0;
            while y < y1 {
                let ra = (y * a.stride) as usize;
                let rb = (y * b.stride) as usize;
                let mut x = x0;
                while x < x1 {
                    let oa = ra + (x as usize) * 4;
                    let ob = rb + (x as usize) * 4;
                    if oa + 2 < a.data.len() && ob + 2 < b.data.len() {
                        let la = (a.data[oa + 2] as i32 * 299
                            + a.data[oa + 1] as i32 * 587
                            + a.data[oa] as i32 * 114)
                            / 1000;
                        let lb = (b.data[ob + 2] as i32 * 299
                            + b.data[ob + 1] as i32 * 587
                            + b.data[ob] as i32 * 114)
                            / 1000;
                        tile_diff += la.abs_diff(lb) as u64;
                        tile_samples += 1;
                    }
                    x += 2;
                }
                y += 2;
            }

            total_diff += tile_diff;
            total_samples += tile_samples;
            if tile_samples > 0 {
                let mad = (tile_diff as f64 / (255.0 * tile_samples as f64)) as f32;
                if mad > max_tile_mad {
                    max_tile_mad = mad;
                }
                if mad >= tile_threshold {
                    dirty_tiles += 1;
                    min_x = min_x.min(x0 as i32);
                    min_y = min_y.min(y0 as i32);
                    max_x = max_x.max(x1 as i32);
                    max_y = max_y.max(y1 as i32);
                }
            }
        }
    }

    let global_mad = if total_samples == 0 {
        0.0
    } else {
        (total_diff as f64 / (255.0 * total_samples as f64)) as f32
    };
    let dirty_area_ratio = if total_tiles == 0 {
        0.0
    } else {
        dirty_tiles as f32 / total_tiles as f32
    };
    let dirty_bbox = if dirty_tiles > 0 {
        Some(Rect::new(min_x, min_y, max_x, max_y))
    } else {
        None
    };

    TiledDiffReport {
        global_mad,
        max_tile_mad,
        dirty_tiles,
        total_tiles,
        dirty_area_ratio,
        dirty_bbox,
    }
}

/// Wait until `region` changes by at least `min_diff` (returns `Ok(true)` if changed, `Ok(false)` on timeout).
pub fn wait_region_change(
    chain: &mut CaptureChain,
    region: Rect,
    min_diff: f32,
    timeout: Duration,
    poll: Duration,
    guard: &InputGuard,
) -> PerceptionResult<bool> {
    guard.check_emergency()?;
    let baseline = chain.capture(region)?;
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        std::thread::sleep(poll);
        guard.check_emergency()?;
        let curr = chain.capture(region)?;
        if compute_frame_mad(&baseline, &curr, 160) >= min_diff {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Wait until `region` stops changing (frame-to-frame MAD <= `max_diff`) for `stable_for`.
pub fn wait_region_settle(
    chain: &mut CaptureChain,
    region: Rect,
    stable_for: Duration,
    max_diff: f32,
    timeout: Duration,
    poll: Duration,
    guard: &InputGuard,
) -> PerceptionResult<bool> {
    guard.check_emergency()?;
    let mut prev = chain.capture(region)?;
    let mut stable_since = Instant::now();
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        std::thread::sleep(poll);
        guard.check_emergency()?;
        let curr = chain.capture(region)?;
        let mad = compute_frame_mad(&prev, &curr, 160);
        if mad <= max_diff {
            if stable_since.elapsed() >= stable_for {
                return Ok(true);
            }
        } else {
            stable_since = Instant::now();
        }
        prev = curr;
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_frame(w: u32, h: u32, val: u8) -> RawFrame {
        RawFrame {
            width: w,
            height: h,
            stride: w * 4,
            data: vec![val; (w * h * 4) as usize],
            region: Rect::new(0, 0, w as i32, h as i32),
        }
    }

    #[test]
    fn frame_mad_zero_and_full_diff() {
        let a = solid_frame(64, 64, 0);
        let b = solid_frame(64, 64, 0);
        let c = solid_frame(64, 64, 255);
        assert_eq!(compute_frame_mad(&a, &b, 160), 0.0);
        assert!((compute_frame_mad(&a, &c, 160) - 1.0).abs() < 0.01);
    }

    #[test]
    fn tiled_diff_catches_small_popup_diluted_by_global_mad() {
        // 640x480 frame with a tiny 32x32 white popup (0.33% of pixels):
        // global_mad is < 0.005, yet max_tile_mad must be ~1.0 with exact dirty_bbox.
        let a = solid_frame(640, 480, 0);
        let mut b = solid_frame(640, 480, 0);
        for y in 160..192 {
            for x in 320..352 {
                let off = (y * 640 + x) * 4;
                b.data[off..off + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let rep = compute_tiled_diff(&a, &b, 32, 0.05);
        assert!(rep.global_mad < 0.01, "global_mad={}", rep.global_mad);
        assert!(rep.max_tile_mad > 0.90, "max_tile_mad={}", rep.max_tile_mad);
        assert_eq!(rep.dirty_tiles, 1);
        assert_eq!(rep.dirty_bbox, Some(Rect::new(320, 160, 352, 192)));
    }
}
