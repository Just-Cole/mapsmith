//! Index of every asset in a game folder or a FiveM resources folder, loose or inside
//! archives, with later content overriding earlier the way the game does it.

use crate::crypto::Keys;
use crate::hash::name_hash;
use crate::rpf;
use crate::Result;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Ydr,
    Ydd,
    Yft,
    Ytd,
    Ymap,
    Ytyp,
    /// A list of which texture dictionaries share a parent.
    Parents,
}

fn kind_of(path: &str) -> Option<(Kind, &str)> {
    let name = path.rsplit('/').next().unwrap_or(path);
    if ["gtxd.meta", "gtxd.ymt", "mph4_gtxd.ymt", "vehicles.meta"].iter().any(|n| name.eq_ignore_ascii_case(n)) {
        return Some((Kind::Parents, name));
    }
    let (stem, ext) = name.rsplit_once('.')?;
    let k = match ext.to_ascii_lowercase().as_str() {
        "ydr" => Kind::Ydr,
        "ydd" => Kind::Ydd,
        "yft" => Kind::Yft,
        "ytd" => Kind::Ytd,
        "ymap" => Kind::Ymap,
        "ytyp" => Kind::Ytyp,
        _ => return None,
    };
    Some((k, stem))
}

/// What a file would be known as, if it's something we index.
pub fn key_of(path: &Path) -> Option<(Kind, u32)> {
    let name = path.file_name()?.to_string_lossy();
    kind_of(&name).map(|(k, stem)| (k, name_hash(stem)))
}

#[derive(Clone, Debug)]
pub struct Asset {
    pub name: u32,
    pub kind: Kind,
    /// File on disk: the asset itself, or the outermost archive holding it.
    disk: usize,
    inside: Option<rpf::File>,
    /// Load order. Higher overrides lower.
    pub order: u32,
}

#[derive(Default, Clone)]
pub struct GameDir {
    disks: Vec<PathBuf>,
    keys: Option<Arc<Keys>>,
    assets: HashMap<(Kind, u32), Asset>,
    /// Every parent list there is, in load order. They add up instead of overriding.
    parents: Vec<Asset>,
    count: u32,
    pub names: HashMap<u32, String>,
    /// Archives that couldn't be read, and why.
    pub problems: Vec<String>,
}

/// Load order. Base archives first, then DLC in dlclist order, updates, then mods and loose files.
fn rank(rel: &str, dlc: &[String]) -> (u8, usize) {
    if rel.starts_with("mods/") {
        return (5, 0);
    }
    if !rel.ends_with(".rpf") {
        return (4, 0);
    }
    if let Some(i) = rel.find("dlcpacks/") {
        let pack = rel[i + 9..].split('/').next().unwrap_or("");
        return (2, dlc.iter().position(|d| d == pack).unwrap_or(usize::MAX));
    }
    if rel.starts_with("update/") { (3, 0) } else { (1, 0) }
}

/// Pack names from dlclist.xml, in order: `<Item>dlcpacks:/mpbeach/</Item>`.
fn parse_dlclist(xml: &str) -> Vec<String> {
    xml.split("dlcpacks:/").skip(1).filter_map(|s| s.split(['/', '<']).next()).map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect()
}

fn list(p: &Path, keys: Option<&Keys>) -> Result<(Vec<rpf::File>, Vec<String>)> {
    let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    rpf::list(&mut fs::File::open(p)?, &name, keys)
}

