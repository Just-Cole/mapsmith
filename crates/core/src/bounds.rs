//! Collision: .ybn files, and the collision inside models.
//!
//! The layout follows CodeWalker's Bounds.cs, and what goes into the flags follows Sollumz's
//! ybnexport.py and its "General" preset. Files we write hold triangles and boxes in one or
//! more trees under a composite, as the game's own static collision does.

use crate::mapedit::{floats, Tail};
use crate::resource::Resource;
use crate::{Error, Result};
use std::collections::HashMap;

type V3 = [f32; 3];
const BASE: u64 = 0x5000_0000;
pub const VERSION: u32 = 43;
/// The distance at which things start to touch.
const MARGIN: f32 = 0.04;
/// Triangles in one tree. The format can hold 32,767, but smaller ones are quicker to search.
const CHUNK: usize = 8000;
/// A file bigger than this would be slow to stream, and is a sign of too much detail.
pub const MOST: usize = 250_000;
/// A room's number has five bits.
pub const MOST_ROOMS: usize = 32;

const TREE: (u8, u32) = (8, 1_080_228_536);
const COMPOSITE: (u8, u32) = (10, 1_080_212_136);
/// Which kinds of thing it is, and which kinds bump into it.
const IS: u32 = 0b11_1110;
const MEETS: u32 = {
    let (vehicles, people, things, tests) = (1 << 6 | 1 << 7, 1 << 9 | 1 << 10 | 1 << 11 | 1 << 12, 1 << 13 | 1 << 15 | 1 << 16 | 1 << 17 | 1 << 20, 0x1F << 21);
    vehicles | people | things | tests | 1 << 26
};

