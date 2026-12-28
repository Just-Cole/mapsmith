//! Background loading. Worker threads take the nearest wanted thing first.

use crate::render::{Kit, Model, Texture};
use mapsmith_core::gamedir::{Asset, GameDir, Kind};
use mapsmith_core::map::{read_ymap, read_ytyp, Archetype, Ymap};
use mapsmith_core::world::MapInfo;
use mapsmith_core::{drawable, hash::{joaat, name_hash}, resource::Resource, texture};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Key {
    Map(u32),
    /// By archetype name.
    Model(u32),
    /// Texture dictionary by name.
    Textures(u32),
}

pub struct Part {
    pub first_index: u32,
    pub index_count: u32,
    pub look: Look,
    pub pass: Pass,
    pub glow: bool,
}

/// One detail level of a model.
pub struct Level {
    /// Used up to this distance.
    pub until: f32,
    pub parts: Vec<Part>,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Look {
    /// One texture, by name hash. None when the material has none.
    Plain(Option<u32>),
    /// Four ground textures and the mask that mixes them.
    Ground([Option<u32>; 5]),
    Water,
}

impl Look {
    /// Texture names in the order a part's `found` list has them.
    pub fn slots(&self) -> Vec<Option<u32>> {
        match self {
            Look::Plain(t) => t.iter().map(|t| Some(*t)).collect(),
            Look::Ground(l) => l.to_vec(),
            Look::Water => vec![],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum Pass {
    Solid,
    Cutout,
    Decal,
    Glass,
}

pub struct ModelData {
    pub vertices: Vec<u8>,
    pub indices: Vec<u32>,
    pub levels: Vec<Level>,
    pub textures: Vec<TextureData>,
    /// Names behind the hashes in `parts`, for telling people what's missing.
    pub texture_names: Vec<(u32, String)>,
    pub center: [f32; 3],
    pub radius: f32,
}

pub struct TextureData {
    pub name: u32,
    pub format: texture::Format,
    pub mips: Vec<(usize, usize, Vec<u8>)>,
}

pub enum Loaded {
    Map(Arc<Ymap>),
    Model(Box<Model>),
    Textures(HashMap<u32, Arc<Texture>>),
}

/// Where every texture in the game is, by name. Built once, when something can't be found
/// where it should be, and kept on disk.
#[derive(Default)]
pub struct Strays {
    started: AtomicBool,
    done: AtomicUsize,
    total: AtomicUsize,
    index: OnceLock<HashMap<u32, u32>>,
}

impl Strays {
    pub fn progress(&self) -> Option<(usize, usize)> {
        let total = self.total.load(Relaxed);
        (total > 0 && self.index.get().is_none()).then(|| (self.done.load(Relaxed).min(total), total))
    }
}

/// A folder shown on top of the map.
#[derive(Clone, Default, Debug)]
pub struct Layer {
    pub path: PathBuf,
    pub maps: Vec<u32>,
    pub models: Vec<u32>,
    /// Somewhere to look, and how big it is.
    pub at: Option<([f32; 3], f32)>,
    pub problem: Option<String>,
}

/// The parts of the index that never change once loaded.
#[derive(Clone)]
pub struct Library {
    pub strays: Arc<Strays>,
    pub layers: Vec<Layer>,
    pub dir: GameDir,
    pub maps: HashMap<u32, MapInfo>,
    pub archetypes: HashMap<u32, Archetype>,
    pub parents: HashMap<u32, u32>,
    /// Which loose .ytd holds each texture, for models that don't say where theirs are.
    pub loose_textures: HashMap<u32, u32>,
    pub problems: Vec<String>,
}

pub fn threads() -> usize {
    thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 16)
}

impl Library {
    /// Read the header of every map and every type file.
    pub fn open(dir: GameDir, progress: impl Fn(&str)) -> Self {
        progress(&format!("{} files found, reading maps", dir.len()));
        let mut jobs = dir.all(Kind::Ytyp);
        jobs.extend(dir.all(Kind::Ymap));
        let next = AtomicUsize::new(0);
        let (maps, archetypes, problems) = (Mutex::new(HashMap::new()), Mutex::new(Vec::new()), Mutex::new(Vec::new()));
        thread::scope(|s| {
            for _ in 0..threads() {
                s.spawn(|| loop {
                    let Some(a) = jobs.get(next.fetch_add(1, Relaxed)) else { break };
                    let r = dir.load(a).and_then(|b| Resource::parse(&b)).and_then(|r| {
                        if a.kind == Kind::Ytyp {
                            let v = read_ytyp(&r)?;
                            archetypes.lock().unwrap().extend(v.into_iter().map(|t| (a.order, t)));
                        } else {
                            let m = read_ymap(&r)?;
                            // The file name is the identity; the name inside is sometimes wrong.
                            let info = MapInfo { name: a.name, parent: m.parent, scripted: m.flags & 1 != 0, extents: m.streaming_extents };
                            maps.lock().unwrap().insert(a.name, info);
                        }
                        Ok(())
                    });
                    if let Err(e) = r {
                        problems.lock().unwrap().push(format!("{}: {e}", dir.label(a.name)));
                    }
                });
            }
        });
        // Types can be defined twice, and the threads finish in any order, so settle it here.
        let mut types: Vec<(u32, Archetype)> = archetypes.into_inner().unwrap();
        types.sort_by_key(|t| t.0);
        let mut lib = Library {
            strays: Default::default(),
            layers: vec![],
            parents: dir.texture_parents(),
            loose_textures: HashMap::new(),
            maps: maps.into_inner().unwrap(),
            archetypes: types.into_iter().map(|(_, t)| (t.name, t)).collect(),
            problems: problems.into_inner().unwrap(),
            dir,
        };
        lib.index_loose(0);
        lib
    }

    /// Note what's in each loose texture file loaded after `from`.
    fn index_loose(&mut self, from: u32) {
        let loose: Vec<Asset> = self.dir.all(Kind::Ytd).into_iter().filter(|a| a.order > from && self.dir.loose_path(a).is_some()).collect();
        for a in loose.iter().take(5000) {
            for t in self.dir.texture_names(a).unwrap_or_default() {
                self.loose_textures.insert(t, a.name);
            }
        }
    }

    /// This library with more folders on top, each over the last. Later files win.
    pub fn with_layers(&self, paths: &[PathBuf]) -> Library {
        let mut lib = self.clone();
        for path in paths {
            let mut layer = Layer { path: path.clone(), ..Default::default() };
            let from = lib.dir.all(Kind::Ytyp).iter().chain(&lib.dir.all(Kind::Ymap)).chain(&lib.dir.all(Kind::Ydr)).chain(&lib.dir.all(Kind::Ytd)).map(|a| a.order).max().unwrap_or(0);
            if let Err(e) = lib.dir.add_folder(path) {
                layer.problem = Some(e.to_string());
                lib.layers.push(layer);
                continue;
            }
            for a in lib.dir.all(Kind::Ytyp).iter().filter(|a| a.order > from) {
                match lib.dir.load(a).and_then(|b| Resource::parse(&b)).and_then(|r| read_ytyp(&r)) {
                    Ok(v) => {
                        layer.models.extend(v.iter().map(|t| t.name));
                        lib.archetypes.extend(v.into_iter().map(|t| (t.name, t)));
                    }
                    Err(e) => layer.problem = Some(format!("{}.ytyp: {e}", lib.dir.label(a.name))),
                }
            }
            // Interiors first, then the middle of everything placed.
            let (mut rooms, mut things): (Vec<[f32; 3]>, Vec<[f32; 3]>) = (vec![], vec![]);
            for a in lib.dir.all(Kind::Ymap).iter().filter(|a| a.order > from) {
                match lib.dir.load(a).and_then(|b| Resource::parse(&b)).and_then(|r| read_ymap(&r)) {
                    Ok(m) => {
                        let new = !self.maps.contains_key(&a.name);
                        lib.maps.insert(a.name, MapInfo { name: a.name, parent: m.parent, scripted: m.flags & 1 != 0, extents: m.streaming_extents });
                        if new {
                            layer.maps.push(a.name);
                            rooms.extend(m.entities.iter().filter(|e| e.is_mlo).map(|e| e.position));
                            things.extend(m.entities.iter().map(|e| e.position));
                        }
                    }
                    Err(e) => layer.problem = Some(format!("{}.ymap: {e}", lib.dir.label(a.name))),
                }
            }
            let spots = if rooms.is_empty() { things } else { rooms };
            if !spots.is_empty() {
                // The middle one, so a stray object miles away doesn't pull the view off.
                let mid: [f32; 3] = std::array::from_fn(|i| {
                    let mut v: Vec<f32> = spots.iter().map(|s| s[i]).collect();
                    v.sort_by(f32::total_cmp);
                    v[v.len() / 2]
                });
                let far = spots.iter().map(|s| (0..3).map(|i| (s[i] - mid[i]).powi(2)).sum::<f32>().sqrt()).fold(0.0, f32::max);
                layer.at = Some((mid, far.clamp(15.0, 60.0)));
            }
            lib.index_loose(from);
            lib.layers.push(layer);
        }
        lib.parents = lib.dir.texture_parents();
        lib
    }

    /// The dictionary holding a texture, wherever it is. The first miss starts the search;
    /// until that's done the answer is Err.
    pub fn stray(self: &Arc<Self>, texture: u32) -> Result<Option<u32>, ()> {
        if let Some(i) = self.strays.index.get() {
            return Ok(i.get(&texture).copied());
        }
        if !self.strays.started.swap(true, Relaxed) {
            let lib = self.clone();
            thread::spawn(move || lib.find_strays());
        }
        Err(())
    }

    fn find_strays(&self) {
        let print = self.dir.fingerprint().to_le_bytes();
        let file = crate::settings::folder().map(|f| f.join("textures.bin"));
        if let Some(b) = file.as_ref().and_then(|f| std::fs::read(f).ok()).filter(|b| b.len() % 8 == 0 && b.starts_with(&print)) {
            let word = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
            let _ = self.strays.index.set(b[8..].chunks_exact(8).map(|p| (word(&p[..4]), word(&p[4..]))).collect());
            return;
        }
        let jobs = self.dir.all(Kind::Ytd);
        self.strays.total.store(jobs.len(), Relaxed);
        let found = Mutex::new(Vec::new());
        // Leave most of the cores for what's on screen.
        thread::scope(|s| {
            for _ in 0..(threads() / 3).max(1) {
                s.spawn(|| loop {
                    let Some(a) = jobs.get(self.strays.done.fetch_add(1, Relaxed)) else { break };
                    let names = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.dir.texture_names(a).unwrap_or_default())).unwrap_or_default();
                    found.lock().unwrap().extend(names.into_iter().map(|t| (a.order, t, a.name)));
                });
            }
        });
        let mut found = found.into_inner().unwrap();
        found.sort_unstable();
        let index: HashMap<u32, u32> = found.into_iter().map(|(_, t, d)| (t, d)).collect();
        // Small folders are quick to search again.
        if let Some(f) = file.filter(|_| jobs.len() > 2000) {
            let mut b = print.to_vec();
            index.iter().for_each(|(t, d)| {
                b.extend(t.to_le_bytes());
                b.extend(d.to_le_bytes());
            });
            let _ = f.parent().map(std::fs::create_dir_all).and_then(|_| std::fs::write(f, b).ok());
        }
        let _ = self.strays.index.set(index);
    }

