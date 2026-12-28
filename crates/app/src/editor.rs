//! What the interface can do, apart from drawing it. Every command arrives as a small JSON
//! message, from the page, a key press or a test script.

use crate::gizmo::{self, Drag, Handle, Tool};
use crate::render::{Camera, Dot, Stats};
use crate::scene::Scene;
use mapsmith_core::gamedir::Kind;
use mapsmith_core::hash::name_hash;
use mapsmith_core::map::{Entity, Ymap};
use mapsmith_core::mapedit;
use mapsmith_core::resource::Resource;
use mapsmith_core::world::MapInfo;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

type Id = (u32, u32);
const LOD_IN_PARENT_MAP: u32 = 1 << 3;

/// A map that has been changed, or is new.
struct Doc {
    name: String,
    /// The file as it was. Saving always starts from this, so nothing in it gets lost.
    source: Resource,
    saved: Option<Arc<Ymap>>,
    /// Where it lives, if it's a loose file.
    path: Option<PathBuf>,
}

type Snapshot = Vec<(u32, Arc<Ymap>)>;
struct Step {
    label: String,
    before: Snapshot,
    after: Snapshot,
    selected: [Option<Id>; 2],
}

/// Things only the window can do.
#[derive(Debug, PartialEq)]
pub enum Ask {
    /// Choose where edited maps go, then save.
    SaveFolder,
}

pub struct Editor {
    pub scene: Scene,
    pub cam: Camera,
    pub stats: Stats,
    root: PathBuf,
    docs: HashMap<u32, Doc>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    selected: Option<Id>,
    tool: Tool,
    snap: bool,
    placing: Option<u32>,
    /// New objects go into this map.
    target: Option<u32>,
    hot: Option<Handle>,
    drag: Option<(Drag, Arc<Ymap>)>,
    pub save_to: Option<PathBuf>,
    /// A line for the person, numbered so the page can tell a repeat from an old one.
    note: (u32, String, bool),
    found: Value,
}

impl Editor {
    pub fn new(scene: Scene, cam: Camera, root: &Path, save_to: Option<PathBuf>) -> Self {
        Editor {
            scene, cam, save_to, stats: Stats::default(), root: root.to_path_buf(), docs: HashMap::new(), undo: vec![], redo: vec![], selected: None, tool: Tool::Move,
            snap: false, placing: None, target: None, hot: None, drag: None, note: (0, String::new(), false), found: Value::Null,
        }
    }

    fn say(&mut self, s: impl Into<String>) {
        self.note = (self.note.0 + 1, s.into(), false);
    }
    fn complain(&mut self, s: impl Into<String>) {
        self.note = (self.note.0 + 1, s.into(), true);
    }

    /// Show a problem from outside the editor.
    pub fn report(&mut self, s: String) {
        self.complain(s);
    }

    fn label(&self, h: u32) -> String {
        self.scene.lib.dir.label(h)
    }
    fn map_label(&self, h: u32) -> String {
        self.docs.get(&h).map_or_else(|| self.label(h), |d| d.name.clone())
    }

