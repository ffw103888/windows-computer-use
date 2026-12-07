//! Deterministic RAII `InputGuard` & `KeyHold` anti-stuck-key engine.
//!
//! Every held key or mouse button returns a `KeyHold` token whose `Drop` implementation
//! guarantees LIFO release even when an operation returns `Err` or panics inside `catch_unwind`.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use parking_lot::Mutex;

use crate::error::{CuError, CuResult};
use crate::input::{keyboard, mouse};
use crate::safety;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldKey {
    Key(u16),
    MouseLeft,
    MouseRight,
    MouseMiddle,
}

/// Pluggable low-level injector so unit tests can verify LIFO & panic-Drop without touching real OS input.
pub(crate) trait KeyBackend: Send + Sync {
    fn send_down(&self, key: HeldKey) -> CuResult<()>;
    fn send_up(&self, key: HeldKey) -> CuResult<()>;
}

struct Win32KeyBackend;

impl KeyBackend for Win32KeyBackend {
    fn send_down(&self, key: HeldKey) -> CuResult<()> {
        match key {
            HeldKey::Key(vk) => keyboard::send_vk_down(vk),
            HeldKey::MouseLeft => mouse::send_mouse_button(mouse::MouseButton::Left, true),
            HeldKey::MouseRight => mouse::send_mouse_button(mouse::MouseButton::Right, true),
            HeldKey::MouseMiddle => mouse::send_mouse_button(mouse::MouseButton::Middle, true),
        }
    }

    fn send_up(&self, key: HeldKey) -> CuResult<()> {
        match key {
            HeldKey::Key(vk) => keyboard::send_vk_up(vk),
            HeldKey::MouseLeft => mouse::send_mouse_button(mouse::MouseButton::Left, false),
            HeldKey::MouseRight => mouse::send_mouse_button(mouse::MouseButton::Right, false),
            HeldKey::MouseMiddle => mouse::send_mouse_button(mouse::MouseButton::Middle, false),
        }
    }
}

struct InputGuardInner {
    held: Mutex<Vec<HeldKey>>,
    poisoned: AtomicBool,
    emergency: AtomicBool,
    backend: Arc<dyn KeyBackend>,
    check_physical_kill: bool,
}

impl InputGuardInner {
    fn new(backend: Arc<dyn KeyBackend>, check_physical_kill: bool) -> Self {
        Self {
            held: Mutex::new(Vec::new()),
            poisoned: AtomicBool::new(false),
            emergency: AtomicBool::new(false),
            backend,
            check_physical_kill,
        }
    }

    fn press(&self, key: HeldKey) -> CuResult<()> {
        if self.emergency.load(Ordering::SeqCst) {
            return Err(CuError::EmergencyStop("emergency flag set".into()));
        }
        if self.poisoned.load(Ordering::SeqCst) {
            return Err(CuError::GuardPoisoned);
        }
        // Hold the lock across send_down + push so concurrent release_all() cannot clear the
        // vec before send_down completes and leave an untracked stuck key.
        let mut held = self.held.lock();
        if self.emergency.load(Ordering::SeqCst) {
            return Err(CuError::EmergencyStop("emergency flag set".into()));
        }
        self.backend.send_down(key)?;
        held.push(key);
        Ok(())
    }

    fn release(&self, key: HeldKey) {
        // Remove under lock, drop lock before SendInput so hooks/kill-switches never deadlock.
        let removed = {
            let mut held = self.held.lock();
            if let Some(pos) = held.iter().rposition(|k| *k == key) {
                held.remove(pos);
                true
            } else {
                false
            }
        };
        if removed && self.backend.send_up(key).is_err() {
            // Re-record the unreleased key so a subsequent release_all() can retry cleanup.
            self.held.lock().push(key);
            self.poisoned.store(true, Ordering::SeqCst);
        }
    }

    fn release_all(&self) -> usize {
        // Drain in LIFO order under lock, then send key-up events outside the lock.
        let to_release: Vec<HeldKey> = {
            let mut held = self.held.lock();
            let mut v = Vec::with_capacity(held.len());
            while let Some(k) = held.pop() {
                v.push(k);
            }
            v
        };
        let mut released = 0usize;
        let mut failed = Vec::new();
        for key in to_release {
            if self.backend.send_up(key).is_ok() {
                released += 1;
            } else {
                failed.push(key);
                self.poisoned.store(true, Ordering::SeqCst);
            }
        }
        if !failed.is_empty() {
            // Preserve failed keys in original stack order for future retry/diagnostics.
            let mut held = self.held.lock();
            for key in failed.into_iter().rev() {
                held.push(key);
            }
        }
        released
    }
}

/// RAII token for a single held key or mouse button. Automatically releases on `Drop`.
pub struct KeyHold {
    key: HeldKey,
    guard: Arc<InputGuardInner>,
}

impl Drop for KeyHold {
    fn drop(&mut self) {
        self.guard.release(self.key);
    }
}

