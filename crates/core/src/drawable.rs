//! Models: .ydr files.

use crate::hash::{name_hash, shader_name};
use crate::resource::Resource;
use crate::texture::{read_dictionary, Texture};
use crate::{Error, Result};

pub struct Drawable {
    pub name: String,
    pub bounds: [[f32; 3]; 2],
    pub center: [f32; 3],
    pub radius: f32,
    pub lod_dists: [f32; 4],
    pub shaders: Vec<Shader>,
    /// High, medium, low, very low.
    pub lods: [Vec<Mesh>; 4],
    pub textures: Vec<Texture>,
    /// Carries its own collision.
    pub solid: bool,
}

pub struct Shader {
    pub name: String,
    /// Render bucket: 0 opaque, 1 alpha, 2 decal, 3 cutout, and so on.
    pub bucket: u8,
    pub diffuse: Option<String>,
    /// Terrain: four ground textures and the mask that mixes them.
    pub layers: Option<[Option<String>; 5]>,
    /// Every texture the material asks for, by parameter name hash.
    pub textures: Vec<(u32, String)>,
}

pub struct Mesh {
    pub shader: u16,
    pub bone: u8,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub colors: Vec<[u8; 4]>,
    /// Second texture coordinates and colour, used to mix terrain. The colour may be absent.
    pub uvs2: Vec<[f32; 2]>,
    pub colors2: Option<Vec<[u8; 4]>>,
    pub indices: Vec<u16>,
}

pub fn read_ydr(res: &Resource) -> Result<Drawable> {
    match res.version {
        165 => Ok(Drawable { solid: res.u64(0x5000_00C8)? != 0, ..read_drawable(res, 0x5000_0000)? }),
        159 => Err(Error::Unsupported("models from GTA V Enhanced".into())),
        v => Err(Error::Format(format!("not a model (resource version {v})"))),
    }
}

/// A .ydd: several models in one file, keyed by name hash.
pub fn read_ydd(r: &Resource) -> Result<Vec<(u32, Drawable)>> {
    if r.version != 165 {
        return Err(Error::Unsupported(format!("model dictionary version {}", r.version)));
    }
    let b = 0x5000_0000;
    let (hashes, n) = (r.u64(b + 0x20)?, r.u16(b + 0x28)? as usize);
    let list = r.pointers(r.u64(b + 0x30)?, r.u16(b + 0x38)? as usize)?;
    list.into_iter().take(n).enumerate().map(|(i, p)| Ok((r.u32(hashes + i as u64 * 4)?, read_drawable(r, p)?))).collect()
}

/// The main model of a .yft (breakable props and vehicles).
pub fn read_yft(r: &Resource) -> Result<Drawable> {
    if r.version != 162 {
        return Err(Error::Unsupported(format!("fragment version {}", r.version)));
    }
    Ok(Drawable { solid: true, ..read_drawable(r, r.u64(0x5000_0030)?)? })
}

fn read_drawable(r: &Resource, p: u64) -> Result<Drawable> {
    let (mut shaders, mut textures) = (vec![], vec![]);
    let group = r.u64(p + 0x10)?;
    if group != 0 {
        let dict = r.u64(group + 8)?;
        if dict != 0 {
            textures = read_dictionary(r, dict)?;
        }
        for s in r.pointers(r.u64(group + 0x10)?, r.u16(group + 0x18)? as usize)? {
            shaders.push(read_shader(r, s)?);
        }
    }
    let mut lods: [Vec<Mesh>; 4] = Default::default();
    for (i, lod) in lods.iter_mut().enumerate() {
        let head = r.u64(p + 0x50 + i as u64 * 8)?;
        if head == 0 {
            continue;
        }
        for m in r.pointers(r.u64(head)?, r.u16(head + 8)? as usize)? {
            read_model(r, m, lod)?;
        }
    }
    Ok(Drawable {
        name: r.cstr(r.u64(p + 0xA8)?).unwrap_or_default(),
        bounds: [r.vec3(p + 0x30)?, r.vec3(p + 0x40)?],
        center: r.vec3(p + 0x20)?,
        radius: r.f32(p + 0x2C)?,
        lod_dists: r.vec4(p + 0x70)?,
        shaders,
        lods,
        textures,
        solid: false,
    })
}

fn read_shader(r: &Resource, p: u64) -> Result<Shader> {
    let (params, name, n) = (r.u64(p)?, r.u32(p + 8)?, r.u8(p + 0x10)? as u64);
    let mut slots = Vec::new();
    let mut size = n * 16;
    for i in 0..n {
        let q = params + i * 16;
        match r.u8(q)? {
            0 => slots.push((i, r.u64(q + 8)?)),
            vectors => size += 16 * vectors as u64,
        }
    }
    let mut textures = Vec::new();
    for (i, t) in slots {
        if t != 0 {
            textures.push((r.u32(params + size + i * 4)?, r.cstr(r.u64(t + 0x28)?)?));
        }
    }
    let find = |n: &str| textures.iter().find(|t| t.0 == name_hash(n)).map(|t| t.1.clone());
    let layers = ["texturesampler_layer0", "texturesampler_layer1", "texturesampler_layer2", "texturesampler_layer3", "lookupsampler"].map(find);
    let layers = layers[0].is_some().then_some(layers);
    // The colour texture has a few names. Failing those, take one that isn't known to be something else.
    const COLOR: [&str; 6] = ["diffusesampler", "platebgsampler", "diffusesampler2", "diffuseextrasampler", "texturesamplerdiffpal", "texturesamp"];
    const OTHER: [&str; 22] = [
        "bumpsampler", "specsampler", "detailsampler", "tintpalettesampler", "distancemapsampler", "heightsampler", "environmentsampler",
        "flowsampler", "fogsampler", "foamsampler", "lookupsampler", "dirtsampler", "dirtbumpsampler", "stipplesampler", "furmasksampler",
        "platebgbumpsampler", "fontsampler", "fontnormalsampler", "comboheightsamplerfur01", "comboheightsamplerfur23",
        "comboheightsamplerfur45", "comboheightsamplerfur67",
    ];
    let diffuse = COLOR.iter().find_map(|n| find(n)).or_else(|| layers.as_ref().and_then(|l| l[0].clone())).or_else(|| {
        textures.iter().find(|t| !OTHER.iter().any(|n| t.0 == name_hash(n))).map(|t| t.1.clone())
    });
    Ok(Shader { name: shader_name(name), bucket: r.u8(p + 0x11)?, diffuse, layers, textures })
}

