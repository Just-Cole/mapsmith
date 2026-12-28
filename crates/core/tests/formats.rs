use mapsmith_core::{drawable, hash::*, map, resource::Resource, rpf, texture};
use std::io::Cursor;

/// Build a small metadata file from scratch, so no game or third-party files are needed.
/// `structs`: name, size, fields (name, offset, type, ref index, ref key).
/// `blocks`: struct name, contents.
type Fields<'a> = &'a [(&'a str, u32, u8, u16, u32)];
fn meta_file(structs: &[(&str, u32, Fields)], blocks: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut sys = vec![0u8; 0x2000];
    let mut end = 0x70usize;
    let mut place = |sys: &mut Vec<u8>, b: &[u8]| {
        let at = end;
        sys[at..at + b.len()].copy_from_slice(b);
        end = (at + b.len()).next_multiple_of(16);
        0x5000_0000u64 + at as u64
    };
    let hash = |n: &str| if n.is_empty() { 0x100 } else { joaat(n) };
    let (mut infos, mut table) = (vec![], vec![]);
    for (name, size, fields) in structs {
        let mut e = vec![];
        for (n, off, ty, ri, rk) in *fields {
            e.extend(hash(n).to_le_bytes());
            e.extend(off.to_le_bytes());
            e.extend([*ty, 0]);
            e.extend(ri.to_le_bytes());
            e.extend(rk.to_le_bytes());
        }
        let p = place(&mut sys, &e);
        infos.extend(joaat(name).to_le_bytes());
        infos.extend([0; 12]);
        infos.extend(p.to_le_bytes());
        infos.extend(size.to_le_bytes());
        infos.extend([0; 2]);
        infos.extend((fields.len() as u16).to_le_bytes());
    }
    for (name, data) in blocks {
        let p = place(&mut sys, data);
        table.extend(joaat(name).to_le_bytes());
        table.extend((data.len() as u32).to_le_bytes());
        table.extend(p.to_le_bytes());
    }
    let (i, t) = (place(&mut sys, &infos), place(&mut sys, &table));
    sys[0x1C] = 1;
    sys[0x20..0x28].copy_from_slice(&i.to_le_bytes());
    sys[0x30..0x38].copy_from_slice(&t.to_le_bytes());
    sys[0x48] = structs.len() as u8;
    sys[0x4C] = blocks.len() as u8;
    Resource { version: 2, sys_flags: 1 << 17, gfx_flags: 2 << 28, sys, gfx: vec![] }.to_bytes().unwrap()
}

fn put(b: &mut [u8], at: usize, v: &[f32]) {
    v.iter().enumerate().for_each(|(i, f)| b[at + i * 4..at + i * 4 + 4].copy_from_slice(&f.to_le_bytes()));
}

const FLOAT: u8 = 0x21;
const VEC3: u8 = 0x33;
const HASH: u8 = 0x4A;

/// A map holding one bench at the origin.
fn ymap() -> Vec<u8> {
    let mut map = vec![0; 112];
    put(&mut map, 32, &[-200.0; 3]);
    put(&mut map, 48, &[200.0; 3]);
    put(&mut map, 64, &[-1.0; 3]);
    put(&mut map, 80, &[1.0; 3]);
    map[96] = 2; // block 2, offset 0
    map[104] = 1;
    let mut list = vec![0; 8];
    list[0] = 3;
    let mut ent = vec![0; 80];
    ent[8..12].copy_from_slice(&joaat("prop_bench").to_le_bytes());
    put(&mut ent, 48, &[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
    put(&mut ent, 76, &[200.0]);
    meta_file(
        &[
            ("CMapData", 112, &[
                ("streamingExtentsMin", 32, VEC3, 0, 0),
                ("streamingExtentsMax", 48, VEC3, 0, 0),
                ("entitiesExtentsMin", 64, VEC3, 0, 0),
                ("entitiesExtentsMax", 80, VEC3, 0, 0),
                ("", 0, 7, 0, 0),
                ("entities", 96, 0x52, 4, 0),
            ]),
            ("CEntityDef", 80, &[
                ("archetypeName", 8, HASH, 0, 0),
                ("position", 32, VEC3, 0, 0),
                ("rotation", 48, 0x34, 0, 0),
                ("scaleXY", 64, FLOAT, 0, 0),
                ("scaleZ", 68, FLOAT, 0, 0),
                ("lodDist", 76, FLOAT, 0, 0),
            ]),
        ],
        &[("CMapData", map), ("", list), ("CEntityDef", ent)],
    )
}

fn ytyp() -> Vec<u8> {
    let mut types = vec![0; 32];
    types[8] = 2;
    types[16] = 1;
    let mut a = vec![0; 96];
    put(&mut a, 32, &[-1.0, -2.0, -3.0]);
    put(&mut a, 80, &[4.0]);
    a[88..92].copy_from_slice(&joaat("prop_bench").to_le_bytes());
    let mut list = vec![0; 8];
    list[0] = 3;
    meta_file(
        &[
            ("CMapTypes", 32, &[("", 0, 7, 0, 0), ("archetypes", 8, 0x52, 0, 0)]),
            ("CBaseArchetypeDef", 96, &[("bbMin", 32, VEC3, 0, 0), ("bsRadius", 80, FLOAT, 0, 0), ("name", 88, HASH, 0, 0)]),
        ],
        &[("CMapTypes", types), ("", list), ("CBaseArchetypeDef", a)],
    )
}

#[test]
fn hashes_match_the_game() {
    assert_eq!(joaat("CMapData"), 3545841574);
    assert_eq!(joaat("archetypeName"), 2686689324);
    assert_eq!(name_hash("DiffuseSampler"), 4059966321, "shader parameter names are lower case");
    assert_eq!(name_hash("Prop_Bench"), joaat("prop_bench"));
}

#[test]
fn reads_types() {
    let a = map::read_ytyp(&Resource::parse(&ytyp()).unwrap()).unwrap();
    assert_eq!(a.len(), 1);
    assert_eq!((a[0].name, a[0].radius, a[0].bounds[0]), (joaat("prop_bench"), 4.0, [-1.0, -2.0, -3.0]));
}

#[test]
fn moving_an_entity_survives_a_round_trip() {
    let mut res = Resource::parse(&ymap()).unwrap();
    let before = res.sys.clone();
    let half = std::f32::consts::FRAC_1_SQRT_2;
    let t = map::Transform { position: [5000.0, -20.0, 30.0], rotation: [0.0, 0.0, half, half], scale_xy: 1.5, scale_z: 2.0 };
    map::set_entity_transform(&mut res, 0, t, 10.0).unwrap();

    let back = Resource::parse(&res.to_bytes().unwrap()).unwrap();
    let m = map::read_ymap(&back).unwrap();
    let e = &m.entities[0];
    assert_eq!((e.position, e.rotation, e.scale_xy, e.scale_z), (t.position, t.rotation, 1.5, 2.0));
    assert!(m.entities_extents[1][0] >= 5020.0, "extents must grow or the entity won't stream in");
    assert!(m.streaming_extents[1][0] >= 5220.0);
    let changed = before.iter().zip(&back.sys).filter(|(a, b)| a != b).count();
    assert!(changed > 0 && changed <= 9 * 4 + 12 * 4, "only the edited fields may change, {changed} bytes did");
}

#[test]
fn bad_edits_are_refused() {
    let mut res = Resource::parse(&ymap()).unwrap();
    let t = |x| map::Transform { position: [x, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale_xy: 1.0, scale_z: 1.0 };
    assert!(map::set_entity_transform(&mut res, 99, t(0.0), 1.0).is_err());
    assert!(map::set_entity_transform(&mut res, 0, t(f32::NAN), 1.0).is_err());
}

#[test]
fn archives_round_trip_with_nesting() {
    let text = b"hello ".repeat(500);
    let inner = rpf::build([("maps/a.ymap".to_string(), ymap())]).unwrap();
    let outer = rpf::build([
        ("dlc.rpf".to_string(), inner),
        ("common/data/readme.txt".to_string(), text.clone()),
        ("x64/tiny.dat".to_string(), vec![7]),
    ])
    .unwrap();
    let mut c = Cursor::new(outer);
    let (files, problems) = rpf::list(&mut c).unwrap();
    assert!(problems.is_empty());
    let mut get = |p: &str| rpf::extract(&mut c, files.iter().find(|f| f.path == p).unwrap_or_else(|| panic!("no {p}"))).unwrap();
    assert_eq!(get("common/data/readme.txt"), text);
    assert_eq!(get("x64/tiny.dat"), [7]);
    assert_eq!(get("dlc.rpf/maps/a.ymap"), ymap());
}

#[test]
fn archive_names_cannot_escape_the_output_folder() {
    let mut a = rpf::build([("ab".to_string(), vec![1])]).unwrap();
    let at = a.windows(3).position(|w| w == b"ab\0").unwrap();
    a[at..at + 2].copy_from_slice(b"..");
    assert!(rpf::list(&mut Cursor::new(a)).is_err());
}

/// Damaged downloads are common. Every one must be an error, never a crash.
#[test]
fn damaged_files_never_panic() {
    let mut seed = 1u32;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let archive = rpf::build([("a/b.ymap".to_string(), ymap()), ("c.txt".to_string(), vec![9; 900])]).unwrap();
    for file in [ymap(), ytyp()] {
        let good = Resource::parse(&file).unwrap();
        for _ in 0..3000 {
            let mut r = good.clone();
            for _ in 0..1 + rnd() % 8 {
                let i = rnd() as usize % r.sys.len().min(4096);
                r.sys[i] = rnd() as u8;
            }
            let _ = map::read_ymap(&r);
            let _ = map::read_ytyp(&r);
            r.version = 165;
            let _ = drawable::read_ydr(&r);
            r.version = 13;
            let _ = texture::read_ytd(&r);
        }
    }
    for _ in 0..3000 {
        let mut a = archive.clone();
        for _ in 0..1 + rnd() % 4 {
            let i = rnd() as usize % 160;
            a[i] = rnd() as u8;
        }
        let mut c = Cursor::new(a);
        if let Ok((files, _)) = rpf::list(&mut c) {
            files.iter().for_each(|f| drop(rpf::extract(&mut c, f)));
        }
    }
}

/// Run every reader over a folder of real files: MAPSMITH_SAMPLES=path cargo test
#[test]
fn reads_real_files() {
    let Ok(dir) = std::env::var("MAPSMITH_SAMPLES") else { return };
    let mut n = 0;
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        let ext = p.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
        if !["ydr", "ytd", "ymap", "ytyp"].contains(&ext.as_str()) {
            continue;
        }
        let res = Resource::parse(&std::fs::read(&p).unwrap()).unwrap();
        let textures = match ext.as_str() {
            "ydr" => {
                let d = drawable::read_ydr(&res).unwrap();
                for m in d.lods.iter().flatten() {
                    let (lo, hi) = (d.bounds[0], d.bounds[1]);
                    assert!(m.positions.iter().all(|v| (0..3).all(|i| v[i] > lo[i] - 0.1 && v[i] < hi[i] + 0.1)), "{p:?} has vertices outside its bounds");
                    assert!((m.shader as usize) < d.shaders.len(), "{p:?}");
                }
                d.textures
            }
            "ytd" => texture::read_ytd(&res).unwrap(),
            "ymap" => {
                map::read_ymap(&res).unwrap();
                assert_eq!(Resource::parse(&res.to_bytes().unwrap()).unwrap().sys, res.sys);
                vec![]
            }
            _ => {
                map::read_ytyp(&res).unwrap();
                vec![]
            }
        };
        for t in textures {
            t.decode(&res, 256).unwrap();
            t.to_dds(&res).unwrap();
        }
        n += 1;
    }
    assert!(n > 0, "no sample files found");
    println!("read {n} files");
}
