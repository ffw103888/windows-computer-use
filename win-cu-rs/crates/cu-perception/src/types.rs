//! Shared perception types (`UIElement`, `TextMatch`, `IconMatch`).

use cu_core::geometry::{Point, Rect};

/// Cached Windows UI Automation control node.
#[derive(Debug, Clone)]
pub struct UIElement {
    pub element_id: u32,
    pub control_type: String,
    pub short_type: String,
    pub name: String,
    pub automation_id: String,
    pub help_text: String,
    pub value: Option<String>,
    pub rect: Rect,
    pub is_enabled: bool,
    pub is_offscreen: bool,
    pub is_keyboard_focusable: bool,
    pub depth: u32,
    pub is_popup: bool,
}

impl UIElement {
    pub fn center(&self) -> Point {
        self.rect.center()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchSource {
    Uia,
    Ocr,
}

/// Text match returned by hybrid UIA + WinRT OCR search.
#[derive(Debug, Clone)]
pub struct TextMatch {
    pub text: String,
    pub line_text: String,
    pub rect: Rect,
    pub screen_center: Point,
    pub source: MatchSource,
    pub confidence: f32,
}

/// Icon template match returned by rayon-accelerated ZNCC matching.
#[derive(Debug, Clone)]
pub struct IconMatch {
    pub rect: Rect,
    pub screen_center: Point,
    pub score: f32,
    pub scale: f32,
}
