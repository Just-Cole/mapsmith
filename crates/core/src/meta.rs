//! META: the metadata inside .ymap and .ytyp. Files carry their own schema, so
//! this reads any of them, including structs we have no names for.

use crate::hash::{joaat, meta_name};
use crate::resource::Resource;
use crate::{Error, Result};
use serde_json::{json, Map, Value as Json};
use std::collections::HashMap;

const ARRAY_INFO: u32 = 0x100;
const MAX_DEPTH: u32 = 32;
const MAX_VALUES: usize = 5_000_000;

#[derive(Clone, Debug)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f32),
    Vec3([f32; 3]),
    Vec4([f32; 4]),
    Hash(u32),
    Str(String),
    Array(Vec<Value>),
    Struct(Struct),
}

#[derive(Clone, Debug)]
pub struct Struct {
    pub name: u32,
    /// Where it sits in the file, so edits can be written back in place.
    pub addr: u64,
    pub fields: Vec<Field>,
}

#[derive(Clone, Debug)]
pub struct Field {
    pub name: u32,
    pub offset: u32,
    pub value: Value,
}

impl Struct {
    pub fn field(&self, name: &str) -> Option<&Field> {
        let h = joaat(name);
        self.fields.iter().find(|f| f.name == h)
    }
    pub fn get(&self, name: &str) -> &Value {
        self.field(name).map_or(&Value::Null, |f| &f.value)
    }
    pub fn is(&self, name: &str) -> bool {
        self.name == joaat(name)
    }
}

impl Value {
    pub fn f32(&self) -> f32 {
        match self {
            Value::Float(f) => *f,
            Value::Int(i) => *i as f32,
            _ => 0.0,
        }
    }
    pub fn int(&self) -> i64 {
        match self {
            Value::Int(i) => *i,
            Value::Hash(h) => *h as i64,
            _ => 0,
        }
    }
    pub fn hash(&self) -> u32 {
        self.int() as u32
    }
    pub fn vec3(&self) -> [f32; 3] {
        match self {
            Value::Vec3(v) => *v,
            Value::Vec4(v) => [v[0], v[1], v[2]],
            _ => [0.0; 3],
        }
    }
    pub fn vec4(&self) -> [f32; 4] {
        if let Value::Vec4(v) = self { *v } else { [0.0, 0.0, 0.0, 1.0] }
    }
    pub fn structs(&self) -> impl Iterator<Item = &Struct> {
        let a: &[Value] = if let Value::Array(a) = self { a } else { &[] };
        a.iter().filter_map(|v| if let Value::Struct(s) = v { Some(s) } else { None })
    }

    /// `names` turns asset hashes into text where the caller knows them.
    pub fn to_json(&self, names: &HashMap<u32, String>) -> Json {
        match self {
            Value::Null => Json::Null,
            Value::Bool(b) => json!(b),
            Value::Int(i) => json!(i),
            Value::Float(f) => json!(f),
            Value::Vec3(v) => json!(v),
            Value::Vec4(v) => json!(v),
            Value::Hash(h) => json!(label(*h, names)),
            Value::Str(s) => json!(s),
            Value::Array(a) => Json::Array(a.iter().map(|v| v.to_json(names)).collect()),
            Value::Struct(s) => {
                let mut m = Map::new();
                m.insert("_type".into(), json!(label(s.name, names)));
                for f in &s.fields {
                    m.insert(label(f.name, names), f.value.to_json(names));
                }
                Json::Object(m)
            }
        }
    }
}

pub fn label(h: u32, names: &HashMap<u32, String>) -> String {
    match names.get(&h).map(String::as_str).or_else(|| meta_name(h)) {
        Some(n) => n.to_string(),
        None if h == 0 => String::new(),
        None => format!("hash_{h:08X}"),
    }
}

#[derive(Clone, Copy)]
struct Entry {
    name: u32,
    offset: u32,
    ty: u8,
    ref_index: i16,
    ref_key: u32,
}
struct Info {
    size: u32,
    entries: Vec<Entry>,
}
struct Block {
    name: u32,
    len: usize,
    ptr: u64,
}

pub struct Meta<'a> {
    res: &'a Resource,
    infos: HashMap<u32, Info>,
    blocks: Vec<Block>,
    root: usize,
}

impl<'a> Meta<'a> {
    pub fn parse(res: &'a Resource) -> Result<Self> {
        if res.version != 2 {
            return Err(Error::Format(format!("not a map metadata file (resource version {})", res.version)));
        }
        let b = 0x5000_0000u64;
        let root = res.u32(b + 0x1C)? as usize;
        let (infos_p, blocks_p) = (res.u64(b + 0x20)?, res.u64(b + 0x30)?);
        let (ni, nb) = (res.u16(b + 0x48)? as u64, res.u16(b + 0x4C)? as u64);
        let mut infos = HashMap::new();
        for i in 0..ni {
            let p = infos_p + i * 32;
            let (name, ep, size, n) = (res.u32(p)?, res.u64(p + 16)?, res.u32(p + 24)?, res.u16(p + 30)?);
            let mut entries = Vec::with_capacity(n as usize);
            for k in 0..n as u64 {
                let e = ep + k * 16;
                entries.push(Entry {
                    name: res.u32(e)?,
                    offset: res.u32(e + 4)?,
                    ty: res.u8(e + 8)?,
                    ref_index: res.u16(e + 10)? as i16,
                    ref_key: res.u32(e + 12)?,
                });
            }
            infos.insert(name, Info { size, entries });
        }
        let mut blocks = Vec::new();
        for i in 0..nb {
            let p = blocks_p + i * 16;
            blocks.push(Block { name: res.u32(p)?, len: res.u32(p + 4)? as usize, ptr: res.u64(p + 8)? });
        }
        Ok(Meta { res, infos, blocks, root })
    }

