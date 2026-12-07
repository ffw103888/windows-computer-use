//! Thread-safe adaptive zero-UIA learning state machine with TTL expiration.
//!
//! Learns per `(pid, class_name)` whether a custom-rendered GPU window (UE5, Blender, PS, CDR)
//! exposes 0 UIA elements across 2 consecutive full-window scans, then temporarily skips
//! scanning the main HWND for `ttl` (default 60s) while still scanning same-PID popups and
//! native file dialogs. TTL expiration prevents permanently blacklisting Chromium/Electron
//! windows whose accessibility tree is lazy-loaded.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const DEFAULT_SKIP_TTL: Duration = Duration::from_secs(60);

#[derive(Default)]
struct AdaptiveState {
    zero_streaks: HashMap<(u32, String), u32>,
    skip_until: HashMap<(u32, String), Instant>,
}

/// Thread-safe adaptive zero-UIA heuristic cache with TTL expiration.
pub struct AdaptiveUiaCache {
    inner: Mutex<AdaptiveState>,
    ttl: Duration,
}

impl Default for AdaptiveUiaCache {
    fn default() -> Self {
        Self::new()
    }
}

impl AdaptiveUiaCache {
    pub fn new() -> Self {
        Self::with_ttl(DEFAULT_SKIP_TTL)
    }

    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            inner: Mutex::new(AdaptiveState::default()),
            ttl,
        }
    }

    pub fn clear(&self) {
        let mut st = self.inner.lock();
        st.zero_streaks.clear();
        st.skip_until.clear();
    }

    pub fn should_skip(&self, pid: u32, class_name: &str) -> bool {
        let key = (pid, class_name.to_string());
        let mut st = self.inner.lock();
        if let Some(&deadline) = st.skip_until.get(&key) {
            if Instant::now() < deadline {
                return true;
            }
            // TTL expired: evict so Chromium/Electron lazy-loaded UIA trees can be re-probed.
            st.skip_until.remove(&key);
            st.zero_streaks.remove(&key);
        }
        false
    }

    pub fn record_probe(
        &self,
        pid: u32,
        class_name: &str,
        is_zoomed: bool,
        popup_count: usize,
        element_count: usize,
    ) {
        if matches!(class_name, "Progman" | "WorkerW" | "#32770") {
            return;
        }
        if is_zoomed || popup_count > 0 {
            return;
        }
        let key = (pid, class_name.to_string());
        let mut st = self.inner.lock();
        if element_count > 0 {
            st.zero_streaks.remove(&key);
            st.skip_until.remove(&key);
        } else {
            let streak = st.zero_streaks.entry(key.clone()).or_insert(0);
            *streak += 1;
            if *streak >= 2 {
                st.skip_until.insert(key, Instant::now() + self.ttl);
            }
        }
    }

    /// Filter `(hwnd, is_popup)` targets: drop learned zero-UIA main HWND while keeping popups.
    pub fn filter_targets(
        &self,
        pid: u32,
        class_name: &str,
        main_hwnd: isize,
        targets: Vec<(isize, bool)>,
    ) -> Vec<(isize, bool)> {
        if !self.should_skip(pid, class_name) {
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
    fn learns_zero_uia_after_two_probes_and_keeps_popups() {
        let cache = AdaptiveUiaCache::new();
        assert!(!cache.should_skip(1234, "UnrealWindow"));

        cache.record_probe(1234, "UnrealWindow", false, 0, 0);
        assert!(!cache.should_skip(1234, "UnrealWindow"));

        cache.record_probe(1234, "UnrealWindow", false, 0, 0);
        assert!(cache.should_skip(1234, "UnrealWindow"));

        let filtered =
            cache.filter_targets(1234, "UnrealWindow", 100, vec![(100, false), (200, true)]);
        assert_eq!(filtered, vec![(200, true)]);

        // Dialog class #32770 is never skipped
        cache.record_probe(1234, "#32770", false, 0, 0);
        cache.record_probe(1234, "#32770", false, 0, 0);
        assert!(!cache.should_skip(1234, "#32770"));

        // Finding elements resets the skip flag
        cache.record_probe(1234, "UnrealWindow", false, 0, 5);
        assert!(!cache.should_skip(1234, "UnrealWindow"));
    }

    #[test]
    fn adaptive_skip_expires_after_ttl() {
        let cache = AdaptiveUiaCache::with_ttl(Duration::from_millis(25));
        cache.record_probe(42, "Chrome_WidgetWin_1", false, 0, 0);
        cache.record_probe(42, "Chrome_WidgetWin_1", false, 0, 0);
        assert!(cache.should_skip(42, "Chrome_WidgetWin_1"));

        std::thread::sleep(Duration::from_millis(40));
        assert!(
            !cache.should_skip(42, "Chrome_WidgetWin_1"),
            "TTL expiration must allow re-probing lazy Chromium/Electron UIA trees"
        );
    }
}
