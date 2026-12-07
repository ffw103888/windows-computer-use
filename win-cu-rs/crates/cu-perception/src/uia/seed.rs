//! Region-seeded UIA root probing (`ElementFromPointBuildCache` 3x3 grid + parent walk).

use std::collections::HashSet;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;

use cu_core::geometry::Rect;

use crate::error::PerceptionResult;
use crate::types::UIElement;
use crate::uia::scanner::{extract_rect, WinUiaScanner};
use crate::uia::UiaScanner;

/// Probe 3x3 interior points inside `region` using `ElementFromPointBuildCache`, walk up up to
/// 5 parent levels while `parent.area <= region.area * 2.5`, deduplicate by rect, and run BFS.
/// Falls back to standard window scan if seeding finds no elements.
pub fn seed_roots(
    scanner: &mut WinUiaScanner,
    hwnd: isize,
    region: Rect,
) -> PerceptionResult<Vec<UIElement>> {
    let deadline = Instant::now() + Duration::from_millis(scanner.config.timeout_ms / 2);
    let mut roots = Vec::new();
    let mut seen_rects: HashSet<(i32, i32, i32, i32)> = HashSet::new();
    let max_parent_area = (region.area() as f64 * 2.5) as i64;

    for &fy in &[0.2, 0.5, 0.8] {
        for &fx in &[0.2, 0.5, 0.8] {
            if Instant::now() >= deadline {
                break;
            }
            let px = region.left + (region.width() as f64 * fx) as i32;
            let py = region.top + (region.height() as f64 * fy) as i32;
            let Ok(elem) = (unsafe {
                scanner
                    .uia
                    .ElementFromPointBuildCache(POINT { x: px, y: py }, &scanner.cache_req)
            }) else {
                continue;
            };

            let mut curr = elem.clone();
            let mut best = elem;
            for _ in 0..5 {
                let Ok(parent) = (unsafe {
                    scanner
                        .walker
                        .GetParentElementBuildCache(&curr, &scanner.cache_req)
                }) else {
                    break;
                };
                let Some(prect) = extract_rect(&parent) else {
                    break;
                };
                if prect.area() > max_parent_area {
                    break;
                }
                best = parent.clone();
                curr = parent;
            }

            let key = extract_rect(&best)
                .map(|r| (r.left, r.top, r.right, r.bottom))
                .unwrap_or((px, py, 0, 0));
            if seen_rects.insert(key) {
                roots.push(best);
            }
        }
    }

    if roots.is_empty() {
        return scanner.scan_window(hwnd, region);
    }

    let elems = scanner.bfs_from_roots(roots, region, false);
    if elems.is_empty() {
        return scanner.scan_window(hwnd, region);
    }
    Ok(elems)
}
