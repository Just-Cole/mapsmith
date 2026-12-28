//! RPF7 archives. Reads the base game's encrypted ones, given its keys, and the
//! unencrypted ("OPEN") ones that modding tools produce. Writes only the latter.

use crate::crypto::Keys;
use crate::resource::{version_from_flags, RSC7};
use crate::{Error, Result};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};

const MAGIC: u32 = 0x5250_4637;
const OPEN: u32 = 0x4E45_504F;
const AES: u32 = 0x0FFF_FFF9;
const DIR: u32 = 0x7FFF_FF00;
const BLOCK: u64 = 512;
const MAX_NESTING: u32 = 8;

#[derive(Clone, Debug)]
pub enum Kind {
    Binary { packed: u32, size: u32, encrypted: bool },
    Resource { size: u32, sys_flags: u32, gfx_flags: u32 },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Cipher {
    None,
    Aes,
    Ng,
}

impl Cipher {
    fn decrypt(self, keys: Option<&Keys>, b: &mut [u8], name: &str, size: u32) -> Result<()> {
        match (self, keys) {
            (Cipher::None, _) => {}
            (_, None) => return Err(Error::Unsupported("encrypted archives without the game's keys".into())),
            (Cipher::Aes, Some(k)) => k.decrypt_aes(b),
            (Cipher::Ng, Some(k)) => k.decrypt_ng(b, name, size),
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct File {
    /// Full path, including any archives it's nested in, with forward slashes.
    pub path: String,
    pub kind: Kind,
    /// Byte position in the outermost archive.
    pub offset: u64,
    /// How the archive holding it is encrypted.
    cipher: Cipher,
}

impl File {
    fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap()
    }
}

/// `name` is the archive's own file name, which its encryption depends on.
/// List every file, looking inside nested archives. Nested ones that can't be read
/// are returned as problems, so one bad archive doesn't hide the rest.
pub fn list<R: Read + Seek>(r: &mut R, name: &str, keys: Option<&Keys>) -> Result<(Vec<File>, Vec<String>)> {
    let size = r.seek(SeekFrom::End(0))?;
    let mut s = Scan { r, keys, files: vec![], problems: vec![] };
    s.archive(0, name, size as u32, "", 0)?;
    Ok((s.files, s.problems))
}

fn read_at<R: Read + Seek>(r: &mut R, pos: u64, len: u64) -> Result<Vec<u8>> {
    r.seek(SeekFrom::Start(pos))?;
    let mut v = Vec::new();
    r.take(len).read_to_end(&mut v)?;
    if v.len() as u64 != len {
        return Err(Error::OutOfBounds("archive"));
    }
    Ok(v)
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

struct Scan<'a, R> {
    r: &'a mut R,
    keys: Option<&'a Keys>,
    files: Vec<File>,
    problems: Vec<String>,
}

impl<R: Read + Seek> Scan<'_, R> {
fn archive(&mut self, start: u64, own_name: &str, own_size: u32, base: &str, depth: u32) -> Result<()> {
    let r = &mut *self.r;
    let h = read_at(r, start, 16)?;
    if u32_at(&h, 0) != MAGIC {
        return Err(Error::Format("not a GTA V archive (no RPF7 header)".into()));
    }
    let (count, names_len, enc) = (u32_at(&h, 4) as usize, u32_at(&h, 8) as u64, u32_at(&h, 12));
    let cipher = match enc {
        OPEN | 0 => Cipher::None,
        AES => Cipher::Aes,
        _ => Cipher::Ng,
    };
    let mut toc = read_at(r, start + 16, count as u64 * 16)?;
    let mut names = read_at(r, start + 16 + count as u64 * 16, names_len)?;
    cipher.decrypt(self.keys, &mut toc, own_name, own_size)?;
    cipher.decrypt(self.keys, &mut names, own_name, own_size)?;
    let name = |o: usize| -> Result<String> {
        let s = names.get(o..).ok_or(Error::OutOfBounds("archive names"))?;
        let s = String::from_utf8_lossy(s.split(|c| *c == 0).next().unwrap_or(&[])).into_owned();
        // Names become file paths when extracting, so never let one climb out.
        if s.is_empty() || s == "." || s == ".." || s.contains(['/', '\\', ':', '\0']) {
            return Err(Error::Format(format!("unsafe file name {s:?} in archive")));
        }
        Ok(s)
    };
    let mut stack = vec![(0usize, base.to_string())];
    let mut seen = vec![false; count];
    while let Some((i, path)) = stack.pop() {
        let e = toc.get(i * 16..i * 16 + 16).ok_or(Error::OutOfBounds("archive entry"))?;
        if std::mem::replace(&mut seen[i], true) {
            return Err(Error::Format("archive folders loop back on themselves".into()));
        }
        if u32_at(e, 4) != DIR {
            return Err(Error::Format("archive has no root folder".into()));
        }
        let first = u32_at(e, 8) as usize;
        let n = u32_at(e, 12) as usize;
        for k in first..first.saturating_add(n) {
            let e = toc.get(k.saturating_mul(16)..).and_then(|s| s.get(..16)).ok_or(Error::OutOfBounds("archive entry"))?;
            let dir = u32_at(e, 4) == DIR;
            let at = if dir { u32_at(e, 0) as usize } else { u16::from_le_bytes([e[0], e[1]]) as usize };
            let own = match name(at) {
                Ok(n) => n,
                Err(e) => {
                    self.problems.push(format!("{path}: {e}"));
                    continue;
                }
            };
            let p = join(&path, &own);
            if dir {
                stack.push((k, p));
                continue;
            }
            let mut size = u32::from_le_bytes([e[2], e[3], e[4], 0]);
            let block = u32::from_le_bytes([e[5], e[6], e[7], 0]);
            let offset = start + (block & 0x7F_FFFF) as u64 * BLOCK;
            if block & 0x80_0000 != 0 {
                if size == 0xFF_FFFF {
                    // Too big for 24 bits: the real size is scattered over the file's header.
                    let b = read_at(self.r, offset, 16)?;
                    size = u32::from_le_bytes([b[7], b[14], b[5], b[2]]);
                }
                self.files.push(File { path: p, kind: Kind::Resource { size, sys_flags: u32_at(e, 8), gfx_flags: u32_at(e, 12) }, offset, cipher });
                continue;
            }
            if p.to_ascii_lowercase().ends_with(".rpf") && depth < MAX_NESTING {
                if let Err(err) = self.archive(offset, &own, if size == 0 { u32_at(e, 8) } else { size }, &p, depth + 1) {
                    self.problems.push(format!("{p}: {err}"));
                }
            }
            self.files.push(File { path: p, kind: Kind::Binary { packed: size, size: u32_at(e, 8), encrypted: u32_at(e, 12) != 0 }, offset, cipher });
        }
    }
    Ok(())
}
}

fn join(a: &str, b: &str) -> String {
    if a.is_empty() { b.to_string() } else { format!("{a}/{b}") }
}

/// Take a file out, in the form it would have loose on disk.
pub fn extract<R: Read + Seek>(r: &mut R, f: &File, keys: Option<&Keys>) -> Result<Vec<u8>> {
    // OpenIV can mark files encrypted in an archive that isn't; those use the newer cipher too.
    let cipher = if f.cipher == Cipher::Aes { Cipher::Aes } else { Cipher::Ng };
    match f.kind {
        Kind::Binary { packed, size, encrypted } => {
            let mut b = read_at(r, f.offset, if packed == 0 { size } else { packed } as u64)?;
            if encrypted {
                cipher.decrypt(keys, &mut b, f.name(), size)?;
            }
            if packed == 0 {
                return Ok(b);
            }
            miniz_oxide::inflate::decompress_to_vec_with_limit(&b, size as usize)
                .map_err(|e| Error::Format(format!("could not decompress ({:?})", e.status)))
        }
        Kind::Resource { size, sys_flags, gfx_flags } => {
            let mut b = read_at(r, f.offset, size as u64)?;
            if b.len() < 16 {
                return Err(Error::OutOfBounds("resource"));
            }
            // Scripts are the only resources with encrypted contents.
            if f.cipher != Cipher::None && f.path.to_ascii_lowercase().ends_with(".ysc") {
                cipher.decrypt(keys, &mut b[16..], f.name(), size)?;
            }
            for (i, v) in [RSC7, version_from_flags(sys_flags, gfx_flags), sys_flags, gfx_flags].iter().enumerate() {
                b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
            Ok(b)
        }
    }
}

#[derive(Default)]
struct Node {
    dirs: BTreeMap<String, Node>,
    files: BTreeMap<String, Vec<u8>>,
}

/// Build an unencrypted archive from (path, contents) pairs.
pub fn build(files: impl IntoIterator<Item = (String, Vec<u8>)>) -> Result<Vec<u8>> {
    let mut root = Node::default();
    for (path, data) in files {
        let mut parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
        let name = parts.pop().ok_or_else(|| Error::Format("empty file name".into()))?;
        let mut n = &mut root;
        for p in parts {
            n = n.dirs.entry(p.to_ascii_lowercase()).or_default();
        }
        n.files.insert(name.to_ascii_lowercase(), data);
    }

    enum Item {
        Dir(u32, u32),
        File(Vec<u8>),
    }
    // Each folder's children must sit next to each other, so go level by level.
    let mut items: Vec<(String, Item)> = vec![(String::new(), Item::Dir(0, 0))];
    let mut queue = std::collections::VecDeque::from([(0usize, root)]);
    while let Some((at, node)) = queue.pop_front() {
        let first = items.len();
        let mut children: Vec<(String, std::result::Result<Node, Vec<u8>>)> =
            node.dirs.into_iter().map(|(k, v)| (k, Ok(v))).chain(node.files.into_iter().map(|(k, v)| (k, Err(v)))).collect();
        children.sort_by(|a, b| a.0.cmp(&b.0));
        items[at].1 = Item::Dir(first as u32, children.len() as u32);
        for (name, c) in children {
            match c {
                Ok(d) => {
                    queue.push_back((items.len(), d));
                    items.push((name, Item::Dir(0, 0)));
                }
                Err(data) => items.push((name, Item::File(data))),
            }
        }
    }

    let mut names = Vec::new();
    let mut name_at = Vec::new();
    for (n, _) in &items {
        if names.len() > u16::MAX as usize {
            return Err(Error::Unsupported("more names than one archive can hold".into()));
        }
        name_at.push(names.len() as u32);
        names.extend_from_slice(n.as_bytes());
        names.push(0);
    }
    names.resize(names.len().next_multiple_of(16), 0);

    let head = 16 + items.len() as u64 * 16 + names.len() as u64;
    let mut block = head.div_ceil(BLOCK);
    let mut toc = Vec::new();
    let mut body: Vec<u8> = Vec::new();
    for ((name, item), at) in items.into_iter().zip(name_at) {
        let mut data = match item {
            Item::Dir(first, n) => {
                toc.extend([at, DIR, first, n].iter().flat_map(|v| v.to_le_bytes()));
                continue;
            }
            Item::File(d) => d,
        };
        if block > 0x7F_FFFF {
            return Err(Error::Unsupported("archives over 4 GB".into()));
        }
        let resource = crate::resource::Resource::is_resource(&data);
        let (packed, a, b);
        if resource {
            (a, b) = (u32_at(&data, 8), u32_at(&data, 12));
            packed = data.len().min(0xFF_FFFF) as u32;
            if packed == 0xFF_FFFF {
                let l = (data.len() as u32).to_le_bytes();
                (data[7], data[14], data[5], data[2]) = (l[0], l[1], l[2], l[3]);
            }
        } else {
            (a, b) = (data.len() as u32, 0);
            // The game reads nested archives and audio straight from disk.
            let z = if name.ends_with(".rpf") || name.ends_with(".awc") { vec![] } else { miniz_oxide::deflate::compress_to_vec(&data, 9) };
            if !z.is_empty() && z.len() < data.len() && z.len() < 0xFF_FFFF {
                packed = z.len() as u32;
                data = z;
            } else {
                packed = 0;
            }
        }
        toc.extend_from_slice(&(at as u16).to_le_bytes());
        toc.extend_from_slice(&packed.to_le_bytes()[..3]);
        toc.extend_from_slice(&(block as u32 | if resource { 0x80_0000 } else { 0 }).to_le_bytes()[..3]);
        toc.extend([a, b].iter().flat_map(|v| v.to_le_bytes()));
        block += (data.len() as u64).div_ceil(BLOCK);
        body.extend(data);
        body.resize(body.len().next_multiple_of(BLOCK as usize), 0);
    }
    let mut out = Vec::new();
    out.extend([MAGIC, toc.len() as u32 / 16, names.len() as u32, OPEN].iter().flat_map(|v| v.to_le_bytes()));
    out.extend(toc);
    out.extend(names);
    out.resize(out.len().next_multiple_of(BLOCK as usize), 0);
    out.extend(body);
    Ok(out)
}
