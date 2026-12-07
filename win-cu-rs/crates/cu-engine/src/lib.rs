//! `cu-engine`: Central `DesktopEngine` orchestrating `cu-core` and `cu-perception`.

pub mod engine;
pub mod layout_memory;

pub use engine::{parse_hotkey, set_image_from_png_file, DesktopEngine};
pub use layout_memory::{AnchorEdge, LayoutEntry, LayoutMemory};
