//! 그림을 GPU 로 그린다. 색 변환과 크기 맞추기는 셰이더가 한다.

use std::sync::Arc;

use thuminal_screen_core::Decoded;
use wgpu::{BindGroup, BindingResource, CurrentSurfaceTexture, TextureFormat};
use winit::window::Window;

/// 창들이 함께 쓰는 것
pub struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    shader: wgpu::ShaderModule,
    sampler: wgpu::Sampler,
}

impl Gpu {
    /// 첫 창과 함께 만든다 (그 창에 그릴 수 있는 GPU 를 골라야 한다)
    pub fn new(window: &Arc<Window>) -> Result<(Self, wgpu::Surface<'static>), String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let surface = instance.create_surface(window.clone()).map_err(|e| format!("화면을 그릴 준비를 하지 못했어요: {e}"))?;
        let options = wgpu::RequestAdapterOptions { compatible_surface: Some(&surface), ..Default::default() };
        let adapter = block_on(instance.request_adapter(&options)).map_err(|e| format!("화면을 그릴 GPU를 찾지 못했어요: {e}"))?;
        let info = adapter.get_info();
        tracing::info!(event = "gpu", name = info.name, backend = %info.backend);
        let device = wgpu::DeviceDescriptor {
            // 큰 모니터(5K 넘게)도 한 장에 담는다
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        };
        let (device, queue) = block_on(adapter.request_device(&device)).map_err(|e| format!("GPU를 열지 못했어요: {e}"))?;
        // 그리기 오류 하나로 창을 끄지 않는다 (기본은 panic 이다)
        device.on_uncaptured_error(Arc::new(|e| tracing::error!(event = "gpu_error", error = %e)));
        let shader = device.create_shader_module(wgpu::include_wgsl!("video.wgsl"));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
        Ok((Self { instance, adapter, device, queue, shader, sampler }, surface))
    }

    pub fn surface(&self, window: &Arc<Window>) -> Result<wgpu::Surface<'static>, String> {
        self.instance.create_surface(window.clone()).map_err(|e| format!("창을 하나 더 열지 못했어요: {e}"))
    }
}

/// 창 하나의 그림판
pub struct Canvas {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    video: Option<Video>,
}

struct Video {
    size: (u32, u32),
    planes: [wgpu::Texture; 3],
    bind: BindGroup,
}

/// 창 안의 자리 (물리 픽셀)
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Area {
    /// 이 자리 안에 그림을 비율대로 가운데 맞춘다. 크기가 거의 같으면 1:1 로 둬 글자가 번지지 않는다
    pub fn fit(self, (w, h): (u32, u32)) -> Self {
        let (w, h) = (w.max(1) as f32, h.max(1) as f32);
        let mut scale = (self.width / w).min(self.height / h);
        if (scale - 1.0).abs() * w.max(h) < 2.0 && w <= self.width && h <= self.height {
            scale = 1.0;
        }
        let (width, height) = ((w * scale).round().min(self.width), (h * scale).round().min(self.height));
        Self { x: self.x + ((self.width - width) / 2.0).floor(), y: self.y + ((self.height - height) / 2.0).floor(), width, height }
    }

    /// 자리 안의 비율(0~1). 밖이면 `None`
    pub fn inside(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let (u, v) = self.at(x, y);
        ((0.0..1.0).contains(&u) && (0.0..1.0).contains(&v)).then_some((u, v))
    }

    /// 밖이면 가장 가까운 끝
    pub fn clamped(&self, x: f32, y: f32) -> (f32, f32) {
        let (u, v) = self.at(x, y);
        (u.clamp(0.0, 1.0), v.clamp(0.0, 1.0))
    }

    fn at(&self, x: f32, y: f32) -> (f32, f32) {
        ((x - self.x) / self.width.max(1.0), (y - self.y) / self.height.max(1.0))
    }
}

/// 이번에 그릴 막대 · 글 (egui 가 만든 것)
pub struct Overlay<'a> {
    pub renderer: &'a mut egui_wgpu::Renderer,
    pub shapes: &'a [egui::ClippedPrimitive],
    pub textures: egui::TexturesDelta,
    pub scale: f32,
}

impl Canvas {
    pub fn new(gpu: &Gpu, surface: wgpu::Surface<'static>, window: Arc<Window>) -> Result<Self, String> {
        let size = window.inner_size();
        let caps = surface.get_capabilities(&gpu.adapter);
        let mut config = surface.get_default_config(&gpu.adapter, size.width.max(1), size.height.max(1)).ok_or("이 GPU로는 이 창에 그릴 수 없어요")?;
        if let Some(f) = caps.formats.iter().find(|f| matches!(f, TextureFormat::Bgra8Unorm | TextureFormat::Rgba8Unorm)) {
            config.format = *f;
        }
        // 새 그림이 줄을 서지 않게 한다. 화면이 찢어지는 방식(Immediate)은 쓰지 않는다
        config.present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) { wgpu::PresentMode::Mailbox } else { wgpu::PresentMode::Fifo };
        config.desired_maximum_frame_latency = 1;
        surface.configure(&gpu.device, &config);

