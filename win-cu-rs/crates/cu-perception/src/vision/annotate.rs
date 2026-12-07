//! Dependency-free Set-of-Marks (SoM) frame annotation.
//!
//! Draws numbered red boxes around UIA elements and an optional normalized
//! `0..=1000` 10x10 grid directly into an RGBA capture buffer. The tiny 5x7
//! bitmap font is embedded here so annotating screenshots does not require a
//! font rasterizer or any additional dependency.

use image::{Rgba, RgbaImage};

use cu_core::geometry::Rect;

use crate::types::UIElement;

const BOX_COLOR: Rgba<u8> = Rgba([255, 36, 36, 255]);
const TAG_TEXT_COLOR: Rgba<u8> = Rgba([255, 255, 255, 255]);
const GRID_COLOR: Rgba<u8> = Rgba([0, 220, 255, 34]);
const BORDER_PX: i32 = 2;
const GLYPH_W: i32 = 5;
const GLYPH_H: i32 = 7;
const GLYPH_GAP: i32 = 1;
const TAG_PAD_X: i32 = 2;
const TAG_PAD_Y: i32 = 1;

fn clamp_to_i32(v: i64, lo: i32, hi: i32) -> i32 {
    v.clamp(lo as i64, hi as i64) as i32
}

fn blend_pixel(img: &mut RgbaImage, x: i32, y: i32, color: Rgba<u8>) {
    if x < 0 || y < 0 || x >= img.width() as i32 || y >= img.height() as i32 {
        return;
    }
    let alpha = color[3] as u32;
    if alpha == 0 {
        return;
    }
    let px = img.get_pixel_mut(x as u32, y as u32);
    if alpha >= 255 {
        *px = color;
        return;
    }
    let inv_alpha = 255 - alpha;
    for channel in 0..3 {
        px[channel] =
            ((px[channel] as u32 * inv_alpha + color[channel] as u32 * alpha) / 255) as u8;
    }
    px[3] = (alpha + px[3] as u32 * inv_alpha / 255).min(255) as u8;
}

fn draw_hline(img: &mut RgbaImage, x1: i32, x2: i32, y: i32, color: Rgba<u8>) {
    if y < 0 || y >= img.height() as i32 {
        return;
    }
    let xa = x1.clamp(0, img.width() as i32);
    let xb = x2.clamp(0, img.width() as i32);
    for x in xa..xb {
        blend_pixel(img, x, y, color);
    }
}

fn draw_vline(img: &mut RgbaImage, x: i32, y1: i32, y2: i32, color: Rgba<u8>) {
    if x < 0 || x >= img.width() as i32 {
        return;
    }
    let ya = y1.clamp(0, img.height() as i32);
    let yb = y2.clamp(0, img.height() as i32);
    for y in ya..yb {
        blend_pixel(img, x, y, color);
    }
}

/// Draw a clipped rectangle border using exclusive right/bottom coordinates.
fn draw_rect_border(img: &mut RgbaImage, rect: Rect, color: Rgba<u8>, thickness: i32) {
    if !rect.is_valid() || thickness <= 0 {
        return;
    }
    for inset in 0..thickness {
        let top = rect.top + inset;
        let bottom = rect.bottom - 1 - inset;
        let left = rect.left + inset;
        let right = rect.right - 1 - inset;
        if top < rect.bottom {
            draw_hline(img, rect.left, rect.right, top, color);
        }
        if bottom >= rect.top {
            draw_hline(img, rect.left, rect.right, bottom, color);
        }
        if left < rect.right {
            draw_vline(img, left, rect.top, rect.bottom, color);
        }
        if right >= rect.left {
            draw_vline(img, right, rect.top, rect.bottom, color);
        }
    }
}

fn glyph_rows(ch: char) -> Option<[u8; 7]> {
    match ch {
        '0' => Some([0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E]),
        '1' => Some([0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E]),
        '2' => Some([0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F]),
        '3' => Some([0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E]),
        '4' => Some([0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02]),
        '5' => Some([0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E]),
        '6' => Some([0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E]),
        '7' => Some([0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08]),
        '8' => Some([0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E]),
        '9' => Some([0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C]),
        '[' => Some([0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E]),
        ']' => Some([0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E]),
        _ => None,
    }
}

fn draw_glyph(img: &mut RgbaImage, x: i32, y: i32, ch: char, color: Rgba<u8>) {
    let Some(rows) = glyph_rows(ch) else {
        return;
    };
    for (row, bits) in rows.iter().enumerate() {
        for col in 0..GLYPH_W {
            if bits & (1 << (GLYPH_W - 1 - col)) != 0 {
                blend_pixel(img, x + col, y + row as i32, color);
            }
        }
    }
}

fn draw_tag_text(img: &mut RgbaImage, x: i32, y: i32, text: &str, color: Rgba<u8>) {
    let mut cursor = x;
    for ch in text.chars() {
        draw_glyph(img, cursor, y, ch, color);
        cursor += GLYPH_W + GLYPH_GAP;
    }
}

