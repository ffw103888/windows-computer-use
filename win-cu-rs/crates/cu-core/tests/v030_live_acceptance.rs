#![cfg(windows)]

//! Live desktop acceptance tests for win-cu-rs v0.3.0.
//! Run interactively on a real Windows desktop session with:
//!   cargo test -p cu-core --test v030_live_acceptance -- --ignored --nocapture

use std::time::{Duration, Instant};

use cu_core::capture::wgc::{capture_window_wgc, is_wgc_supported};
use cu_core::capture::CaptureChain;
use cu_core::geometry::Rect;
use cu_core::hud::HudOverlay;
use cu_core::window::WindowManager;

#[test]
#[ignore = "requires an active interactive Windows desktop session"]
fn v030_live_wgc_capture_and_20x_leak_check() {
    assert!(is_wgc_supported(), "WGC must be supported on this host");
    let wm = WindowManager::new().expect("WindowManager::new");
    let windows = wm.find(None, None).expect("WindowManager::find");
    let target = windows
        .into_iter()
        .find(|w| {
            !w.is_minimized
                && w.rect.width() >= 200
                && w.rect.height() >= 150
                && !w.title.is_empty()
                && w.class_name != "Progman"
                && w.class_name != "WorkerW"
        })
        .expect("need at least one visible desktop window >= 200x150");

    println!(
        "[WGC] Target window: hwnd={} title={:?} class={} rect={:?}",
        target.hwnd, target.title, target.class_name, target.rect
    );

    let t0 = Instant::now();
    let frame = capture_window_wgc(target.hwnd, target.rect).expect("capture_window_wgc");
    let first_ms = t0.elapsed().as_millis();
    assert_eq!(frame.width, target.rect.width() as u32);
    assert_eq!(frame.height, target.rect.height() as u32);
    assert_eq!(frame.data.len(), (frame.width * frame.height * 4) as usize);

    // Verify alpha=255 and non-empty (not all-black) pixels.
    let mut non_black = 0usize;
    for px in frame.data.chunks_exact(4) {
        assert_eq!(px[3], 255, "alpha must be normalized to 255");
        if px[0] != 0 || px[1] != 0 || px[2] != 0 {
            non_black += 1;
        }
    }
    println!(
        "[WGC] First frame: {}x{} in {}ms, non_black_pixels={}/{}",
        frame.width,
        frame.height,
        first_ms,
        non_black,
        frame.width * frame.height
    );
    assert!(non_black > 0, "WGC frame must not be completely black");

    // 20 consecutive captures to verify teardown & zero deadlocks/leaks.
    let t_loop = Instant::now();
    for i in 0..20 {
        let f = capture_window_wgc(target.hwnd, target.rect)
            .unwrap_or_else(|e| panic!("WGC iteration {i} failed: {e}"));
        assert_eq!(f.width, target.rect.width() as u32);
    }
    println!(
        "[WGC] 20 consecutive captures completed in {}ms (avg {:.1}ms/frame)",
        t_loop.elapsed().as_millis(),
        t_loop.elapsed().as_secs_f64() * 1000.0 / 20.0
    );
}

#[test]
#[ignore = "requires an active interactive Windows desktop session"]
fn v030_live_hud_wda_exclude_from_capture_pixel_audit() {
    let hud = HudOverlay::spawn().expect("HudOverlay::spawn with WDA_EXCLUDEFROMCAPTURE");
    println!(
        "[HUD] Spawned WDA_EXCLUDEFROMCAPTURE overlay hwnd={}",
        hud.hwnd()
    );

    // Highlight a distinctive pure-magenta [255, 0, 255, 255] 160x120 box near top-left.
    let box_rect = Rect::new(120, 120, 280, 240);
    hud.highlight(box_rect, [255, 0, 255, 255], 6, Duration::from_secs(3));
    std::thread::sleep(Duration::from_millis(100));

    let mut chain = CaptureChain::new().expect("CaptureChain::new");
    let frame = chain.capture(box_rect).expect("CaptureChain::capture");
    let mut magenta_hits = 0usize;
    for px in frame.data.chunks_exact(4) {
        // BGRA for pure magenta (R=255, G=0, B=255)
        if px[2] >= 250 && px[1] <= 5 && px[0] >= 250 {
            magenta_hits += 1;
        }
    }
    println!(
        "[HUD] Backend={} captured {}x{} while magenta HUD active: magenta_hits={}",
        chain.active_name(),
        frame.width,
        frame.height,
        magenta_hits
    );
    hud.clear();
    drop(hud);

    assert_eq!(
        magenta_hits, 0,
        "HUD with WDA_EXCLUDEFROMCAPTURE must NOT appear in desktop capture!"
    );
}
