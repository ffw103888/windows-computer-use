//! Thread-safe adaptive zero-UIA learning state machine.
//!
//! Learns per `(pid, class_name)` whether a custom-rendered GPU window (UE5, Blender, PS, CDR)
//! exposes 0 UIA elements across 2 consecutive full-window scans, then automatically skips
//! scanning the main HWND while still scanning same-PID popups and native file dialogs.

use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
struct AdaptiveState {
    zero_streaks: HashMap<(u32, String), u32>,
    skip_set: HashSet<(u32, String)>,
}

/// Thread-safe adaptive zero-UIA heuristic cache.
pub struct AdaptiveUiaCache {
    inner: Mutex<AdaptiveState>,
}

impl Default for AdaptiveUiaCache {
    fn default() -> Self {
        Self::new()
    }
}

impl AdaptiveUiaCache {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(AdaptiveState::default()),
        }
    }

    pub fn clear(&self) {
        let mut st = self.inner.lock();
        st.zero_streaks.clear();
        st.skip_set.clear();
    }

    pub fn should_skip(&self, pid: u32, class_name: &str) -> bool {
        self.inner
            .lock()
            .skip_set
            .contains(&(pid, class_name.to_string()))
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
            st.skip_set.remove(&key);
        } else {
            let streak = st.zero_streaks.entry(key.clone()).or_insert(0);
            *streak += 1;
            if *streak >= 2 {
                st.skip_set.insert(key);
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
}
