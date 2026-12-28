#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! Mapsmith desktop: fly around a GTA V map.

mod editor;
mod gizmo;
mod glb;
mod interior;
mod keys;
mod mcp;
mod render;
mod scene;
mod settings;
#[cfg(windows)]
mod shell;
mod stream;
mod studio;
mod update;
mod watch;

use mapsmith_core::gamedir::GameDir;
use editor::{Ask, Editor};
use render::{Camera, Gpu, Renderer};
use scene::Scene;
use studio::Studio;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use serde_json::{json, Value};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Instant;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

const HELP: &str = "mapsmith-app [FOLDER] [--at X,Y,Z] [--look YAW,PITCH] [--shot OUT.png] [--codewalker DLL]

FOLDER is a GTA V folder, or any folder of map files such as FiveM resources.
--shot saves one picture once everything has loaded, without opening a window.
--codewalker names CodeWalker.Core.dll, which newer versions of the game need for their keys.
--on-top shows another folder over the first, such as an MLO you're building. It can be used more than once.
--script runs a file of editor commands, one JSON object a line, before the picture is taken.
--mcp serves AI programs over standard input and output. --resource names the folder it may change.
--no-update skips the update check. --update installs any update and exits. --version says which this is.";

struct Options {
    folder: Option<PathBuf>,
    at: Option<[f32; 3]>,
    look: [f32; 2],
    shot: Option<PathBuf>,
    codewalker: Option<PathBuf>,
    no_update: bool,
    script: Option<PathBuf>,
    on_top: Vec<PathBuf>,
    mcp: bool,
    resource: Option<PathBuf>,
}

fn numbers<const N: usize>(s: Option<String>) -> Result<[f32; N], String> {
    let s = s.ok_or("missing numbers")?;
    let v: Vec<f32> = s.split(',').map(|x| x.trim().parse().map_err(|_| format!("{s}: not numbers"))).collect::<Result<_, _>>()?;
    v.try_into().map_err(|_| format!("{s}: needs {N} numbers"))
}

fn options() -> Result<Options, String> {
    let mut o = Options { folder: None, at: None, look: [0.0, -20.0], shot: None, codewalker: None, no_update: false, script: None, on_top: vec![], mcp: false, resource: None };
    let mut a = std::env::args().skip(1);
    while let Some(x) = a.next() {
        match x.as_str() {
            "--at" => o.at = Some(numbers(a.next())?),
            "--look" => o.look = numbers(a.next())?,
            "--shot" => o.shot = Some(a.next().ok_or("--shot needs a file name")?.into()),
            "--on-top" => o.on_top.push(a.next().ok_or("--on-top needs a folder")?.into()),
            "--script" => o.script = Some(a.next().ok_or("--script needs a file name")?.into()),
            "--mcp" => o.mcp = true,
            "--resource" => o.resource = Some(a.next().ok_or("--resource needs a folder")?.into()),
            "--no-update" => o.no_update = true,
            "--codewalker" => o.codewalker = Some(a.next().ok_or("--codewalker needs a file name")?.into()),
            _ if x.starts_with('-') => return Err(HELP.into()),
            _ => o.folder = Some(x.into()),
        }
    }
    Ok(o)
}

fn open(folder: &Path, codewalker: Option<&Path>, quiet: bool, say: impl Fn(&str)) -> Result<stream::Library, String> {
    let keys = keys::get(folder, codewalker, quiet, &say)?;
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
        if !std::env::args().any(|a| a == "--mcp" || a == "--shot") {
            rfd::MessageDialog::new().set_title("Mapsmith").set_description(&e).set_level(rfd::MessageLevel::Error).show();
        }
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let o = options()?;
    if o.mcp {
        return mcp::serve(o.folder, o.codewalker, o.resource);
    }
    if let Some(out) = o.shot.clone() {
        return shot(o.folder.as_deref().ok_or(HELP)?, &o, &out);
    }
    if cfg!(not(windows)) && o.folder.is_none() {
        return Err(HELP.into());
    }
    update::tidy();
    let events = EventLoop::new().map_err(|e| e.to_string())?;
    events.set_control_flow(ControlFlow::Poll);
    let mut app = App::new(o);
    events.run_app(&mut app).map_err(|e| e.to_string())?;
    app.fatal.map_or(Ok(()), Err)
}

