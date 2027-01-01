//! GPU rendering with optional CPU fallback.
//!
//! Enable `softbuffer` for windowed apps or `tiny-skia` for offscreen
//! rendering. Windowed fallback preserves the current window and App across
//! GPU startup failures, device loss and repeated surface presentation failures.
//!
#![cfg_attr(
    feature = "softbuffer",
    doc = "- Windowed fallback: [`run_windowed_auto`]."
)]
#![cfg_attr(
    feature = "tiny-skia",
    doc = "- Offscreen fallback: [`FallbackDevice`]."
)]

#[cfg(all(feature = "window", feature = "tiny-skia"))]
use irui_backend_gpu::gpu::WgpuRenderer;
#[cfg(all(feature = "window", feature = "tiny-skia"))]
use irui_backend_gpu::GpuError;
use irui_core::Size;
#[cfg(all(feature = "window", feature = "tiny-skia"))]
use {
    irui_backend_cpu::tiny_skia_backend::TinySkiaDevice,
    irui_core::backend::{Frame, IRUIBackend},
    irui_core::render::{Batch, DisplayItem, GpuDevice, ImageStore},
    irui_frontends::ui::FrameInput,
};

/// Offscreen device that prefers the GPU and falls back to the
/// tiny-skia CPU device when no adapter/device can be created.
#[cfg(all(feature = "window", feature = "tiny-skia"))]
pub enum FallbackDevice {
    /// The wgpu renderer.
    Gpu(Box<WgpuRenderer>),
    /// The tiny-skia CPU device.
    Cpu(Box<TinySkiaDevice>),
}

#[cfg(all(feature = "window", feature = "tiny-skia"))]
impl FallbackDevice {
    /// Try GPU offscreen at `width`×`height`; CPU on any failure.
    pub fn new_offscreen(w: u32, h: u32) -> Self {
        Self::from_gpu_result(WgpuRenderer::new_offscreen(w, h), w, h)
    }
    /// Split out so the fallback branch is testable without forcing
    /// a hardware failure.
    pub fn from_gpu_result(gpu: Result<WgpuRenderer, GpuError>, w: u32, h: u32) -> Self {
        match gpu {
            Ok(d) => Self::Gpu(Box::new(d)),
            Err(_) => Self::Cpu(Box::new(TinySkiaDevice::new(w, h))),
        }
    }
    /// Whether the GPU renderer is in use.
    pub fn is_gpu(&self) -> bool {
        matches!(self, Self::Gpu(_))
    }
}

#[cfg(all(feature = "window", feature = "tiny-skia"))]
impl GpuDevice for FallbackDevice {
    fn set_clear(&mut self, color: irui_core::Color) {
        match self {
            Self::Gpu(d) => GpuDevice::set_clear(&mut **d, color),
            Self::Cpu(d) => GpuDevice::set_clear(&mut **d, color),
        }
    }

    fn sync_images(&mut self, images: &ImageStore) {
        match self {
            Self::Gpu(d) => GpuDevice::sync_images(&mut **d, images),
            Self::Cpu(d) => GpuDevice::sync_images(&mut **d, images),
        }
    }

    fn draw(
        &mut self,
        batches: &[Batch],
        items: &[DisplayItem],
        interner: &irui_core::core::Interner,
    ) {
        match self {
            Self::Gpu(d) => GpuDevice::draw(&mut **d, batches, items, interner),
            Self::Cpu(d) => GpuDevice::draw(&mut **d, batches, items, interner),
        }
    }
}

#[cfg(all(feature = "window", feature = "tiny-skia"))]
impl IRUIBackend for FallbackDevice {
    type Error = GpuError;
    type Input = FrameInput;
    fn render_frame(&mut self, frame: &Frame<'_>) -> Result<(), GpuError> {
        match self {
            Self::Gpu(d) => d.render_frame(frame),
            Self::Cpu(d) => d.render_frame(frame).map_err(|e| match e {}),
        }
    }
    fn poll_events(&mut self, out: &mut Vec<Self::Input>) -> Result<(), GpuError> {
        match self {
            Self::Gpu(d) => d.poll_events(out),
            Self::Cpu(d) => d.poll_events(out).map_err(|e| match e {}),
        }
    }
}

