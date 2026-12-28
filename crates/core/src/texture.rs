//! Texture dictionaries: .ytd files, and the ones embedded in models.

use crate::hash::name_hash;
use crate::resource::Resource;
use crate::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    Bgra8,
    Bgrx8,
    Rgba8,
    Bgra5551,
    A8,
    L8,
    Bc1,
    Bc2,
    Bc3,
    Bc4,
    Bc5,
    Bc7,
}

impl Format {
    fn from_d3d(v: u32) -> Option<Self> {
        Some(match v {
            21 => Format::Bgra8,
            22 => Format::Bgrx8,
            25 => Format::Bgra5551,
            28 => Format::A8,
            32 => Format::Rgba8,
            50 => Format::L8,
            _ => match &v.to_le_bytes() {
                b"DXT1" => Format::Bc1,
                b"DXT3" => Format::Bc2,
                b"DXT5" => Format::Bc3,
                b"ATI1" => Format::Bc4,
                b"ATI2" => Format::Bc5,
                b"BC7 " => Format::Bc7,
                _ => return None,
            },
        })
    }
    /// Bytes per 4x4 block, or per pixel when not block compressed.
    fn unit(self) -> (usize, bool) {
        match self {
            Format::Bc1 | Format::Bc4 => (8, true),
            Format::Bc2 | Format::Bc3 | Format::Bc5 | Format::Bc7 => (16, true),
            Format::Bgra5551 => (2, false),
            Format::A8 | Format::L8 => (1, false),
            _ => (4, false),
        }
    }
    pub fn row(self, w: usize) -> usize {
        let (n, block) = self.unit();
        if block { w.div_ceil(4) * n } else { w * n }
    }
    fn mip_size(self, w: usize, h: usize) -> usize {
        self.row(w) * if self.unit().1 { h.div_ceil(4) } else { h }
    }
}

#[derive(Clone)]
pub struct Texture {
    pub name: String,
    pub width: u16,
    pub height: u16,
    pub levels: u8,
    pub format: Format,
    data: u64,
}

pub fn read_ytd(res: &Resource) -> Result<Vec<Texture>> {
    match res.version {
        13 => read_dictionary(res, 0x5000_0000),
        5 => Err(Error::Unsupported("textures from GTA V Enhanced".into())),
        v => Err(Error::Format(format!("not a texture dictionary (resource version {v})"))),
    }
}

/// Just the name hashes in a .ytd.
pub fn names(file: &[u8]) -> Result<Vec<u32>> {
    let r = Resource::parse_system(file)?;
    if r.version != 13 {
        return Ok(vec![]);
    }
    let p = 0x5000_0000;
    let n = r.u16(p + 0x28)? as usize;
    if n == 0 {
        return Ok(vec![]);
    }
    Ok(r.bytes(r.u64(p + 0x20)?, n * 4)?.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect())
}

pub fn read_dictionary(res: &Resource, p: u64) -> Result<Vec<Texture>> {
    let (list, n) = (res.u64(p + 0x30)?, res.u16(p + 0x38)? as usize);
    let mut out = Vec::new();
    for t in res.pointers(list, n)? {
        if t == 0 {
            continue;
        }
        match read_texture(res, t) {
            // One in an unknown format mustn't cost us the others.
            Err(Error::Unsupported(_)) => {}
            r => out.push(r?),
        }
    }
    Ok(out)
}

fn read_texture(res: &Resource, p: u64) -> Result<Texture> {
    let name = res.cstr(res.u64(p + 0x28)?)?;
    let raw = res.u32(p + 0x58)?;
    let format = Format::from_d3d(raw)
        .ok_or_else(|| Error::Unsupported(format!("texture format 0x{raw:X} in \"{name}\"")))?;
    Ok(Texture {
        name,
        width: res.u16(p + 0x50)?,
        height: res.u16(p + 0x52)?,
        levels: res.u8(p + 0x5D)?,
        format,
        data: res.u64(p + 0x70)?,
    })
}

impl Texture {
    pub fn hash(&self) -> u32 {
        name_hash(&self.name)
    }

    fn mip(&self, level: u8) -> (usize, usize) {
        ((self.width as usize >> level).max(1), (self.height as usize >> level).max(1))
    }

    /// Where a mip starts. The game stores each as a quarter of the one above.
    fn mip_offset(&self, level: u8) -> usize {
        let top = self.format.mip_size(self.width as usize, self.height as usize);
        (0..level).map(|i| top >> (2 * i as usize)).sum()
    }

    /// Decode to RGBA8, using the largest mip that fits in `max` pixels a side.
    pub fn decode(&self, res: &Resource, max: usize) -> Result<(usize, usize, Vec<u8>)> {
        let mut level = 0;
        while level + 1 < self.levels.min(16) && self.mip(level).0.max(self.mip(level).1) > max {
            level += 1;
        }
        let (w, h) = self.mip(level);
        let src = res.bytes(self.data + self.mip_offset(level) as u64, self.format.mip_size(w, h))?;
        Ok((w, h, decode(self.format, src, w, h)))
    }

    /// Mips whose stored size is what graphics APIs expect. The smallest ones often aren't.
    fn stored_levels(&self) -> u8 {
        let top = self.format.mip_size(self.width as usize, self.height as usize);
        let mut l = 1;
        while l < self.levels.min(16) && self.mip(l).0.min(self.mip(l).1) >= 4 && self.format.mip_size(self.mip(l).0, self.mip(l).1) == top >> (2 * l as usize) {
            l += 1;
        }
        l
    }

