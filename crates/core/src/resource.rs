//! RSC7: the container around .ydr, .ytd, .ymap and friends. A 16 byte header,
//! then raw deflate that unpacks to a "system" and a "graphics" segment.
//! Pointers inside are 0x5....... (system) or 0x6....... (graphics).

use crate::{Error, Result};

pub const RSC7: u32 = 0x3743_5352;
const SYSTEM: u64 = 0x5000_0000;
const GRAPHICS: u64 = 0x6000_0000;
/// Biggest single segment we agree to unpack.
const MAX_SEGMENT: usize = 1 << 30;

#[derive(Clone)]
pub struct Resource {
    pub version: u32,
    pub sys_flags: u32,
    pub gfx_flags: u32,
    pub sys: Vec<u8>,
    pub gfx: Vec<u8>,
}

/// Segment size encoded in a page flags word.
pub fn size_from_flags(f: u32) -> usize {
    let f = f as usize;
    let units = (f >> 27 & 1)
        + ((f >> 26 & 1) << 1)
        + ((f >> 25 & 1) << 2)
        + ((f >> 24 & 1) << 3)
        + ((f >> 17 & 0x7F) << 4)
        + ((f >> 11 & 0x3F) << 5)
        + ((f >> 7 & 0xF) << 6)
        + ((f >> 5 & 3) << 7)
        + ((f >> 4 & 1) << 8);
    (0x200usize << (f & 0xF)) * units
}

pub fn version_from_flags(sys: u32, gfx: u32) -> u32 {
    ((sys >> 28 & 0xF) << 4) | (gfx >> 28 & 0xF)
}

impl Resource {
    pub fn is_resource(data: &[u8]) -> bool {
        data.len() >= 16 && data[..4] == RSC7.to_le_bytes()
    }

    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() >= 4 && data[..4] == *b"FXAP" {
            return Err(Error::Unsupported("this file is protected by FiveM's asset escrow".into()));
        }
        if !Self::is_resource(data) {
            return Err(Error::Format("not a GTA V resource file (no RSC7 header)".into()));
        }
        let u = |o: usize| u32::from_le_bytes(data[o..o + 4].try_into().unwrap());
        Self::unpack(u(4), u(8), u(12), &data[16..])
    }

    /// Unpack a body whose header fields are already known (as in an RPF).
    pub fn unpack(version: u32, sys_flags: u32, gfx_flags: u32, body: &[u8]) -> Result<Self> {
        let (s, g) = (size_from_flags(sys_flags), size_from_flags(gfx_flags));
        if s > MAX_SEGMENT || g > MAX_SEGMENT {
            return Err(Error::Format("resource claims an impossible size".into()));
        }
        let mut out = miniz_oxide::inflate::decompress_to_vec_with_limit(body, s + g)
            .map_err(|e| Error::Format(format!("could not decompress ({:?})", e.status)))?;
        // Some exporters trim trailing zeros; the flags are what the game trusts.
        out.resize(s + g, 0);
        let gfx = out.split_off(s);
        Ok(Resource { version, sys_flags, gfx_flags, sys: out, gfx })
    }

    /// Unpack only the system segment, which comes first. Much quicker when that's all
    /// that's needed, because the pixels are in the other one.
    pub fn parse_system(data: &[u8]) -> Result<Self> {
        if !Self::is_resource(data) {
            return Err(Error::Format("not a GTA V resource file (no RSC7 header)".into()));
        }
        let u = |o: usize| u32::from_le_bytes(data[o..o + 4].try_into().unwrap());
        let want = size_from_flags(u(8));
        if want > MAX_SEGMENT {
            return Err(Error::Format("resource claims an impossible size".into()));
        }
        let mut sys = match miniz_oxide::inflate::decompress_to_vec_with_limit(&data[16..], want) {
            Ok(v) => v,
            // Running out of room is how it's meant to end.
            Err(e) => e.output,
        };
        sys.resize(want, 0);
        Ok(Resource { version: u(4), sys_flags: u(8), gfx_flags: u(12), sys, gfx: vec![] })
    }

    /// Pack back into a file. Segment sizes must not have changed.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        if self.sys.len() != size_from_flags(self.sys_flags) || self.gfx.len() != size_from_flags(self.gfx_flags) {
            return Err(Error::Format("segment size no longer matches the page flags".into()));
        }
        let mut raw = Vec::with_capacity(self.sys.len() + self.gfx.len());
        raw.extend_from_slice(&self.sys);
        raw.extend_from_slice(&self.gfx);
        let mut out = Vec::new();
        for v in [RSC7, self.version, self.sys_flags, self.gfx_flags] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend(miniz_oxide::deflate::compress_to_vec(&raw, 9));
        Ok(out)
    }

    pub fn bytes(&self, ptr: u64, len: usize) -> Result<&[u8]> {
        let (seg, off) = match ptr & 0xF000_0000 {
            SYSTEM => (&self.sys, (ptr & 0x0FFF_FFFF) as usize),
            GRAPHICS => (&self.gfx, (ptr & 0x0FFF_FFFF) as usize),
            _ => return Err(Error::OutOfBounds("pointer")),
        };
        off.checked_add(len).and_then(|e| seg.get(off..e)).ok_or(Error::OutOfBounds("data"))
    }

    pub fn write(&mut self, ptr: u64, data: &[u8]) -> Result<()> {
        self.bytes(ptr, data.len())?;
        let off = (ptr & 0x0FFF_FFFF) as usize;
        let seg = if ptr & 0xF000_0000 == SYSTEM { &mut self.sys } else { &mut self.gfx };
        seg[off..off + data.len()].copy_from_slice(data);
        Ok(())
    }

    pub fn u8(&self, p: u64) -> Result<u8> {
        Ok(self.bytes(p, 1)?[0])
    }
    pub fn u16(&self, p: u64) -> Result<u16> {
        Ok(u16::from_le_bytes(self.bytes(p, 2)?.try_into().unwrap()))
    }
    pub fn u32(&self, p: u64) -> Result<u32> {
        Ok(u32::from_le_bytes(self.bytes(p, 4)?.try_into().unwrap()))
    }
    pub fn u64(&self, p: u64) -> Result<u64> {
        Ok(u64::from_le_bytes(self.bytes(p, 8)?.try_into().unwrap()))
    }
    pub fn f32(&self, p: u64) -> Result<f32> {
        Ok(f32::from_bits(self.u32(p)?))
    }
    pub fn vec3(&self, p: u64) -> Result<[f32; 3]> {
        Ok([self.f32(p)?, self.f32(p + 4)?, self.f32(p + 8)?])
    }
    pub fn vec4(&self, p: u64) -> Result<[f32; 4]> {
        Ok([self.f32(p)?, self.f32(p + 4)?, self.f32(p + 8)?, self.f32(p + 12)?])
    }
    /// Null terminated string. A null pointer gives an empty string.
    pub fn cstr(&self, p: u64) -> Result<String> {
        let mut s = Vec::new();
        while p != 0 && s.len() < 1024 {
            match self.u8(p + s.len() as u64)? {
                0 => break,
                c => s.push(c),
            }
        }
        Ok(String::from_utf8_lossy(&s).into_owned())
    }
    pub fn pointers(&self, p: u64, n: usize) -> Result<Vec<u64>> {
        if n == 0 {
            return Ok(vec![]);
        }
        Ok(self.bytes(p, n * 8)?.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect())
    }
}
