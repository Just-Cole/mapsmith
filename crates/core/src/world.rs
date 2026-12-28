//! The whole map: which .ymap files matter near the camera, and which version of each
//! object (full detail or a stand-in) to draw.

use crate::map::{Archetype, Entity, Ymap};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const ORPHAN: i32 = 5;
const LOD_IN_PARENT_MAP: u32 = 1 << 3;

/// What we keep about every map, loaded or not.
#[derive(Clone, Debug)]
pub struct MapInfo {
    pub name: u32,
    pub parent: u32,
    pub scripted: bool,
    pub extents: [[f32; 3]; 2],
}

/// One object to draw, in world space.
#[derive(Clone, Copy, Debug)]
pub struct Visible {
    /// A small number standing for the archetype. See `World::kinds`.
    pub kind: u32,
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 2],
    pub distance: f32,
    /// Map and entity number, to find it again when clicked.
    pub source: (u32, u32),
    /// Which object inside an interior, or NONE.
    pub part: u32,
}

/// What choosing needs to know about an entity, kept small because there are so many.
struct Node {
    position: [f32; 3],
    /// How far away it shows, and how close before its children take over.
    reach: f32,
    child_reach: f32,
    kind: u32,
    /// Children are `links[first..first + count]`.
    first: u32,
    count: u32,
    /// Fewer loaded than this and the stand-in stays.
    wanted: u32,
    parent: u32,
    source: (u32, u32),
    rotation: [f32; 4],
    scale: [f32; 2],
}
pub const NONE: u32 = u32::MAX;

/// An object inside an interior, relative to it.
struct Inside {
    position: [f32; 3],
    rotation: [f32; 4],
    scale: [f32; 2],
    reach: f32,
    kind: u32,
}

#[derive(Default)]
pub struct World {
    pub maps: HashMap<u32, MapInfo>,
    pub archetypes: HashMap<u32, Archetype>,
    /// Maps to keep loaded wherever the camera is.
    pub pinned: Vec<u32>,
    /// The interiors themselves that the last `select` went into.
    pub open: Vec<Visible>,
    loaded: HashMap<u32, Arc<Ymap>>,
    nodes: Vec<Node>,
    links: Vec<u32>,
    roots: Vec<u32>,
    start: HashMap<u32, usize>,
    /// Archetype name for each kind.
    pub kinds: Vec<u32>,
    kind_of: HashMap<u32, u32>,
    interiors: Vec<Option<Arc<Vec<Inside>>>>,
    stale: bool,
    /// Goes up whenever `select` could give a different answer from the same place.
    pub revision: u64,
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}
pub fn rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let c = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let u = [q[0], q[1], q[2]];
    let t = c(u, v).map(|x| x * 2.0);
    let w = c(u, t);
    std::array::from_fn(|i| v[i] + q[3] * t[i] + w[i])
}
pub fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

impl World {
    pub fn new(maps: HashMap<u32, MapInfo>, archetypes: HashMap<u32, Archetype>) -> Self {
        World { maps, archetypes, ..Default::default() }
    }

    /// Maps the camera is inside the streaming range of, plus their parents.
    pub fn wanted_maps(&self, eye: [f32; 3]) -> HashSet<u32> {
        let mut out = HashSet::new();
        let near = self.maps.values().filter(|m| !m.scripted && (0..3).all(|i| eye[i] >= m.extents[0][i] && eye[i] <= m.extents[1][i])).map(|m| m.name);
        for name in near.chain(self.pinned.iter().copied()) {
            let mut next = self.maps.get(&name);
            while let Some(m) = next.filter(|m| out.insert(m.name)) {
                next = self.maps.get(&m.parent);
            }
        }
        out
    }

    pub fn is_loaded(&self, map: u32) -> bool {
        self.loaded.contains_key(&map)
    }
    pub fn insert(&mut self, name: u32, map: Arc<Ymap>) {
        self.loaded.insert(name, map);
        self.stale = true;
    }
    /// Drop maps that aren't in `keep`.
    pub fn retain(&mut self, keep: &HashSet<u32>) {
        let n = self.loaded.len();
        self.loaded.retain(|k, _| keep.contains(k));
        self.stale |= n != self.loaded.len();
    }

    /// The small number for an archetype, given out as they're met.
    pub fn kind(&mut self, archetype: u32) -> u32 {
        if let Some(k) = self.kind_of.get(&archetype) {
            return *k;
        }
        let k = self.kinds.len() as u32;
        self.kinds.push(archetype);
        self.kind_of.insert(archetype, k);
        self.interiors.push(None);
        let inside = self.archetypes.get(&archetype).filter(|a| !a.mlo_entities.is_empty() || !a.rooms.is_empty()).map(|a| a.mlo_entities.clone());
        if let Some(list) = inside {
            self.fill(k, &list);
        }
        k
    }

