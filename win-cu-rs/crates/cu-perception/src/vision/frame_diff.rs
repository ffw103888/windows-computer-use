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
}
