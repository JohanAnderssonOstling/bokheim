//! Normalized page rectangles shared by annotations and PDF geometry.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct NormalizedRect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

impl NormalizedRect {
    /// Preserve source coordinates so boundary validation can reject invalid input.
    pub const fn new(left: f32, top: f32, width: f32, height: f32) -> Self {
        Self { left, top, width, height }
    }

    pub fn is_valid(self) -> bool {
        [self.left, self.top, self.width, self.height].iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v))
    }

    /// Clip calculated renderer geometry to the page.
    pub fn clamped(left: f32, top: f32, width: f32, height: f32) -> Self {
        let left = left.clamp(0.0, 1.0);
        let top = top.clamp(0.0, 1.0);
        Self { left, top, width: width.clamp(0.0, 1.0 - left), height: height.clamp(0.0, 1.0 - top) }
    }

    pub const fn left(self) -> f32 {
        self.left
    }

    pub const fn top(self) -> f32 {
        self.top
    }

    pub const fn width(self) -> f32 {
        self.width
    }

    pub const fn height(self) -> f32 {
        self.height
    }

    pub fn right(self) -> f32 {
        self.left + self.width
    }

    pub fn bottom(self) -> f32 {
        self.top + self.height
    }

    pub fn union(self, other: Self) -> Self {
        let left = self.left.min(other.left);
        let top = self.top.min(other.top);
        Self::clamped(left, top, self.right().max(other.right()) - left, self.bottom().max(other.bottom()) - top)
    }

    pub fn distance_squared(self, point: (f32, f32)) -> f32 {
        let dx = if point.0 < self.left {
            self.left - point.0
        } else if point.0 > self.right() {
            point.0 - self.right()
        } else {
            0.0
        };
        let dy = if point.1 < self.top {
            self.top - point.1
        } else if point.1 > self.bottom() {
            point.1 - self.bottom()
        } else {
            0.0
        };
        dx * dx + dy * dy
    }
}