pub mod flags {
    pub const STAIRS: u16 = 1;
    pub const NOT_CLIMBABLE: u16 = 2;
    pub const SEE_THROUGH: u16 = 4;
    pub const SHOOT_THROUGH: u16 = 8;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Material {
    /// Its place in the game's materials.dat.
    pub kind: u8,
    pub procedural: u8,
    pub room: u8,
    pub density: u8,
    pub flags: u16,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Triangle([V3; 3]),
    Sphere(V3, f32),
    Capsule(V3, V3, f32),
    Cylinder(V3, V3, f32),
    /// The middle, and half of each edge.
    Box(V3, [V3; 3]),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Poly {
    pub shape: Shape,
    pub material: Material,
}

fn list() -> impl Iterator<Item = (&'static str, [u8; 3])> {
    include_str!("materials.txt").lines().map(|l| {
        let mut w = l.split(' ');
        let name = w.next().unwrap_or("");
        (name, std::array::from_fn(|_| w.next().and_then(|c| c.parse().ok()).unwrap_or(128)))
    })
}

/// Every material's name, in order.
pub fn materials() -> Vec<String> {
    list().map(|m| m.0.to_ascii_lowercase()).collect()
}
pub fn material(name: &str) -> Option<u8> {
    list().position(|m| m.0.eq_ignore_ascii_case(name.trim())).map(|i| i as u8)
}
/// A colour for each. The usual pink for "default" is hard to look at, and very common.
pub fn colors() -> Vec<[u8; 3]> {
    list().map(|m| if m.1 == [255, 0, 255] { [178, 156, 196] } else { m.1 }).collect()
}

/// What a surface is probably made of, going by its texture's name.
pub fn guess(texture: &str) -> u8 {
    const WORDS: [(&str, &str); 38] = [
        ("carpet", "carpet_solid"), ("rug", "carpet_solid"), ("lino", "linoleum"), ("laminate", "laminate"), ("parquet", "wood_solid_polished"), ("wood", "wood_solid_medium"),
        ("plank", "wood_solid_medium"), ("floorboard", "wood_solid_medium"), ("ply", "wood_chipboard"), ("marble", "marble"), ("tile", "ceramic"), ("ceramic", "ceramic"), ("brick", "brick"),
        ("plaster", "plaster_solid"), ("drywall", "plaster_brittle"), ("ceiling", "plaster_solid"), ("wallpaper", "plaster_solid"), ("glass", "glass_shoot_through"), ("window", "glass_shoot_through"),
        ("corrug", "metal_corrugated_iron"), ("chainlink", "metal_chainlink_small"), ("grate", "metal_grille"), ("grille", "metal_grille"), ("rail", "metal_railing"), ("metal", "metal_solid_medium"),
        ("steel", "metal_solid_medium"), ("iron", "metal_solid_medium"), ("alum", "metal_hollow_medium"), ("tarmac", "tarmac"), ("asphalt", "tarmac"), ("road", "tarmac"), ("grass", "grass"),
        ("dirt", "dirt_track"), ("gravel", "gravel_small"), ("sand", "sand_loose"), ("rubber", "rubber"), ("plastic", "plastic"), ("leather", "leather"),
    ];
    let t = texture.to_ascii_lowercase();
    WORDS.iter().find(|w| t.contains(w.0)).and_then(|w| material(w.1)).unwrap_or(1)
}

fn add(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] + b[i])
}
fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}
fn mul(a: V3, s: f32) -> V3 {
    a.map(|v| v * s)
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn len(a: V3) -> f32 {
    a.iter().map(|v| v * v).sum::<f32>().sqrt()
}
fn area([a, b, c]: [V3; 3]) -> f32 {
    len(cross(sub(b, a), sub(c, a))) / 2.0
}

impl Shape {
    pub fn bounds(&self) -> [V3; 2] {
        let span = |p: &[V3], r: f32| {
            let edge = |pick: fn(f32, f32) -> f32, r: f32| std::array::from_fn(|i| p.iter().map(|c| c[i]).reduce(pick).unwrap() + r);
            [edge(f32::min, -r), edge(f32::max, r)]
        };
        match self {
            Shape::Triangle(t) => span(t, 0.0),
            Shape::Sphere(c, r) => span(&[*c], *r),
            Shape::Capsule(a, b, r) | Shape::Cylinder(a, b, r) => span(&[*a, *b], *r),
            Shape::Box(c, e) => {
                let r: V3 = std::array::from_fn(|i| e.iter().map(|e| e[i].abs()).sum());
                [sub(*c, r), add(*c, r)]
            }
        }
    }

    /// Triangles to draw or test against, facing outwards. Round things come out in flats.
    pub fn triangles(&self) -> Vec<[V3; 3]> {
        const N: usize = 12;
        let around = |a: V3, b: V3| {
            let d = sub(b, a);
            let up = if len(d) > 1e-6 { mul(d, 1.0 / len(d)) } else { [0.0, 0.0, 1.0] };
            let s = cross(if up[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] }, up);
            let s = mul(s, 1.0 / len(s));
            (up, s, cross(up, s))
        };
        // Rings of points from bottom to top, joined up.
        let lathe = |a: V3, b: V3, rows: &[(V3, f32)]| {
            let (_, s, t) = around(a, b);
            let p = |k: usize, i: usize| {
                let (sin, cos) = (i as f32 / N as f32 * std::f32::consts::TAU).sin_cos();
                add(rows[k].0, add(mul(s, cos * rows[k].1.max(0.0)), mul(t, sin * rows[k].1.max(0.0))))
            };
            let mut out = vec![];
            for k in 0..rows.len() - 1 {
                for i in 0..N {
                    let q = [p(k, i), p(k, i + 1), p(k + 1, i + 1), p(k + 1, i)];
                    out.extend([[q[0], q[1], q[2]], [q[0], q[2], q[3]]].into_iter().filter(|t| area(*t) > 1e-8));
                }
            }
            out
        };
        match *self {
            Shape::Triangle(t) => vec![t],
            Shape::Sphere(c, r) => {
                let top = [c[0], c[1], c[2] + r];
                let rows: Vec<(V3, f32)> = (0..=6).map(|k| { let (s, co) = (k as f32 / 6.0 * std::f32::consts::PI).sin_cos(); ([c[0], c[1], c[2] - co * r], s.max(1e-7) * r) }).collect();
                lathe(c, top, &rows)
            }
            Shape::Capsule(a, b, r) => {
                let up = around(a, b).0;
                let mut rows = vec![];
                for k in 0..=3 {
                    let (s, c) = (k as f32 / 3.0 * std::f32::consts::FRAC_PI_2).sin_cos();
                    rows.push((sub(a, mul(up, c * r)), s * r));
                }
                for k in 0..=3 {
                    let (s, c) = (k as f32 / 3.0 * std::f32::consts::FRAC_PI_2).sin_cos();
                    rows.push((add(b, mul(up, s * r)), c * r));
                }
                lathe(a, b, &rows)
            }
            Shape::Cylinder(a, b, r) => lathe(a, b, &[(a, 0.0), (a, r), (b, r), (b, 0.0)]),
            Shape::Box(c, mut e) => {
                if (0..3).map(|i| cross(e[0], e[1])[i] * e[2][i]).sum::<f32>() < 0.0 {
                    e[2] = mul(e[2], -1.0);
                }
                let p = |x: f32, y: f32, z: f32| add(c, add(mul(e[0], x), add(mul(e[1], y), mul(e[2], z))));
                let mut out = vec![];
                for q in [
                    [p(-1., -1., 1.), p(1., -1., 1.), p(1., 1., 1.), p(-1., 1., 1.)], [p(-1., 1., -1.), p(1., 1., -1.), p(1., -1., -1.), p(-1., -1., -1.)],
                    [p(1., -1., -1.), p(1., 1., -1.), p(1., 1., 1.), p(1., -1., 1.)], [p(-1., -1., 1.), p(-1., 1., 1.), p(-1., 1., -1.), p(-1., -1., -1.)],
                    [p(-1., 1., 1.), p(1., 1., 1.), p(1., 1., -1.), p(-1., 1., -1.)], [p(-1., -1., -1.), p(1., -1., -1.), p(1., -1., 1.), p(-1., -1., 1.)],
                ] {
                    out.extend([[q[0], q[1], q[2]], [q[0], q[2], q[3]]]);
                }
                out
            }
        }
    }
}

