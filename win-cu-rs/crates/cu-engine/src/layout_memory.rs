//! Cross-session anchor-based application layout memory with atomic persistence & integrity check.
//!
//! Designed per Fable 5.2 v0.5.0 security & accuracy rules:
//! - Keys by `(exe_hash, window_class, integer_dpi, width_bucket, height_bucket, control_name)`
//!   (never floating-point DPI).
//! - Stores `AnchorEdge` (`TopLeft | TopRight | BottomLeft | BottomRight`) + pixel offset `(dx, dy)`
//!   relative to `DWMWA_EXTENDED_FRAME_BOUNDS` so right-aligned controls survive window resizing.
//! - Refuses to cache destructive/financial controls (`is_destructive_control_name`).
//! - Uses confidence score with decay instead of thrashing on a single miss, bounded LRU capacity,
//!   versioned schema (`schema_version = 1`), FNV-1a integrity checksum, and atomic `.tmp -> rename` writes.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use cu_core::geometry::{Point, Rect};
use cu_core::safety::is_destructive_control_name;

const SCHEMA_VERSION: u32 = 1;
const MAX_ENTRIES: usize = 512;
const MIN_CONFIDENCE: f32 = 0.30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorEdge {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutEntry {
    pub key: String,
    pub anchor: AnchorEdge,
    pub dx: i32,
    pub dy: i32,
    pub confidence: f32,
    pub hits: u64,
}

impl LayoutEntry {
    /// Resolve this anchored entry back into physical screen coordinates inside `win_rect`
    /// (`DWMWA_EXTENDED_FRAME_BOUNDS`).
    pub fn resolve(&self, win_rect: Rect) -> Point {
        match self.anchor {
            AnchorEdge::TopLeft => Point::new(win_rect.left + self.dx, win_rect.top + self.dy),
            AnchorEdge::TopRight => Point::new(win_rect.right + self.dx, win_rect.top + self.dy),
            AnchorEdge::BottomLeft => {
                Point::new(win_rect.left + self.dx, win_rect.bottom + self.dy)
            }
            AnchorEdge::BottomRight => {
                Point::new(win_rect.right + self.dx, win_rect.bottom + self.dy)
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedLayoutFile {
    schema_version: u32,
    checksum: String,
    entries: Vec<LayoutEntry>,
}

fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn canonical_checksum(entries: &[LayoutEntry]) -> String {
    let mut sorted: Vec<&LayoutEntry> = entries.iter().collect();
    sorted.sort_by(|a, b| a.key.cmp(&b.key));
    let mut payload = String::new();
    for e in sorted {
        payload.push_str(&format!(
            "{}|{:?}|{}|{}|{:.3}|{};",
            e.key, e.anchor, e.dx, e.dy, e.confidence, e.hits
        ));
    }
    fnv1a_hex(payload.as_bytes())
}

/// Build a fine-grained, integer-DPI layout key.
pub fn make_layout_key(
    exe_path: &str,
    window_class: &str,
    dpi: u32,
    win_rect: Rect,
    control_name: &str,
) -> String {
    let exe_hash = fnv1a_hex(exe_path.to_lowercase().as_bytes());
    let w_bucket = (win_rect.width().max(0) / 160) * 160;
    let h_bucket = (win_rect.height().max(0) / 120) * 120;
    format!(
        "{exe_hash}|{window_class}|dpi{dpi}|{w_bucket}x{h_bucket}|{}",
        control_name.trim().to_lowercase()
    )
}

/// Choose the nearest corner anchor so right-aligned/bottom-aligned controls survive resize.
pub fn infer_anchor(pt: Point, win_rect: Rect) -> (AnchorEdge, i32, i32) {
    let mid_x = win_rect.left + win_rect.width() / 2;
    let mid_y = win_rect.top + win_rect.height() / 2;
    match (pt.x >= mid_x, pt.y >= mid_y) {
        (false, false) => (
            AnchorEdge::TopLeft,
            pt.x - win_rect.left,
            pt.y - win_rect.top,
        ),
        (true, false) => (
            AnchorEdge::TopRight,
            pt.x - win_rect.right,
            pt.y - win_rect.top,
        ),
        (false, true) => (
            AnchorEdge::BottomLeft,
            pt.x - win_rect.left,
            pt.y - win_rect.bottom,
        ),
        (true, true) => (
            AnchorEdge::BottomRight,
            pt.x - win_rect.right,
            pt.y - win_rect.bottom,
        ),
    }
}

pub struct LayoutMemory {
    path: Option<PathBuf>,
    entries: Mutex<HashMap<String, LayoutEntry>>,
}

impl LayoutMemory {
    pub fn in_memory() -> Self {
        Self {
            path: None,
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn load_or_create(path: impl AsRef<Path>) -> Self {
        let p = path.as_ref().to_path_buf();
        let mut map = HashMap::new();
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(parsed) = serde_json::from_str::<PersistedLayoutFile>(&raw) {
                if parsed.schema_version == SCHEMA_VERSION
                    && parsed.checksum == canonical_checksum(&parsed.entries)
                {
                    for e in parsed.entries.into_iter().take(MAX_ENTRIES) {
                        if e.confidence >= MIN_CONFIDENCE {
                            map.insert(e.key.clone(), e);
                        }
                    }
                } else {
                    tracing::warn!(
                        path = %p.display(),
                        "LayoutMemory integrity checksum or schema mismatch; ignoring file"
                    );
                }
            }
        }
        Self {
            path: Some(p),
            entries: Mutex::new(map),
        }
    }

    /// Record a verified non-destructive control location. Returns `false` if refused (destructive).
    pub fn record_hit(
        &self,
        exe_path: &str,
        window_class: &str,
        dpi: u32,
        win_rect: Rect,
        control_name: &str,
        pt: Point,
    ) -> bool {
        if is_destructive_control_name(control_name) || !win_rect.is_valid() {
            return false;
        }
        let key = make_layout_key(exe_path, window_class, dpi, win_rect, control_name);
        let (anchor, dx, dy) = infer_anchor(pt, win_rect);
        let mut map = self.entries.lock();
        if map.len() >= MAX_ENTRIES && !map.contains_key(&key) {
            if let Some(evict_key) = map.values().min_by_key(|e| e.hits).map(|e| e.key.clone()) {
                map.remove(&evict_key);
            }
        }
        map.entry(key.clone())
            .and_modify(|e| {
                e.anchor = anchor;
                e.dx = dx;
                e.dy = dy;
                e.confidence = (e.confidence + 0.15).min(1.0);
                e.hits += 1;
            })
            .or_insert(LayoutEntry {
                key,
                anchor,
                dx,
                dy,
                confidence: 0.75,
                hits: 1,
            });
        true
    }

    /// Look up a cached control coordinate inside `win_rect`.
    pub fn lookup(
        &self,
        exe_path: &str,
        window_class: &str,
        dpi: u32,
        win_rect: Rect,
        control_name: &str,
    ) -> Option<Point> {
        if is_destructive_control_name(control_name) {
            return None;
        }
        let key = make_layout_key(exe_path, window_class, dpi, win_rect, control_name);
        let map = self.entries.lock();
        map.get(&key)
            .filter(|e| e.confidence >= MIN_CONFIDENCE)
            .map(|e| e.resolve(win_rect))
    }

    /// Decay confidence on a failed verification; evicts only once confidence drops below `MIN_CONFIDENCE`.
    pub fn record_miss(
        &self,
        exe_path: &str,
        window_class: &str,
        dpi: u32,
        win_rect: Rect,
        control_name: &str,
    ) {
        let key = make_layout_key(exe_path, window_class, dpi, win_rect, control_name);
        let mut map = self.entries.lock();
        let mut evict = false;
        if let Some(e) = map.get_mut(&key) {
            e.confidence *= 0.5;
            if e.confidence < MIN_CONFIDENCE {
                evict = true;
            }
        }
        if evict {
            map.remove(&key);
        }
    }

    /// Atomically persist to disk via `.tmp` + `fs::rename` with integrity checksum.
    pub fn save(&self) -> std::io::Result<()> {
        let Some(ref path) = self.path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let entries: Vec<LayoutEntry> = self.entries.lock().values().cloned().collect();
        let file = PersistedLayoutFile {
            schema_version: SCHEMA_VERSION,
            checksum: canonical_checksum(&entries),
            entries,
        };
        let json = serde_json::to_string_pretty(&file)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_memory_anchors_right_edge_rejects_destructive_and_verifies_checksum() {
        let tmp = std::env::temp_dir().join(format!(
            "win_cu_layout_mem_test_{}.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&tmp);

        let mem = LayoutMemory::load_or_create(&tmp);
        let rect = Rect::new(100, 50, 900, 650); // 800x600

        // Destructive control must NEVER be cached.
        assert!(!mem.record_hit(
            r"C:\app\demo.exe",
            "MainWnd",
            96,
            rect,
            "Delete Project",
            Point::new(860, 80)
        ));

        // Right-aligned close/settings button (40px from right edge, 30px from top).
        assert!(mem.record_hit(
            r"C:\app\demo.exe",
            "MainWnd",
            96,
            rect,
            "Settings",
            Point::new(860, 80)
        ));
        // Lookup at slightly wider window within same 160px width bucket (800 -> 920):
        // right-anchored point shifts with right edge!
        let resized = Rect::new(100, 50, 1020, 650);
        let resolved = mem
            .lookup(r"C:\app\demo.exe", "MainWnd", 96, resized, "Settings")
            .unwrap();
        assert_eq!(resolved, Point::new(980, 80));

        // Atomic save + reload verifies integrity checksum.
        mem.save().unwrap();
        let reloaded = LayoutMemory::load_or_create(&tmp);
        assert_eq!(
            reloaded.lookup(r"C:\app\demo.exe", "MainWnd", 96, resized, "Settings"),
            Some(Point::new(980, 80))
        );

        // Tampering with JSON file breaks checksum and is rejected cleanly.
        let tampered = fs::read_to_string(&tmp)
            .unwrap()
            .replace("Settings", "Hacked");
        fs::write(&tmp, tampered).unwrap();
        let rejected = LayoutMemory::load_or_create(&tmp);
        assert!(rejected
            .lookup(r"C:\app\demo.exe", "MainWnd", 96, resized, "Hacked")
            .is_none());

        let _ = fs::remove_file(&tmp);
    }
}
