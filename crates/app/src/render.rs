//! Everything that touches the GPU.

use crate::stream::{ModelData, Pass, TextureData};
use mapsmith_core::texture::Format;
use std::collections::HashMap;
use std::sync::Arc;
use wgpu::util::DeviceExt;

pub const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SKY: [f32; 3] = [0.42, 0.56, 0.74];

pub struct Material {
    bind: wgpu::BindGroup,
    pub bytes: usize,
}

pub struct Part {
    first: u32,
    count: u32,
    base: i32,
    pass: Pass,
    glow: bool,
    pub texture: Option<u32>,
    /// None until the texture turns up.
    pub material: Option<Arc<Material>>,
}

pub struct Model {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    pub parts: Vec<Part>,
    pub center: [f32; 3],
    pub radius: f32,
    pub bytes: usize,
    pub triangles: usize,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Instance {
    pub at: [f32; 3],
    pub rot: [f32; 4],
    pub scale: [f32; 2],
}

pub struct Camera {
    pub eye: [f32; 3],
    /// Clockwise from north (+y), radians.
    pub yaw: f32,
    pub pitch: f32,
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
    const NEAR: f32 = 0.1;
    fn tan(aspect: f32) -> (f32, f32) {
        let t = 0.5f32;
        (t * aspect, t)
    }
    /// Camera at the origin, infinite far plane, depth 1 at the near plane and 0 at infinity.
    fn matrix(&self, aspect: f32) -> [[f32; 4]; 4] {
        let (f, r, u) = self.axes();
        let (tx, ty) = Self::tan(aspect);
        let col = |i: usize| [r[i] / tx, u[i] / ty, 0.0, f[i]];
        [col(0), col(1), col(2), [0.0, 0.0, Self::NEAR, 0.0]]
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

pub struct Renderer {
    pub gpu: Gpu,
    globals: wgpu::Buffer,
    globals_bind: wgpu::BindGroup,
    material_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    white: Material,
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
            entries: &[
                entry(0, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }),
                entry(1, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
            ],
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
        let make = |pass: Pass, glow: bool| {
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
                        wgpu::VertexBufferLayout { array_stride: 36, step_mode: wgpu::VertexStepMode::Vertex, attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Unorm8x4] },
                        wgpu::VertexBufferLayout { array_stride: 36, step_mode: wgpu::VertexStepMode::Instance, attributes: &wgpu::vertex_attr_array![4 => Float32x3, 5 => Float32x4, 6 => Float32x2] },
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
                    entry_point: Some(match pass {
                        Pass::Solid => "solid",
                        Pass::Cutout => "cutout",
                        _ => "blended",
                    }),
                    compilation_options: wgpu::PipelineCompilationOptions { constants: &constants, ..Default::default() },
                    targets: &[Some(wgpu::ColorTargetState { format: target, blend: blended.then_some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview: None,
                cache: None,
            })
        };
        let pipelines = PASSES.map(|p| [make(p, false), make(p, true)]).into_iter().collect();
        let instances = Self::instance_buffer(d, 4096);
        let white = Self::material(&gpu, &material_layout, &sampler, &TextureData { name: 0, format: Format::Rgba8, mips: vec![(1, 1, vec![190, 190, 190, 255])] });
        Renderer { globals, globals_bind, material_layout, sampler, white, pipelines, instances, depth: None, gpu }
    }

    fn instance_buffer(d: &wgpu::Device, n: usize) -> wgpu::Buffer {
        d.create_buffer(&wgpu::BufferDescriptor { label: None, size: (n * 36) as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
    }

    pub fn upload_texture(&self, t: &TextureData) -> Arc<Material> {
        Arc::new(Self::material(&self.gpu, &self.material_layout, &self.sampler, t))
    }

    fn material(gpu: &Gpu, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, t: &TextureData) -> Material {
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
        let bind = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&tex.create_view(&Default::default())) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
            ],
        });
        Material { bind, bytes }
    }

