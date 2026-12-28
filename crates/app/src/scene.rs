//! Ties streaming, the map and the renderer together, once per frame.

use crate::render::{dot, Camera, Dot, Instance, Model, Renderer, Stats, Texture};
use crate::stream::{Key, Library, Loaded, Look, Streamer};
use mapsmith_core::hash::joaat;
use mapsmith_core::map::Ymap;
use mapsmith_core::world::{rotate, Visible, World};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Graphics memory to stay under before dropping what hasn't been seen lately.
const BUDGET: usize = 3 << 30;
const KEEP_FRAMES: u64 = 240;

/// Dictionaries the game keeps loaded at all times.
const SHARED: [u32; 2] = [joaat("mapdetail"), joaat("vehshare")];

/// Texture names in the order a part's `found` list has them.
fn slots(l: &Look) -> Vec<Option<u32>> {
    match l {
        Look::Plain(t) => t.iter().map(|t| Some(*t)).collect(),
        Look::Ground(l) => l.to_vec(),
        Look::Water => vec![],
    }
}

enum Slot<T> {
    Ready(T, u64),
    Failed,
}

pub struct Scene {
    pub lib: Arc<Library>,
    pub world: World,
    /// Maps being edited. These win over the files and stay loaded.
    pub edited: HashMap<u32, Arc<Ymap>>,
    seen: Vec<Visible>,
    /// Textures nobody could find, and a model that wants each.
    pub missing: BTreeMap<String, u32>,
    streamer: Streamer,
    models: HashMap<u32, Slot<Model>>,
    textures: HashMap<u32, Slot<HashMap<u32, Arc<Texture>>>>,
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
            edited: HashMap::new(),
            seen: vec![],
            missing: BTreeMap::new(),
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
                (Key::Map(n), Ok(Loaded::Map(m))) => {
                    if !self.edited.contains_key(&n) {
                        self.world.insert(n, m);
                    }
                }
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

