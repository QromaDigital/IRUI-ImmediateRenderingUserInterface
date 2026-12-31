//! Reference-rasterizer fallback for scene operations an alternative engine lacks.
use irui_core::{core::*, render::*, tree::Damage};
use std::rc::Rc;

pub(crate) struct SceneFallback {
    renderer: Option<CpuRenderer>,
    pub images: ImageStore,
    pub text_system: Option<Rc<dyn TextSystem>>,
    pub clear: Color,
}
impl Default for SceneFallback {
    fn default() -> Self {
        Self {
            renderer: None,
            images: ImageStore::default(),
            text_system: None,
            clear: DEFAULT_CLEAR,
        }
    }
}
impl SceneFallback {
    pub fn needed(&self, items: &[DisplayItem]) -> bool {
        self.clear != DEFAULT_CLEAR
            || self.text_system.is_some()
            || items.iter().any(|item| match item {
                DisplayItem::Rect { radius, border, .. } => *radius > 0.0 || border.is_some(),
                DisplayItem::Text(_)
                | DisplayItem::Border { .. }
                | DisplayItem::Image { .. }
                | DisplayItem::Shadow { .. }
                | DisplayItem::Line { .. }
                | DisplayItem::PushClip { .. }
                | DisplayItem::PopClip => true,
            })
    }
    pub fn rasterize(
        &mut self,
        width: u32,
        height: u32,
        items: &[DisplayItem],
        interner: &Interner,
    ) -> &[u32] {
        let renderer = self
            .renderer
            .get_or_insert_with(|| CpuRenderer::new(width, height, self.clear));
        if (renderer.w, renderer.h) != (width, height) {
            renderer.resize(width, height);
        }
        renderer.clear = self.clear;
        let mut damage = Damage::default();
        damage.add(Rect::new(0.0, 0.0, width as f32, height as f32));
        renderer.render_with_assets(
            items,
            interner,
            &damage,
            self.text_system.as_deref(),
            Some(&self.images),
        );
        &renderer.fb
    }
}

pub(crate) fn premultiply(value: u8, alpha: u8) -> u8 {
    ((u16::from(value) * u16::from(alpha) + 127) / 255) as u8
}
#[cfg(feature = "vello-cpu")]
pub(crate) fn straight(value: u8, alpha: u8) -> u8 {
    if alpha == 0 {
        0
    } else {
        ((u32::from(value) * 255 + u32::from(alpha) / 2) / u32::from(alpha)).min(255) as u8
    }
}
