//! Decryption for the base game's archives.
//!
//! No keys are stored in this project, only SHA-1 digests to recognise them by. They come
//! from the player's own GTA5.exe. Old builds hold everything in the open. Newer ones hold
//! only the AES key; the rest is then unpacked, with that key, from the player's own copy
//! of CodeWalker (CodeWalker.Core.dll). Everything is checked before use.

use crate::hash::joaat_bytes;
use crate::{Error, Result};
use aes::cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::sync::Mutex;

type Sum = [u8; 20];
/// AES key, name table, 101 NG keys, 17 x 16 NG tables.
static DIGESTS: &[u8] = include_bytes!("key_digests.bin");
const NG_KEYS: usize = 101;
const NG_TABLES: usize = 17 * 16;
const PACKED: usize = 154_069;

fn digest(i: usize) -> Sum {
    DIGESTS[i * 20..i * 20 + 20].try_into().unwrap()
}
fn sha1(b: &[u8]) -> Sum {
    Sha1::digest(b).into()
}

pub struct Keys {
    aes: [u8; 32],
    name_table: [u8; 256],
    ng: Vec<[u32; 68]>,
    /// Round, byte position, value.
    tables: Vec<[u32; 256]>,
}

impl Keys {
    /// Look for keys in GTA5.exe. `codewalker` is CodeWalker.Core.dll, needed for newer builds.
    pub fn find(exe: &[u8], codewalker: Option<&[u8]>) -> Result<Self> {
        let aes = search(exe, 32, &[digest(0)]).pop().flatten().ok_or_else(|| Error::Format("couldn't find the archive key in this GTA5.exe".into()))?;
        let aes: [u8; 32] = aes.try_into().unwrap();
        if let Some(Some(names)) = search(exe, 256, &[digest(1)]).pop() {
            let keys = search(exe, 272, &(2..2 + NG_KEYS).map(digest).collect::<Vec<_>>());
            let tables = search(exe, 1024, &(2 + NG_KEYS..2 + NG_KEYS + NG_TABLES).map(digest).collect::<Vec<_>>());
            if let (Some(k), Some(t)) = (keys.into_iter().collect::<Option<Vec<_>>>(), tables.into_iter().collect::<Option<Vec<_>>>()) {
                return Self::from_parts(aes, &names, &k.concat(), &t.concat());
            }
        }
        let dll = codewalker.ok_or_else(|| Error::Unsupported("this GTA5.exe without CodeWalker.Core.dll to go with it".into()))?;
        Self::unpack(aes, dll)
    }

    fn unpack(aes: [u8; 32], dll: &[u8]) -> Result<Self> {
        // The block is stored right after its own length.
        let mark = (PACKED as u32).to_le_bytes();
        let starts = dll.windows(4).enumerate().filter(|(_, w)| *w == mark).map(|(i, _)| i + 4);
        for at in starts {
            let Some(b) = dll.get(at..at + PACKED) else { continue };
            let mut b = b.to_vec();
            let mut rng = DotNetRandom::new(joaat_bytes(&aes) as i32);
            for _ in 0..4 {
                b.iter_mut().for_each(|x| *x = x.wrapping_sub(rng.sample() as u8));
            }
            aes_decrypt(&aes, &mut b);
            let size = 27472 + 278_528 + 256 + 16;
            let raw = match miniz_oxide::inflate::decompress_to_vec_with_limit(&b, size) {
                Ok(v) => v,
                Err(e) => e.output,
            };
            if raw.len() >= size {
                if let Ok(k) = Self::from_parts(aes, &raw[27472 + 278_528..][..256], &raw[..27472], &raw[27472..][..278_528]) {
                    return Ok(k);
                }
            }
        }
        Err(Error::Format("couldn't read the keys from this CodeWalker.Core.dll".into()))
    }

    /// Put keys together, refusing anything that isn't exactly right.
    fn from_parts(aes: [u8; 32], names: &[u8], ng: &[u8], tables: &[u8]) -> Result<Self> {
        let good = sha1(&aes) == digest(0)
            && sha1(names) == digest(1)
            && ng.len() == NG_KEYS * 272
            && ng.chunks_exact(272).enumerate().all(|(i, k)| sha1(k) == digest(2 + i))
            && tables.len() == NG_TABLES * 1024
            && tables.chunks_exact(1024).enumerate().all(|(i, t)| sha1(t) == digest(2 + NG_KEYS + i));
        if !good {
            return Err(Error::Format("the archive keys failed their check".into()));
        }
        Ok(Self::assemble(aes, names, ng, tables))
    }

