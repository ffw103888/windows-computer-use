//! Four-space coordinate geometry (`Last`, `Window`, `Desktop`, `Px`).

use serde::{Deserialize, Serialize};

use crate::error::{CuError, CuResult};

/// Physical pixel point in virtual desktop screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// Normalized `0..=1000` coordinate point relative to a container `Rect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormPoint {
    pub x: i32,
    pub y: i32,
}

impl NormPoint {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// Physical pixel rectangle (top-left origin, right/bottom exclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn is_valid(&self) -> bool {
        self.right > self.left && self.bottom > self.top
    }

    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    pub fn area(&self) -> i64 {
        self.width() as i64 * self.height() as i64
    }

    pub fn center(&self) -> Point {
        Point {
            x: (self.left + self.right) / 2,
            y: (self.top + self.bottom) / 2,
        }
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.left && p.x < self.right && p.y >= self.top && p.y < self.bottom
    }

    pub fn intersects(&self, other: Rect) -> bool {
        !(self.right <= other.left
            || self.left >= other.right
            || self.bottom <= other.top
            || self.top >= other.bottom)
    }

    pub fn clip(&self, bounds: Rect) -> Rect {
        Rect {
            left: self.left.max(bounds.left),
            top: self.top.max(bounds.top),
            right: self.right.min(bounds.right),
            bottom: self.bottom.min(bounds.bottom),
        }
    }

    /// Physical screen pixel -> normalized `0..=1000` relative to `self`.
    pub fn point_to_normalized(&self, p: Point) -> NormPoint {
        let w = self.width().max(1) as f64;
        let h = self.height().max(1) as f64;
        let nx = ((p.x - self.left) as f64 * 1000.0 / w).round() as i32;
        let ny = ((p.y - self.top) as f64 * 1000.0 / h).round() as i32;
        NormPoint {
            x: nx.clamp(0, 1000),
            y: ny.clamp(0, 1000),
        }
    }

    /// Normalized `0..=1000` -> physical screen pixel inside `self`.
    pub fn normalized_to_point(&self, n: NormPoint) -> Point {
        let nx = n.x.clamp(0, 1000) as f64 / 1000.0;
        let ny = n.y.clamp(0, 1000) as f64 / 1000.0;
        let span_x = (self.width() - 1).max(0) as f64;
        let span_y = (self.height() - 1).max(0) as f64;
        Point {
            x: self.left + (nx * span_x).round() as i32,
            y: self.top + (ny * span_y).round() as i32,
        }
    }

    /// Convert a normalized sub-rectangle `[x1, y1, x2, y2]` (`0..=1000`) into physical pixels.
    pub fn normalized_to_subrect(&self, x1: f64, y1: f64, x2: f64, y2: f64) -> Rect {
        let nx1 = x1.min(x2).clamp(0.0, 1000.0);
        let nx2 = x1.max(x2).clamp(0.0, 1000.0);
        let ny1 = y1.min(y2).clamp(0.0, 1000.0);
        let ny2 = y1.max(y2).clamp(0.0, 1000.0);
        let w = self.width() as f64;
        let h = self.height() as f64;
        let left = self.left + (nx1 / 1000.0 * w).round() as i32;
        let top = self.top + (ny1 / 1000.0 * h).round() as i32;
        let right = (self.left + (nx2 / 1000.0 * w).round() as i32).max(left + 1);
        let bottom = (self.top + (ny2 / 1000.0 * h).round() as i32).max(top + 1);
        Rect::new(left, top, right, bottom)
    }
}

/// Explicit coordinate space selector (matches Python `space` parameter).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Space {
    /// `0..=1000` relative to latest `observe()` capture rect.
    Last,
    /// `0..=1000` relative to active target window's clean base rect (immune to ROI/tooltips).
    Window,
    /// `0..=1000` relative to primary desktop monitor rect.
    Desktop,
    /// Raw physical screen pixels.
    Px,
}

/// Holds reference rects for resolving coordinates across all 4 spaces.
#[derive(Debug, Clone)]
pub struct CoordContext {
    pub last_rect: Option<Rect>,
    pub window_rect: Option<Rect>,
    pub desktop_rect: Rect,
}

impl CoordContext {
    pub fn new(desktop_rect: Rect) -> Self {
        Self {
            last_rect: None,
            window_rect: None,
            desktop_rect,
        }
    }

    /// Resolve a point in any `Space` into physical screen pixels.
    pub fn resolve(&self, space: Space, p: Point) -> CuResult<Point> {
        match space {
            Space::Px => Ok(p),
            Space::Desktop => Ok(self
                .desktop_rect
                .normalized_to_point(NormPoint::new(p.x, p.y))),
            Space::Window => self
                .window_rect
                .ok_or_else(|| CuError::Geometry("window_rect is not set".into()))
                .map(|r| r.normalized_to_point(NormPoint::new(p.x, p.y))),
            Space::Last => self
                .last_rect
                .ok_or_else(|| CuError::Geometry("last_rect is not set".into()))
                .map(|r| r.normalized_to_point(NormPoint::new(p.x, p.y))),
        }
    }

    /// Resolve a normalized region `[x1, y1, x2, y2]` in `Space` into physical pixels.
    pub fn resolve_region(
        &self,
        space: Space,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
    ) -> CuResult<Rect> {
        match space {
            Space::Px => Ok(Rect::new(
                x1.min(x2).round() as i32,
                y1.min(y2).round() as i32,
                x1.max(x2).round() as i32,
                y1.max(y2).round() as i32,
            )),
            Space::Desktop => Ok(self.desktop_rect.normalized_to_subrect(x1, y1, x2, y2)),
            Space::Window => self
                .window_rect
                .ok_or_else(|| CuError::Geometry("window_rect is not set".into()))
                .map(|r| r.normalized_to_subrect(x1, y1, x2, y2)),
            Space::Last => self
                .last_rect
                .ok_or_else(|| CuError::Geometry("last_rect is not set".into()))
                .map(|r| r.normalized_to_subrect(x1, y1, x2, y2)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_normalized_roundtrip() {
        let r = Rect::new(100, 50, 1100, 1050); // 1000x1000
        assert_eq!(r.width(), 1000);
        assert_eq!(r.height(), 1000);
        assert_eq!(r.center(), Point::new(600, 550));

        let np = r.point_to_normalized(Point::new(600, 550));
        assert_eq!(np, NormPoint::new(500, 500));

        let p = r.normalized_to_point(NormPoint::new(0, 0));
        assert_eq!(p, Point::new(100, 50));

        let p_end = r.normalized_to_point(NormPoint::new(1000, 1000));
        assert_eq!(p_end, Point::new(1099, 1049));
    }

    #[test]
    fn coord_context_spaces() {
        let mut ctx = CoordContext::new(Rect::new(0, 0, 1920, 1080));
        assert_eq!(
            ctx.resolve(Space::Px, Point::new(333, 444)).unwrap(),
            Point::new(333, 444)
        );
        assert!(ctx.resolve(Space::Window, Point::new(500, 500)).is_err());

        ctx.window_rect = Some(Rect::new(200, 100, 1200, 900));
        ctx.last_rect = Some(Rect::new(300, 200, 500, 400));
        let win_mid = ctx.resolve(Space::Window, Point::new(500, 500)).unwrap();
        let last_mid = ctx.resolve(Space::Last, Point::new(500, 500)).unwrap();
        assert_eq!(win_mid, Point::new(700, 500));
        assert_eq!(last_mid, Point::new(400, 300));
    }
}
