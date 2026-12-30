//! App-level wrapper connecting `irui_core::PaintFlashOverlay` to `App<P>`
//! (`D1`, List 4 #1).

use irui_core::core::{Color, Rect};
use irui_core::debug_overlay::{FrameHistory, FrameSample, PaintFlashOverlay};
use irui_core::render::DisplayItem;

/// Coordinates a toggleable [`PaintFlashOverlay`] and bounded [`FrameHistory`]
/// alongside an `App<P>` without imposing runtime cost when disabled.
#[derive(Clone, Debug, Default)]
pub struct DebugOverlayController {
    /// Damage highlight overlay.
    pub paint_flash: PaintFlashOverlay,
    /// Rolling frame timing and damage history.
    pub history: FrameHistory,
}

impl DebugOverlayController {
    /// Create a new controller with paint flashing disabled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Toggle paint flashing on or off and return the new state.
    pub fn toggle_paint_flash(&mut self) -> bool {
        let next = !self.paint_flash.is_enabled();
        self.paint_flash.set_enabled(next);
        next
    }

    /// Override the paint-flash tint color.
    pub fn set_flash_color(&mut self, color: Color) {
        self.paint_flash.set_color(color);
    }

    /// Record one frame's damaged rects and profiler sample.
    pub fn record_frame(&mut self, damage: &[Rect], sample: FrameSample, now_ms: u64) {
        self.paint_flash.push_damage(damage, now_ms);
        self.history.push(sample);
    }

    /// Append active paint-flash highlight items onto `scene_out`.
    pub fn emit_overlay(&mut self, now_ms: u64, scene_out: &mut Vec<DisplayItem>) {
        self.paint_flash.emit_items(now_ms, scene_out);
    }

    /// True while at least one flash highlight still needs fading frames.
    pub fn needs_redraw(&self, now_ms: u64) -> bool {
        self.paint_flash.has_active(now_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_overlay_controller_toggles_records_and_emits() {
        let mut ctrl = DebugOverlayController::new();
        let dmg = [Rect::new(0.0, 0.0, 40.0, 20.0)];
        let sample = FrameSample {
            frame_ms: 1.5,
            layout_ms: 0.5,
            paint_ms: 1.0,
            damage_px: 800,
            total_px: 8000,
            skipped: false,
        };
        ctrl.record_frame(&dmg, sample, 100);
        assert_eq!(ctrl.history.len(), 1);
        assert!(!ctrl.needs_redraw(100));

        assert!(ctrl.toggle_paint_flash());
        ctrl.record_frame(&dmg, sample, 200);
        assert!(ctrl.needs_redraw(250));
        let mut out = Vec::new();
        ctrl.emit_overlay(250, &mut out);
        assert_eq!(out.len(), 1);

        assert!(!ctrl.toggle_paint_flash());
        assert!(!ctrl.needs_redraw(250));
    }
}
