//! Writing .ymap files: change, add and remove entities, or start a new map.
//!
//! Everything we don't edit is kept byte for byte. New entity lists are added after the
//! existing data and the file's tables pointed at them, so fields this program has never
//! heard of survive.

use crate::hash::joaat;
use crate::map::{flip, root, Entity};
use crate::meta::Meta;
use crate::meta_write::one_page;
use crate::resource::{size_from_flags, Resource};
use crate::{Error, Result};
use std::sync::OnceLock;

const BASE: u64 = 0x5000_0000;
/// Block name for a list of pointers.
const POINTERS: u32 = 7;
/// CodeWalker keeps blocks of structs under this size, as the game's own files do.
const MAX_BLOCK: usize = 0x4000;
const ENTITY: usize = 128;
const MLO: usize = 160;

struct Def {
    name: u32,
    /// Table row, then the 16 byte entries it points at.
    row: Vec<u8>,
    entries: Vec<u8>,
}

/// Struct and enum tables from ymap_schema.txt, then ytyp_schema.txt.
fn schema() -> &'static (Vec<Def>, Vec<Def>) {
    static S: OnceLock<(Vec<Def>, Vec<Def>)> = OnceLock::new();
    S.get_or_init(|| {
        let (mut structs, mut enums): (Vec<Def>, Vec<Def>) = (vec![], vec![]);
        let mut in_enum = false;
        for l in include_str!("ymap_schema.txt").lines().chain(include_str!("ytyp_schema.txt").lines()).filter(|l| !l.starts_with('#')) {
            let w: Vec<&str> = l.split(' ').collect();
            let n = |i: usize| w[i].parse::<u32>().unwrap_or_else(|_| joaat(w[i]));
            match w[0] {
                "struct" => {
                    in_enum = false;
                    let mut row = vec![];
                    for v in [joaat(w[1]), n(2), n(3), 0, 0, 0, n(4), 0] {
                        row.extend(v.to_le_bytes());
                    }
                    structs.push(Def { name: joaat(w[1]), row, entries: vec![] });
                }
                "enum" => {
                    in_enum = true;
                    let mut row = vec![];
                    for v in [joaat(w[1]), n(2), 0, 0, 0, 0] {
                        row.extend(v.to_le_bytes());
                    }
                    enums.push(Def { name: joaat(w[1]), row, entries: vec![] });
                }
                _ if in_enum => {
                    let e = &mut enums.last_mut().unwrap().entries;
                    e.extend(joaat(w[0]).to_le_bytes());
                    e.extend(n(1).to_le_bytes());
                }
                _ => {
                    let e = &mut structs.last_mut().unwrap().entries;
                    e.extend(if w[0] == "-" { 0x100 } else { joaat(w[0]) }.to_le_bytes());
                    e.extend(n(1).to_le_bytes());
                    e.extend([n(2) as u8, n(3) as u8]);
                    e.extend((n(4) as u16).to_le_bytes());
                    e.extend(n(5).to_le_bytes());
                }
            }
        }
        (structs, enums)
    })
}

/// Grows a system segment.
pub(crate) struct Tail(pub Vec<u8>);
impl Tail {
    pub fn put(&mut self, b: &[u8]) -> u64 {
        self.0.resize(self.0.len().next_multiple_of(16), 0);
        let at = self.0.len();
        self.0.extend_from_slice(b);
        BASE + at as u64
    }
    pub fn set(&mut self, addr: u64, b: &[u8]) {
        let at = (addr - BASE) as usize;
        self.0[at..at + b.len()].copy_from_slice(b);
    }
    fn put_def(&mut self, d: &Def, pointer_at: usize, count_at: usize) -> Vec<u8> {
        let (p, size) = (self.put(&d.entries), if pointer_at == 16 { 16 } else { 8 });
        let mut row = d.row.clone();
        row[pointer_at..pointer_at + 8].copy_from_slice(&p.to_le_bytes());
        row[count_at..count_at + 2].copy_from_slice(&((d.entries.len() / size) as u16).to_le_bytes());
        row
    }
    pub fn finish(mut self, gfx: Vec<u8>, gfx_flags: u32) -> Result<Resource> {
        let (sys_flags, size) = one_page(self.0.len())?;
        self.0.resize(size, 0);
        // Tell the page table at the start that there's one page now.
        let pages = u64::from_le_bytes(self.0[8..16].try_into().unwrap());
        if pages & 0xF000_0000 == BASE {
            let at = (pages - BASE) as usize + 8;
            if let Some(b) = self.0.get_mut(at) {
                *b = 1;
            }
        }
        Ok(Resource { version: 2, sys_flags, gfx_flags, sys: self.0, gfx })
    }
}

