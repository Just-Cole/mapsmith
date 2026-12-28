//! Interiors: the MLO definitions in .ytyp files, with their rooms, portals and contents.
//!
//! Changing one leaves the rest of its file as it was, in the way `mapedit` does for maps.

use crate::hash::{joaat, name_hash};
use crate::map::{root, Entity};
use crate::mapedit::{array, floats, new_file, Edit};
use crate::meta::{Struct, Value};
use crate::resource::Resource;
use crate::{Error, Result};

/// Block names for lists of plain values.
const POINTERS: u32 = 7;
const CHARS: u32 = 0x10;
const UINTS: u32 = 0x15;
const VECTORS: u32 = 0x33;

#[derive(Clone, Debug, PartialEq)]
pub struct Room {
    pub name: String,
    pub bounds: [[f32; 3]; 2],
    pub blend: f32,
    pub timecycle: u32,
    pub timecycle2: u32,
    pub flags: u32,
    pub floor: i32,
    pub exterior_depth: i32,
    /// Numbers of the entities in it.
    pub objects: Vec<u32>,
}

impl Room {
    pub fn new(name: &str, bounds: [[f32; 3]; 2]) -> Self {
        // The values CodeWalker starts a room with.
        Room { name: name.into(), bounds, blend: 1.0, timecycle: 0, timecycle2: 0, flags: 96, floor: 0, exterior_depth: -1, objects: vec![] }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Portal {
    pub from: u32,
    pub to: u32,
    pub flags: u32,
    pub mirror_priority: u32,
    pub opacity: u32,
    pub audio_occlusion: u32,
    pub corners: Vec<[f32; 3]>,
    /// Numbers of the entities that open and close it, such as doors.
    pub objects: Vec<u32>,
}

#[derive(Clone, Debug)]
pub struct EntitySet {
    pub name: u32,
    pub entities: Vec<Entity>,
}

#[derive(Clone, Debug)]
pub struct Mlo {
    pub name: u32,
    pub lod_dist: f32,
    pub bounds: [[f32; 3]; 2],
    pub entities: Vec<Entity>,
    pub rooms: Vec<Room>,
    pub portals: Vec<Portal>,
    /// Read only, and kept as they are.
    pub sets: Vec<EntitySet>,
}

fn numbers(v: &Value) -> Vec<u32> {
    if let Value::Array(a) = v { a.iter().map(|x| x.int() as u32).collect() } else { vec![] }
}

fn read(a: &Struct) -> Mlo {
    let entities = |s: &Struct| s.get("entities").structs().map(Entity::read).collect();
    Mlo {
        name: a.get("name").hash(),
        lod_dist: a.get("lodDist").f32(),
        bounds: [a.get("bbMin").vec3(), a.get("bbMax").vec3()],
        entities: entities(a),
        rooms: a
            .get("rooms")
            .structs()
            .map(|r| Room {
                name: if let Value::Str(n) = r.get("name") { n.clone() } else { String::new() },
                bounds: [r.get("bbMin").vec3(), r.get("bbMax").vec3()],
                blend: r.get("blend").f32(),
                timecycle: r.get("timecycleName").hash(),
                timecycle2: r.get("secondaryTimecycleName").hash(),
                flags: r.get("flags").int() as u32,
                floor: r.get("floorId").int() as i32,
                exterior_depth: r.get("exteriorVisibiltyDepth").int() as i32,
                objects: numbers(r.get("attachedObjects")),
            })
            .collect(),
        portals: a
            .get("portals")
            .structs()
            .map(|p| Portal {
                from: p.get("roomFrom").int() as u32,
                to: p.get("roomTo").int() as u32,
                flags: p.get("flags").int() as u32,
                mirror_priority: p.get("mirrorPriority").int() as u32,
                opacity: p.get("opacity").int() as u32,
                audio_occlusion: p.get("audioOcclusion").int() as u32,
                corners: if let Value::Array(c) = p.get("corners") { c.iter().map(Value::vec3).collect() } else { vec![] },
                objects: numbers(p.get("attachedObjects")),
            })
            .collect(),
        sets: a.get("entitySets").structs().map(|s| EntitySet { name: s.get("name").hash(), entities: entities(s) }).collect(),
    }
}

/// The interiors defined in a .ytyp.
pub fn read_mlos(res: &Resource) -> Result<Vec<Mlo>> {
    Ok(root(res, "CMapTypes")?.get("archetypes").structs().filter(|a| a.is("CMloArchetypeDef")).map(read).collect())
}

/// An ordinary model's entry in a .ytyp.
#[derive(Clone, Debug)]
pub struct ModelType {
    pub name: u32,
    pub texture_dictionary: u32,
    /// The model carries its own collision.
    pub solid: bool,
    pub lod_dist: f32,
    pub bounds: [[f32; 3]; 2],
    pub center: [f32; 3],
    pub radius: f32,
}

/// The part ordinary models and interiors share.
fn archetype(size: usize, m: &ModelType, interior: bool) -> Vec<u8> {
    let mut b = vec![0u8; size];
    let mut set = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    set(8, &floats(&[m.lod_dist]));
    set(12, &32u32.to_le_bytes()); // static
    set(32, &floats(&m.bounds[0]));
    set(48, &floats(&m.bounds[1]));
    set(64, &floats(&m.center));
    set(80, &floats(&[m.radius, 100.0]));
    set(88, &m.name.to_le_bytes());
    set(92, &m.texture_dictionary.to_le_bytes());
    set(104, &if m.solid { m.name } else { 0 }.to_le_bytes());
    // A drawable, or for interiors nothing, because their contents are the model.
    set(108, &if interior { 4u32 } else { 2 }.to_le_bytes());
    set(112, &m.name.to_le_bytes());
    b
}

/// A new .ytyp with these models and, if asked for, an empty interior.
pub fn blank(file: &str, models: &[ModelType], interior: Option<&str>) -> Result<Resource> {
    let mut structs = vec!["CMapTypes", "CBaseArchetypeDef"];
    let (mut blocks, mut pointers) = (vec![(joaat("CMapTypes"), vec![0u8; 80])], vec![]);
    if !models.is_empty() {
        blocks.push((joaat("CBaseArchetypeDef"), models.iter().flat_map(|m| archetype(144, m, false)).collect()));
        pointers.extend((0..models.len() as u64).map(|i| 2 | (i * 144) << 12));
    }
    if let Some(name) = interior {
        structs.extend(["CMloArchetypeDef", "CMloRoomDef", "CMloPortalDef", "CMloEntitySet", "CMloTimeCycleModifier"]);
        let m = ModelType { name: name_hash(name), texture_dictionary: 0, solid: false, lod_dist: 200.0, bounds: [[0.0; 3]; 2], center: [0.0; 3], radius: 0.0 };
        blocks.push((joaat("CMloArchetypeDef"), archetype(240, &m, true)));
        pointers.push(blocks.len() as u64);
    }
    blocks[0].1[40..44].copy_from_slice(&name_hash(file).to_le_bytes());
    if !pointers.is_empty() {
        let list = array(blocks.len() as u64 + 1, pointers.len());
        blocks[0].1[24..40].copy_from_slice(&list);
        blocks.push((POINTERS, pointers.iter().flat_map(|p| p.to_le_bytes()).collect()));
    }
    new_file(file, &structs, &["rage__fwArchetypeDef__eAssetType"], &blocks)
}

/// `res` with one interior's contents, rooms and portals replaced. Its bounds and the number
/// of portals in each room are worked out here.
pub fn write(res: &Resource, mlo: &Mlo) -> Result<Resource> {
    check(mlo)?;
    let types = root(res, "CMapTypes")?;
    let at = types.get("archetypes").structs().find(|a| a.is("CMloArchetypeDef") && a.get("name").hash() == mlo.name).ok_or_else(|| Error::Format("that interior isn't in this file".into()))?.addr;
    let mut t = Edit::new(res)?;
    let entities = t.entities(&mlo.entities)?;
    t.set(at + 152, &entities);

    let uints = |t: &mut Edit, v: &[u32]| -> Result<[u8; 16]> {
        if v.is_empty() {
            return Ok([0; 16]);
        }
        Ok(array(t.block(UINTS, &v.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<_>>())?, v.len()))
    };
    let names: Vec<u8> = mlo.rooms.iter().flat_map(|r| r.name.bytes().chain([0])).collect();
    let names = if names.is_empty() { 0 } else { t.block(CHARS, &names)? };
    let (mut rooms, mut offset) = (vec![], 0u64);
    for (i, r) in mlo.rooms.iter().enumerate() {
        let mut b = [0u8; 112];
        let mut set = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
        if !r.name.is_empty() {
            set(8, &array(names | offset << 12, r.name.len()));
        }
        offset += r.name.len() as u64 + 1;
        set(32, &floats(&r.bounds[0]));
        set(48, &floats(&r.bounds[1]));
        set(64, &floats(&[r.blend]));
        let portals = mlo.portals.iter().filter(|p| p.from == i as u32 || p.to == i as u32).count() as u32;
        for (at, v) in [(68, r.timecycle), (72, r.timecycle2), (76, r.flags), (80, portals), (84, r.floor as u32), (88, r.exterior_depth as u32)] {
            set(at, &v.to_le_bytes());
        }
        set(96, &uints(&mut t, &r.objects)?);
        rooms.extend(b);
    }
    let mut portals = vec![];
    for p in &mlo.portals {
        let mut b = [0u8; 64];
        for (i, v) in [p.from, p.to, p.flags, p.mirror_priority, p.opacity, p.audio_occlusion].into_iter().enumerate() {
            b[8 + i * 4..12 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        let corners: Vec<u8> = p.corners.iter().flat_map(|c| floats(&[c[0], c[1], c[2], f32::NAN])).collect();
        b[32..48].copy_from_slice(&array(t.block(VECTORS, &corners)?, p.corners.len()));
        b[48..64].copy_from_slice(&uints(&mut t, &p.objects)?);
        portals.extend(b);
    }
    for (name, field, data, n) in [("CMloRoomDef", 168, rooms, mlo.rooms.len()), ("CMloPortalDef", 184, portals, mlo.portals.len())] {
        t.describe(name);
        let list = if n == 0 { [0; 16] } else { array(t.block(joaat(name), &data)?, n) };
        t.set(at + field, &list);
    }

    let [lo, hi] = mlo.bounds;
    let center: [f32; 3] = std::array::from_fn(|i| (lo[i] + hi[i]) / 2.0);
    let radius = (0..3).map(|i| (hi[i] - center[i]).powi(2)).sum::<f32>().sqrt();
    t.set(at + 8, &floats(&[mlo.lod_dist]));
    t.set(at + 32, &floats(&lo));
    t.set(at + 48, &floats(&hi));
    t.set(at + 64, &floats(&center));
    t.set(at + 80, &floats(&[radius]));
    t.finish()
}

/// Things the game would crash or misbehave on.
fn check(m: &Mlo) -> Result<()> {
    let bad = |s: String| Err(Error::Format(s));
    let (rooms, objects) = (m.rooms.len() as u32, m.entities.len() as u32);
    for (i, p) in m.portals.iter().enumerate() {
        if p.from >= rooms || p.to >= rooms {
            return bad(format!("portal {i} leads to a room that doesn't exist"));
        }
        if p.corners.len() < 3 || !p.corners.iter().flatten().all(|c| c.is_finite()) {
            return bad(format!("portal {i} needs corners"));
        }
    }
    if m.rooms.iter().flat_map(|r| &r.objects).chain(m.portals.iter().flat_map(|p| &p.objects)).any(|o| *o >= objects) {
        return bad("a room or portal lists an object that doesn't exist".into());
    }
    if !m.bounds.iter().chain(m.rooms.iter().flat_map(|r| &r.bounds)).flatten().all(|c| c.is_finite()) {
        return bad("the interior's size isn't a real number".into());
    }
    Ok(())
}

/// Read a saved file back and compare it, before it replaces anything.
pub fn verify(bytes: &[u8], want: &Mlo) -> Result<()> {
    let res = Resource::parse(bytes)?;
    let got = read_mlos(&res)?.into_iter().find(|m| m.name == want.name);
    let same = got.is_some_and(|g| {
        g.rooms == want.rooms
            && g.portals == want.portals
            && g.sets.len() == want.sets.len()
            && g.entities.len() == want.entities.len()
            && g.entities.iter().zip(&want.entities).all(|(a, b)| (a.archetype, a.position, a.scale_xy, a.scale_z, a.flags) == (b.archetype, b.position, b.scale_xy, b.scale_z, b.flags))
    });
    if same { Ok(()) } else { Err(Error::Format("the saved interior didn't read back the same, so it wasn't kept".into())) }
}