fn camera(o: &Options, s: &Scene) -> Camera {
    Camera { eye: o.at.unwrap_or_else(|| s.start()), yaw: o.look[0].to_radians(), pitch: o.look[1].to_radians().clamp(-1.55, 1.55), near: Camera::NEAR }
}

/// Render until streaming settles, then save the picture.
fn shot(folder: &Path, o: &Options, out: &Path) -> Result<(), String> {
    let mut lib = open(folder, o.codewalker.as_deref(), true, |s| eprintln!("{s}"))?;
    if !o.on_top.is_empty() {
        lib = lib.with_layers(&o.on_top);
        lib.layers.iter().for_each(|l| eprintln!("on top: {l:?}"));
    }
    lib.dir.problems.iter().chain(&lib.problems).take(20).for_each(|p| eprintln!("problem: {p}"));
    eprintln!("{} maps, {} types", lib.maps.len(), lib.archetypes.len());
    let mut st = Studio::new(lib, folder, (1280, 720))?;
    eprintln!("graphics: {}", st.renderer.kit.gpu.adapter_name);
    st.editor.cam = camera(o, &st.editor.scene);
    let start = Instant::now();
    let settle = |st: &mut Studio| -> Result<std::time::Duration, String> {
        let (cost, all) = st.settle(120);
        if all { Ok(cost) } else { Err(format!("still waiting for {} files after two minutes", st.editor.scene.waiting)) }
    };
    let cost = settle(&mut st)?;
    let ed = &st.editor;
    eprintln!(
        "loaded in {:.2?}: {} objects, {} triangles, {} draws, {} MB, last frame's CPU work {:.2?}",
        start.elapsed(), ed.stats.objects, ed.stats.triangles, ed.stats.draws, ed.scene.memory >> 20, cost
    );
    let t = ed.scene.times;
    eprintln!("ms a frame: receive {:.2}, choose {:.2}, cull {:.2}, draw {:.2}", t.receive, t.choose, t.cull, t.draw);
    if let Some(f) = &o.script {
        let aspect = st.aspect();
        for line in std::fs::read_to_string(f).map_err(|e| e.to_string())?.lines().filter(|l| !l.trim().is_empty()) {
            let m: Value = serde_json::from_str(line).map_err(|e| format!("{line}: {e}"))?;
            let ed = &mut st.editor;
            let at = |k: &str| -> [f32; 2] { std::array::from_fn(|i| m[k][i].as_f64().unwrap_or(0.5) as f32) };
            match m["do"].as_str().unwrap_or("") {
                "box" => {
                    ed.frame(at("from")[0], at("from")[1]);
                    ed.moved(at("to")[0], at("to")[1], aspect);
                    ed.framed(aspect);
                }
                // What happens when files in a folder on top change.
                "reload" => {
                    let lib = (*ed.scene.lib).clone();
                    ed.scene.replace(lib, None);
                    ed.reapply();
                }
                "save_to" => ed.save_to = m["path"].as_str().map(PathBuf::from),
                "click" => ed.click(at("at")[0], at("at")[1], aspect, m["add"] == true),
                // Pull a handle from one point to another, given as offsets from the object.
                "drag" => {
                    let p = ed.pivot().ok_or("nothing selected to drag")?.0;
                    let off = |k: &str| editor::on_screen(&ed.cam, std::array::from_fn(|i| p[i] + m[k][i].as_f64().unwrap_or(0.0) as f32), aspect);
                    let (a, b) = (off("from"), off("to"));
                    if !ed.press(a.0, a.1, aspect) {
                        return Err("the drag missed the handles".into());
                    }
                    ed.moved((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0, aspect);
                    ed.moved(b.0, b.1, aspect);
                    ed.release();
                }
                _ => {
                    ed.run(&m);
                }
            }
            settle(&mut st)?;
            let ed = &mut st.editor;
            let s = ed.state();
            let short: String = m.to_string().chars().take(90).collect();
            println!("{short}\n  selected {}  note {}", s["selected"].as_object().map_or("nothing".into(), |o| format!("{} {} {} in {}", o["name"], o["position"], o["rotation"], o["mapName"])), s["note"]["text"]);
        }
        println!("{}", st.editor.state());
    }
    let scene = &st.editor.scene;
    scene.missing.iter().take(30).for_each(|(t, a)| eprintln!("missing texture {t}, wanted by {}", scene.lib.dir.label(*a)));
    scene.failures.iter().for_each(|(why, n)| eprintln!("{n} failed: {why}"));
    let f = std::fs::File::create(out).map_err(|e| e.to_string())?;
    let mut png = png::Encoder::new(f, st.size.0, st.size.1);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header().and_then(|mut w| w.write_image_data(&st.pixels())).map_err(|e| e.to_string())
}

struct View {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: Renderer,
}

enum Progress {
    Step(String),
    Done(PathBuf, Box<Result<stream::Library, String>>),
    /// The folders on top have been read. What changed, and which one to go and look at.
    Layers(Box<stream::Library>, HashSet<(mapsmith_core::gamedir::Kind, u32)>, Option<usize>),
    /// Files in a folder on top have changed.
    Touched(HashSet<(mapsmith_core::gamedir::Kind, u32)>),
    /// A newer version is out.
    Update(update::Update),
    Updated(Result<PathBuf, String>),
}

/// What to do once the person has answered a question about unsaved changes.
#[derive(Clone, PartialEq)]
enum Next {
    Close,
    Open(Option<PathBuf>),
    Update,
}

struct App {
    options: Options,
    settings: settings::Settings,
    tx: Sender<Progress>,
    rx: Receiver<Progress>,
    #[cfg(windows)]
    shell: Option<shell::Shell>,
    view: Option<View>,
    editor: Option<Editor>,
    folder: String,
    /// What was opened, without anything on top.
    base: Option<Arc<stream::Library>>,
    layers: Vec<PathBuf>,
    watch: watch::Watch,
    layering: bool,
    loading: Option<String>,
    error: Option<String>,
    update: Option<update::Update>,
    updating: bool,
    asking: Option<Next>,
    speed: f32,
    keys: HashSet<KeyCode>,
    /// Where the pointer is in the view, in pixels.
    pointer: (f32, f32),
    /// Buttons held: a left press that might become a click, and a look in progress.
    pressed: Option<(f32, f32)>,
    grabbed: bool,
    looking: bool,
    /// Dragging out a box to select with.
    framing: bool,
    last: Instant,
    told: Instant,
    frames: u32,
    fps: u32,
    fatal: Option<String>,
}

impl App {
    fn new(options: Options) -> Self {
        let (tx, rx) = channel();
        let app = App {
            options, settings: settings::Settings::load(), tx, rx,
            #[cfg(windows)]
            shell: None,
            view: None, editor: None, folder: String::new(), base: None, layers: vec![], watch: Default::default(), layering: false, loading: None, error: None, update: None, updating: false, asking: None, speed: 40.0,
            keys: HashSet::new(), pointer: (0.0, 0.0), pressed: None, grabbed: false, looking: false, framing: false, last: Instant::now(), told: Instant::now(), frames: 0, fps: 0, fatal: None,
        };
        let tx = app.tx.clone();
        app.watch.start(move |changed| tx.send(Progress::Touched(changed)).is_ok());
        app
    }

    fn create(&mut self, el: &ActiveEventLoop) -> Result<View, String> {
        #[cfg(windows)]
        let window = {
            let (shell, view) = shell::Shell::new(el)?;
            self.shell = Some(shell);
            Arc::new(view)
        };
        #[cfg(not(windows))]
        let window = Arc::new(el.create_window(Window::default_attributes().with_title("Mapsmith").with_inner_size(winit::dpi::LogicalSize::new(1280, 720))).map_err(|e| e.to_string())?);
        let instance = wgpu::Instance::default();
        let surface = instance.create_surface(window.clone()).map_err(|e| e.to_string())?;
        let (gpu, adapter) = Gpu::new(&instance, Some(&surface))?;
        let size = window.inner_size();
        let mut config = surface.get_default_config(&adapter, size.width.max(1), size.height.max(1)).ok_or("this graphics card can't draw to a window")?;
        if let Some(f) = surface.get_capabilities(&adapter).formats.iter().find(|f| f.is_srgb()) {
            config.format = *f;
        }
        // Fewer frames queued up means the view follows the mouse more closely.
        config.desired_maximum_frame_latency = 1;
        surface.configure(&gpu.device, &config);
        Ok(View { renderer: Renderer::new(gpu, config.format), window, surface, config })
    }

    fn load(&mut self, folder: PathBuf) {
        // The old map goes first, so there's never two in memory.
        self.editor = None;
        self.base = None;
        self.watch.set(vec![]);
        self.error = None;
        self.folder = folder.display().to_string();
        self.loading = Some("Looking through the folder".into());
        let (tx, codewalker) = (self.tx.clone(), self.options.codewalker.clone());
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(|| open(&folder, codewalker.as_deref(), false, |s| drop(tx.send(Progress::Step(s.to_string()))))).unwrap_or_else(|_| Err("Something in that folder crashed the reader".into()));
            let _ = tx.send(Progress::Done(folder, Box::new(r)));
        });
    }

    fn receive(&mut self, el: &ActiveEventLoop) {
        while let Ok(p) = self.rx.try_recv() {
            match p {
                Progress::Step(s) => self.loading = Some(s),
                Progress::Done(folder, r) => {
                    self.loading = None;
                    match (*r, &self.view) {
                        (Ok(lib), Some(v)) => {
                            v.renderer.kit.texture_size.store(self.settings.textures, std::sync::atomic::Ordering::Relaxed);
                            let mut scene = Scene::new(lib, v.renderer.kit.clone());
                            scene.lod_scale = self.settings.detail;
                            self.base = Some(scene.lib.clone());
                            let cam = camera(&self.options, &scene);
                            self.settings.opened(folder.display().to_string());
                            self.editor = Some(Editor::new(scene, cam, &folder, self.settings.save_to.clone()));
                            self.run(el, &json!({ "do": "find", "in": "models", "text": "" }));
                            self.layers = self.options.on_top.clone();
                            let kept = self.settings.layers.get(&self.folder).into_iter().flatten().filter(|p| p.is_dir()).cloned();
                            for p in kept {
                                if !self.layers.contains(&p) {
                                    self.layers.push(p);
                                }
                            }
                            if !self.layers.is_empty() {
                                self.stack(HashSet::new(), (!self.options.on_top.is_empty() && self.options.at.is_none()).then_some(0));
                            }
                        }
                        (Err(e), _) => self.error = Some(e),
                        _ => {}
                    }
                }
                Progress::Layers(lib, changed, look) => {
                    self.layering = false;
                    if let Some(e) = &mut self.editor {
                        e.scene.replace(*lib, Some(&changed));
                        e.reapply();
                        if let Some(i) = look {
                            e.goto_layer(i);
                        }
                        e.run(&json!({ "do": "find", "in": "models", "text": "" }));
                    }
                }
                Progress::Touched(changed) => self.stack(changed, None),
                Progress::Update(u) => self.update = Some(u),
                Progress::Updated(r) => {
                    self.updating = false;
                    let start = r.and_then(|me| std::process::Command::new(me).args(std::env::args_os().skip(1)).spawn().map_err(|e| e.to_string()));
                    match start {
                        Ok(_) => el.exit(),
                        Err(e) => self.trouble(format!("The update didn't work: {e}")),
                    }
                }
            }
        }
    }

    /// Read the folders on top again, off this thread, and swap them in when ready.
    fn stack(&mut self, changed: HashSet<(mapsmith_core::gamedir::Kind, u32)>, look: Option<usize>) {
        let Some(base) = self.base.clone() else { return };
        self.layering = true;
        self.watch.set(self.layers.clone());
        let (tx, paths) = (self.tx.clone(), self.layers.clone());
        std::thread::spawn(move || {
            let mut changed = changed;
            // On its first showing everything in a folder is new.
            for p in &paths {
                if look.is_some() || changed.is_empty() {
                    changed.extend(watch::keys(p));
                }
            }
            if let Ok(lib) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| base.with_layers(&paths))) {
                let _ = tx.send(Progress::Layers(Box::new(lib), changed, look));
            }
        });
    }
    fn keep_layers(&mut self) {
        self.settings.layers.insert(self.folder.clone(), self.layers.clone());
        self.settings.layers.retain(|_, v| !v.is_empty());
        self.settings.save();
    }

    fn trouble(&mut self, s: String) {
        match &mut self.editor {
            Some(e) => e.report(s),
            None => self.error = Some(s),
        }
    }

    fn save(&mut self) -> bool {
        let Some(e) = &mut self.editor else { return true };
        let r = e.save();
        self.after(r)
    }
    /// Deal with what a save needs. True when it's all done.
    fn after(&mut self, r: Result<Vec<Ask>, String>) -> bool {
        let asks = match r {
            Ok(a) => a,
            Err(e) => {
                self.trouble(e);
                return false;
            }
        };
        if asks.is_empty() {
            return true;
        }
        let Some(folder) = choose("Where should edited maps go? Pick or make a FiveM resource folder.") else { return false };
        let Some(e) = &mut self.editor else { return false };
        e.save_to = Some(folder.clone());
        match e.save() {
            Ok(_) => {
                self.settings.save_to = Some(folder);
                self.settings.save();
                true
            }
            Err(e) => {
                self.trouble(e);
                false
            }
        }
    }

    /// Do something that ends the current session, asking first if there's unsaved work.
    fn leave(&mut self, el: &ActiveEventLoop, next: Next) {
        if self.editor.as_ref().is_some_and(Editor::dirty) && cfg!(windows) {
            self.asking = Some(next);
        } else {
            self.go(el, next);
        }
    }
    fn go(&mut self, el: &ActiveEventLoop, next: Next) {
        match next {
            Next::Close => el.exit(),
            Next::Open(p) => {
                if let Some(p) = p.or_else(|| choose("Choose your GTA V folder, or a folder of map files")) {
                    self.load(p);
                }
            }
            Next::Update => {
                if let Some(u) = self.update.as_ref().filter(|_| !self.updating) {
                    let (tx, u) = (self.tx.clone(), u.clone());
                    self.updating = true;
                    std::thread::spawn(move || drop(tx.send(Progress::Updated(update::install(&u)))));
                }
            }
        }
    }

    /// Carry out one command from the page or keyboard.
    fn run(&mut self, el: &ActiveEventLoop, m: &Value) {
        match m["do"].as_str().unwrap_or("") {
            "close" => self.leave(el, Next::Close),
            "open" => self.leave(el, Next::Open(m["path"].as_str().map(PathBuf::from))),
            "update" => self.leave(el, Next::Update),
            "save" => drop(self.save()),
            "answer_save" => {
                if let Some(n) = self.asking.take() {
                    if self.save() {
                        self.go(el, n);
                    }
                }
            }
            "answer_discard" => {
                if let Some(n) = self.asking.take() {
                    if matches!(n, Next::Open(None)) {
                        // They may still back out of the folder window, so keep the work until then.
                        if let Some(p) = choose("Choose your GTA V folder, or a folder of map files") {
                            self.load(p);
                        }
                    } else {
                        self.go(el, n);
                    }
                }
            }
            "answer_cancel" => self.asking = None,
            "add_layer" if self.editor.is_some() => {
                if let Some(p) = m["path"].as_str().map(PathBuf::from).or_else(|| choose("Choose the resource folder to show on top, such as your MLO")) {
                    let i = self.layers.iter().position(|l| *l == p).unwrap_or(self.layers.len());
                    if i == self.layers.len() {
                        self.layers.push(p);
                        self.keep_layers();
                    }
                    self.stack(HashSet::new(), Some(i));
                }
            }
            "remove_layer" => {
                let i = m["index"].as_u64().unwrap_or(u64::MAX) as usize;
                if i < self.layers.len() {
                    let gone = self.layers.remove(i);
                    self.keep_layers();
                    self.stack(watch::keys(&gone), None);
                }
            }
            #[cfg(windows)]
            w @ ("ready" | "viewport" | "minimize" | "maximize" | "drag" | "resize") => {
                let (Some(s), Some(v)) = (&mut self.shell, &self.view) else { return };
                match w {
                    "ready" => s.forget(),
                    "viewport" => s.arrange(&v.window, m),
                    "minimize" => s.window.set_minimized(true),
                    "maximize" => s.window.set_maximized(!s.window.is_maximized()),
                    "drag" => drop(s.window.drag_window()),
                    _ => s.resize(m["edge"].as_str().unwrap_or("")),
                }
            }
            _ => {
                if let Some(e) = &mut self.editor {
                    e.run(m);
                    let now = (e.scene.lod_scale, e.scene.texture_size());
                    if now != (self.settings.detail, self.settings.textures) {
                        (self.settings.detail, self.settings.textures) = now;
                        self.settings.save();
                    }
                }
            }
        }
    }

    fn state(&self) -> Value {
        #[cfg(windows)]
        let maximized = self.shell.as_ref().is_some_and(|s| s.window.is_maximized());
        #[cfg(not(windows))]
        let maximized = false;
        json!({
            "version": update::VERSION, "folder": self.folder, "loading": self.loading, "error": self.error, "recent": self.settings.recent,
            "update": self.update.as_ref().map(|u| &u.version), "updating": self.updating, "fps": self.fps, "maximized": maximized, "layering": self.layering, "program": std::env::current_exe().ok(),
            "graphics": self.view.as_ref().map(|v| &v.renderer.kit.gpu.adapter_name),
            "confirm": self.asking.as_ref().map(|_| json!({ "text": "Some maps have changes you haven't saved.", "buttons": [["Save", "answer_save"], ["Don't save", "answer_discard"], ["Cancel", "answer_cancel"]] })),
            "map": self.editor.as_ref().map(Editor::state),
        })
    }

    fn fly(&mut self, dt: f32) {
        let Some(e) = &mut self.editor else { return };
        let on = |k: &[KeyCode]| k.iter().any(|k| self.keys.contains(k)) as i32 as f32;
        if on(&[KeyCode::ControlLeft, KeyCode::ControlRight]) > 0.0 {
            return;
        }
        let (f, r, _) = e.cam.axes();
        let fly = on(&[KeyCode::KeyW, KeyCode::ArrowUp]) - on(&[KeyCode::KeyS, KeyCode::ArrowDown]);
        let side = on(&[KeyCode::KeyD, KeyCode::ArrowRight]) - on(&[KeyCode::KeyA, KeyCode::ArrowLeft]);
        let lift = on(&[KeyCode::KeyE]) - on(&[KeyCode::KeyQ]);
        let step = self.speed * dt * if on(&[KeyCode::ShiftLeft, KeyCode::ShiftRight]) > 0.0 { 5.0 } else { 1.0 };
        for i in 0..3 {
            e.cam.eye[i] += (f[i] * fly + r[i] * side + if i == 2 { lift } else { 0.0 }) * step;
        }
    }

    fn frame(&mut self) -> Result<(), String> {
        let dt = self.last.elapsed().as_secs_f32().min(0.1);
        self.last = Instant::now();
        self.fly(dt);
        let Some(v) = &mut self.view else { return Ok(()) };
        let hidden = v.window.is_visible() == Some(false) || v.window.is_minimized() == Some(true);
        #[cfg(windows)]
        let hidden = hidden || self.shell.as_ref().is_some_and(|s| s.window.is_minimized() == Some(true));
        if hidden || v.config.width == 0 {
            std::thread::sleep(std::time::Duration::from_millis(15));
            return Ok(());
        }
        let out = match v.surface.get_current_texture() {
            Ok(t) => t,
            Err(wgpu::SurfaceError::OutOfMemory) => return Err("the graphics card ran out of memory".into()),
            Err(_) => {
                v.surface.configure(&v.renderer.kit.gpu.device, &v.config);
                return Ok(());
            }
        };
        let view = out.texture.create_view(&Default::default());
        let size = (v.config.width, v.config.height);
        match &mut self.editor {
            Some(e) => {
                e.tick();
                let overlay = e.overlay(size.0 as f32 / size.1 as f32);
                e.stats = e.scene.draw(&mut v.renderer, &view, size, &e.cam, &overlay);
            }
            None => drop(v.renderer.draw(&view, size, &Camera { eye: [0.0; 3], yaw: 0.0, pitch: 0.0, near: Camera::NEAR }, &[], &[], &[], 0.0)),
        }
        out.present();
        self.frames += 1;
        Ok(())
    }

    /// Tell the page, or the title bar where there's no page, how things are.
    fn tell(&mut self) {
        let t = self.told.elapsed().as_secs_f32();
        if t < 0.1 {
            return;
        }
        // Average over about half a second.
        self.fps = (self.fps as f32 * 0.8 + self.frames as f32 / t * 0.2).round() as u32;
        self.frames = 0;
        self.told = Instant::now();
        let state = self.state();
        #[cfg(windows)]
        if let Some(s) = &mut self.shell {
            s.show(&state);
        }
        #[cfg(not(windows))]
        if let Some(v) = &self.view {
            let m = &state["map"];
            v.window.set_title(&format!("Mapsmith   {} fps   {}   {}", self.fps, m["eye"], state["loading"].as_str().or(state["error"].as_str()).or(m["note"]["text"].as_str()).unwrap_or("")));
        }
    }

    fn spot(&self) -> (f32, f32, f32) {
        let (w, h) = self.view.as_ref().map_or((1.0, 1.0), |v| (v.config.width.max(1) as f32, v.config.height.max(1) as f32));
        (self.pointer.0 / w, self.pointer.1 / h, w / h)
    }

    fn key(&mut self, el: &ActiveEventLoop, k: KeyCode) {
        let ctrl = self.keys.contains(&KeyCode::ControlLeft) || self.keys.contains(&KeyCode::ControlRight);
        let shift = self.keys.contains(&KeyCode::ShiftLeft) || self.keys.contains(&KeyCode::ShiftRight);
        let name = match (ctrl, k) {
            (true, KeyCode::KeyZ) if shift => "redo",
            (true, KeyCode::KeyZ) => "undo",
            (true, KeyCode::KeyY) => "redo",
            (true, KeyCode::KeyS) => "save",
            (true, KeyCode::KeyD) => "duplicate",
            (true, KeyCode::KeyO) => "open",
            (false, KeyCode::Delete) => "delete",
            (false, KeyCode::Escape) => "cancel",
            (false, KeyCode::KeyF) => "focus",
            (false, KeyCode::KeyG) => "ground",
            (false, KeyCode::KeyX) => "snap",
            (false, KeyCode::KeyC) => "solid_view",
            (false, KeyCode::Enter) => "enter",
            (false, KeyCode::Digit1) => return self.run(el, &json!({ "do": "tool", "tool": "select" })),
            (false, KeyCode::Digit2) => return self.run(el, &json!({ "do": "tool", "tool": "move" })),
            (false, KeyCode::Digit3) => return self.run(el, &json!({ "do": "tool", "tool": "rotate" })),
            _ => return,
        };
        self.run(el, &json!({ "do": name }));
    }
}

