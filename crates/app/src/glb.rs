//! Write a model as .glb, which Blender opens with its textures in place.
//! Layout: https://registry.khronos.org/glTF/specs/2.0/glTF-2.0.html

use mapsmith_core::drawable::Drawable;
use mapsmith_core::hash::name_hash;
use serde_json::{json, Value};
use std::collections::HashMap;

/// Width, height and RGBA pixels.
pub type Picture = (usize, usize, Vec<u8>);

struct File {
    bytes: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}
impl File {
    fn view(&mut self, data: &[u8], target: Option<u32>) -> usize {
        self.bytes.resize(self.bytes.len().next_multiple_of(4), 0);
        let mut v = json!({ "buffer": 0, "byteOffset": self.bytes.len(), "byteLength": data.len() });
        if let Some(t) = target {
            v["target"] = json!(t);
        }
        self.bytes.extend_from_slice(data);
        self.views.push(v);
        self.views.len() - 1
    }
    fn floats(&mut self, data: &[f32], kind: &str, n: usize) -> usize {
        let bytes: Vec<u8> = data.iter().flat_map(|f| f.to_le_bytes()).collect();
        let view = self.view(&bytes, Some(34962));
        self.accessors.push(json!({ "bufferView": view, "componentType": 5126, "count": data.len() / n, "type": kind }));
        self.accessors.len() - 1
    }
}

/// The game has Z up and glTF has Y up.
fn up([x, y, z]: [f32; 3]) -> [f32; 3] {
    [x, z, -y]
}

pub fn write(name: &str, d: &Drawable, textures: &HashMap<u32, Picture>) -> Result<Vec<u8>, String> {
    let mut f = File { bytes: vec![], views: vec![], accessors: vec![] };
    let (mut images, mut image_of) = (vec![], HashMap::new());
    let mut materials = vec![];
    for s in &d.shaders {
        let picture = s.diffuse.clone().or_else(|| s.layers.as_ref().and_then(|l| l[0].clone()));
        let mut m = json!({ "name": picture.as_deref().unwrap_or(&s.name), "doubleSided": true, "pbrMetallicRoughness": { "metallicFactor": 0.0, "roughnessFactor": 0.8 }, "extras": { "gta_shader": s.name } });
        match s.bucket {
            1 | 2 | 7 => m["alphaMode"] = json!("BLEND"),
            3 => m["alphaMode"] = json!("MASK"),
            _ => {}
        }
        if let Some((n, p)) = picture.as_ref().and_then(|n| Some((n, textures.get(&name_hash(n))?))) {
            let i = match image_of.get(n) {
                Some(i) => *i,
                None => {
                    let view = f.view(&png(p)?, None);
                    images.push(json!({ "name": n, "bufferView": view, "mimeType": "image/png" }));
                    image_of.insert(n.clone(), images.len() - 1);
                    images.len() - 1
                }
            };
            m["pbrMetallicRoughness"]["baseColorTexture"] = json!({ "index": i });
        }
        materials.push(m);
    }
    let mut primitives = vec![];
    // The most detailed version there is.
    for g in d.lods.iter().find(|l| !l.is_empty()).ok_or("that model has no shape")? {
        if g.indices.is_empty() || g.positions.is_empty() {
            continue;
        }
        let points: Vec<[f32; 3]> = g.positions.iter().map(|p| up(*p)).collect();
        let at = f.floats(points.as_flattened(), "VEC3", 3);
        let edge = |i: usize, pick: fn(f32, f32) -> f32| points.iter().map(|p| p[i]).reduce(pick).unwrap();
        f.accessors[at]["min"] = json!([edge(0, f32::min), edge(1, f32::min), edge(2, f32::min)]);
        f.accessors[at]["max"] = json!([edge(0, f32::max), edge(1, f32::max), edge(2, f32::max)]);
        // glTF wants directions of length one, and some exporters leave zeros.
        let normals: Vec<[f32; 3]> = g.normals.iter().map(|n| {
            let l = n.iter().map(|c| c * c).sum::<f32>().sqrt();
            up(if l > 1e-6 { n.map(|c| c / l) } else { [0.0, 0.0, 1.0] })
        }).collect();
        let normals = f.floats(normals.as_flattened(), "VEC3", 3);
        let uvs = f.floats(g.uvs.as_flattened(), "VEC2", 2);
        let indices: Vec<u8> = g.indices.iter().flat_map(|i| i.to_le_bytes()).collect();
        let view = f.view(&indices, Some(34963));
        f.accessors.push(json!({ "bufferView": view, "componentType": 5123, "count": g.indices.len(), "type": "SCALAR" }));
        let mut p = json!({ "attributes": { "POSITION": at, "NORMAL": normals, "TEXCOORD_0": uvs }, "indices": f.accessors.len() - 1 });
        if (g.shader as usize) < materials.len() {
            p["material"] = json!(g.shader);
        }
        primitives.push(p);
    }
    if primitives.is_empty() {
        return Err("that model has no shape".into());
    }
    f.bytes.resize(f.bytes.len().next_multiple_of(4), 0);
    let mut j = json!({
        "asset": { "version": "2.0", "generator": "Mapsmith" }, "scene": 0, "scenes": [{ "nodes": [0] }],
        "nodes": [{ "name": name, "mesh": 0 }], "meshes": [{ "name": name, "primitives": primitives }],
        "buffers": [{ "byteLength": f.bytes.len() }], "bufferViews": f.views, "accessors": f.accessors,
    });
    // Empty lists aren't allowed.
    if !materials.is_empty() {
        j["materials"] = json!(materials);
    }
    if !images.is_empty() {
        j["textures"] = (0..images.len()).map(|i| json!({ "source": i })).collect();
        j["images"] = json!(images);
    }
    let mut text = j.to_string().into_bytes();
    text.resize(text.len().next_multiple_of(4), b' ');
    let mut out = b"glTF".to_vec();
    for n in [2, 12 + 8 + text.len() + 8 + f.bytes.len(), text.len()] {
        out.extend((n as u32).to_le_bytes());
    }
    out.extend(b"JSON");
    out.extend(text);
    out.extend((f.bytes.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(f.bytes);
    Ok(out)
}

fn png((w, h, pixels): &Picture) -> Result<Vec<u8>, String> {
    let mut out = vec![];
    let mut e = png::Encoder::new(&mut out, *w as u32, *h as u32);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.write_header().and_then(|mut w| w.write_image_data(pixels)).map_err(|e| e.to_string())?;
    Ok(out)
}