    pub fn draw(&mut self, r: &mut Renderer, view: &wgpu::TextureView, size: (u32, u32), cam: &Camera, overlay: &[Dot]) -> Stats {
        self.frame += 1;
        let frame = self.frame;
        self.receive(r);

        let mut keep = self.world.wanted_maps(cam.eye);
        keep.extend(self.edited.keys());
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
            if m.parts.iter().all(|p| p.done) {
                continue;
            }
            // Its own dictionary, that one's parents, then the ones everything shares.
            let mut chain = vec![];
            let mut next = self.world.archetypes.get(a).map(|t| t.texture_dictionary).filter(|t| *t != 0);
            while let Some(t) = next.filter(|t| !chain.contains(t)) {
                chain.push(t);
                next = self.lib.parents.get(&t).copied();
            }
            if self.lib.maps.len() > 1000 {
                chain.extend(SHARED);
            }
            let lost: Vec<u32> = m.parts.iter().flat_map(|p| p.look.names().zip(&p.found).filter(|f| f.1.is_none()).map(|f| f.0).collect::<Vec<_>>()).collect();
            chain.extend(lost.iter().filter_map(|t| self.lib.loose_textures.get(t)));
            let mut settled = true;
            for txd in chain {
                match self.textures.get_mut(&txd) {
                    Some(Slot::Ready(set, used)) => {
                        *used = frame;
                        for p in m.parts.iter_mut().filter(|p| !p.done) {
                            let mut changed = false;
                            for (i, name) in slots(&p.look).into_iter().enumerate() {
                                if let (None, Some(t)) = (&p.found[i], name.and_then(|n| set.get(&n))) {
                                    p.found[i] = Some(t.clone());
                                    changed = true;
                                }
                            }
                            if changed {
                                p.done = slots(&p.look).iter().zip(&p.found).all(|(s, f)| s.is_none() || f.is_some());
                                r.dress(p);
                            }
                        }
                    }
                    Some(Slot::Failed) => {}
                    None => {
                        settled = false;
                        wants.push((Key::Textures(txd), *d));
                        // One at a time, nearest relation first: usually that's all it takes.
                        break;
                    }
                }
                if m.parts.iter().all(|p| p.done) {
                    break;
                }
            }
            if settled {
                // Nobody has the rest. Note it once and stop looking.
                for p in m.parts.iter_mut().filter(|p| !p.done) {
                    p.done = true;
                    for name in slots(&p.look).iter().zip(&p.found).filter(|f| f.1.is_none()).filter_map(|f| *f.0) {
                        if let Some(n) = m.texture_names.iter().find(|t| t.0 == name) {
                            self.missing.insert(n.1.clone(), *a);
                        }
                    }
                }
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
        let stats = r.draw(view, size, cam, &list, overlay, 0.00012);
        self.seen = seen;
        if frame % 60 == 0 {
            self.trim();
        }
        stats
    }

    pub fn model(&self, archetype: u32) -> Option<&Model> {
        if let Some(Slot::Ready(m, _)) = self.models.get(&archetype) { Some(m) } else { None }
    }

    /// Bounding radius, from the type definition or the model itself.
    pub fn radius(&self, archetype: u32) -> f32 {
        self.world.archetypes.get(&archetype).map(|a| a.radius).filter(|r| *r > 0.0).or_else(|| self.model(archetype).map(|m| m.radius)).unwrap_or(10.0)
    }

    /// The nearest thing along a ray from the camera, and how far away it is.
    pub fn pick(&self, eye: [f32; 3], dir: [f32; 3], skip: Option<(u32, u32)>) -> Option<((u32, u32), f32)> {
        let mut best: Option<((u32, u32), f32)> = None;
        for v in self.seen.iter().filter(|v| Some(v.source) != skip) {
            let Some(m) = self.model(v.archetype) else { continue };
            let s = [v.scale[0], v.scale[0], v.scale[1]];
            if s.contains(&0.0) {
                continue;
            }
            // Bring the ray into the model's own space.
            let back = [-v.rotation[0], -v.rotation[1], -v.rotation[2], v.rotation[3]];
            let o = rotate(back, std::array::from_fn(|i| eye[i] - v.position[i]));
            let (o, d) = (std::array::from_fn::<_, 3, _>(|i| o[i] / s[i]), rotate(back, dir));
            let d: [f32; 3] = std::array::from_fn(|i| d[i] / s[i]);
            let c: [f32; 3] = std::array::from_fn(|i| m.center[i] - o[i]);
            let along = dot(c, d) / dot(d, d);
            let miss: [f32; 3] = std::array::from_fn(|i| c[i] - d[i] * along);
            if dot(miss, miss) > m.radius * m.radius * 1.02 {
                continue;
            }
            let limit = best.map_or(f32::MAX, |b| b.1);
            for t in &m.solid.triangles {
                if let Some(at) = hit(o, d, t.map(|i| m.solid.points[i as usize])).filter(|t| *t < limit) {
                    if best.is_none_or(|b| at < b.1) {
                        best = Some((v.source, at));
                    }
                }
            }
        }
        best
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

/// Where a ray crosses a triangle, from either side (Moller and Trumbore, 1997).
fn hit(o: [f32; 3], d: [f32; 3], [a, b, c]: [[f32; 3]; 3]) -> Option<f32> {
    let sub = |a: [f32; 3], b: [f32; 3]| -> [f32; 3] { std::array::from_fn(|i| a[i] - b[i]) };
    let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let (e, f) = (sub(b, a), sub(c, a));
    let p = cross(d, f);
    let det = dot(e, p);
    if det.abs() < 1e-12 {
        return None;
    }
    let t = sub(o, a);
    let u = dot(t, p) / det;
    let q = cross(t, e);
    let v = dot(d, q) / det;
    let at = dot(f, q) / det;
    (u >= 0.0 && v >= 0.0 && u + v <= 1.0 && at > 0.0).then_some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rays_hit_triangles_from_both_sides() {
        let t = [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 4.0, 0.0]];
        assert_eq!(hit([1.0, 1.0, 5.0], [0.0, 0.0, -1.0], t), Some(5.0));
        assert_eq!(hit([1.0, 1.0, -5.0], [0.0, 0.0, 1.0], t), Some(5.0));
        assert_eq!(hit([3.0, 3.0, 5.0], [0.0, 0.0, -1.0], t), None);
        assert_eq!(hit([1.0, 1.0, 5.0], [0.0, 0.0, 1.0], t), None);
    }
}
