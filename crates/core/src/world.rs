//! The whole map: which .ymap files matter near the camera, and which version of each
//! object (full detail or a stand-in) to draw.

use crate::map::{Archetype, Entity, Ymap};
use std::collections::HashMap;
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
    pub archetype: u32,
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 2],
    pub distance: f32,
    /// Map and entity number, to find it again when clicked.
    pub source: (u32, u32),
}

struct Node {
    source: (u32, u32),
    entity: Entity,
    children: Vec<usize>,
    parent: Option<usize>,
}

#[derive(Default)]
pub struct World {
    pub maps: HashMap<u32, MapInfo>,
    pub archetypes: HashMap<u32, Archetype>,
    loaded: HashMap<u32, Arc<Ymap>>,
    nodes: Vec<Node>,
    roots: Vec<usize>,
    start: HashMap<u32, usize>,
    stale: bool,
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
    pub fn wanted_maps(&self, eye: [f32; 3]) -> Vec<u32> {
        let mut out = Vec::new();
        for m in self.maps.values() {
            if !m.scripted && (0..3).all(|i| eye[i] >= m.extents[0][i] && eye[i] <= m.extents[1][i]) {
                let mut next = Some(m);
                while let Some(m) = next.filter(|m| !out.contains(&m.name) && out.len() < self.maps.len()) {
                    out.push(m.name);
                    next = self.maps.get(&m.parent);
                }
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
    pub fn retain(&mut self, keep: &[u32]) {
        let n = self.loaded.len();
        self.loaded.retain(|k, _| keep.contains(k));
        self.stale |= n != self.loaded.len();
    }

    /// Join entities to their stand-ins, which may be in the same map or its parent.
    fn link(&mut self) {
        self.stale = false;
        self.nodes.clear();
        self.roots.clear();
        let mut start = HashMap::new();
        for (name, m) in &self.loaded {
            start.insert(*name, self.nodes.len());
            self.nodes.extend(m.entities.iter().enumerate().map(|(i, e)| Node { source: (*name, i as u32), entity: e.clone(), children: vec![], parent: None }));
        }
        for (name, m) in &self.loaded {
            let base = start[name];
            for (i, e) in m.entities.iter().enumerate() {
                let p = usize::try_from(e.parent_index).ok();
                let same = p.filter(|p| *p < m.entities.len() && e.flags & LOD_IN_PARENT_MAP == 0).filter(|p| {
                    let l = m.entities[*p].lod_level;
                    l > e.lod_level && !(l == ORPHAN && e.lod_level != ORPHAN)
                });
                let up = self.loaded.get(&m.parent).filter(|_| m.parent != *name);
                let parent = match (same, up, p) {
                    (Some(p), _, _) => Some(base + p),
                    (None, Some(pm), Some(p)) if p < pm.entities.len() => Some(start[&m.parent] + p),
                    _ => None,
                };
                match parent {
                    Some(p) => {
                        self.nodes[p].children.push(base + i);
                        self.nodes[base + i].parent = Some(p);
                    }
                    None => self.roots.push(base + i),
                }
            }
        }
        self.start = start;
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
        n.parent.map(|p| self.nodes[p].source)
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
            change(&mut Arc::make_mut(m).entities[index as usize]);
            if let Some(n) = self.start.get(&map).and_then(|s| self.nodes.get_mut(s + index as usize)) {
                change(&mut n.entity);
            }
        }
    }

    /// Choose what to draw. `ready` says whether an archetype's model is loaded, and is asked
    /// about everything that ought to be on screen. A stand-in stays until every object that
    /// replaces it is ready, so the ground never blinks out while streaming.
    pub fn select(&mut self, eye: [f32; 3], lod_scale: f32, ready: &mut dyn FnMut(u32, f32) -> bool) -> Vec<Visible> {
        if self.stale {
            self.link();
        }
        let mut out = Vec::new();
        let mut s = Select { w: self, eye, scale: lod_scale, ready, out: &mut out };
        for &r in &s.w.roots {
            let n = &s.w.nodes[r];
            if dist(n.entity.position, eye) <= s.reach(&n.entity).0 {
                s.visit(r, 0);
            }
        }
        out
    }
}

struct Select<'a> {
    w: &'a World,
    eye: [f32; 3],
    scale: f32,
    ready: &'a mut dyn FnMut(u32, f32) -> bool,
    out: &'a mut Vec<Visible>,
}

impl Select<'_> {
    /// How far away an entity shows, and how close before its children take over.
    fn reach(&self, e: &Entity) -> (f32, f32) {
        let own = if e.lod_dist > 0.0 { e.lod_dist } else { self.w.archetypes.get(&e.archetype).map_or(100.0, |a| a.lod_dist) };
        let child = if e.child_lod_dist < 0.0 { own * 0.5 } else { e.child_lod_dist };
        (own * self.scale, child * self.scale)
    }

    /// Returns false when something under here isn't loaded and left a gap.
    fn visit(&mut self, i: usize, depth: u32) -> bool {
        let w = self.w;
        let n = &w.nodes[i];
        let d = dist(n.entity.position, self.eye);
        let whole = !n.children.is_empty() && n.children.len() >= n.entity.num_children as usize && depth < 16;
        let near = whole
            && (d <= self.reach(&n.entity).1
                || n.children.iter().any(|c| {
                    let e = &w.nodes[*c].entity;
                    dist(e.position, self.eye) <= self.reach(e).0
                }));
        if near {
            let mark = self.out.len();
            // Visit them all, even after a miss, so every model gets requested.
            let ok = n.children.iter().fold(true, |ok, c| self.visit(*c, depth + 1) && ok);
            if ok {
                return true;
            }
            if (self.ready)(n.entity.archetype, d) {
                self.out.truncate(mark);
                self.push(n, d);
                return true;
            }
            return false;
        }
        self.leaf(n, d)
    }

    fn leaf(&mut self, n: &Node, d: f32) -> bool {
        let w = self.w;
        let e = &n.entity;
        if let Some(a) = w.archetypes.get(&e.archetype).filter(|a| !a.mlo_entities.is_empty()) {
            for c in &a.mlo_entities {
                let v = rotate(e.rotation, c.position);
                let position = std::array::from_fn(|i| e.position[i] + v[i]);
                let cd = dist(position, self.eye);
                if cd <= self.reach(c).0 && (self.ready)(c.archetype, cd) {
                    self.out.push(Visible {
                        archetype: c.archetype,
                        position,
                        rotation: quat_mul(e.rotation, c.rotation),
                        scale: [c.scale_xy, c.scale_z],
                        distance: cd,
                        source: n.source,
                    });
                }
            }
            return true;
        }
        let ok = (self.ready)(e.archetype, d);
        if ok {
            self.push(n, d);
        }
        ok
    }

    fn push(&mut self, n: &Node, distance: f32) {
        let e = &n.entity;
        self.out.push(Visible { archetype: e.archetype, position: e.position, rotation: e.rotation, scale: [e.scale_xy, e.scale_z], distance, source: n.source });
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
        let mut v: Vec<u32> = w.select([x, 0.0, 0.0], 1.0, &mut |a, _| !missing.contains(&a)).iter().map(|v| v.archetype).collect();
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
        w.retain(&[1]);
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
        let mut v = w.wanted_maps([50.0, 0.0, 0.0]);
        v.sort();
        assert_eq!(v, [1, 2]);
    }
}