/// Run a `Program` in a window. Enable `softbuffer` for CPU fallback
/// if the startup GPU probe fails. Otherwise this uses wgpu directly.
#[cfg_attr(feature = "softbuffer", doc = "See [`run_windowed_auto`] for details.")]
#[cfg(feature = "window")]
pub fn run<P: irui_frontends::ui::Program>(
    model: P::Model,
    title: &str,
    size: Size,
) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(feature = "softbuffer")]
    {
        run_windowed_auto::<P>(model, title, size)
    }
    #[cfg(not(feature = "softbuffer"))]
    {
        irui_backend_gpu::runner::run_windowed::<P>(model, title, size)
    }
}

/// Run a window with in-place CPU fallback after GPU initialization failure,
/// device loss or three consecutive failed presentations. The same model,
/// effects, input pipeline and native window remain alive.
#[cfg(all(feature = "window", feature = "softbuffer"))]
pub fn run_windowed_auto<P: irui_frontends::ui::Program>(
    model: P::Model,
    title: &str,
    size: Size,
) -> Result<(), Box<dyn std::error::Error>> {
    irui_backend_gpu::runner::run_windowed_with_policy::<P>(
        model,
        title,
        size,
        irui_backend_gpu::gpu::FallbackPolicy::AutoFallbackToCpu,
    )
}

#[cfg(all(test, feature = "window", feature = "tiny-skia"))]
mod tests {
    use super::*;
    use irui_core::core::{Color, Interner, Rect};

    #[test]
    fn cpu_fallback_renders_registered_image_and_custom_clear() {
        use irui_core::render::{image_key, ImageData};

        let mut dev = FallbackDevice::from_gpu_result(Err(GpuError::NoSurfaceFormat), 4, 4);
        let mut inr = Interner::new();
        let path = "test-image";
        let items = [DisplayItem::Image {
            rect: Rect::new(0.0, 0.0, 2.0, 2.0),
            path: inr.get_or_intern(path),
            radius: 0.0,
            opacity: 255,
        }];
        let mut images = ImageStore::default();
        images.insert(
            image_key(path),
            ImageData::new(1, 1, vec![7, 21, 63, 255]).unwrap(),
        );
        let clear = Color::rgb(230, 180, 130);
        GpuDevice::set_clear(&mut dev, clear);
        GpuDevice::sync_images(&mut dev, &images);
        GpuDevice::draw(&mut dev, &[], &items, &inr);

        let FallbackDevice::Cpu(cpu) = &dev else {
            panic!("expected CPU")
        };
        let pixels = cpu.framebuffer_argb();
        assert_eq!(pixels[0], Color::rgb(7, 21, 63).to_argb());
        assert_eq!(pixels[15], clear.to_argb());
    }

    #[test]
    fn fallback_renders_cpu_and_optional_gpu() {
        let mut dev = FallbackDevice::from_gpu_result(Err(GpuError::NoSurfaceFormat), 32, 32);
        assert!(!dev.is_gpu());
        let inr = Interner::new();
        let items = [DisplayItem::Rect {
            rect: Rect::new(2.0, 2.0, 10.0, 10.0),
            color: Color::rgb(200, 30, 30),
            radius: 0.0,
            border: None,
        }];
        dev.render_frame(&Frame {
            items: &items,
            batches: &[],
            interner: &inr,
            damage_rects: &[],
        })
        .unwrap();
        let FallbackDevice::Cpu(cpu) = &dev else {
            panic!("expected CPU")
        };
        assert_eq!(
            (cpu.frames, cpu.framebuffer_argb()[5 * 32 + 5]),
            (1, Color::rgb(200, 30, 30).to_argb())
        );
        if let Ok(d) = WgpuRenderer::new_offscreen(32, 32) {
            let mut gpu = FallbackDevice::from_gpu_result(Ok(d), 32, 32);
            assert!(gpu.is_gpu());
            gpu.render_frame(&Frame {
                items: &[],
                batches: &[],
                interner: &inr,
                damage_rects: &[],
            })
            .unwrap();
        }
    }
}
