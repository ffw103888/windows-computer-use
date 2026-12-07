//! Thread-safe adaptive zero-UIA learning state machine with per-HWND scoping,
//! minimum probe interval, bounded capacity, and TTL expiration.
//!
//! Learns per `(pid, hwnd)` whether a custom-rendered GPU window (UE5, Blender, PS, CDR)
//! exposes 0 UIA elements across 2 consecutive valid scans spaced at least `min_probe_interval`
//! apart (default 500ms), then temporarily skips scanning that HWND for `ttl` (default 60s)
//! while still scanning same-PID popups and native file dialogs.
//!
//! Scoping by `(pid, hwnd)` prevents one loading Chromium/Electron tab (`Chrome_WidgetWin_1`)
//! from blacklisting every other browser window, and TTL expiration ensures lazy-loaded
//! accessibility trees are re-probed.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const DEFAULT_SKIP_TTL: Duration = Duration::from_secs(60);
const DEFAULT_MIN_PROBE_INTERVAL: Duration = Duration::from_millis(500);
const MAX_CACHE_ENTRIES: usize = 256;

#[derive(Debug, Clone, Copy)]
struct ProbeStreak {
    count: u32,
    last_probe: Instant,
}

#[derive(Default)]
struct AdaptiveState {
    zero_streaks: HashMap<(u32, isize), ProbeStreak>,
    skip_until: HashMap<(u32, isize), Instant>,
}

impl AdaptiveState {
    fn sweep_expired(&mut self, now: Instant) {
        self.skip_until.retain(|_, deadline| *deadline > now);
        if self.zero_streaks.len() > MAX_CACHE_ENTRIES {
            let cutoff = now.checked_sub(Duration::from_secs(120)).unwrap_or(now);
            self.zero_streaks.retain(|_, s| s.last_probe >= cutoff);
            if self.zero_streaks.len() > MAX_CACHE_ENTRIES {
                self.zero_streaks.clear();
            }
        }
        if self.skip_until.len() > MAX_CACHE_ENTRIES {
            self.skip_until.clear();
        }
    }
}

/// Thread-safe adaptive zero-UIA heuristic cache with per-HWND keys, min probe interval, and TTL.
pub struct AdaptiveUiaCache {
    inner: Mutex<AdaptiveState>,
    ttl: Duration,
    min_probe_interval: Duration,
}

impl Default for AdaptiveUiaCache {
    fn default() -> Self {
        Self::new()
    }
}

impl AdaptiveUiaCache {
    pub fn new() -> Self {
        Self::with_config(DEFAULT_SKIP_TTL, DEFAULT_MIN_PROBE_INTERVAL)
    }

    pub fn with_ttl(ttl: Duration) -> Self {
        Self::with_config(ttl, DEFAULT_MIN_PROBE_INTERVAL)
    }

    pub fn with_config(ttl: Duration, min_probe_interval: Duration) -> Self {
        Self {
            inner: Mutex::new(AdaptiveState::default()),
            ttl,
            min_probe_interval,
        }
    }

    pub fn clear(&self) {
        let mut st = self.inner.lock();
        st.zero_streaks.clear();
        st.skip_until.clear();
    }

    /// Explicitly invalidate a cached window (for example on foreground/layout change).
    pub fn invalidate(&self, pid: u32, hwnd: isize) {
        let key = (pid, hwnd);
        let mut st = self.inner.lock();
        st.zero_streaks.remove(&key);
        st.skip_until.remove(&key);
    }

    pub fn should_skip(&self, pid: u32, hwnd: isize) -> bool {
        let key = (pid, hwnd);
        let now = Instant::now();
        let mut st = self.inner.lock();
        if let Some(&deadline) = st.skip_until.get(&key) {
            if now < deadline {
                return true;
            }
            // TTL expired: evict so Chromium/Electron lazy-loaded UIA trees can be re-probed.
            st.skip_until.remove(&key);
            st.zero_streaks.remove(&key);
        }
        false
    }

