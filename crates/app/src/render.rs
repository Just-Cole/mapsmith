//! Everything that touches the GPU.

use crate::stream::{Look, ModelData, Pass, TextureData, STRIDE};
use mapsmith_core::texture::Format;
use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use wgpu::util::DeviceExt;

pub const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SKY: [f32; 3] = [0.42, 0.56, 0.74];

pub struct Texture {
    view: wgpu::TextureView,
    pub bytes: usize,
}

pub struct Part {
    first: u32,
    count: u32,
    pub pass: Pass,
    glow: bool,
    pub look: Look,
    /// Textures found so far, in the order `look` names them.
    pub found: Vec<Option<Arc<Texture>>>,
    /// Has everything it's going to get.
    pub done: bool,
    bind: Option<wgpu::BindGroup>,
}

impl Part {
    pub fn satisfied(&self) -> bool {
        self.look.slots().iter().zip(&self.found).all(|(s, f)| s.is_none() || f.is_some())
    }
}

pub struct Level {
    until: f32,
    pub parts: Vec<Part>,
    pub triangles: usize,
}

/// What clicks are tested against.
pub struct Solid {
    pub points: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

pub struct Model {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    wide: wgpu::IndexFormat,
    pub levels: Vec<Level>,
    pub solid: Solid,
    pub texture_names: Vec<(u32, String)>,
    pub bounds: [[f32; 3]; 2],
    pub center: [f32; 3],
    pub radius: f32,
    pub bytes: usize,
    /// Every part has what it's going to get.
    pub done: bool,
}

impl Model {
    /// Which detail level to draw from this far off.
    pub fn level(&self, distance: f32) -> usize {
        self.levels.iter().position(|l| distance < l.until).unwrap_or(self.levels.len().saturating_sub(1))
    }
}

/// Copies of one model at one detail level.
pub struct Group<'a> {
    pub model: &'a Model,
    pub level: usize,
    pub copies: std::ops::Range<u32>,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Instance {
    pub at: [f32; 3],
    pub rot: [f32; 4],
    pub scale: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Dot {
    /// Relative to the camera.
    pub at: [f32; 3],
    pub color: [u8; 4],
}

pub struct Camera {
    pub eye: [f32; 3],
    /// Clockwise from north (+y), radians.
    pub yaw: f32,
    pub pitch: f32,
    /// Nothing closer than this is drawn.
    pub near: f32,
}

type V3 = [f32; 3];
pub fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

impl Camera {
    pub fn axes(&self) -> (V3, V3, V3) {
        let ((sy, cy), (sp, cp)) = (self.yaw.sin_cos(), self.pitch.sin_cos());
        ([sy * cp, cy * cp, sp], [cy, -sy, 0.0], [-sy * sp, -cy * sp, cp])
    }
    pub const NEAR: f32 = 0.1;
    fn tan(aspect: f32) -> (f32, f32) {
        let t = 0.5f32;
        (t * aspect, t)
    }
    /// Camera at the origin, infinite far plane, depth 1 at the near plane and 0 at infinity.
    fn matrix(&self, aspect: f32) -> [[f32; 4]; 4] {
        let (f, r, u) = self.axes();
        let (tx, ty) = Self::tan(aspect);
        let col = |i: usize| [r[i] / tx, u[i] / ty, 0.0, f[i]];
        [col(0), col(1), col(2), [0.0, 0.0, self.near, 0.0]]
    }
    /// Direction through a point on screen, given as 0 to 1 across and down.
    pub fn ray(&self, x: f32, y: f32, aspect: f32) -> V3 {
        let (f, r, u) = self.axes();
        let (tx, ty) = Self::tan(aspect);
        let (sx, sy) = ((x * 2.0 - 1.0) * tx, (1.0 - y * 2.0) * ty);
        let v: V3 = std::array::from_fn(|i| f[i] + r[i] * sx + u[i] * sy);
        let l = dot(v, v).sqrt();
        v.map(|c| c / l)
    }
    /// Is a sphere (centre relative to the eye) in view?
    pub fn sees(&self, c: V3, radius: f32, aspect: f32) -> bool {
        let (f, r, u) = self.axes();
        let (tx, ty) = Self::tan(aspect);
        let z = dot(c, f);
        let side = |v: V3, t: f32| dot(c, v).abs() <= z * t + radius * (1.0 + t * t).sqrt();
        z > -radius && side(r, tx) && side(u, ty)
    }
}

#[derive(Clone)]
pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub bc: bool,
    pub adapter_name: String,
}

impl Gpu {
    pub fn new(instance: &wgpu::Instance, surface: Option<&wgpu::Surface>) -> Result<(Self, wgpu::Adapter), String> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: surface,
            force_fallback_adapter: false,
        }))
        .ok_or("no usable graphics card or driver")?;
        let bc = adapter.features().contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: None,
                required_features: if bc { wgpu::Features::TEXTURE_COMPRESSION_BC } else { wgpu::Features::empty() },
                required_limits: wgpu::Limits { max_buffer_size: adapter.limits().max_buffer_size, ..Default::default() },
                memory_hints: Default::default(),
            },
            None,
        ))
        .map_err(|e| e.to_string())?;
        Ok((Gpu { device, queue, bc, adapter_name: adapter.get_info().name }, adapter))
    }
}

