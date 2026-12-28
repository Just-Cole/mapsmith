//! Working on interiors, for the editor and the AI server alike.

use crate::stream::{Library, Look, Pass};
use mapsmith_core::bounds::{self, flags, Material, Poly, Shape};
use mapsmith_core::drawable::Drawable;
use mapsmith_core::map::Entity;
use mapsmith_core::mlo::{Mlo, Room};
use mapsmith_core::world::rotate;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;

type V3 = [f32; 3];
/// The game keeps only a few objects in the outside "room" of an interior.
const MAX_LIMBO: usize = 12;

pub fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}
pub fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub fn middle(p: &[V3]) -> V3 {
    std::array::from_fn(|i| p.iter().map(|c| c[i]).sum::<f32>() / p.len().max(1) as f32)
}

/// Which way a portal faces. Sollumz draws its direction arrow this way, and it has to point
/// out of the interior where the outside is one of its rooms.
pub fn facing(c: &[V3]) -> V3 {
    if c.len() < 3 { [0.0; 3] } else { cross(sub(c[1], c[0]), sub(c[2], c[0])) }
}

/// Corners of an upright opening, from the middle of its lower edge.
pub fn opening(at: V3, width: f32, height: f32, heading: f32) -> Vec<V3> {
    let (s, c) = heading.to_radians().sin_cos();
    let side = |k: f32, up: f32| [at[0] + c * width / 2.0 * k, at[1] + s * width / 2.0 * k, at[2] + up];
    vec![side(-1.0, 0.0), side(-1.0, height), side(1.0, height), side(1.0, 0.0)]
}

/// The other way about: the middle of the lower edge, width, height and heading.
pub fn measure(c: &[V3]) -> (V3, f32, f32, f32) {
    let (lo, hi) = (c.iter().map(|p| p[2]).fold(f32::MAX, f32::min), c.iter().map(|p| p[2]).fold(f32::MIN, f32::max));
    let mut at = middle(c);
    at[2] = lo;
    let f = facing(c);
    let across = [f[1], -f[0], 0.0];
    let l = dot(across, across).sqrt().max(1e-6);
    let along = c.iter().map(|p| dot(sub(*p, at), across) / l);
    let width = along.clone().fold(f32::MIN, f32::max) - along.fold(f32::MAX, f32::min);
    (at, width, hi - lo, (-f[0]).atan2(f[1]).to_degrees().rem_euclid(360.0))
}

/// An interior's object, with the room or portal it belongs to.
pub struct Object {
    pub entity: Entity,
    pub rooms: Vec<usize>,
    pub portals: Vec<usize>,
}

/// Take an interior's objects out along with where they belong.
pub fn split(m: &Mlo) -> Vec<Object> {
    let mut v: Vec<Object> = m.entities.iter().map(|e| Object { entity: e.clone(), rooms: vec![], portals: vec![] }).collect();
    for (i, r) in m.rooms.iter().enumerate() {
        r.objects.iter().for_each(|o| if let Some(o) = v.get_mut(*o as usize) { o.rooms.push(i) });
    }
    for (i, p) in m.portals.iter().enumerate() {
        p.objects.iter().for_each(|o| if let Some(o) = v.get_mut(*o as usize) { o.portals.push(i) });
    }
    v
}

/// Put objects back into an interior, and work out its size.
pub fn join(lib: &Library, m: &mut Mlo, objects: Vec<Object>) {
    m.rooms.iter_mut().for_each(|r| r.objects.clear());
    m.portals.iter_mut().for_each(|p| p.objects.clear());
    let mut b = [[f32::MAX; 3], [f32::MIN; 3]];
    let mut grow = |p: V3| (0..3).for_each(|i| (b[0][i], b[1][i]) = (b[0][i].min(p[i]), b[1][i].max(p[i])));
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
        if let Some(t) = lib.archetypes.get(&e.archetype) {
            for k in 0..8 {
                grow(place(e, std::array::from_fn(|i| t.bounds[k >> i & 1][i])));
            }
        }
        m.entities.push(o.entity);
    }
    if b[0][0] <= b[1][0] {
        m.bounds = b;
    }
}

/// A point of a model, put where the entity is.
pub fn place(e: &Entity, p: V3) -> V3 {
    let v = rotate(e.rotation, [p[0] * e.scale_xy, p[1] * e.scale_xy, p[2] * e.scale_z]);
    std::array::from_fn(|i| v[i] + e.position[i])
}