// ---- reading

/// Three directions and a position.
type Pose = [V3; 4];
const STILL: Pose = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [0.0; 3]];
fn turn(m: &Pose, v: V3) -> V3 {
    std::array::from_fn(|i| m[0][i] * v[0] + m[1][i] * v[1] + m[2][i] * v[2])
}
fn put(m: &Pose, v: V3) -> V3 {
    add(turn(m, v), m[3])
}

/// Everything solid in a .ybn.
pub fn read_ybn(r: &Resource) -> Result<Vec<Poly>> {
    if r.version != VERSION {
        return Err(Error::Format(format!("not a collision file (resource version {})", r.version)));
    }
    let mut out = vec![];
    read(r, BASE, &STILL, 0, &mut out)?;
    Ok(out)
}

/// The collision a model carries, if it has any.
pub fn read_model(r: &Resource) -> Result<Vec<Poly>> {
    let mut out = vec![];
    let p = match r.version {
        165 => r.u64(BASE + 0xC8)?,
        // A fragment's main physics: LOD group, first LOD, archetype, collision.
        162 => match r.u64(BASE + 0xF0)? {
            0 => 0,
            g => match r.u64(g + 0x10)? {
                0 => 0,
                l => match r.u64(l + 0xD8)? {
                    0 => 0,
                    a => r.u64(a + 0x20)?,
                },
            },
        },
        _ => 0,
    };
    if p != 0 {
        read(r, p, &STILL, 0, &mut out)?;
    }
    Ok(out)
}

fn read(r: &Resource, p: u64, m: &Pose, depth: u32, out: &mut Vec<Poly>) -> Result<()> {
    let (hi, lo) = (r.vec3(p + 0x20)?, r.vec3(p + 0x30)?);
    let own = Material { kind: r.u8(p + 0x4C)?, procedural: r.u8(p + 0x4D)?, room: r.u8(p + 0x4E)? & 31, density: r.u8(p + 0x4E)? >> 5, flags: 0 };
    let c = mul(add(lo, hi), 0.5);
    let half = mul(sub(hi, lo), 0.5);
    let ends = |axis: usize, r: f32| {
        let mut d = [0.0; 3];
        d[axis] = (half[axis] - r).max(0.0);
        (put(m, sub(c, d)), put(m, add(c, d)))
    };
    let mut push = |shape| out.push(Poly { shape, material: own });
    match r.u8(p + 0x10)? {
        0 => push(Shape::Sphere(put(m, c), r.f32(p + 0x14)?)),
        1 => {
            let (a, b) = ends(1, half[0]);
            push(Shape::Capsule(a, b, half[0]));
        }
        3 => push(Shape::Box(put(m, c), std::array::from_fn(|i| turn(m, mul(STILL[i], half[i]))))),
        // Discs lie along x and cylinders along y.
        12 => {
            let (a, b) = ends(0, 0.0);
            push(Shape::Cylinder(a, b, half[1]));
        }
        13 => {
            let (a, b) = ends(1, 0.0);
            push(Shape::Cylinder(a, b, half[0]));
        }
        4 | 8 => read_polys(r, p, m, out)?,
        10 => {
            if depth > 6 {
                return Err(Error::Format("collision nested too deeply".into()));
            }
            let n = r.u16(p + 0xA0)? as usize;
            let poses = match r.u64(p + 0x78)? {
                0 => r.u64(p + 0x80)?,
                t => t,
            };
            for (i, child) in r.pointers(r.u64(p + 0x70)?, n)?.into_iter().enumerate().filter(|c| c.1 != 0) {
                let mut here = STILL;
                if poses != 0 {
                    for (k, row) in here.iter_mut().enumerate() {
                        *row = r.vec3(poses + (i * 64 + k * 16) as u64)?;
                    }
                }
                let joined = [turn(m, here[0]), turn(m, here[1]), turn(m, here[2]), put(m, here[3])];
                read(r, child, &joined, depth + 1, out)?;
            }
        }
        // Cloth, which has no shape of its own.
        _ => {}
    }
    Ok(())
}