/// What's needed to put models and textures on the graphics card. Shared with the loading
/// threads, so the one that draws never waits for an upload.
pub struct Kit {
    pub gpu: Gpu,
    material_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    white: Texture,
    black: Texture,
    water: Texture,
    /// Longest side of a texture, from the quality setting.
    pub texture_size: AtomicUsize,
}

pub struct Renderer {
    pub kit: Arc<Kit>,
    globals: wgpu::Buffer,
    globals_bind: wgpu::BindGroup,
    ground: wgpu::RenderPipeline,
    lines: wgpu::RenderPipeline,
    line_buffer: wgpu::Buffer,
    /// By pass, then glowing or not.
    pipelines: Vec<[wgpu::RenderPipeline; 2]>,
    instances: wgpu::Buffer,
    depth: Option<(u32, u32, wgpu::TextureView)>,
}

#[derive(Default, Clone, Copy)]
pub struct Stats {
    pub objects: usize,
    pub triangles: usize,
    pub draws: usize,
}

/// Below this many draws, splitting the work costs more than it saves.
const SPLIT: usize = 800;
const PASSES: [Pass; 4] = [Pass::Solid, Pass::Cutout, Pass::Decal, Pass::Glass];

impl Renderer {
    pub fn new(gpu: Gpu, target: wgpu::TextureFormat) -> Self {
        let d = &gpu.device;
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None };
        let globals_layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None })],
        });
        let material_layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &std::array::from_fn::<_, 6, _>(|i| {
                let ty = match i {
                    0 => wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    _ => wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                };
                entry(i as u32, wgpu::ShaderStages::FRAGMENT, ty)
            }),
        });
        let globals = d.create_buffer(&wgpu::BufferDescriptor { label: None, size: 80, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let globals_bind = d.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &globals_layout, entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() }] });
        let sampler = d.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            anisotropy_clamp: 8,
            ..Default::default()
        });
        let shader = d.create_shader_module(wgpu::include_wgsl!("map.wgsl"));
        let layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[&globals_layout, &material_layout], push_constant_ranges: &[] });
        let make = |pass: Pass, glow: bool, fragment: &str| {
            let blended = matches!(pass, Pass::Decal | Pass::Glass);
            let constants = HashMap::from([("GLOW".to_string(), glow as u32 as f64)]);
            d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[
                        wgpu::VertexBufferLayout { array_stride: STRIDE as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Unorm8x4, 4 => Float32x2, 5 => Unorm8x4] },
                        wgpu::VertexBufferLayout { array_stride: 36, step_mode: wgpu::VertexStepMode::Instance, attributes: &wgpu::vertex_attr_array![6 => Float32x3, 7 => Float32x4, 8 => Float32x2] },
                    ],
                },
                primitive: wgpu::PrimitiveState { cull_mode: if pass == Pass::Cutout { None } else { Some(wgpu::Face::Back) }, ..Default::default() },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: !blended,
                    depth_compare: wgpu::CompareFunction::GreaterEqual,
                    stencil: Default::default(),
                    bias: if pass == Pass::Decal { wgpu::DepthBiasState { constant: 16, slope_scale: 1.0, clamp: 0.0 } } else { Default::default() },
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: wgpu::PipelineCompilationOptions { constants: &constants, ..Default::default() },
                    targets: &[Some(wgpu::ColorTargetState { format: target, blend: blended.then_some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview: None,
                cache: None,
            })
        };
        let by_pass = |p| match p {
            Pass::Solid => "solid",
            Pass::Cutout => "cutout",
            _ => "blended",
        };
        let pipelines = PASSES.map(|p| [make(p, false, by_pass(p)), make(p, true, by_pass(p))]).into_iter().collect();
        let ground = make(Pass::Solid, false, "ground");
        let line_layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[&globals_layout], push_constant_ranges: &[] });
        let lines = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&line_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("line_vs"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout { array_stride: 16, step_mode: wgpu::VertexStepMode::Vertex, attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Unorm8x4] }],
            },
            primitive: Default::default(),
            // Handles stay visible through walls.
            depth_stencil: Some(wgpu::DepthStencilState { format: DEPTH, depth_write_enabled: false, depth_compare: wgpu::CompareFunction::Always, stencil: Default::default(), bias: Default::default() }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("line_fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: target, blend: Some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview: None,
            cache: None,
        });
        let line_buffer = Self::vertex_buffer(d, 16 * 4096);
        let instances = Self::instance_buffer(d, 4096);
        let flat = |c: [u8; 4]| Kit::upload(&gpu, &TextureData { name: 0, format: Format::Rgba8, mips: vec![(1, 1, c.to_vec())] });
        let (white, black, water) = (flat([190, 190, 190, 255]), flat([0, 0, 0, 255]), flat([38, 82, 96, 215]));
        let kit = Arc::new(Kit { material_layout, sampler, white, black, water, texture_size: AtomicUsize::new(1024), gpu });
        Renderer { kit, globals, globals_bind, ground, lines, line_buffer, pipelines, instances, depth: None }
    }

    fn vertex_buffer(d: &wgpu::Device, size: usize) -> wgpu::Buffer {
        d.create_buffer(&wgpu::BufferDescriptor { label: None, size: size as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
    }
    fn instance_buffer(d: &wgpu::Device, n: usize) -> wgpu::Buffer {
        Self::vertex_buffer(d, n * 36)
    }

}

impl Kit {
    pub fn texture(&self, t: &TextureData) -> Arc<Texture> {
        Arc::new(Self::upload(&self.gpu, t))
    }

    fn upload(gpu: &Gpu, t: &TextureData) -> Texture {
        use wgpu::TextureFormat as F;
        let format = match t.format {
            Format::Bc1 => F::Bc1RgbaUnormSrgb,
            Format::Bc2 => F::Bc2RgbaUnormSrgb,
            Format::Bc3 => F::Bc3RgbaUnormSrgb,
            Format::Bc7 => F::Bc7RgbaUnormSrgb,
            Format::Bgra8 => F::Bgra8UnormSrgb,
            _ => F::Rgba8UnormSrgb,
        };
        let size = |w: usize, h: usize| wgpu::Extent3d { width: w as u32, height: h as u32, depth_or_array_layers: 1 };
        let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: size(t.mips[0].0, t.mips[0].1),
            mip_level_count: t.mips.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let (block, _) = format.block_dimensions();
        let mut bytes = 0;
        for (level, (w, h, data)) in t.mips.iter().enumerate() {
            bytes += data.len();
            let up = |v: usize| v.next_multiple_of(block as usize);
            gpu.queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: level as u32, origin: Default::default(), aspect: wgpu::TextureAspect::All },
                data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(t.format.row(*w) as u32), rows_per_image: None },
                size(up(*w), up(*h)),
            );
        }
        Texture { view: tex.create_view(&Default::default()), bytes }
    }

    /// Point a part at the textures found for it so far.
    pub fn dress(&self, p: &mut Part) {
        let get = |i: usize, other| p.found.get(i).and_then(|t| t.as_deref()).map_or(other, |t| &t.view);
        let (white, black) = (&self.white.view, &self.black.view);
        let views = match p.look {
            Look::Ground(_) => [get(0, white), get(1, get(0, white)), get(2, get(0, white)), get(3, get(0, white)), get(4, black)],
            Look::Water => [&self.water.view, white, white, white, black],
            Look::Plain(_) => [get(0, white), white, white, white, black],
        };
        let mut entries = vec![wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Sampler(&self.sampler) }];
        entries.extend(views.iter().enumerate().map(|(i, v)| wgpu::BindGroupEntry { binding: i as u32 + 1, resource: wgpu::BindingResource::TextureView(v) }));
        p.bind = Some(self.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.material_layout, entries: &entries }));
    }

    pub fn model(&self, m: ModelData) -> Model {
        let own: HashMap<u32, Arc<Texture>> = m.textures.iter().map(|t| (t.name, self.texture(t))).collect();
        let buffer = |data: &[u8], usage| self.gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: data, usage });
        let points: Vec<[f32; 3]> = m.vertices.chunks_exact(STRIDE).map(|v| std::array::from_fn(|i| f32::from_le_bytes(v[i * 4..i * 4 + 4].try_into().unwrap()))).collect();
        let mut triangles = vec![];
        for p in m.levels.first().into_iter().flat_map(|l| &l.parts).filter(|p| p.pass != Pass::Decal) {
            triangles.extend(m.indices[p.first_index as usize..][..p.index_count as usize].chunks_exact(3).map(|t| [t[0], t[1], t[2]]));
        }
        let mut bounds = [[f32::MAX; 3], [f32::MIN; 3]];
        for p in &points {
            (0..3).for_each(|i| (bounds[0][i], bounds[1][i]) = (bounds[0][i].min(p[i]), bounds[1][i].max(p[i])));
        }
        // Half the memory when every vertex number fits in 16 bits.
        let (wide, indices) = if points.len() <= 0xFFFF {
            let mut v: Vec<u16> = m.indices.iter().map(|i| *i as u16).collect();
            v.resize(v.len().next_multiple_of(2), 0);
            (wgpu::IndexFormat::Uint16, bytemuck::cast_slice(&v).to_vec())
        } else {
            (wgpu::IndexFormat::Uint32, bytemuck::cast_slice(&m.indices).to_vec())
        };
        let levels: Vec<Level> = m
            .levels
            .into_iter()
            .map(|l| Level {
                until: l.until,
                triangles: l.parts.iter().map(|p| p.index_count as usize / 3).sum(),
                parts: l
                    .parts
                    .into_iter()
                    .map(|p| {
                        let found = p.look.slots().iter().map(|t| t.and_then(|t| own.get(&t).cloned())).collect();
                        let mut part = Part { first: p.first_index, count: p.index_count, pass: p.pass, glow: p.glow, look: p.look, found, done: false, bind: None };
                        part.done = part.satisfied();
                        self.dress(&mut part);
                        part
                    })
                    .collect(),
            })
            .collect();
        Model {
            done: levels.iter().flat_map(|l| &l.parts).all(|p| p.done),
            solid: Solid { points, triangles },
            texture_names: m.texture_names,
            bounds,
            vertices: buffer(&m.vertices, wgpu::BufferUsages::VERTEX),
            indices: buffer(&indices, wgpu::BufferUsages::INDEX),
            wide,
            bytes: m.vertices.len() + indices.len() + own.values().map(|t| t.bytes).sum::<usize>(),
            levels,
            center: m.center,
            radius: m.radius,
        }
    }
}