/// A new file: the structs it describes, then blocks of data, the first being the root.
/// Pointers inside blocks are block number (from 1) plus offset << 12.
pub(crate) fn new_file(label: &str, structs: &[&str], enums: &[&str], blocks: &[(u32, Vec<u8>)]) -> Result<Resource> {
    let (all_structs, all_enums) = schema();
    let mut t = Tail(vec![0; 0x70]);
    t.set(BASE, &0x405B_C808u32.to_le_bytes());
    t.set(BASE + 4, &1u32.to_le_bytes());
    t.set(BASE + 0x10, &0x5052_4430u32.to_le_bytes());
    t.set(BASE + 0x14, &[0x79]);
    t.set(BASE + 0x1C, &1u32.to_le_bytes());
    let mut table = vec![];
    for (name, data) in blocks {
        let at = t.put(data);
        table.extend(name.to_le_bytes());
        table.extend((data.len() as u32).to_le_bytes());
        table.extend(at.to_le_bytes());
    }
    let named = |all: &'static [Def], names: &[&str]| -> Vec<&'static Def> { names.iter().map(|n| all.iter().find(|d| d.name == joaat(n)).expect("a struct in the schema")).collect() };
    let rows: Vec<u8> = named(all_structs, structs).into_iter().flat_map(|d| t.put_def(d, 16, 30)).collect();
    let rows = t.put(&rows);
    t.set(BASE + 0x20, &rows.to_le_bytes());
    t.set(BASE + 0x48, &(structs.len() as u16).to_le_bytes());
    let rows: Vec<u8> = named(all_enums, enums).into_iter().flat_map(|d| t.put_def(d, 8, 16)).collect();
    let rows = t.put(&rows);
    t.set(BASE + 0x28, &rows.to_le_bytes());
    t.set(BASE + 0x4A, &(enums.len() as u16).to_le_bytes());
    let table = t.put(&table);
    t.set(BASE + 0x30, &table.to_le_bytes());
    t.set(BASE + 0x4C, &(blocks.len() as u16).to_le_bytes());
    let label = t.put(format!("{}\0", label.to_ascii_lowercase()).as_bytes());
    t.set(BASE + 0x38, &label.to_le_bytes());
    let pages = t.put(&[0; 24]);
    t.set(BASE + 8, &pages.to_le_bytes());
    t.finish(vec![], 2 << 28)
}

/// A new, empty map.
pub fn blank(name: &str) -> Result<Resource> {
    let mut map = vec![0; 512];
    map[8..12].copy_from_slice(&joaat(&name.to_ascii_lowercase()).to_le_bytes());
    let structs = ["rage__fwInstancedMapData", "CLODLight", "CDistantLODLight", "CBlockDesc", "CMapData", "CEntityDef"];
    new_file(name, &structs, &["rage__eLodType", "rage__ePriorityLevel"], &[(joaat("CMapData"), map)])
}

/// Adds to a metadata file while leaving everything already in it where it is.
pub(crate) struct Edit<'a> {
    res: &'a Resource,
    t: Tail,
    structs: Vec<u8>,
    enums: Vec<u8>,
    blocks: Vec<u8>,
}

impl<'a> Edit<'a> {
    pub fn new(res: &'a Resource) -> Result<Self> {
        let table = |p: u64, n: u64, size: usize| -> Result<Vec<u8>> {
            let n = res.u16(BASE + n)? as usize;
            if n == 0 { Ok(vec![]) } else { Ok(res.bytes(res.u64(BASE + p)?, n * size)?.to_vec()) }
        };
        Ok(Edit { res, t: Tail(res.sys.clone()), structs: table(0x20, 0x48, 32)?, enums: table(0x28, 0x4A, 24)?, blocks: table(0x30, 0x4C, 16)? })
    }