/// Global input guard tracking all pressed keys/buttons with LIFO release & emergency stop.
#[derive(Clone)]
pub struct InputGuard {
    inner: Arc<InputGuardInner>,
}

impl Default for InputGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl InputGuard {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(InputGuardInner::new(Arc::new(Win32KeyBackend), true)),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_backend(backend: Arc<dyn KeyBackend>) -> Self {
        Self {
            inner: Arc::new(InputGuardInner::new(backend, false)),
        }
    }

    /// Press a key/mouse button and return an RAII `KeyHold` that releases it on `Drop`.
    pub fn press(&self, key: HeldKey) -> CuResult<KeyHold> {
        self.check_emergency()?;
        self.inner.press(key)?;
        Ok(KeyHold {
            key,
            guard: Arc::clone(&self.inner),
        })
    }

    /// Release all currently held keys in strict LIFO order. Returns number released.
    pub fn release_all(&self) -> usize {
        self.inner.release_all()
    }

    /// Snapshot of currently held keys.
    pub fn held_keys(&self) -> Vec<HeldKey> {
        self.inner.held.lock().clone()
    }

    /// Check emergency stop flag and physical kill-switch.
    pub fn check_emergency(&self) -> CuResult<()> {
        if self.inner.emergency.load(Ordering::SeqCst) {
            return Err(CuError::EmergencyStop("emergency flag set".into()));
        }
        if self.inner.check_physical_kill {
            if let Some(reason) = safety::kill_switch_reason() {
                self.trigger_emergency(reason);
                return Err(CuError::EmergencyStop(reason.to_string()));
            }
        }
        Ok(())
    }

    pub fn trigger_emergency(&self, reason: &str) {
        self.inner.emergency.store(true, Ordering::SeqCst);
        self.inner.release_all();
        tracing::error!(reason, "emergency stop triggered; all held inputs released");
    }

    pub fn clear_emergency(&self) {
        self.inner.emergency.store(false, Ordering::SeqCst);
        self.inner.poisoned.store(false, Ordering::SeqCst);
    }

    pub fn is_poisoned(&self) -> bool {
        self.inner.poisoned.load(Ordering::SeqCst)
    }

    /// Run a closure under `catch_unwind`; if it panics, ensure all remaining held keys are released.
    pub fn run_guarded<F, T>(&self, f: F) -> CuResult<T>
    where
        F: FnOnce(&InputGuard) -> CuResult<T>,
    {
        match catch_unwind(AssertUnwindSafe(|| f(self))) {
            Ok(res) => res,
            Err(_) => {
                self.release_all();
                Err(CuError::EmergencyStop(
                    "panic caught inside run_guarded; all held inputs released".into(),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockBackend {
        events: Mutex<Vec<(&'static str, HeldKey)>>,
        fail_up: AtomicBool,
    }

    impl MockBackend {
        fn new() -> Self {
            Self {
                events: Mutex::new(Vec::new()),
                fail_up: AtomicBool::new(false),
            }
        }
    }

    impl KeyBackend for MockBackend {
        fn send_down(&self, key: HeldKey) -> CuResult<()> {
            self.events.lock().push(("down", key));
            Ok(())
        }
        fn send_up(&self, key: HeldKey) -> CuResult<()> {
            if self.fail_up.load(Ordering::SeqCst) {
                return Err(CuError::Win32 {
                    api: "SendInput",
                    code: 5,
                });
            }
            self.events.lock().push(("up", key));
            Ok(())
        }
    }

    #[test]
    fn raii_drops_in_lifo_order_on_panic() {
        let mock = Arc::new(MockBackend::new());
        let guard = InputGuard::with_backend(mock.clone());

        let res: CuResult<()> = guard.run_guarded(|g| {
            let _h1 = g.press(HeldKey::Key(0x11))?; // Ctrl
            let _h2 = g.press(HeldKey::Key(0x10))?; // Shift
            let _h3 = g.press(HeldKey::MouseLeft)?;
            panic!("simulated mid-drag panic");
        });

        assert!(matches!(res, Err(CuError::EmergencyStop(_))));
        assert!(guard.held_keys().is_empty());

        let events = mock.events.lock().clone();
        assert_eq!(
            events,
            vec![
                ("down", HeldKey::Key(0x11)),
                ("down", HeldKey::Key(0x10)),
                ("down", HeldKey::MouseLeft),
                ("up", HeldKey::MouseLeft),
                ("up", HeldKey::Key(0x10)),
                ("up", HeldKey::Key(0x11)),
            ]
        );
    }

    #[test]
    fn poisoned_flag_sets_on_keyup_failure() {
        let mock = Arc::new(MockBackend::new());
        let guard = InputGuard::with_backend(mock.clone());
        {
            let _h = guard.press(HeldKey::Key(0x12)).unwrap();
            mock.fail_up.store(true, Ordering::SeqCst);
        }
        assert!(guard.is_poisoned());
        assert!(matches!(
            guard.press(HeldKey::Key(0x12)),
            Err(CuError::GuardPoisoned)
        ));
    }
}