impl Renderer {
    /// Draw groups of copies, nearest group first. `instances` holds all the copies.
    pub fn draw(&mut self, view: &wgpu::TextureView, (w, h): (u32, u32), cam: &Camera, groups: &[Group], instances: &[Instance], overlay: &[Dot], fog: f32) -> Stats {
        let gpu = &self.kit.gpu;
        if self.depth.as_ref().is_none_or(|d| (d.0, d.1) != (w, h)) {
            let t = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            self.depth = Some((w, h, t.create_view(&Default::default())));
        }
        if (instances.len() * 36) as u64 > self.instances.size() {
            self.instances = Self::instance_buffer(&gpu.device, instances.len().next_power_of_two());
        }
        gpu.queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(instances));
        let mut g = [0f32; 20];
        for (i, c) in cam.matrix(w as f32 / h as f32).iter().enumerate() {
            g[i * 4..i * 4 + 4].copy_from_slice(c);
        }
        g[16..].copy_from_slice(&[SKY[0], SKY[1], SKY[2], fog]);
        gpu.queue.write_buffer(&self.globals, 0, bytemuck::cast_slice(&g));
        if std::mem::size_of_val(overlay) as u64 > self.line_buffer.size() {
            self.line_buffer = Self::vertex_buffer(&gpu.device, std::mem::size_of_val(overlay).next_power_of_two());
        }
        gpu.queue.write_buffer(&self.line_buffer, 0, bytemuck::cast_slice(overlay));

