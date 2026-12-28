//! Lay out a pretend city from any folder of .ydr models, to test streaming and detail
//! levels without the game:  cargo run --example test_city MODELS OUT [TILES [SPACING COPIES]]
//! COPIES gives each model that many names, each loaded separately, to test many different models.
use mapsmith_core::{drawable, gamedir::{GameDir, Kind}, hash::joaat, map::Archetype, meta_write::build, resource::Resource};
use std::{env, fs, path::Path};

const FLOAT: u8 = 0x21;
const VEC3: u8 = 0x33;
const HASH: u8 = 0x4A;
const INT: u8 = 0x14;

fn put(b: &mut [u8], at: usize, v: &[f32]) {
    v.iter().enumerate().for_each(|(i, f)| b[at + i * 4..at + i * 4 + 4].copy_from_slice(&f.to_le_bytes()));
}
fn int(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
/// A list of pointers to `n` structs of `size` bytes in block 3.
fn pointers(n: usize, size: usize) -> Vec<u8> {
    (0..n).flat_map(|i| (((i * size) as u64) << 12 | 3).to_le_bytes()).collect()
}

struct Ent {
    name: u32,
    pos: [f32; 3],
    yaw: f32,
    scale: f32,
    lod: f32,
    child: f32,
    parent: i32,
    level: u32,
    kids: u32,
}

fn ymap(name: &str, parent: u32, ents: &[Ent], reach: f32) -> Vec<u8> {
    let mut m = vec![0; 112];
    int(&mut m, 8, joaat(name));
    int(&mut m, 12, parent);
    let edge = |i: usize, s: f32| ents.iter().map(|e| e.pos[i] * s).fold(f32::MIN, f32::max) * s;
    let (lo, hi): ([f32; 3], [f32; 3]) = (std::array::from_fn(|i| edge(i, -1.0)), std::array::from_fn(|i| edge(i, 1.0)));
    put(&mut m, 32, &lo.map(|v| v - reach));
    put(&mut m, 48, &hi.map(|v| v + reach));
    put(&mut m, 64, &lo);
    put(&mut m, 80, &hi);
    m[96] = 2;
    m[104..106].copy_from_slice(&(ents.len() as u16).to_le_bytes());
    let mut data = vec![];
    for e in ents {
        let mut b = vec![0; 128];
        int(&mut b, 8, e.name);
        put(&mut b, 32, &e.pos);
        put(&mut b, 48, &[0.0, 0.0, -(e.yaw / 2.0).sin(), (e.yaw / 2.0).cos(), e.scale, e.scale]);
        int(&mut b, 72, e.parent as u32);
        put(&mut b, 76, &[e.lod, e.child]);
        int(&mut b, 84, e.level);
        int(&mut b, 88, e.kids);
        data.extend(b);
    }
    build(
        &[
            ("CMapData", 112, &[
                ("name", 8, HASH, 0, 0), ("parent", 12, HASH, 0, 0), ("flags", 16, 0x15, 0, 0),
                ("streamingExtentsMin", 32, VEC3, 0, 0), ("streamingExtentsMax", 48, VEC3, 0, 0),
                ("entitiesExtentsMin", 64, VEC3, 0, 0), ("entitiesExtentsMax", 80, VEC3, 0, 0),
                ("", 0, 7, 0, 0), ("entities", 96, 0x52, 7, 0),
            ]),
            ("CEntityDef", 128, &[
                ("archetypeName", 8, HASH, 0, 0), ("flags", 12, 0x15, 0, 0), ("position", 32, VEC3, 0, 0), ("rotation", 48, 0x34, 0, 0),
                ("scaleXY", 64, FLOAT, 0, 0), ("scaleZ", 68, FLOAT, 0, 0), ("parentIndex", 72, INT, 0, 0), ("lodDist", 76, FLOAT, 0, 0),
                ("childLodDist", 80, FLOAT, 0, 0), ("lodLevel", 84, 0x62, 0, 0), ("numChildren", 88, 0x15, 0, 0),
            ]),
        ],
        &[("CMapData", m), ("", pointers(ents.len(), 128)), ("CEntityDef", data)],
    )
    .unwrap()
}

fn ytyp(list: &[Archetype]) -> Vec<u8> {
    let mut t = vec![0; 32];
    t[8] = 2;
    t[16..18].copy_from_slice(&(list.len() as u16).to_le_bytes());
    let mut data = vec![];
    for a in list {
        let mut b = vec![0; 144];
        put(&mut b, 8, &[a.lod_dist]);
        put(&mut b, 32, &a.bounds[0]);
        put(&mut b, 48, &a.bounds[1]);
        put(&mut b, 80, &[a.radius]);
        int(&mut b, 88, a.name);
        int(&mut b, 92, a.texture_dictionary);
        int(&mut b, 112, a.asset_name);
        data.extend(b);
    }
    build(
        &[
            ("CMapTypes", 32, &[("", 0, 7, 0, 0), ("archetypes", 8, 0x52, 0, 0)]),
            ("CBaseArchetypeDef", 144, &[
                ("lodDist", 8, FLOAT, 0, 0), ("bbMin", 32, VEC3, 0, 0), ("bbMax", 48, VEC3, 0, 0), ("bsRadius", 80, FLOAT, 0, 0),
                ("name", 88, HASH, 0, 0), ("textureDictionary", 92, HASH, 0, 0), ("assetName", 112, HASH, 0, 0),
            ]),
        ],
        &[("CMapTypes", t), ("", pointers(list.len(), 144)), ("CBaseArchetypeDef", data)],
    )
    .unwrap()
}

fn main() {
    let a: Vec<String> = env::args().collect();
    let (models, out) = (Path::new(&a[1]), Path::new(&a[2]));
    let tiles: usize = a.get(3).map_or(48, |t| t.parse().unwrap());
    let step: f32 = a.get(4).map_or(45.0, |t| t.parse().unwrap());
    let copies: usize = a.get(5).map_or(1, |t| t.parse().unwrap());
    fs::create_dir_all(out).unwrap();
    let dir = GameDir::scan(models, None, |_| {}).unwrap();
    let mut files = dir.all(Kind::Ydr);
    files.sort_by_key(|f| f.name);
    let mut types = vec![];
    for f in &files {
        fs::write(out.join(format!("{}.ydr", dir.label(f.name))), dir.load(f).unwrap()).unwrap();
        let d = drawable::read_ydr(&Resource::parse(&dir.load(f).unwrap()).unwrap()).unwrap();
        let base = dir.label(f.name);
        let txd = dir.all(Kind::Ytd).iter().find(|t| dir.label(t.name).starts_with(&base)).map_or(0, |t| t.name);
        for i in 0..copies {
            let name = if i == 0 { f.name } else { joaat(&format!("{base}_{i}")) };
            types.push(Archetype { name, texture_dictionary: txd, drawable_dictionary: 0, asset_name: f.name, lod_dist: 200.0, bounds: d.bounds, radius: d.radius, mlo_entities: vec![], rooms: vec![] });
        }
    }
    for f in dir.all(Kind::Ytd) {
        fs::write(out.join(format!("{}.ytd", dir.label(f.name))), dir.load(&f).unwrap()).unwrap();
    }
    types.sort_by(|a, b| a.radius.total_cmp(&b.radius));
    fs::write(out.join("city.ytyp"), ytyp(&types)).unwrap();

    // Blocks of 4 x 4 buildings share one stand-in. Each map holds 4 x 4 blocks.
    let blocks = tiles.div_ceil(16) * 4;
    let at = |t: usize| (t as f32 - (blocks * 4) as f32 / 2.0) * step;
    let mut lods = vec![];
    for by in 0..blocks {
        for bx in 0..blocks {
            lods.push(Ent { name: types[0].name, pos: [at(bx * 4) + step * 1.5, at(by * 4) + step * 1.5, 0.0], yaw: 0.0, scale: 8.0, lod: 4000.0, child: 250.0, parent: -1, level: 1, kids: 16 });
        }
    }
    fs::write(out.join("city_lod.ymap"), ymap("city_lod", 0, &lods, 4000.0)).unwrap();
    for my in 0..blocks / 4 {
        for mx in 0..blocks / 4 {
            let mut ents = vec![];
            for y in my * 16..my * 16 + 16 {
                for x in mx * 16..mx * 16 + 16 {
                    let i = x * 7 + y * 13;
                    let t = &types[i % types.len()];
                    ents.push(Ent { name: t.name, pos: [at(x), at(y), -t.bounds[0][2]], yaw: (i % 4) as f32 * std::f32::consts::FRAC_PI_2, scale: 1.0, lod: 250.0, child: 0.0, parent: ((y / 4) * blocks + x / 4) as i32, level: 0, kids: 0 });
                }
            }
            let name = format!("city_{mx}_{my}");
            fs::write(out.join(format!("{name}.ymap")), ymap(&name, joaat("city_lod"), &ents, 500.0)).unwrap();
        }
    }
    println!("{} buildings, {} stand-ins, {} kinds", blocks * blocks * 16, lods.len(), types.len());
}
