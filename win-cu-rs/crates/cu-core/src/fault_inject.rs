//! Compile-time gated Fault Injection hooks & Windows resource counters (`v1.7.0`).
//!
//! Per Fable 5.2's v2.0.0 specification:
//! - Five programmable fault injection points:
//!   1. `capture_black_frame` (`WIN_CU_INJECT_CAPTURE_BLACK_FRAME`)
//!   2. `worker_hang` (`WIN_CU_INJECT_WORKER_HANG_MS`)
//!   3. `foreground_steal` (`WIN_CU_INJECT_FOREGROUND_STEAL`)
//!   4. `nm_port_disconnect` (`WIN_CU_INJECT_NM_PORT_DISCONNECT`)
//!   5. `cdp_detach` (`WIN_CU_INJECT_CDP_DETACH`)
//! - **Release build invariant**: When compiled without `debug_assertions`, `test`, or
//!   `feature = "fault-injection"`, EVERY hook compiles to an unconditional `const fn` returning
//!   `false` / `None`, leaving zero fault-injection branches in production `win-cu-mcp.exe`.

use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

/// Query the live OS kernel handle count for the current process via `GetProcessHandleCount`.
/// Used by SLO soak benchmarks to prove `handle_growth == 0` across 1,000+ transactions.
pub fn current_process_handle_count() -> Option<u32> {
    let mut count = 0u32;
    unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count).ok()? };
    Some(count)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultPoint {
    CaptureBlackFrame,
    WorkerHang,
    ForegroundSteal,
    NmPortDisconnect,
    CdpDetach,
}

#[cfg(any(debug_assertions, test, feature = "fault-injection"))]
mod imp {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    static CAPTURE_BLACK_FRAME: AtomicBool = AtomicBool::new(false);
    static WORKER_HANG_MS: AtomicU64 = AtomicU64::new(0);
    static FOREGROUND_STEAL: AtomicBool = AtomicBool::new(false);
    static NM_PORT_DISCONNECT: AtomicBool = AtomicBool::new(false);
    static CDP_DETACH: AtomicBool = AtomicBool::new(false);

    fn env_flag(name: &str) -> bool {
        std::env::var(name)
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false)
    }

    pub const fn is_compiled_in() -> bool {
        true
    }

    pub fn set_capture_black_frame(enabled: bool) {
        CAPTURE_BLACK_FRAME.store(enabled, Ordering::SeqCst);
    }

    pub fn set_worker_hang_ms(ms: u64) {
        WORKER_HANG_MS.store(ms, Ordering::SeqCst);
    }

    pub fn set_foreground_steal(enabled: bool) {
        FOREGROUND_STEAL.store(enabled, Ordering::SeqCst);
    }

    pub fn set_nm_port_disconnect(enabled: bool) {
        NM_PORT_DISCONNECT.store(enabled, Ordering::SeqCst);
    }

    pub fn set_cdp_detach(enabled: bool) {
        CDP_DETACH.store(enabled, Ordering::SeqCst);
    }

    pub fn reset_all() {
        CAPTURE_BLACK_FRAME.store(false, Ordering::SeqCst);
        WORKER_HANG_MS.store(0, Ordering::SeqCst);
        FOREGROUND_STEAL.store(false, Ordering::SeqCst);
        NM_PORT_DISCONNECT.store(false, Ordering::SeqCst);
        CDP_DETACH.store(false, Ordering::SeqCst);
    }

    pub fn capture_black_frame() -> bool {
        CAPTURE_BLACK_FRAME.load(Ordering::SeqCst) || env_flag("WIN_CU_INJECT_CAPTURE_BLACK_FRAME")
    }

    pub fn worker_hang_ms() -> Option<u64> {
        let v = WORKER_HANG_MS.load(Ordering::SeqCst);
        if v > 0 {
            return Some(v);
        }
        std::env::var("WIN_CU_INJECT_WORKER_HANG_MS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&ms| ms > 0)
    }

    pub fn foreground_steal() -> bool {
        FOREGROUND_STEAL.load(Ordering::SeqCst) || env_flag("WIN_CU_INJECT_FOREGROUND_STEAL")
    }

    pub fn nm_port_disconnect() -> bool {
        NM_PORT_DISCONNECT.load(Ordering::SeqCst) || env_flag("WIN_CU_INJECT_NM_PORT_DISCONNECT")
    }

    pub fn cdp_detach() -> bool {
        CDP_DETACH.load(Ordering::SeqCst) || env_flag("WIN_CU_INJECT_CDP_DETACH")
    }
}

#[cfg(not(any(debug_assertions, test, feature = "fault-injection")))]
mod imp {
    pub const fn is_compiled_in() -> bool {
        false
    }
    pub const fn set_capture_black_frame(_enabled: bool) {}
    pub const fn set_worker_hang_ms(_ms: u64) {}
    pub const fn set_foreground_steal(_enabled: bool) {}
    pub const fn set_nm_port_disconnect(_enabled: bool) {}
    pub const fn set_cdp_detach(_enabled: bool) {}
    pub const fn reset_all() {}
    pub const fn capture_black_frame() -> bool {
        false
    }
    pub const fn worker_hang_ms() -> Option<u64> {
        None
    }
    pub const fn foreground_steal() -> bool {
        false
    }
    pub const fn nm_port_disconnect() -> bool {
        false
    }
    pub const fn cdp_detach() -> bool {
        false
    }
}

pub use imp::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fault_injection_all_five_points_toggle_and_reset() {
        assert!(is_compiled_in());
        reset_all();
        assert!(!capture_black_frame());
        assert_eq!(worker_hang_ms(), None);
        assert!(!foreground_steal());
        assert!(!nm_port_disconnect());
        assert!(!cdp_detach());

        set_capture_black_frame(true);
        set_worker_hang_ms(4500);
        set_foreground_steal(true);
        set_nm_port_disconnect(true);
        set_cdp_detach(true);

        assert!(capture_black_frame());
        assert_eq!(worker_hang_ms(), Some(4500));
        assert!(foreground_steal());
        assert!(nm_port_disconnect());
        assert!(cdp_detach());

        reset_all();
        assert!(!capture_black_frame());
        assert_eq!(worker_hang_ms(), None);
        assert!(!foreground_steal());
        assert!(!nm_port_disconnect());
        assert!(!cdp_detach());
    }

    #[test]
    fn process_handle_count_is_positive() {
        let count = current_process_handle_count().expect("GetProcessHandleCount");
        assert!(count > 0);
    }
}
