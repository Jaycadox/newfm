//! Optional in-window overlay blur. Keep the scene boundary in the display
//! list, so it follows the right surface through replay and detached windows.
//! A stock renderer paints the same scrim with a zero-width border.
use gpui::{Bounds, Hsla, PaintQuad, Pixels, Scene};
use std::sync::atomic::{AtomicBool, Ordering};
use wgpu::*;

static ENABLED: AtomicBool = AtomicBool::new(false);
const TAG: f32 = 0.7836142;
const VERSION: f32 = 0.1827331;

pub fn enable_backdrops(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed)
}

/// Start a new compositing pass in front of the window contents. The unused
/// RGB of the transparent border carries the pass tag and number of levels
/// through GPUI's public PaintQuad API. No extra texture, draw or synchronization
/// is needed for a regular scrim. Strength zero produces an ordinary fill.
pub fn backdrop(bounds: Bounds<Pixels>, tint: Hsla, strength: u8) -> PaintQuad {
    let quad = gpui::fill(bounds, tint);
    if strength == 0 {
        return quad;
    }
    quad.border_color(gpui::hsla(TAG, VERSION, strength.min(5) as f32 / 8., 0.))
}
#[derive(Default)]
pub(crate) struct Backdrop {
    gpu: Option<Box<Filter>>,
    pub(crate) cut: Option<usize>,
}
struct Level {
    view: TextureView,
    binding: BindGroup,
}
pub(crate) struct Filter {
    format: TextureFormat,
    size: (u32, u32),
    layout: BindGroupLayout,
    sampler: Sampler,
    reduce: RenderPipeline,
    expand: RenderPipeline,
    levels: Vec<Level>,
}
impl Backdrop {
    pub(crate) fn prepare(
        &mut self,
        scene: &Scene,
        device: &Device,
        format: TextureFormat,
        size: (u32, u32),
    ) {
        let cut = if ENABLED.load(Ordering::Relaxed)
            && u64::from(size.0) * u64::from(size.1) <= 16_777_216
        {
            scene.quads.iter().position(|q| {
                let c = q.border_color;
                c.h == TAG && c.s == VERSION && c.a == 0.
            })
        } else {
            None
        };
        self.cut = cut;
        let Some(index) = cut else {
            // Closing a picker immediately returns all large render targets.
            if let Some(gpu) = self.gpu.as_mut() {
                gpu.levels.clear()
            }
            return;
        };
        let depth = (scene.quads[index].border_color.l * 8.)
            .round()
            .clamp(1., 5.) as usize;
        if self.gpu.as_ref().is_none_or(|g| g.format != format) {
            self.gpu = Some(Box::new(Filter::new(device, format)));
        }
        self.gpu.as_mut().unwrap().resize(device, size, depth)
    }
    pub(crate) fn active(&self) -> Option<(usize, &Filter)> {
        Some((self.cut?, self.gpu.as_deref()?))
    }
}
impl Filter {
    fn new(device: &Device, format: TextureFormat) -> Self {
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("overlay_blur"),
            source: ShaderSource::Wgsl(include_str!("backdrop.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("overlay_blur_layout"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let descriptor = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("overlay_blur_pipeline"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let create = |entry: &str| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&descriptor),
                vertex: VertexState {
                    module: &module,
                    entry_point: Some("vertex"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    targets: &[Some(format.into())],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("overlay_blur_sampler"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        Self {
            format,
            layout,
            sampler,
            reduce: create("reduce"),
            expand: create("expand"),
            levels: Vec::new(),
            size: (0, 0),
        }
    }
    fn resize(&mut self, device: &Device, size: (u32, u32), depth: usize) {
        if self.size != size {
            self.levels.clear();
            self.size = size;
        }
        self.levels.truncate(depth + 1);
        for i in self.levels.len()..=depth {
            let tex = device.create_texture(&TextureDescriptor {
                label: Some("overlay_blur_level"),
                texture_binding_view_dimension: None,
                size: Extent3d {
                    width: size.0.div_ceil(1 << i),
                    height: size.1.div_ceil(1 << i),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: self.format,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let view = tex.create_view(&Default::default());
            let binding = device.create_bind_group(&BindGroupDescriptor {
                label: Some("overlay_blur_texture"),
                layout: &self.layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(&view),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            self.levels.push(Level { view, binding })
        }
    }
    pub(crate) fn input(&self) -> &TextureView {
        &self.levels[0].view
    }
    pub(crate) fn apply(&self, encoder: &mut CommandEncoder, output: &TextureView) {
        let mut run = |from: usize, to: &TextureView, pipeline: &RenderPipeline| {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("overlay_blur_pass"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: to,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.levels[from].binding, &[]);
            pass.draw(0..3, 0..1);
        };
        for i in 1..self.levels.len() {
            run(i - 1, &self.levels[i].view, &self.reduce)
        }
        for i in (2..self.levels.len()).rev() {
            run(i, &self.levels[i - 1].view, &self.expand)
        }
        run(1, output, &self.expand)
    }
}
