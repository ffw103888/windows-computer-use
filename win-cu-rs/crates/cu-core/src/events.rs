//! Lightweight event-driven desktop monitor via `SetWinEventHook` (`WINEVENT_OUTOFCONTEXT`).
//!
//! Subscribes to `EVENT_SYSTEM_FOREGROUND` and `EVENT_OBJECT_DESTROY` on a dedicated Win32
//! message-pump thread (zero tokio) so caches such as `AdaptiveUiaCache` can invalidate
//! immediately when windows switch focus or close, rather than waiting for passive TTL expiry.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use parking_lot::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetWindowThreadProcessId, MsgWaitForMultipleObjectsEx, PeekMessageW,
    PostThreadMessageW, TranslateMessage, EVENT_OBJECT_DESTROY, EVENT_SYSTEM_FOREGROUND, MSG,
    MWMO_INPUTAVAILABLE, OBJID_WINDOW, PM_REMOVE, QS_ALLINPUT, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_QUIT,
};

use crate::error::{CuError, CuResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopEvent {
    ForegroundChanged { pid: u32, hwnd: isize },
    WindowDestroyed { pid: u32, hwnd: isize },
}

type EventCallback = Arc<dyn Fn(DesktopEvent) + Send + Sync>;

static CALLBACK_SLOT: Mutex<Option<EventCallback>> = Mutex::new(None);
static FOREGROUND_EVENTS: AtomicU64 = AtomicU64::new(0);
static DESTROY_EVENTS: AtomicU64 = AtomicU64::new(0);

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if hwnd.0.is_null() || id_object != OBJID_WINDOW.0 || id_child != 0 {
        return;
    }
    let mut pid: u32 = 0;
    let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    let raw_hwnd = hwnd.0 as isize;
    let ev = match event {
        EVENT_SYSTEM_FOREGROUND => {
            FOREGROUND_EVENTS.fetch_add(1, Ordering::Relaxed);
            DesktopEvent::ForegroundChanged {
                pid,
                hwnd: raw_hwnd,
            }
        }
        EVENT_OBJECT_DESTROY => {
            DESTROY_EVENTS.fetch_add(1, Ordering::Relaxed);
            DesktopEvent::WindowDestroyed {
                pid,
                hwnd: raw_hwnd,
            }
        }
        _ => return,
    };

    // Clone Arc outside callback invocation so the lock is never held across user code.
    let cb = CALLBACK_SLOT.lock().clone();
    if let Some(f) = cb {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(ev)));
    }
}

/// RAII handle to the background `SetWinEventHook` monitor thread.
pub struct WinEventMonitor {
    stop: Arc<AtomicBool>,
    tid: Arc<AtomicU32>,
    thread: Option<JoinHandle<()>>,
}

impl WinEventMonitor {
    /// Start listening for desktop foreground & window-destroy events on a dedicated thread.
    pub fn spawn<F>(on_event: F) -> CuResult<Self>
    where
        F: Fn(DesktopEvent) + Send + Sync + 'static,
    {
        *CALLBACK_SLOT.lock() = Some(Arc::new(on_event));
        let stop = Arc::new(AtomicBool::new(false));
        let tid = Arc::new(AtomicU32::new(0));
        let stop_w = Arc::clone(&stop);
        let tid_w = Arc::clone(&tid);

        let handle = std::thread::Builder::new()
            .name("win-cu-events".into())
            .spawn(move || unsafe {
                let current_tid = windows::Win32::System::Threading::GetCurrentThreadId();
                tid_w.store(current_tid, Ordering::SeqCst);

                let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
                let h_fg = SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    None,
                    Some(win_event_proc),
                    0,
                    0,
                    flags,
                );
                let h_destroy = SetWinEventHook(
                    EVENT_OBJECT_DESTROY,
                    EVENT_OBJECT_DESTROY,
                    None,
                    Some(win_event_proc),
                    0,
                    0,
                    flags,
                );

                let mut msg = MSG::default();
                while !stop_w.load(Ordering::SeqCst) {
                    while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                        if msg.message == WM_QUIT {
                            stop_w.store(true, Ordering::SeqCst);
                            break;
                        }
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    if stop_w.load(Ordering::SeqCst) {
                        break;
                    }
                    let _ = MsgWaitForMultipleObjectsEx(None, 50, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                }

                if !h_fg.is_invalid() {
                    let _ = UnhookWinEvent(h_fg);
                }
                if !h_destroy.is_invalid() {
                    let _ = UnhookWinEvent(h_destroy);
                }
            })
            .map_err(|e| CuError::Capture(format!("failed to spawn WinEventMonitor: {e}")))?;

        Ok(Self {
            stop,
            tid,
            thread: Some(handle),
        })
    }

    pub fn stats() -> (u64, u64) {
        (
            FOREGROUND_EVENTS.load(Ordering::Relaxed),
            DESTROY_EVENTS.load(Ordering::Relaxed),
        )
    }
}

impl Drop for WinEventMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let tid = self.tid.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        *CALLBACK_SLOT.lock() = None;
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_event_monitor_spawns_and_drops_cleanly() {
        let mon = WinEventMonitor::spawn(|_ev| {}).expect("WinEventMonitor::spawn");
        std::thread::sleep(std::time::Duration::from_millis(30));
        drop(mon);
    }
}
