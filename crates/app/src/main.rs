#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! Mapsmith desktop: fly around a GTA V map.

mod keys;
mod render;
mod scene;
mod stream;
mod update;

use mapsmith_core::gamedir::GameDir;
use render::{Camera, Gpu, Renderer, Stats};
use scene::Scene;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Instant;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

const HELP: &str = "mapsmith-app [FOLDER] [--at X,Y,Z] [--look YAW,PITCH] [--shot OUT.png] [--codewalker DLL]

FOLDER is a GTA V folder, or any folder of map files such as FiveM resources.
Drag to look, WASD to fly, Q and E for down and up, Shift for faster, scroll to change speed.
--shot saves one picture once everything has loaded, without opening a window.
--codewalker names CodeWalker.Core.dll, which newer versions of the game need for their keys.
--no-update skips the update check. --update installs any update and exits. --version says which this is.";

struct Options {
    folder: Option<PathBuf>,
    at: Option<[f32; 3]>,
    look: [f32; 2],
    shot: Option<PathBuf>,
    codewalker: Option<PathBuf>,
    no_update: bool,
}

fn numbers<const N: usize>(s: Option<String>) -> Result<[f32; N], String> {
    let s = s.ok_or("missing numbers")?;
    let v: Vec<f32> = s.split(',').map(|x| x.trim().parse().map_err(|_| format!("{s}: not numbers"))).collect::<Result<_, _>>()?;
    v.try_into().map_err(|_| format!("{s}: needs {N} numbers"))
}

fn options() -> Result<Options, String> {
    let mut o = Options { folder: None, at: None, look: [0.0, -20.0], shot: None, codewalker: None, no_update: false };
    let mut a = std::env::args().skip(1);
    while let Some(x) = a.next() {
        match x.as_str() {
            "--at" => o.at = Some(numbers(a.next())?),
            "--look" => o.look = numbers(a.next())?,
            "--shot" => o.shot = Some(a.next().ok_or("--shot needs a file name")?.into()),
            "--no-update" => o.no_update = true,
            "--codewalker" => o.codewalker = Some(a.next().ok_or("--codewalker needs a file name")?.into()),
            _ if x.starts_with('-') => return Err(HELP.into()),
            _ => o.folder = Some(x.into()),
        }
    }
    Ok(o)
}

fn open(folder: &Path, codewalker: Option<&Path>, say: impl Fn(&str)) -> Result<stream::Library, String> {
    let keys = keys::get(folder, codewalker, &say)?;
    let dir = GameDir::scan(folder, keys, |f| say(&format!("Reading {f}"))).map_err(|e| format!("{}: {e}", folder.display()))?;
    if dir.is_empty() {
        let why = dir.problems.first().map_or(String::new(), |p| format!(" ({} unreadable archives, such as {p})", dir.problems.len()));
        return Err(format!("no map files found in {}{why}", folder.display()));
    }
    Ok(stream::Library::open(dir, say))
}