/// The room something stands in: the smallest that holds it, or the outside.
pub fn guess(rooms: &[Room], at: V3) -> usize {
    let size = |r: &Room| (0..3).map(|i| r.bounds[1][i] - r.bounds[0][i]).product::<f32>();
    (1..rooms.len()).filter(|i| (0..3).all(|k| at[k] >= rooms[*i].bounds[0][k] - 0.2 && at[k] <= rooms[*i].bounds[1][k] + 0.2)).min_by(|a, b| size(&rooms[*a]).total_cmp(&size(&rooms[*b]))).unwrap_or(0)
}

pub fn exits(m: &Mlo) -> u32 {
    m.portals.iter().filter(|p| p.from == 0 || p.to == 0).count() as u32
}
pub fn radius(m: &Mlo) -> f32 {
    let d = sub(m.bounds[1], m.bounds[0]);
    dot(d, d).sqrt() / 2.0
}

/// Things worth fixing before trying it in the game, that show in the definition itself.
pub fn cross_check(m: &Mlo) -> Vec<String> {
    let mut out = vec![];
    if m.rooms.first().is_some_and(|r| r.objects.len() > MAX_LIMBO) {
        out.push(format!("The outside (limbo) has {} objects. The game expects at most about {MAX_LIMBO}, so move those that belong to a room into it.", m.rooms[0].objects.len()));
    }
    for (i, r) in m.rooms.iter().enumerate().skip(1) {
        if !m.portals.iter().any(|p| p.from == i as u32 || p.to == i as u32) {
            out.push(format!("Room {} has no portals, so it can't be seen from anywhere else.", r.name));
        }
    }
    if exits(m) == 0 {
        out.push("No portal leads outside.".into());
    }
    for (i, p) in m.portals.iter().enumerate().filter(|p| p.1.to == 0) {
        if let Some(r) = m.rooms.get(p.from as usize) {
            if dot(facing(&p.corners), sub(middle(&p.corners), middle(&r.bounds))) < 0.0 {
                out.push(format!("Portal {i} to the outside faces inwards. Flip it."));
            }
        }
    }
    out
}

/// A resource's manifest, if it needs writing for the game to load what's in the folder.
pub fn manifest(folder: &Path, types: bool) -> Option<(PathBuf, Vec<u8>)> {
    let p = folder.join("fxmanifest.lua");
    let old = std::fs::read_to_string(&p).ok();
    if old.is_none() && folder.join("__resource.lua").exists() {
        return None;
    }
    let mut s = old.clone().unwrap_or_else(|| "fx_version 'cerulean'\ngame 'gta5'\n\nthis_is_a_map 'yes'\n".into());
    if types && !s.contains("DLC_ITYP_REQUEST") {
        s.push_str("\nfiles {\n    'stream/**/*.ytyp'\n}\ndata_file 'DLC_ITYP_REQUEST' 'stream/**/*.ytyp'\n");
    }
    (old.as_ref() != Some(&s)).then(|| (p, s.into_bytes()))
}

// ---- collision

/// What making collision did, for telling people.
#[derive(Default, Debug, Clone)]
pub struct Made {
    pub polys: Vec<Poly>,
    pub traced: usize,
    pub boxed: usize,
    /// Left out because their models are solid already.
    pub solid: usize,
    pub missing: usize,
}

impl Made {
    pub fn tell(&self) -> String {
        let mut s = format!("{} objects made solid", self.traced + self.boxed);
        if self.solid > 0 {
            s += &format!(", {} already were", self.solid);
        }
        if self.missing > 0 {
            s += &format!(", {} models couldn't be read", self.missing);
        }
        s
    }
}

/// More triangles than this and a simpler version of the model will do.
const HEAVY: usize = 20_000;

/// The surfaces of a model that ought to stop people, in its own space.
fn surfaces(d: &Drawable) -> Vec<([V3; 3], Material)> {
    let full: Vec<&Vec<_>> = d.lods.iter().filter(|l| !l.is_empty()).collect();
    let count = |l: &Vec<mapsmith_core::drawable::Mesh>| l.iter().map(|m| m.indices.len() / 3).sum::<usize>();
    let Some(lod) = full.iter().find(|l| count(l) <= HEAVY).or(full.last()) else { return vec![] };
    let mut out = vec![];
    for g in lod.iter() {
        let s = d.shaders.get(g.shader as usize);
        let (look, pass) = crate::stream::look(s);
        // Marks on a surface aren't surfaces, and people walk through leaves and water.
        let name = s.map_or("", |s| s.name.as_str());
        if pass == Pass::Decal || look == Look::Water || ["decal", "trees", "grass", "leaves", "cable", "cloth"].iter().any(|w| name.contains(w)) {
            continue;
        }
        let texture = s.and_then(|s| s.diffuse.clone().or_else(|| s.layers.as_ref().and_then(|l| l[0].clone()))).unwrap_or_default();
        let clear = pass == Pass::Glass;
        let kind = if clear { bounds::material("glass_shoot_through").unwrap_or(1) } else { bounds::guess(&texture) };
        let m = Material { kind, flags: if clear { flags::SEE_THROUGH } else { 0 }, ..Default::default() };
        out.extend(g.indices.chunks_exact(3).map(|t| ([0, 1, 2].map(|i| g.positions[t[i] as usize]), m)));
    }
    out
}

