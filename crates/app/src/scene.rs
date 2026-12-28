//! Ties streaming, the map and the renderer together, once per frame.

use crate::render::{dot, Camera, Dot, Group, Instance, Kit, Model, Renderer, Stats, Texture};
use crate::stream::{pack_solid, Key, Library, Loaded, Streamer};
use mapsmith_core::bounds::{crossing, Poly};
use mapsmith_core::gamedir::Kind;
use mapsmith_core::map::Ymap;
use mapsmith_core::world::{rotate, Visible, World, NONE};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{Duration, Instant};

const KEEP_FRAMES: u64 = 240;
/// Things smaller than this share of the distance are a few pixels at most.
const TINY: f32 = 0.0032;
/// Detail levels a model can have.
const LEVELS: usize = 4;

enum Slot<T> {
    Ready(T, u64),
    Failed,
}

/// Where a frame's time goes, in milliseconds, averaged over the last few.
#[derive(Default, Clone, Copy)]
pub struct Times {
    pub receive: f32,
    pub choose: f32,
    pub cull: f32,
    pub draw: f32,
}

fn note(avg: &mut f32, since: Instant) -> Instant {
    let now = Instant::now();
    *avg += ((now - since).as_secs_f32() * 1000.0 - *avg) * 0.1;
    now
}

pub struct Scene {
    pub lib: Arc<Library>,
    pub world: World,
    kit: Arc<Kit>,
    /// Maps being edited. These win over the files and stay loaded.
    pub edited: HashMap<u32, Arc<Ymap>>,
    seen: Vec<Visible>,
    /// Textures nobody could find, and a model that wants each.
    pub missing: BTreeMap<String, u32>,
    streamer: Streamer,
    /// By kind, the world's small number for an archetype.
    models: Vec<Option<Slot<Model>>>,
    textures: HashMap<u32, Slot<HashMap<u32, Arc<Texture>>>>,
    /// Show what's solid in place of what's seen.
    pub solid_view: bool,
    /// Collision by kind, for that view.
    solids: Vec<Option<Slot<Model>>>,
    /// Collision that has been made but not saved, by interior. Wins over the files.
    made: HashMap<u32, Arc<Vec<Poly>>>,
    failed_maps: HashSet<u32>,
    /// Maps that have arrived but aren't joined in yet. Joining goes over the whole map, so
    /// it's done for several at a time.
    arrived: Vec<(u32, Arc<Ymap>)>,
    joined: Instant,
    pub lod_scale: f32,
    pub waiting: usize,
    pub failures: HashMap<String, usize>,
    pub times: Times,
    pub memory: usize,
    frame: u64,
    /// What the last choice was made from, to skip making it again.
    chosen: ([f32; 3], u64, f32, Instant),
    /// Something loaded since then.
    fresh: bool,
    buckets: Vec<Vec<Instance>>,
}

impl Scene {
    pub fn new(lib: Library, kit: Arc<Kit>) -> Self {
        let lib = Arc::new(lib);
        let mut world = World::new(lib.maps.clone(), lib.archetypes.clone());
        world.pinned = lib.layers.iter().flat_map(|l| l.maps.clone()).collect();
        Scene {
            streamer: Streamer::new(lib.clone(), kit.clone()),
            lib,
            world,
            kit,
            edited: HashMap::new(),
            seen: vec![],
            missing: BTreeMap::new(),
            models: vec![],
            textures: HashMap::new(),
            solid_view: false,
            solids: vec![],
            made: HashMap::new(),
            failed_maps: HashSet::new(),
            arrived: vec![],
            joined: Instant::now(),
            lod_scale: 1.0,
            waiting: 1,
            failures: HashMap::new(),
            times: Times::default(),
            memory: 0,
            frame: 0,
            chosen: ([f32::NAN; 3], 0, 0.0, Instant::now()),
            fresh: true,
            buckets: vec![],
        }
    }

