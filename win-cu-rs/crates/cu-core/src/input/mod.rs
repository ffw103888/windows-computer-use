//! Deterministic RAII input subsystem (`InputGuard`, keyboard, mouse, clipboard).

pub mod clipboard;
pub mod guard;
pub mod keyboard;
pub mod mouse;

pub use clipboard::ClipboardSnapshot;
pub use guard::{HeldKey, InputGuard, KeyHold};
pub use mouse::MouseButton;