        let parts: usize = groups.iter().map(|g| g.model.levels[g.level].parts.len()).sum();
        let this = &*self;
        // See-through things go far to near, after everything solid, so they stay in one piece.
        let clear = || this.record(view, groups, true, false, overlay);
        let mut lists: Vec<(wgpu::CommandBuffer, usize)> = vec![];
        if parts < SPLIT {
            lists.push(this.record(view, groups, false, true, &[]));
            lists.push(clear());
        } else {
            let n = std::thread::available_parallelism().map_or(4, |n| n.get() / 2).clamp(2, 6).min(groups.len().max(1));
            std::thread::scope(|s| {
                let jobs: Vec<_> = groups.chunks(groups.len().div_ceil(n)).enumerate().map(|(i, c)| s.spawn(move || this.record(view, c, false, i == 0, &[]))).collect();
                let last = clear();
                lists.extend(jobs.into_iter().map(|j| j.join().expect("drawing thread")));
                lists.push(last);
            });
        }
        let stats = Stats { objects: instances.len(), triangles: groups.iter().map(|g| g.model.levels[g.level].triangles * g.copies.len()).sum(), draws: lists.iter().map(|l| l.1).sum() };
        gpu.queue.submit(lists.into_iter().map(|l| l.0));
        stats
    }

    /// Write down the commands for some groups: either the solid passes or the see-through ones.
    fn record(&self, view: &wgpu::TextureView, groups: &[Group], clear: bool, first: bool, overlay: &[Dot]) -> (wgpu::CommandBuffer, usize) {
        let mut draws = 0;
        let mut enc = self.kit.gpu.device.create_command_encoder(&Default::default());
        {
            let sky = wgpu::Color { r: SKY[0] as f64, g: SKY[1] as f64, b: SKY[2] as f64, a: 1.0 };
            let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: if first { wgpu::LoadOp::Clear(sky) } else { wgpu::LoadOp::Load }, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth.as_ref().unwrap().2,
                    depth_ops: Some(wgpu::Operations { load: if first { wgpu::LoadOp::Clear(0.0) } else { wgpu::LoadOp::Load }, store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            p.set_bind_group(0, &self.globals_bind, &[]);
            p.set_vertex_buffer(1, self.instances.slice(..));
            let mut pipeline: Option<*const wgpu::RenderPipeline> = None;
            for (k, pass) in PASSES.iter().enumerate().filter(|(k, _)| (*k >= 2) == clear) {
                for i in 0..groups.len() {
                    let g = &groups[if clear { groups.len() - 1 - i } else { i }];
                    let m = g.model;
                    let mut bound = false;
                    for part in m.levels[g.level].parts.iter().filter(|x| x.pass == *pass) {
                        // A decal or window with nothing on it would be a grey slab.
                        if clear && !part.found.iter().any(Option::is_some) && part.look != Look::Water {
                            continue;
                        }
                        if !bound {
                            p.set_vertex_buffer(0, m.vertices.slice(..));
                            p.set_index_buffer(m.indices.slice(..), m.wide);
                            bound = true;
                        }
                        let want = if matches!(part.look, Look::Ground(_)) && k == 0 { &self.ground } else { &self.pipelines[k][part.glow as usize] };
                        if pipeline != Some(want as *const _) {
                            p.set_pipeline(want);
                            pipeline = Some(want);
                        }
                        p.set_bind_group(1, part.bind.as_ref(), &[]);
                        p.draw_indexed(part.first..part.first + part.count, 0, g.copies.clone());
                        draws += 1;
                    }
                }
            }
            if !overlay.is_empty() {
                p.set_pipeline(&self.lines);
                p.set_vertex_buffer(0, self.line_buffer.slice(..));
                p.draw(0..overlay.len() as u32, 0..1);
            }
        }
        (enc.finish(), draws)
    }
}
