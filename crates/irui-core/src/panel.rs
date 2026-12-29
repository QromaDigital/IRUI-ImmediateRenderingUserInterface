//! Runtime display panel configuration for embedded/headless targets (`no_std`).
//!
//! Captures rotation, mirroring, gram offsets, color channel order, and panel
//! inversion so drivers can apply orientation and pixel transforms uniformly.

/// Clockwise panel rotation in 90-degree increments.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PanelRotation {
    /// Upright (0°).
    #[default]
    Deg0,
    /// Rotated 90° clockwise.
    Deg90,
    /// Rotated 180° (upside down).
    Deg180,
    /// Rotated 270° clockwise.
    Deg270,
}

/// Subpixel channel order expected by the display controller.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ColorOrder {
    /// Red, green, blue.
    #[default]
    Rgb,
    /// Blue, green, red.
    Bgr,
}

/// Runtime configuration for a physical or simulated display panel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PanelConfig {
    /// Panel rotation.
    pub rotation: PanelRotation,
    /// Mirror horizontally after rotation.
    pub mirror_x: bool,
    /// Mirror vertically after rotation.
    pub mirror_y: bool,
    /// Horizontal controller RAM offset in pixels.
    pub offset_x: u16,
    /// Vertical controller RAM offset in pixels.
    pub offset_y: u16,
    /// Subpixel channel ordering.
    pub color_order: ColorOrder,
    /// Invert pixel brightness/colors at the panel level.
    pub invert: bool,
}

impl PanelConfig {
    /// Transform a logical pixel `(x, y)` within a `(width, height)` panel into
    /// physical panel coordinates including rotation, mirroring, and offsets.
    pub const fn map_point(self, x: u16, y: u16, width: u16, height: u16) -> (u16, u16) {
        let (mut px, mut py, pw, ph) = match self.rotation {
            PanelRotation::Deg0 => (x, y, width, height),
            PanelRotation::Deg90 => (height.saturating_sub(1).saturating_sub(y), x, height, width),
            PanelRotation::Deg180 => (
                width.saturating_sub(1).saturating_sub(x),
                height.saturating_sub(1).saturating_sub(y),
                width,
                height,
            ),
            PanelRotation::Deg270 => (y, width.saturating_sub(1).saturating_sub(x), height, width),
        };
        if self.mirror_x {
            px = pw.saturating_sub(1).saturating_sub(px);
        }
        if self.mirror_y {
            py = ph.saturating_sub(1).saturating_sub(py);
        }
        (
            px.saturating_add(self.offset_x),
            py.saturating_add(self.offset_y),
        )
    }

    /// Transform an RGB888 triplet according to `color_order` and `invert`.
    pub const fn map_rgb(self, r: u8, g: u8, b: u8) -> (u8, u8, u8) {
        let (mut r, mut g, mut b) = (r, g, b);
        if self.invert {
            r = !r;
            g = !g;
            b = !b;
        }
        match self.color_order {
            ColorOrder::Rgb => (r, g, b),
            ColorOrder::Bgr => (b, g, r),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_config_maps_rotation_mirror_offset_and_color() {
        let cfg = PanelConfig {
            rotation: PanelRotation::Deg90,
            mirror_x: false,
            mirror_y: false,
            offset_x: 10,
            offset_y: 20,
            color_order: ColorOrder::Bgr,
            invert: true,
        };
        // (0, 0) rotated 90° CW in a 100x50 panel -> (49, 0) + offset (10, 20).
        assert_eq!(cfg.map_point(0, 0, 100, 50), (59, 20));
        // RGB (0, 127, 255) -> inverted (255, 128, 0) -> BGR (0, 128, 255).
        assert_eq!(cfg.map_rgb(0, 127, 255), (0, 128, 255));
    }
}