fn fill_rect(img: &mut RgbaImage, left: i32, top: i32, right: i32, bottom: i32, color: Rgba<u8>) {
    for y in top..bottom {
        draw_hline(img, left, right, y, color);
    }
}

fn draw_element_tag(img: &mut RgbaImage, element_rect: Rect, element_id: u32) {
    let text = format!("[{element_id}]");
    let chars = text.chars().count() as i32;
    let text_w = chars * GLYPH_W + (chars - 1).max(0) * GLYPH_GAP;
    let tag_w = text_w + TAG_PAD_X * 2;
    let tag_h = GLYPH_H + TAG_PAD_Y * 2;
    let max_x = (img.width() as i32 - tag_w).max(0);
    let max_y = (img.height() as i32 - tag_h).max(0);
    let x = element_rect.left.clamp(0, max_x);
    let y = element_rect.top.clamp(0, max_y);

    fill_rect(img, x, y, x + tag_w, y + tag_h, BOX_COLOR);
    draw_tag_text(img, x + TAG_PAD_X, y + TAG_PAD_Y, &text, TAG_TEXT_COLOR);
}

fn draw_grid_lines(img: &mut RgbaImage) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    if w <= 1 || h <= 1 {
        return;
    }
    for step in 0..=10 {
        let x = ((w - 1) as f64 * step as f64 / 10.0).round() as i32;
        let y = ((h - 1) as f64 * step as f64 / 10.0).round() as i32;
        draw_vline(img, x, 0, h, GRID_COLOR);
        draw_hline(img, 0, w, y, GRID_COLOR);
    }
}

/// Annotate an RGBA capture in-place.
///
/// `capture_rect` is the physical screen rectangle represented by `rgba`, while
/// `elements` use physical screen coordinates. Element boxes are translated into
/// capture-local pixels and clipped safely to the image bounds. When `draw_som`
/// is true, each valid intersecting element receives a 2px red border and a
/// compact `[id]` tag near its top-left corner. When `draw_grid` is true, subtle
/// normalized 10x10 grid lines are blended beneath the element boxes.
pub fn annotate_frame(
    rgba: &mut RgbaImage,
    capture_rect: Rect,
    elements: &[UIElement],
    draw_som: bool,
    draw_grid: bool,
) {
    if draw_grid {
        draw_grid_lines(rgba);
    }
    if !draw_som {
        return;
    }

    let img_w = rgba.width() as i32;
    let img_h = rgba.height() as i32;
    for element in elements {
        if !element.rect.is_valid() {
            continue;
        }
        let local_left = element.rect.left as i64 - capture_rect.left as i64;
        let local_top = element.rect.top as i64 - capture_rect.top as i64;
        let local_right = element.rect.right as i64 - capture_rect.left as i64;
        let local_bottom = element.rect.bottom as i64 - capture_rect.top as i64;
        let clipped = Rect::new(
            clamp_to_i32(local_left, 0, img_w),
            clamp_to_i32(local_top, 0, img_h),
            clamp_to_i32(local_right, 0, img_w),
            clamp_to_i32(local_bottom, 0, img_h),
        );
        if !clipped.is_valid() {
            continue;
        }
        draw_rect_border(rgba, clipped, BOX_COLOR, BORDER_PX);
        draw_element_tag(rgba, clipped, element.element_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(id: u32, rect: Rect) -> UIElement {
        UIElement {
            element_id: id,
            control_type: "Button".into(),
            short_type: "btn".into(),
            name: format!("element {id}"),
            automation_id: String::new(),
            help_text: String::new(),
            value: None,
            rect,
            is_enabled: true,
            is_offscreen: false,
            is_keyboard_focusable: true,
            depth: 0,
            is_popup: false,
        }
    }

    #[test]
    fn annotate_frame_draws_boxes_and_grid_with_out_of_bounds_rects() {
        let mut img = RgbaImage::from_pixel(200, 120, Rgba([8, 8, 8, 255]));
        let capture = Rect::new(1_000, 500, 1_200, 620);
        let elements = vec![
            element(1, Rect::new(1_010, 510, 1_050, 550)),
            element(23, Rect::new(980, 500, 1_020, 530)),
            element(999, Rect::new(1_180, 600, 1_250, 700)),
            element(1000, Rect::new(2_000, 900, 2_100, 1_000)),
        ];

        annotate_frame(&mut img, capture, &elements, true, true);

        let red_pixels = img
            .pixels()
            .filter(|p| p[0] > 180 && p[1] < 100 && p[2] < 100)
            .count();
        let changed_pixels = img.pixels().filter(|p| **p != Rgba([8, 8, 8, 255])).count();
        assert!(
            red_pixels > 20,
            "expected visible red SoM box pixels, got {red_pixels}"
        );
        assert!(
            changed_pixels > red_pixels,
            "expected grid pixels in addition to red boxes"
        );
    }

    #[test]
    fn glyph_font_covers_tag_characters() {
        for ch in "[]0123456789".chars() {
            assert!(glyph_rows(ch).is_some(), "missing glyph for {ch}");
        }
    }
}
