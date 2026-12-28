//! A server AI programs can use to look around the map, edit it, and build interiors.
//!
//! It speaks the Model Context Protocol over standard input and output, one JSON message a
//! line: https://modelcontextprotocol.io/specification/2025-11-25/basic/transports
//! Edits are ordinary files in one resource folder, so the app shows them as they happen when
//! that folder is on top.

use crate::editor::write_safely;
use crate::gizmo::{from_degrees, to_degrees};
use crate::glb;
use crate::render::Camera;
use crate::stream::Library;
use crate::studio::Studio;
use crate::watch::{self, Seen};
use mapsmith_core::gamedir::{Asset, Kind};
use mapsmith_core::hash::name_hash;
use mapsmith_core::map::{read_ymap, read_ytyp, Entity, Ymap};
use mapsmith_core::mlo::{self, Mlo, ModelType, Portal, Room};
use mapsmith_core::resource::Resource;
use mapsmith_core::world::rotate;
use mapsmith_core::{mapedit, texture};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const PICTURE: (u32, u32) = (960, 540);
/// The entity's stand-in is in the parent map, not its own.
const LOD_IN_PARENT_MAP: u32 = 1 << 3;
/// The game keeps only a few objects in the outside "room" of an interior.
const MAX_LIMBO: usize = 12;

const GUIDE: &str = "Mapsmith reads a GTA V install and edits maps and interiors (MLOs) for FiveM. \
Units are metres, Z is up, X is east and Y is north. Rotations are degrees about x, y, z, so [0,0,90] turns something a quarter turn to the left seen from above. A heading is the game's: 0 faces north, 90 west. \
Call set_resource first: every edit is written into that one folder and the game's own files are never touched. \
Find real models with search_models before placing anything, and use model_info for their size and origin, because many origins aren't at the base. \
Call look after editing to see the result, and use its probe points to read the height of floors and walls. \
To see into a building, give 'camera' a point inside it, or look down (pitch -89) with 'cut' set to slice off the roof. \
An interior has rooms, portals (openings between rooms) and objects. Room 0 is always 'limbo', the outside. Objects seen from outside, such as the outer walls, go in limbo, which holds at most about 12. Everything else goes in the room it stands in. Every doorway or window between rooms, or to limbo, needs a portal, or whatever is behind it won't be drawn. \
People fall through a floor whose model has no collision, so check 'collision' in model_info. \
Mapsmith can't yet make new geometry or collision: use export_model to take models to Blender, and register_models to use what comes back.";

type Res<T> = Result<T, String>;

/// Run until the other program closes the connection.
pub fn serve(folder: Option<PathBuf>, codewalker: Option<PathBuf>, resource: Option<PathBuf>) -> Res<()> {
    // The game, if it's been open lately, or else whatever was.
    let recent = || {
        let all: Vec<PathBuf> = crate::settings::Settings::load().recent.into_iter().map(PathBuf::from).filter(|p| p.is_dir()).collect();
        all.iter().find(|p| p.join("GTA5.exe").is_file()).or(all.first()).cloned()
    };
    let folder = folder.or_else(recent).ok_or("Which folder? Open your GTA V folder in Mapsmith once, or add it after --mcp.")?;
    let (tx, loading) = channel();
    let f = folder.clone();
    // Answer straight away, because reading the game can take longer than some programs wait.
    std::thread::spawn(move || {
        let r = std::panic::catch_unwind(|| crate::open(&f, codewalker.as_deref(), true, |s| eprintln!("{s}")));
        let _ = tx.send(r.unwrap_or_else(|_| Err("Something in that folder crashed the reader".into())));
    });
    let mut s = Server { folder, loading, resource, work: None };
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(line.trim_start_matches('\u{feff}')) {
            Ok(m) => s.message(&m),
            Err(e) => Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": e.to_string() } })),
        };
        if let Some(r) = reply {
            writeln!(out, "{r}").and_then(|_| out.flush()).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

struct Server {
    folder: PathBuf,
    loading: Receiver<Res<Library>>,
    resource: Option<PathBuf>,
    work: Option<Res<Work>>,
}

impl Server {
    fn message(&mut self, m: &Value) -> Option<Value> {
        // Notifications have no id and want no answer.
        let id = m.get("id")?.clone();
        let p = &m["params"];
        let r = match m["method"].as_str()? {
            "initialize" => {
                let asked = p["protocolVersion"].as_str().unwrap_or("");
                Ok(json!({
                    "protocolVersion": VERSIONS.iter().find(|v| **v == asked).unwrap_or(&VERSIONS[0]),
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "mapsmith", "title": "Mapsmith", "version": crate::update::VERSION },
                    "instructions": GUIDE,
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools() })),
            "tools/call" => self.call(p),
            other => Err((-32601, format!("no method {other}"))),
        };
        Some(match r {
            Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
            Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
        })
    }

    fn call(&mut self, p: &Value) -> Result<Value, (i32, String)> {
        let name = p["name"].as_str().unwrap_or("");
        if !tools().iter().any(|t| t["name"] == name) {
            return Err((-32602, format!("Unknown tool: {name}")));
        }
        let empty = json!({});
        let args = p.get("arguments").filter(|a| a.is_object()).unwrap_or(&empty);
        let r = self.work().and_then(|w| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| w.run(name, args))).unwrap_or_else(|_| Err("Mapsmith hit a bug doing that. Nothing was saved.".into()))
        });
        Ok(match r {
            Ok(content) => json!({ "content": content }),
            Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
        })
    }

    fn work(&mut self) -> Res<&mut Work> {
        if self.work.is_none() {
            // Most programs give up on a call after a minute or so.
            let lib = self.loading.recv_timeout(Duration::from_secs(45)).map_err(|_| "Still reading the game's files. Try again in half a minute.".to_string())?;
            let w = lib.and_then(|l| {
                let mut w = Work::new(l, &self.folder);
                if let Some(r) = &self.resource {
                    w.set_resource(r)?;
                }
                Ok(w)
            });
            self.work = Some(w);
        }
        self.work.as_mut().unwrap().as_mut().map_err(|e| e.clone())
    }
}

type Files = Vec<(PathBuf, Vec<u8>)>;

struct Work {
    game: PathBuf,
    /// Without the resource folder.
    base: Library,
    lib: Arc<Library>,
    resource: Option<PathBuf>,
    seen: Seen,
    studio: Option<Studio>,
    /// What files were before each change, newest last.
    done: Vec<(String, Vec<(PathBuf, Option<Vec<u8>>)>)>,
    maps: HashMap<u32, Arc<Ymap>>,
    /// Which .ytyp each interior is in. Finding out means reading them all.
    homes: Option<HashMap<u32, u32>>,
    solid: HashMap<u32, bool>,
}

fn text(v: Value) -> Vec<Value> {
    let s = if let Value::String(s) = v { s } else { v.to_string() };
    vec![json!({ "type": "text", "text": s })]
}

fn round(v: f32) -> f64 {
    let r = (v as f64 * 1000.0).round() / 1000.0;
    if r == 0.0 { 0.0 } else { r }
}
fn rounded(v: &[f32]) -> Value {
    v.iter().map(|x| json!(round(*x))).collect()
}

fn str_of<'a>(a: &'a Value, k: &str) -> Res<&'a str> {
    a[k].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| format!("'{k}' is needed, as text"))
}
fn number(a: &Value, k: &str) -> Res<Option<f32>> {
    match &a[k] {
        Value::Null => Ok(None),
        v => v.as_f64().map(|f| Some(f as f32)).filter(|f| f.unwrap().is_finite()).ok_or_else(|| format!("'{k}' should be a number")),
    }
}
fn vector(v: &Value, what: &str) -> Res<[f32; 3]> {
    let l: Vec<f32> = v.as_array().into_iter().flatten().filter_map(|x| x.as_f64()).map(|f| f as f32).filter(|f| f.is_finite()).collect();
    l.try_into().map_err(|_| format!("{what} should be three numbers, like [1, 2, 3]"))
}
fn point(a: &Value, k: &str) -> Res<Option<[f32; 3]>> {
    if a[k].is_null() { Ok(None) } else { vector(&a[k], &format!("'{k}'")).map(Some) }
}
fn list<'a>(a: &'a Value, k: &str) -> Res<&'a [Value]> {
    match &a[k] {
        Value::Null => Ok(&[]),
        Value::Array(v) => Ok(v),
        _ => Err(format!("'{k}' should be a list")),
    }
}
fn limit(a: &Value, usual: usize, most: usize) -> usize {
    a["limit"].as_u64().map_or(usual, |n| n as usize).clamp(1, most)
}

/// A name that's safe as a file name and that the game accepts.
fn file_name(s: &str) -> Res<String> {
    let s = s.trim().to_ascii_lowercase();
    if s.is_empty() || s.len() > 60 || !s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(format!("'{s}' won't work as a name. Use letters, numbers, dashes and underscores."));
    }
    Ok(s)
}

