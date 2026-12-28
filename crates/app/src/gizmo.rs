//! The handles for moving and turning the selected object, and the box around it.

use crate::render::{dot, Dot};
use mapsmith_core::world::{quat_mul, rotate};

type V3 = [f32; 3];
type Q = [f32; 4];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Select,
    Move,
    Rotate,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Handle {
    /// Move along x, y or z.
    Axis(usize),
    /// Slide level, over the ground.
    Level,
    /// Turn about x, y or z.
    Ring(usize),
}

const COLORS: [[u8; 4]; 3] = [[236, 82, 82, 255], [106, 200, 92, 255], [77, 150, 252, 255]];
const HOT: [u8; 4] = [255, 214, 64, 255];

fn add(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] + b[i])
}
fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}
fn mul(a: V3, s: f32) -> V3 {
    a.map(|x| x * s)
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn len(a: V3) -> f32 {
    dot(a, a).sqrt()
}
fn unit(a: V3) -> V3 {
    mul(a, 1.0 / len(a).max(1e-9))
}
fn axis(i: usize) -> V3 {
    std::array::from_fn(|k| (k == i) as u8 as f32)
}
fn on_ring(i: usize, t: f32) -> V3 {
    let (s, c) = t.sin_cos();
    add(mul(axis((i + 1) % 3), c), mul(axis((i + 2) % 3), s))
}

/// Handle size: the same on screen however far away.
fn size(center: V3) -> f32 {
    (len(center) * 0.13).max(0.05)
}

/// A line of steady thickness on screen. Points are relative to the camera.
pub fn line(out: &mut Vec<Dot>, a: V3, b: V3, width: f32, color: [u8; 4]) {
    let side = unit(cross(sub(b, a), a));
    let (sa, sb) = (mul(side, width * len(a)), mul(side, width * len(b)));
    let q = [add(a, sa), sub(a, sa), add(b, sb), sub(b, sb)];
    out.extend([0, 1, 2, 2, 1, 3].map(|i| Dot { at: q[i], color }));
}

pub fn draw_box(out: &mut Vec<Dot>, at: V3, rot: Q, bounds: [V3; 2], scale: V3, color: [u8; 4]) {
    let corner = |i: usize| add(at, rotate(rot, std::array::from_fn(|k| bounds[i >> k & 1][k] * scale[k])));
    for i in 0..8 {
        for k in 0..3 {
            if i >> k & 1 == 0 {
                line(out, corner(i), corner(i | 1 << k), 0.0011, color);
            }
        }
    }
}

pub fn draw(out: &mut Vec<Dot>, tool: Tool, center: V3, hot: Option<Handle>) {
    let s = size(center);
    let color = |h: Handle, i: usize| if hot == Some(h) { HOT } else { COLORS[i] };
    match tool {
        Tool::Select => {}
        Tool::Move => {
            for i in 0..3 {
                let (c, tip) = (color(Handle::Axis(i), i), add(center, mul(axis(i), s)));
                line(out, add(center, mul(axis(i), s * 0.18)), tip, 0.0022, c);
                // An arrow head that faces the camera.
                let side = mul(unit(cross(axis(i), center)), s * 0.055);
                out.extend([add(tip, side), sub(tip, side), add(tip, mul(axis(i), s * 0.2))].map(|at| Dot { at, color: c }));
            }
            let r = s * 0.13;
            let q = [[-r, -r, 0.0], [r, -r, 0.0], [-r, r, 0.0], [r, r, 0.0]].map(|p| add(center, p));
            let c = if hot == Some(Handle::Level) { [255, 214, 64, 210] } else { [235, 235, 235, 150] };
            out.extend([0, 1, 2, 2, 1, 3].map(|i| Dot { at: q[i], color: c }));
        }
        Tool::Rotate => {
            const N: usize = 48;
            for i in 0..3 {
                let p = |k: usize| add(center, mul(on_ring(i, k as f32 / N as f32 * std::f32::consts::TAU), s));
                (0..N).for_each(|k| line(out, p(k), p(k + 1), 0.0018, color(Handle::Ring(i), i)));
            }
        }
    }
}

/// How far a ray from the camera passes from a segment, as a share of the distance to it.
fn miss(dir: V3, a: V3, b: V3) -> f32 {
    (0..=16)
        .map(|k| add(a, mul(sub(b, a), k as f32 / 16.0)))
        .filter(|p| dot(*p, dir) > 0.0)
        .map(|p| len(sub(p, mul(dir, dot(p, dir)))) / len(p))
        .fold(f32::MAX, f32::min)
}

/// Which handle is under the pointer. `center` is relative to the camera.
pub fn hit(tool: Tool, center: V3, dir: V3) -> Option<Handle> {
    let s = size(center);
    let mut found: Vec<(f32, Handle)> = vec![];
    match tool {
        Tool::Select => {}
        Tool::Move => {
            if let Some(p) = plane(center, axis(2), dir) {
                if (0..2).all(|k| (p[k] - center[k]).abs() < s * 0.15) {
                    return Some(Handle::Level);
                }
            }
            found.extend((0..3).map(|i| (miss(dir, add(center, mul(axis(i), s * 0.18)), add(center, mul(axis(i), s * 1.2))), Handle::Axis(i))));
        }
        Tool::Rotate => {
            for i in 0..3 {
                const N: usize = 24;
                let p = |k: usize| add(center, mul(on_ring(i, k as f32 / N as f32 * std::f32::consts::TAU), s));
                found.push(((0..N).map(|k| miss(dir, p(k), p(k + 1))).fold(f32::MAX, f32::min), Handle::Ring(i)));
            }
        }
    }
    found.into_iter().filter(|f| f.0 < 0.012).min_by(|a, b| a.0.total_cmp(&b.0)).map(|f| f.1)
}

/// Where a ray from the camera meets a plane. None when it looks along or away from it.
fn plane(point: V3, normal: V3, dir: V3) -> Option<V3> {
    let d = dot(dir, normal);
    let t = dot(point, normal) / d;
    (d.abs() > 1e-3 && t > 0.0 && t < 1e5).then(|| mul(dir, t))
}

/// A drag in progress. The camera must stay put while it lasts.
pub struct Drag {
    handle: Handle,
    center: V3,
    /// Along the axis, or the point or angle where it began.
    from: V3,
    pub position: V3,
    pub rotation: Q,
}

impl Drag {
    /// `position` is in the world, `center` the same point relative to the camera.
    pub fn new(handle: Handle, center: V3, position: V3, rotation: Q, dir: V3) -> Option<Self> {
        let mut d = Drag { handle, center, from: [0.0; 3], position, rotation };
        d.from = d.measure(dir)?;
        Some(d)
    }

    fn measure(&self, dir: V3) -> Option<V3> {
        match self.handle {
            Handle::Axis(i) => {
                // Nearest point on the axis to the ray.
                let a = axis(i);
                let b = dot(a, dir);
                let k = 1.0 - b * b;
                (k > 1e-4).then(|| [(b * dot(self.center, dir) - dot(self.center, a)) / k, 0.0, 0.0])
            }
            Handle::Level => plane(self.center, axis(2), dir),
            Handle::Ring(i) => {
                let p = sub(plane(self.center, axis(i), dir)?, self.center);
                Some([dot(p, axis((i + 2) % 3)).atan2(dot(p, axis((i + 1) % 3))), 0.0, 0.0])
            }
        }
    }

    /// Where the object should be now, stepping by quarter metres and 15 degrees if asked.
    pub fn update(&self, dir: V3, snap: bool) -> Option<(V3, Q)> {
        let now = sub(self.measure(dir)?, self.from);
        let step = |v: f32, s: f32| if snap { (v / s).round() * s } else { v };
        Some(match self.handle {
            Handle::Axis(i) => (add(self.position, mul(axis(i), step(now[0], 0.25))), self.rotation),
            Handle::Level => (add(self.position, [step(now[0], 0.25), step(now[1], 0.25), 0.0]), self.rotation),
            Handle::Ring(i) => {
                let (s, c) = (step(now[0], 15f32.to_radians()) / 2.0).sin_cos();
                let a = mul(axis(i), s);
                let q = quat_mul([a[0], a[1], a[2], c], self.rotation);
                let l = q.iter().map(|x| x * x).sum::<f32>().sqrt();
                (self.position, q.map(|x| x / l))
            }
        })
    }
}

/// Degrees about x, then y, then z.
pub fn to_degrees([x, y, z, w]: Q) -> V3 {
    let sy = (2.0 * (w * y - z * x)).clamp(-1.0, 1.0);
    let (rx, rz) = if sy.abs() > 0.99999 {
        (0.0, -2.0 * sy.signum() * x.atan2(w))
    } else {
        ((2.0 * (w * x + y * z)).atan2(1.0 - 2.0 * (x * x + y * y)), (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (y * y + z * z)))
    };
    [rx, sy.asin(), rz].map(f32::to_degrees)
}

pub fn from_degrees(d: V3) -> Q {
    let [x, y, z]: [Q; 3] = std::array::from_fn(|i| {
        let (s, c) = (d[i].to_radians() / 2.0).sin_cos();
        let a = mul(axis(i), s);
        [a[0], a[1], a[2], c]
    });
    quat_mul(z, quat_mul(y, x))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: &[f32], b: &[f32]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 2e-3)
    }

    #[test]
    fn degrees_round_trip() {
        for d in [[0.0, 0.0, 90.0], [30.0, -40.0, 170.0], [-120.0, 20.0, -75.0], [0.0, 90.0, 35.0], [0.0, -90.0, 35.0]] {
            let (a, b) = (from_degrees(d), from_degrees(to_degrees(from_degrees(d))));
            assert!(near(&a, &b) || near(&a, &b.map(|x| -x)), "{d:?}");
        }
        assert!(near(&rotate(from_degrees([0.0, 0.0, 90.0]), [1.0, 0.0, 0.0]), &[0.0, 1.0, 0.0]));
    }

    #[test]
    fn dragging_an_arrow_moves_only_along_it() {
        let (center, world) = ([0.0, 10.0, 0.0], [500.0, 10.0, 7.0]);
        let ray = |x: f32| unit([x, 10.0, 0.0]);
        assert_eq!(hit(Tool::Move, center, unit([0.8, 10.0, 0.0])), Some(Handle::Axis(0)));
        assert_eq!(hit(Tool::Move, center, unit([5.0, 10.0, 5.0])), None);
        let d = Drag::new(Handle::Axis(0), center, world, [0.0, 0.0, 0.0, 1.0], ray(0.8)).unwrap();
        assert!(near(&d.update(ray(2.9), false).unwrap().0, &[502.1, 10.0, 7.0]));
        assert!(near(&d.update(ray(2.9), true).unwrap().0, &[502.0, 10.0, 7.0]));
    }

    #[test]
    fn dragging_a_ring_turns_about_it() {
        // Look straight down at the z ring and pull a quarter of the way round.
        let center = [0.0, 0.0, -10.0];
        let ray = |x: f32, y: f32| unit([x, y, -10.0]);
        assert_eq!(hit(Tool::Rotate, center, ray(0.92, 0.92)), Some(Handle::Ring(2)));
        let d = Drag::new(Handle::Ring(2), center, [0.0; 3], [0.0, 0.0, 0.0, 1.0], ray(1.3, 0.0)).unwrap();
        assert!(near(&to_degrees(d.update(ray(0.0, 1.3), false).unwrap().1), &[0.0, 0.0, 90.0]));
    }
}