impl GameDir {
    pub fn scan(root: &Path, keys: Option<Arc<Keys>>, mut progress: impl FnMut(&str)) -> Result<Self> {
        let mut found = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in fs::read_dir(&d)?.flatten() {
                // file_type doesn't follow links, so a looping link can't trap us.
                match e.file_type() {
                    Ok(t) if t.is_dir() => stack.push(e.path()),
                    Ok(t) if t.is_file() => {
                        let rel = e.path().strip_prefix(root).unwrap_or(&e.path()).to_string_lossy().replace('\\', "/").to_ascii_lowercase();
                        if rel.ends_with(".rpf") || kind_of(&rel).is_some() {
                            found.push((rel, e.path()));
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut dlc = Vec::new();
        if let Some((_, p)) = found.iter().find(|f| f.0 == "update/update.rpf") {
            if let Ok((files, _)) = list(p, keys.as_deref()) {
                if let Some(x) = files.iter().find(|x| x.path.eq_ignore_ascii_case("common/data/dlclist.xml")) {
                    let xml = fs::File::open(p).map_err(Into::into).and_then(|mut f| rpf::extract(&mut f, x, keys.as_deref()));
                    dlc = xml.map(|b| parse_dlclist(&String::from_utf8_lossy(&b))).unwrap_or_default();
                }
            }
        }
        found.sort_by_cached_key(|(rel, _)| (rank(rel, &dlc), rel.clone()));

        let mut g = GameDir { keys, ..Default::default() };
        g.take_in(found, &mut progress);
        Ok(g)
    }

    /// Put another folder's files over these, as a FiveM resource goes over the game.
    pub fn add_folder(&mut self, root: &Path) -> Result<()> {
        let other = GameDir::scan(root, self.keys.clone(), |_| {})?;
        let (disks, count) = (self.disks.len(), self.count);
        let shift = |mut a: Asset| {
            a.disk += disks;
            a.order += count;
            a
        };
        self.disks.extend(other.disks);
        self.count += other.count;
        self.names.extend(other.names);
        self.assets.extend(other.assets.into_iter().map(|(k, a)| (k, shift(a))));
        // First mention wins among parents, so the newcomer goes in front.
        self.parents.splice(0..0, other.parents.into_iter().map(shift));
        self.problems.extend(other.problems);
        Ok(())
    }

    fn take_in(&mut self, found: Vec<(String, PathBuf)>, progress: &mut impl FnMut(&str)) {
        let g = self;
        for (rel, path) in found {
            let disk = g.disks.len();
            g.disks.push(path.clone());
            if !rel.ends_with(".rpf") {
                g.add(&rel, disk, None);
                continue;
            }
            progress(&rel);
            match list(&path, g.keys.as_deref()) {
                Ok((files, bad)) => {
                    g.problems.extend(bad.into_iter().map(|b| format!("{rel}/{b}")));
                    for f in files {
                        let p = f.path.clone();
                        g.add(&p, disk, Some(f));
                    }
                }
                Err(e) => g.problems.push(format!("{rel}: {e}")),
            }
        }
    }

    fn add(&mut self, path: &str, disk: usize, inside: Option<rpf::File>) {
        if let Some((kind, stem)) = kind_of(path) {
            let stem = stem.to_ascii_lowercase();
            let name = name_hash(&stem);
            self.count += 1;
            let asset = Asset { name, kind, disk, inside, order: self.count };
            if kind == Kind::Parents {
                self.parents.push(asset);
                return;
            }
            // Files hold only hashes, so an interior in thing_types.ytyp is found to be "thing" here.
            if let Some(thing) = stem.strip_suffix("_types") {
                self.names.entry(name_hash(thing)).or_insert_with(|| thing.to_string());
            }
            self.names.insert(name, stem);
            self.assets.insert((kind, name), asset);
        } else if let Some(stem) = path.rsplit('/').next().and_then(|n| n.strip_suffix(".ybn")) {
            // Interiors are named after their collision, which is often the only place that says so.
            self.names.insert(name_hash(stem), stem.to_ascii_lowercase());
        }
    }

    /// Child to parent texture dictionary. The first mention wins, as in CodeWalker.
    pub fn texture_parents(&self) -> HashMap<u32, u32> {
        let mut out = HashMap::new();
        for a in &self.parents {
            for (c, p) in self.load(a).and_then(|b| crate::txdparents::read(&b)).unwrap_or_default() {
                out.entry(c).or_insert(p);
            }
        }
        out
    }

    /// The file on disk, if the asset isn't inside an archive.
    pub fn loose_path(&self, a: &Asset) -> Option<&Path> {
        a.inside.is_none().then(|| self.disks[a.disk].as_path())
    }

    pub fn find(&self, kind: Kind, name: u32) -> Option<&Asset> {
        self.assets.get(&(kind, name))
    }
    /// Everything of one kind, in load order.
    pub fn all(&self, kind: Kind) -> Vec<Asset> {
        let mut v: Vec<Asset> = self.assets.values().filter(|a| a.kind == kind).cloned().collect();
        v.sort_by_key(|a| a.order);
        v
    }
    pub fn len(&self) -> usize {
        self.assets.len()
    }
    pub fn is_empty(&self) -> bool {
        self.assets.is_empty()
    }
    pub fn load(&self, a: &Asset) -> Result<Vec<u8>> {
        match &a.inside {
            None => Ok(fs::read(&self.disks[a.disk])?),
            Some(f) => rpf::extract(&mut fs::File::open(&self.disks[a.disk])?, f, self.keys.as_deref()),
        }
    }
    /// Names of the textures in a dictionary, unpacking no more of the file than that takes.
    pub fn texture_names(&self, a: &Asset) -> Result<Vec<u32>> {
        crate::texture::names(&self.load(a)?)
    }

    /// Every (kind, name) here.
    pub fn keys(&self) -> impl Iterator<Item = (Kind, u32)> + '_ {
        self.assets.keys().copied()
    }

    /// Something that changes when the set of files does, to tell if a saved index still fits.
    pub fn fingerprint(&self) -> u64 {
        self.assets.values().map(|a| {
            let size = a.inside.as_ref().map_or(0, |f| f.offset);
            (a.name as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(size.wrapping_mul(31)).rotate_left(a.kind as u32 * 7)
        }).fold(0, u64::wrapping_add)
    }

    pub fn label(&self, h: u32) -> String {
        crate::meta::label(h, &self.names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_on_top_win() {
        let base = std::env::temp_dir().join(format!("mapsmith-dirs-{}", std::process::id()));
        let (a, b) = (base.join("game"), base.join("mine/stream"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("one.ydr"), "game one").unwrap();
        fs::write(a.join("two.ydr"), "game two").unwrap();
        fs::write(b.join("two.ydr"), "my two").unwrap();
        fs::write(b.join("three.ydr"), "my three").unwrap();
        let mut g = GameDir::scan(&a, None, |_| {}).unwrap();
        g.add_folder(&base.join("mine")).unwrap();
        let read = |n: &str| String::from_utf8(g.load(g.find(Kind::Ydr, name_hash(n)).unwrap()).unwrap()).unwrap();
        assert_eq!([read("one"), read("two"), read("three")], ["game one", "my two", "my three"]);
        assert_eq!(g.all(Kind::Ydr).last().unwrap().order, 4);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn later_content_wins() {
        let dlc = parse_dlclist("<Item>dlcpacks:/mpBeach/</Item>\n<Item>dlcpacks:/mpHeist/</Item>");
        assert_eq!(dlc, ["mpbeach", "mpheist"]);
        let order = ["x64a.rpf", "update/x64/dlcpacks/mpbeach/dlc.rpf", "update/x64/dlcpacks/mpheist/dlc.rpf", "update/x64/dlcpacks/custom/dlc.rpf", "update/update.rpf", "stream/a.ydr", "mods/x64a.rpf"];
        assert!(order.windows(2).all(|w| rank(w[0], &dlc) < rank(w[1], &dlc)));
    }
}