    fn load(&self, k: Key, kit: &Kit) -> Result<Loaded, String> {
        let read = |a: &Asset| self.dir.load(a).and_then(|b| Resource::parse(&b)).map_err(|e| e.to_string());
        match k {
            Key::Map(n) => {
                let r = read(self.dir.find(Kind::Ymap, n).ok_or("map not found")?)?;
                Ok(Loaded::Map(Arc::new(read_ymap(&r).map_err(|e| e.to_string())?)))
            }
            Key::Textures(n) => {
                let r = read(self.dir.find(Kind::Ytd, n).ok_or("texture dictionary not found")?)?;
                let list = texture::read_ytd(&r).map_err(|e| e.to_string())?;
                Ok(Loaded::Textures(list.iter().filter_map(|t| pack_texture(t, &r, kit)).map(|t| (t.name, kit.texture(&t))).collect()))
            }
            Key::Model(n) => {
                let (_, r, d) = self.model(n)?;
                Ok(Loaded::Model(Box::new(kit.model(pack_model(&d, &r, kit)))))
            }
        }
    }

    /// Find a model by its type's name, wherever its file is.
    pub fn model(&self, n: u32) -> Result<(Asset, Resource, drawable::Drawable), String> {
        let read = |a: &Asset| self.dir.load(a).and_then(|b| Resource::parse(&b)).map_err(|e| e.to_string());
        let a = self.archetypes.get(&n);
        let asset = a.map(|a| a.asset_name).filter(|h| *h != 0).unwrap_or(n);
        if let Some(f) = a.filter(|a| a.drawable_dictionary != 0).and_then(|a| self.dir.find(Kind::Ydd, a.drawable_dictionary)) {
            let r = read(f)?;
            let list = drawable::read_ydd(&r).map_err(|e| e.to_string())?;
            let d = list.into_iter().find(|d| d.0 == asset || d.0 == n).ok_or("model not in its dictionary")?;
            return Ok((f.clone(), r, d.1));
        }
        for name in [asset, n] {
            if let Some(f) = self.dir.find(Kind::Ydr, name) {
                let r = read(f)?;
                let d = drawable::read_ydr(&r).map_err(|e| e.to_string())?;
                return Ok((f.clone(), r, d));
            }
            if let Some(f) = self.dir.find(Kind::Yft, name) {
                let r = read(f)?;
                let d = drawable::read_yft(&r).map_err(|e| e.to_string())?;
                return Ok((f.clone(), r, d));
            }
        }
        Err("model not found".into())
    }

