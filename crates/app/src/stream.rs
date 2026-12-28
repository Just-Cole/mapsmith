//! Background loading. Worker threads take the nearest wanted thing first.

use mapsmith_core::gamedir::{Asset, GameDir, Kind};
use mapsmith_core::map::{read_ymap, read_ytyp, Archetype, Ymap};
use mapsmith_core::world::MapInfo;
use mapsmith_core::{drawable, hash::name_hash, resource::Resource, texture};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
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
    pub base_vertex: i32,
    pub look: Look,
    pub pass: Pass,
    pub glow: bool,
}

#[derive(Clone, Debug)]
pub enum Look {
    /// One texture, by name hash. None when the material has none.
    Plain(Option<u32>),
    /// Four ground textures and the mask that mixes them.
    Ground([Option<u32>; 5]),
    Water,
}

impl Look {
    pub fn names(&self) -> impl Iterator<Item = u32> + '_ {
        let (a, b) = match self {
            Look::Plain(t) => (*t, &[][..]),
            Look::Ground(l) => (None, &l[..]),
            Look::Water => (None, &[][..]),
        };
        a.into_iter().chain(b.iter().flatten().copied())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pass {
    Solid,
    Cutout,
    Decal,
    Glass,
}

pub struct ModelData {
    pub vertices: Vec<u8>,
    pub indices: Vec<u16>,
    pub parts: Vec<Part>,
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
    Model(ModelData),
    Textures(Vec<TextureData>),
}

/// The parts of the index that never change once loaded.
pub struct Library {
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
        let next = std::sync::atomic::AtomicUsize::new(0);
        let (maps, archetypes, problems) = (Mutex::new(HashMap::new()), Mutex::new(HashMap::new()), Mutex::new(Vec::new()));
        thread::scope(|s| {
            for _ in 0..threads() {
                s.spawn(|| loop {
                    let Some(a) = jobs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) else { break };
                    let r = dir.load(a).and_then(|b| Resource::parse(&b)).and_then(|r| {
                        if a.kind == Kind::Ytyp {
                            let v = read_ytyp(&r)?;
                            archetypes.lock().unwrap().extend(v.into_iter().map(|t| (t.name, t)));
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
        let mut loose_textures = HashMap::new();
        let loose: Vec<Asset> = dir.all(Kind::Ytd).into_iter().filter(|a| dir.loose_path(a).is_some()).collect();
        for a in loose.iter().take(3000) {
            let list = dir.load(a).and_then(|b| Resource::parse(&b)).and_then(|r| texture::read_ytd(&r));
            list.unwrap_or_default().iter().for_each(|t| {
                loose_textures.insert(t.hash(), a.name);
            });
        }
        Library { parents: dir.texture_parents(), loose_textures, maps: maps.into_inner().unwrap(), archetypes: archetypes.into_inner().unwrap(), problems: problems.into_inner().unwrap(), dir }
    }

    fn load(&self, k: Key, bc: bool) -> Result<Loaded, String> {
        let read = |a: &Asset| self.dir.load(a).and_then(|b| Resource::parse(&b)).map_err(|e| e.to_string());
        match k {
            Key::Map(n) => {
                let r = read(self.dir.find(Kind::Ymap, n).ok_or("map not found")?)?;
                Ok(Loaded::Map(Arc::new(read_ymap(&r).map_err(|e| e.to_string())?)))
            }
            Key::Textures(n) => {
                let r = read(self.dir.find(Kind::Ytd, n).ok_or("texture dictionary not found")?)?;
                let list = texture::read_ytd(&r).map_err(|e| e.to_string())?;
                Ok(Loaded::Textures(list.iter().filter_map(|t| pack_texture(t, &r, bc)).collect()))
            }
            Key::Model(n) => {
                let a = self.archetypes.get(&n);
                let asset = a.map(|a| a.asset_name).filter(|h| *h != 0).unwrap_or(n);
                if let Some(f) = a.filter(|a| a.drawable_dictionary != 0).and_then(|a| self.dir.find(Kind::Ydd, a.drawable_dictionary)) {
                    let r = read(f)?;
                    let list = drawable::read_ydd(&r).map_err(|e| e.to_string())?;
                    let d = list.iter().find(|d| d.0 == asset || d.0 == n).ok_or("model not in its dictionary")?;
                    return Ok(Loaded::Model(pack_model(&d.1, &r, bc)));
                }
                for name in [asset, n] {
                    if let Some(f) = self.dir.find(Kind::Ydr, name) {
                        let r = read(f)?;
                        return Ok(Loaded::Model(pack_model(&drawable::read_ydr(&r).map_err(|e| e.to_string())?, &r, bc)));
                    }
                    if let Some(f) = self.dir.find(Kind::Yft, name) {
                        let r = read(f)?;
                        return Ok(Loaded::Model(pack_model(&drawable::read_yft(&r).map_err(|e| e.to_string())?, &r, bc)));
                    }
                }
                Err("model not found".into())
            }
        }
    }
}

fn pack_texture(t: &texture::Texture, r: &Resource, bc: bool) -> Option<TextureData> {
    use texture::Format::*;
    let native = matches!(t.format, Bgra8 | Rgba8) || (bc && matches!(t.format, Bc1 | Bc2 | Bc3 | Bc7) && t.width % 4 == 0 && t.height % 4 == 0);
    let mips = t.mips(r).ok()?.into_iter().map(|(w, h, d)| (w, h, if native { d.to_vec() } else { texture::decode(t.format, d, w, h) })).collect();
    Some(TextureData { name: t.hash(), format: if native { t.format } else { Rgba8 }, mips })
}

/// Bytes per vertex: position, normal, uv, colour, second uv, second colour.
pub const STRIDE: usize = 48;

fn pack_model(d: &drawable::Drawable, r: &Resource, bc: bool) -> ModelData {
    let lod = d.lods.iter().find(|l| !l.is_empty()).map_or(&[][..], |l| l);
    let mut m = ModelData {
        vertices: vec![],
        indices: vec![],
        parts: vec![],
        textures: d.textures.iter().filter_map(|t| pack_texture(t, r, bc)).collect(),
        texture_names: vec![],
        center: d.center,
        radius: d.radius,
    };
    for g in lod {
        let s = d.shaders.get(g.shader as usize);
        let name = |t: &String| name_hash(t);
        let look = match s {
            Some(s) if s.layers.is_some() => Look::Ground(std::array::from_fn(|i| s.layers.as_ref().unwrap()[i].as_ref().map(name))),
            Some(s) if s.name.starts_with("water") => Look::Water,
            s => Look::Plain(s.and_then(|s| s.diffuse.as_ref()).map(name)),
        };
        let ground = matches!(look, Look::Ground(_));
        if let Some(s) = s {
            m.texture_names.extend(s.diffuse.iter().chain(s.layers.iter().flatten().flatten()).map(|t| (name_hash(t), t.to_ascii_lowercase())));
        }
        let base = (m.vertices.len() / STRIDE) as i32;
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
        m.parts.push(Part {
            first_index: m.indices.len() as u32,
            index_count: g.indices.len() as u32,
            base_vertex: base,
            look,
            pass: match s.map_or(0, |s| s.bucket) {
                1 | 7 => Pass::Glass,
                2 => Pass::Decal,
                3 => Pass::Cutout,
                _ => Pass::Solid,
            },
            glow: s.is_some_and(|s| s.name.starts_with("emissive")),
        });
        m.indices.extend_from_slice(&g.indices);
    }
    m
}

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
    pub fn new(lib: Arc<Library>, bc: bool) -> Self {
        let shared = Arc::new((Mutex::new(Queue { wanted: vec![], busy: HashSet::new(), stop: false }), Condvar::new()));
        let (tx, results) = channel();
        for _ in 0..threads().saturating_sub(1).max(1) {
            let (lib, shared, tx): (_, _, Sender<_>) = (lib.clone(), shared.clone(), tx.clone());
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
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| lib.load(key, bc))).unwrap_or_else(|_| Err("reader crashed".into()));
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