fn read_model(r: &Resource, p: u64, out: &mut Vec<Mesh>) -> Result<()> {
    let n = r.u16(p + 0x10)? as usize;
    let map = r.u64(p + 0x20)?;
    let bone = r.u8(p + 0x2B)?;
    for (i, g) in r.pointers(r.u64(p + 8)?, n)?.into_iter().enumerate() {
        if g == 0 {
            continue;
        }
        let shader = if map == 0 { 0 } else { r.u16(map + i as u64 * 2)? };
        out.push(read_geometry(r, g, shader, bone)?);
    }
    Ok(())
}

/// Byte size of a vertex component type.
fn component_size(t: u64) -> usize {
    match t {
        1 | 2 | 8 | 9 | 10 => 4,
        3 | 5 => 8,
        6 => 12,
        7 => 16,
        _ => 0,
    }
}

fn half(b: &[u8]) -> f32 {
    let h = u16::from_le_bytes([b[0], b[1]]) as u32;
    let (s, e, m) = (if h >> 15 == 1 { -1.0 } else { 1.0 }, h >> 10 & 31, (h & 1023) as f32);
    s * match e {
        0 => m * 2f32.powi(-24),
        31 => 0.0,
        _ => (1.0 + m / 1024.0) * 2f32.powi(e as i32 - 15),
    }
}

fn read_geometry(r: &Resource, p: u64, shader: u16, bone: u8) -> Result<Mesh> {
    let (vb, ib) = (r.u64(p + 0x18)?, r.u64(p + 0x38)?);
    let stride = r.u16(vb + 8)? as usize;
    let count = r.u32(vb + 0x18)? as usize;
    let decl = r.u64(vb + 0x30)?;
    let (flags, types) = (r.u32(decl)?, r.u64(decl + 8)?);

    let (mut offs, mut end) = ([None; 16], 0);
    for (k, o) in offs.iter_mut().enumerate() {
        if flags >> k & 1 == 1 {
            let t = types >> (k * 4) & 15;
            *o = Some((end, t));
            end += component_size(t);
        }
    }
    if end > stride {
        return Err(Error::Format("vertex layout is bigger than the vertex".into()));
    }
    // Some exporters fill in only the second data pointer, or only the geometry's own.
    let mut at = 0;
    for slot in [vb + 0x10, vb + 0x20, p + 0x78] {
        if at == 0 {
            at = r.u64(slot)?;
        }
    }
    let data = if count == 0 { &[][..] } else { r.bytes(at, count.saturating_mul(stride))? };
    let f = |b: &[u8]| f32::from_le_bytes(b[..4].try_into().unwrap());
    let mut m = Mesh { shader, bone, positions: vec![], normals: vec![], uvs: vec![], colors: vec![], uvs2: vec![], colors2: offs[5].map(|_| vec![]), indices: vec![] };
    for v in data.chunks_exact(stride.max(1)) {
        if let Some((o, t)) = offs[0] {
            m.positions.push(match t {
                6 | 7 => [f(&v[o..]), f(&v[o + 4..]), f(&v[o + 8..])],
                3 => [half(&v[o..]), half(&v[o + 2..]), half(&v[o + 4..])],
                _ => return Err(Error::Unsupported(format!("vertex position type {t}"))),
            });
        }
        m.normals.push(match offs[3] {
            Some((o, 6 | 7)) => [f(&v[o..]), f(&v[o + 4..]), f(&v[o + 8..])],
            Some((o, 3)) => [half(&v[o..]), half(&v[o + 2..]), half(&v[o + 4..])],
            Some((o, 8..=10)) => std::array::from_fn(|i| v[o + i] as i8 as f32 / 127.0),
            _ => [0.0, 0.0, 1.0],
        });
        m.colors.push(match offs[4] {
            Some((o, 8..=10)) => v[o..o + 4].try_into().unwrap(),
            _ => [255; 4],
        });
        let uv = |slot: Option<(usize, u64)>| match slot {
            Some((o, 5..=7)) => [f(&v[o..]), f(&v[o + 4..])],
            Some((o, 1 | 3)) => [half(&v[o..]), half(&v[o + 2..])],
            _ => [0.0; 2],
        };
        m.uvs.push(uv(offs[6]));
        m.uvs2.push(uv(offs[7].or(offs[6])));
        if let (Some(c), Some((o, t))) = (&mut m.colors2, offs[5]) {
            c.push(if matches!(t, 8..=10) { v[o..o + 4].try_into().unwrap() } else { [0; 4] });
        }
    }
    let ni = r.u32(ib + 8)? as usize;
    if ni > 0 {
        m.indices = r.bytes(r.u64(ib + 0x10)?, ni.saturating_mul(2))?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    }
    if m.indices.iter().any(|i| *i as usize >= m.positions.len()) {
        return Err(Error::Format("a triangle points at a vertex that doesn't exist".into()));
    }
    Ok(m)
}
