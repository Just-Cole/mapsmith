//! The core, callable from the viewer page. One call: hand over a file, get back
//! a JSON description followed by raw geometry and pixels it points into.
//!
//! Reply layout: total length (u32), JSON length (u32), JSON padded to 4 bytes, data.

use mapsmith_core::{drawable, map, resource::Resource, texture, Result};
use serde_json::{json, Value};

#[no_mangle]
pub extern "C" fn ms_alloc(len: usize) -> *mut u8 {
    Box::into_raw(vec![0u8; len].into_boxed_slice()) as *mut u8
}

/// # Safety
/// `p` and `len` must come from `ms_alloc`, or be a reply and its total length.
#[no_mangle]
pub unsafe extern "C" fn ms_free(p: *mut u8, len: usize) {
    drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, len)));
}

/// Kinds: 0 model, 1 textures, 2 map, 3 types.
/// # Safety
/// `p` and `len` must describe a buffer from `ms_alloc`.
#[no_mangle]
pub unsafe extern "C" fn ms_open(kind: u32, p: *const u8, len: usize, max_texture: usize) -> *mut u8 {
    let mut blob = Blob(vec![]);
    let j = match read(kind, std::slice::from_raw_parts(p, len), max_texture, &mut blob) {
        Ok(v) => v,
        Err(e) => {
            blob.0.clear();
            json!({ "error": e.to_string() })
        }
    };
    let mut j = j.to_string().into_bytes();
    j.resize(j.len().next_multiple_of(4), b' ');
    let total = 8 + j.len() + blob.0.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(j.len() as u32).to_le_bytes());
    out.extend(j);
    out.extend(blob.0);
    Box::into_raw(out.into_boxed_slice()) as *mut u8
}

struct Blob(Vec<u8>);
impl Blob {
    /// Append and return the offset, keeping everything 4 byte aligned.
    fn put(&mut self, bytes: impl IntoIterator<Item = u8>) -> usize {
        let at = self.0.len();
        self.0.extend(bytes);
        self.0.resize(self.0.len().next_multiple_of(4), 0);
        at
    }
}

fn textures(res: &Resource, list: &[texture::Texture], max: usize, blob: &mut Blob) -> Vec<Value> {
    list.iter()
        .map(|t| match t.decode(res, max) {
            Ok((w, h, px)) => json!({"name": t.name.to_ascii_lowercase(), "width": t.width, "height": t.height, "format": format!("{:?}", t.format), "w": w, "h": h, "at": blob.put(px)}),
            Err(e) => json!({"name": t.name, "error": e.to_string()}),
        })
        .collect()
}

fn entity(e: &map::Entity) -> Value {
    json!({"archetype": e.archetype, "position": e.position, "rotation": e.rotation, "scale": [e.scale_xy, e.scale_z], "lodDist": e.lod_dist, "mlo": e.is_mlo})
}

fn read(kind: u32, data: &[u8], max: usize, blob: &mut Blob) -> Result<Value> {
    let res = Resource::parse(data)?;
    Ok(match kind {
        0 => {
            let d = drawable::read_ydr(&res)?;
            let lod = d.lods.iter().find(|l| !l.is_empty()).map(Vec::as_slice).unwrap_or(&[]);
            let meshes: Vec<Value> = lod
                .iter()
                .map(|m| {
                    // position 12, normal 12, uv 8, colour 4
                    let mut v = Vec::with_capacity(m.positions.len() * 36);
                    for i in 0..m.positions.len() {
                        for f in m.positions[i].iter().chain(&m.normals[i]).chain(&m.uvs[i]) {
                            v.extend_from_slice(&f.to_le_bytes());
                        }
                        v.extend_from_slice(&m.colors[i]);
                    }
                    let at = blob.put(v);
                    json!({"shader": m.shader, "vertices": at, "vertexCount": m.positions.len(), "indices": blob.put(m.indices.iter().flat_map(|i| i.to_le_bytes())), "indexCount": m.indices.len()})
                })
                .collect();
            let shaders: Vec<Value> = d.shaders.iter().map(|s| json!({"name": s.name, "bucket": s.bucket, "diffuse": s.diffuse.as_ref().map(|t| t.to_ascii_lowercase())})).collect();
            json!({"name": d.name, "min": d.bounds[0], "max": d.bounds[1], "center": d.center, "radius": d.radius, "meshes": meshes, "shaders": shaders, "textures": textures(&res, &d.textures, max, blob)})
        }
        1 => json!({"textures": textures(&res, &texture::read_ytd(&res)?, max, blob)}),
        2 => {
            let m = map::read_ymap(&res)?;
            json!({"name": m.name, "entities": m.entities.iter().map(entity).collect::<Vec<_>>()})
        }
        _ => json!({"archetypes": map::read_ytyp(&res)?.iter().map(|a| json!({
            "name": a.name, "textures": a.texture_dictionary, "rooms": a.rooms, "entities": a.mlo_entities.iter().map(entity).collect::<Vec<_>>()
        })).collect::<Vec<_>>()}),
    })
}