    fn fill(&mut self, k: u32, list: &[Entity]) {
        let v = list
            .iter()
            .map(|e| Inside { position: e.position, rotation: e.rotation, scale: [e.scale_xy, e.scale_z], reach: self.reach(e).0, kind: self.kind(e.archetype) })
            .collect();
        self.interiors[k as usize] = Some(Arc::new(v));
    }

    /// Show an interior with these contents, whatever its file says.
    pub fn set_interior(&mut self, archetype: u32, list: &[Entity]) {
        let k = self.kind(archetype);
        self.fill(k, list);
        self.revision += 1;
    }

    /// The same, for something that may never have come up.
    pub fn kind_if_met(&self, archetype: u32) -> Option<u32> {
        self.kind_of.get(&archetype).copied()
    }

    /// Swap in new type definitions, keeping the loaded maps.
    pub fn redefine(&mut self, maps: HashMap<u32, MapInfo>, archetypes: HashMap<u32, Archetype>) {
        (self.maps, self.archetypes) = (maps, archetypes);
        self.kinds.clear();
        self.kind_of.clear();
        self.interiors.clear();
        self.stale = true;
    }
    /// Drop one map, so it's read again.
    pub fn forget(&mut self, map: u32) {
        self.stale |= self.loaded.remove(&map).is_some();
    }

    fn reach(&self, e: &Entity) -> (f32, f32) {
        let own = if e.lod_dist > 0.0 { e.lod_dist } else { self.archetypes.get(&e.archetype).map_or(100.0, |a| a.lod_dist) };
        (own, if e.child_lod_dist < 0.0 { own * 0.5 } else { e.child_lod_dist })
    }

    fn node(&mut self, source: (u32, u32), e: &Entity) -> Node {
        let (reach, child_reach) = self.reach(e);
        Node {
            position: e.position, reach, child_reach, kind: self.kind(e.archetype), first: 0, count: 0, wanted: e.num_children, parent: NONE, source,
            rotation: e.rotation, scale: [e.scale_xy, e.scale_z],
        }
    }

    /// Join entities to their stand-ins, which may be in the same map or its parent.
    fn link(&mut self) {
        self.stale = false;
        self.revision += 1;
        self.nodes.clear();
        self.roots.clear();
        self.start.clear();
        let mut maps: Vec<(u32, Arc<Ymap>)> = self.loaded.iter().map(|(k, v)| (*k, v.clone())).collect();
        maps.sort_by_key(|m| m.0);
        let mut nodes = Vec::with_capacity(maps.iter().map(|m| m.1.entities.len()).sum());
        for (name, m) in &maps {
            self.start.insert(*name, nodes.len());
            for (i, e) in m.entities.iter().enumerate() {
                nodes.push(self.node((*name, i as u32), e));
            }
        }
        for (name, m) in &maps {
            let base = self.start[name];
            let up = self.loaded.get(&m.parent).filter(|_| m.parent != *name).map(|p| (self.start[&m.parent], p.entities.len()));
            for (i, e) in m.entities.iter().enumerate() {
                let Ok(p) = usize::try_from(e.parent_index) else { continue };
                let same = p < m.entities.len() && e.flags & LOD_IN_PARENT_MAP == 0 && {
                    let l = m.entities[p].lod_level;
                    l > e.lod_level && !(l == ORPHAN && e.lod_level != ORPHAN)
                };
                let parent = if same { Some(base + p) } else { up.filter(|u| p < u.1).map(|u| u.0 + p) };
                if let Some(p) = parent {
                    nodes[base + i].parent = p as u32;
                    nodes[p].count += 1;
                }
            }
        }
        // Lay the children out in runs: sizes, then starts, then fill.
        let mut at = 0;
        for n in &mut nodes {
            n.first = at;
            at += n.count;
            n.count = 0;
        }
        self.links = vec![0; at as usize];
        for i in 0..nodes.len() {
            let p = nodes[i].parent;
            if p == NONE {
                self.roots.push(i as u32);
            } else {
                let p = &mut nodes[p as usize];
                self.links[(p.first + p.count) as usize] = i as u32;
                p.count += 1;
            }
        }
        self.nodes = nodes;
    }

