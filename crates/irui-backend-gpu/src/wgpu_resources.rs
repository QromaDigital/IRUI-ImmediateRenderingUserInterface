use crate::GpuError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wgpu::{
    Buffer, BufferDescriptor, BufferUsages, Device, Extent3d, PresentMode, Queue, Surface,
    SurfaceCapabilities, SurfaceConfiguration, Texture, TextureDescriptor, TextureDimension,
    TextureFormat, TextureUsages, TextureView, TextureViewDescriptor,
};

/// Typed presentation-mode preference for [`WgpuRenderer::for_surface_with_options`](crate::gpu::WgpuRenderer::for_surface_with_options).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PresentPreference {
    /// Strict vsync (always supported). Lowest power and zero tearing.
    #[default]
    Fifo,
    /// Triple-buffered low-latency vsync, falling back to `Fifo` when unsupported.
    Mailbox,
    /// Uncapped presentation, falling back to `Fifo` when unsupported.
    Immediate,
    /// Prefer `AutoVsync`, falling back to `Fifo`.
    AutoVsync,
    /// Prefer `AutoNoVsync`, falling back to `Fifo`.
    AutoNoVsync,
}

impl PresentPreference {
    pub(crate) fn from_env_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "mailbox" => Self::Mailbox,
            "immediate" => Self::Immediate,
            "auto_vsync" | "autovsync" => Self::AutoVsync,
            "auto_no_vsync" | "autonovsync" => Self::AutoNoVsync,
            _ => Self::Fifo,
        }
    }

    pub(crate) fn resolve(self, supported: &[PresentMode]) -> PresentMode {
        let wanted = match self {
            Self::Fifo => PresentMode::Fifo,
            Self::Mailbox => PresentMode::Mailbox,
            Self::Immediate => PresentMode::Immediate,
            Self::AutoVsync => PresentMode::AutoVsync,
            Self::AutoNoVsync => PresentMode::AutoNoVsync,
        };
        if supported.contains(&wanted) {
            wanted
        } else {
            PresentMode::Fifo
        }
    }
}

/// Surface creation options for [`WgpuRenderer::for_surface_with_options`](crate::gpu::WgpuRenderer::for_surface_with_options).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceOptions {
    /// Requested presentation mode (falls back to `Fifo` if unsupported).
    pub present_mode: PresentPreference,
    /// Maximum number of frames queued for presentation (clamped to at least 1).
    pub desired_maximum_frame_latency: u32,
}

impl Default for SurfaceOptions {
    fn default() -> Self {
        Self {
            present_mode: PresentPreference::Fifo,
            desired_maximum_frame_latency: 2,
        }
    }
}

/// Outcome of presenting one frame to a window surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PresentOutcome {
    /// Frame was rendered and presented normally.
    Presented,
    /// Frame was rendered and presented, and the surface was reconfigured for future frames.
    PresentedAndReconfigured,
    /// Surface was lost or outdated and reconfigured; caller should redraw.
    Reconfigured,
    /// Surface could not provide a texture (timeout, occluded, etc.).
    Skipped,
}

pub(crate) fn tex2d(
    dev: &Device,
    label: Option<&str>,
    [width, height]: [u32; 2],
    format: TextureFormat,
    usage: TextureUsages,
) -> Texture {
    dev.create_texture(&TextureDescriptor {
        label,
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

pub(crate) fn buf(dev: &Device, label: &str, size: u64, usage: BufferUsages) -> Buffer {
    dev.create_buffer(&BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
    })
}

pub(crate) fn tex_view(t: &Texture) -> TextureView {
    t.create_view(&TextureViewDescriptor::default())
}

pub(crate) fn offscreen_instance() -> wgpu::Instance {
    let d = wgpu::InstanceDescriptor::new_without_display_handle();
    #[cfg(test)]
    let d = if std::env::var_os("IRUI_VELLO_PROBE").is_some() {
        d.with_env()
    } else {
        d
    };
    wgpu::Instance::new(d)
}

pub(crate) fn request_device(
    adapter: &wgpu::Adapter,
    label: &str,
    features: wgpu::Features,
) -> Result<(Device, Queue), GpuError> {
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some(label),
        required_features: features,
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..Default::default()
    }))
    .map_err(|error| GpuError::RequestDevice(Box::new(error)))
}