    /// Every usable mip: width, height, and the data as stored.
    pub fn mips<'a>(&self, res: &'a Resource) -> Result<Vec<(usize, usize, &'a [u8])>> {
        (0..self.stored_levels())
            .map(|l| {
                let (w, h) = self.mip(l);
                Ok((w, h, res.bytes(self.data + self.mip_offset(l) as u64, self.format.mip_size(w, h))?))
            })
            .collect()
    }

    /// The whole texture as a .dds file.
    pub fn to_dds(&self, res: &Resource) -> Result<Vec<u8>> {
        let levels = self.stored_levels();
        let (n, block) = self.format.unit();
        let top = self.format.mip_size(self.width as usize, self.height as usize);
        let mut d = vec![0u32; 32];
        d[0] = u32::from_le_bytes(*b"DDS ");
        d[1] = 124;
        d[2] = 0x2_1007 | if block { 0x8_0000 } else { 8 };
        d[3] = self.height as u32;
        d[4] = self.width as u32;
        d[5] = if block { top } else { self.format.row(self.width as usize) } as u32;
        d[7] = levels as u32;
        d[19] = 32;
        d[27] = 0x40_1008;
        let mut four = |s: &[u8; 4]| {
            d[20] = 4;
            d[21] = u32::from_le_bytes(*s);
        };
        let mut masks = None;
        match self.format {
            Format::Bc1 => four(b"DXT1"),
            Format::Bc2 => four(b"DXT3"),
            Format::Bc3 => four(b"DXT5"),
            Format::Bc4 => four(b"ATI1"),
            Format::Bc5 => four(b"ATI2"),
            Format::Bc7 => four(b"DX10"),
            Format::Bgra8 => masks = Some((0x41, [0xFF0000, 0xFF00, 0xFF, 0xFF00_0000])),
            Format::Bgrx8 => masks = Some((0x40, [0xFF0000, 0xFF00, 0xFF, 0])),
            Format::Rgba8 => masks = Some((0x41, [0xFF, 0xFF00, 0xFF0000, 0xFF00_0000])),
            Format::Bgra5551 => masks = Some((0x41, [0x7C00, 0x3E0, 0x1F, 0x8000])),
            Format::A8 => masks = Some((0x2, [0, 0, 0, 0xFF])),
            Format::L8 => masks = Some((0x2_0000, [0xFF, 0, 0, 0])),
        }
        if let Some((flags, m)) = masks {
            d[20] = flags;
            d[22] = n as u32 * 8;
            d[23..27].copy_from_slice(&m);
        }
        let mut out: Vec<u8> = d.iter().flat_map(|v| v.to_le_bytes()).collect();
        if self.format == Format::Bc7 {
            // DXGI_FORMAT_BC7_UNORM, 2D, one slice
            out.extend([98u32, 3, 0, 1, 0].iter().flat_map(|v| v.to_le_bytes()));
        }
        for l in 0..levels {
            let (w, h) = self.mip(l);
            out.extend_from_slice(res.bytes(self.data + self.mip_offset(l) as u64, self.format.mip_size(w, h))?);
        }
        Ok(out)
    }
}

pub fn decode(f: Format, src: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![255u8; w * h * 4];
    let (n, block) = f.unit();
    if !block {
        for (s, d) in src.chunks_exact(n).zip(out.chunks_exact_mut(4)) {
            match f {
                Format::Bgra8 => d.copy_from_slice(&[s[2], s[1], s[0], s[3]]),
                Format::Bgrx8 => d.copy_from_slice(&[s[2], s[1], s[0], 255]),
                Format::Rgba8 => d.copy_from_slice(s),
                Format::Bgra5551 => {
                    let v = u16::from_le_bytes([s[0], s[1]]);
                    let c = |sh: u16| ((v >> sh & 31) as u32 * 255 / 31) as u8;
                    d.copy_from_slice(&[c(10), c(5), c(0), if v >> 15 == 1 { 255 } else { 0 }]);
                }
                Format::A8 => d[3] = s[0],
                _ => d[..3].fill(s[0]),
            }
        }
        return out;
    }
    for (i, b) in src.chunks_exact(n).enumerate() {
        let (bx, by) = (i % w.div_ceil(4) * 4, i / w.div_ceil(4) * 4);
        let mut px = [0u8; 64];
        match f {
            Format::Bc1 => bcdec_rs::bc1(b, &mut px, 16),
            Format::Bc2 => bcdec_rs::bc2(b, &mut px, 16),
            Format::Bc3 => bcdec_rs::bc3(b, &mut px, 16),
            Format::Bc7 => bcdec_rs::bc7(b, &mut px, 16),
            Format::Bc4 => {
                let mut r = [0u8; 16];
                bcdec_rs::bc4(b, &mut r, 4, false);
                for k in 0..16 {
                    px[k * 4..k * 4 + 4].copy_from_slice(&[r[k], r[k], r[k], 255]);
                }
            }
            _ => {
                let mut rg = [0u8; 32];
                bcdec_rs::bc5(b, &mut rg, 8, false);
                for k in 0..16 {
                    px[k * 4..k * 4 + 4].copy_from_slice(&[rg[k * 2], rg[k * 2 + 1], 255, 255]);
                }
            }
        }
        for y in 0..4.min(h - by.min(h)) {
            let cols = 4.min(w - bx);
            let o = ((by + y) * w + bx) * 4;
            out[o..o + cols * 4].copy_from_slice(&px[y * 16..y * 16 + cols * 4]);
        }
    }
    out
}