    pub fn upload_model(&self, m: &ModelData) -> Model {
        let own: HashMap<u32, Arc<Material>> = m.textures.iter().filter(|t| !t.mips.is_empty()).map(|t| (t.name, self.upload_texture(t))).collect();
        let mut indices = m.indices.clone();
        indices.resize(indices.len().next_multiple_of(2), 0);
        let buffer = |data: &[u8], usage| self.gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: data, usage });
        Model {
            vertices: buffer(&m.vertices, wgpu::BufferUsages::VERTEX),
            indices: buffer(bytemuck::cast_slice(&indices), wgpu::BufferUsages::INDEX),
            bytes: m.vertices.len() + indices.len() * 2 + own.values().map(|t| t.bytes).sum::<usize>(),
            triangles: m.indices.len() / 3,
            parts: m
                .parts
                .iter()
                .map(|p| Part { first: p.first_index, count: p.index_count, base: p.base_vertex, pass: p.pass, glow: p.glow, texture: p.texture, material: p.texture.and_then(|t| own.get(&t).cloned()) })
                .collect(),
            center: m.center,
            radius: m.radius,
        }
    }

    /// Draw groups of (model, copies), nearest group first.
    pub fn draw(&mut self, view: &wgpu::TextureView, (w, h): (u32, u32), cam: &Camera, groups: &[(&Model, Vec<Instance>)], fog: f32) -> Stats {
        if self.depth.as_ref().is_none_or(|d| (d.0, d.1) != (w, h)) {
            let t = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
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
        let total: usize = groups.iter().map(|g| g.1.len()).sum();
        if (total * 36) as u64 > self.instances.size() {
            self.instances = Self::instance_buffer(&self.gpu.device, total.next_power_of_two());
        }
        let all: Vec<Instance> = groups.iter().flat_map(|g| g.1.iter().copied()).collect();
        self.gpu.queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(&all));
        let mut g = [0f32; 20];
        for (i, c) in cam.matrix(w as f32 / h as f32).iter().enumerate() {
            g[i * 4..i * 4 + 4].copy_from_slice(c);
        }
        g[16..].copy_from_slice(&[SKY[0], SKY[1], SKY[2], fog]);
        self.gpu.queue.write_buffer(&self.globals, 0, bytemuck::cast_slice(&g));

        let mut stats = Stats { objects: total, ..Default::default() };
        let mut enc = self.gpu.device.create_command_encoder(&Default::default());
        {
            let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: SKY[0] as f64, g: SKY[1] as f64, b: SKY[2] as f64, a: 1.0 }), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth.as_ref().unwrap().2,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            p.set_bind_group(0, &self.globals_bind, &[]);
            p.set_vertex_buffer(1, self.instances.slice(..));
            let mut starts = Vec::with_capacity(groups.len());
            let mut at = 0u32;
            for g in groups {
                starts.push(at..at + g.1.len() as u32);
                at += g.1.len() as u32;
                stats.triangles += g.0.triangles * g.1.len();
            }
            for (k, pass) in PASSES.iter().enumerate() {
                // Solids near to far to skip hidden pixels, see-through things far to near.
                let mut order: Vec<usize> = (0..groups.len()).collect();
                if k >= 2 {
                    order.reverse();
                }
                for i in order {
                    let m = groups[i].0;
                    let mut bound = false;
                    for part in m.parts.iter().filter(|x| x.pass == *pass && x.count > 0) {
                        if !bound {
                            p.set_vertex_buffer(0, m.vertices.slice(..));
                            p.set_index_buffer(m.indices.slice(..), wgpu::IndexFormat::Uint16);
                            bound = true;
                        }
                        p.set_pipeline(&self.pipelines[k][part.glow as usize]);
                        p.set_bind_group(1, part.material.as_deref().map_or(&self.white.bind, |m| &m.bind), &[]);
                        p.draw_indexed(part.first..part.first + part.count, part.base, starts[i].clone());
                        stats.draws += 1;
                    }
                }
            }
        }
        self.gpu.queue.submit([enc.finish()]);
        stats
    }
}