/// For scripts: no windows, just an answer.
fn update_quietly() -> Result<String, String> {
    Ok(match update::check()? {
        None => format!("Mapsmith {} is up to date", update::VERSION),
        Some(u) => {
            update::install(&u)?;
            format!("Updated from {} to {}", update::VERSION, u.version)
        }
    })
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--version") => return println!("{}", update::VERSION),
        Some("--update") => match update_quietly() {
            Ok(s) => return println!("{s}"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        },
        _ => {}
    }
    if let Err(e) = run() {
        eprintln!("{e}");
        #[cfg(windows)]
        rfd::MessageDialog::new().set_title("Mapsmith").set_description(&e).set_level(rfd::MessageLevel::Error).show();
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    #[allow(unused_mut)]
    let mut o = options()?;
    if update::IS_RELEASE && !o.no_update && o.shot.is_none() {
        update::tidy();
        if update::offer() {
            return Ok(());
        }
    }
    #[cfg(windows)]
    if o.folder.is_none() {
        o.folder = rfd::FileDialog::new().set_title("Choose your GTA V folder, or a folder of map files").pick_folder();
        if o.folder.is_none() {
            return Ok(());
        }
    }
    let folder = o.folder.clone().ok_or(HELP)?;
    if let Some(out) = o.shot.clone() {
        return shot(&folder, &o, &out);
    }
    let events = EventLoop::new().map_err(|e| e.to_string())?;
    events.set_control_flow(ControlFlow::Poll);
    let (tx, loading) = channel();
    let mut app = App { options: o, tx: Some(tx), folder, loading, view: None, scene: None, cam: Camera { eye: [0.0; 3], yaw: 0.0, pitch: 0.0 }, speed: 40.0, keys: HashSet::new(), dragging: false, last: Instant::now(), shown: Instant::now(), frames: 0, error: None };
    events.run_app(&mut app).map_err(|e| e.to_string())?;
    app.error.map_or(Ok(()), Err)
}

fn camera(o: &Options, s: &Scene) -> Camera {
    Camera { eye: o.at.unwrap_or_else(|| s.start()), yaw: o.look[0].to_radians(), pitch: o.look[1].to_radians().clamp(-1.55, 1.55) }
}

/// Render until streaming settles, then save the picture.
fn shot(folder: &Path, o: &Options, out: &Path) -> Result<(), String> {
    let lib = open(folder, o.codewalker.as_deref(), |s| eprintln!("{s}"))?;
    lib.dir.problems.iter().chain(&lib.problems).take(20).for_each(|p| eprintln!("problem: {p}"));
    eprintln!("{} maps, {} types", lib.maps.len(), lib.archetypes.len());
    let (gpu, _) = Gpu::new(&wgpu::Instance::default(), None)?;
    eprintln!("graphics: {}", gpu.adapter_name);
    let (w, h) = (1280u32, 720u32);
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let mut scene = Scene::new(lib, gpu.bc);
    let mut r = Renderer::new(gpu, format);
    let cam = camera(o, &scene);
    let extent = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
    let target = r.gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let start = Instant::now();
    let (mut quiet, mut stats, mut cost);
    quiet = 0;
    loop {
        let t = Instant::now();
        stats = scene.draw(&mut r, &view, (w, h), &cam, &[]);
        cost = t.elapsed();
        r.gpu.device.poll(wgpu::Maintain::Wait);
        quiet = if scene.waiting == 0 { quiet + 1 } else { 0 };
        if quiet > 2 {
            break;
        }
        if start.elapsed().as_secs() > 120 {
            return Err(format!("still waiting for {} files after two minutes", scene.waiting));
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    eprintln!(
        "loaded in {:.2?}: {} objects, {} triangles, {} draws, {} MB, last frame's CPU work {:.2?}",
        start.elapsed(), stats.objects, stats.triangles, stats.draws, scene.memory() >> 20, cost
    );
    scene.missing.iter().take(30).for_each(|(t, a)| eprintln!("missing texture {t}, wanted by {}", scene.lib.dir.label(*a)));
    scene.failures.iter().for_each(|(why, n)| eprintln!("{n} failed: {why}"));

    let buf = r.gpu.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (w * h * 4) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    let mut enc = r.gpu.device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: None } },
        extent,
    );
    r.gpu.queue.submit([enc.finish()]);
    buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    r.gpu.device.poll(wgpu::Maintain::Wait);
    let f = std::fs::File::create(out).map_err(|e| e.to_string())?;
    let mut png = png::Encoder::new(f, w, h);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header().and_then(|mut w| w.write_image_data(&buf.slice(..).get_mapped_range())).map_err(|e| e.to_string())
}

struct View {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: Renderer,
}

enum Progress {
    Step(String),
    Done(Result<stream::Library, String>),
}

struct App {
    options: Options,
    folder: PathBuf,
    tx: Option<std::sync::mpsc::Sender<Progress>>,
    loading: Receiver<Progress>,
    view: Option<View>,
    scene: Option<Scene>,
    cam: Camera,
    speed: f32,
    keys: HashSet<KeyCode>,
    dragging: bool,
    last: Instant,
    shown: Instant,
    frames: u32,
    error: Option<String>,
}

impl App {
    fn create(&mut self, el: &ActiveEventLoop) -> Result<View, String> {
        let window = Arc::new(el.create_window(Window::default_attributes().with_title("Mapsmith").with_inner_size(winit::dpi::LogicalSize::new(1280, 720))).map_err(|e| e.to_string())?);
        let instance = wgpu::Instance::default();
        let surface = instance.create_surface(window.clone()).map_err(|e| e.to_string())?;
        let (gpu, adapter) = Gpu::new(&instance, Some(&surface))?;
        let size = window.inner_size();
        let mut config = surface.get_default_config(&adapter, size.width.max(1), size.height.max(1)).ok_or("this graphics card can't draw to a window")?;
        if let Some(f) = surface.get_capabilities(&adapter).formats.iter().find(|f| f.is_srgb()) {
            config.format = *f;
        }
        surface.configure(&gpu.device, &config);
        Ok(View { renderer: Renderer::new(gpu, config.format), window, surface, config })
    }

