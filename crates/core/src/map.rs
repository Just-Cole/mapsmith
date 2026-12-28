//! Map placements (.ymap) and archetype definitions (.ytyp).

use crate::meta::{Meta, Struct, Value};
use crate::resource::Resource;
use crate::{Error, Result};

#[derive(Clone, Debug)]
pub struct Entity {
    pub archetype: u32,
    pub guid: u32,
    pub flags: u32,
    pub position: [f32; 3],
    /// World rotation as x, y, z, w.
    pub rotation: [f32; 4],
    pub scale_xy: f32,
    pub scale_z: f32,
    pub lod_dist: f32,
    pub child_lod_dist: f32,
    pub parent_index: i32,
    /// 0 is full detail, 1 to 4 ever coarser stand-ins, 5 full detail with no stand-in, 6 coarsest.
    pub lod_level: i32,
    pub num_children: u32,
    pub is_mlo: bool,
}

impl Entity {
    fn read(s: &Struct) -> Self {
        let is_mlo = s.is("CMloInstanceDef");
        Entity {
            archetype: s.get("archetypeName").hash(),
            guid: s.get("guid").int() as u32,
            flags: s.get("flags").int() as u32,
            position: s.get("position").vec3(),
            rotation: flip(s.get("rotation").vec4(), is_mlo),
            scale_xy: s.get("scaleXY").f32(),
            scale_z: s.get("scaleZ").f32(),
            lod_dist: s.get("lodDist").f32(),
            child_lod_dist: s.get("childLodDist").f32(),
            lod_level: s.get("lodLevel").int() as i32,
            num_children: s.get("numChildren").int() as u32,
            parent_index: s.get("parentIndex").int() as i32,
            is_mlo,
        }
    }
}

/// Ordinary entities store the inverse of their rotation. MLO instances don't.
fn flip(q: [f32; 4], is_mlo: bool) -> [f32; 4] {
    if is_mlo { q } else { [-q[0], -q[1], -q[2], q[3]] }
}

pub struct Ymap {
    pub name: u32,
    pub parent: u32,
    pub flags: u32,
    pub streaming_extents: [[f32; 3]; 2],
    pub entities_extents: [[f32; 3]; 2],
    pub entities: Vec<Entity>,
}

fn root(res: &Resource, want: &str) -> Result<Struct> {
    let r = Meta::parse(res)?.root()?;
    if r.is(want) { Ok(r) } else { Err(Error::Format(format!("this metadata file isn't a {want}"))) }
}

pub fn read_ymap(res: &Resource) -> Result<Ymap> {
    let r = root(res, "CMapData")?;
    Ok(Ymap {
        name: r.get("name").hash(),
        parent: r.get("parent").hash(),
        flags: r.get("flags").int() as u32,
        streaming_extents: [r.get("streamingExtentsMin").vec3(), r.get("streamingExtentsMax").vec3()],
        entities_extents: [r.get("entitiesExtentsMin").vec3(), r.get("entitiesExtentsMax").vec3()],
        entities: r.get("entities").structs().map(Entity::read).collect(),
    })
}

#[derive(Clone, Copy, Debug)]
pub struct Transform {
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub scale_xy: f32,
    pub scale_z: f32,
}

/// Move, turn or scale one entity, touching nothing else but the map's extents.
/// `radius` is the model's bounding radius. The extents only ever grow, because an
/// entity outside them doesn't stream in.
pub fn set_entity_transform(res: &mut Resource, index: usize, t: Transform, radius: f32) -> Result<()> {
    let all = t.position.iter().chain(&t.rotation).chain([&t.scale_xy, &t.scale_z, &radius]);
    if !all.into_iter().all(|f| f.is_finite()) {
        return Err(Error::Format("position, rotation and scale must be real numbers".into()));
    }
    let r = root(res, "CMapData")?;
    let Value::Array(list) = r.get("entities") else {
        return Err(Error::Format("this map has no entities".into()));
    };
    let Some(Value::Struct(e)) = list.get(index) else {
        return Err(Error::Format(format!("no entity number {index}")));
    };
    let mut edits: Vec<(u64, Vec<f32>)> = Vec::new();
    let mut put = |s: &Struct, name: &str, v: &[f32]| -> Result<()> {
        let f = s.field(name).ok_or_else(|| Error::Format(format!("entity has no {name} field")))?;
        edits.push((s.addr + f.offset as u64, v.to_vec()));
        Ok(())
    };
    put(e, "position", &t.position)?;
    put(e, "rotation", &flip(t.rotation, e.is("CMloInstanceDef")))?;
    put(e, "scaleXY", &[t.scale_xy])?;
    put(e, "scaleZ", &[t.scale_z])?;
    let size = radius * t.scale_xy.abs().max(t.scale_z.abs());
    let lod = e.get("lodDist").f32().max(0.0);
    for (kind, pad) in [("entities", size), ("streaming", size + lod)] {
        let (lo, hi) = (format!("{kind}ExtentsMin"), format!("{kind}ExtentsMax"));
        let (a, b) = (r.get(&lo).vec3(), r.get(&hi).vec3());
        put(&r, &lo, &std::array::from_fn::<_, 3, _>(|i| a[i].min(t.position[i] - pad)))?;
        put(&r, &hi, &std::array::from_fn::<_, 3, _>(|i| b[i].max(t.position[i] + pad)))?;
    }
    for (p, v) in edits {
        res.write(p, &v.iter().flat_map(|f| f.to_le_bytes()).collect::<Vec<_>>())?;
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Archetype {
    pub name: u32,
    pub texture_dictionary: u32,
    /// Non-zero when the model lives inside a .ydd of this name.
    pub drawable_dictionary: u32,
    pub asset_name: u32,
    pub lod_dist: f32,
    pub bounds: [[f32; 3]; 2],
    pub radius: f32,
    /// Interior entities, positioned relative to the MLO. Empty for ordinary props.
    pub mlo_entities: Vec<Entity>,
    pub rooms: Vec<String>,
}

pub fn read_ytyp(res: &Resource) -> Result<Vec<Archetype>> {
    let r = root(res, "CMapTypes")?;
    Ok(r.get("archetypes")
        .structs()
        .map(|a| Archetype {
            name: a.get("name").hash(),
            texture_dictionary: a.get("textureDictionary").hash(),
            drawable_dictionary: a.get("drawableDictionary").hash(),
            asset_name: a.get("assetName").hash(),
            lod_dist: a.get("lodDist").f32(),
            bounds: [a.get("bbMin").vec3(), a.get("bbMax").vec3()],
            radius: a.get("bsRadius").f32(),
            mlo_entities: a.get("entities").structs().map(Entity::read).collect(),
            rooms: a
                .get("rooms")
                .structs()
                .map(|s| if let Value::Str(n) = s.get("name") { n.clone() } else { String::new() })
                .collect(),
        })
        .collect())
}