fn read_polys(r: &Resource, p: u64, m: &Pose, out: &mut Vec<Poly>) -> Result<()> {
    let (nv, np) = (r.u32(p + 0xD0)? as usize, r.u32(p + 0xD4)? as usize);
    if nv == 0 || np == 0 {
        return Ok(());
    }
    let (step, mid) = (r.vec3(p + 0x90)?, r.vec3(p + 0xA0)?);
    let points: Vec<V3> = r.bytes(r.u64(p + 0xB0)?, nv.saturating_mul(6))?.chunks_exact(6).map(|b| {
        put(m, std::array::from_fn(|i| i16::from_le_bytes([b[i * 2], b[i * 2 + 1]]) as f32 * step[i] + mid[i]))
    }).collect();
    let mut materials = vec![];
    let list = r.u64(p + 0xF0)?;
    for i in 0..r.u8(p + 0x120)? as u64 {
        if list != 0 {
            let (a, b) = (r.u32(list + i * 8)?, r.u32(list + i * 8 + 4)?);
            materials.push(Material { kind: a as u8, procedural: (a >> 8) as u8, room: (a >> 16 & 31) as u8, density: (a >> 21 & 7) as u8, flags: (a >> 24) as u16 | (b as u16 & 0xFF) << 8 });
        }
    }
    let which = r.u64(p + 0x118)?;
    let which = if which == 0 { &[][..] } else { r.bytes(which, np)? };
    let at = |i: u16| points.get((i & 0x7FFF) as usize).copied().ok_or_else(|| Error::Format("collision points at a corner that doesn't exist".into()));
    for (i, b) in r.bytes(r.u64(p + 0x88)?, np.saturating_mul(16))?.chunks_exact(16).enumerate() {
        let u = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
        let radius = f32::from_le_bytes(b[4..8].try_into().unwrap());
        let shape = match b[0] & 7 {
            0 => Shape::Triangle([at(u(4))?, at(u(6))?, at(u(8))?]),
            1 => Shape::Sphere(at(u(2))?, radius),
            2 => Shape::Capsule(at(u(2))?, at(u(8))?, radius),
            3 => {
                // Four corners, no two sharing an edge.
                let [a, b, c, d] = [at(u(4))?, at(u(6))?, at(u(8))?, at(u(10))?];
                let edge = |x: V3, y: V3, z: V3, w: V3| mul(sub(add(x, y), add(z, w)), 0.25);
                Shape::Box(mul(add(add(a, b), add(c, d)), 0.25), [edge(b, d, a, c), edge(c, d, a, b), edge(b, c, a, d)])
            }
            4 => Shape::Cylinder(at(u(2))?, at(u(8))?, radius),
            _ => continue,
        };
        let material = which.get(i).and_then(|m| materials.get(*m as usize)).copied().unwrap_or_default();
        out.push(Poly { shape, material });
    }
    Ok(())
}

// ---- writing

struct Item {
    lo: V3,
    hi: V3,
    index: usize,
}
struct Node {
    lo: V3,
    hi: V3,
    /// For a leaf, its first item. For the rest, how many nodes are under it, itself included.
    id: usize,
    count: usize,
}

/// Nodes depth first, which is how the game walks them: a miss skips `id` ahead.
fn tree(items: &mut [Item], most: usize, nodes: &mut Vec<Node>, order: &mut Vec<usize>) {
    let edge = |pick: fn(f32, f32) -> f32, of: fn(&Item) -> V3| -> V3 { std::array::from_fn(|i| items.iter().map(|x| of(x)[i]).reduce(pick).unwrap()) };
    let (lo, hi) = (edge(f32::min, |x| x.lo), edge(f32::max, |x| x.hi));
    let at = nodes.len();
    nodes.push(Node { lo, hi, id: order.len(), count: items.len() });
    if items.len() <= most {
        order.extend(items.iter().map(|i| i.index));
        return;
    }
    let mid = |x: &Item, k: usize| x.lo[k] + x.hi[k];
    let spread = |k: usize| items.iter().map(|x| mid(x, k)).fold(f32::MIN, f32::max) - items.iter().map(|x| mid(x, k)).fold(f32::MAX, f32::min);
    let k = (0..3).max_by(|a, b| spread(*a).total_cmp(&spread(*b))).unwrap();
    let half = items.len() / 2;
    items.select_nth_unstable_by(half, |a, b| mid(a, k).total_cmp(&mid(b, k)));
    let (a, b) = items.split_at_mut(half);
    tree(a, most, nodes, order);
    tree(b, most, nodes, order);
    (nodes[at].id, nodes[at].count) = (nodes.len() - at, 0);
}

/// The nodes, split into runs of at most 127, which is as many as the game puts in one.
fn runs(nodes: &[Node], at: usize, out: &mut Vec<(usize, usize)>) {
    let n = &nodes[at];
    let total = if n.count > 0 { 1 } else { n.id };
    if total <= 127 {
        return out.push((at, at + total));
    }
    let mut c = at + 1;
    while c < at + total {
        runs(nodes, c, out);
        c += if nodes[c].count > 0 { 1 } else { nodes[c].id };
    }
}