    /// Address of the root struct.
    pub(crate) fn root_addr(&self) -> Result<u64> {
        self.root.checked_sub(1).and_then(|i| self.blocks.get(i)).map(|b| b.ptr).ok_or(Error::OutOfBounds("root block"))
    }
    pub(crate) fn has_struct(&self, name: u32) -> bool {
        self.infos.contains_key(&name)
    }

    pub fn root(&self) -> Result<Struct> {
        let b = self.root.checked_sub(1).and_then(|i| self.blocks.get(i)).ok_or(Error::OutOfBounds("root block"))?;
        self.read_struct(b.name, b.ptr, 0, &mut 0)
    }

    /// Block pointers pack a one-based block number and an offset into it.
    fn resolve(&self, p: u64, len: usize) -> Result<(u32, u64)> {
        let (id, off) = ((p & 0xFFF) as usize, (p >> 12 & 0xF_FFFF) as usize);
        let b = id.checked_sub(1).and_then(|i| self.blocks.get(i)).ok_or(Error::OutOfBounds("block pointer"))?;
        if off + len > b.len {
            return Err(Error::OutOfBounds("block"));
        }
        Ok((b.name, b.ptr + off as u64))
    }

    fn read_struct(&self, name: u32, addr: u64, depth: u32, count: &mut usize) -> Result<Struct> {
        if depth > MAX_DEPTH {
            return Err(Error::Format("metadata is nested too deeply".into()));
        }
        let mut fields = Vec::new();
        if let Some(info) = self.infos.get(&name) {
            self.res.bytes(addr, info.size as usize)?;
            for e in info.entries.iter().filter(|e| e.name != ARRAY_INFO) {
                let value = self.read_value(info, e, addr + e.offset as u64, depth, count)?;
                fields.push(Field { name: e.name, offset: e.offset, value });
            }
        }
        Ok(Struct { name, addr, fields })
    }

    fn read_value(&self, info: &Info, e: &Entry, p: u64, depth: u32, count: &mut usize) -> Result<Value> {
        *count += 1;
        if *count > MAX_VALUES {
            return Err(Error::Format("metadata has too many values".into()));
        }
        let r = self.res;
        Ok(match e.ty {
            0x01 => Value::Bool(r.u8(p)? != 0),
            0x10 => Value::Int(r.u8(p)? as i8 as i64),
            0x11 | 0x60 => Value::Int(r.u8(p)? as i64),
            0x12 => Value::Int(r.u16(p)? as i16 as i64),
            0x13 | 0x64 => Value::Int(r.u16(p)? as i64),
            0x14 | 0x62 => Value::Int(r.u32(p)? as i32 as i64),
            0x15 | 0x63 | 0x65 => Value::Int(r.u32(p)? as i64),
            0x21 => Value::Float(r.f32(p)?),
            0x33 => Value::Vec3(r.vec3(p)?),
            0x34 => Value::Vec4(r.vec4(p)?),
            0x4A => Value::Hash(r.u32(p)?),
            0x05 => Value::Struct(self.read_struct(e.ref_key, p, depth + 1, count)?),
            0x07 => self.read_struct_pointer(r.u64(p)?, depth, count)?,
            0x40 => {
                let b = r.bytes(p, e.ref_key as usize)?;
                Value::Str(String::from_utf8_lossy(b.split(|c| *c == 0).next().unwrap_or(&[])).into_owned())
            }
            0x44 => {
                let (ptr, n) = (r.u64(p)?, r.u16(p + 8)? as usize);
                if ptr == 0 || n == 0 {
                    Value::Str(String::new())
                } else {
                    Value::Str(String::from_utf8_lossy(r.bytes(self.resolve(ptr, n)?.1, n)?).into_owned())
                }
            }
            0x50 => {
                let Some(el) = usize::try_from(e.ref_index).ok().and_then(|i| info.entries.get(i)) else {
                    return Ok(Value::Null);
                };
                self.read_items(info, el, p, e.ref_key as usize, depth, count)?
            }
            0x52 => {
                let (ptr, n) = (r.u64(p)?, r.u16(p + 8)? as usize);
                let Some(el) = usize::try_from(e.ref_index).ok().and_then(|i| info.entries.get(i)) else {
                    return Ok(Value::Null);
                };
                if ptr == 0 || n == 0 {
                    return Ok(Value::Array(vec![]));
                }
                let base = self.resolve(ptr, n * self.stride(el))?.1;
                self.read_items(info, el, base, n, depth, count)?
            }
            _ => Value::Null,
        })
    }

    fn stride(&self, e: &Entry) -> usize {
        match e.ty {
            0x01 | 0x10 | 0x11 | 0x60 | 0x40 => 1,
            0x12 | 0x13 | 0x64 => 2,
            0x33 | 0x34 => 16,
            0x07 => 8,
            0x05 => self.infos.get(&e.ref_key).map_or(0, |i| i.size as usize),
            _ => 4,
        }
    }

    fn read_items(&self, info: &Info, el: &Entry, base: u64, n: usize, depth: u32, count: &mut usize) -> Result<Value> {
        let stride = self.stride(el) as u64;
        (0..n as u64).map(|i| self.read_value(info, el, base + i * stride, depth, count)).collect::<Result<_>>().map(Value::Array)
    }

    fn read_struct_pointer(&self, ptr: u64, depth: u32, count: &mut usize) -> Result<Value> {
        if ptr == 0 {
            return Ok(Value::Null);
        }
        let (name, addr) = self.resolve(ptr, 0)?;
        Ok(Value::Struct(self.read_struct(name, addr, depth + 1, count)?))
    }
}