    fn frame(&mut self) -> Result<(), String> {
        let Some(v) = &mut self.view else { return Ok(()) };
        while let Ok(p) = self.loading.try_recv() {
            match p {
                Progress::Step(s) => v.window.set_title(&format!("Mapsmith: {s}")),
                Progress::Done(lib) => {
                    let s = Scene::new(lib?, v.renderer.gpu.bc);
                    self.cam = camera(&self.options, &s);
                    self.scene = Some(s);
                }
            }
        }
        let dt = self.last.elapsed().as_secs_f32().min(0.1);
        self.last = Instant::now();
        let on = |k: &[KeyCode]| k.iter().any(|k| self.keys.contains(k)) as i32 as f32;
        let (f, r, _) = self.cam.axes();
        let fly = on(&[KeyCode::KeyW, KeyCode::ArrowUp]) - on(&[KeyCode::KeyS, KeyCode::ArrowDown]);
        let side = on(&[KeyCode::KeyD, KeyCode::ArrowRight]) - on(&[KeyCode::KeyA, KeyCode::ArrowLeft]);
        let lift = on(&[KeyCode::KeyE]) - on(&[KeyCode::KeyQ]);
        let step = self.speed * dt * if on(&[KeyCode::ShiftLeft, KeyCode::ShiftRight]) > 0.0 { 5.0 } else { 1.0 };
        for i in 0..3 {
            self.cam.eye[i] += (f[i] * fly + r[i] * side + if i == 2 { lift } else { 0.0 }) * step;
        }
        if v.config.width == 0 || v.window.is_minimized() == Some(true) {
            std::thread::sleep(std::time::Duration::from_millis(50));
            return Ok(());
        }
        let out = match v.surface.get_current_texture() {
            Ok(t) => t,
            Err(wgpu::SurfaceError::OutOfMemory) => return Err("the graphics card ran out of memory".into()),
            Err(_) => {
                v.surface.configure(&v.renderer.gpu.device, &v.config);
                return Ok(());
            }
        };
        let view = out.texture.create_view(&Default::default());
        let size = (v.config.width, v.config.height);
        let stats = match &mut self.scene {
            Some(s) => s.draw(&mut v.renderer, &view, size, &self.cam, &[]),
            None => {
                v.renderer.draw(&view, size, &self.cam, &[], &[], 0.0);
                Stats::default()
            }
        };
        out.present();
        self.frames += 1;
        let t = self.shown.elapsed().as_secs_f32();
        if let Some(s) = self.scene.as_ref().filter(|_| t > 0.5) {
            let e = self.cam.eye;
            let locked = s.lib.dir.problems.len();
            v.window.set_title(&format!(
                "Mapsmith   {:.0} fps   {:.1}, {:.1}, {:.1}   {} objects, {:.1}M triangles   {} MB{}{}",
                self.frames as f32 / t, e[0], e[1], e[2], stats.objects, stats.triangles as f32 / 1e6, s.memory() >> 20,
                if s.waiting > 0 { format!("   loading {}", s.waiting) } else { String::new() },
                if locked > 0 { format!("   {locked} archives unreadable") } else { String::new() }
            ));
            self.frames = 0;
            self.shown = Instant::now();
        }
        Ok(())
    }

    fn fail(&mut self, el: &ActiveEventLoop, e: String) {
        self.error = Some(e);
        el.exit();
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.view.is_some() {
            return;
        }
        match self.create(el) {
            Ok(v) => self.view = Some(v),
            Err(e) => return self.fail(el, e),
        }
        if let Some(tx) = self.tx.take() {
            let (folder, codewalker) = (self.folder.clone(), self.options.codewalker.clone());
            std::thread::spawn(move || {
                let lib = open(&folder, codewalker.as_deref(), |s| drop(tx.send(Progress::Step(s.to_string()))));
                let _ = tx.send(Progress::Done(lib));
            });
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, e: WindowEvent) {
        match e {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(s) => {
                if let Some(v) = self.view.as_mut().filter(|_| s.width > 0 && s.height > 0) {
                    (v.config.width, v.config.height) = (s.width, s.height);
                    v.surface.configure(&v.renderer.gpu.device, &v.config);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(k) = event.physical_key {
                    if event.state == ElementState::Pressed { self.keys.insert(k) } else { self.keys.remove(&k) };
                }
            }
            WindowEvent::Focused(false) => {
                self.keys.clear();
                self.dragging = false;
            }
            WindowEvent::MouseInput { state, button: MouseButton::Left | MouseButton::Right, .. } => self.dragging = state == ElementState::Pressed,
            WindowEvent::MouseWheel { delta, .. } => {
                let n = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 50.0,
                };
                self.speed = (self.speed * 1.2f32.powf(n)).clamp(0.5, 2000.0);
            }
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.frame() {
                    self.fail(el, e);
                }
            }
            _ => {}
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, e: DeviceEvent) {
        if let (DeviceEvent::MouseMotion { delta }, true) = (e, self.dragging) {
            self.cam.yaw += delta.0 as f32 * 0.003;
            self.cam.pitch = (self.cam.pitch - delta.1 as f32 * 0.003).clamp(-1.55, 1.55);
        }
    }

    fn about_to_wait(&mut self, _: &ActiveEventLoop) {
        if let Some(v) = &self.view {
            v.window.request_redraw();
        }
    }
}