/// `spare` pads the list, which composites have.
fn put_tree(t: &mut Tail, nodes: &[Node], lo: V3, hi: V3, spare: usize) -> u64 {
    let mid = mul(add(lo, hi), 0.5);
    let step: V3 = std::array::from_fn(|i| (hi[i] - mid[i]).max(1e-3) / 32767.0);
    let row = |lo: V3, hi: V3, a: usize, b: usize| {
        let q = |v: V3, up: bool| -> [i16; 3] { std::array::from_fn(|i| { let x = (v[i] - mid[i]) / step[i]; (if up { x.ceil() } else { x.floor() }) as i16 }) };
        let (l, h) = (q(lo, false), q(hi, true));
        l.into_iter().chain(h).chain([a as i16, b as i16]).flat_map(i16::to_le_bytes).collect::<Vec<u8>>()
    };
    let mut list: Vec<u8> = nodes.iter().flat_map(|n| row(n.lo, n.hi, n.id, n.count)).collect();
    let capacity = nodes.len().max(spare);
    for _ in nodes.len()..capacity {
        list.extend([0; 12]);
        list.extend([1, 0, 0, 0]);
    }
    let mut parts = vec![];
    runs(nodes, 0, &mut parts);
    let trees: Vec<u8> = parts.iter().flat_map(|(a, b)| row(nodes[*a].lo, nodes[*a].hi, *a, *b)).collect();
    let (list, trees) = (t.put(&list), t.put(&trees));
    let mut b = [0u8; 128];
    let mut set = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    set(0, &list.to_le_bytes());
    set(8, &(nodes.len() as u32).to_le_bytes());
    set(12, &(capacity as u32).to_le_bytes());
    for (i, v) in [lo, hi, mid, step.map(|s| 1.0 / s), step].into_iter().enumerate() {
        set(32 + i * 16, &floats(&[v[0], v[1], v[2], f32::NAN]));
    }
    set(112, &trees.to_le_bytes());
    set(120, &(parts.len() as u16).to_le_bytes());
    set(122, &(parts.len() as u16).to_le_bytes());
    t.put(&b)
}

/// What every kind of collision starts with.
fn head(size: usize, (kind, class): (u8, u32), lo: V3, hi: V3, margin: f32) -> Vec<u8> {
    let mut b = vec![0u8; size];
    let c = mul(add(lo, hi), 0.5);
    let mut set = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    set(0, &class.to_le_bytes());
    set(4, &1u32.to_le_bytes());
    set(0x10, &[kind]);
    set(0x14, &floats(&[len(sub(hi, c))]));
    set(0x20, &floats(&[hi[0], hi[1], hi[2], margin]));
    set(0x30, &floats(&lo));
    set(0x3C, &1u32.to_le_bytes());
    set(0x40, &floats(&c));
    set(0x50, &floats(&c));
    set(0x60, &floats(&[1.0, 1.0, 1.0, 1.0]));
    b
}

fn span(polys: &[Poly]) -> [V3; 2] {
    let mut out = [[f32::MAX; 3], [f32::MIN; 3]];
    for p in polys {
        let b = p.shape.bounds();
        (0..3).for_each(|i| (out[0][i], out[1][i]) = (out[0][i].min(b[0][i]), out[1][i].max(b[1][i])));
    }
    out
}

fn split(mut polys: Vec<Poly>, out: &mut Vec<Vec<Poly>>) {
    if polys.len() <= CHUNK {
        return out.push(polys);
    }
    let b = span(&polys);
    let k = (0..3).max_by(|x, y| (b[1][*x] - b[0][*x]).total_cmp(&(b[1][*y] - b[0][*y]))).unwrap();
    let mid = |p: &Poly| { let b = p.shape.bounds(); b[0][k] + b[1][k] };
    let half = polys.len() / 2;
    polys.select_nth_unstable_by(half, |a, b| mid(a).total_cmp(&mid(b)));
    let rest = polys.split_off(half);
    split(polys, out);
    split(rest, out);
}

/// A .ybn holding these shapes.
pub fn write(polys: &[Poly]) -> Result<Resource> {
    let good: Vec<Poly> = polys.iter().copied().filter(|p| {
        let b = p.shape.bounds();
        b.iter().flatten().all(|v| v.is_finite() && v.abs() < 20_000.0) && if let Shape::Triangle(t) = p.shape { area(t) > 1e-6 } else { true }
    }).collect();
    if good.is_empty() {
        return Err(Error::Format("there's nothing solid to save".into()));
    }
    if good.len() > MOST {
        return Err(Error::Unsupported(format!("{} collision shapes is too many. The most is {MOST}.", good.len())));
    }
    let mut chunks = vec![];
    split(good, &mut chunks);
    let mut t = Tail(vec![0; 176]);
    let mut children = vec![];
    for c in &chunks {
        children.push(put_chunk(&mut t, c)?);
    }
    let (lo, hi) = (std::array::from_fn(|i| children.iter().map(|c| c.1[0][i]).reduce(f32::min).unwrap()), std::array::from_fn(|i| children.iter().map(|c| c.1[1][i]).reduce(f32::max).unwrap()));
    let mut root = head(176, COMPOSITE, lo, hi, 0.0);
    let n = children.len();
    let list: Vec<u8> = children.iter().flat_map(|c| c.0.to_le_bytes()).collect();
    let pose: Vec<u8> = [([1.0, 0.0, 0.0], 0u32), ([0.0, 1.0, 0.0], 1), ([0.0, 0.0, 1.0], 1), ([0.0; 3], 0)].iter().flat_map(|(v, w)| floats(v).into_iter().chain(w.to_le_bytes())).collect();
    let boxes: Vec<u8> = children.iter().flat_map(|c| { let [l, h] = c.1; floats(&[l[0], l[1], l[2], f32::from_bits(1), h[0], h[1], h[2], MARGIN]) }).collect();
    let kinds: Vec<u8> = [IS, MEETS].iter().flat_map(|f| f.to_le_bytes()).collect::<Vec<_>>().repeat(n);
    let poses = t.put(&pose.repeat(n));
    let mut set = |at: usize, v: u64| root[at..at + 8].copy_from_slice(&v.to_le_bytes());
    set(0x70, t.put(&list));
    set(0x78, poses);
    set(0x80, poses);
    set(0x88, t.put(&boxes));
    set(0x90, t.put(&kinds));
    set(0x98, t.put(&kinds));
    set(0xA0, n as u64 | (n as u64) << 16);
    if n > 5 {
        let mut items: Vec<Item> = children.iter().enumerate().map(|(index, c)| Item { lo: c.1[0], hi: c.1[1], index }).collect();
        let (mut nodes, mut order) = (vec![], vec![]);
        tree(&mut items, 1, &mut nodes, &mut order);
        // Leaves name the child itself here, because the children stay in their own order.
        nodes.iter_mut().filter(|n| n.count > 0).for_each(|n| n.id = order[n.id]);
        set(0xA8, put_tree(&mut t, &nodes, lo, hi, n * 2 + 1));
    }
    let pages = t.put(&[0; 24]);
    root[8..16].copy_from_slice(&pages.to_le_bytes());
    t.set(BASE, &root);
    Ok(Resource { version: VERSION, ..t.finish(vec![], (VERSION & 15) << 28).map(|mut r| { r.sys_flags = r.sys_flags & 0x0FFF_FFFF | (VERSION >> 4 & 15) << 28; r })? })
}