    pub fn map(&self, name: u32) -> Option<&Arc<Ymap>> {
        self.loaded.get(&name)
    }

    /// The stand-in an entity belongs to.
    pub fn parent_of(&mut self, (map, index): (u32, u32)) -> Option<(u32, u32)> {
        if self.stale {
            self.link();
        }
        let n = self.nodes.get(self.start.get(&map)? + index as usize)?;
        self.nodes.get(n.parent as usize).map(|p| p.source)
    }

    /// Names of the maps loaded now.
    pub fn loaded(&self) -> impl Iterator<Item = (u32, &Arc<Ymap>)> {
        self.loaded.iter().map(|(k, v)| (*k, v))
    }

    /// Change one entity where it stands, without joining the whole map up again. Fine for
    /// anything but its place in the detail levels.
    pub fn adjust(&mut self, (map, index): (u32, u32), change: impl Fn(&mut Entity)) {
        if self.stale {
            self.link();
        }
        let Some(m) = self.loaded.get_mut(&map) else { return };
        if (index as usize) < m.entities.len() {
            let e = &mut Arc::make_mut(m).entities[index as usize];
            change(e);
            let e = e.clone();
            if let Some(i) = self.start.get(&map).map(|s| s + index as usize).filter(|i| *i < self.nodes.len()) {
                let new = self.node((map, index), &e);
                let old = &mut self.nodes[i];
                *old = Node { first: old.first, count: old.count, parent: old.parent, ..new };
            }
            self.revision += 1;
        }
    }

    /// Choose what to draw. `ready` says whether a kind's model is loaded, and is asked
    /// about everything that ought to be on screen. A stand-in stays until every object that
    /// replaces it is ready, so the ground never blinks out while streaming.
    pub fn select(&mut self, eye: [f32; 3], lod_scale: f32, ready: &mut dyn FnMut(u32, f32) -> bool) -> Vec<Visible> {
        if self.stale {
            self.link();
        }
        let (mut out, mut open) = (Vec::with_capacity(4096), vec![]);
        let mut s = Select { w: self, eye, scale: lod_scale, ready, out: &mut out, open: &mut open };
        for &r in &s.w.roots {
            let n = &s.w.nodes[r as usize];
            if s.within(n, n.reach) {
                s.visit(n, 0);
            }
        }
        self.open = open;
        out
    }

    /// Bring joins up to date. Returns true if they were out of date.
    pub fn refresh(&mut self) -> bool {
        let was = self.stale;
        if was {
            self.link();
        }
        was
    }
}

struct Select<'a> {
    w: &'a World,
    eye: [f32; 3],
    scale: f32,
    ready: &'a mut dyn FnMut(u32, f32) -> bool,
    out: &'a mut Vec<Visible>,
    open: &'a mut Vec<Visible>,
}

impl<'a> Select<'a> {
    fn within(&self, n: &Node, reach: f32) -> bool {
        let (p, e, r) = (n.position, self.eye, reach * self.scale);
        (p[0] - e[0]).powi(2) + (p[1] - e[1]).powi(2) + (p[2] - e[2]).powi(2) <= r * r
    }

    /// Returns false when something under here isn't loaded and left a gap.
    fn visit(&mut self, n: &'a Node, depth: u32) -> bool {
        let w = self.w;
        if n.count > 0 && n.count >= n.wanted && depth < 16 {
            let children = &w.links[n.first as usize..(n.first + n.count) as usize];
            let near = self.within(n, n.child_reach) || children.iter().any(|c| self.within(&w.nodes[*c as usize], w.nodes[*c as usize].reach));
            if near {
                let mark = self.out.len();
                // Visit them all, even after a miss, so every model gets requested.
                let ok = children.iter().fold(true, |ok, c| self.visit(&w.nodes[*c as usize], depth + 1) && ok);
                if ok {
                    return true;
                }
                let d = dist(n.position, self.eye);
                if (self.ready)(n.kind, d) {
                    self.out.truncate(mark);
                    self.push(n, d);
                    return true;
                }
                return false;
            }
        }
        let d = dist(n.position, self.eye);
        if let Some(inside) = &w.interiors[n.kind as usize] {
            self.open.push(Visible { kind: n.kind, position: n.position, rotation: n.rotation, scale: n.scale, distance: d, source: n.source, part: NONE });
            for (part, c) in inside.iter().enumerate() {
                let v = rotate(n.rotation, c.position);
                let position = std::array::from_fn(|i| n.position[i] + v[i]);
                let cd = dist(position, self.eye);
                if cd <= c.reach * self.scale && (self.ready)(c.kind, cd) {
                    self.out.push(Visible { kind: c.kind, position, rotation: quat_mul(n.rotation, c.rotation), scale: c.scale, distance: cd, source: n.source, part: part as u32 });
                }
            }
            return true;
        }
        let ok = (self.ready)(n.kind, d);
        if ok {
            self.push(n, d);
        }
        ok
    }