    pub fn dirty(&self) -> bool {
        self.docs.keys().any(|m| self.changed(*m))
    }
    fn changed(&self, m: u32) -> bool {
        let now = self.scene.world.map(m);
        self.docs.get(&m).is_some_and(|d| match (&d.saved, now) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, Some(b)) => !b.entities.is_empty(),
            _ => false,
        })
    }

    fn entity(&self, id: Id) -> Option<&Entity> {
        self.scene.world.map(id.0)?.entities.get(id.1 as usize)
    }

    /// Get a map ready to change: keep its original file, and stop it streaming out.
    fn open_doc(&mut self, m: u32) -> Result<Arc<Ymap>, String> {
        let now = self.scene.world.map(m).cloned().ok_or("That map isn't loaded")?;
        if !self.docs.contains_key(&m) {
            let dir = &self.scene.lib.dir;
            let a = dir.find(Kind::Ymap, m).ok_or("Can't find that map's file")?;
            let source = dir.load(a).and_then(|b| Resource::parse(&b)).map_err(|e| e.to_string())?;
            let path = dir.loose_path(a).map(Path::to_path_buf);
            self.docs.insert(m, Doc { name: dir.label(m), source, saved: Some(now.clone()), path });
        }
        self.scene.edited.insert(m, now.clone());
        Ok(now)
    }

    fn put(&mut self, maps: &Snapshot) {
        for (m, y) in maps {
            self.scene.edited.insert(*m, y.clone());
            self.scene.world.insert(*m, y.clone());
        }
    }

    /// Make a change to whole entity lists, as one undoable step.
    fn change(&mut self, label: String, lists: HashMap<u32, Vec<Entity>>, select: Option<Id>) -> Result<(), String> {
        let (mut before, mut after) = (vec![], vec![]);
        for (m, entities) in lists {
            let old = self.open_doc(m)?;
            after.push((m, Arc::new(Ymap { entities, ..(*old).clone() })));
            before.push((m, old));
        }
        self.put(&after);
        self.push(Step { label, before, after, selected: [self.selected, select] });
        self.selected = select;
        Ok(())
    }

    fn push(&mut self, s: Step) {
        self.undo.push(s);
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn step(&mut self, back: bool) {
        let from = if back { &mut self.undo } else { &mut self.redo };
        let Some(s) = from.pop() else { return };
        self.put(if back { &s.before } else { &s.after });
        self.selected = s.selected[!back as usize];
        self.say(format!("{} {}", if back { "Undid:" } else { "Redid:" }, s.label));
        if back { self.redo.push(s) } else { self.undo.push(s) }
    }

    /// Change the selected entity.
    fn tweak(&mut self, label: &str, f: impl Fn(&mut Entity)) -> Result<(), String> {
        let id = self.selected.ok_or("Select something first")?;
        let mut list = self.scene.world.map(id.0).ok_or("That map isn't loaded")?.entities.clone();
        let e = list.get_mut(id.1 as usize).ok_or("Select something first")?;
        f(e);
        let label = format!("{label} {}", self.label(e.archetype));
        self.change(label, HashMap::from([(id.0, list)]), Some(id))
    }

    fn delete(&mut self) -> Result<(), String> {
        let id = self.selected.ok_or("Select something first")?;
        let e = self.entity(id).ok_or("Select something first")?.clone();
        if e.num_children > 0 {
            return Err("This is the distant version of other objects. Delete those instead.".into());
        }
        if self.scene.world.maps.values().any(|m| m.parent == id.0) {
            return Err("Other maps point at the objects in this map by number, so deleting one would mix them up.".into());
        }
        // Numbers after the gap move down one, for anything in this map that points at them.
        let i = id.1 as usize;
        let mut list = self.scene.world.map(id.0).unwrap().entities.clone();
        for (k, x) in list.iter_mut().enumerate() {
            if x.parent_index > i as i32 && self.scene.world.parent_of((id.0, k as u32)).is_some_and(|p| p.0 == id.0) {
                x.parent_index -= 1;
            }
        }
        let mut lists = HashMap::new();
        // The stand-in waits for all its children, so it has to expect one fewer.
        if let Some(p) = self.scene.world.parent_of(id) {
            if p.0 == id.0 {
                list[p.1 as usize].num_children -= 1;
            } else {
                let mut l = self.scene.world.map(p.0).ok_or("The map with its distant version isn't loaded")?.entities.clone();
                let n = &mut l[p.1 as usize].num_children;
                *n = n.saturating_sub(1);
                lists.insert(p.0, l);
            }
        }
        list.remove(i);
        lists.insert(id.0, list);
        self.change(format!("Delete {}", self.label(e.archetype)), lists, None)
    }

    fn duplicate(&mut self) -> Result<(), String> {
        let id = self.selected.ok_or("Select something first")?;
        let mut list = self.scene.world.map(id.0).ok_or("That map isn't loaded")?.entities.clone();
        let mut e = list.get(id.1 as usize).ok_or("Select something first")?.clone();
        // The copy stands alone: the original's distant version only covers the original.
        (e.parent_index, e.num_children, e.flags, e.guid) = (-1, 0, e.flags & !LOD_IN_PARENT_MAP, 0);
        if e.lod_level == 0 {
            e.lod_level = 5;
        }
        let r = self.cam.axes().1;
        let gap = self.scene.radius(e.archetype).min(5.0);
        (0..3).for_each(|i| e.position[i] += r[i] * gap);
        let label = format!("Duplicate {}", self.label(e.archetype));
        list.push(e);
        let new = (id.0, list.len() as u32 - 1);
        self.change(label, HashMap::from([(id.0, list)]), Some(new))
    }

    fn new_map(&mut self, name: &str) -> Result<u32, String> {
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() || name.len() > 60 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return Err("Use letters, numbers, dashes and underscores for a map name".into());
        }
        let h = name_hash(&name);
        if self.docs.contains_key(&h) || self.scene.lib.dir.find(Kind::Ymap, h).is_some() {
            return Err(format!("There's already a map called {name}"));
        }
        let source = mapedit::blank(&name).map_err(|e| e.to_string())?;
        let y = Arc::new(mapsmith_core::map::read_ymap(&source).map_err(|e| e.to_string())?);
        self.docs.insert(h, Doc { name, source, saved: None, path: None });
        self.scene.world.maps.insert(h, MapInfo { name: h, parent: 0, scripted: true, extents: [[0.0; 3]; 2] });
        self.put(&vec![(h, y)]);
        self.target = Some(h);
        Ok(h)
    }

    /// Put a new object where the pointer is: on whatever's there, or ten metres ahead.
    fn place(&mut self, archetype: u32, dir: [f32; 3]) -> Result<(), String> {
        let m = match self.target {
            Some(m) => m,
            None => {
                let free = (1..).map(|i| format!("my_map_{i}")).find(|n| !self.docs.contains_key(&name_hash(n)) && self.scene.lib.dir.find(Kind::Ymap, name_hash(n)).is_none()).unwrap();
                self.new_map(&free)?
            }
        };
        let far = self.scene.pick(self.cam.eye, dir, None).map_or(10.0, |h| h.1);
        let mut at: [f32; 3] = std::array::from_fn(|i| self.cam.eye[i] + dir[i] * far);
        at[2] -= self.floor(archetype);
        let lod = self.scene.world.archetypes.get(&archetype).map_or(200.0, |a| a.lod_dist).clamp(30.0, 3000.0);
        let mut list = self.scene.world.map(m).ok_or("That map isn't loaded")?.entities.clone();
        let mut e = Entity::new(archetype, at, lod);
        e.is_mlo = self.scene.world.archetypes.get(&archetype).is_some_and(|a| !a.mlo_entities.is_empty());
        list.push(e);
        let id = (m, list.len() as u32 - 1);
        self.change(format!("Place {}", self.label(archetype)), HashMap::from([(m, list)]), Some(id))
    }

    /// Height of a model's underside above its origin.
    fn floor(&self, archetype: u32) -> f32 {
        self.scene.world.archetypes.get(&archetype).map(|a| a.bounds[0][2]).filter(|z| *z != 0.0).or_else(|| self.scene.model(archetype).map(|m| m.bounds[0][2])).unwrap_or(0.0)
    }

    fn drop_to_ground(&mut self) -> Result<(), String> {
        let id = self.selected.ok_or("Select something first")?;
        let e = self.entity(id).ok_or("Select something first")?;
        let under = self.floor(e.archetype) * e.scale_z;
        let mut from = e.position;
        from[2] += under + 0.5;
        let (_, d) = self.scene.pick(from, [0.0, 0.0, -1.0], Some(id)).ok_or("There's nothing underneath it")?;
        let z = from[2] - d - under;
        self.tweak("Drop", |e| e.position[2] = z)
    }

    fn focus(&mut self) {
        let Some(e) = self.selected.and_then(|id| self.entity(id)) else { return };
        let (at, r) = (e.position, self.scene.radius(e.archetype) * e.scale_xy.abs().max(e.scale_z.abs()));
        let f = self.cam.axes().0;
        self.cam.eye = std::array::from_fn(|i| at[i] - f[i] * (r * 2.6 + 1.0));
    }

    /// Where a map is saved in place: a loose file that isn't in the game's folder.
    fn home<'a>(&self, d: &'a Doc, game: bool) -> Option<&'a PathBuf> {
        d.path.as_ref().filter(|p| !game || !p.starts_with(&self.root))
    }

    /// Look at a folder that's on top.
    pub fn goto_layer(&mut self, i: usize) {
        match self.scene.lib.layers.get(i).and_then(|l| l.at) {
            Some((at, far)) => {
                self.cam.pitch = -0.45;
                let f = self.cam.axes().0;
                self.cam.eye = std::array::from_fn(|i| at[i] - f[i] * far * 1.6);
            }
            None => self.complain("Nothing in that folder says where it goes. Find its model under Models and click the map to place it."),
        }
    }

    /// Save every changed map.
    pub fn save(&mut self) -> Result<Vec<Ask>, String> {
        let todo: Vec<u32> = self.docs.keys().copied().filter(|m| self.changed(*m)).collect();
        if todo.is_empty() {
            self.say("Nothing to save");
            return Ok(vec![]);
        }
        // The game's own folder is for the game. Edits belong in a resource or mod folder.
        let game = fs::read_dir(&self.root).is_ok_and(|d| d.flatten().any(|e| e.file_name().eq_ignore_ascii_case("GTA5.exe")));
        let folder = if todo.iter().any(|m| self.home(&self.docs[m], game).is_none()) {
            let Some(f) = self.save_to.clone() else { return Ok(vec![Ask::SaveFolder]) };
            if game && f.canonicalize().ok().zip(self.root.canonicalize().ok()).is_some_and(|(f, r)| f.starts_with(r)) {
                self.save_to = None;
                return Err("Choose a folder outside your GTA V folder, so the game's own files stay as they are".into());
            }
            Some(f)
        } else {
            None
        };
        let mut places = vec![];
        for m in &todo {
            let d = &self.docs[m];
            let now = self.scene.world.map(*m).unwrap().clone();
            let bytes = mapedit::write(&d.source, &now.entities, |a| self.scene.radius(a)).and_then(|r| r.to_bytes()).map_err(|e| format!("{}: {e}", d.name))?;
            mapedit::verify(&bytes, &now.entities).map_err(|e| format!("{}: {e}", d.name))?;
            let path = match (self.home(d, game), &folder) {
                (Some(p), _) => p.clone(),
                (None, Some(f)) => f.join("stream").join(format!("{}.ymap", d.name)),
                _ => unreachable!(),
            };
            write_safely(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            places.push(path);
            self.docs.get_mut(m).unwrap().saved = Some(now);
        }
        if let Some(f) = folder {
            let manifest = f.join("fxmanifest.lua");
            if !manifest.exists() {
                fs::write(&manifest, "fx_version 'cerulean'\ngame 'gta5'\n\nthis_is_a_map 'yes'\n").map_err(|e| format!("{}: {e}", manifest.display()))?;
            }
        }
        let mut at: Vec<String> = places.iter().filter_map(|p| Some(p.parent()?.display().to_string())).collect();
        at.sort();
        at.dedup();
        let at = at.join(" and ");
        self.say(format!("Saved {} to {at}", if places.len() == 1 { places[0].file_name().unwrap().to_string_lossy().into_owned() } else { format!("{} maps", places.len()) }));
        Ok(vec![])
    }

    /// Carry out one command.
    pub fn run(&mut self, m: &Value) -> Vec<Ask> {
        match self.try_run(m) {
            Ok(a) => a,
            Err(e) => {
                self.complain(e);
                vec![]
            }
        }
    }

    fn try_run(&mut self, m: &Value) -> Result<Vec<Ask>, String> {
        let text = |k: &str| m[k].as_str().unwrap_or("");
        let number = |k: &str| m[k].as_f64().map(|v| v as f32).filter(|v| v.is_finite());
        let hash = |k: &str| m[k].as_u64().map(|v| v as u32);
        // Finish a drag before anything else touches the map.
        self.release();
        match text("do") {
            "undo" => self.step(true),
            "redo" => self.step(false),
            "delete" => self.delete()?,
            "duplicate" => self.duplicate()?,
            "ground" => self.drop_to_ground()?,
            "focus" => self.focus(),
            "save" => return self.save(),
            "tool" => {
                self.tool = match text("tool") {
                    "rotate" => Tool::Rotate,
                    "select" => Tool::Select,
                    _ => Tool::Move,
                };
                self.placing = None;
            }
            "snap" => self.snap = !self.snap,
            "cancel" => {
                if self.placing.take().is_none() {
                    self.selected = None;
                }
            }
            "select" => {
                let id = hash("map").zip(hash("index")).filter(|id| self.entity(*id).is_some());
                self.selected = id;
                if m["focus"] == true {
                    self.focus();
                }
            }
            "new_map" => {
                self.new_map(text("name"))?;
                self.say(format!("Made {}. New objects go into it.", text("name").trim().to_ascii_lowercase()));
            }
            "target" => self.target = hash("map").filter(|m| self.scene.world.map(*m).is_some()),
            "place" => self.placing = hash("model"),
            "place_ahead" => {
                let f = self.cam.axes().0;
                self.place(hash("model").ok_or("No model")?, f)?;
            }
            "goto" => {
                let p = text("at").split([',', ' ']).filter(|s| !s.is_empty()).map(|s| s.parse::<f32>().ok().filter(|v| v.abs() < 1e5)).collect::<Option<Vec<_>>>();
                match p.as_deref() {
                    Some([x, y, z]) => self.cam.eye = [*x, *y, *z],
                    Some([x, y]) => self.cam.eye = [*x, *y, self.cam.eye[2].max(100.0)],
                    _ => return Err("Type a position like 180, -1000, 80".into()),
                }
            }
            "goto_layer" => self.goto_layer(m["index"].as_u64().unwrap_or(0) as usize),
            "textures" => self.scene.set_texture_size(match m["value"].as_u64() {
                Some(n @ (256 | 512 | 1024 | 4096)) => n as usize,
                _ => 1024,
            }),
            "detail" => self.scene.lod_scale = number("value").unwrap_or(1.0).clamp(0.2, 5.0),
            "set" => {
                let v = number("value").ok_or("That isn't a number")?;
                let (field, i) = (text("field"), m["part"].as_u64().unwrap_or(0).min(2) as usize);
                match field {
                    "position" => self.tweak("Move", |e| e.position[i] = v)?,
                    "rotation" => self.tweak("Turn", |e| {
                        let mut d = gizmo::to_degrees(e.rotation);
                        d[i] = v;
                        e.rotation = gizmo::from_degrees(d);
                    })?,
                    "scale" => {
                        if v <= 0.0 {
                            return Err("Scale has to be more than 0".into());
                        }
                        self.tweak("Scale", |e| if i == 2 { e.scale_z = v } else { e.scale_xy = v })?
                    }
                    "lod" => self.tweak("Set draw distance of", |e| e.lod_dist = v.max(0.0))?,
                    _ => {}
                }
            }
            "swap" => {
                let h = name_hash(text("name").trim());
                if !self.scene.world.archetypes.contains_key(&h) {
                    return Err(format!("There's no model called {}", text("name").trim()));
                }
                self.tweak("Swap model to", |e| e.archetype = h)?
            }
            "find" => self.found = self.find(text("in"), text("text"), hash("map")),
            other => return Err(format!("Unknown command {other}")),
        }
        Ok(vec![])
    }

    fn find(&self, kind: &str, q: &str, map: Option<u32>) -> Value {
        const MOST: usize = 200;
        let q = q.trim().to_ascii_lowercase();
        let mut hits: Vec<(String, Value)> = vec![];
        if kind == "models" {
            for a in self.scene.world.archetypes.values() {
                let n = self.label(a.name);
                if !n.starts_with("hash_") && n.contains(&q) {
                    hits.push((n, json!({ "model": a.name, "note": if a.mlo_entities.is_empty() { "" } else { "interior" } })));
                }
            }
            // Your own come first.
            let mine: std::collections::HashSet<u32> = self.scene.lib.layers.iter().flat_map(|l| l.models.iter().copied()).collect();
            let theirs = |v: &Value| !mine.contains(&(v["model"].as_u64().unwrap_or(0) as u32));
            hits.sort_by(|a, b| (theirs(&a.1), a.0.len(), &a.0).cmp(&(theirs(&b.1), b.0.len(), &b.0)));
        } else if let Some(y) = map.and_then(|m| self.scene.world.map(m)) {
            for (i, e) in y.entities.iter().enumerate() {
                let n = self.label(e.archetype);
                if n.contains(&q) {
                    hits.push((n, json!({ "map": map, "index": i })));
                }
            }
        }
        let total = hits.len();
        let list: Vec<Value> = hits.into_iter().take(MOST).map(|(n, mut v)| {
            v["name"] = n.into();
            v
        }).collect();
        json!({ "in": kind, "text": q, "map": map, "total": total, "list": list })
    }

    /// Everything the page shows about the open map.
    pub fn state(&self) -> Value {
        let world = &self.scene.world;
        let mut maps: Vec<(bool, String, Value)> = world
            .loaded()
            .map(|(h, y)| {
                let (n, edited) = (self.map_label(h), self.docs.contains_key(&h));
                (!edited, n.clone(), json!({ "map": h, "name": n, "count": y.entities.len(), "changed": self.changed(h), "target": self.target == Some(h) }))
            })
            .collect();
        maps.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        let selected = self.selected.and_then(|id| Some((id, self.entity(id)?))).map(|(id, e)| {
            let a = world.archetypes.get(&e.archetype);
            json!({
                "map": id.0, "index": id.1, "name": self.label(e.archetype), "mapName": self.map_label(id.0),
                "position": e.position, "rotation": gizmo::to_degrees(e.rotation).map(|d| (d * 100.0).round() / 100.0 + 0.0), "scale": [e.scale_xy, e.scale_z], "lod": e.lod_dist,
                "kind": match (e.is_mlo, e.lod_level) { (true, _) => "Interior", (_, 0 | 5) => "Object", _ => "Distant stand-in" },
                "textures": a.map(|a| self.label(a.texture_dictionary)),
                "rooms": a.map(|a| a.rooms.clone()),
            })
        });
        let e = self.cam.eye;
        let t = &self.scene.times;
        let times = [t.receive, t.choose, t.cull, t.draw].map(|t| (t * 10.0).round() / 10.0);
        json!({
            "maps": maps.iter().take(300).map(|m| &m.2).collect::<Vec<_>>(), "mapCount": maps.len(),
            "selected": selected,
            "tool": match self.tool { Tool::Select => "select", Tool::Move => "move", Tool::Rotate => "rotate" },
            "snap": self.snap,
            "placing": self.placing.map(|p| self.label(p)),
            "undo": self.undo.last().map(|s| &s.label), "redo": self.redo.last().map(|s| &s.label),
            "dirty": self.dirty(),
            "note": { "id": self.note.0, "text": self.note.1, "bad": self.note.2 },
            "found": self.found,
            "eye": e.map(|v| (v * 10.0).round() / 10.0),
            "stats": { "objects": self.stats.objects, "draws": self.stats.draws, "triangles": self.stats.triangles, "memory": self.scene.memory >> 20, "waiting": self.scene.waiting },
            "missing": self.scene.missing.iter().take(200).map(|(t, a)| json!([t, self.label(*a)])).collect::<Vec<_>>(), "missingCount": self.scene.missing.len(),
            "problems": self.scene.lib.dir.problems.iter().chain(&self.scene.lib.problems).take(50).collect::<Vec<_>>(),
            "detail": self.scene.lod_scale, "textures": self.scene.texture_size(),
            "times": times,
            "searching": self.scene.searching(),
            "layers": self.scene.lib.layers.iter().map(|l| json!({
                "name": l.path.file_name().map_or_else(|| l.path.display().to_string(), |n| n.to_string_lossy().into_owned()), "path": l.path.display().to_string(),
                "maps": l.maps.len(), "models": l.models.len(), "placed": l.at.is_some(), "problem": l.problem,
            })).collect::<Vec<_>>(),
        })
    }

    // ---- pointer, in shares of the view across and down ----

    fn center(&self) -> Option<[f32; 3]> {
        let e = self.entity(self.selected?)?;
        Some(std::array::from_fn(|i| e.position[i] - self.cam.eye[i]))
    }

    /// Returns true if a handle was grabbed.
    pub fn press(&mut self, x: f32, y: f32, aspect: f32) -> bool {
        let dir = self.cam.ray(x, y, aspect);
        if self.placing.is_some() {
            return false;
        }
        let (Some(c), Some(id)) = (self.center(), self.selected) else { return false };
        let Some(h) = gizmo::hit(self.tool, c, dir) else { return false };
        let before = match self.open_doc(id.0) {
            Ok(b) => b,
            Err(e) => {
                self.complain(e);
                return true;
            }
        };
        let e = &before.entities[id.1 as usize];
        self.drag = Drag::new(h, c, e.position, e.rotation, dir).map(|d| (d, before.clone()));
        true
    }

    pub fn moved(&mut self, x: f32, y: f32, aspect: f32) {
        let dir = self.cam.ray(x, y, aspect);
        if let (Some((d, _)), Some(id)) = (&self.drag, self.selected) {
            if let Some((p, q)) = d.update(dir, self.snap) {
                self.scene.world.adjust(id, |e| (e.position, e.rotation) = (p, q));
            }
        } else {
            self.hot = self.center().and_then(|c| gizmo::hit(self.tool, c, dir)).filter(|_| self.placing.is_none());
        }
    }

    pub fn release(&mut self) {
        let (Some((_, before)), Some(id)) = (self.drag.take(), self.selected) else { return };
        let Some(after) = self.scene.world.map(id.0).cloned() else { return };
        if Arc::ptr_eq(&before, &after) {
            return;
        }
        self.scene.edited.insert(id.0, after.clone());
        let label = format!("{} {}", if self.tool == Tool::Rotate { "Turn" } else { "Move" }, self.label(after.entities[id.1 as usize].archetype));
        self.push(Step { label, before: vec![(id.0, before)], after: vec![(id.0, after)], selected: [Some(id); 2] });
    }

    /// A click that didn't turn into a drag.
    pub fn click(&mut self, x: f32, y: f32, aspect: f32) {
        let dir = self.cam.ray(x, y, aspect);
        if let Some(p) = self.placing.take() {
            if let Err(e) = self.place(p, dir) {
                self.complain(e);
            }
            return;
        }
        self.selected = self.scene.pick(self.cam.eye, dir, None).map(|h| h.0);
    }

    /// Outline and handles for the selected object.
    pub fn overlay(&self) -> Vec<Dot> {
        let mut out = vec![];
        let (Some(c), Some(e)) = (self.center(), self.selected.and_then(|id| self.entity(id))) else { return out };
        let bounds = self.scene.model(e.archetype).map(|m| m.bounds).or_else(|| self.scene.world.archetypes.get(&e.archetype).map(|a| a.bounds));
        if let Some(b) = bounds {
            gizmo::draw_box(&mut out, c, e.rotation, b, [e.scale_xy, e.scale_xy, e.scale_z]);
        }
        gizmo::draw(&mut out, self.tool, c, self.hot);
        out
    }
}

/// Write beside the old file first, keep one copy of the original, then swap.
pub fn write_safely(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)?;
    }
    let with = |end: &str| {
        let mut s = path.as_os_str().to_owned();
        s.push(end);
        PathBuf::from(s)
    };
    let (new, old) = (with(".new"), with(".bak"));
    fs::write(&new, bytes)?;
    if path.exists() && !old.exists() {
        fs::copy(path, &old)?;
    }
    fs::rename(&new, path)
}

/// Where something the camera sees is on screen, for test scripts.
pub fn on_screen(cam: &Camera, p: [f32; 3], aspect: f32) -> (f32, f32) {
    let (f, r, u) = cam.axes();
    let v: [f32; 3] = std::array::from_fn(|i| p[i] - cam.eye[i]);
    let d = |a: [f32; 3]| a[0] * v[0] + a[1] * v[1] + a[2] * v[2];
    (0.5 + d(r) / d(f) / aspect, 0.5 - d(u) / d(f))
}