fn put_chunk(t: &mut Tail, polys: &[Poly]) -> Result<(u64, [V3; 2])> {
    let b = span(polys);
    // Room for things that are perfectly flat, which would otherwise have no scale.
    let (lo, hi) = (b[0].map(|v| v - MARGIN), b[1].map(|v| v + MARGIN));
    let mid = mul(add(lo, hi), 0.5);
    let step: V3 = std::array::from_fn(|i| (hi[i] - mid[i]) / 32767.0);

    let (mut points, mut known): (Vec<[i16; 3]>, HashMap<[i16; 3], u16>) = (vec![], HashMap::new());
    let mut corner = |v: V3| -> u16 {
        let q = std::array::from_fn(|i| ((v[i] - mid[i]) / step[i]).round() as i16);
        *known.entry(q).or_insert_with(|| {
            points.push(q);
            points.len() as u16 - 1
        })
    };
    let mut items: Vec<Item> = polys.iter().enumerate().map(|(index, p)| { let b = p.shape.bounds(); Item { lo: b[0], hi: b[1], index } }).collect();
    let (mut nodes, mut order) = (vec![], vec![]);
    tree(&mut items, 4, &mut nodes, &mut order);

    let mut rows: Vec<[u8; 16]> = vec![];
    let mut edges: HashMap<(u16, u16), Vec<(usize, usize)>> = HashMap::new();
    for (k, i) in order.iter().enumerate() {
        let mut r = [0u8; 16];
        let mut half = |at: usize, v: u16| r[at..at + 2].copy_from_slice(&v.to_le_bytes());
        let kind = match polys[*i].shape {
            Shape::Triangle(c) => {
                let n = c.map(&mut corner);
                (0..3).for_each(|e| {
                    half(4 + e * 2, n[e]);
                    half(10 + e * 2, 0xFFFF);
                    let (a, b) = (n[e], n[(e + 1) % 3]);
                    edges.entry((a.min(b), a.max(b))).or_default().push((k, e));
                });
                r[..4].copy_from_slice(&area(c).to_le_bytes());
                0
            }
            Shape::Sphere(c, radius) => {
                half(2, corner(c));
                r[4..8].copy_from_slice(&radius.to_le_bytes());
                1
            }
            Shape::Capsule(a, b, radius) | Shape::Cylinder(a, b, radius) => {
                half(2, corner(a));
                half(8, corner(b));
                r[4..8].copy_from_slice(&radius.to_le_bytes());
                if matches!(polys[*i].shape, Shape::Capsule(..)) { 2 } else { 4 }
            }
            Shape::Box(c, mut e) => {
                if (0..3).map(|i| cross(e[0], e[1])[i] * e[2][i]).sum::<f32>() < 0.0 {
                    e[2] = mul(e[2], -1.0);
                }
                let p = |x: f32, y: f32, z: f32| add(c, add(mul(e[0], x), add(mul(e[1], y), mul(e[2], z))));
                // The order matters: readers take the edges to be right-handed, and miss a box that isn't.
                for (n, v) in [p(-1., -1., -1.), p(1., -1., 1.), p(-1., 1., 1.), p(1., 1., -1.)].into_iter().enumerate() {
                    half(4 + n * 2, corner(v));
                }
                3
            }
        };
        r[0] = r[0] & 0xF8 | kind;
        rows.push(r);
    }
    if points.len() > 0x7FFF {
        return Err(Error::Unsupported("too many corners in one piece of collision".into()));
    }
    // Triangles name the ones they share edges with, so feet and wheels don't catch on seams.
    for v in edges.values().filter(|v| v.len() > 1) {
        for (n, (k, e)) in v.iter().enumerate() {
            let other = v[if n == 0 { 1 } else { 0 }].0 as u16;
            rows[*k][10 + e * 2..12 + e * 2].copy_from_slice(&other.to_le_bytes());
        }
    }
    let mut materials: Vec<Material> = vec![];
    let mut which = vec![];
    for i in &order {
        let m = polys[*i].material;
        let n = materials.iter().position(|x| *x == m).unwrap_or_else(|| {
            materials.push(m);
            materials.len() - 1
        });
        which.push(u8::try_from(n).ok().filter(|n| *n < 255).ok_or_else(|| Error::Unsupported("more than 255 kinds of surface in one place".into()))?);
    }
    let mut list: Vec<u8> = materials.iter().flat_map(|m| {
        let a = m.kind as u32 | (m.procedural as u32) << 8 | (m.room as u32 & 31) << 16 | (m.density as u32 & 7) << 21 | (m.flags as u32 & 0xFF) << 24;
        a.to_le_bytes().into_iter().chain((m.flags as u32 >> 8).to_le_bytes())
    }).collect();
    list.resize(list.len().max(32), 0);

    let mut g = head(336, TREE, lo, hi, MARGIN);
    let mut set = |at: usize, v: &[u8]| g[at..at + v.len()].copy_from_slice(v);
    set(0x84, &(points.len() as u32).to_le_bytes());
    set(0x88, &t.put(rows.as_flattened()).to_le_bytes());
    set(0x90, &floats(&step));
    set(0xA0, &floats(&mid));
    set(0xB0, &t.put(&points.iter().flatten().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>()).to_le_bytes());
    set(0xD0, &(points.len() as u32).to_le_bytes());
    set(0xD4, &(rows.len() as u32).to_le_bytes());
    set(0xF0, &t.put(&list).to_le_bytes());
    set(0x118, &t.put(&which).to_le_bytes());
    set(0x120, &[materials.len() as u8]);
    set(0x130, &put_tree(t, &nodes, lo, hi, 0).to_le_bytes());
    set(0x140, &[0xFF, 0xFF]);
    Ok((t.put(&g), [lo, hi]))
}