    fn assemble(aes: [u8; 32], names: &[u8], ng: &[u8], tables: &[u8]) -> Self {
        let words = |b: &[u8], i: usize| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
        Keys {
            aes,
            name_table: names.try_into().unwrap(),
            ng: ng.chunks_exact(272).map(|k| std::array::from_fn(|i| words(k, i))).collect(),
            tables: tables.chunks_exact(1024).map(|t| std::array::from_fn(|i| words(t, i))).collect(),
        }
    }

    /// For keeping a verified copy on this PC, so start-up needn't search again.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = self.aes.to_vec();
        v.extend(self.name_table);
        v.extend(self.ng.iter().flatten().flat_map(|w| w.to_le_bytes()));
        v.extend(self.tables.iter().flatten().flat_map(|w| w.to_le_bytes()));
        v
    }
    pub fn from_bytes(b: &[u8]) -> Result<Self> {
        if b.len() != 32 + 256 + NG_KEYS * 272 + NG_TABLES * 1024 {
            return Err(Error::OutOfBounds("saved keys"));
        }
        let (aes, b) = b.split_at(32);
        let (names, b) = b.split_at(256);
        let (ng, tables) = b.split_at(NG_KEYS * 272);
        Self::from_parts(aes.try_into().unwrap(), names, ng, tables)
    }

    pub fn decrypt_aes(&self, b: &mut [u8]) {
        aes_decrypt(&self.aes, b);
    }

    /// The key depends on the file's name and size. A tail under 16 bytes is stored plain.
    pub fn decrypt_ng(&self, b: &mut [u8], name: &str, size: u32) {
        let mut h = 0u32;
        for c in name.bytes() {
            let t = (self.name_table[c as usize] as u32).wrapping_add(h).wrapping_mul(1025);
            h = t >> 6 ^ t;
        }
        let n = h.wrapping_mul(9);
        let h = (n >> 11 ^ n).wrapping_mul(32769);
        let key = &self.ng[h.wrapping_add(size).wrapping_add(101 - 40) as usize % NG_KEYS];
        for block in b.chunks_exact_mut(16) {
            for round in 0..17 {
                self.round(block, round, key);
            }
        }
    }

    fn round(&self, d: &mut [u8], round: usize, key: &[u32; 68]) {
        const STRAIGHT: [[usize; 4]; 4] = [[0, 1, 2, 3], [4, 5, 6, 7], [8, 9, 10, 11], [12, 13, 14, 15]];
        const SHIFTED: [[usize; 4]; 4] = [[0, 7, 10, 13], [1, 4, 11, 14], [2, 5, 8, 15], [3, 6, 9, 12]];
        let t = &self.tables[round * 16..round * 16 + 16];
        let order = if matches!(round, 0 | 1 | 16) { STRAIGHT } else { SHIFTED };
        let out: [u32; 4] = std::array::from_fn(|w| order[w].iter().fold(key[round * 4 + w], |x, &i| x ^ t[i][d[i] as usize]));
        for (w, v) in out.iter().enumerate() {
            d[w * 4..w * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
}

fn aes_decrypt(key: &[u8; 32], b: &mut [u8]) {
    let c = aes::Aes256::new(GenericArray::from_slice(key));
    b.chunks_exact_mut(16).for_each(|x| c.decrypt_block(GenericArray::from_mut_slice(x)));
}

/// Find the `len` byte runs with these digests, at 8 byte steps, on every core.
fn search(data: &[u8], len: usize, wanted: &[Sum]) -> Vec<Option<Vec<u8>>> {
    let index: HashMap<Sum, usize> = wanted.iter().enumerate().map(|(i, s)| (*s, i)).collect();
    let found = Mutex::new(vec![None; wanted.len()]);
    let Some(last) = data.len().checked_sub(len) else { return found.into_inner().unwrap() };
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|s| {
        for t in 0..threads {
            let (index, found) = (&index, &found);
            s.spawn(move || {
                for at in (t * 8..=last).step_by(threads * 8) {
                    let run = &data[at..at + len];
                    // Keys are dense random bytes. Skipping runs of padding saves most of the work.
                    if run[..8] == [0; 8] || run[..8] == [0xCC; 8] {
                        // The first entry of a table can be zero, so only skip if more follows.
                        if run[8..24] == [run[0]; 16] {
                            continue;
                        }
                    }
                    if let Some(i) = index.get(&sha1(run)) {
                        found.lock().unwrap()[*i] = Some(run.to_vec());
                    }
                }
            });
        }
    });
    found.into_inner().unwrap()
}

/// .NET's System.Random, which CodeWalker scrambled the block with.
struct DotNetRandom {
    seeds: [i32; 56],
    next: usize,
    nextp: usize,
}

impl DotNetRandom {
    fn new(seed: i32) -> Self {
        let mut s = [0i32; 56];
        let mut mj = 161_803_398i32.wrapping_sub(seed.checked_abs().unwrap_or(i32::MAX));
        s[55] = mj;
        let mut mk = 1i32;
        for i in 1..55 {
            let ii = 21 * i % 55;
            s[ii] = mk;
            mk = mj.wrapping_sub(mk);
            if mk < 0 {
                mk = mk.wrapping_add(i32::MAX);
            }
            mj = s[ii];
        }
        for _ in 1..5 {
            for i in 1..56 {
                s[i] = s[i].wrapping_sub(s[1 + (i + 30) % 55]);
                if s[i] < 0 {
                    s[i] = s[i].wrapping_add(i32::MAX);
                }
            }
        }
        DotNetRandom { seeds: s, next: 0, nextp: 21 }
    }
    fn sample(&mut self) -> i32 {
        self.next = if self.next >= 55 { 1 } else { self.next + 1 };
        self.nextp = if self.nextp >= 55 { 1 } else { self.nextp + 1 };
        let mut v = self.seeds[self.next].wrapping_sub(self.seeds[self.nextp]);
        if v == i32::MAX {
            v -= 1;
        }
        if v < 0 {
            v = v.wrapping_add(i32::MAX);
        }
        self.seeds[self.next] = v;
        v
    }
}

/// Made-up keys, with the encryption that undoes `decrypt_ng`. For tests only.
#[doc(hidden)]
pub mod fake {
    use super::*;
    use aes::cipher::BlockEncrypt;

    pub fn keys() -> Keys {
        let mut rng = DotNetRandom::new(7);
        let mut bytes = |n: usize| (0..n).map(|_| rng.sample() as u8).collect::<Vec<u8>>();
        let (aes, names, ng) = (bytes(32), bytes(256), bytes(NG_KEYS * 272));
        // Each table moves its byte to one place in the word, so rounds can be reversed.
        let tables: Vec<u8> = (0..NG_TABLES).flat_map(|i| (0..256u32).flat_map(move |v| (v << (8 * (i % 4))).to_le_bytes())).collect();
        Keys::assemble(aes.try_into().unwrap(), &names, &ng, &tables)
    }

    /// Work the cipher backwards by finding, for each output byte, where it came from.
    pub fn encrypt_ng(k: &Keys, b: &mut [u8], name: &str, size: u32) {
        let mut zero = [0u8; 16];
        k.decrypt_ng(&mut zero, name, size);
        let mut from = [0usize; 16];
        for i in 0..16 {
            let mut one = [0u8; 16];
            one[i] = 1;
            k.decrypt_ng(&mut one, name, size);
            from[(0..16).find(|o| one[*o] != zero[*o]).unwrap()] = i;
        }
        for block in b.chunks_exact_mut(16) {
            let plain: [u8; 16] = (&*block).try_into().unwrap();
            (0..16).for_each(|o| block[from[o]] = plain[o] ^ zero[o]);
        }
    }

    pub fn encrypt_aes(k: &Keys, b: &mut [u8]) {
        let c = aes::Aes256::new(GenericArray::from_slice(&k.aes));
        b.chunks_exact_mut(16).for_each(|x| c.encrypt_block(GenericArray::from_mut_slice(x)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_matches_dotnet() {
        let mut r = DotNetRandom::new(0);
        assert_eq!([r.sample(), r.sample(), r.sample()], [1559595546, 1755192844, 1649316166]);
    }

    /// FIPS 197, appendix C.3.
    #[test]
    fn aes_matches_the_standard() {
        let key: [u8; 32] = std::array::from_fn(|i| i as u8);
        let mut b = [0x8e, 0xa2, 0xb7, 0xca, 0x51, 0x67, 0x45, 0xbf, 0xea, 0xfc, 0x49, 0x90, 0x4b, 0x49, 0x60, 0x89];
        aes_decrypt(&key, &mut b);
        assert_eq!(b, std::array::from_fn::<u8, 16, _>(|i| i as u8 * 0x11));
    }

    #[test]
    fn search_finds_a_run_in_a_big_file() {
        let mut data = vec![0u8; 100_000];
        let mut r = DotNetRandom::new(3);
        let key: Vec<u8> = (0..32).map(|_| r.sample() as u8).collect();
        data[51_208..51_240].copy_from_slice(&key);
        assert_eq!(search(&data, 32, &[sha1(&key), [0; 20]]), [Some(key), None]);
    }

    #[test]
    fn wrong_keys_are_refused() {
        assert!(Keys::from_bytes(&fake::keys().to_bytes()).is_err());
        assert!(Keys::find(&[1; 5000], None).is_err());
    }
}