/// Collision for a list of objects, traced from what they look like. Things that are solid
/// already are left alone, unless `all`. `rooms` gives each surface the room it's in, which
/// is how the game knows where someone is standing.
pub fn make_solid(lib: &Library, list: &[Entity], rooms: &[Room], all: bool) -> Result<Made, String> {
    let mut kinds: Vec<u32> = list.iter().filter(|e| !e.is_mlo).map(|e| e.archetype).collect();
    kinds.sort();
    kinds.dedup();
    enum Kind {
        Solid,
        Missing,
        Traced(Vec<([V3; 3], Material)>, [V3; 2]),
    }
    let (next, out) = (AtomicUsize::new(0), Mutex::new(HashMap::new()));
    std::thread::scope(|s| {
        for _ in 0..crate::stream::threads().min(kinds.len()) {
            s.spawn(|| while let Some(k) = kinds.get(next.fetch_add(1, Relaxed)) {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match lib.model(*k) {
                    Err(_) => Kind::Missing,
                    Ok((_, _, d)) if d.solid && !all => Kind::Solid,
                    Ok((_, _, d)) => Kind::Traced(surfaces(&d), d.bounds),
                }));
                out.lock().unwrap().insert(*k, r.unwrap_or(Kind::Missing));
            });
        }
    });
    let kinds = out.into_inner().unwrap();
    let mut made = Made::default();
    for e in list.iter().filter(|e| !e.is_mlo) {
        let (tris, b) = match &kinds[&e.archetype] {
            Kind::Solid => { made.solid += 1; continue }
            Kind::Missing => { made.missing += 1; continue }
            Kind::Traced(t, b) => (t, b),
        };
        let size = (0..3).map(|i| (b[1][i] - b[0][i]) * if i == 2 { e.scale_z } else { e.scale_xy }).fold(0.0, f32::max);
        // Cups and papers would only trip people up.
        if tris.is_empty() || size < 0.3 {
            continue;
        }
        let room = |at: V3| if rooms.len() > 1 { guess(rooms, at).min(bounds::MOST_ROOMS - 1) as u8 } else { 0 };
        if size < 1.6 && tris.len() > 200 {
            // Small and detailed: a box does the job, and is far cheaper to bump into.
            let c = middle(b);
            let half = sub(b[1], c);
            let edges = std::array::from_fn(|i| { let mut v = [0.0; 3]; v[i] = half[i] * if i == 2 { e.scale_z } else { e.scale_xy }; rotate(e.rotation, v) });
            let at = place(e, c);
            made.polys.push(Poly { shape: Shape::Box(at, edges), material: Material { room: room(at), ..tris[0].1 } });
            made.boxed += 1;
            continue;
        }
        for (t, m) in tris {
            let t = t.map(|p| place(e, p));
            let n = facing(&t);
            let l = dot(n, n).sqrt().max(1e-12);
            let c = middle(&t);
            // A little in front of the surface, so a wall between two rooms goes with the one it faces.
            let at = std::array::from_fn(|i| c[i] + n[i] / l * 0.3);
            made.polys.push(Poly { shape: Shape::Triangle(t), material: Material { room: room(at), ..*m } });
        }
        made.traced += 1;
        if made.polys.len() > bounds::MOST {
            return Err(format!("That would be more than {} collision triangles, which is too much for one file. Make collision in Blender from simpler shapes, or use boxes.", bounds::MOST));
        }
    }
    Ok(made)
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
    fn openings_measure_back() {
        for h in [0.0, 37.0, 90.0, 200.0, 315.0] {
            let (at, w, t, g) = measure(&opening([5.0, 6.0, 7.0], 1.5, 2.25, h));
            assert!(sub(at, [5.0, 6.0, 7.0]).iter().all(|v| v.abs() < 1e-4) && (w - 1.5).abs() < 1e-3 && (t - 2.25).abs() < 1e-4 && (g - h).abs() < 0.01, "{h}: {at:?} {w} {t} {g}");
        }
    }
}