    /// Make sure the file describes a struct, and the enums it uses.
    pub fn describe(&mut self, name: &str) {
        let d = schema().0.iter().find(|d| d.name == joaat(name)).expect("a struct in the schema");
        if self.structs.chunks_exact(32).any(|r| r[..4] == d.name.to_le_bytes()) {
            return;
        }
        self.structs.extend(self.t.put_def(d, 16, 30));
        for e in &schema().1 {
            let used = d.entries.chunks_exact(16).any(|x| x[12..16] == e.name.to_le_bytes());
            if used && !self.enums.chunks_exact(24).any(|r| r[..4] == e.name.to_le_bytes()) {
                self.enums.extend(self.t.put_def(e, 8, 16));
            }
        }
    }

    /// Add data, and get the number to point at it with.
    pub fn block(&mut self, name: u32, data: &[u8]) -> Result<u64> {
        let p = self.t.put(data);
        self.blocks.extend(name.to_le_bytes());
        self.blocks.extend((data.len() as u32).to_le_bytes());
        self.blocks.extend(p.to_le_bytes());
        let id = self.blocks.len() / 16;
        if id > 0xFFF { Err(Error::Unsupported("more blocks than one file can hold".into())) } else { Ok(id as u64) }
    }

    pub fn set(&mut self, addr: u64, b: &[u8]) {
        self.t.set(addr, b);
    }

    /// Entities in blocks of one kind each, and the list of pointers to them in order.
    pub fn entities(&mut self, list: &[Entity]) -> Result<[u8; 16]> {
        if list.len() > u16::MAX as usize {
            return Err(Error::Unsupported("more than 65,535 entities in one place".into()));
        }
        let mut pointers = vec![0u64; list.len()];
        for (mlo, size, name) in [(false, ENTITY, "CEntityDef"), (true, MLO, "CMloInstanceDef")] {
            let mine: Vec<usize> = (0..list.len()).filter(|i| list[*i].is_mlo == mlo).collect();
            if !mine.is_empty() {
                self.describe(name);
            }
            for chunk in mine.chunks(MAX_BLOCK / size) {
                let mut data = Vec::with_capacity(chunk.len() * size);
                for i in chunk {
                    data.extend(entity_bytes(self.res, &list[*i], size)?);
                }
                let id = self.block(joaat(name), &data)?;
                chunk.iter().enumerate().for_each(|(k, i)| pointers[*i] = id | ((k * size) as u64) << 12);
            }
        }
        if list.is_empty() {
            return Ok([0; 16]);
        }
        let id = self.block(POINTERS, &pointers.iter().flat_map(|p| p.to_le_bytes()).collect::<Vec<_>>())?;
        Ok(array(id, list.len()))
    }

    pub fn finish(mut self) -> Result<Resource> {
        for (rows, size, at, count) in [(&self.structs, 32, 0x20, 0x48), (&self.enums, 24, 0x28, 0x4A), (&self.blocks, 16, 0x30, 0x4C)] {
            if !rows.is_empty() {
                let p = self.t.put(rows);
                self.t.set(BASE + at, &p.to_le_bytes());
                self.t.set(BASE + count, &((rows.len() / size) as u16).to_le_bytes());
            }
        }
        self.t.finish(self.res.gfx.clone(), self.res.gfx_flags)
    }
}

/// How a struct refers to an array: a pointer, then its length twice.
pub(crate) fn array(pointer: u64, n: usize) -> [u8; 16] {
    let mut a = [0u8; 16];
    a[..8].copy_from_slice(&pointer.to_le_bytes());
    a[8..10].copy_from_slice(&(n as u16).to_le_bytes());
    a[10..12].copy_from_slice(&(n as u16).to_le_bytes());
    a
}

