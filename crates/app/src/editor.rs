//! What the interface can do, apart from drawing it. Every command arrives as a small JSON
//! message, from the page, a key press or a test script.

use crate::gizmo::{self, Drag, Handle, Tool};
use crate::interior::{self, exits, facing, guess, measure, middle, opening, split, sub, Made, Object};
use crate::render::{Camera, Dot, Stats};
use crate::scene::Scene;
use mapsmith_core::bounds::{self, Poly};
use mapsmith_core::gamedir::Kind;
use mapsmith_core::hash::name_hash;
use mapsmith_core::map::{Archetype, Entity, Ymap};
use mapsmith_core::mapedit;
use mapsmith_core::resource::Resource;
use mapsmith_core::mlo::{self, Mlo, Portal, Room};
use mapsmith_core::world::{quat_mul, rotate, MapInfo, NONE};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

type Id = (u32, u32);
type V3 = [f32; 3];
type Q = [f32; 4];
const LOD_IN_PARENT_MAP: u32 = 1 << 3;

fn back(q: Q) -> Q {
    [-q[0], -q[1], -q[2], q[3]]
}

/// A name, or a hash written the way names we don't know are shown.
pub fn hash(s: &str) -> u32 {
    s.strip_prefix("hash_").filter(|h| h.len() == 8).and_then(|h| u32::from_str_radix(h, 16).ok()).unwrap_or_else(|| name_hash(s))
}

/// The box round some objects.
fn around<'a>(lib: &crate::stream::Library, list: impl Iterator<Item = &'a Entity>) -> Option<[V3; 2]> {
    let mut b = [[f32::MAX; 3], [f32::MIN; 3]];
    for e in list {
        let t = lib.archetypes.get(&e.archetype).map_or([[0.0; 3]; 2], |a| a.bounds);
        for k in 0..8 {
            let p = interior::place(e, std::array::from_fn(|i| t[k >> i & 1][i]));
            (0..3).for_each(|i| (b[0][i], b[1][i]) = (b[0][i].min(p[i]), b[1][i].max(p[i])));
        }
    }
    (0..3).all(|i| b[0][i] < b[1][i]).then_some(b)
}

/// Keep numbers right when some of what they count is taken out.
fn renumber(list: &mut Vec<usize>, lost: &[bool]) {
    list.retain(|p| !lost[*p]);
    list.iter_mut().for_each(|p| *p -= lost[..*p].iter().filter(|l| **l).count());
}

/// Give anything that belongs nowhere the room it stands in.
fn home(rooms: &[Room], objects: &mut [Object]) {
    for o in objects.iter_mut().filter(|o| o.rooms.is_empty() && o.portals.is_empty()) {
        o.rooms = vec![guess(rooms, o.entity.position)];
    }
}

/// Ways out go from inside to outside, and face out.
fn face_out(p: &mut Portal, rooms: &[Room]) {
    if p.from == 0 {
        (p.from, p.to) = (p.to, p.from);
    }
    if p.to == 0 && interior::dot(facing(&p.corners), sub(middle(&p.corners), middle(&rooms[p.from as usize].bounds))) < 0.0 {
        p.corners.reverse();
    }
}

/// A map that has been changed, or is new.
struct Doc {
    name: String,
    /// The file as it was. Saving always starts from this, so nothing in it gets lost.
    source: Resource,
    saved: Option<Arc<Ymap>>,
    /// Where it lives, if it's a loose file.
    path: Option<PathBuf>,
}

/// An interior that has been changed, or is new.
struct Inside {
    name: String,
    /// The .ytyp it's defined in, without the ending.
    file: String,
    source: Resource,
    saved: Option<Arc<Mlo>>,
    now: Arc<Mlo>,
    path: Option<PathBuf>,
    /// Collision made since the last save.
    solid: Option<Arc<Vec<Poly>>>,
}

/// Where we are when working inside an interior: the copy of it we went into.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Host {
    id: Id,
    mlo: u32,
}

#[derive(Clone)]
enum Content {
    Map(Arc<Ymap>),
    Mlo(Arc<Mlo>),
}

