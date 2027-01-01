//! Pure `no_std` models for audio widgets (List 4 N10), hex/binary viewers,
//! infinite-canvas camera transforms (List 4 #81), and Storybook-style story
//! descriptors (List 4 #97). Zero dependencies.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

use crate::core::Point;

/// Rotary knob value normalized to `[0.0, 1.0]` with drag sensitivity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KnobState {
    /// Current normalized position in `[0.0, 1.0]`.
    pub value: f32,
    /// Minimum domain value.
    pub min: f32,
    /// Maximum domain value.
    pub max: f32,
    /// Drag sensitivity (fraction per logical pixel).
    pub sensitivity: f32,
}

impl KnobState {
    /// Create a knob mapped over `[min, max]`.
    pub fn new(min: f32, max: f32, initial: f32) -> Self {
        let (min, max) = if min <= max { (min, max) } else { (max, min) };
        let span = (f64::from(max) - f64::from(min)).max(f64::from(f32::EPSILON));
        let value = if initial.is_finite() {
            ((f64::from(initial) - f64::from(min)) / span).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        Self {
            value,
            min,
            max,
            sensitivity: 0.005,
        }
    }

    /// Apply vertical pointer drag `dy` (up increases value).
    pub fn drag(&mut self, dy: f32) {
        if dy.is_finite() {
            self.value = (self.value - dy * self.sensitivity).clamp(0.0, 1.0);
        }
    }

    /// Value mapped back into `[min, max]`.
    pub fn scaled(&self) -> f32 {
        let min = f64::from(self.min);
        if self.value == 0.0 {
            return self.min;
        }
        if self.value == 1.0 {
            return self.max;
        }
        let value = (min + (f64::from(self.max) - min) * f64::from(self.value)) as f32;
        // The bounds are public; avoid panicking if a caller supplied invalid ones.
        if self.min <= self.max {
            value.clamp(self.min, self.max)
        } else {
            value
        }
    }
}

/// 2D XY pad state normalized to `[0.0, 1.0]` on both axes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct XyPadState {
    /// Normalized X position.
    pub x: f32,
    /// Normalized Y position.
    pub y: f32,
}

impl XyPadState {
    /// Clamp and assign `(x, y)`.
    pub fn set(&mut self, x: f32, y: f32) {
        self.x = if x.is_finite() {
            x.clamp(0.0, 1.0)
        } else {
            self.x
        };
        self.y = if y.is_finite() {
            y.clamp(0.0, 1.0)
        } else {
            self.y
        };
    }
}

/// Format a single 16-byte row for a hex/binary viewer (`offset  HH ...  |ascii|`).
pub fn format_hex_row(offset: usize, bytes: &[u8]) -> String {
    let slice = &bytes[..bytes.len().min(16)];
    let mut out = String::with_capacity(80);
    let _ = write!(out, "{offset:08x}  ");
    for i in 0..16 {
        if let Some(&b) = slice.get(i) {
            let _ = write!(out, "{b:02x} ");
        } else {
            out.push_str("   ");
        }
        if i == 7 {
            out.push(' ');
        }
    }
    out.push_str(" |");
    for &b in slice {
        let ch = if (0x20..=0x7e).contains(&b) {
            b as char
        } else {
            '.'
        };
        out.push(ch);
    }
    out.push('|');
    out
}

/// Pan/zoom camera for an infinite canvas or node-graph viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasCamera {
    /// World offset in pixels.
    pub pan: Point,
    /// Zoom factor (`> 0.0`).
    pub zoom: f32,
    /// Minimum allowed zoom.
    pub min_zoom: f32,
    /// Maximum allowed zoom.
    pub max_zoom: f32,
}

impl Default for CanvasCamera {
    fn default() -> Self {
        Self {
            pan: Point::new(0.0, 0.0),
            zoom: 1.0,
            min_zoom: 0.1,
            max_zoom: 16.0,
        }
    }
}

impl CanvasCamera {
    /// Transform world coordinates to screen coordinates.
    pub fn world_to_screen(&self, world: Point) -> Point {
        Point::new(
            world.x * self.zoom + self.pan.x,
            world.y * self.zoom + self.pan.y,
        )
    }

    /// Transform screen coordinates back to world coordinates.
    pub fn screen_to_world(&self, screen: Point) -> Point {
        let z = self.zoom.max(f32::EPSILON);
        Point::new((screen.x - self.pan.x) / z, (screen.y - self.pan.y) / z)
    }

    /// Zoom by `factor` keeping the world point under `anchor_screen` fixed.
    pub fn zoom_at(&mut self, anchor_screen: Point, factor: f32) {
        if !factor.is_finite()
            || factor <= 0.0
            || !self.zoom.is_finite()
            || !self.min_zoom.is_finite()
            || !self.max_zoom.is_finite()
            || self.min_zoom > self.max_zoom
        {
            return;
        }
        let world_before = self.screen_to_world(anchor_screen);
        self.zoom = (self.zoom * factor).clamp(self.min_zoom, self.max_zoom);
        self.pan.x = anchor_screen.x - world_before.x * self.zoom;
        self.pan.y = anchor_screen.y - world_before.y * self.zoom;
    }
}

/// Metadata descriptor for a Storybook-style component story (List 4 #97).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorySpec {
    /// Component group (e.g. `"Button"`).
    pub component: String,
    /// Story variant name (e.g. `"Disabled"`).
    pub title: String,
    /// Short description for autodocs / AI manifests.
    pub description: String,
    /// Tags (e.g. `["a11y", "dark"]`).
    pub tags: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knob_xypad_hex_canvas_and_story_spec() {
        let mut knob = KnobState::new(20.0, 20000.0, 20.0);
        knob.drag(-100.0);
        assert!((knob.value - 0.5).abs() < 1e-5);
        assert!(knob.scaled() > 10000.0);

        let mut xy = XyPadState::default();
        xy.set(1.5, -0.2);
        assert_eq!((xy.x, xy.y), (1.0, 0.0));

        let row = format_hex_row(0x10, b"Hello\x00World!");
        assert!(row.starts_with("00000010  48 65 6c 6c 6f 00 57 6f  72 6c 64 21"));
        assert!(row.ends_with("|Hello.World!|"));

        let mut cam = CanvasCamera::default();
        let anchor = Point::new(200.0, 150.0);
        let world_before = cam.screen_to_world(anchor);
        cam.zoom_at(anchor, 2.0);
        let world_after = cam.screen_to_world(anchor);
        assert!((world_before.x - world_after.x).abs() < 1e-4);
        assert!((world_before.y - world_after.y).abs() < 1e-4);

        let story = StorySpec {
            component: "Button".into(),
            title: "Primary".into(),
            description: "Default primary action button".into(),
            tags: alloc::vec!["a11y".into()],
        };
        assert_eq!(story.component, "Button");
    }
}

#[cfg(test)]
mod range_regressions {
    use super::*;
    #[test]
    fn knob_preserves_exact_asymmetric_endpoints() {
        let mut knob = KnobState::new(-1_000_000.0, 1e-10, 1e-10);
        assert_eq!(knob.scaled(), knob.max);
        for value in [0.0, 0.1, 0.5, 0.99999, 1.0] {
            knob.value = value;
            assert!(knob.scaled() >= knob.min && knob.scaled() <= knob.max);
        }
        knob.value = 0.0;
        assert_eq!(knob.scaled(), knob.min);
    }
}
