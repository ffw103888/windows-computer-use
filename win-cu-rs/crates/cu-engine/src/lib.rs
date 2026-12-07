//! `cu-engine`: Central `DesktopEngine` orchestrating `cu-core` and `cu-perception`.

pub mod engine;

pub use engine::{parse_hotkey, set_image_from_png_file, DesktopEngine};
