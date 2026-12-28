//! Pictures of the map without a window.

use crate::editor::Editor;
use crate::render::{Camera, Gpu, Renderer};
use crate::scene::Scene;
use crate::stream::Library;
use std::path::Path;
use std::time::{Duration, Instant};

pub struct Studio {
    pub editor: Editor,
    pub renderer: Renderer,
    pub size: (u32, u32),
    target: wgpu::Texture,
    view: wgpu::TextureView,
}

impl Studio {
    /// The width has to be a multiple of 64, for reading pictures back.
    pub fn new(lib: Library, folder: &Path, size: (u32, u32)) -> Result<Self, String> {
        let (gpu, _) = Gpu::new(&wgpu::Instance::default(), None)?;
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let renderer = Renderer::new(gpu, format);
        let scene = Scene::new(lib, renderer.kit.clone());
        let cam = Camera { eye: scene.start(), yaw: 0.0, pitch: -0.35, near: Camera::NEAR };
        let target = renderer.kit.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        Ok(Studio { editor: Editor::new(scene, cam, folder, None), renderer, size, target, view })
    }

    pub fn aspect(&self) -> f32 {
        self.size.0 as f32 / self.size.1 as f32
    }

    /// Draw until everything in view has loaded, or time runs out. Gives the last frame's
    /// CPU work, and whether it got everything.
    pub fn settle(&mut self, seconds: u64) -> (Duration, bool) {
        let aspect = self.aspect();
        let ed = &mut self.editor;
        let begun = Instant::now();
        let mut quiet = 0;
        loop {
            let late = begun.elapsed().as_secs() >= seconds;
            // Software drawing is slow enough to hold up loading, so load first.
            ed.tick();
            ed.scene.pump(&ed.cam);
            if (ed.scene.waiting > 0 || ed.busy()) && !late {
                quiet = 0;
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            let t = Instant::now();
            let overlay = ed.overlay(aspect);
            ed.stats = ed.scene.draw(&mut self.renderer, &self.view, self.size, &ed.cam, &overlay);
            let cost = t.elapsed();
            self.renderer.kit.gpu.device.poll(wgpu::Maintain::Wait);
            quiet += 1;
            if quiet > 12 || late {
                return (cost, ed.scene.waiting == 0);
            }
        }
    }

    /// The last picture drawn, four bytes a pixel.
    pub fn pixels(&self) -> Vec<u8> {
        let (w, h) = self.size;
        let gpu = &self.renderer.kit.gpu;
        let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (w * h * 4) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            self.target.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: None } },
            self.target.size(),
        );
        gpu.queue.submit([enc.finish()]);
        buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        gpu.device.poll(wgpu::Maintain::Wait);
        let out = buf.slice(..).get_mapped_range().to_vec();
        out
    }
}