    /// Switch to a new set of files, reading again only what `changed`. None means everything.
    pub fn replace(&mut self, lib: Library, changed: Option<&HashSet<(Kind, u32)>>) {
        let lib = Arc::new(lib);
        let hit = |k: Kind, n: u32| changed.is_none_or(|c| c.contains(&(k, n)));
        let old: Vec<(u32, Slot<Model>)> = std::mem::take(&mut self.models).into_iter().zip(&self.world.kinds).filter_map(|(m, n)| Some((*n, m?))).collect();
        self.world.redefine(lib.maps.clone(), lib.archetypes.clone());
        self.solids.clear();
        self.world.pinned = lib.layers.iter().flat_map(|l| l.maps.clone()).collect();
        for (n, mut slot) in old {
            // Anything that failed gets another go, because the new files may be what it lacked.
            // Models short of a texture stay up while it's looked for again.
            let Slot::Ready(m, _) = &mut slot else { continue };
            for p in m.levels.iter_mut().flat_map(|l| &mut l.parts) {
                p.done = p.satisfied();
                m.done &= p.done;
            }
            let a = lib.archetypes.get(&n);
            let file = a.map(|a| a.asset_name).filter(|h| *h != 0).unwrap_or(n);
            let (txd, ydd) = a.map_or((0, 0), |a| (a.texture_dictionary, a.drawable_dictionary));
            let kind = |l: &Library| l.archetypes.get(&n).map(|a| (a.asset_name, a.texture_dictionary, a.drawable_dictionary));
            if kind(&self.lib) != kind(&lib) || [n, file].iter().any(|f| hit(Kind::Ydr, *f) || hit(Kind::Yft, *f)) || hit(Kind::Ytd, txd) || hit(Kind::Ydd, ydd) {
                continue;
            }
            let k = self.world.kind(n) as usize;
            if self.models.len() <= k {
                self.models.resize_with(k + 1, || None);
            }
            self.models[k] = Some(slot);
        }
        self.textures.retain(|n, s| matches!(s, Slot::Ready(..)) && !hit(Kind::Ytd, *n));
        let stale: Vec<u32> = self.world.loaded().map(|m| m.0).filter(|m| !self.edited.contains_key(m) && (hit(Kind::Ymap, *m) || !lib.maps.contains_key(m))).collect();
        stale.iter().for_each(|m| self.world.forget(*m));
        for (m, y) in &self.edited {
            // New maps aren't in any folder yet.
            let e = y.streaming_extents;
            self.world.maps.entry(*m).or_insert(mapsmith_core::world::MapInfo { name: *m, parent: y.parent, scripted: true, extents: e });
        }
        self.failed_maps.clear();
        self.missing.clear();
        self.arrived.clear();
        self.seen.clear();
        self.streamer = Streamer::new(lib.clone(), self.kit.clone());
        self.lib = lib;
        self.fresh = true;
    }