pub(crate) fn open_device(
    adapter: &wgpu::Adapter,
    label: &str,
    ts: bool,
) -> Result<(Device, Queue, String), GpuError> {
    let feats = if ts {
        adapter.features() & wgpu::Features::TIMESTAMP_QUERY
    } else {
        wgpu::Features::empty()
    };
    let (dev, q) = request_device(adapter, label, feats)?;
    Ok((dev, q, adapter.get_info().name))
}

pub(crate) fn request_offscreen(
    label: &str,
    ts: bool,
) -> Result<(Device, Queue, String), GpuError> {
    let adapter = pollster::block_on(offscreen_instance().request_adapter(
        &wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            ..Default::default()
        },
    ))
    .map_err(|error| GpuError::RequestAdapter(Box::new(error)))?;
    open_device(&adapter, label, ts)
}

pub(crate) fn map_read<T>(
    dev: &wgpu::Device,
    b: &wgpu::Buffer,
    secs: u64,
    f: impl FnOnce(&[u8]) -> T,
) -> Result<T, GpuError> {
    let (tx, rx) = channel();
    b.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        match rx.try_recv() {
            Ok(Ok(())) => break,
            Ok(Err(e)) => return Err(GpuError::BufferMap(Box::new(e))),
            Err(TryRecvError::Empty) => {
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    b.unmap();
                    return Err(GpuError::ReadbackTimedOut);
                };
                match dev.poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(rem),
                }) {
                    Ok(_) => {}
                    Err(wgpu::PollError::Timeout) => {
                        b.unmap();
                        return Err(GpuError::ReadbackTimedOut);
                    }
                    Err(_) => {
                        let _ = dev.poll(wgpu::PollType::Poll);
                        std::thread::yield_now();
                    }
                }
            }
            Err(TryRecvError::Disconnected) => return Err(GpuError::ReadbackCancelled),
        }
    }
    let out = f(&b.slice(..).get_mapped_range().expect("readback mapping"));
    b.unmap();
    Ok(out)
}

pub(crate) fn rgba8(
    dev: &wgpu::Device,
    q: &wgpu::Queue,
    tex: &wgpu::Texture,
    (w, h): (u32, u32),
    buf_label: &str,
    enc_label: &str,
) -> Result<Vec<u8>, GpuError> {
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let pitch = (w * 4).div_ceil(align) * align;
    let rb = buf(
        dev,
        buf_label,
        (pitch * h) as u64,
        wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
    );
    let mut enc = dev.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some(enc_label),
    });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &rb,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    q.submit(Some(enc.finish()));
    map_read(dev, &rb, 10, |m| {
        m.chunks(pitch as usize)
            .flat_map(|row| &row[..(w * 4) as usize])
            .copied()
            .collect()
    })
}

pub(crate) fn open_device_tracked(
    adapter: &wgpu::Adapter,
    label: &str,
    ts: bool,
) -> Result<(Device, Queue, String, Arc<AtomicBool>), GpuError> {
    let feats = if ts {
        adapter.features() & wgpu::Features::TIMESTAMP_QUERY
    } else {
        wgpu::Features::empty()
    };
    let (dev, q) = request_device(adapter, label, feats)?;
    let lost = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&lost);
    dev.set_device_lost_callback(move |_reason, _msg| {
        flag.store(true, Ordering::Release);
    });
    Ok((dev, q, adapter.get_info().name, lost))
}

