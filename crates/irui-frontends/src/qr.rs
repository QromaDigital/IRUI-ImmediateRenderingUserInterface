//! Encoded QR Model 2 widgets using the MIT-licensed qrcodegen encoder.
use crate::ui::Ui;
use irui_core::core::{fnv1a, Color, Rect, Size, Style};
use irui_core::render::DisplayItem;
use irui_core::schedule_models::QrBuffer;
use irui_core::tree::{AccessInfo, AccessRole, CustomWidget};
use std::rc::Rc;

/// Error encoding content that exceeds the QR Model 2 capacity or input budget.
#[derive(Debug)]
pub struct QrEncodeError;
impl std::fmt::Display for QrEncodeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("content exceeds QR capacity; shorten the text or link")
    }
}
impl std::error::Error for QrEncodeError {}

/// A reusable encoded symbol, including an accessible description. Encode once
/// when content changes; cloning it into a view does not re-encode its modules.
#[derive(Clone)]
pub struct QrCode {
    grid: Rc<QrBuffer>,
    label: String,
    hash: u64,
    scale: f32,
}
impl QrCode {
    /// Encode UTF-8 content with medium error correction. Rendering includes
    /// the required four-module quiet zone. No network or image assets are used.
    pub fn encode_text(content: &str, label: impl Into<String>) -> Result<Self, QrEncodeError> {
        if content.len() > 8192 {
            return Err(QrEncodeError);
        }
        let symbol = qrcodegen::QrCode::encode_text(content, qrcodegen::QrCodeEcc::Medium)
            .map_err(|_| QrEncodeError)?;
        let mut grid = QrBuffer::new(symbol.size() as usize);
        for y in 0..symbol.size() {
            for x in 0..symbol.size() {
                grid.set(x as usize, y as usize, symbol.get_module(x, y));
            }
        }
        let label = label.into();
        // Frame the content so different splits of the same bytes hash differently.
        let hash = fnv1a(0x5152_434f_4445, &(content.len() as u64).to_le_bytes());
        let hash = fnv1a(fnv1a(hash, content.as_bytes()), label.as_bytes());
        Ok(Self {
            grid: Rc::new(grid),
            label,
            hash,
            scale: 1.0,
        })
    }
    /// Encoded data modules, excluding the quiet zone supplied by the widget.
    pub fn modules(&self) -> &QrBuffer {
        &self.grid
    }
}
impl CustomWidget for QrCode {
    fn measure(&self, available: Size) -> Size {
        let minimum = (self.grid.size() + 8) as f32;
        let size = available.w.min(available.h).min(minimum * 4.0).max(minimum);
        Size::new(size, size)
    }
    fn paint(&self, rect: Rect, out: &mut Vec<DisplayItem>) {
        let count = self.grid.size() + 8;
        let scale = self.scale;
        let cell = (rect.w.min(rect.h) * scale / count as f32).floor();
        if cell < 1.0 {
            return;
        }
        let side = cell * count as f32;
        let origin_x = (rect.x * scale + (rect.w * scale - side) * 0.5).round();
        let origin_y = (rect.y * scale + (rect.h * scale - side) * 0.5).round();
        out.push(DisplayItem::Rect {
            rect: Rect::new(
                origin_x / scale,
                origin_y / scale,
                side / scale,
                side / scale,
            ),
            color: Color::WHITE,
            radius: 0.0,
            border: None,
        });
        // Allow for f32 error when the renderer scales these rectangles back
        // to physical pixels and adds origin and extent. Cap the inset so the
        // GPU's antialiased edge stays effectively opaque at pixel centers.
        let magnitude = origin_x.abs().max(origin_y.abs()) + side;
        let inset = if scale == 1.0 {
            0.0
        } else {
            (4.0 * f32::EPSILON * magnitude).min(1.0 / 128.0)
        };
        for y in 0..self.grid.size() {
            let mut x = 0;
            while x < self.grid.size() {
                if !self.grid.get(x, y) {
                    x += 1;
                    continue;
                }
                let start = x;
                while x < self.grid.size() && self.grid.get(x, y) {
                    x += 1;
                }
                out.push(DisplayItem::Rect {
                    rect: Rect::new(
                        (origin_x + (start + 4) as f32 * cell + inset) / scale,
                        (origin_y + (y + 4) as f32 * cell + inset) / scale,
                        ((x - start) as f32 * cell - 2.0 * inset) / scale,
                        (cell - 2.0 * inset) / scale,
                    ),
                    color: Color::BLACK,
                    radius: 0.0,
                    border: None,
                });
            }
        }
    }
    fn damage_key(&self) -> u64 {
        self.hash
    }
    fn accessibility(&self) -> Option<AccessInfo> {
        Some(AccessInfo {
            role: AccessRole::Generic,
            label: self.label.clone(),
        })
    }
}
impl<M> Ui<'_, M> {
    /// Draw encoded content with a module grid snapped to physical pixels and a quiet zone.
    /// Give it a square size at least `modules().size() + 8` logical pixels.
    #[track_caller]
    pub fn qr_code(&mut self, code: &QrCode, style: Style) {
        let mut widget = code.clone();
        widget.scale = self.scale_factor;
        self.custom(Box::new(widget), style);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extend::{Immediate, ImmediateApp, NoMsg};
    use crate::ui::{App, FrameInput};
    use irui_core::render::scale_items_into;

    #[test]
    fn fractional_scale_preserves_qr_modules_in_the_cpu_framebuffer() {
        struct Symbol(QrCode);
        impl ImmediateApp for Symbol {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                ui.qr_code(&self.0, Style::default().size(29.0, 29.0));
            }
        }

        let code = QrCode::encode_text("a", "Scan").unwrap();
        assert_eq!(code.modules().size(), 21);
        let mut app = App::<Immediate<Symbol>>::new(Symbol(code.clone()), Size::new(40.0, 40.0));
        let mut physical = Vec::new();
        for scale in [1.0, 1.25, 1.3, 2.0, 1.0] {
            app.set_scale_factor(scale);
            app.frame(&FrameInput::default());
            let background = app
                .scene()
                .iter()
                .find_map(|item| match item {
                    DisplayItem::Rect { rect, color, .. } if *color == Color::WHITE => Some(*rect),
                    _ => None,
                })
                .unwrap();
            let pitch = (background.w * scale).round() / 29.0;
            for y in 0..29 {
                for x in 0..29 {
                    let dark = (4..25).contains(&x)
                        && (4..25).contains(&y)
                        && code.modules().get(x - 4, y - 4);
                    let px = ((background.x * scale).floor() + (x as f32 + 0.5) * pitch) as u32;
                    let py = ((background.y * scale).floor() + (y as f32 + 0.5) * pitch) as u32;
                    assert_eq!(
                        app.renderer.pixel(px, py),
                        if dark { Color::BLACK } else { Color::WHITE },
                        "module ({x}, {y}) at scale {scale}"
                    );
                }
            }
            scale_items_into(app.scene(), scale, &mut physical);
            for item in &physical {
                if let DisplayItem::Rect { rect, color, .. } = item {
                    if *color == Color::BLACK {
                        for drift in [
                            rect.x - rect.x.round(),
                            rect.y - rect.y.round(),
                            rect.right().round() - rect.right(),
                            rect.bottom().round() - rect.bottom(),
                        ] {
                            // Inward rounding must keep CPU coverage inside the grid.
                            // At this distance the GPU edge's smoothstep alpha exceeds 0.999.
                            assert!(
                                (0.0..=0.018).contains(&drift),
                                "edge drift {drift} at scale {scale}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn damage_identity_distinguishes_content_from_label() {
        let first = QrCode::encode_text("a", "bc").unwrap();
        let second = QrCode::encode_text("ab", "c").unwrap();
        assert_ne!(first.damage_key(), second.damage_key());
    }

    #[test]
    fn encoded_content_draws_quiet_zone_and_changes_damage_identity() {
        let code = QrCode::encode_text("IRUI offline QR", "Scan IRUI link").unwrap();
        assert!(code.modules().size() >= 21);
        assert!(code.modules().get(0, 0));
        assert!(!code.modules().get(1, 1));
        assert!(code.modules().get(3, 3));
        let mut items = Vec::new();
        let side = ((code.modules().size() + 8) * 3) as f32;
        code.paint(Rect::new(0.0, 0.0, side, side), &mut items);
        assert!(items.len() > 10);
        assert_eq!(items[0].bounds(), Rect::new(0.0, 0.0, side, side));
        for item in &items[1..] {
            let bounds = item.bounds();
            assert!(bounds.x >= 12.0 && bounds.y >= 12.0);
            assert!(bounds.right() <= side - 12.0 && bounds.bottom() <= side - 12.0);
        }
        assert_ne!(
            code.damage_key(),
            QrCode::encode_text("changed", "Scan IRUI link")
                .unwrap()
                .damage_key()
        );
        assert!(QrCode::encode_text(&"x".repeat(8193), "too long").is_err());
    }
}