/// How far a ray goes before it hits something solid, and what.
pub fn cast(polys: &[Poly], from: V3, dir: V3) -> Option<(f32, usize)> {
    let mut best: Option<(f32, usize)> = None;
    for (i, p) in polys.iter().enumerate() {
        for t in p.shape.triangles() {
            if let Some(d) = crossing(from, dir, t).filter(|d| best.is_none_or(|b| *d < b.0)) {
                best = Some((d, i));
            }
        }
    }
    best
}

/// Where a ray crosses a triangle, from either side (Moller and Trumbore, 1997).
pub fn crossing(o: V3, d: V3, [a, b, c]: [V3; 3]) -> Option<f32> {
    let dot = |a: V3, b: V3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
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

    fn wood(shape: Shape, room: u8) -> Poly {
        Poly { shape, material: Material { kind: material("wood_solid_medium").unwrap(), room, flags: flags::STAIRS | 1 << 9, ..Default::default() } }
    }

    #[test]
    fn everything_reads_back() {
        let list = [
            wood(Shape::Triangle([[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 4.0, 0.0]]), 1),
            wood(Shape::Box([10.0, 0.0, 1.0], [[1.0, 1.0, 0.0], [-0.5, 0.5, 0.0], [0.0, 0.0, 2.0]]), 2),
            wood(Shape::Sphere([5.0, 5.0, 5.0], 0.5), 3),
            wood(Shape::Capsule([-3.0, 0.0, 0.0], [-3.0, 2.0, 0.0], 0.25), 3),
            wood(Shape::Cylinder([-5.0, 0.0, 0.0], [-5.0, 0.0, 2.0], 0.25), 3),
        ];
        let back = read_ybn(&Resource::parse(&write(&list).unwrap().to_bytes().unwrap()).unwrap()).unwrap();
        assert_eq!(back.len(), list.len());
        for w in &list {
            let same = |a: V3, b: V3| len(sub(a, b)) < 0.002;
            assert!(back.iter().any(|g| g.material == w.material && match (g.shape, w.shape) {
                (Shape::Triangle(a), Shape::Triangle(b)) => (0..3).all(|i| same(a[i], b[i])),
                (Shape::Box(a, d), Shape::Box(b, e)) => same(a, b) && (0..3).all(|i| same(d[i], e[i])),
                (Shape::Sphere(a, r), Shape::Sphere(b, s)) => same(a, b) && r == s,
                (Shape::Capsule(a, c, r), Shape::Capsule(b, d, s)) | (Shape::Cylinder(a, c, r), Shape::Cylinder(b, d, s)) => same(a, b) && same(c, d) && r == s,
                _ => false,
            }), "{w:?} not in {back:?}");
        }
    }

    /// Hills made of many triangles, more than fit in one tree.
    fn hills(n: usize) -> Vec<Poly> {
        let p = |x: usize, y: usize| [x as f32, y as f32, ((x as f32 * 0.3).sin() + (y as f32 * 0.2).cos()) * 2.0];
        (0..n * n).flat_map(|i| {
            let (x, y) = (i % n, i / n);
            [[p(x, y), p(x + 1, y), p(x + 1, y + 1)], [p(x, y), p(x + 1, y + 1), p(x, y + 1)]]
        }).map(|t| wood(Shape::Triangle(t), 0)).collect()
    }

    #[test]
    fn big_ones_are_split_and_every_tree_covers_what_it_should() {
        let list = hills(160);
        let r = Resource::parse(&write(&list).unwrap().to_bytes().unwrap()).unwrap();
        assert_eq!(read_ybn(&r).unwrap().len(), list.len());
        let kids = r.pointers(r.u64(BASE + 0x70).unwrap(), r.u16(BASE + 0xA0).unwrap() as usize).unwrap();
        assert!(kids.len() > 5 && r.u64(BASE + 0xA8).unwrap() != 0);
        // Walk each tree the way the game does, and check every triangle is reached once, inside its box.
        for k in kids {
            let b = r.u64(k + 0x130).unwrap();
            let (nodes, trees, mid, step) = (r.u64(b).unwrap(), r.u64(b + 112).unwrap(), r.vec3(b + 64).unwrap(), r.vec3(b + 96).unwrap());
            let np = r.u32(k + 0xD4).unwrap() as usize;
            let mut hit = vec![0; np];
            let mut polys = vec![];
            read_polys(&r, k, &STILL, &mut polys).unwrap();
            for t in 0..r.u16(b + 120).unwrap() as u64 {
                let (mut n, end) = (r.u16(trees + t * 16 + 12).unwrap(), r.u16(trees + t * 16 + 14).unwrap());
                while n < end {
                    let at = nodes + n as u64 * 16;
                    let (id, count) = (r.u16(at + 12).unwrap() as usize, r.u16(at + 14).unwrap() as usize);
                    for p in id..id + count {
                        hit[p] += 1;
                        let w = polys[p].shape.bounds();
                        for i in 0..3 {
                            let q = |o: u64| r.u16(at + o + i as u64 * 2).unwrap() as i16 as f32 * step[i] + mid[i];
                            assert!(q(0) <= w[0][i] + 0.002 && q(6) >= w[1][i] - 0.002);
                        }
                    }
                    n += 1;
                }
                assert_eq!(n, end);
            }
            assert!(hit.iter().all(|h| *h == 1));
        }
    }

    #[test]
    fn rays_stop_at_the_floor_after_saving() {
        let floor = wood(Shape::Box([0.0, 0.0, -0.1], [[5.0, 0.0, 0.0], [0.0, 5.0, 0.0], [0.0, 0.0, 0.1]]), 0);
        let back = read_ybn(&Resource::parse(&write(&[floor]).unwrap().to_bytes().unwrap()).unwrap()).unwrap();
        let (d, _) = cast(&back, [1.0, 1.0, 3.0], [0.0, 0.0, -1.0]).unwrap();
        assert!((d - 3.0).abs() < 0.002);
        assert!(cast(&back, [9.0, 1.0, 3.0], [0.0, 0.0, -1.0]).is_none());
    }

    #[test]
    fn outsides_face_out() {
        for s in [Shape::Box([1.0; 3], STILL[..3].try_into().unwrap()), Shape::Sphere([1.0; 3], 1.0), Shape::Capsule([1.0; 3], [1.0, 3.0, 1.0], 0.5), Shape::Cylinder([1.0; 3], [3.0, 1.0, 1.0], 0.5)] {
            let b = s.bounds();
            let c = mul(add(b[0], b[1]), 0.5);
            for t in s.triangles() {
                let n = cross(sub(t[1], t[0]), sub(t[2], t[0]));
                let m = mul(add(t[0], add(t[1], t[2])), 1.0 / 3.0);
                assert!((0..3).map(|i| n[i] * (m[i] - c[i])).sum::<f32>() > 0.0, "{s:?}");
            }
        }
    }

    #[test]
    fn rays_hit_triangles_from_both_sides() {
        let t = [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 4.0, 0.0]];
        assert_eq!(crossing([1.0, 1.0, 5.0], [0.0, 0.0, -1.0], t), Some(5.0));
        assert_eq!(crossing([1.0, 1.0, -5.0], [0.0, 0.0, 1.0], t), Some(5.0));
        assert_eq!(crossing([3.0, 3.0, 5.0], [0.0, 0.0, -1.0], t), None);
        assert_eq!(crossing([1.0, 1.0, 5.0], [0.0, 0.0, 1.0], t), None);
    }

    #[test]
    fn materials_match_the_games_numbers() {
        assert_eq!((material("default"), material("Concrete"), material("tarmac")), (Some(0), Some(1), Some(4)));
        assert_eq!(materials()[guess("v_int_WoodFloor01") as usize], "wood_solid_medium");
    }
}
