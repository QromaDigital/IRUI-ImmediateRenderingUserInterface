//! Scene-level debugging overlays (`no_std`):
//!
//! - [`PaintFlashOverlay`]: Chrome DevTools-style fading highlight rectangles
//!   showing every damaged region repainted, proving damage-tracked repaint live
//!   on GPU, CPU, and bare-metal renderers alike.
//! - [`FrameHistory`]: bounded ring buffer of frame timings and damage ratios
//!   for visual profiler graphs (D2).

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::core::{Color, Rect};
use crate::render::DisplayItem;

/// One recorded damage flash entry.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FlashEntry {
    rect: Rect,
    created_ms: u64,
}

/// Fading damage-highlight overlay (paint-flashing visualiser).
#[derive(Clone, Debug)]
pub struct PaintFlashOverlay {
    entries: Vec<FlashEntry>,
    duration_ms: u64,
    max_entries: usize,
    base_color: Color,
    enabled: bool,
}

impl Default for PaintFlashOverlay {
    fn default() -> Self {
        Self::new(350)
    }
}

impl PaintFlashOverlay {
    /// Create a new overlay whose highlights fade out over `duration_ms`.
    pub fn new(duration_ms: u64) -> Self {
        Self {
            entries: Vec::new(),
            duration_ms: duration_ms.max(1),
            max_entries: 128,
            base_color: Color::rgba(0x4c, 0xc3, 0x8a, 0x90),
            enabled: false,
        }
    }

    /// Turn paint flashing on or off (disabling also clears pending highlights).
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.entries.clear();
        }
    }

    /// Whether paint flashing is currently enabled.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Set the highlight tint colour (alpha controls peak opacity).
    pub fn set_color(&mut self, color: Color) {
        self.base_color = color;
    }

    /// Record damaged rectangles painted at `now_ms`. No-op when disabled.
    pub fn push_damage(&mut self, rects: &[Rect], now_ms: u64) {
        if !self.enabled {
            return;
        }
        self.prune(now_ms);
        for &rect in rects {
            if rect.is_empty() {
                continue;
            }
            if self.entries.len() >= self.max_entries {
                self.entries.remove(0);
            }
            self.entries.push(FlashEntry {
                rect,
                created_ms: now_ms,
            });
        }
    }

    /// Drop highlights that have finished fading by `now_ms`.
    pub fn prune(&mut self, now_ms: u64) {
        let dur = self.duration_ms;
        self.entries
            .retain(|e| now_ms.saturating_sub(e.created_ms) < dur);
    }

    /// True when at least one highlight is still fading at `now_ms`.
    pub fn has_active(&self, now_ms: u64) -> bool {
        let dur = self.duration_ms;
        self.entries
            .iter()
            .any(|e| now_ms.saturating_sub(e.created_ms) < dur)
    }

    /// Number of active highlight entries currently stored.
    pub fn active_count(&self) -> usize {
        self.entries.len()
    }

    /// Append fading translucent [`DisplayItem::Rect`] highlights to `out`.
    pub fn emit_items(&mut self, now_ms: u64, out: &mut Vec<DisplayItem>) {
        if !self.enabled {
            return;
        }
        self.prune(now_ms);
        let dur = self.duration_ms as f32;
        for entry in &self.entries {
            let age = now_ms.saturating_sub(entry.created_ms) as f32;
            let remaining = (1.0 - (age / dur)).clamp(0.0, 1.0);
            let alpha = (self.base_color.a as f32 * remaining) as u8;
            if alpha == 0 {
                continue;
            }
            let fill = Color::rgba(
                self.base_color.r,
                self.base_color.g,
                self.base_color.b,
                alpha,
            );
            let border = Color::rgba(
                self.base_color.r,
                self.base_color.g,
                self.base_color.b,
                alpha.saturating_add(64),
            );
            out.push(DisplayItem::Rect {
                rect: entry.rect,
                color: fill,
                radius: 0.0,
                border: Some(border),
            });
        }
    }
}

/// Metrics for a single frame recorded in [`FrameHistory`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameSample {
    /// Total frame CPU duration in milliseconds.
    pub frame_ms: f32,
    /// Layout duration in milliseconds.
    pub layout_ms: f32,
    /// Paint / rasterization duration in milliseconds.
    pub paint_ms: f32,
    /// Pixels repainted by damage rects.
    pub damage_px: u64,
    /// Full viewport pixel area.
    pub total_px: u64,
    /// True when the frame was skipped (0 work done).
    pub skipped: bool,
}

impl FrameSample {
    /// Fraction of the viewport repainted, in `[0.0, 1.0]`.
    pub fn damage_ratio(&self) -> f32 {
        if self.total_px == 0 {
            0.0
        } else {
            (self.damage_px as f32 / self.total_px as f32).clamp(0.0, 1.0)
        }
    }
}

