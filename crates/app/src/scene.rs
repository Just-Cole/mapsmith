//! Ties streaming, the map and the renderer together, once per frame.

use crate::render::{Camera, Instance, Material, Model, Renderer, Stats};
use crate::stream::{Key, Library, Loaded, Streamer};
use mapsmith_core::world::{rotate, World};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Graphics memory to stay under before dropping what hasn't been seen lately.
const BUDGET: usize = 3 << 30;
const KEEP_FRAMES: u64 = 240;

enum Slot<T> {
    Ready(T, u64),
    Failed,
}

pub struct Scene {
    pub lib: Arc<Library>,
    world: World,
    streamer: Streamer,
    models: HashMap<u32, Slot<Model>>,
    textures: HashMap<u32, Slot<HashMap<u32, Arc<Material>>>>,
    failed_maps: Vec<u32>,
    pub lod_scale: f32,
    pub waiting: usize,
    pub failures: HashMap<String, usize>,
    frame: u64,
}

impl Scene {
    pub fn new(lib: Library, bc: bool) -> Self {
        let lib = Arc::new(lib);
        let world = World::new(lib.maps.clone(), lib.archetypes.clone());
        Scene {
            streamer: Streamer::new(lib.clone(), bc),
            lib,
            world,
            models: HashMap::new(),
            textures: HashMap::new(),
            failed_maps: vec![],
            lod_scale: 1.0,
            waiting: 0,
            failures: HashMap::new(),
            frame: 0,
        }
    }

    /// Somewhere with something to look at.
    pub fn start(&self) -> [f32; 3] {
        if self.lib.maps.len() > 1000 {
            return [180.0, -1000.0, 80.0]; // downtown Los Santos
        }
        let mut c: Vec<[f32; 3]> = self.lib.maps.values().map(|m| std::array::from_fn(|i| (m.extents[0][i] + m.extents[1][i]) / 2.0)).collect();
        c.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let m = c.get(c.len() / 2).copied().unwrap_or_default();
        [m[0], m[1] - 20.0, m[2] + 10.0]
    }

    fn receive(&mut self, r: &Renderer) {
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(5) {
            let Some((key, result)) = self.streamer.poll() else { break };
            let f = self.frame;
            match (key, result) {
                (Key::Map(n), Ok(Loaded::Map(m))) => self.world.insert(n, m),
                (Key::Model(n), Ok(Loaded::Model(m))) => {
                    self.models.insert(n, Slot::Ready(r.upload_model(&m), f));
                }
                (Key::Textures(n), Ok(Loaded::Textures(list))) => {
                    let set = list.iter().filter(|t| !t.mips.is_empty()).map(|t| (t.name, r.upload_texture(t))).collect();
                    self.textures.insert(n, Slot::Ready(set, f));
                }
                (key, r) => {
                    let why = r.err().unwrap_or_else(|| "unexpected contents".into());
                    *self.failures.entry(why).or_default() += 1;
                    match key {
                        Key::Map(n) => self.failed_maps.push(n),
                        Key::Model(n) => drop(self.models.insert(n, Slot::Failed)),
                        Key::Textures(n) => drop(self.textures.insert(n, Slot::Failed)),
                    }
                }
            }
        }
    }

    pub fn draw(&mut self, r: &mut Renderer, view: &wgpu::TextureView, size: (u32, u32), cam: &Camera) -> Stats {
        self.frame += 1;
        let frame = self.frame;
        self.receive(r);

        let keep = self.world.wanted_maps(cam.eye);
        self.world.retain(&keep);
        let mut wants: Vec<(Key, f32)> = keep.iter().filter(|m| !self.world.is_loaded(**m) && !self.failed_maps.contains(m)).map(|m| (Key::Map(*m), -1.0)).collect();

        // A failed model counts as ready, or its stand-in would cover its neighbours forever.
        let models = &mut self.models;
        let mut asked: HashMap<u32, f32> = HashMap::new();
        let seen = self.world.select(cam.eye, self.lod_scale, &mut |a, d| match models.get_mut(&a) {
            Some(Slot::Ready(_, used)) => {
                *used = frame;
                true
            }
            Some(Slot::Failed) => true,
            None => {
                let e = asked.entry(a).or_insert(d);
                *e = e.min(d);
                false
            }
        });
        wants.extend(asked.into_iter().map(|(a, d)| (Key::Model(a), d)));

        // Find textures for parts still missing one.
        let mut near: HashMap<u32, f32> = HashMap::new();
        for v in &seen {
            let e = near.entry(v.archetype).or_insert(v.distance);
            *e = e.min(v.distance);
        }
        for (a, d) in &near {
            let Some(Slot::Ready(m, _)) = self.models.get_mut(a) else { continue };
            let txd = self.world.archetypes.get(a).map_or(0, |t| t.texture_dictionary);
            if txd == 0 {
                continue;
            }
            match self.textures.get_mut(&txd) {
                Some(Slot::Ready(set, used)) => {
                    *used = frame;
                    for p in m.parts.iter_mut().filter(|p| p.material.is_none()) {
                        p.material = p.texture.and_then(|t| set.get(&t).cloned());
                    }
                }
                Some(Slot::Failed) => {}
                None if m.parts.iter().any(|p| p.material.is_none() && p.texture.is_some()) => wants.push((Key::Textures(txd), *d)),
                None => {}
            }
        }
        self.waiting = wants.len();
        self.streamer.want(wants);

        let aspect = size.0 as f32 / size.1 as f32;
        let mut groups: HashMap<u32, Vec<Instance>> = HashMap::new();
        for v in &seen {
            let Some(Slot::Ready(m, _)) = self.models.get(&v.archetype) else { continue };
            let at: [f32; 3] = std::array::from_fn(|i| v.position[i] - cam.eye[i]);
            let c = rotate(v.rotation, [m.center[0] * v.scale[0], m.center[1] * v.scale[0], m.center[2] * v.scale[1]]);
            if cam.sees(std::array::from_fn(|i| at[i] + c[i]), m.radius * v.scale[0].abs().max(v.scale[1].abs()), aspect) {
                groups.entry(v.archetype).or_default().push(Instance { at, rot: v.rotation, scale: v.scale });
            }
        }
        let mut list: Vec<(f32, &Model, Vec<Instance>)> = groups
            .into_iter()
            .filter_map(|(a, i)| if let Some(Slot::Ready(m, _)) = self.models.get(&a) { Some((near[&a], m, i)) } else { None })
            .collect();
        list.sort_by(|a, b| a.0.total_cmp(&b.0));
        let list: Vec<(&Model, Vec<Instance>)> = list.into_iter().map(|l| (l.1, l.2)).collect();
        let stats = r.draw(view, size, cam, &list, 0.00012);
        if frame % 60 == 0 {
            self.trim();
        }
        stats
    }

    pub fn memory(&self) -> usize {
        let m: usize = self.models.values().map(|s| if let Slot::Ready(m, _) = s { m.bytes } else { 0 }).sum();
        let t: usize = self.textures.values().map(|s| if let Slot::Ready(t, _) = s { t.values().map(|t| t.bytes).sum() } else { 0 }).sum();
        m + t
    }

    fn trim(&mut self) {
        if self.memory() > BUDGET {
            let old = self.frame.saturating_sub(KEEP_FRAMES);
            self.models.retain(|_, s| !matches!(s, Slot::Ready(_, used) if *used < old));
            self.textures.retain(|_, s| !matches!(s, Slot::Ready(_, used) if *used < old));
        }
    }
}