/// A folder window. None if it's closed without choosing.
fn choose(title: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    return rfd::FileDialog::new().set_title(title).pick_folder();
    #[cfg(not(windows))]
    {
        eprintln!("{title}");
        None
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.view.is_some() {
            return;
        }
        match self.create(el) {
            Ok(v) => self.view = Some(v),
            Err(e) => {
                self.fatal = Some(e);
                return el.exit();
            }
        }
        if let Some(f) = self.options.folder.clone() {
            self.load(f);
        }
        if update::IS_RELEASE && !self.options.no_update {
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                if let Ok(Some(u)) = update::check() {
                    let _ = tx.send(Progress::Update(u));
                }
            });
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, e: WindowEvent) {
        if matches!(e, WindowEvent::CloseRequested) {
            return self.leave(el, Next::Close);
        }
        if self.view.as_ref().is_none_or(|v| v.window.id() != id) {
            return;
        }
        match e {
            WindowEvent::Resized(s) => {
                if let Some(v) = self.view.as_mut().filter(|_| s.width > 0 && s.height > 0) {
                    (v.config.width, v.config.height) = (s.width, s.height);
                    v.surface.configure(&v.renderer.kit.gpu.device, &v.config);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(k) = event.physical_key {
                    if event.state == ElementState::Released {
                        self.keys.remove(&k);
                    } else if self.keys.insert(k) || !event.repeat {
                        self.key(el, k);
                    }
                }
            }
            WindowEvent::Focused(false) => {
                self.keys.clear();
                self.looking = false;
                if std::mem::take(&mut self.framing) {
                    if let Some(e) = &mut self.editor {
                        e.framed(1.0);
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let now = (position.x as f32, position.y as f32);
                let shift = self.keys.contains(&KeyCode::ShiftLeft) || self.keys.contains(&KeyCode::ShiftRight);
                let (dx, dy) = (now.0 - self.pointer.0, now.1 - self.pointer.1);
                self.pointer = now;
                // A left drag that missed the handles looks around too.
                if let Some(p) = self.pressed.filter(|_| !self.grabbed) {
                    if (now.0 - p.0).hypot(now.1 - p.1) > 5.0 {
                        self.pressed = None;
                        // With Shift, a drag draws a box round things to select.
                        self.framing = shift;
                        self.looking = !shift;
                        if let (true, Some(e), Some(v)) = (shift, &mut self.editor, &self.view) {
                            e.frame(p.0 / v.config.width.max(1) as f32, p.1 / v.config.height.max(1) as f32);
                        }
                    }
                }
                let (x, y, aspect) = self.spot();
                let Some(e) = &mut self.editor else { return };
                if self.looking {
                    e.cam.yaw += dx * 0.0035;
                    e.cam.pitch = (e.cam.pitch - dy * 0.0035).clamp(-1.55, 1.55);
                } else {
                    e.moved(x, y, aspect);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let (x, y, aspect) = self.spot();
                let down = state == ElementState::Pressed;
                let shift = self.keys.contains(&KeyCode::ShiftLeft) || self.keys.contains(&KeyCode::ShiftRight);
                #[cfg(windows)]
                if let (true, Some(s), Some(v)) = (down, &self.shell, &self.view) {
                    s.focus(&v.window);
                }
                let Some(e) = &mut self.editor else { return };
                match (button, down) {
                    (MouseButton::Left, true) => {
                        self.pressed = Some(self.pointer);
                        self.grabbed = e.press(x, y, aspect);
                    }
                    (MouseButton::Left, false) => {
                        if self.grabbed {
                            e.release();
                        } else if self.framing {
                            e.framed(aspect);
                        } else if self.pressed.is_some() {
                            e.click(x, y, aspect, shift);
                        }
                        (self.pressed, self.grabbed, self.looking, self.framing) = (None, false, false, false);
                    }
                    (MouseButton::Right, d) => self.looking = d,
                    _ => {}
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let n = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 50.0,
                };
                self.speed = (self.speed * 1.2f32.powf(n)).clamp(0.5, 2000.0);
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.receive(el);
        #[cfg(windows)]
        while let Some(m) = self.shell.as_ref().and_then(shell::Shell::poll) {
            self.run(el, &m);
        }
        if let Err(e) = self.frame() {
            self.fatal = Some(e);
            return el.exit();
        }
        self.tell();
    }
}