/// `res` with its entities replaced by `list`. Entities from this file keep whatever else
/// their struct holds. `radius` gives a model's bounding radius.
pub fn write(res: &Resource, list: &[Entity], radius: impl Fn(u32) -> f32) -> Result<Resource> {
    let old = root(res, "CMapData")?;
    let at = Meta::parse(res)?.root_addr()?;
    let mut t = Edit::new(res)?;
    let array = t.entities(list)?;

    let field = |name: &str| old.field(name).map(|f| at + f.offset as u64).ok_or_else(|| Error::Format(format!("this map has no {name} field")));
    t.set(field("entities")?, &array);

    // Extents only grow, because other things in the map may rely on them. A map that had
    // no entities starts from nothing.
    let fresh = old.get("entities").structs().next().is_none() && old.get("streamingExtentsMin").vec3() == [0.0; 3] && old.get("streamingExtentsMax").vec3() == [0.0; 3];
    for (kind, far) in [("entities", false), ("streaming", true)] {
        let (lo, hi) = (format!("{kind}ExtentsMin"), format!("{kind}ExtentsMax"));
        let (mut a, mut b) = if fresh { ([f32::MAX; 3], [f32::MIN; 3]) } else { (old.get(&lo).vec3(), old.get(&hi).vec3()) };
        for e in list {
            let r = radius(e.archetype) * e.scale_xy.abs().max(e.scale_z.abs()) + if far { e.lod_dist.max(0.0) } else { 0.0 };
            for i in 0..3 {
                a[i] = a[i].min(e.position[i] - r);
                b[i] = b[i].max(e.position[i] + r);
            }
        }
        if a[0] <= b[0] {
            t.set(field(&lo)?, &floats(&a));
            t.set(field(&hi)?, &floats(&b));
        }
    }
    // Flags saying what kinds of entity are inside. Only ever added to.
    let (mut flags, mut content) = (old.get("flags").int() as u32, old.get("contentFlags").int() as u32);
    for e in list {
        content |= match e.lod_level {
            0 | 5 => 1,
            1 => 2,
            2 => 16,
            _ => 4 | 16,
        } | if e.is_mlo { 8 } else { 0 };
        flags |= if matches!(e.lod_level, 0 | 5) { 0 } else { 2 };
    }
    t.set(field("flags")?, &flags.to_le_bytes());
    if let Ok(p) = field("contentFlags") {
        t.set(p, &content.to_le_bytes());
    }
    t.finish()
}

pub(crate) fn floats(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

fn entity_bytes(res: &Resource, e: &Entity, size: usize) -> Result<Vec<u8>> {
    let numbers = e.position.iter().chain(&e.rotation).chain([&e.scale_xy, &e.scale_z, &e.lod_dist, &e.child_lod_dist]);
    if !numbers.into_iter().all(|f| f.is_finite()) {
        return Err(Error::Format("an entity's position, rotation or scale isn't a real number".into()));
    }
    let mut b = if e.addr != 0 {
        res.bytes(e.addr, size)?.to_vec()
    } else {
        let mut b = vec![0; size];
        // Full ambient occlusion, as the game's own files have.
        b[112..116].copy_from_slice(&255u32.to_le_bytes());
        b[116..120].copy_from_slice(&255u32.to_le_bytes());
        b
    };
    let mut set = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    set(8, &e.archetype.to_le_bytes());
    set(12, &e.flags.to_le_bytes());
    set(16, &e.guid.to_le_bytes());
    set(32, &floats(&e.position));
    set(48, &floats(&flip(e.rotation, e.is_mlo)));
    set(64, &floats(&[e.scale_xy, e.scale_z]));
    set(72, &e.parent_index.to_le_bytes());
    set(76, &floats(&[e.lod_dist, e.child_lod_dist]));
    set(84, &e.lod_level.to_le_bytes());
    set(88, &e.num_children.to_le_bytes());
    Ok(b)
}

/// Tell a map how many ways out an interior it places has.
pub fn set_exits(res: &mut Resource, interior: u32, exits: u32) -> Result<()> {
    for e in crate::map::read_ymap(res)?.entities.iter().filter(|e| e.is_mlo && e.archetype == interior) {
        res.write(e.addr + 152, &exits.to_le_bytes())?;
    }
    Ok(())
}

/// Every struct in a saved file must lie inside the segment. A check worth making before
/// overwriting someone's work.
pub fn verify(bytes: &[u8], expect: &[Entity]) -> Result<()> {
    let r = Resource::parse(bytes)?;
    let m = crate::map::read_ymap(&r)?;
    let same = m.entities.len() == expect.len()
        && r.sys.len() == size_from_flags(r.sys_flags)
        && m.entities.iter().zip(expect).all(|(a, b)| {
            (a.archetype, a.position, a.scale_xy, a.scale_z, a.parent_index, a.num_children, a.lod_level, a.is_mlo)
                == (b.archetype, b.position, b.scale_xy, b.scale_z, b.parent_index, b.num_children, b.lod_level, b.is_mlo)
        });
    if same { Ok(()) } else { Err(Error::Format("the saved map didn't read back the same, so it wasn't kept".into())) }
}