    /// Record the outcome of a UIA scan for `(pid, hwnd)`.
    ///
    /// - Skips system shell/dialog classes (`Progman`, `WorkerW`, `#32770`).
    /// - Skips minimized/hidden windows, windows with active popups, and errored/timed-out scans.
    /// - Maximized (`is_zoomed`) windows ARE eligible so fullscreen/maximized GPU apps can be cached.
    #[allow(clippy::too_many_arguments)]
    pub fn record_probe(
        &self,
        pid: u32,
        hwnd: isize,
        class_name: &str,
        is_minimized_or_hidden: bool,
        popup_count: usize,
        element_count: usize,
        scan_errored: bool,
    ) {
        if matches!(class_name, "Progman" | "WorkerW" | "#32770") {
            return;
        }
        if is_minimized_or_hidden || popup_count > 0 || scan_errored {
            return;
        }
        let now = Instant::now();
        let key = (pid, hwnd);
        let mut st = self.inner.lock();
        st.sweep_expired(now);

        if element_count > 0 {
            st.zero_streaks.remove(&key);
            st.skip_until.remove(&key);
            return;
        }

        match st.zero_streaks.get_mut(&key) {
            Some(streak) => {
                // Require at least `min_probe_interval` between consecutive 0-element probes
                // so rapid back-to-back startup scans do not falsely blacklist lazy UIA trees.
                if now.duration_since(streak.last_probe) >= self.min_probe_interval {
                    streak.count += 1;
                    streak.last_probe = now;
                    if streak.count >= 2 {
                        st.skip_until.insert(key, now + self.ttl);
                    }
                }
            }
            None => {
                st.zero_streaks.insert(
                    key,
                    ProbeStreak {
                        count: 1,
                        last_probe: now,
                    },
                );
            }
        }
    }

    /// Filter `(hwnd, is_popup)` targets: drop learned zero-UIA main HWND while keeping popups.
    pub fn filter_targets(
        &self,
        pid: u32,
        main_hwnd: isize,
        targets: Vec<(isize, bool)>,
    ) -> Vec<(isize, bool)> {
        if !self.should_skip(pid, main_hwnd) {
            return targets;
        }
        targets
            .into_iter()
            .filter(|(h, is_popup)| *is_popup || *h != main_hwnd)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learns_zero_uia_per_hwnd_after_interval_and_keeps_popups() {
        let cache =
            AdaptiveUiaCache::with_config(Duration::from_secs(60), Duration::from_millis(15));
        assert!(!cache.should_skip(1234, 100));

        cache.record_probe(1234, 100, "Chrome_WidgetWin_1", false, 0, 0, false);
        // Immediate back-to-back probe (< 15ms) must NOT trigger skip yet.
        cache.record_probe(1234, 100, "Chrome_WidgetWin_1", false, 0, 0, false);
        assert!(!cache.should_skip(1234, 100));

        std::thread::sleep(Duration::from_millis(20));
        cache.record_probe(1234, 100, "Chrome_WidgetWin_1", false, 0, 0, false);
        assert!(cache.should_skip(1234, 100));

        // Sibling Chromium window (same pid + class_name, different hwnd) must NOT be skipped.
        assert!(!cache.should_skip(1234, 101));

        let filtered = cache.filter_targets(1234, 100, vec![(100, false), (200, true)]);
        assert_eq!(filtered, vec![(200, true)]);

        // Dialog class #32770 is never skipped.
        cache.record_probe(1234, 300, "#32770", false, 0, 0, false);
        std::thread::sleep(Duration::from_millis(20));
        cache.record_probe(1234, 300, "#32770", false, 0, 0, false);
        assert!(!cache.should_skip(1234, 300));

        // Errored/timed-out scans must NOT count as zero elements.
        cache.record_probe(1234, 400, "UnrealWindow", false, 0, 0, true);
        std::thread::sleep(Duration::from_millis(20));
        cache.record_probe(1234, 400, "UnrealWindow", false, 0, 0, true);
        assert!(!cache.should_skip(1234, 400));

        // Non-zero probe resets learning.
        cache.record_probe(1234, 100, "Chrome_WidgetWin_1", false, 0, 5, false);
        assert!(!cache.should_skip(1234, 100));
    }

    #[test]
    fn skip_entry_expires_after_ttl() {
        let cache =
            AdaptiveUiaCache::with_config(Duration::from_millis(25), Duration::from_millis(5));
        cache.record_probe(42, 777, "Chrome_WidgetWin_1", false, 0, 0, false);
        std::thread::sleep(Duration::from_millis(10));
        cache.record_probe(42, 777, "Chrome_WidgetWin_1", false, 0, 0, false);
        assert!(cache.should_skip(42, 777));

        std::thread::sleep(Duration::from_millis(40));
        assert!(
            !cache.should_skip(42, 777),
            "expired TTL must allow lazy-loaded UIA trees to be re-probed"
        );
    }
}