    fn push(&mut self, n: &Node, distance: f32) {
        self.out.push(Visible { kind: n.kind, position: n.position, rotation: n.rotation, scale: n.scale, distance, source: n.source, part: NONE });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ent(archetype: u32, x: f32, lod_level: i32, lod: f32, child: f32, parent_index: i32, num_children: u32) -> Entity {
        Entity {
            addr: 0, archetype, guid: 0, flags: 0, position: [x, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale_xy: 1.0, scale_z: 1.0,
            lod_dist: lod, child_lod_dist: child, parent_index, lod_level, num_children, is_mlo: false,
        }
    }
    fn map(parent: u32, entities: Vec<Entity>) -> Arc<Ymap> {
        Arc::new(Ymap { name: 0, parent, flags: 0, streaming_extents: [[0.0; 3]; 2], entities_extents: [[0.0; 3]; 2], entities })
    }
    fn seen(w: &mut World, x: f32, missing: &[u32]) -> Vec<u32> {
        w.refresh();
        let kinds = w.kinds.clone();
        let mut v: Vec<u32> = w.select([x, 0.0, 0.0], 1.0, &mut |k, _| !missing.contains(&kinds[k as usize])).iter().map(|v| kinds[v.kind as usize]).collect();
        v.sort();
        v
    }

    /// Map 1 has the stand-in (10). Map 2, its child, has the two real objects (20, 21).
    fn world() -> World {
        let mut w = World::default();
        w.insert(1, map(0, vec![ent(10, 0.0, 1, 1000.0, 100.0, -1, 2)]));
        w.insert(2, map(1, vec![ent(20, 0.0, 0, 100.0, 0.0, 0, 0), ent(21, 5.0, 0, 100.0, 0.0, 0, 0)]));
        w
    }

    #[test]
    fn detail_follows_distance() {
        let mut w = world();
        assert_eq!(seen(&mut w, 10.0, &[]), [20, 21]);
        assert_eq!(seen(&mut w, 500.0, &[]), [10]);
        assert_eq!(seen(&mut w, 2000.0, &[]), [0u32; 0]);
    }

    #[test]
    fn stand_in_stays_until_everything_is_ready() {
        let mut w = world();
        assert_eq!(seen(&mut w, 10.0, &[21]), [10]);
        assert_eq!(seen(&mut w, 10.0, &[10, 21]), [20], "with no stand-in, show what there is");
        w.retain(&HashSet::from([1]));
        assert_eq!(seen(&mut w, 10.0, &[]), [10], "children not streamed in yet");
    }

    #[test]
    fn interiors_open_up() {
        let mut w = World::default();
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let mut mlo = ent(30, 100.0, 5, 200.0, 0.0, -1, 0);
        mlo.rotation = [0.0, 0.0, h, h];
        w.insert(1, map(0, vec![mlo]));
        w.archetypes.insert(30, Archetype {
            name: 30, texture_dictionary: 0, drawable_dictionary: 0, asset_name: 0, lod_dist: 100.0, bounds: [[0.0; 3]; 2], radius: 1.0,
            mlo_entities: vec![ent(31, 2.0, 0, 50.0, 0.0, -1, 0)], rooms: vec![],
        });
        let v = w.select([100.0, 0.0, 0.0], 1.0, &mut |_, _| true);
        assert_eq!(v.len(), 1);
        assert!(dist(v[0].position, [100.0, 2.0, 0.0]) < 1e-4, "a quarter turn puts +x at +y");
    }

    #[test]
    fn maps_stream_by_extents_and_bring_their_parents() {
        let mut w = World::default();
        let m = |name, parent, r: f32| MapInfo { name, parent, scripted: false, extents: [[-r; 3], [r; 3]] };
        w.maps.insert(1, m(1, 0, 1.0));
        w.maps.insert(2, m(2, 1, 100.0));
        w.maps.insert(3, m(3, 0, 10.0));
        assert_eq!(w.wanted_maps([50.0, 0.0, 0.0]), HashSet::from([1, 2]));
        w.pinned = vec![3];
        assert_eq!(w.wanted_maps([50.0, 0.0, 0.0]), HashSet::from([1, 2, 3]));
    }
}
