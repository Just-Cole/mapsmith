//! Build a metadata file from scratch: a schema, then blocks of data that use it.

use crate::hash::joaat;
use crate::resource::Resource;
use crate::{Error, Result};

/// Name, offset, type code, index of the element field (arrays), struct or enum name hash.
/// An empty name marks an array's element description.
pub type Fields<'a> = &'a [(&'a str, u32, u8, u16, u32)];

/// Smallest page flags word that holds `size` bytes, and the size it really gives.
fn pages(size: usize) -> Result<(u32, usize)> {
    for shift in 0..16u32 {
        let page = 0x2000usize << shift;
        let n = size.div_ceil(page).max(1);
        if n <= 127 {
            return Ok(((n as u32) << 17 | shift, n * page));
        }
    }
    Err(Error::Unsupported("a file this big".into()))
}

/// `structs`: name, size, fields. `blocks`: struct name, contents; the first is the root.
/// Pointers inside blocks are block number (from 1) plus offset << 12.
pub fn build(structs: &[(&str, u32, Fields)], blocks: &[(&str, Vec<u8>)]) -> Result<Vec<u8>> {
    let mut sys = vec![0u8; 0x70];
    let mut place = |b: &[u8]| {
        let at = sys.len();
        sys.extend_from_slice(b);
        sys.resize(sys.len().next_multiple_of(16), 0);
        0x5000_0000u64 + at as u64
    };
    let (mut infos, mut table) = (vec![], vec![]);
    for (name, size, fields) in structs {
        let mut e = vec![];
        for (n, off, ty, elem, key) in *fields {
            e.extend(if n.is_empty() { 0x100 } else { joaat(n) }.to_le_bytes());
            e.extend(off.to_le_bytes());
            e.extend([*ty, 0]);
            e.extend(elem.to_le_bytes());
            e.extend(key.to_le_bytes());
        }
        let p = place(&e);
        infos.extend(joaat(name).to_le_bytes());
        infos.extend([0; 12]);
        infos.extend(p.to_le_bytes());
        infos.extend(size.to_le_bytes());
        infos.extend([0; 2]);
        infos.extend((fields.len() as u16).to_le_bytes());
    }
    for (name, data) in blocks {
        let p = place(data);
        table.extend(joaat(name).to_le_bytes());
        table.extend((data.len() as u32).to_le_bytes());
        table.extend(p.to_le_bytes());
    }
    let (i, t) = (place(&infos), place(&table));
    sys[0x10..0x16].copy_from_slice(&[0x30, 0x44, 0x52, 0x50, 0x79, 0]);
    sys[0x1C] = 1;
    sys[0x20..0x28].copy_from_slice(&i.to_le_bytes());
    sys[0x30..0x38].copy_from_slice(&t.to_le_bytes());
    sys[0x48..0x4A].copy_from_slice(&(structs.len() as u16).to_le_bytes());
    sys[0x4C..0x4E].copy_from_slice(&(blocks.len() as u16).to_le_bytes());
    let (sys_flags, size) = pages(sys.len())?;
    sys.resize(size, 0);
    Resource { version: 2, sys_flags, gfx_flags: 2 << 28, sys, gfx: vec![] }.to_bytes()
}