/// A name, or a hash written the way names we don't know are shown.
fn hash(s: &str) -> u32 {
    s.strip_prefix("hash_").filter(|h| h.len() == 8).and_then(|h| u32::from_str_radix(h, 16).ok()).unwrap_or_else(|| name_hash(s))
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn middle(p: &[[f32; 3]]) -> [f32; 3] {
    std::array::from_fn(|i| p.iter().map(|c| c[i]).sum::<f32>() / p.len().max(1) as f32)
}

/// Which way a portal faces. Sollumz draws its direction arrow this way, and it has to point
/// out of the interior where the outside is one of its rooms.
fn facing(c: &[[f32; 3]]) -> [f32; 3] {
    cross(sub(c[1], c[0]), sub(c[2], c[0]))
}

/// Corners of an upright opening, from the middle of its lower edge.
fn opening(at: [f32; 3], width: f32, height: f32, heading: f32) -> Vec<[f32; 3]> {
    let (s, c) = heading.to_radians().sin_cos();
    let side = |k: f32, up: f32| [at[0] + c * width / 2.0 * k, at[1] + s * width / 2.0 * k, at[2] + up];
    vec![side(-1.0, 0.0), side(-1.0, height), side(1.0, height), side(1.0, 0.0)]
}

/// An interior's object, with the room or portal it belongs to.
struct Object {
    entity: Entity,
    rooms: Vec<usize>,
    portals: Vec<usize>,
}

impl Work {
    fn new(base: Library, game: &Path) -> Self {
        Work {
            game: game.to_path_buf(), lib: Arc::new(base.clone()), base, resource: None, seen: Seen::new(), studio: None, done: vec![], maps: HashMap::new(), homes: None, solid: HashMap::new(),
        }
    }

    fn run(&mut self, name: &str, a: &Value) -> Res<Vec<Value>> {
        // Someone may have exported from Blender or saved in the app since last time.
        self.refresh();
        match name {
            "status" => Ok(text(self.status())),
            "set_resource" => {
                self.set_resource(Path::new(str_of(a, "path")?))?;
                Ok(text(self.status()))
            }
            "search_models" => self.search(a).map(text),
            "model_info" => self.model_info(a).map(text),
            "find_near" => self.find_near(a).map(text),
            "list_maps" => self.list_maps(a).map(text),
            "read_map" => self.read_map(a).map(text),
            "edit_map" => self.edit_map(a).map(text),
            "read_mlo" => self.read_mlo(a).map(text),
            "make_mlo" => self.make_mlo(a).map(text),
            "edit_mlo" => self.edit_mlo(a).map(text),
            "export_model" => self.export_model(a).map(text),
            "register_models" => self.register_models(a).map(text),
            "undo" => self.undo().map(text),
            "look" => self.look(a),
            _ => Err(format!("Unknown tool: {name}")),
        }
    }

    // ---- the resource folder

    fn status(&self) -> Value {
        let l = self.lib.layers.first();
        let names = |v: Option<&Vec<u32>>| -> Vec<String> { v.into_iter().flatten().take(100).map(|h| self.lib.dir.label(*h)).collect() };
        json!({
            "game": self.game, "resource": self.resource, "maps": self.lib.maps.len(), "model_types": self.lib.archetypes.len(),
            "resource_maps": names(l.map(|l| &l.maps)), "resource_types": names(l.map(|l| &l.models)), "problem": l.and_then(|l| l.problem.clone()),
            "changes_that_can_be_undone": self.done.iter().rev().take(10).map(|d| &d.0).collect::<Vec<_>>(),
            "tip": if self.resource.is_some() { "In Mapsmith, choose On top, then Add on top, and pick this folder to watch changes appear." } else { "Call set_resource before making changes." },
        })
    }

    fn set_resource(&mut self, p: &Path) -> Res<()> {
        if !p.is_absolute() {
            return Err("Give the full path of the resource folder".into());
        }
        // The nearest part that exists decides where this really is, whatever links are in the way.
        let real = |p: &Path| p.ancestors().find_map(|a| Some(a.canonicalize().ok()?.join(p.strip_prefix(a).ok()?)));
        if real(p).zip(real(&self.game)).is_some_and(|(p, g)| p.starts_with(&g)) {
            return Err("That's inside the folder being looked at, whose files stay as they are. Choose a folder outside it, such as one in your server's resources.".into());
        }
        if p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
            return Err("Give the path without '..'".into());
        }
        let has = |n: &str| p.join(n).exists();
        let empty = !p.exists() || fs::read_dir(p).is_ok_and(|mut d| d.next().is_none());
        if !(empty || has("fxmanifest.lua") || has("__resource.lua") || has("stream")) {
            return Err("That folder has other things in it and isn't a FiveM resource. Choose a resource folder, or one that doesn't exist yet.".into());
        }
        fs::create_dir_all(p.join("stream")).map_err(|e| format!("{}: {e}", p.display()))?;
        let old = self.resource.replace(p.to_path_buf());
        if old.as_deref() != Some(p) {
            self.done.clear();
            let mut changed = old.map(|o| watch::keys(&o)).unwrap_or_default();
            changed.extend(watch::keys(p));
            self.seen = watch::look(&[p.to_path_buf()]);
            self.restack(changed);
        }
        Ok(())
    }

    /// Take in anything that has changed on disk.
    fn refresh(&mut self) {
        let Some(r) = &self.resource else { return };
        let folders = [r.clone()];
        let now = watch::look(&folders);
        let changed = watch::compare(&self.seen, &now);
        if !changed.is_empty() {
            self.seen = now;
            self.restack(watch::affected(&changed, &folders));
        }
    }

    fn restack(&mut self, changed: watch::Keys) {
        let folders: Vec<PathBuf> = self.resource.iter().cloned().collect();
        self.lib = Arc::new(self.base.with_layers(&folders));
        self.maps.clear();
        self.homes = None;
        self.solid.clear();
        if let Some(s) = &mut self.studio {
            s.editor.scene.replace((*self.lib).clone(), Some(&changed));
        }
    }

    fn folder(&self) -> Res<&Path> {
        self.resource.as_deref().ok_or_else(|| "Call set_resource first, to say which folder edits go in".into())
    }

    /// Where to write an asset: over the resource's own copy if it has one.
    fn place(&self, kind: Kind, name: &str, ending: &str) -> Res<PathBuf> {
        let r = self.folder()?;
        let own = self.lib.dir.find(kind, hash(name)).and_then(|a| self.lib.dir.loose_path(a)).filter(|p| p.starts_with(r));
        Ok(own.map_or_else(|| r.join("stream").join(format!("{name}.{ending}")), Path::to_path_buf))
    }

    /// Write files as one step that can be undone, and take them in.
    fn save(&mut self, label: String, files: Files) -> Res<()> {
        let r = self.folder()?.to_path_buf();
        if let Some((p, _)) = files.iter().find(|f| !f.0.starts_with(&r)) {
            return Err(format!("{} is outside the resource folder", p.display()));
        }
        let mut before: Vec<(PathBuf, Option<Vec<u8>>)> = vec![];
        for (p, b) in files {
            let old = fs::read(&p).ok();
            if let Err(e) = write_safely(&p, &b) {
                // All or nothing, so files that depend on each other never disagree.
                before.iter().for_each(|(p, b)| drop(put_back(p, b)));
                return Err(format!("{}: {e}. Nothing was changed.", p.display()));
            }
            before.push((p, old));
        }
        self.done.push((label, before));
        if self.done.len() > 50 {
            self.done.remove(0);
        }
        self.refresh();
        Ok(())
    }

    fn undo(&mut self) -> Res<Value> {
        let (label, files) = self.done.pop().ok_or("There's nothing to undo. This only covers changes made since the server started.")?;
        for (p, b) in &files {
            put_back(p, b).map_err(|e| format!("{}: {e}", p.display()))?;
        }
        self.refresh();
        Ok(json!({ "undid": label, "left": self.done.len() }))
    }

    /// The manifest, if it needs writing for the game to load what's in the folder.
    fn manifest(&self, types: bool) -> Res<Files> {
        let p = self.folder()?.join("fxmanifest.lua");
        let old = fs::read_to_string(&p).ok();
        if old.is_none() && self.folder()?.join("__resource.lua").exists() {
            return Ok(vec![]);
        }
        let mut s = old.clone().unwrap_or_else(|| "fx_version 'cerulean'\ngame 'gta5'\n\nthis_is_a_map 'yes'\n".into());
        if types && !s.contains("DLC_ITYP_REQUEST") {
            s.push_str("\nfiles {\n    'stream/**/*.ytyp'\n}\ndata_file 'DLC_ITYP_REQUEST' 'stream/**/*.ytyp'\n");
        }
        Ok(if old.as_ref() == Some(&s) { vec![] } else { vec![(p, s.into_bytes())] })
    }

    // ---- models

    fn known(&self, name: &str) -> Res<u32> {
        let h = hash(name);
        if self.lib.archetypes.contains_key(&h) {
            return Ok(h);
        }
        let mut near: Vec<String> = self.lib.archetypes.keys().map(|k| self.lib.dir.label(*k)).filter(|n| name.len() > 3 && (n.contains(&name.to_ascii_lowercase()) || name.to_ascii_lowercase().contains(n.as_str()))).collect();
        near.sort_by_key(|n| n.len().abs_diff(name.len()));
        if near.is_empty() {
            // Perhaps a typing mistake: take those that start the same for longest.
            let same = |n: &str| n.bytes().zip(name.to_ascii_lowercase().bytes()).take_while(|(a, b)| a == b).count();
            let mut all: Vec<(usize, String)> = self.lib.archetypes.keys().map(|k| self.lib.dir.label(*k)).map(|n| (same(&n), n)).filter(|n| n.0 > 4).collect();
            all.sort_by_key(|n| (std::cmp::Reverse(n.0), n.1.len().abs_diff(name.len())));
            near = all.into_iter().map(|n| n.1).collect();
        }
        near.truncate(5);
        let hint = if self.lib.dir.find(Kind::Ydr, h).is_some() {
            "Its file is here but nothing describes it. Call register_models first.".to_string()
        } else if near.is_empty() {
            "Use search_models to find one.".to_string()
        } else {
            format!("Did you mean {}?", near.join(", "))
        };
        Err(format!("There's no model called {name}. {hint}"))
    }

    fn mine(&self, h: u32) -> bool {
        self.lib.layers.iter().any(|l| l.models.contains(&h))
    }

    /// Does this model carry collision? None when its file can't be read.
    fn solid(&mut self, h: u32) -> Option<bool> {
        if let Some(s) = self.solid.get(&h) {
            return Some(*s);
        }
        let s = self.lib.model(h).ok()?.2.solid;
        self.solid.insert(h, s);
        Some(s)
    }

    fn search(&self, a: &Value) -> Res<Value> {
        let words: Vec<String> = a["text"].as_str().unwrap_or("").to_ascii_lowercase().split_whitespace().map(str::to_string).collect();
        let interiors = a["interiors"].as_bool().unwrap_or(false);
        let mine = a["mine"].as_bool().unwrap_or(false);
        let (least, most) = (point(a, "min_size")?.unwrap_or([0.0; 3]), point(a, "max_size")?.unwrap_or([f32::MAX; 3]));
        if words.is_empty() && !interiors && !mine {
            return Err("Say what to look for in 'text', such as \"wall concrete\"".into());
        }
        let size = |b: [[f32; 3]; 2]| -> [f32; 3] { sub(b[1], b[0]) };
        let mut found: Vec<(String, u32)> = self.lib.archetypes.values()
            .filter(|t| t.mlo_entities.is_empty() != interiors && (!mine || self.mine(t.name)))
            .filter(|t| { let s = size(t.bounds); (0..3).all(|i| s[i] >= least[i] && s[i] <= most[i]) })
            .map(|t| (self.lib.dir.label(t.name), t.name))
            .filter(|n| words.iter().all(|w| n.0.contains(w.as_str())))
            .collect();
        found.sort_by_key(|n| (!words.first().is_some_and(|w| n.0.starts_with(w.as_str())), n.0.len(), n.0.clone()));
        let n = limit(a, 40, 200);
        let models: Vec<Value> = found.iter().take(n).map(|(name, h)| {
            let t = &self.lib.archetypes[h];
            let mut v = json!({ "name": name, "size": rounded(&size(t.bounds)) });
            if interiors {
                v["objects"] = json!(t.mlo_entities.len());
                v["rooms"] = json!(t.rooms);
            }
            v
        }).collect();
        Ok(json!({ "found": found.len(), "shown": models.len(), "models": models }))
    }

    fn model_info(&mut self, a: &Value) -> Res<Value> {
        let name = str_of(a, "name")?;
        let h = self.known(name)?;
        let t = self.lib.archetypes[&h].clone();
        let mut v = json!({
            "name": self.lib.dir.label(h), "min": rounded(&t.bounds[0]), "max": rounded(&t.bounds[1]), "size": rounded(&sub(t.bounds[1], t.bounds[0])),
            "draw_distance": round(t.lod_dist), "textures_in": self.lib.dir.label(t.texture_dictionary), "from": if self.mine(h) { "resource" } else { "game" },
            "note": "min and max are measured from the model's origin, which is the point that goes at 'position'.",
        });
        if !t.mlo_entities.is_empty() {
            v["interior"] = json!({ "objects": t.mlo_entities.len(), "rooms": t.rooms });
            return Ok(v);
        }
        match self.lib.model(h) {
            Ok((_, _, d)) => {
                self.solid.insert(h, d.solid);
                v["collision"] = json!(d.solid);
                v["triangles"] = json!(d.lods.iter().find(|l| !l.is_empty()).map_or(0, |l| l.iter().map(|m| m.indices.len() / 3).sum()));
                let mut t: Vec<String> = d.shaders.iter().filter_map(|s| s.diffuse.as_ref()).map(|t| t.to_ascii_lowercase()).collect();
                t.sort();
                t.dedup();
                v["textures"] = json!(t);
            }
            Err(e) => v["problem"] = json!(e),
        }
        Ok(v)
    }

    /// Decode the textures a model shows.
    fn pictures(&self, h: u32, r: &Resource, d: &mapsmith_core::drawable::Drawable) -> HashMap<u32, glb::Picture> {
        let mut need: HashSet<u32> = d.shaders.iter().filter_map(|s| s.diffuse.as_ref().or(s.layers.as_ref().and_then(|l| l[0].as_ref()))).map(|n| name_hash(n)).collect();
        let mut out = HashMap::new();
        let mut take = |list: &[texture::Texture], r: &Resource, need: &mut HashSet<u32>| {
            for t in list {
                if need.contains(&t.hash()) {
                    if let Ok(p) = t.decode(r, 2048) {
                        out.insert(t.hash(), p);
                        need.remove(&t.hash());
                    }
                }
            }
        };
        take(&d.textures, r, &mut need);
        let read = |a: &Asset| self.lib.dir.load(a).and_then(|b| Resource::parse(&b)).and_then(|r| Ok((texture::read_ytd(&r)?, r)));
        for t in self.lib.texture_chain(h).into_iter().chain(need.iter().filter_map(|t| self.lib.loose_textures.get(t)).copied()).collect::<Vec<_>>() {
            if need.is_empty() {
                break;
            }
            if let Some(Ok((l, r))) = self.lib.dir.find(Kind::Ytd, t).map(read) {
                take(&l, &r, &mut need);
            }
        }
        // Whatever is left could be anywhere. The first search of a game takes a while.
        let begun = Instant::now();
        for t in need.clone() {
            let found = loop {
                match self.lib.stray(t) {
                    Err(()) if begun.elapsed().as_secs() < 40 => std::thread::sleep(Duration::from_millis(50)),
                    r => break r.ok().flatten(),
                }
            };
            if let Some(Ok((l, r))) = found.and_then(|t| self.lib.dir.find(Kind::Ytd, t)).map(read) {
                take(&l, &r, &mut need);
            }
        }
        out
    }

    fn export_model(&mut self, a: &Value) -> Res<Value> {
        let name = str_of(a, "name")?;
        let h = self.known(name)?;
        let name = self.lib.dir.label(h);
        let (asset, r, d) = self.lib.model(h)?;
        let pictures = self.pictures(h, &r, &d);
        let to = self.folder()?.join("source").join(&name);
        let mut files = vec![(to.join(format!("{name}.glb")), glb::write(&name, &d, &pictures)?)];
        // The game's own files too, for Sollumz, which keeps materials and collision.
        let mut raw = vec![(asset.clone(), match asset.kind { Kind::Ydd => "ydd", Kind::Yft => "yft", _ => "ydr" })];
        raw.extend(self.lib.archetypes.get(&h).and_then(|t| self.lib.dir.find(Kind::Ytd, t.texture_dictionary)).map(|t| (t.clone(), "ytd")));
        for (f, ending) in raw {
            files.push((to.join(format!("{}.{ending}", self.lib.dir.label(f.name))), self.lib.dir.load(&f).map_err(|e| e.to_string())?));
        }
        let paths: Vec<PathBuf> = files.iter().map(|f| f.0.clone()).collect();
        self.save(format!("Export {name}"), files)?;
        Ok(json!({
            "saved": paths, "textures": pictures.len(), "collision": d.solid,
            "next": "Open the .glb in Blender, or import the game files with the Sollumz add-on. Files in 'source' aren't loaded by the server. Export finished models as .ydr into 'stream', then call register_models.",
        }))
    }

    /// Describe loose models that nothing describes, so the game and maps can use them.
    fn register_models(&mut self, a: &Value) -> Res<Value> {
        const FILE: &str = "mapsmith_props";
        let stream = self.folder()?.join("stream");
        let far = number(a, "draw_distance")?;
        let only: HashSet<u32> = list(a, "models")?.iter().filter_map(|v| v.as_str()).map(hash).collect();
        // Everything this file described before gets described again, from the models as they are now.
        let file = self.place(Kind::Ytyp, FILE, "ytyp")?;
        let old: HashMap<u32, f32> = fs::read(&file).ok().and_then(|b| Resource::parse(&b).ok()).and_then(|r| read_ytyp(&r).ok()).into_iter().flatten().map(|t| (t.name, t.lod_dist)).collect();
        let (mut types, mut names, mut bad) = (vec![], vec![], vec![]);
        for a in self.lib.dir.all(Kind::Ydr).iter().filter(|a| self.lib.dir.loose_path(a).is_some_and(|p| p.starts_with(&stream))) {
            let was = old.get(&a.name);
            if was.is_none() && (self.lib.archetypes.contains_key(&a.name) || (!only.is_empty() && !only.contains(&a.name))) {
                continue;
            }
            let name = self.lib.dir.label(a.name);
            let d = match self.lib.dir.load(a).and_then(|b| Resource::parse(&b)).and_then(|r| mapsmith_core::drawable::read_ydr(&r)) {
                Ok(d) => d,
                Err(e) => {
                    bad.push(format!("{name}: {e}"));
                    continue;
                }
            };
            let own_textures = [format!("{name}_txd"), name.clone()].iter().map(|n| name_hash(n)).find(|t| self.lib.dir.find(Kind::Ytd, *t).is_some());
            let lod = far.filter(|_| was.is_none() || only.contains(&a.name)).or(was.copied()).unwrap_or((d.radius * 15.0).clamp(40.0, 500.0));
            types.push(ModelType { name: a.name, texture_dictionary: own_textures.unwrap_or(0), solid: d.solid, lod_dist: lod, bounds: d.bounds, center: d.center, radius: d.radius });
            names.push(json!({ "name": name, "size": rounded(&sub(d.bounds[1], d.bounds[0])), "collision": d.solid, "new": was.is_none() }));
        }
        if types.is_empty() {
            let why = if bad.is_empty() { "Every .ydr in the stream folder is already described, or there are none.".into() } else { bad.join("; ") };
            return Err(why);
        }
        let b = mlo::blank(FILE, &types, None).and_then(|r| r.to_bytes()).map_err(|e| e.to_string())?;
        let back = Resource::parse(&b).and_then(|r| read_ytyp(&r)).map_err(|e| e.to_string())?;
        if back.len() != types.len() {
            return Err("The type file didn't read back the same, so it wasn't kept".into());
        }
        let mut files = vec![(file, b)];
        files.extend(self.manifest(true)?);
        self.save(format!("Describe {} models", names.len()), files)?;
        Ok(json!({ "models": names, "problems": bad }))
    }

    // ---- maps

    fn map(&mut self, h: u32) -> Res<Arc<Ymap>> {
        if let Some(m) = self.maps.get(&h) {
            return Ok(m.clone());
        }
        let a = self.lib.dir.find(Kind::Ymap, h).ok_or("no such map")?;
        let m = Arc::new(self.lib.dir.load(a).and_then(|b| Resource::parse(&b)).and_then(|r| read_ymap(&r)).map_err(|e| e.to_string())?);
        self.maps.insert(h, m.clone());
        Ok(m)
    }

    fn describe(&self, i: usize, e: &Entity) -> Value {
        let mut v = json!({ "index": i, "model": self.lib.dir.label(e.archetype), "position": rounded(&e.position), "rotation": rounded(&to_degrees(e.rotation)) });
        if (e.scale_xy, e.scale_z) != (1.0, 1.0) {
            v["scale"] = rounded(&[e.scale_xy, e.scale_z]);
        }
        if e.is_mlo {
            v["interior"] = json!(true);
        }
        if !matches!(e.lod_level, 0 | 5) {
            v["distant_version"] = json!(true);
        }
        v
    }

    fn find_near(&mut self, a: &Value) -> Res<Value> {
        let at = point(a, "position")?.ok_or("'position' is needed")?;
        let r = number(a, "radius")?.unwrap_or(20.0).clamp(0.1, 500.0);
        let words = a["text"].as_str().unwrap_or("").to_ascii_lowercase();
        let distant = a["distant_versions"].as_bool().unwrap_or(false);
        let maps: Vec<u32> = self.lib.maps.values().filter(|m| (0..3).all(|i| at[i] + r >= m.extents[0][i] && at[i] - r <= m.extents[1][i])).map(|m| m.name).collect();
        self.preload(&maps);
        let mut found = vec![];
        for m in maps {
            let Ok(y) = self.map(m) else { continue };
            for (i, e) in y.entities.iter().enumerate() {
                // A big thing's origin can be far from the part of it that's here.
                let d = dot(sub(e.position, at), sub(e.position, at)).sqrt();
                if d <= r && (distant || matches!(e.lod_level, 0 | 5)) && self.lib.dir.label(e.archetype).contains(&words) {
                    found.push((d, m, i, e.clone()));
                }
            }
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        let n = limit(a, 40, 300);
        let objects: Vec<Value> = found.iter().take(n).map(|(d, m, i, e)| {
            let mut v = self.describe(*i, e);
            v["map"] = json!(self.lib.dir.label(*m));
            v["distance"] = json!(round(*d));
            v
        }).collect();
        Ok(json!({ "found": found.len(), "shown": objects.len(), "objects": objects }))
    }

    /// Read many maps at once.
    fn preload(&mut self, maps: &[u32]) {
        let todo: Vec<u32> = maps.iter().copied().filter(|m| !self.maps.contains_key(m)).collect();
        let (next, out) = (AtomicUsize::new(0), Mutex::new(vec![]));
        let lib = &self.lib;
        std::thread::scope(|s| {
            for _ in 0..crate::stream::threads().min(todo.len()) {
                s.spawn(|| {
                    while let Some(m) = todo.get(next.fetch_add(1, Relaxed)) {
                        let y = lib.dir.find(Kind::Ymap, *m).and_then(|a| lib.dir.load(a).and_then(|b| Resource::parse(&b)).and_then(|r| read_ymap(&r)).ok());
                        if let Some(y) = y {
                            out.lock().unwrap().push((*m, Arc::new(y)));
                        }
                    }
                });
            }
        });
        self.maps.extend(out.into_inner().unwrap());
    }

    fn list_maps(&self, a: &Value) -> Res<Value> {
        let words = a["text"].as_str().unwrap_or("").to_ascii_lowercase();
        let mine = a["mine"].as_bool().unwrap_or(false);
        let mut found: Vec<(String, u32)> = self.lib.maps.keys().filter(|m| !mine || self.own_map(**m)).map(|m| (self.lib.dir.label(*m), *m)).filter(|m| m.0.contains(&words)).collect();
        found.sort();
        let maps: Vec<Value> = found.iter().take(limit(a, 60, 500)).map(|(n, h)| {
            let e = self.lib.maps[h].extents;
            json!({ "name": n, "center": rounded(&middle(&e)), "mine": self.own_map(*h) })
        }).collect();
        Ok(json!({ "found": found.len(), "shown": maps.len(), "maps": maps }))
    }

    fn own_map(&self, h: u32) -> bool {
        let path = self.lib.dir.find(Kind::Ymap, h).and_then(|a| self.lib.dir.loose_path(a));
        path.zip(self.resource.as_deref()).is_some_and(|(p, r)| p.starts_with(r))
    }

    fn read_map(&mut self, a: &Value) -> Res<Value> {
        let name = str_of(a, "map")?;
        let m = self.map(hash(name)).map_err(|e| format!("{name}: {e}"))?;
        let (from, n) = (a["from"].as_u64().unwrap_or(0) as usize, limit(a, 100, 500));
        let objects: Vec<Value> = m.entities.iter().enumerate().skip(from).take(n).map(|(i, e)| self.describe(i, e)).collect();
        Ok(json!({ "map": name, "mine": self.own_map(hash(name)), "count": m.entities.len(), "from": from, "objects": objects }))
    }

    /// Fill in an entity from what was asked for.
    fn apply(&self, e: &mut Entity, o: &Value) -> Res<()> {
        let known = ["model", "position", "rotation", "scale", "draw_distance", "index", "room", "portal"];
        if let Some(k) = o.as_object().into_iter().flatten().map(|f| f.0).find(|k| !known.contains(&k.as_str())) {
            return Err(format!("Objects don't have '{k}'. They have {}.", known.join(", ")));
        }
        if !o["model"].is_null() {
            let h = self.known(str_of(o, "model")?)?;
            e.archetype = h;
            e.is_mlo = self.lib.archetypes.get(&h).is_some_and(|t| !t.mlo_entities.is_empty() || !t.rooms.is_empty());
        }
        if let Some(p) = point(o, "position")? {
            e.position = p;
        }
        if let Some(r) = point(o, "rotation")? {
            e.rotation = from_degrees(r);
        }
        match &o["scale"] {
            Value::Null => {}
            v => {
                let s: Vec<f32> = if let Some(f) = v.as_f64() { vec![f as f32; 2] } else { v.as_array().into_iter().flatten().filter_map(|x| x.as_f64()).map(|f| f as f32).collect() };
                let [xy, z] = s[..] else { return Err("'scale' should be one number, or two: across and up".into()) };
                if !(xy > 0.0 && z > 0.0 && xy.max(z) < 1000.0) {
                    return Err("'scale' should be more than 0".into());
                }
                (e.scale_xy, e.scale_z) = (xy, z);
            }
        }
        if let Some(d) = number(o, "draw_distance")? {
            e.lod_dist = d;
        }
        Ok(())
    }

    fn new_entity(&self, o: &Value) -> Res<Entity> {
        let h = self.known(str_of(o, "model")?)?;
        let at = point(o, "position")?.ok_or("Every new object needs a 'position'")?;
        let far = self.lib.archetypes[&h].lod_dist.clamp(30.0, 3000.0);
        let mut e = Entity::new(h, at, far);
        self.apply(&mut e, o)?;
        Ok(e)
    }

    /// Indexes to remove, highest first so the rest stay right.
    fn removals(a: &Value, count: usize) -> Res<Vec<usize>> {
        let mut v = vec![];
        for i in list(a, "remove")? {
            let i = i.as_u64().ok_or("'remove' should be a list of index numbers")? as usize;
            if i >= count {
                return Err(format!("There's no object {i}. The last is {}.", count as i64 - 1));
            }
            v.push(i);
        }
        v.sort();
        v.dedup();
        v.reverse();
        Ok(v)
    }

    fn index(o: &Value, count: usize) -> Res<usize> {
        let i = o["index"].as_u64().ok_or("Each change needs the 'index' of the object")? as usize;
        if i < count { Ok(i) } else { Err(format!("There's no object {i}. The last is {}.", count as i64 - 1)) }
    }

    fn edit_map(&mut self, a: &Value) -> Res<Value> {
        let name = file_name(str_of(a, "map")?)?;
        let h = name_hash(&name);
        self.folder()?;
        let source = match self.lib.dir.find(Kind::Ymap, h) {
            Some(f) => self.lib.dir.load(f).and_then(|b| Resource::parse(&b)).map_err(|e| format!("{name}: {e}"))?,
            None => mapedit::blank(&name).map_err(|e| e.to_string())?,
        };
        let new = self.lib.dir.find(Kind::Ymap, h).is_none();
        let old = read_ymap(&source).map_err(|e| e.to_string())?;
        let mut now = old.entities.clone();
        let mut other: Option<(u32, Resource, Vec<Entity>)> = None;
        for o in list(a, "change")? {
            let i = Self::index(o, old.entities.len())?;
            self.apply(&mut now[i], o)?;
        }
        let gone = Self::removals(a, old.entities.len())?;
        if !gone.is_empty() && self.lib.maps.values().any(|m| m.parent == h) {
            return Err("Other maps point at the objects in this map by number, so removing one would mix them up. Move it out of sight with 'change' instead.".into());
        }
        for i in &gone {
            if now[*i].num_children > 0 {
                return Err(format!("Object {i} is the distant version of other objects. Remove those instead."));
            }
            // Its distant version waits for all of its children, so has to expect one fewer.
            if let Ok(p) = usize::try_from(now[*i].parent_index) {
                if now[*i].flags & LOD_IN_PARENT_MAP == 0 && now.get(p).is_some_and(|x| x.lod_level > now[*i].lod_level) {
                    now[p].num_children = now[p].num_children.saturating_sub(1);
                } else if old.parent != 0 {
                    if other.is_none() {
                        let f = self.lib.dir.find(Kind::Ymap, old.parent).ok_or("The map with its distant version is missing")?;
                        let r = self.lib.dir.load(f).and_then(|b| Resource::parse(&b)).map_err(|e| e.to_string())?;
                        let l = read_ymap(&r).map_err(|e| e.to_string())?.entities;
                        other = Some((old.parent, r, l));
                    }
                    if let Some(x) = other.as_mut().and_then(|o| o.2.get_mut(p)) {
                        x.num_children = x.num_children.saturating_sub(1);
                    }
                }
            }
        }
        for i in &gone {
            // Numbers after the gap move down one, for anything here that points at them.
            for k in 0..now.len() {
                let p = now[k].parent_index;
                if p > *i as i32 && now[k].flags & LOD_IN_PARENT_MAP == 0 && now.get(p as usize).is_some_and(|x| x.lod_level > now[k].lod_level) {
                    now[k].parent_index -= 1;
                }
            }
            now.remove(*i);
        }
        let first = now.len();
        for o in list(a, "add")? {
            now.push(self.new_entity(o)?);
        }
        let added: Vec<usize> = (first..now.len()).collect();
        if added.is_empty() && gone.is_empty() && list(a, "change")?.is_empty() {
            return Err("Nothing to do. Give 'add', 'change' or 'remove'.".into());
        }
        let mut files = vec![(self.place(Kind::Ymap, &name, "ymap")?, self.map_bytes(&source, &now)?)];
        if let Some((m, r, l)) = other {
            let n = self.lib.dir.label(m);
            files.push((self.place(Kind::Ymap, &n, "ymap")?, self.map_bytes(&r, &l)?));
        }
        files.extend(self.manifest(false)?);
        let path = files[0].0.clone();
        self.save(format!("Edit map {name}: {} added, {} changed, {} removed", added.len(), list(a, "change")?.len(), gone.len()), files)?;
        let mut v = json!({ "map": name, "file": path, "new_map": new, "count": now.len(), "added_indexes": added });
        if !gone.is_empty() {
            v["note"] = json!("Objects after a removed one have moved down, so read the map again before using indexes.");
        }
        Ok(v)
    }

    fn map_bytes(&self, source: &Resource, list: &[Entity]) -> Res<Vec<u8>> {
        let radius = |h: u32| self.lib.archetypes.get(&h).map(|t| t.radius).filter(|r| *r > 0.0).unwrap_or(10.0);
        let mut r = mapedit::write(source, list, radius).map_err(|e| e.to_string())?;
        for e in list.iter().filter(|e| e.is_mlo) {
            if let Some(n) = self.exits(e.archetype) {
                mapedit::set_exits(&mut r, e.archetype, n).map_err(|e| e.to_string())?;
            }
        }
        let b = r.to_bytes().map_err(|e| e.to_string())?;
        mapedit::verify(&b, list).map_err(|e| e.to_string())?;
        Ok(b)
    }

    /// How many portals of one of our own interiors lead outside.
    fn exits(&self, h: u32) -> Option<u32> {
        let r = self.resource.as_deref()?;
        self.lib.dir.all(Kind::Ytyp).iter().filter(|a| self.lib.dir.loose_path(a).is_some_and(|p| p.starts_with(r))).find_map(|a| {
            let m = self.lib.dir.load(a).and_then(|b| Resource::parse(&b)).and_then(|r| mlo::read_mlos(&r)).ok()?.into_iter().find(|m| m.name == h)?;
            Some(exits(&m))
        })
    }

    // ---- interiors

    /// The file an interior is defined in, and its definition.
    fn mlo(&mut self, name: &str) -> Res<(Asset, Resource, Mlo)> {
        let h = hash(name);
        if self.homes.is_none() {
            let files = self.lib.dir.all(Kind::Ytyp);
            let (next, out) = (AtomicUsize::new(0), Mutex::new(vec![]));
            let lib = &self.lib;
            std::thread::scope(|s| {
                for _ in 0..crate::stream::threads() {
                    s.spawn(|| {
                        while let Some(a) = files.get(next.fetch_add(1, Relaxed)) {
                            let found = lib.dir.load(a).and_then(|b| Resource::parse(&b)).and_then(|r| mlo::read_mlos(&r)).unwrap_or_default();
                            out.lock().unwrap().extend(found.iter().map(|m| (a.order, m.name, a.name)));
                        }
                    });
                }
            });
            let mut v = out.into_inner().unwrap();
            v.sort();
            self.homes = Some(v.into_iter().map(|(_, m, f)| (m, f)).collect());
        }
        let f = *self.homes.as_ref().unwrap().get(&h).ok_or_else(|| format!("There's no interior called {name}. Use search_models with interiors: true to find one."))?;
        let a = self.lib.dir.find(Kind::Ytyp, f).ok_or("its file has gone")?.clone();
        let r = self.lib.dir.load(&a).and_then(|b| Resource::parse(&b)).map_err(|e| e.to_string())?;
        let m = mlo::read_mlos(&r).map_err(|e| e.to_string())?.into_iter().find(|m| m.name == h).ok_or("its file has changed")?;
        Ok((a, r, m))
    }

    fn read_mlo(&mut self, a: &Value) -> Res<Value> {
        let name = str_of(a, "name")?;
        let (f, _, m) = self.mlo(name)?;
        let (from, n) = (a["from"].as_u64().unwrap_or(0) as usize, limit(a, 150, 500));
        let label = |h: u32| if h == 0 { Value::Null } else { json!(self.lib.dir.label(h)) };
        let rooms: Vec<Value> = m.rooms.iter().enumerate().map(|(i, r)| {
            let mut v = json!({ "index": i, "name": r.name, "min": rounded(&r.bounds[0]), "max": rounded(&r.bounds[1]), "flags": r.flags, "objects": r.objects.len() });
            if r.timecycle != 0 {
                v["timecycle"] = label(r.timecycle);
            }
            v
        }).collect();
        let portals: Vec<Value> = m.portals.iter().enumerate().map(|(i, p)| json!({ "index": i, "from": p.from, "to": p.to, "corners": p.corners.iter().map(|c| rounded(c)).collect::<Vec<_>>(), "flags": p.flags, "objects": p.objects })).collect();
        let objects: Vec<Value> = m.entities.iter().enumerate().skip(from).take(n).map(|(i, e)| {
            let mut v = self.describe(i, e);
            if let Some(r) = m.rooms.iter().find(|r| r.objects.contains(&(i as u32))) {
                v["room"] = json!(r.name);
            }
            if let Some(p) = m.portals.iter().position(|p| p.objects.contains(&(i as u32))) {
                v["portal"] = json!(p);
            }
            v
        }).collect();
        let placed: Vec<Value> = self.placements(m.name).into_iter().map(|(map, i, e)| json!({ "map": self.lib.dir.label(map), "index": i, "position": rounded(&e.position), "rotation": rounded(&to_degrees(e.rotation)) })).collect();
        Ok(json!({
            "name": name, "file": format!("{}.ytyp", self.lib.dir.label(f.name)), "min": rounded(&m.bounds[0]), "max": rounded(&m.bounds[1]), "placed": placed,
            "rooms": rooms, "portals": portals, "count": m.entities.len(), "from": from, "objects": objects, "entity_sets": m.sets.iter().map(|s| json!({ "name": self.lib.dir.label(s.name), "objects": s.entities.len() })).collect::<Vec<_>>(),
            "note": "Positions are relative to the interior's own origin, wherever it's placed.",
        }))
    }

    /// Where the resource's own maps, and any others already read, put an interior.
    fn placements(&mut self, h: u32) -> Vec<(u32, usize, Entity)> {
        let own: Vec<u32> = self.lib.maps.keys().copied().filter(|m| self.own_map(*m)).collect();
        self.preload(&own);
        let mut v: Vec<(u32, usize, Entity)> = self.maps.iter().flat_map(|(n, m)| m.entities.iter().enumerate().filter(|(_, e)| e.is_mlo && e.archetype == h).map(|(i, e)| (*n, i, e.clone()))).collect();
        v.sort_by_key(|p| (p.0, p.1));
        v
    }

    /// Rooms as asked for, with the outside always first.
    fn rooms(a: &Value, old: &[Room]) -> Res<Vec<Room>> {
        let mut out: Vec<Room> = vec![];
        for r in list(a, "rooms")? {
            let name = str_of(r, "name")?;
            if name.len() > 60 || !name.is_ascii() {
                return Err(format!("'{name}' won't work as a room name"));
            }
            if out.iter().any(|o| o.name.eq_ignore_ascii_case(name)) {
                return Err(format!("Two rooms are called {name}"));
            }
            let mut room = old.iter().find(|o| o.name.eq_ignore_ascii_case(name)).cloned().unwrap_or_else(|| Room::new(name, [[0.0; 3]; 2]));
            room.objects.clear();
            let (lo, hi) = (point(r, "min")?.unwrap_or(room.bounds[0]), point(r, "max")?.unwrap_or(room.bounds[1]));
            if !name.eq_ignore_ascii_case("limbo") && !(0..3).all(|i| lo[i] < hi[i]) {
                return Err(format!("Room {name} needs 'min' and 'max' corners, with every part of min less than max"));
            }
            room.bounds = [lo, hi];
            if let Some(f) = r["flags"].as_u64() {
                room.flags = u32::try_from(f).map_err(|_| "'flags' is too big")?;
            }
            if let Some(t) = r["timecycle"].as_str() {
                room.timecycle = if t.is_empty() { 0 } else { hash(t) };
            }
            out.push(room);
        }
        match out.iter().position(|r| r.name.eq_ignore_ascii_case("limbo")) {
            Some(i) => out[..=i].rotate_right(1),
            None => out.insert(0, old.first().filter(|r| r.name.eq_ignore_ascii_case("limbo")).map_or_else(|| Room::new("limbo", [[0.0; 3]; 2]), |r| Room { objects: vec![], ..r.clone() })),
        }
        Ok(out)
    }

    fn room(rooms: &[Room], v: &Value) -> Res<usize> {
        let i = match v {
            Value::String(s) if s.eq_ignore_ascii_case("outside") => Some(0),
            Value::String(s) => rooms.iter().position(|r| r.name.eq_ignore_ascii_case(s.trim())),
            v => v.as_u64().map(|i| i as usize).filter(|i| *i < rooms.len()),
        };
        i.ok_or_else(|| format!("There's no room {v}. The rooms are {}.", rooms.iter().map(|r| r.name.as_str()).collect::<Vec<_>>().join(", ")))
    }

    fn portals(a: &Value, rooms: &[Room], notes: &mut Vec<String>) -> Res<Vec<Portal>> {
        let mut out = vec![];
        for (i, p) in list(a, "portals")?.iter().enumerate() {
            let (mut from, mut to) = (Self::room(rooms, &p["from"])?, Self::room(rooms, &p["to"])?);
            if from == to {
                return Err(format!("Portal {i} leads from a room to itself"));
            }
            let mut corners = if !p["corners"].is_null() {
                let c = list(p, "corners")?.iter().map(|c| vector(c, "Each corner")).collect::<Res<Vec<_>>>()?;
                if c.len() != 4 {
                    return Err(format!("Portal {i} needs four corners, going round the opening"));
                }
                c
            } else {
                let at = point(p, "position")?.ok_or(format!("Portal {i} needs either 'corners', or 'position' with 'width', 'height' and 'heading'"))?;
                let size = |k: &str| number(p, k)?.filter(|n| *n > 0.0).ok_or(format!("Portal {i} needs a '{k}'"));
                opening(at, size("width")?, size("height")?, number(p, "heading")?.unwrap_or(0.0))
            };
            let n = facing(&corners);
            if dot(n, n).sqrt() < 0.01 {
                return Err(format!("Portal {i} is flat: its corners don't go round an opening"));
            }
            // Ways out are always from inside to outside, facing out.
            if from == 0 {
                (from, to) = (to, from);
            }
            if to == 0 {
                let b = rooms[from].bounds;
                if dot(n, sub(middle(&corners), middle(&b))) < 0.0 {
                    corners.reverse();
                    notes.push(format!("Portal {i} now faces out of {}, which the game needs.", rooms[from].name));
                }
            }
            let flag = |k: &str| p[k].as_u64().and_then(|f| u32::try_from(f).ok()).unwrap_or(0);
            out.push(Portal { from: from as u32, to: to as u32, flags: flag("flags"), mirror_priority: flag("mirror_priority"), opacity: flag("opacity"), audio_occlusion: flag("audio_occlusion"), corners, objects: vec![] });
        }
        Ok(out)
    }

    /// The room an object stands in: the smallest that holds it, or the outside.
    fn guess(rooms: &[Room], at: [f32; 3]) -> usize {
        let size = |r: &Room| (0..3).map(|i| r.bounds[1][i] - r.bounds[0][i]).product::<f32>();
        (1..rooms.len()).filter(|i| (0..3).all(|k| at[k] >= rooms[*i].bounds[0][k] - 0.2 && at[k] <= rooms[*i].bounds[1][k] + 0.2)).min_by(|a, b| size(&rooms[*a]).total_cmp(&size(&rooms[*b]))).unwrap_or(0)
    }

    fn object(&self, o: &Value, rooms: &[Room], portals: &[Portal]) -> Res<Object> {
        let entity = self.new_entity(o)?;
        if entity.is_mlo {
            return Err("An interior can't hold another interior".into());
        }
        let portal = match &o["portal"] {
            Value::Null => None,
            v => Some(v.as_u64().map(|i| i as usize).filter(|i| *i < portals.len()).ok_or("'portal' should be the number of a portal")?),
        };
        // A door belongs to its portal rather than to a room.
        let room = if o["room"].is_null() { portal.is_none().then(|| Self::guess(rooms, entity.position)) } else { Some(Self::room(rooms, &o["room"])?) };
        Ok(Object { entity, rooms: room.into_iter().collect(), portals: portal.into_iter().collect() })
    }

    fn make_mlo(&mut self, a: &Value) -> Res<Value> {
        let name = file_name(str_of(a, "name")?)?;
        self.folder()?;
        if self.lib.archetypes.contains_key(&name_hash(&name)) {
            return Err(format!("There's already something called {name}. Use edit_mlo to change it, or choose another name."));
        }
        let at = point(a, "position")?.ok_or("'position' is needed: where in the world the interior's origin goes")?;
        let turn = point(a, "rotation")?.unwrap_or([0.0; 3]);
        let mut notes = vec![];
        let source = mlo::blank(&format!("{name}_types"), &[], Some(&name)).map_err(|e| e.to_string())?;
        let mut m = mlo::read_mlos(&source).map_err(|e| e.to_string())?.remove(0);
        let mut objects = vec![];
        if !a["copy_of"].is_null() {
            let (_, _, old) = self.mlo(str_of(a, "copy_of")?)?;
            objects = split(&old);
            // Their extra settings live in the old file.
            objects.iter_mut().for_each(|o| o.entity.addr = 0);
            if !old.sets.is_empty() {
                notes.push(format!("{} optional sets of objects weren't copied.", old.sets.len()));
            }
            (m.rooms, m.portals, m.bounds) = (old.rooms, old.portals, old.bounds);
        }
        if !a["rooms"].is_null() || m.rooms.is_empty() {
            if !objects.is_empty() {
                return Err("With copy_of the rooms come from the original. Change them afterwards with edit_mlo.".into());
            }
            m.rooms = Self::rooms(a, &[])?;
        }
        if !a["portals"].is_null() {
            if !objects.is_empty() {
                return Err("With copy_of the portals come from the original. Change them afterwards with edit_mlo.".into());
            }
            m.portals = Self::portals(a, &m.rooms, &mut notes)?;
        }
        for o in list(a, "objects")? {
            objects.push(self.object(o, &m.rooms, &m.portals)?);
        }
        if m.rooms.len() < 2 {
            return Err("An interior needs at least one room besides the outside. Give 'rooms'.".into());
        }
        m.lod_dist = number(a, "draw_distance")?.unwrap_or(200.0).clamp(20.0, 2000.0);
        self.join(&mut m, objects);
        let types = self.mlo_bytes(&source, &m)?;

        let map = file_name(a["map"].as_str().unwrap_or(&format!("{name}_map")))?;
        let (source, mut list_) = match self.lib.dir.find(Kind::Ymap, name_hash(&map)) {
            Some(f) => {
                let r = self.lib.dir.load(f).and_then(|b| Resource::parse(&b)).map_err(|e| e.to_string())?;
                let l = read_ymap(&r).map_err(|e| e.to_string())?.entities;
                (r, l)
            }
            None => (mapedit::blank(&map).map_err(|e| e.to_string())?, vec![]),
        };
        let far = m.lod_dist + radius(&m);
        list_.push(Entity { rotation: from_degrees(turn), is_mlo: true, ..Entity::new(m.name, at, far) });
        let reach = |h: u32| if h == m.name { radius(&m) } else { self.lib.archetypes.get(&h).map_or(10.0, |t| t.radius) };
        let mut r = mapedit::write(&source, &list_, reach).map_err(|e| e.to_string())?;
        mapedit::set_exits(&mut r, m.name, exits(&m)).map_err(|e| e.to_string())?;
        let b = r.to_bytes().map_err(|e| e.to_string())?;
        mapedit::verify(&b, &list_).map_err(|e| e.to_string())?;

        let mut files = vec![(self.place(Kind::Ytyp, &format!("{name}_types"), "ytyp")?, types), (self.place(Kind::Ymap, &map, "ymap")?, b)];
        files.extend(self.manifest(true)?);
        let paths: Vec<PathBuf> = files.iter().map(|f| f.0.clone()).collect();
        self.save(format!("Make interior {name}"), files)?;
        notes.extend(self.check(&m, &name));
        Ok(json!({ "name": name, "files": paths, "rooms": m.rooms.iter().map(|r| json!({ "name": r.name, "objects": r.objects.len() })).collect::<Vec<_>>(), "portals": m.portals.len(), "objects": m.entities.len(), "check": notes }))
    }

    fn edit_mlo(&mut self, a: &Value) -> Res<Value> {
        let name = str_of(a, "name")?.to_ascii_lowercase();
        self.folder()?;
        let (file, source, mut m) = self.mlo(&name)?;
        let mut objects = split(&m);
        let (count, mut notes) = (objects.len(), vec![]);
        if !a["rooms"].is_null() {
            if !m.sets.is_empty() {
                return Err("This interior has optional sets of objects tied to its rooms by number, so its rooms can't be changed here.".into());
            }
            let rooms = Self::rooms(a, &m.rooms)?;
            let to: Vec<Option<usize>> = m.rooms.iter().map(|o| rooms.iter().position(|r| r.name.eq_ignore_ascii_case(&o.name))).collect();
            // Portals and objects follow their rooms by name.
            for p in m.portals.iter_mut() {
                let (Some(f), Some(t)) = (to[p.from as usize], to[p.to as usize]) else {
                    if a["portals"].is_null() {
                        return Err("A portal leads to a room you're taking out. Give the new 'portals' as well.".into());
                    }
                    continue;
                };
                (p.from, p.to) = (f as u32, t as u32);
            }
            for o in &mut objects {
                let was = !o.rooms.is_empty();
                o.rooms = o.rooms.iter().filter_map(|r| to[*r]).collect();
                if was && o.rooms.is_empty() {
                    o.rooms = vec![Self::guess(&rooms, o.entity.position)];
                }
            }
            m.rooms = rooms;
        }
        if !a["portals"].is_null() {
            let n = m.portals.len();
            m.portals = Self::portals(a, &m.rooms, &mut notes)?;
            if objects.iter().any(|o| o.portals.iter().any(|p| *p >= m.portals.len())) {
                notes.push("Some doors belonged to portals that are gone. Check their 'portal'.".into());
            } else if n != m.portals.len() && objects.iter().any(|o| !o.portals.is_empty()) {
                notes.push("Doors keep their portal's number, so check they still match.".into());
            }
            for o in &mut objects {
                o.portals.retain(|p| *p < m.portals.len());
                if o.rooms.is_empty() && o.portals.is_empty() {
                    o.rooms = vec![Self::guess(&m.rooms, o.entity.position)];
                }
            }
        }
        for c in list(a, "change")? {
            let i = Self::index(c, count)?;
            self.apply(&mut objects[i].entity, c)?;
            if objects[i].entity.is_mlo {
                return Err("An interior can't hold another interior".into());
            }
            if !c["room"].is_null() {
                objects[i].rooms = vec![Self::room(&m.rooms, &c["room"])?];
            }
            if !c["portal"].is_null() {
                let p = c["portal"].as_u64().map(|i| i as usize).filter(|i| *i < m.portals.len()).ok_or("'portal' should be the number of a portal")?;
                objects[i].portals = vec![p];
            }
        }
        for i in Self::removals(a, count)? {
            objects.remove(i);
        }
        let first = objects.len();
        for o in list(a, "add")? {
            objects.push(self.object(o, &m.rooms, &m.portals)?);
        }
        let added: Vec<usize> = (first..objects.len()).collect();
        if let Some(d) = number(a, "draw_distance")? {
            m.lod_dist = d.clamp(20.0, 2000.0);
        }
        self.join(&mut m, objects);
        let label = self.lib.dir.label(file.name);
        let mut files = vec![(self.place(Kind::Ytyp, &label, "ytyp")?, self.mlo_bytes(&source, &m)?)];
        // Maps of ours that place it say how many ways out it has.
        for (map, _, _) in self.placements(m.name) {
            if !self.own_map(map) || files.iter().any(|f| f.0.extension().is_some_and(|e| e == "ymap") && f.0.file_stem().is_some_and(|s| name_hash(&s.to_string_lossy()) == map)) {
                continue;
            }
            let f = self.lib.dir.find(Kind::Ymap, map).ok_or("a map has gone")?;
            let mut r = self.lib.dir.load(f).and_then(|b| Resource::parse(&b)).map_err(|e| e.to_string())?;
            mapedit::set_exits(&mut r, m.name, exits(&m)).map_err(|e| e.to_string())?;
            files.push((self.place(Kind::Ymap, &self.lib.dir.label(map), "ymap")?, r.to_bytes().map_err(|e| e.to_string())?));
        }
        files.extend(self.manifest(true)?);
        let path = files[0].0.clone();
        self.save(format!("Edit interior {name}"), files)?;
        notes.extend(self.check(&m, &name));
        Ok(json!({ "name": name, "file": path, "rooms": m.rooms.iter().map(|r| json!({ "name": r.name, "objects": r.objects.len() })).collect::<Vec<_>>(), "portals": m.portals.len(), "objects": m.entities.len(), "added_indexes": added, "check": notes }))
    }

    /// Put objects back into an interior, and work out its size.
    fn join(&self, m: &mut Mlo, objects: Vec<Object>) {
        m.rooms.iter_mut().for_each(|r| r.objects.clear());
        m.portals.iter_mut().for_each(|p| p.objects.clear());
        let mut b = [[f32::MAX; 3], [f32::MIN; 3]];
        let mut grow = |p: [f32; 3]| (0..3).for_each(|i| (b[0][i], b[1][i]) = (b[0][i].min(p[i]), b[1][i].max(p[i])));
        m.rooms.iter().skip(1).flat_map(|r| r.bounds).for_each(&mut grow);
        m.entities.clear();
        for (i, mut o) in objects.into_iter().enumerate() {
            o.rooms.iter().for_each(|r| m.rooms[*r].objects.push(i as u32));
            o.portals.iter().for_each(|p| m.portals[*p].objects.push(i as u32));
            // Anything tipped over needs a flag, or the game only turns it about the upright.
            if o.entity.rotation[0].abs() > 1e-4 || o.entity.rotation[1].abs() > 1e-4 {
                o.entity.flags |= 1;
            }
            let e = &o.entity;
            if let Some(t) = self.lib.archetypes.get(&e.archetype) {
                for k in 0..8 {
                    let c: [f32; 3] = std::array::from_fn(|i| t.bounds[k >> i & 1][i] * if i == 2 { e.scale_z } else { e.scale_xy });
                    let c = rotate(e.rotation, c);
                    grow(std::array::from_fn(|i| c[i] + e.position[i]));
                }
            }
            m.entities.push(o.entity);
        }
        if b[0][0] <= b[1][0] {
            m.bounds = b;
        }
    }

    fn mlo_bytes(&self, source: &Resource, m: &Mlo) -> Res<Vec<u8>> {
        let b = mlo::write(source, m).and_then(|r| r.to_bytes()).map_err(|e| e.to_string())?;
        mlo::verify(&b, m).map_err(|e| e.to_string())?;
        Ok(b)
    }

    /// Things worth fixing before trying it in the game.
    fn check(&mut self, m: &Mlo, name: &str) -> Vec<String> {
        let mut out = vec![];
        if m.rooms.first().is_some_and(|r| r.objects.len() > MAX_LIMBO) {
            out.push(format!("The outside (limbo) has {} objects. The game expects at most about {MAX_LIMBO}, so move those that belong to a room into it.", m.rooms[0].objects.len()));
        }
        for (i, r) in m.rooms.iter().enumerate().skip(1) {
            if !m.portals.iter().any(|p| p.from == i as u32 || p.to == i as u32) {
                out.push(format!("Room {} has no portals, so it can't be seen from anywhere else.", r.name));
            }
        }
        if !m.portals.iter().any(|p| p.to == 0 || p.from == 0) {
            out.push("No portal leads outside.".into());
        }
        for (i, p) in m.portals.iter().enumerate().filter(|p| p.1.to == 0) {
            let b = m.rooms[p.from as usize].bounds;
            if p.corners.len() > 2 && dot(facing(&p.corners), sub(middle(&p.corners), middle(&b))) < 0.0 {
                out.push(format!("Portal {i} to the outside faces inwards. List its corners the other way round."));
            }
        }
        let models: HashSet<u32> = m.entities.iter().map(|e| e.archetype).collect();
        let missing: Vec<String> = models.iter().filter(|h| !self.lib.archetypes.contains_key(h)).map(|h| self.lib.dir.label(*h)).collect();
        if !missing.is_empty() {
            out.push(format!("Nothing describes these models: {}.", missing.join(", ")));
        }
        let own = self.resource.as_ref().is_some_and(|r| r.join("stream").join(format!("{name}.ybn")).exists());
        if !own && m.entities.len() < 400 && !models.iter().any(|h| self.solid(*h) == Some(true)) {
            out.push(format!("Nothing in it has collision, so people will fall through. Use models with collision, or add {name}.ybn to the stream folder."));
        }
        out
    }

    // ---- pictures

    fn look(&mut self, a: &Value) -> Res<Vec<Value>> {
        let interior = if a["interior"].is_null() { None } else { Some(str_of(a, "interior")?.to_string()) };
        // A point inside a placed interior can be given relative to it.
        let mut place: Option<Entity> = None;
        let mut size = 12.0;
        let mut target = point(a, "target")?;
        if let Some(n) = interior {
            let (_, _, m) = self.mlo(&n)?;
            let e = self.placements(m.name).into_iter().next().ok_or(format!("{n} isn't placed in any map of yours. Give a 'target' in the world instead."))?.2;
            size = radius(&m) * 1.3;
            // Standing somewhere without saying what to look at means facing a heading.
            if a["camera"].is_null() || target.is_some() {
                let v = rotate(e.rotation, target.unwrap_or_else(|| middle(&m.bounds)));
                target = Some(std::array::from_fn(|i| v[i] + e.position[i]));
            }
            place = Some(e);
        }
        let world = |p: [f32; 3]| -> [f32; 3] {
            place.as_ref().map_or(p, |e| { let v = rotate(e.rotation, p); std::array::from_fn(|i| v[i] + e.position[i]) })
        };
        let camera = point(a, "camera")?.map(world);
        let heading = number(a, "heading")?.unwrap_or(0.0);
        let mut yaw = -heading.to_radians();
        if let Some(e) = &place {
            let f = rotate(e.rotation, [yaw.sin(), yaw.cos(), 0.0]);
            yaw = f[0].atan2(f[1]);
        }
        let mut pitch = number(a, "pitch")?.unwrap_or(-25.0).to_radians().clamp(-1.55, 1.55);
        let eye = match (camera, target) {
            (Some(c), Some(t)) => {
                let d = sub(t, c);
                (yaw, pitch) = (d[0].atan2(d[1]), d[2].atan2(d[0].hypot(d[1])).clamp(-1.55, 1.55));
                c
            }
            (Some(c), None) => {
                if a["pitch"].is_null() {
                    pitch = 0.0;
                }
                c
            }
            (None, Some(t)) => {
                let r = number(a, "distance")?.unwrap_or(size).clamp(0.2, 5000.0);
                let f = [yaw.sin() * pitch.cos(), yaw.cos() * pitch.cos(), pitch.sin()];
                std::array::from_fn(|i| t[i] - f[i] * r)
            }
            (None, None) => return Err("Say where to look: 'target', 'camera', or 'interior'".into()),
        };
        let cut = number(a, "cut")?.unwrap_or(0.0).clamp(0.0, 5000.0);
        if self.studio.is_none() {
            self.studio = Some(Studio::new((*self.lib).clone(), &self.game, PICTURE).map_err(|e| format!("Pictures need a graphics card: {e}"))?);
        }
        let s = self.studio.as_mut().unwrap();
        s.editor.cam = Camera { eye, yaw, pitch, near: cut.max(Camera::NEAR) };
        let (_, all) = s.settle(40);
        let cam = &s.editor.cam;
        let aspect = s.aspect();
        let mut hits = vec![];
        for p in std::iter::once(&json!([0.5, 0.5])).chain(list(a, "probe")?).take(50) {
            let (Some(x), Some(y)) = (p[0].as_f64(), p[1].as_f64()) else { return Err("'probe' should be points like [0.5, 0.5], measured across and down the picture".into()) };
            let d = cam.ray(x as f32, y as f32, aspect);
            // Start where the picture does, or this would find what was cut away.
            let skip = cam.near / dot(d, cam.axes().0);
            let from: [f32; 3] = std::array::from_fn(|k| cam.eye[k] + d[k] * skip);
            hits.push(match s.editor.scene.pick(from, d, None) {
                None => json!({ "at": p, "hit": null }),
                Some(((map, i), far)) => {
                    let w: [f32; 3] = std::array::from_fn(|k| from[k] + d[k] * far);
                    let mut v = json!({ "at": p, "position": rounded(&w), "map": self.lib.dir.label(map), "index": i });
                    if let Some(e) = &place {
                        let back = [-e.rotation[0], -e.rotation[1], -e.rotation[2], e.rotation[3]];
                        v["position_in_interior"] = rounded(&rotate(back, sub(w, e.position)));
                    }
                    if let Some(e) = s.editor.scene.world.map(map).and_then(|m| m.entities.get(i as usize)) {
                        v["model"] = json!(self.lib.dir.label(e.archetype));
                    }
                    v
                }
            });
        }
        let mut info = json!({ "camera": rounded(&eye), "heading": round((-yaw.to_degrees()).rem_euclid(360.0)), "pitch": round(pitch.to_degrees()), "center_and_probes": hits });
        if !all {
            info["note"] = json!(format!("{} files were still loading. Look again for the full picture.", s.editor.scene.waiting));
        }
        let mut jpg = vec![];
        jpeg_encoder::Encoder::new(&mut jpg, 85).encode(&s.pixels(), PICTURE.0 as u16, PICTURE.1 as u16, jpeg_encoder::ColorType::Rgba).map_err(|e| e.to_string())?;
        let mut out = vec![json!({ "type": "image", "data": base64(&jpg), "mimeType": "image/jpeg" })];
        out.extend(text(info));
        Ok(out)
    }
}

fn put_back(p: &Path, b: &Option<Vec<u8>>) -> std::io::Result<()> {
    match b {
        Some(b) => write_safely(p, b),
        None if p.exists() => fs::remove_file(p),
        None => Ok(()),
    }
}

fn exits(m: &Mlo) -> u32 {
    m.portals.iter().filter(|p| p.from == 0 || p.to == 0).count() as u32
}
fn radius(m: &Mlo) -> f32 {
    let d = sub(m.bounds[1], m.bounds[0]);
    dot(d, d).sqrt() / 2.0
}

/// Take an interior's objects out along with where they belong.
fn split(m: &Mlo) -> Vec<Object> {
    let mut v: Vec<Object> = m.entities.iter().map(|e| Object { entity: e.clone(), rooms: vec![], portals: vec![] }).collect();
    for (i, r) in m.rooms.iter().enumerate() {
        r.objects.iter().filter_map(|o| Some(*o as usize)).for_each(|o| if let Some(o) = v.get_mut(o) { o.rooms.push(i) });
    }
    for (i, p) in m.portals.iter().enumerate() {
        p.objects.iter().for_each(|o| if let Some(o) = v.get_mut(*o as usize) { o.portals.push(i) });
    }
    v
}

fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            s.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

/// What each tool takes, as JSON Schema.
fn tools() -> Vec<Value> {
    let s = |d: &str| json!({ "type": "string", "description": d });
    let n = |d: &str| json!({ "type": "number", "description": d });
    let i = |d: &str| json!({ "type": "integer", "minimum": 0, "description": d });
    let b = |d: &str| json!({ "type": "boolean", "description": d });
    let v = |d: &str| json!({ "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3, "description": d });
    let l = |of: Value, d: &str| json!({ "type": "array", "items": of, "description": d });
    let o = |p: Value, need: &[&str]| json!({ "type": "object", "properties": p, "required": need, "additionalProperties": false });
    let with = |base: &Value, more: Value| -> Value {
        let mut m: Map<String, Value> = base.as_object().unwrap().clone();
        m.extend(more.as_object().unwrap().clone());
        Value::Object(m)
    };
    let object = json!({
        "model": s("Model name"), "position": v("x, y, z"), "rotation": v("Degrees about x, y, z"),
        "scale": { "description": "One number, or [across, up]" }, "draw_distance": n("Metres it's visible from. Leave out for the model's own"),
    });
    let belongs = json!({ "room": { "description": "Room name or number. Left out, it's the room it stands in" }, "portal": i("For a door: the number of the portal it closes") });
    let index = json!({ "index": i("Which object, from read_map or read_mlo") });
    let inside = with(&object, belongs.clone());
    let room = o(json!({
        "name": s("Room name"), "min": v("Lowest corner"), "max": v("Highest corner"), "timecycle": s("Lighting preset, such as int_hospital_dark"),
        "flags": i("Add up: 1 freeze vehicles, 2 freeze people, 4 no sunlight, 8 no lights from outside, 32 fewer cars, 64 fewer people, 256 hide the outside. Usually 96"),
    }), &["name"]);
    let portal = o(json!({
        "from": { "description": "Room name or number" }, "to": { "description": "Room name or number, or 'limbo' for outside" },
        "position": v("Middle of the opening's lower edge"), "width": n("Metres"), "height": n("Metres"), "heading": n("Which way you face going through it, 0 is north and 90 west"),
        "corners": l(v("A corner"), "Four corners in order round the opening, in place of position, width, height and heading"),
        "flags": i("Add up: 1 one-way, 4 mirror, 64 hide when its door is closed. Usually 0"),
    }), &["from", "to"]);
    let tool = |name: &str, title: &str, d: &str, schema: Value, reads: bool| {
        json!({ "name": name, "title": title, "description": d, "inputSchema": schema, "annotations": { "readOnlyHint": reads, "destructiveHint": false, "openWorldHint": false } })
    };
    vec![
        tool("status", "Status", "What's open, which folder edits go in, and what can be undone.", o(json!({}), &[]), true),
        tool("set_resource", "Choose the resource folder", "Choose the FiveM resource folder that every edit is written to. It's made if it doesn't exist. It can't be inside the game's folder.", o(json!({ "path": s("Full path of the folder") }), &["path"]), false),
        tool("search_models", "Search models", "Find models by name, for example \"door wood\". Every word has to be in the name. Sizes are in metres. Can also find interiors.", o(json!({
            "text": s("Words in the name"), "min_size": v("Smallest size to include"), "max_size": v("Largest size to include"), "interiors": b("Search interiors instead"), "mine": b("Only those in the resource folder"), "limit": i("Usually 40, at most 200"),
        }), &[]), true),
        tool("model_info", "Model details", "A model's size, where its origin is, whether it has collision, and its textures.", o(json!({ "name": s("Model name") }), &["name"]), true),
        tool("find_near", "Objects nearby", "What's placed near a point in the world, nearest first, with the map and index to edit each by.", o(json!({
            "position": v("Where"), "radius": n("Metres, usually 20"), "text": s("Only models with this in the name"), "distant_versions": b("Include low-detail stand-ins"), "limit": i("Usually 40, at most 300"),
        }), &["position"]), true),
        tool("list_maps", "List maps", "Find map files (.ymap) by name.", o(json!({ "text": s("Part of the name"), "mine": b("Only those in the resource folder"), "limit": i("Usually 60, at most 500") }), &[]), true),
        tool("read_map", "Read a map", "The objects in a map file, with their indexes.", o(json!({ "map": s("Map name"), "from": i("First index to show"), "limit": i("Usually 100, at most 500") }), &["map"]), true),
        tool("edit_map", "Edit a map", "Add, change or remove objects in a map, or make a new map by giving a new name. A changed copy of a game map goes in the resource folder, and the server uses it in place of the original. Indexes in 'change' and 'remove' are those from before the edit.", o(json!({
            "map": s("Map name"), "add": l(o(object.clone(), &["model", "position"]), "New objects"), "change": l(o(with(&object, index.clone()), &["index"]), "Only what you give is changed"), "remove": l(json!({ "type": "integer", "minimum": 0 }), "Indexes to remove"),
        }), &["map"]), false),
        tool("read_mlo", "Read an interior", "An interior's rooms, portals and objects. Works on the game's own interiors too, which are good examples to learn from.", o(json!({ "name": s("Interior name"), "from": i("First object index to show"), "limit": i("Usually 150, at most 500") }), &["name"]), true),
        tool("make_mlo", "Make an interior", "Make a new interior (MLO) from existing models and place it in the world. Writes the .ytyp, the .ymap and the manifest. Rooms, portals and objects are positioned relative to the interior's origin.", o(json!({
            "name": s("A new name, such as ty_garage"), "position": v("Where its origin goes in the world"), "rotation": v("Degrees about x, y, z"), "rooms": l(room.clone(), "Its rooms. The outside, limbo, is added for you"), "portals": l(portal.clone(), "Openings between rooms, and ways out"),
            "objects": l(o(inside.clone(), &["model", "position"]), "What's in it, walls and floors included"), "copy_of": s("Start from a copy of this interior"), "map": s("Map to place it in. Usually a new one"), "draw_distance": n("Usually 200"),
        }), &["name", "position"]), false),
        tool("edit_mlo", "Edit an interior", "Change an interior. 'rooms' and 'portals' replace the whole list, and objects follow their room by name. A changed copy of a game interior goes in the resource folder.", o(json!({
            "name": s("Interior name"), "add": l(o(inside.clone(), &["model", "position"]), "New objects"), "change": l(o(with(&inside, index), &["index"]), "Only what you give is changed"), "remove": l(json!({ "type": "integer", "minimum": 0 }), "Indexes to remove"),
            "rooms": l(room, "Every room it should have"), "portals": l(portal, "Every portal it should have"), "draw_distance": n("Metres"),
        }), &["name"]), false),
        tool("look", "Look", "Take a picture of the map with your edits in it. Give 'target' and optionally distance, heading and pitch, or a 'camera' position. With 'interior', positions and headings are relative to that interior. 'probe' tells you what's at points in the picture and exactly where, which is the way to measure floors and walls.", o(json!({
            "target": v("Point to look at"), "camera": v("Where to stand"), "distance": n("Metres from the target"), "heading": n("Which way to face, 0 is north and 90 west"), "pitch": n("Degrees up, negative for down. Usually -25"), "interior": s("Interior to look at"),
            "cut": n("Leave out everything closer to the camera than this many metres. Looking down with a cut shows rooms without their roof"),
            "probe": l(json!({ "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 }), "Points from 0 to 1, across then down"),
        }), &[]), true),
        tool("export_model", "Take a model out", "Save a copy of a model for Blender: a .glb with textures, and the game's own files for the Sollumz add-on. They go in the resource's 'source' folder.", o(json!({ "name": s("Model name") }), &["name"]), false),
        tool("register_models", "Use your own models", "Describe .ydr models you've put in the resource's 'stream' folder, so maps and interiors can use them. Run it again after changing a model's size.", o(json!({ "models": l(json!({ "type": "string" }), "Only these. Usually all that need it"), "draw_distance": n("Metres they're visible from") }), &[]), false),
        tool("undo", "Undo", "Take back the last change made through this server.", o(json!({}), &[]), false),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openings_face_the_way_you_walk() {
        for (heading, want) in [(0.0, [0.0, 1.0, 0.0]), (90.0, [-1.0, 0.0, 0.0]), (180.0, [0.0, -1.0, 0.0])] {
            let n = facing(&opening([5.0, 6.0, 7.0], 1.0, 1.0, heading));
            assert!((0..3).all(|i| (n[i] - want[i]).abs() < 1e-5), "{heading}: {n:?}");
        }
    }

    #[test]
    fn base64_matches_the_standard() {
        for (a, b) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg==")] {
            assert_eq!(base64(a.as_bytes()), b);
        }
    }
}