/// Bounded ring buffer of recent [`FrameSample`]s for profiler graphs.
#[derive(Clone, Debug)]
pub struct FrameHistory {
    samples: VecDeque<FrameSample>,
    capacity: usize,
}

impl Default for FrameHistory {
    fn default() -> Self {
        Self::new(120)
    }
}

impl FrameHistory {
    /// Create a history buffer holding at most `capacity` recent frames.
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            samples: VecDeque::with_capacity(cap),
            capacity: cap,
        }
    }

    /// Append a new frame sample, dropping the oldest if at capacity.
    pub fn push(&mut self, sample: FrameSample) {
        if self.samples.len() >= self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    /// Number of samples currently stored.
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    /// True when no samples have been recorded.
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Recorded samples in chronological order.
    pub fn iter(&self) -> impl Iterator<Item = &FrameSample> {
        self.samples.iter()
    }

    /// Fraction of recorded frames that were skipped, in `[0.0, 1.0]`.
    pub fn skip_rate(&self) -> f32 {
        if self.samples.is_empty() {
            return 0.0;
        }
        let skipped = self.samples.iter().filter(|s| s.skipped).count();
        skipped as f32 / self.samples.len() as f32
    }

    /// Mean frame CPU time in milliseconds across non-empty history.
    pub fn avg_frame_ms(&self) -> f32 {
        if self.samples.is_empty() {
            return 0.0;
        }
        let sum: f32 = self.samples.iter().map(|s| s.frame_ms).sum();
        sum / self.samples.len() as f32
    }

    /// Peak frame CPU time in milliseconds.
    pub fn max_frame_ms(&self) -> f32 {
        self.samples
            .iter()
            .map(|s| s.frame_ms)
            .fold(0.0f32, f32::max)
    }

    /// Mean repainted viewport fraction across recorded frames.
    pub fn avg_damage_ratio(&self) -> f32 {
        if self.samples.is_empty() {
            return 0.0;
        }
        let sum: f32 = self.samples.iter().map(FrameSample::damage_ratio).sum();
        sum / self.samples.len() as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paint_flash_fades_prunes_and_respects_enabled_flag() {
        let mut overlay = PaintFlashOverlay::new(200);
        let r = Rect::new(10.0, 20.0, 50.0, 30.0);

        // Disabled by default -> records nothing.
        overlay.push_damage(&[r], 0);
        assert_eq!(overlay.active_count(), 0);

        overlay.set_enabled(true);
        overlay.push_damage(&[r, Rect::EMPTY], 100);
        assert_eq!(overlay.active_count(), 1);
        assert!(overlay.has_active(150));

        let mut items = Vec::new();
        overlay.emit_items(100, &mut items);
        assert_eq!(items.len(), 1);
        let alpha_start = match items[0] {
            DisplayItem::Rect { color, .. } => color.a,
            _ => panic!("expected rect"),
        };

        items.clear();
        overlay.emit_items(200, &mut items);
        assert_eq!(items.len(), 1);
        let alpha_mid = match items[0] {
            DisplayItem::Rect { color, .. } => color.a,
            _ => panic!("expected rect"),
        };
        assert!(alpha_mid < alpha_start);

        items.clear();
        overlay.emit_items(300, &mut items);
        assert!(items.is_empty());
        assert!(!overlay.has_active(300));
    }

    #[test]
    fn frame_history_bounds_capacity_and_computes_stats() {
        let mut hist = FrameHistory::new(3);
        assert!(hist.is_empty());
        assert_eq!(hist.skip_rate(), 0.0);

        hist.push(FrameSample {
            frame_ms: 10.0,
            layout_ms: 4.0,
            paint_ms: 6.0,
            damage_px: 100,
            total_px: 1000,
            skipped: false,
        });
        hist.push(FrameSample {
            frame_ms: 0.0,
            skipped: true,
            ..Default::default()
        });
        hist.push(FrameSample {
            frame_ms: 2.0,
            damage_px: 200,
            total_px: 1000,
            skipped: false,
            ..Default::default()
        });
        hist.push(FrameSample {
            frame_ms: 4.0,
            damage_px: 400,
            total_px: 1000,
            skipped: false,
            ..Default::default()
        });

        assert_eq!(hist.len(), 3);
        assert!((hist.skip_rate() - 1.0 / 3.0).abs() < 1e-5);
        assert!((hist.avg_frame_ms() - 2.0).abs() < 1e-5);
        assert!((hist.max_frame_ms() - 4.0).abs() < 1e-5);
        assert!((hist.avg_damage_ratio() - 0.2).abs() < 1e-5);
    }
}