impl Content {
    fn same(&self, b: &Content) -> bool {
        match (self, b) {
            (Content::Map(a), Content::Map(b)) => Arc::ptr_eq(a, b),
            (Content::Mlo(a), Content::Mlo(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

type Snapshot = Vec<(u32, Content)>;
struct Step {
    label: String,
    before: Snapshot,
    after: Snapshot,
    selected: [Vec<Id>; 2],
    inside: Option<Host>,
}

/// A room or portal that's been picked from the list.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Piece {
    Room(usize),
    Portal(usize),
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
    mlos: HashMap<u32, Inside>,
    inside: Option<Host>,
    piece: Option<Piece>,
    making: Option<(u32, Receiver<Result<Made, String>>)>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// The last is the one the handles are on. Inside an interior the first number is the interior.
    selected: Vec<Id>,
    tool: Tool,
    snap: bool,
    placing: Option<u32>,
    /// New objects go into this map.
    target: Option<u32>,
    hot: Option<Handle>,
    drag: Option<(Drag, Snapshot)>,
    /// Corners of a box being dragged out, in shares of the view.
    frame: Option<[(f32, f32); 2]>,
    pub save_to: Option<PathBuf>,
    /// A line for the person, numbered so the page can tell a repeat from an old one.
    note: (u32, String, bool),
    found: Value,
}

impl Editor {
    pub fn new(scene: Scene, cam: Camera, root: &Path, save_to: Option<PathBuf>) -> Self {
        Editor {
            scene, cam, save_to, stats: Stats::default(), root: root.to_path_buf(), docs: HashMap::new(), mlos: HashMap::new(), inside: None, piece: None, making: None, undo: vec![], redo: vec![], selected: vec![], tool: Tool::Move,
            snap: false, placing: None, target: None, hot: None, drag: None, frame: None, note: (0, String::new(), false), found: Value::Null,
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
        self.mlos.get(&h).map_or_else(|| self.scene.lib.dir.label(h), |m| m.name.clone())
    }
    fn map_label(&self, h: u32) -> String {
        self.docs.get(&h).map_or_else(|| self.scene.lib.dir.label(h), |d| d.name.clone())
    }

    pub fn dirty(&self) -> bool {
        self.docs.keys().any(|m| self.changed(*m)) || self.mlos.values().any(Self::altered)
    }
    fn changed(&self, m: u32) -> bool {
        let now = self.scene.world.map(m);
        self.docs.get(&m).is_some_and(|d| match (&d.saved, now) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, Some(b)) => !b.entities.is_empty(),
            _ => false,
        })
    }
    fn altered(d: &Inside) -> bool {
        d.solid.is_some() || d.saved.as_ref().is_none_or(|s| !Arc::ptr_eq(s, &d.now))
    }

    /// The interior being worked on.
    fn mlo(&self) -> Option<&Inside> {
        self.mlos.get(&self.inside?.mlo)
    }
    fn entity(&self, id: Id) -> Option<&Entity> {
        match self.mlo() {
            Some(m) => m.now.entities.get(id.1 as usize),
            None => self.scene.world.map(id.0)?.entities.get(id.1 as usize),
        }
    }
    fn main(&self) -> Option<&Entity> {
        self.entity(*self.selected.last()?)
    }

    /// Where the interior we're in stands. Anywhere else, the world itself.
    fn origin(&self) -> (V3, Q) {
        let e = self.inside.and_then(|h| self.scene.world.map(h.id.0)?.entities.get(h.id.1 as usize));
        e.map_or(([0.0; 3], [0.0, 0.0, 0.0, 1.0]), |e| (e.position, e.rotation))
    }
    fn global(&self, p: V3) -> V3 {
        let (at, q) = self.origin();
        let v = rotate(q, p);
        std::array::from_fn(|i| at[i] + v[i])
    }
    fn local(&self, p: V3) -> V3 {
        let (at, q) = self.origin();
        rotate(back(q), sub(p, at))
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

    fn put(&mut self, all: &Snapshot) {
        for (m, y) in all {
            match y {
                Content::Map(y) => {
                    self.scene.edited.insert(*m, y.clone());
                    self.scene.world.insert(*m, y.clone());
                }
                Content::Mlo(y) => {
                    if let Some(d) = self.mlos.get_mut(m) {
                        d.now = y.clone();
                    }
                    self.show(*m);
                }
            }
        }
    }

    /// Bring the map up to date with an interior as it is now.
    fn show(&mut self, m: u32) {
        let Some(d) = self.mlos.get(&m) else { return };
        let (radius, rooms) = (interior::radius(&d.now), d.now.rooms.iter().map(|r| r.name.clone()).collect::<Vec<_>>());
        let a = self.scene.world.archetypes.entry(m).or_insert(Archetype {
            name: m, texture_dictionary: 0, drawable_dictionary: 0, asset_name: m, lod_dist: d.now.lod_dist, bounds: d.now.bounds, radius, mlo_entities: vec![], rooms: vec![],
        });
        (a.bounds, a.radius, a.rooms) = (d.now.bounds, radius, rooms);
        self.scene.world.set_interior(m, &d.now.entities);
    }

    /// The files have been read again. Put back what's been changed since they were saved.
    pub fn reapply(&mut self) {
        for m in self.mlos.keys().copied().collect::<Vec<_>>() {
            self.show(m);
            if self.mlos[&m].solid.is_none() {
                self.scene.show_solid(m, None);
            }
        }
    }

    /// Make a change to whole entity lists, as one undoable step.
    fn change(&mut self, label: String, lists: HashMap<u32, Vec<Entity>>, select: Vec<Id>) -> Result<(), String> {
        let (mut before, mut after) = (vec![], vec![]);
        for (m, entities) in lists {
            let old = self.open_doc(m)?;
            after.push((m, Content::Map(Arc::new(Ymap { entities, ..(*old).clone() }))));
            before.push((m, Content::Map(old)));
        }
        self.put(&after);
        self.push(Step { label, before, after, selected: [self.selected.clone(), select.clone()], inside: None });
        self.selected = select;
        Ok(())
    }

    /// Make a change to the interior we're in, as one undoable step.
    fn rework(&mut self, label: impl Into<String>, f: impl FnOnce(&mut Mlo, &mut Vec<Object>) -> Result<(), String>) -> Result<(), String> {
        let h = self.inside.ok_or("Go into an interior first")?;
        let old = self.mlos[&h.mlo].now.clone();
        let mut m = (*old).clone();
        let mut objects = split(&m);
        f(&mut m, &mut objects)?;
        interior::join(&self.scene.lib, &mut m, objects);
        self.commit(h, label.into(), old, m, None);
        Ok(())
    }
    fn commit(&mut self, h: Host, label: String, old: Arc<Mlo>, mut m: Mlo, select: Option<Vec<Id>>) {
        // Things carried into another room belong to it from then on.
        if m.entities.len() == old.entities.len() && m.rooms.len() == old.rooms.len() {
            let mut objects = split(&m);
            for (o, was) in objects.iter_mut().zip(&old.entities) {
                if o.entity.position != was.position && o.portals.is_empty() && o.rooms == [guess(&old.rooms, was.position)] {
                    o.rooms = vec![guess(&m.rooms, o.entity.position)];
                }
            }
            interior::join(&self.scene.lib, &mut m, objects);
        }
        let after = vec![(h.mlo, Content::Mlo(Arc::new(m)))];
        self.put(&after);
        let select = select.unwrap_or_else(|| self.selected.clone());
        self.push(Step { label, before: vec![(h.mlo, Content::Mlo(old))], after, selected: [self.selected.clone(), select.clone()], inside: Some(h) });
        self.selected = select;
        self.tidy();
    }

    /// Let go of anything selected that isn't there any more.
    fn tidy(&mut self) {
        let keep: Vec<Id> = self.selected.iter().copied().filter(|id| self.entity(*id).is_some()).collect();
        self.selected = keep;
        let (rooms, portals) = self.mlo().map_or((0, 0), |m| (m.now.rooms.len(), m.now.portals.len()));
        self.piece = self.piece.filter(|p| match p {
            Piece::Room(i) => *i < rooms,
            Piece::Portal(i) => *i < portals,
        });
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
        // Go to where the change was made, so it can be seen.
        self.inside = s.inside;
        self.selected = s.selected[!back as usize].clone();
        self.tidy();
        self.say(format!("{} {}", if back { "Undid:" } else { "Redid:" }, s.label));
        if back { self.redo.push(s) } else { self.undo.push(s) }
    }

    fn what(&self) -> String {
        match self.selected.len() {
            1 => self.main().map(|e| self.label(e.archetype)).unwrap_or_default(),
            n => format!("{n} objects"),
        }
    }

    /// Change everything selected.
    fn tweak(&mut self, label: &str, f: impl Fn(Id, &mut Entity)) -> Result<(), String> {
        if self.main().is_none() {
            return Err("Select something first".into());
        }
        let ids = self.selected.clone();
        if let Some(h) = self.inside {
            let old = self.mlos[&h.mlo].now.clone();
            let mut m = (*old).clone();
            ids.iter().for_each(|id| f(*id, &mut m.entities[id.1 as usize]));
            let label = format!("{label} {}", self.what());
            self.commit(h, label, old, m, None);
            return Ok(());
        }
        let mut lists: HashMap<u32, Vec<Entity>> = HashMap::new();
        for (m, i) in &ids {
            let l = match lists.entry(*m) {
                std::collections::hash_map::Entry::Occupied(o) => o.into_mut(),
                std::collections::hash_map::Entry::Vacant(v) => v.insert(self.scene.world.map(*m).ok_or("That map isn't loaded")?.entities.clone()),
            };
            f((*m, *i), l.get_mut(*i as usize).ok_or("Select something first")?);
        }
        let label = format!("{label} {}", self.what());
        self.change(label, lists, ids)
    }

    fn delete(&mut self) -> Result<(), String> {
        if self.selected.is_empty() {
            return match self.piece {
                Some(p) => self.drop_piece(p),
                None => Err("Select something first".into()),
            };
        }
        let label = format!("Delete {}", self.what());
        let mut ids = self.selected.clone();
        ids.sort();
        ids.dedup();
        ids.reverse();
        if self.inside.is_some() {
            self.rework(label, |_, objects| {
                ids.iter().for_each(|id| drop(objects.remove(id.1 as usize)));
                Ok(())
            })?;
            self.selected.clear();
            return Ok(());
        }
        let mut lists: HashMap<u32, Vec<Entity>> = HashMap::new();
        let list = |lists: &mut HashMap<u32, Vec<Entity>>, s: &Scene, m: u32| -> Result<(), String> {
            if !lists.contains_key(&m) {
                lists.insert(m, s.world.map(m).ok_or("The map with its distant version isn't loaded")?.entities.clone());
            }
            Ok(())
        };
        // Whose parent is in the same map, by index, kept in step as things go.
        let mut near: HashMap<u32, Vec<bool>> = HashMap::new();
        for id in &ids {
            let e = self.entity(*id).ok_or("Select something first")?;
            if e.num_children > 0 {
                return Err(format!("{} is the distant version of other objects. Delete those instead.", self.label(e.archetype)));
            }
            if self.scene.world.maps.values().any(|m| m.parent == id.0) {
                return Err(format!("Other maps point at the objects in {} by number, so deleting one would mix them up.", self.map_label(id.0)));
            }
            list(&mut lists, &self.scene, id.0)?;
            if !near.contains_key(&id.0) {
                let n = lists[&id.0].len() as u32;
                let v = (0..n).map(|k| self.scene.world.parent_of((id.0, k)).is_some_and(|p| p.0 == id.0)).collect();
                near.insert(id.0, v);
            }
            // The stand-in waits for all its children, so it has to expect one fewer.
            if let Some(p) = self.scene.world.parent_of(*id) {
                list(&mut lists, &self.scene, p.0)?;
                let n = &mut lists.get_mut(&p.0).unwrap()[p.1 as usize].num_children;
                *n = n.saturating_sub(1);
            }
        }
        for (m, i) in ids {
            let (l, near) = (lists.get_mut(&m).unwrap(), near.get_mut(&m).unwrap());
            l.remove(i as usize);
            near.remove(i as usize);
            // Numbers after the gap move down one, for anything in this map that points at them.
            for (e, _) in l.iter_mut().zip(near.iter()).filter(|(e, n)| **n && e.parent_index > i as i32) {
                e.parent_index -= 1;
            }
        }
        self.change(label, lists, vec![])
    }

    fn duplicate(&mut self) -> Result<(), String> {
        let e = self.main().ok_or("Select something first")?;
        let gap = self.scene.radius(e.archetype).min(5.0);
        let r = rotate(back(self.origin().1), self.cam.axes().1);
        let label = format!("Duplicate {}", self.what());
        let ids = self.selected.clone();
        if let Some(h) = self.inside {
            let n = self.mlos[&h.mlo].now.entities.len() as u32;
            self.rework(label, |m, objects| {
                for id in &ids {
                    let o = &objects[id.1 as usize];
                    let mut entity = o.entity.clone();
                    (0..3).for_each(|i| entity.position[i] += r[i] * gap);
                    // A door's copy isn't the door.
                    let rooms = if o.rooms.is_empty() { vec![guess(&m.rooms, entity.position)] } else { o.rooms.clone() };
                    objects.push(Object { entity, rooms, portals: vec![] });
                }
                Ok(())
            })?;
            self.selected = (0..ids.len() as u32).map(|i| (h.mlo, n + i)).collect();
            return Ok(());
        }
        let (mut lists, mut new): (HashMap<u32, Vec<Entity>>, Vec<Id>) = (HashMap::new(), vec![]);
        for (m, i) in ids {
            if !lists.contains_key(&m) {
                lists.insert(m, self.scene.world.map(m).ok_or("That map isn't loaded")?.entities.clone());
            }
            let list = lists.get_mut(&m).unwrap();
            let mut e = list.get(i as usize).ok_or("Select something first")?.clone();
            // The copy stands alone: the original's distant version only covers the original.
            (e.parent_index, e.num_children, e.flags, e.guid) = (-1, 0, e.flags & !LOD_IN_PARENT_MAP, 0);
            if e.lod_level == 0 {
                e.lod_level = 5;
            }
            (0..3).for_each(|i| e.position[i] += r[i] * gap);
            list.push(e);
            new.push((m, list.len() as u32 - 1));
        }
        self.change(label, lists, new)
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
        self.put(&vec![(h, Content::Map(y))]);
        self.target = Some(h);
        Ok(h)
    }

    /// The map new objects go in, made if there isn't one.
    fn target_map(&mut self) -> Result<u32, String> {
        if let Some(m) = self.target {
            return Ok(m);
        }
        let free = (1..).map(|i| format!("my_map_{i}")).find(|n| !self.docs.contains_key(&name_hash(n)) && self.scene.lib.dir.find(Kind::Ymap, name_hash(n)).is_none()).unwrap();
        self.new_map(&free)
    }

    /// Put a new object where the pointer is: on whatever's there, or ten metres ahead.
    fn place(&mut self, archetype: u32, dir: [f32; 3]) -> Result<(), String> {
        let far = self.scene.pick(self.cam.eye, dir, None).map_or(10.0, |h| h.1);
        let mut at: [f32; 3] = std::array::from_fn(|i| self.cam.eye[i] + dir[i] * far);
        at[2] -= self.floor(archetype);
        let a = self.scene.world.archetypes.get(&archetype);
        let lod = a.map_or(200.0, |a| a.lod_dist).clamp(30.0, 3000.0);
        let is_mlo = a.is_some_and(|a| !a.mlo_entities.is_empty() || !a.rooms.is_empty());
        let label = format!("Place {}", self.label(archetype));
        if let Some(h) = self.inside {
            if is_mlo {
                return Err("An interior can't go inside another one".into());
            }
            let e = Entity::new(archetype, self.local(at), lod);
            let n = self.mlos[&h.mlo].now.entities.len() as u32;
            self.rework(label, |m, objects| {
                objects.push(Object { rooms: vec![guess(&m.rooms, e.position)], portals: vec![], entity: e });
                Ok(())
            })?;
            self.selected = vec![(h.mlo, n)];
            return Ok(());
        }
        let m = self.target_map()?;
        let mut list = self.scene.world.map(m).ok_or("That map isn't loaded")?.entities.clone();
        list.push(Entity { is_mlo, ..Entity::new(archetype, at, lod) });
        let id = (m, list.len() as u32 - 1);
        self.change(label, HashMap::from([(m, list)]), vec![id])
    }

    // ---- interiors

    /// Work on what's inside the selected interior.
    fn enter(&mut self) -> Result<(), String> {
        if self.inside.is_some() {
            return Ok(());
        }
        let id = *self.selected.last().ok_or("Select an interior first")?;
        let e = self.entity(id).ok_or("Select an interior first")?;
        let m = e.archetype;
        if !e.is_mlo {
            return Err("That isn't an interior. Select an MLO to go inside it.".into());
        }
        if !self.mlos.contains_key(&m) {
            let (a, source, now) = self.scene.lib.interior(m)?;
            let dir = &self.scene.lib.dir;
            let now = Arc::new(now);
            self.mlos.insert(m, Inside { name: dir.label(m), file: dir.label(a.name), source, saved: Some(now.clone()), now, path: dir.loose_path(&a).map(Path::to_path_buf), solid: None });
        }
        // Keeps its map from streaming out while we're in it.
        self.open_doc(id.0)?;
        self.inside = Some(Host { id, mlo: m });
        (self.selected, self.piece, self.placing) = (vec![], None, None);
        self.show(m);
        self.say(format!("Inside {}. New objects go in it. Press Escape to go back out.", self.label(m)));
        Ok(())
    }
    fn leave(&mut self) {
        if let Some(h) = self.inside.take() {
            (self.selected, self.piece) = (vec![h.id], None);
        }
    }

    fn new_mlo(&mut self, name: &str) -> Result<(), String> {
        self.leave();
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() || name.len() > 55 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return Err("Use letters, numbers, dashes and underscores for its name".into());
        }
        let h = name_hash(&name);
        if self.scene.world.archetypes.contains_key(&h) || self.mlos.contains_key(&h) {
            return Err(format!("There's already something called {name}"));
        }
        let file = format!("{name}_types");
        let source = mlo::blank(&file, &[], Some(&name)).map_err(|e| e.to_string())?;
        let mut m = mlo::read_mlos(&source).map_err(|e| e.to_string())?.remove(0);
        // One room with a doorway, to change from there.
        m.rooms = vec![Room::new("limbo", [[0.0; 3]; 2]), Room::new("main", [[-4.0, -4.0, 0.0], [4.0, 4.0, 3.0]])];
        m.portals = vec![Portal { from: 1, to: 0, flags: 0, mirror_priority: 0, opacity: 0, audio_occlusion: 0, corners: opening([0.0, 4.0, 0.0], 1.2, 2.2, 0.0), objects: vec![] }];
        interior::join(&self.scene.lib, &mut m, vec![]);
        let map = self.target_map()?;
        let far = m.lod_dist + interior::radius(&m);
        self.mlos.insert(h, Inside { name: name.clone(), file, source, saved: None, now: Arc::new(m), path: None, solid: None });
        self.show(h);
        // On the ground ahead, or level with our feet.
        let f = self.cam.axes().0;
        let ahead = self.scene.pick(self.cam.eye, f, None).map_or(9.0, |p| p.1.min(40.0));
        let at = std::array::from_fn(|i| self.cam.eye[i] + f[i] * ahead);
        let mut list = self.scene.world.map(map).ok_or("That map isn't loaded")?.entities.clone();
        list.push(Entity { is_mlo: true, ..Entity::new(h, at, far) });
        let id = (map, list.len() as u32 - 1);
        self.change(format!("Make {name}"), HashMap::from([(map, list)]), vec![id])?;
        self.scene.world.refresh();
        self.enter()?;
        self.say(format!("Made {name}, with one room and a doorway. Place walls and floors from Models."));
        Ok(())
    }

    fn drop_piece(&mut self, p: Piece) -> Result<(), String> {
        match p {
            Piece::Room(0) => return Err("Every interior needs limbo, which stands for the outside".into()),
            Piece::Room(i) => {
                if self.mlo().is_some_and(|m| !m.now.sets.is_empty()) {
                    return Err("This interior has optional sets of objects tied to its rooms by number, so its rooms can't be taken out".into());
                }
                self.rework("Delete room", |m, objects| {
                    m.rooms.remove(i);
                    let lost: Vec<bool> = m.portals.iter().map(|p| p.from as usize == i || p.to as usize == i).collect();
                    for o in objects.iter_mut() {
                        o.rooms.retain(|r| *r != i);
                        o.rooms.iter_mut().filter(|r| **r > i).for_each(|r| *r -= 1);
                        renumber(&mut o.portals, &lost);
                    }
                    let mut at = 0..;
                    m.portals.retain(|_| !lost[at.next().unwrap()]);
                    for n in m.portals.iter_mut().flat_map(|p| [&mut p.from, &mut p.to]).filter(|n| **n as usize > i) {
                        *n -= 1;
                    }
                    home(&m.rooms, objects);
                    Ok(())
                })?
            }
            Piece::Portal(i) => self.rework("Delete portal", |m, objects| {
                m.portals.remove(i);
                let lost: Vec<bool> = (0..=m.portals.len()).map(|k| k == i).collect();
                objects.iter_mut().for_each(|o| renumber(&mut o.portals, &lost));
                home(&m.rooms, objects);
                Ok(())
            })?,
        }
        self.piece = None;
        Ok(())
    }

    fn add_room(&mut self) -> Result<(), String> {
        let eye = self.local(self.cam.eye);
        let picked: Vec<usize> = self.selected.iter().map(|id| id.1 as usize).collect();
        let lib = self.scene.lib.clone();
        let mut at = 0;
        self.rework("Add room", |m, objects| {
            let name = (m.rooms.len()..).map(|i| format!("room{i}")).find(|n| !m.rooms.iter().any(|r| r.name == *n)).unwrap();
            // Round what's selected, or where we're standing.
            let b = around(&lib, picked.iter().map(|i| &objects[*i].entity)).unwrap_or([[eye[0] - 2.5, eye[1] - 2.5, eye[2] - 1.7], [eye[0] + 2.5, eye[1] + 2.5, eye[2] + 1.3]]);
            m.rooms.push(Room::new(&name, b.map(|c| c.map(|v| (v * 100.0).round() / 100.0))));
            at = m.rooms.len() - 1;
            for i in picked {
                objects[i].rooms = vec![at];
            }
            Ok(())
        })?;
        (self.selected, self.piece) = (vec![], Some(Piece::Room(at)));
        Ok(())
    }

    /// A doorway where we're looking.
    fn add_portal(&mut self) -> Result<(), String> {
        let f = self.cam.axes().0;
        let far = self.scene.pick(self.cam.eye, f, None).map_or(3.0, |p| p.1.min(15.0));
        let (eye, hit) = (self.local(self.cam.eye), self.local(std::array::from_fn(|i| self.cam.eye[i] + f[i] * far)));
        let d = sub(hit, eye);
        // Square to the interior, because its walls usually are.
        let heading = ((-d[0]).atan2(d[1]).to_degrees() / 90.0).round() * 90.0;
        let mut at = 0;
        self.rework("Add portal", |m, _| {
            let from = match guess(&m.rooms, eye) {
                0 => 1.min(m.rooms.len() - 1),
                r => r,
            };
            if from == 0 {
                return Err("Add a room first".into());
            }
            let beyond: V3 = std::array::from_fn(|i| hit[i] + d[i] / interior::dot(d, d).sqrt().max(1e-3) * 0.5);
            let to = Some(guess(&m.rooms, beyond)).filter(|r| *r != from).unwrap_or(0);
            let base = [hit[0], hit[1], m.rooms[from].bounds[0][2]];
            let mut p = Portal { from: from as u32, to: to as u32, flags: 0, mirror_priority: 0, opacity: 0, audio_occlusion: 0, corners: opening(base, 1.2, 2.2, heading), objects: vec![] };
            face_out(&mut p, &m.rooms);
            m.portals.push(p);
            at = m.portals.len() - 1;
            Ok(())
        })?;
        (self.selected, self.piece) = (vec![], Some(Piece::Portal(at)));
        Ok(())
    }

    fn set_piece(&mut self, m: &Value) -> Result<(), String> {
        let p = self.piece.ok_or("Pick a room or portal first")?;
        let (field, part) = (m["field"].as_str().unwrap_or(""), m["part"].as_u64().unwrap_or(0).min(2) as usize);
        let number = m["value"].as_f64().map(|v| v as f32).filter(|v| v.is_finite() && v.abs() < 20_000.0);
        let text = m["value"].as_str().unwrap_or("").trim().to_string();
        let need = || number.ok_or_else(|| "That isn't a number".to_string());
        let lib = self.scene.lib.clone();
        self.rework(if matches!(p, Piece::Room(_)) { "Change room" } else { "Change portal" }, |m, objects| {
            match p {
                Piece::Room(i) => {
                    let names: Vec<String> = m.rooms.iter().map(|r| r.name.to_ascii_lowercase()).collect();
                    let r = &mut m.rooms[i];
                    match field {
                        "name" => {
                            if i == 0 {
                                return Err("The outside is always called limbo".into());
                            }
                            if text.is_empty() || text.len() > 60 || !text.is_ascii() || names.iter().enumerate().any(|(k, n)| k != i && *n == text.to_ascii_lowercase()) {
                                return Err("Each room needs its own name, in plain letters".into());
                            }
                            r.name = text;
                        }
                        "timecycle" => r.timecycle = if text.is_empty() { 0 } else { hash(&text) },
                        "flags" => r.flags = need()?.max(0.0) as u32,
                        "min" | "max" => {
                            r.bounds[(field == "max") as usize][part] = need()?;
                            if r.bounds[0][part] >= r.bounds[1][part] {
                                return Err("The highest corner has to be above the lowest".into());
                            }
                        }
                        "fit" => {
                            r.bounds = around(&lib, objects.iter().filter(|o| o.rooms.contains(&i)).map(|o| &o.entity)).ok_or("There's nothing in it to fit round")?;
                        }
                        _ => return Err(format!("Rooms don't have {field}")),
                    }
                }
                Piece::Portal(i) => {
                    let rooms = m.rooms.clone();
                    let p = &mut m.portals[i];
                    let (mut at, mut w, mut h, mut turn) = measure(&p.corners);
                    match field {
                        "from" | "to" => {
                            let r = need()? as usize;
                            if r >= rooms.len() || r as u32 == if field == "from" { p.to } else { p.from } {
                                return Err("A portal joins two different rooms".into());
                            }
                            *(if field == "from" { &mut p.from } else { &mut p.to }) = r as u32;
                        }
                        "flags" => p.flags = need()?.max(0.0) as u32,
                        "flip" => p.corners.reverse(),
                        "position" => at[part] = need()?,
                        "width" => w = need()?,
                        "height" => h = need()?,
                        "heading" => turn = need()?,
                        _ => return Err(format!("Portals don't have {field}")),
                    }
                    if ["position", "width", "height", "heading"].contains(&field) {
                        if w < 0.05 || h < 0.05 {
                            return Err("It has to be big enough to see through".into());
                        }
                        p.corners = opening(at, w, h, turn);
                    }
                    if field != "flip" {
                        face_out(p, &rooms);
                    }
                }
            }
            Ok(())
        })
    }

    /// Say which room or portal the selected objects belong to.
    fn belong(&mut self, m: &Value) -> Result<(), String> {
        let ids: Vec<usize> = self.selected.iter().map(|id| id.1 as usize).collect();
        let (room, portal) = (m["room"].as_u64().map(|v| v as usize), m["portal"].as_u64().map(|v| v as usize));
        self.rework("Sort into rooms", |m, objects| {
            if room.is_some_and(|r| r >= m.rooms.len()) || portal.is_some_and(|p| p >= m.portals.len()) {
                return Err("That room isn't there".into());
            }
            for i in ids {
                let o = &mut objects[i];
                match (room, portal) {
                    (Some(r), _) => (o.rooms, o.portals) = (vec![r], vec![]),
                    (_, Some(p)) => (o.rooms, o.portals) = (vec![], vec![p]),
                    _ => (o.rooms, o.portals) = (vec![guess(&m.rooms, o.entity.position)], vec![]),
                }
            }
            Ok(())
        })
    }

    /// Start working out collision for the interior we're in. It takes a while, so it's done
    /// on other threads and picked up by `tick`.
    fn make_solid(&mut self, all: bool) -> Result<(), String> {
        let h = self.inside.ok_or("Go into an interior first")?;
        if self.making.is_some() {
            return Err("Still making the last one".into());
        }
        let (lib, m) = (self.scene.lib.clone(), self.mlos[&h.mlo].now.clone());
        let (tx, rx) = channel();
        std::thread::spawn(move || drop(tx.send(interior::make_solid(&lib, &m.entities, &m.rooms, all))));
        self.making = Some((h.mlo, rx));
        Ok(())
    }

    /// Pick up anything that's finished in the background.
    pub fn tick(&mut self) {
        let Some((m, r)) = self.making.as_ref().and_then(|(m, rx)| match rx.try_recv() {
            Ok(r) => Some((*m, r)),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some((*m, Err("Something went wrong making the collision".into()))),
            Err(_) => None,
        }) else { return };
        self.making = None;
        match r {
            Err(e) => self.complain(e),
            Ok(made) if made.polys.is_empty() => self.say(if made.solid > 0 { "Everything in it is solid already" } else { "There's nothing in it to make solid" }),
            Ok(made) => {
                let told = made.tell();
                let polys = Arc::new(made.polys);
                if let Some(d) = self.mlos.get_mut(&m) {
                    d.solid = Some(polys.clone());
                }
                self.scene.show_solid(m, Some(polys));
                self.scene.solid_view = true;
                self.say(format!("Collision made: {told}. Save to keep it."));
            }
        }
    }
    pub fn busy(&self) -> bool {
        self.making.is_some()
    }

    /// Height of a model's underside above its origin.
    fn floor(&self, archetype: u32) -> f32 {
        self.scene.world.archetypes.get(&archetype).map(|a| a.bounds[0][2]).filter(|z| *z != 0.0).or_else(|| self.scene.model(archetype).map(|m| m.bounds[0][2])).unwrap_or(0.0)
    }

    fn drop_to_ground(&mut self) -> Result<(), String> {
        if self.main().is_none() {
            return Err("Select something first".into());
        }
        let ids = self.selected.clone();
        let (host, taken): (Option<Id>, std::collections::HashSet<Id>) = (self.inside.map(|h| h.id), ids.iter().copied().collect());
        let mut moved: HashMap<Id, V3> = HashMap::new();
        for id in &ids {
            let e = self.entity(*id).ok_or("Select something first")?;
            let under = self.floor(e.archetype) * e.scale_z;
            let mut from = self.global(e.position);
            from[2] += under + 0.5;
            let others = |v: &mapsmith_core::world::Visible| match host {
                Some(h) => v.source != h || !taken.contains(&(ids[0].0, v.part)),
                None => !taken.contains(&v.source),
            };
            if let Some((_, d)) = self.scene.pick_from(from, [0.0, 0.0, -1.0], others) {
                from[2] -= d + under;
                moved.insert(*id, self.local(from));
            }
        }
        if moved.is_empty() {
            return Err("There's nothing underneath".into());
        }
        self.tweak("Drop", |id, e| if let Some(p) = moved.get(&id) { e.position = *p })
    }

    fn focus(&mut self) {
        let all: Vec<(V3, f32)> = self.selected.iter().filter_map(|id| self.entity(*id)).map(|e| (self.global(e.position), self.scene.radius(e.archetype) * e.scale_xy.abs().max(e.scale_z.abs()))).collect();
        let (at, r) = if all.is_empty() {
            let Some(m) = self.mlo() else { return };
            let b = match self.piece {
                Some(Piece::Room(i)) if i > 0 => m.now.rooms[i].bounds,
                Some(Piece::Portal(i)) => { let c = middle(&m.now.portals[i].corners); [c.map(|v| v - 1.5), c.map(|v| v + 1.5)] }
                _ => m.now.bounds,
            };
            let d = sub(b[1], b[0]);
            (self.global(middle(&b)), interior::dot(d, d).sqrt() / 2.0)
        } else {
            let mid = middle(&all.iter().map(|a| a.0).collect::<Vec<_>>());
            (mid, all.iter().map(|(p, r)| { let d = sub(*p, mid); interior::dot(d, d).sqrt() + r }).fold(0.0, f32::max))
        };
        let f = self.cam.axes().0;
        self.cam.eye = std::array::from_fn(|i| at[i] - f[i] * (r * 2.6 + 1.0));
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

    /// Save every changed map and interior.
    pub fn save(&mut self) -> Result<Vec<Ask>, String> {
        let rooms: Vec<u32> = self.mlos.iter().filter(|m| Self::altered(m.1)).map(|m| *m.0).collect();
        // A map says how many ways out its interiors have, so it goes along when that changes.
        let mut todo: Vec<u32> = self.docs.keys().copied().filter(|m| self.changed(*m)).collect();
        for m in &rooms {
            let d = &self.mlos[m];
            if d.saved.as_ref().map(|s| exits(s)) != Some(exits(&d.now)) {
                let hosts: Vec<u32> = self.scene.world.loaded().filter(|(h, y)| !todo.contains(h) && y.entities.iter().any(|e| e.is_mlo && e.archetype == *m)).map(|h| h.0).collect();
                for h in hosts {
                    self.open_doc(h)?;
                    todo.push(h);
                }
            }
        }
        if todo.is_empty() && rooms.is_empty() {
            self.say("Nothing to save");
            return Ok(vec![]);
        }
        // The game's own folder is for the game. Edits belong in a resource or mod folder.
        let game = fs::read_dir(&self.root).is_ok_and(|d| d.flatten().any(|e| e.file_name().eq_ignore_ascii_case("GTA5.exe")));
        let loose = |p: &Option<PathBuf>| p.clone().filter(|p| !game || !p.starts_with(&self.root));
        let folder = if todo.iter().any(|m| loose(&self.docs[m].path).is_none()) || rooms.iter().any(|m| loose(&self.mlos[m].path).is_none()) {
            let Some(f) = self.save_to.clone() else { return Ok(vec![Ask::SaveFolder]) };
            if game && f.canonicalize().ok().zip(self.root.canonicalize().ok()).is_some_and(|(f, r)| f.starts_with(r)) {
                self.save_to = None;
                return Err("Choose a folder outside your GTA V folder, so the game's own files stay as they are".into());
            }
            Some(f)
        } else {
            None
        };
        let at = |own: &Option<PathBuf>, name: String| loose(own).unwrap_or_else(|| folder.as_ref().expect("a folder was asked for").join("stream").join(name));

        // Build and check every file before writing any.
        let mut files: Vec<(PathBuf, Vec<u8>)> = vec![];
        for m in &rooms {
            let d = &self.mlos[m];
            let fail = |e: mapsmith_core::Error| format!("{}: {e}", d.name);
            let types = at(&d.path, format!("{}.ytyp", d.file));
            if let Some(polys) = &d.solid {
                let r = bounds::write(polys).map_err(fail)?;
                let bytes = r.to_bytes().map_err(fail)?;
                let back = Resource::parse(&bytes).and_then(|r| bounds::read_ybn(&r)).map_err(fail)?;
                if back.is_empty() {
                    return Err(format!("{}: the collision didn't read back, so it wasn't kept", d.name));
                }
                files.push((types.with_file_name(format!("{}.ybn", d.name)), bytes));
            }
            let bytes = mlo::write(&d.source, &d.now).and_then(|r| r.to_bytes()).map_err(fail)?;
            mlo::verify(&bytes, &d.now).map_err(fail)?;
            files.push((types, bytes));
        }
        for m in &todo {
            let d = &self.docs[m];
            let fail = |e: mapsmith_core::Error| format!("{}: {e}", d.name);
            let now = self.scene.world.map(*m).unwrap();
            let mut r = mapedit::write(&d.source, &now.entities, |a| self.scene.radius(a)).map_err(fail)?;
            for (k, i) in &self.mlos {
                mapedit::set_exits(&mut r, *k, exits(&i.now)).map_err(fail)?;
            }
            let bytes = r.to_bytes().map_err(fail)?;
            mapedit::verify(&bytes, &now.entities).map_err(fail)?;
            files.push((at(&d.path, format!("{}.ymap", d.name)), bytes));
        }
        for (path, bytes) in &files {
            write_safely(path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        for m in &todo {
            let now = self.scene.world.map(*m).unwrap().clone();
            self.docs.get_mut(m).unwrap().saved = Some(now);
        }
        for m in &rooms {
            let d = self.mlos.get_mut(m).unwrap();
            (d.saved, d.solid) = (Some(d.now.clone()), None);
        }
        if let Some((p, b)) = folder.and_then(|f| interior::manifest(&f, !rooms.is_empty()).filter(|m| !m.0.exists() || !rooms.is_empty())) {
            write_safely(&p, &b).map_err(|e| format!("{}: {e}", p.display()))?;
        }
        let mut at: Vec<String> = files.iter().filter_map(|p| Some(p.0.parent()?.display().to_string())).collect();
        at.sort();
        at.dedup();
        let at = at.join(" and ");
        self.say(format!("Saved {} to {at}", if files.len() == 1 { files[0].0.file_name().unwrap().to_string_lossy().into_owned() } else { format!("{} files", files.len()) }));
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
        let number_of = |k: &str| m[k].as_u64().map(|v| v as u32);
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
                    if self.selected.is_empty() && self.piece.is_none() {
                        self.leave();
                    }
                    (self.selected, self.piece) = (vec![], None);
                }
            }
            "select" => {
                let id = self.inside.map(|h| h.mlo).or(number_of("map")).zip(number_of("index")).filter(|id| self.entity(*id).is_some());
                self.choose(id, m["add"] == true);
                if m["focus"] == true {
                    self.focus();
                }
            }
            "enter" => self.enter()?,
            "leave" => self.leave(),
            "new_mlo" => self.new_mlo(text("name"))?,
            "piece" => {
                let i = m["index"].as_u64().unwrap_or(0) as usize;
                let p = if text("kind") == "portal" { Piece::Portal(i) } else { Piece::Room(i) };
                self.piece = Some(p).filter(|p| Some(*p) != self.piece);
                self.selected.clear();
                self.tidy();
            }
            "add_room" => self.add_room()?,
            "add_portal" => self.add_portal()?,
            "set_piece" => self.set_piece(m)?,
            "belong" => self.belong(m)?,
            "make_solid" => self.make_solid(m["all"] == true)?,
            "solid_view" => self.scene.solid_view = !self.scene.solid_view,
            "new_map" => {
                self.new_map(text("name"))?;
                self.say(format!("Made {}. New objects go into it.", text("name").trim().to_ascii_lowercase()));
            }
            "target" => self.target = number_of("map").filter(|m| self.scene.world.map(*m).is_some()),
            "place" => self.placing = number_of("model"),
            "place_ahead" => {
                let f = self.cam.axes().0;
                self.place(number_of("model").ok_or("No model")?, f)?;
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
                    "position" => self.tweak("Move", |_, e| e.position[i] = v)?,
                    "rotation" => self.tweak("Turn", |_, e| {
                        let mut d = gizmo::to_degrees(e.rotation);
                        d[i] = v;
                        e.rotation = gizmo::from_degrees(d);
                    })?,
                    "scale" => {
                        if v <= 0.0 {
                            return Err("Scale has to be more than 0".into());
                        }
                        self.tweak("Scale", |_, e| if i == 2 { e.scale_z = v } else { e.scale_xy = v })?
                    }
                    "lod" => self.tweak("Set draw distance of", |_, e| e.lod_dist = v.max(0.0))?,
                    _ => {}
                }
            }
            "swap" => {
                let h = name_hash(text("name").trim());
                if !self.scene.world.archetypes.contains_key(&h) {
                    return Err(format!("There's no model called {}", text("name").trim()));
                }
                if self.selected.iter().filter_map(|id| self.entity(*id)).any(|e| e.is_mlo) || self.scene.world.archetypes.get(&h).is_some_and(|a| !a.rooms.is_empty()) {
                    return Err("Interiors can't be swapped for models, or the other way about".into());
                }
                self.tweak("Swap model to", |_, e| e.archetype = h)?
            }
            "find" => self.found = self.find(text("in"), text("text"), number_of("map")),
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
                    hits.push((n, json!({ "model": a.name, "note": if a.mlo_entities.is_empty() && a.rooms.is_empty() { "" } else { "interior" } })));
                }
            }
            // Your own come first.
            let mine: std::collections::HashSet<u32> = self.scene.lib.layers.iter().flat_map(|l| l.models.iter().copied()).collect();
            let theirs = |v: &Value| !mine.contains(&(v["model"].as_u64().unwrap_or(0) as u32));
            hits.sort_by(|a, b| (theirs(&a.1), a.0.len(), &a.0).cmp(&(theirs(&b.1), b.0.len(), &b.0)));
        } else if let Some(list) = if kind == "inside" { self.mlo().map(|m| &m.now.entities) } else { map.and_then(|m| self.scene.world.map(m)).map(|y| &y.entities) } {
            for (i, e) in list.iter().enumerate() {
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
        let r2 = |v: &[f32]| v.iter().map(|x| (*x as f64 * 1000.0).round() / 1000.0 + 0.0).collect::<Vec<f64>>();
        let selected = self.selected.last().and_then(|id| Some((id, self.entity(*id)?))).map(|(id, e)| {
            let a = world.archetypes.get(&e.archetype);
            let i = id.1;
            let inside = self.mlo().map(|m| &m.now);
            json!({
                "map": id.0, "index": i, "name": self.label(e.archetype), "mapName": if let Some(m) = self.mlo() { m.name.clone() } else { self.map_label(id.0) }, "count": self.selected.len(),
                "position": e.position, "rotation": gizmo::to_degrees(e.rotation).map(|d| (d * 100.0).round() / 100.0 + 0.0), "scale": [e.scale_xy, e.scale_z], "lod": e.lod_dist,
                "kind": match (e.is_mlo, e.lod_level) { (true, _) => "Interior", (_, 0 | 5) => "Object", _ => "Distant stand-in" }, "mlo": e.is_mlo,
                "textures": a.map(|a| self.label(a.texture_dictionary)),
                "rooms": a.map(|a| a.rooms.clone()),
                "room": inside.and_then(|m| m.rooms.iter().position(|r| r.objects.contains(&i))),
                "portal": inside.and_then(|m| m.portals.iter().position(|p| p.objects.contains(&i))),
            })
        });
        let inside = self.mlo().map(|d| {
            let m = &d.now;
            json!({
                "name": d.name, "objects": m.entities.len(), "making": self.busy(),
                "solid": d.solid.is_some() || self.scene.lib.dir.find(Kind::Ybn, name_hash(&d.name)).is_some(),
                "rooms": m.rooms.iter().map(|r| json!({ "name": r.name, "min": r2(&r.bounds[0]), "max": r2(&r.bounds[1]), "objects": r.objects.len(), "flags": r.flags, "timecycle": if r.timecycle == 0 { String::new() } else { self.label(r.timecycle) } })).collect::<Vec<_>>(),
                "portals": m.portals.iter().map(|p| {
                    let (at, w, h, turn) = measure(&p.corners);
                    // Only doorways that stand up straight can be given by these numbers.
                    let upright = p.corners.len() == 4 && opening(at, w, h, turn).iter().all(|a| p.corners.iter().any(|b| { let d = sub(*a, *b); interior::dot(d, d) < 1e-4 }));
                    json!({ "from": p.from, "to": p.to, "objects": p.objects.len(), "flags": p.flags, "position": r2(&at), "width": r2(&[w])[0], "height": r2(&[h])[0], "heading": r2(&[turn])[0], "upright": upright })
                }).collect::<Vec<_>>(),
                "piece": self.piece.map(|p| match p { Piece::Room(i) => json!(["room", i]), Piece::Portal(i) => json!(["portal", i]) }),
                "check": interior::cross_check(m),
            })
        });
        let e = self.cam.eye;
        let t = &self.scene.times;
        let times = [t.receive, t.choose, t.cull, t.draw].map(|t| (t * 10.0).round() / 10.0);
        json!({
            "maps": maps.iter().take(300).map(|m| &m.2).collect::<Vec<_>>(), "mapCount": maps.len(),
            "selected": selected, "inside": inside, "solidView": self.scene.solid_view,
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

    /// What the handles are on: the last thing selected, or the room or portal picked.
    pub fn pivot(&self) -> Option<(V3, Q)> {
        let (at, q) = match (self.main(), self.mlo(), self.piece) {
            (Some(e), _, _) => (e.position, e.rotation),
            (None, Some(m), Some(Piece::Room(i))) if i > 0 => (middle(&m.now.rooms[i].bounds), [0.0, 0.0, 0.0, 1.0]),
            (None, Some(m), Some(Piece::Portal(i))) => (middle(&m.now.portals[i].corners), [0.0, 0.0, 0.0, 1.0]),
            _ => return None,
        };
        Some((self.global(at), quat_mul(self.origin().1, q)))
    }
    fn center(&self) -> Option<V3> {
        self.pivot().map(|p| sub(p.0, self.cam.eye))
    }

    /// Returns true if a handle was grabbed.
    pub fn press(&mut self, x: f32, y: f32, aspect: f32) -> bool {
        let dir = self.cam.ray(x, y, aspect);
        if self.placing.is_some() {
            return false;
        }
        let (Some(c), Some((at, q))) = (self.center(), self.pivot()) else { return false };
        let Some(h) = gizmo::hit(self.tool, c, dir) else { return false };
        let before: Result<Snapshot, String> = if let Some(h) = self.inside {
            Ok(vec![(h.mlo, Content::Mlo(self.mlos[&h.mlo].now.clone()))])
        } else {
            let mut maps: Vec<u32> = self.selected.iter().map(|id| id.0).collect();
            maps.sort();
            maps.dedup();
            maps.into_iter().map(|m| Ok((m, Content::Map(self.open_doc(m)?)))).collect()
        };
        match before {
            Ok(b) => self.drag = Drag::new(h, c, at, q, dir).map(|d| (d, b)),
            Err(e) => self.complain(e),
        }
        true
    }

    pub fn moved(&mut self, x: f32, y: f32, aspect: f32) {
        if let Some(f) = &mut self.frame {
            f[1] = (x, y);
            return;
        }
        let dir = self.cam.ray(x, y, aspect);
        let Some((d, before)) = &self.drag else {
            self.hot = self.center().and_then(|c| gizmo::hit(self.tool, c, dir)).filter(|_| self.placing.is_none());
            return;
        };
        let Some((to, q)) = d.update(dir, self.snap) else { return };
        // Everything selected goes along, turning about the one with the handles.
        let (from, origin) = (d.position, self.origin());
        let spin = quat_mul(q, back(d.rotation));
        let carry = |p: V3| -> V3 {
            let v = rotate(spin, sub(p, from));
            std::array::from_fn(|i| to[i] + v[i])
        };
        if let (Some(h), Some((_, Content::Mlo(old)))) = (self.inside, before.first()) {
            let out = |p: V3| { let v = rotate(origin.1, p); std::array::from_fn(|i| origin.0[i] + v[i]) };
            let into = |p: V3| rotate(back(origin.1), sub(p, origin.0));
            let mut m = (**old).clone();
            if self.selected.is_empty() {
                match self.piece {
                    Some(Piece::Room(i)) => {
                        let d = sub(into(to), into(from));
                        m.rooms[i].bounds = m.rooms[i].bounds.map(|c| std::array::from_fn(|k| c[k] + d[k]));
                    }
                    Some(Piece::Portal(i)) => m.portals[i].corners.iter_mut().for_each(|c| *c = into(carry(out(*c)))),
                    None => {}
                }
            }
            for id in &self.selected {
                let e = &mut m.entities[id.1 as usize];
                e.position = into(carry(out(e.position)));
                e.rotation = quat_mul(back(origin.1), quat_mul(spin, quat_mul(origin.1, e.rotation)));
            }
            self.mlos.get_mut(&h.mlo).unwrap().now = Arc::new(m);
            self.show(h.mlo);
        } else {
            for id in &self.selected {
                let Some(e) = before.iter().find(|b| b.0 == id.0).and_then(|b| if let Content::Map(y) = &b.1 { y.entities.get(id.1 as usize) } else { None }) else { continue };
                let (p, r) = (carry(e.position), quat_mul(spin, e.rotation));
                self.scene.world.adjust(*id, |e| (e.position, e.rotation) = (p, r));
            }
        }
    }

    pub fn release(&mut self) {
        let Some((_, before)) = self.drag.take() else { return };
        let label = format!("{} {}", if self.tool == Tool::Rotate { "Turn" } else { "Move" }, match (self.selected.is_empty(), self.piece) {
            (true, Some(Piece::Room(_))) => "room".into(),
            (true, _) => "portal".into(),
            _ => self.what(),
        });
        if let (Some(h), Some((_, Content::Mlo(old)))) = (self.inside, before.first()) {
            let now = self.mlos[&h.mlo].now.clone();
            if !Arc::ptr_eq(&now, old) {
                self.commit(h, label, old.clone(), (*now).clone(), None);
            }
            return;
        }
        let (mut a, mut b): (Snapshot, Snapshot) = (vec![], vec![]);
        for (m, old) in before {
            let Some(now) = self.scene.world.map(m).cloned() else { continue };
            self.scene.edited.insert(m, now.clone());
            let now = Content::Map(now);
            if !now.same(&old) {
                a.push((m, old));
                b.push((m, now));
            }
        }
        if !a.is_empty() {
            self.push(Step { label, before: a, after: b, selected: [self.selected.clone(), self.selected.clone()], inside: None });
        }
    }

    fn choose(&mut self, id: Option<Id>, add: bool) {
        let Some(id) = id else {
            if !add {
                self.selected.clear();
            }
            return;
        };
        self.piece = None;
        if !add {
            self.selected = vec![id];
        } else if let Some(i) = self.selected.iter().position(|s| *s == id) {
            self.selected.remove(i);
        } else {
            self.selected.push(id);
        }
    }

    /// A click that didn't turn into a drag. With `add`, it adds to what's selected.
    pub fn click(&mut self, x: f32, y: f32, aspect: f32, add: bool) {
        let dir = self.cam.ray(x, y, aspect);
        if let Some(p) = self.placing.take() {
            if let Err(e) = self.place(p, dir) {
                self.complain(e);
            }
            return;
        }
        let id = match self.inside {
            Some(h) => self.scene.pick_from(self.cam.eye, dir, |v| v.source == h.id && v.part != NONE).map(|(v, _)| (h.mlo, v.part)),
            None => self.scene.pick(self.cam.eye, dir, None).map(|h| h.0),
        };
        if id.is_none() {
            self.piece = None;
        }
        self.choose(id, add);
    }

    /// Start dragging out a box to select everything in it.
    pub fn frame(&mut self, x: f32, y: f32) {
        self.frame = Some([(x, y); 2]);
    }
    pub fn framed(&mut self, aspect: f32) {
        let Some([a, b]) = self.frame.take() else { return };
        let (x, y) = ((a.0.min(b.0), a.0.max(b.0)), (a.1.min(b.1), a.1.max(b.1)));
        let f = self.cam.axes().0;
        let mut found: Vec<Id> = vec![];
        for v in self.scene.seen() {
            let id = match self.inside {
                Some(h) if v.source == h.id && v.part != NONE => (h.mlo, v.part),
                None => v.source,
                _ => continue,
            };
            // Stand-ins cover whole blocks, and aren't what anyone means.
            if !matches!(self.entity(id).map(|e| e.lod_level), Some(0 | 5)) || interior::dot(sub(v.position, self.cam.eye), f) < 0.1 {
                continue;
            }
            let p = on_screen(&self.cam, v.position, aspect);
            if p.0 >= x.0 && p.0 <= x.1 && p.1 >= y.0 && p.1 <= y.1 && !self.selected.contains(&id) {
                found.push(id);
            }
        }
        found.sort();
        found.dedup();
        if found.len() > 2000 {
            return self.complain("That's more than 2,000 objects. Choose a smaller area.");
        }
        self.piece = None;
        self.selected.extend(found);
        self.say(format!("{} selected", self.selected.len()));
    }

    /// Outlines, handles, and an interior's rooms and portals.
    pub fn overlay(&self, aspect: f32) -> Vec<Dot> {
        const ORANGE: [u8; 4] = [255, 176, 46, 235];
        let mut out = vec![];
        let eye = self.cam.eye;
        let (origin, turn) = self.origin();
        if let Some(m) = self.mlo() {
            for (i, r) in m.now.rooms.iter().enumerate().skip(1) {
                let on = self.piece == Some(Piece::Room(i));
                gizmo::draw_box(&mut out, sub(origin, eye), turn, r.bounds, [1.0; 3], if on { ORANGE } else { [96, 176, 255, 110] });
            }
            for (i, p) in m.now.portals.iter().enumerate() {
                let color = if self.piece == Some(Piece::Portal(i)) { ORANGE } else { [110, 220, 130, 220] };
                let c: Vec<V3> = p.corners.iter().map(|c| sub(self.global(*c), eye)).collect();
                (0..c.len()).for_each(|k| gizmo::line(&mut out, c[k], c[(k + 1) % c.len()], 0.0016, color));
                // Which way it goes.
                let (n, mid) = (facing(&p.corners), middle(&p.corners));
                let l = interior::dot(n, n).sqrt().max(1e-6);
                gizmo::line(&mut out, sub(self.global(mid), eye), sub(self.global(std::array::from_fn(|i| mid[i] + n[i] / l * 0.5)), eye), 0.0016, color);
            }
        }
        for (k, id) in self.selected.iter().rev().take(300).enumerate() {
            let Some(e) = self.entity(*id) else { continue };
            let bounds = self.scene.model(e.archetype).map(|m| m.bounds).or_else(|| self.scene.world.archetypes.get(&e.archetype).map(|a| a.bounds));
            if let Some(b) = bounds {
                gizmo::draw_box(&mut out, sub(self.global(e.position), eye), quat_mul(turn, e.rotation), b, [e.scale_xy, e.scale_xy, e.scale_z], if k == 0 { ORANGE } else { [255, 176, 46, 140] });
            }
        }
        if let Some(c) = self.center() {
            gizmo::draw(&mut out, self.tool, c, self.hot);
        }
        if let Some([a, b]) = self.frame {
            let p = |x: f32, y: f32| self.cam.ray(x, y, aspect);
            let c = [p(a.0, a.1), p(b.0, a.1), p(b.0, b.1), p(a.0, b.1)];
            (0..4).for_each(|k| gizmo::line(&mut out, c[k], c[(k + 1) % 4], 0.0011, [255, 255, 255, 220]));
        }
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