        let pipeline = gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("video"),
            layout: None,
            vertex: wgpu::VertexState { module: &gpu.shader, entry_point: Some("corner"), compilation_options: Default::default(), buffers: &[] },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &gpu.shader,
                entry_point: Some(if config.format.is_srgb() { "srgb" } else { "plain" }),
                compilation_options: Default::default(),
                targets: &[Some(config.format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        Ok(Self { window, surface, config, pipeline, video: None })
    }

    pub fn format(&self) -> TextureFormat {
        self.config.format
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn resize(&mut self, gpu: &Gpu, width: u32, height: u32) {
        if width > 0 && height > 0 && (width, height) != self.size() {
            (self.config.width, self.config.height) = (width, height);
            self.surface.configure(&gpu.device, &self.config);
        }
    }

    pub fn picture_size(&self) -> Option<(u32, u32)> {
        self.video.as_ref().map(|v| v.size)
    }

    /// 다른 모니터로 바꾸면 앞 그림을 지운다
    pub fn clear(&mut self) {
        self.video = None;
    }

    pub fn upload(&mut self, gpu: &Gpu, p: &Decoded) {
        let size = (p.width, p.height);
        if self.video.as_ref().is_none_or(|v| v.size != size) {
            self.video = Some(Video::new(gpu, &self.pipeline, size));
        }
        let Some(video) = &self.video else { return };
        for (texture, data) in video.planes.iter().zip([&p.y, &p.u, &p.v]) {
            let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(texture.width()), rows_per_image: None };
            gpu.queue.write_texture(texture.as_image_copy(), data, layout, texture.size());
        }
    }

    /// 그림을 `area` 에, 그 위에 막대를 그린다. 창이 아직 그릴 때가 아니면 거짓
    pub fn draw(&mut self, gpu: &Gpu, area: Area, background: wgpu::Color, mut over: Overlay<'_>) -> bool {
        // 창에 그리지 못한 차례에도 올려야 한다. 글자 그림은 바뀐 조각만 온다
        for (id, deltas) in over.textures.set.drain() {
            for delta in &deltas {
                over.renderer.update_texture(&gpu.device, &gpu.queue, id, delta);
            }
        }
        let gone = std::mem::take(&mut over.textures.free);
        let (texture, stale) = match self.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(t) => (t, false),
            CurrentSurfaceTexture::Suboptimal(t) => (t, true),
            CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&gpu.device, &self.config);
                return false;
            }
            CurrentSurfaceTexture::Lost => {
                match gpu.surface(&self.window) {
                    Ok(s) => self.surface = s,
                    Err(e) => tracing::error!(event = "surface_lost", error = e),
                }
                self.surface.configure(&gpu.device, &self.config);
                return false;
            }
            CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded | CurrentSurfaceTexture::Validation => return true,
        };
        let view = texture.texture.create_view(&Default::default());
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [self.config.width, self.config.height], pixels_per_point: over.scale };
        let mut commands = over.renderer.update_buffers(&gpu.device, &gpu.queue, &mut encoder, over.shapes, &screen);
        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("window"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(background), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            if let Some(video) = &self.video
                && area.width >= 1.0
                && area.height >= 1.0
            {
                pass.set_viewport(area.x, area.y, area.width, area.height, 0.0, 1.0);
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &video.bind, &[]);
                pass.draw(0..3, 0..1);
                pass.set_viewport(0.0, 0.0, self.config.width as f32, self.config.height as f32, 0.0, 1.0);
            }
            over.renderer.render(&mut pass, over.shapes, &screen);
        }
        commands.push(encoder.finish());
        gpu.queue.submit(commands);
        gpu.queue.present(texture);
        // 그린 것을 내보낸 뒤라야 바꿀 수 있다
        if stale {
            self.surface.configure(&gpu.device, &self.config);
        }
        for id in &gone {
            over.renderer.free_texture(id);
        }
        true
    }
}

impl Video {
    fn new(gpu: &Gpu, pipeline: &wgpu::RenderPipeline, (w, h): (u32, u32)) -> Self {
        let plane = |width, height| {
            gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("plane"),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let planes = [plane(w, h), plane(w / 2, h / 2), plane(w / 2, h / 2)];
        let views = planes.each_ref().map(|p| p.create_view(&Default::default()));
        let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
        let bind = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("video"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                entry(0, BindingResource::TextureView(&views[0])),
                entry(1, BindingResource::TextureView(&views[1])),
                entry(2, BindingResource::TextureView(&views[2])),
                entry(3, BindingResource::Sampler(&gpu.sampler)),
            ],
        });
        Self { size: (w, h), planes, bind }
    }
}

/// GPU 를 여는 두 번만 기다린다. 창 쪽에는 비동기 런타임이 없다
fn block_on<F: Future>(f: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Arc::new(Unpark(std::thread::current())).into();
    let mut cx = std::task::Context::from_waker(&waker);
    let mut f = std::pin::pin!(f);
    loop {
        if let std::task::Poll::Ready(r) = f.as_mut().poll(&mut cx) {
            return r;
        }
        std::thread::park();
    }
}

#[cfg(test)]
mod tests {
    use super::Area;

    #[test]
    fn pictures_keep_their_shape_and_points_map_back() {
        let window = Area { x: 0.0, y: 40.0, width: 1000.0, height: 600.0 };
        let wide = window.fit((2000, 1000));
        assert_eq!(wide, Area { x: 0.0, y: 90.0, width: 1000.0, height: 500.0 });
        assert_eq!(wide.inside(500.0, 340.0), Some((0.5, 0.5)));
        assert_eq!(wide.inside(500.0, 80.0), None);
        assert_eq!(wide.clamped(-20.0, 5000.0), (0.0, 1.0));
        // 딱 맞거나 한 픽셀 모자라면 늘리지 않는다
        assert_eq!(window.fit((999, 599)), Area { x: 0.0, y: 40.0, width: 999.0, height: 599.0 });
        assert_eq!(window.fit((500, 300)).width, 1000.0);
    }
}