    /// Where a type's textures should be, nearest relation first.
    pub fn texture_chain(&self, archetype: u32) -> Vec<u32> {
        let mut chain = vec![];
        let mut next = self.archetypes.get(&archetype).map(|t| t.texture_dictionary).filter(|t| *t != 0);
        while let Some(t) = next.filter(|t| !chain.contains(t)) {
            chain.push(t);
            next = self.parents.get(&t).copied();
        }
        if self.maps.len() > 1000 {
            chain.extend(SHARED);
        }
        chain
    }
}

fn pack_texture(t: &texture::Texture, r: &Resource, kit: &Kit) -> Option<TextureData> {
    use texture::Format::*;
    let mips = t.mips(r).ok()?;
    // Start at the first size that fits the quality setting.
    let most = kit.texture_size.load(Relaxed);
    let skip = mips.iter().position(|m| m.0.max(m.1) <= most).unwrap_or(mips.len() - 1);
    let (w, h) = (mips[skip].0, mips[skip].1);
    let native = matches!(t.format, Bgra8 | Rgba8) || (kit.gpu.bc && matches!(t.format, Bc1 | Bc2 | Bc3 | Bc7) && w % 4 == 0 && h % 4 == 0);
    let mips = mips.into_iter().skip(skip).map(|(w, h, d)| (w, h, if native { d.to_vec() } else { texture::decode(t.format, d, w, h) })).collect();
    Some(TextureData { name: t.hash(), format: if native { t.format } else { Rgba8 }, mips })
}

/// Bytes per vertex: position, normal, uv, colour, second uv, second colour.
pub const STRIDE: usize = 48;

fn pack_model(d: &drawable::Drawable, r: &Resource, kit: &Kit) -> ModelData {
    let mut m = ModelData {
        vertices: vec![],
        indices: vec![],
        levels: vec![],
        textures: d.textures.iter().filter_map(|t| pack_texture(t, r, kit)).collect(),
        texture_names: vec![],
        center: d.center,
        radius: d.radius,
    };
    for s in &d.shaders {
        m.texture_names.extend(s.diffuse.iter().chain(s.layers.iter().flatten().flatten()).map(|t| (name_hash(t), t.to_ascii_lowercase())));
    }
    for (lod, until) in d.lods.iter().zip(d.lod_dists).filter(|l| !l.0.is_empty()) {
        let until = if until > 0.0 { until } else { f32::MAX };
        // Pieces with the same material become one, because each costs a draw.
        let mut merged: Vec<(Look, Pass, bool, Vec<u32>)> = vec![];
        for g in lod {
            let s = d.shaders.get(g.shader as usize);
            let name = |t: &String| name_hash(t);
            let look = match s {
                Some(s) if s.layers.is_some() => Look::Ground(std::array::from_fn(|i| s.layers.as_ref().unwrap()[i].as_ref().map(name))),
                Some(s) if s.name.starts_with("water") => Look::Water,
                s => Look::Plain(s.and_then(|s| s.diffuse.as_ref()).map(name)),
            };
            let pass = match s.map_or(0, |s| s.bucket) {
                _ if look == Look::Water => Pass::Glass,
                1 | 7 => Pass::Glass,
                2 => Pass::Decal,
                3 => Pass::Cutout,
                _ => Pass::Solid,
            };
            let glow = s.is_some_and(|s| s.name.starts_with("emissive"));
            let ground = matches!(look, Look::Ground(_));
            let base = (m.vertices.len() / STRIDE) as u32;
            for i in 0..g.positions.len() {
                for f in g.positions[i].iter().chain(&g.normals[i]).chain(&g.uvs[i]) {
                    m.vertices.extend_from_slice(&f.to_le_bytes());
                }
                let mut c = g.colors[i];
                // Terrain without a second colour takes its mix from the mask alone.
                if ground && g.colors2.is_none() {
                    c[3] = 0;
                }
                m.vertices.extend_from_slice(&c);
                g.uvs2[i].iter().for_each(|f| m.vertices.extend_from_slice(&f.to_le_bytes()));
                m.vertices.extend_from_slice(&g.colors2.as_ref().map_or([0; 4], |c| c[i]));
            }
            let list = g.indices.iter().map(|i| base + *i as u32);
            match merged.iter_mut().find(|p| p.0 == look && p.1 == pass && p.2 == glow) {
                Some(p) => p.3.extend(list),
                None => merged.push((look, pass, glow, list.collect())),
            }
        }
        // In the order they're drawn.
        merged.sort_by_key(|p| p.1);
        let mut parts = vec![];
        for (look, pass, glow, list) in merged.into_iter().filter(|p| !p.3.is_empty()) {
            parts.push(Part { first_index: m.indices.len() as u32, index_count: list.len() as u32, look, pass, glow });
            m.indices.extend(list);
        }
        m.levels.push(Level { until, parts });
    }
    m
}

/// Dictionaries the game keeps loaded at all times.
const SHARED: [u32; 2] = [joaat("mapdetail"), joaat("vehshare")];

struct Queue {
    /// Furthest first, so workers can pop from the end.
    wanted: Vec<Key>,
    busy: HashSet<Key>,
    stop: bool,
}

pub struct Streamer {
    shared: Arc<(Mutex<Queue>, Condvar)>,
    results: Receiver<(Key, Result<Loaded, String>)>,
}

impl Streamer {
    pub fn new(lib: Arc<Library>, kit: Arc<Kit>) -> Self {
        let shared = Arc::new((Mutex::new(Queue { wanted: vec![], busy: HashSet::new(), stop: false }), Condvar::new()));
        let (tx, results) = channel();
        for _ in 0..threads().saturating_sub(1).max(1) {
            let (lib, kit, shared, tx): (_, _, _, Sender<_>) = (lib.clone(), kit.clone(), shared.clone(), tx.clone());
            thread::spawn(move || loop {
                let key = {
                    let mut q = shared.0.lock().unwrap();
                    loop {
                        if q.stop {
                            return;
                        }
                        match q.wanted.pop() {
                            Some(k) if q.busy.insert(k) => break k,
                            Some(_) => {}
                            None => q = shared.1.wait(q).unwrap(),
                        }
                    }
                };
                // One broken file mustn't take a worker down with it.
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| lib.load(key, &kit))).unwrap_or_else(|_| Err("reader crashed".into()));
                if tx.send((key, r)).is_err() {
                    return;
                }
            });
        }
        Streamer { shared, results }
    }

    /// Replace the wish list. Nearest things load first; maps come before everything.
    pub fn want(&self, mut list: Vec<(Key, f32)>) {
        list.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut q = self.shared.0.lock().unwrap();
        q.wanted = list.into_iter().map(|l| l.0).filter(|k| !q.busy.contains(k)).collect();
        self.shared.1.notify_all();
    }

    pub fn poll(&self) -> Option<(Key, Result<Loaded, String>)> {
        let r = self.results.try_recv().ok()?;
        self.shared.0.lock().unwrap().busy.remove(&r.0);
        Some(r)
    }
}

impl Drop for Streamer {
    fn drop(&mut self) {
        self.shared.0.lock().unwrap().stop = true;
        self.shared.1.notify_all();
    }
}