    /// Longest side of a texture. Changing it loads everything again.
    pub fn set_texture_size(&mut self, n: usize) {
        if self.kit.texture_size.swap(n, Relaxed) != n {
            self.models.clear();
            self.solids.clear();
            self.textures.clear();
            self.seen.clear();
            self.streamer = Streamer::new(self.lib.clone(), self.kit.clone());
            self.fresh = true;
        }
    }
    pub fn texture_size(&self) -> usize {
        self.kit.texture_size.load(Relaxed)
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

    /// Take in what the loading threads have finished. They've already put it on the card.
    fn receive(&mut self) {
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(2) {
            let Some((key, result)) = self.streamer.poll() else { break };
            let f = self.frame;
            let slot = match key {
                Key::Model(n) | Key::Solid(n) => self.world.kind(n) as usize,
                _ => 0,
            };
            if self.models.len() <= slot {
                self.models.resize_with(slot + 1, || None);
            }
            if self.solids.len() <= slot {
                self.solids.resize_with(slot + 1, || None);
            }
            self.fresh = true;
            match (key, result) {
                (Key::Map(n), Ok(Loaded::Map(m))) => self.arrived.push((n, m)),
                (Key::Model(_), Ok(Loaded::Model(m))) => self.models[slot] = Some(Slot::Ready(*m, f)),
                (Key::Solid(_), Ok(Loaded::Model(m))) => self.solids[slot] = Some(Slot::Ready(*m, f)),
                // Nothing to show, and no use asking again.
                (Key::Solid(_), _) => self.solids[slot] = Some(Slot::Failed),
                (Key::Textures(n), Ok(Loaded::Textures(set))) => drop(self.textures.insert(n, Slot::Ready(set, f))),
                (key, r) => {
                    let why = r.err().unwrap_or_else(|| "unexpected contents".into());
                    *self.failures.entry(why).or_default() += 1;
                    match key {
                        Key::Map(n) => drop(self.failed_maps.insert(n)),
                        Key::Solid(_) => {}
                        Key::Model(_) => self.models[slot] = Some(Slot::Failed),
                        Key::Textures(n) => drop(self.textures.insert(n, Slot::Failed)),
                    }
                }
            }
        }
        if !self.arrived.is_empty() && (self.joined.elapsed() > Duration::from_millis(300) || self.waiting <= self.arrived.len()) {
            for (n, m) in self.arrived.drain(..) {
                if !self.edited.contains_key(&n) {
                    self.world.insert(n, m);
                }
            }
            self.joined = Instant::now();
        }
    }

    /// Work out what should be on screen, and ask for what's missing.
    fn choose(&mut self, eye: [f32; 3]) {
        let frame = self.frame;
        let mut keep = self.world.wanted_maps(eye);
        keep.extend(self.edited.keys());
        self.world.retain(&keep);
        let coming: HashSet<u32> = self.arrived.iter().map(|m| m.0).collect();
        let mut wants: Vec<(Key, f32)> = keep.iter().filter(|m| !self.world.is_loaded(**m) && !self.failed_maps.contains(m) && !coming.contains(m)).map(|m| (Key::Map(*m), -1.0)).collect();
        self.world.refresh();
        let kinds = self.world.kinds.len();
        if self.models.len() < kinds {
            self.models.resize_with(kinds, || None);
        }

        // A failed model counts as ready, or its stand-in would cover its neighbours forever.
        let models = &mut self.models;
        let mut near = vec![f32::MAX; kinds];
        let mut asked: Vec<u32> = vec![];
        self.seen = self.world.select(eye, self.lod_scale, &mut |k, d| {
            let n = &mut near[k as usize];
            let first = *n == f32::MAX;
            *n = n.min(d);
            match &mut models[k as usize] {
                Some(Slot::Ready(_, used)) => {
                    *used = frame;
                    true
                }
                Some(Slot::Failed) => true,
                None => {
                    if first {
                        asked.push(k);
                    }
                    false
                }
            }
        });
        wants.extend(asked.into_iter().map(|k| (Key::Model(self.world.kinds[k as usize]), near[k as usize])));

        for (k, d) in near.iter().enumerate().filter(|n| *n.1 < f32::MAX) {
            let Some(Slot::Ready(m, _)) = &mut self.models[k] else { continue };
            if m.done {
                continue;
            }
            // Its own dictionary, that one's parents, then the ones everything shares.
            let name = self.world.kinds[k];
            let mut chain = self.lib.texture_chain(name);
            let lost = |m: &Model| -> Vec<u32> { m.levels.iter().flat_map(|l| &l.parts).flat_map(|p| p.look.slots().into_iter().zip(&p.found).filter(|f| f.1.is_none()).filter_map(|f| f.0).collect::<Vec<_>>()).collect() };
            chain.extend(lost(m).iter().filter_map(|t| self.lib.loose_textures.get(t)));
            let mut settled = true;
            let mut searched = false;
            let mut i = 0;
            while !m.levels.iter().flat_map(|l| &l.parts).all(|p| p.done) {
                if i == chain.len() {
                    // Not where it should be. Look through every texture file there is.
                    if searched {
                        break;
                    }
                    searched = true;
                    for t in lost(m) {
                        match self.lib.stray(t) {
                            Ok(Some(d)) if !chain.contains(&d) => chain.push(d),
                            Ok(_) => {}
                            Err(()) => settled = false,
                        }
                    }
                    if i == chain.len() {
                        break;
                    }
                }
                let txd = chain[i];
                i += 1;
                match self.textures.get_mut(&txd) {
                    Some(Slot::Ready(set, used)) => {
                        *used = frame;
                        for p in m.levels.iter_mut().flat_map(|l| &mut l.parts).filter(|p| !p.done) {
                            let mut changed = false;
                            for (i, name) in p.look.slots().into_iter().enumerate() {
                                if let (None, Some(t)) = (&p.found[i], name.and_then(|n| set.get(&n))) {
                                    p.found[i] = Some(t.clone());
                                    changed = true;
                                }
                            }
                            if changed {
                                p.done = p.satisfied();
                                self.kit.dress(p);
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
            }
            if m.levels.iter().flat_map(|l| &l.parts).all(|p| p.done) {
                m.done = true;
            } else if settled {
                // Nobody has the rest. Note it once and stop looking.
                for t in lost(m) {
                    if let Some(n) = m.texture_names.iter().find(|n| n.0 == t) {
                        self.missing.insert(n.1.clone(), name);
                    }
                }
                m.levels.iter_mut().flat_map(|l| &mut l.parts).for_each(|p| p.done = true);
                m.done = true;
            }
        }
        if self.solid_view {
            let own = std::mem::take(&mut self.made);
            for (n, polys) in &own {
                let k = self.world.kind(*n) as usize;
                if self.solids.len() <= k {
                    self.solids.resize_with(k + 1, || None);
                }
                if self.solids[k].is_none() {
                    self.solids[k] = Some(if polys.is_empty() { Slot::Failed } else { Slot::Ready(self.kit.model(pack_solid(polys)), frame) });
                }
            }
            self.made = own;
            let alone: Vec<u32> = self.lib.solids.iter().map(|n| self.world.kind(*n)).collect();
            self.solids.resize_with(self.world.kinds.len().max(self.solids.len()), || None);
            let mut asked = HashSet::new();
            for (k, d) in self.seen.iter().chain(&self.world.open).map(|v| (v.kind, v.distance)).chain(alone.into_iter().map(|k| (k, 0.0))) {
                match &mut self.solids[k as usize] {
                    Some(Slot::Ready(_, used)) => *used = frame,
                    Some(Slot::Failed) => {}
                    None => if asked.insert(k) {
                        wants.push((Key::Solid(self.world.kinds[k as usize]), d));
                    }
                }
            }
        }
        self.waiting = wants.len() + self.arrived.len();
        self.streamer.want(wants);
    }

    /// Everything but drawing: take in what's loaded, and choose what should be on screen.
    pub fn pump(&mut self, cam: &Camera) -> Instant {
        self.frame += 1;
        let t = Instant::now();
        self.receive();
        let t = note(&mut self.times.receive, t);

        // Choosing again is only worth it after moving, loading or editing, and not every frame.
        let (eye, revision, scale, when) = self.chosen;
        let since = when.elapsed();
        let moved = (0..3).any(|i| !((eye[i] - cam.eye[i]).abs() < 0.3)) || scale != self.lod_scale;
        let edited = self.world.refresh() || revision != self.world.revision;
        if edited || ((moved || self.fresh) && since > Duration::from_millis(40)) || since > Duration::from_millis(500) {
            self.choose(cam.eye);
            self.fresh = false;
            self.chosen = (cam.eye, self.world.revision, self.lod_scale, Instant::now());
        }
        if self.frame % 90 == 10 {
            self.trim();
        }
        note(&mut self.times.choose, t)
    }

    /// How far the search through every texture file has got, while it's going.
    pub fn searching(&self) -> Option<(usize, usize)> {
        self.lib.strays.progress()
    }

    pub fn draw(&mut self, r: &mut Renderer, view: &wgpu::TextureView, size: (u32, u32), cam: &Camera, overlay: &[Dot]) -> Stats {
        let t = self.pump(cam);


        let aspect = size.0 as f32 / size.1 as f32;
        let tiny = TINY / self.lod_scale.max(0.5);
        self.buckets.iter_mut().for_each(Vec::clear);
        let mut extra: Vec<Visible> = vec![];
        if self.solid_view {
            extra.extend(&self.world.open);
            extra.extend(self.lib.solids.iter().filter_map(|n| self.world.kind_if_met(*n)).map(|kind| Visible { kind, position: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 2], distance: 0.0, source: (0, 0), part: NONE }));
        }
        let models = if self.solid_view { &self.solids } else { &self.models };
        if self.buckets.len() < models.len() * LEVELS {
            self.buckets.resize_with(models.len() * LEVELS, Vec::new);
        }
        let mut order: Vec<(f32, u32)> = vec![];
        for v in self.seen.iter().chain(&extra) {
            let Some(Some(Slot::Ready(m, _))) = models.get(v.kind as usize) else { continue };
            let at: [f32; 3] = std::array::from_fn(|i| v.position[i] - cam.eye[i]);
            let far = dot(at, at).sqrt();
            let radius = m.radius * v.scale[0].abs().max(v.scale[1].abs());
            if radius < far * tiny || m.levels.is_empty() {
                continue;
            }
            let c = rotate(v.rotation, [m.center[0] * v.scale[0], m.center[1] * v.scale[0], m.center[2] * v.scale[1]]);
            if cam.sees(std::array::from_fn(|i| at[i] + c[i]), radius, aspect) {
                let b = v.kind as usize * LEVELS + m.level(far / self.lod_scale).min(LEVELS - 1);
                if self.buckets[b].is_empty() {
                    order.push((far, b as u32));
                }
                self.buckets[b].push(Instance { at, rot: v.rotation, scale: v.scale });
            }
        }
        order.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut instances: Vec<Instance> = Vec::with_capacity(self.seen.len());
        let mut groups = Vec::with_capacity(order.len());
        for (_, b) in order {
            let b = b as usize;
            let Some(Some(Slot::Ready(model, _))) = models.get(b / LEVELS) else { continue };
            let from = instances.len() as u32;
            instances.extend_from_slice(&self.buckets[b]);
            groups.push(Group { model, level: b % LEVELS, copies: from..instances.len() as u32 });
        }
        let t = note(&mut self.times.cull, t);
        let stats = r.draw(view, size, cam, &groups, &instances, overlay, 0.00012);
        note(&mut self.times.draw, t);
        stats
    }

    pub fn model(&self, archetype: u32) -> Option<&Model> {
        let k = self.world.kind_if_met(archetype)?;
        if let Some(Some(Slot::Ready(m, _))) = self.models.get(k as usize) { Some(m) } else { None }
    }

    /// Bounding radius, from the type definition or the model itself.
    pub fn radius(&self, archetype: u32) -> f32 {
        self.world.archetypes.get(&archetype).map(|a| a.radius).filter(|r| *r > 0.0).or_else(|| self.model(archetype).map(|m| m.radius)).unwrap_or(10.0)
    }

    /// Forget the collision on show for something, or show this in its place until it's saved.
    pub fn show_solid(&mut self, n: u32, polys: Option<Arc<Vec<Poly>>>) {
        match polys {
            Some(p) => drop(self.made.insert(n, p)),
            None => drop(self.made.remove(&n)),
        }
        if let Some(s) = self.world.kind_if_met(n).and_then(|k| self.solids.get_mut(k as usize)) {
            *s = None;
        }
        self.fresh = true;
    }

    /// What's on screen now.
    pub fn seen(&self) -> &[Visible] {
        &self.seen
    }

    /// The nearest thing along a ray from the camera, and how far away it is.
    pub fn pick(&self, eye: [f32; 3], dir: [f32; 3], skip: Option<(u32, u32)>) -> Option<((u32, u32), f32)> {
        self.pick_from(eye, dir, |v| Some(v.source) != skip).map(|(v, d)| (v.source, d))
    }

    /// The same, among those that pass a test.
    pub fn pick_from(&self, eye: [f32; 3], dir: [f32; 3], want: impl Fn(&Visible) -> bool) -> Option<(&Visible, f32)> {
        let mut best: Option<(&Visible, f32)> = None;
        for v in self.seen.iter().filter(|v| want(v)) {
            let Some(Some(Slot::Ready(m, _))) = self.models.get(v.kind as usize) else { continue };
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
                if let Some(at) = crossing(o, d, t.map(|i| m.solid.points[i as usize])).filter(|t| *t < limit) {
                    if best.is_none_or(|b| at < b.1) {
                        best = Some((v, at));
                    }
                }
            }
        }
        best
    }

    /// Count up graphics memory, and let go of what hasn't been seen lately if it's too much.
    fn trim(&mut self) {
        let budget = match self.texture_size() {
            0..=256 => 1 << 30,
            257..=1024 => 2 << 30,
            _ => 7 << 29,
        };
        let old = self.frame.saturating_sub(KEEP_FRAMES);
        let count = |s: &Self| {
            let m: usize = s.models.iter().chain(&s.solids).map(|s| if let Some(Slot::Ready(m, _)) = s { m.bytes } else { 0 }).sum();
            m + s.textures.values().map(|s| if let Slot::Ready(t, _) = s { t.values().map(|t| t.bytes).sum() } else { 0 }).sum::<usize>()
        };
        self.memory = count(self);
        if self.memory > budget {
            self.solids.iter_mut().filter(|s| matches!(s, Some(Slot::Ready(_, used)) if *used < old)).for_each(|s| *s = None);
            self.models.iter_mut().filter(|s| matches!(s, Some(Slot::Ready(_, used)) if *used < old)).for_each(|s| *s = None);
            self.textures.retain(|_, s| !matches!(s, Slot::Ready(_, used) if *used < old));
            self.memory = count(self);
        }
    }
}