#[cfg(test)]
pub(crate) fn surface_config(
    caps: &SurfaceCapabilities,
    format: TextureFormat,
    width: u32,
    height: u32,
    requested_mode: Option<&str>,
) -> SurfaceConfiguration {
    let pref = if requested_mode == Some("mailbox") {
        PresentPreference::Mailbox
    } else {
        PresentPreference::Fifo
    };
    surface_config_with_options(
        caps,
        format,
        width,
        height,
        SurfaceOptions {
            present_mode: pref,
            ..SurfaceOptions::default()
        },
    )
}

pub(crate) fn surface_config_with_options(
    caps: &SurfaceCapabilities,
    format: TextureFormat,
    width: u32,
    height: u32,
    options: SurfaceOptions,
) -> SurfaceConfiguration {
    let present_mode = options.present_mode.resolve(&caps.present_modes);
    SurfaceConfiguration {
        usage: TextureUsages::RENDER_ATTACHMENT,
        format,
        width: width.max(1),
        height: height.max(1),
        present_mode,
        alpha_mode: *caps
            .alpha_modes
            .first()
            .unwrap_or(&wgpu::CompositeAlphaMode::Auto),
        view_formats: vec![],
        desired_maximum_frame_latency: options.desired_maximum_frame_latency.max(1),
        color_space: wgpu::SurfaceColorSpace::Auto,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn request_surface_with_options(
    inst: &wgpu::Instance,
    surface: &Surface<'static>,
    label: &str,
    ts: bool,
    width: u32,
    height: u32,
    options: SurfaceOptions,
    pick: impl FnOnce(&[TextureFormat]) -> Option<TextureFormat>,
) -> Result<(Device, Queue, SurfaceConfiguration, String, Arc<AtomicBool>), GpuError> {
    let adapter = pollster::block_on(inst.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        compatible_surface: Some(surface),
        ..Default::default()
    }))
    .map_err(|error| GpuError::RequestAdapter(Box::new(error)))?;
    let caps = surface.get_capabilities(&adapter);
    let fmt = pick(&caps.formats).ok_or(GpuError::NoSurfaceFormat)?;
    let (dev, q, name, lost) = open_device_tracked(&adapter, label, ts)?;
    let cfg = surface_config_with_options(&caps, fmt, width, height, options);
    surface.configure(&dev, &cfg);
    Ok((dev, q, cfg, name, lost))
}

#[allow(dead_code)]
pub(crate) fn request_surface(
    inst: &wgpu::Instance,
    surface: &Surface<'static>,
    label: &str,
    ts: bool,
    width: u32,
    height: u32,
    pick: impl FnOnce(&[TextureFormat]) -> Option<TextureFormat>,
) -> Result<(Device, Queue, SurfaceConfiguration, String), GpuError> {
    let pref = std::env::var("IRUI_PRESENT_MODE")
        .map(|s| PresentPreference::from_env_str(&s))
        .unwrap_or_default();
    let (dev, q, cfg, name, _lost) = request_surface_with_options(
        inst,
        surface,
        label,
        ts,
        width,
        height,
        SurfaceOptions {
            present_mode: pref,
            ..SurfaceOptions::default()
        },
        pick,
    )?;
    Ok((dev, q, cfg, name))
}

pub(crate) fn present_surface_checked(
    surface: &Surface<'static>,
    dev: &Device,
    q: &Queue,
    cfg: Option<&SurfaceConfiguration>,
    draw: impl FnOnce(&TextureView),
) -> PresentOutcome {
    match surface.get_current_texture() {
        wgpu::CurrentSurfaceTexture::Success(frame) => {
            let view = tex_view(&frame.texture);
            draw(&view);
            drop(view);
            q.present(frame);
            PresentOutcome::Presented
        }
        wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
            let view = tex_view(&frame.texture);
            draw(&view);
            drop(view);
            q.present(frame);
            if let Some(c) = cfg {
                surface.configure(dev, c);
                return PresentOutcome::PresentedAndReconfigured;
            }
            PresentOutcome::Presented
        }
        wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
            if let Some(c) = cfg {
                surface.configure(dev, c);
                return PresentOutcome::Reconfigured;
            }
            PresentOutcome::Skipped
        }
        _ => PresentOutcome::Skipped,
    }
}
