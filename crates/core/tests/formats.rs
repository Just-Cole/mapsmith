use mapsmith_core::{crypto::fake, drawable, hash::*, map, mapedit, meta_write::build as meta_file, resource::Resource, rpf, texture};
use std::io::Cursor;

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
    .unwrap()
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
    .unwrap()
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

fn radius(_: u32) -> f32 {
    10.0
}

/// Give the test map every field a real entity has, by starting from a blank one.
fn furnished(n: usize) -> Resource {
    let list: Vec<_> = (0..n).map(|i| map::Entity::new(100 + i as u32, [i as f32, 0.0, 5.0], 60.0)).collect();
    mapedit::write(&mapedit::blank("test").unwrap(), &list, radius).unwrap()
}

#[test]
fn editing_keeps_everything_else() {
    // 300 entities need three blocks.
    let mut res = furnished(300);
    let tint = map::read_ymap(&res).unwrap().entities[7].addr + 120;
    res.write(tint, &77u32.to_le_bytes()).unwrap();
    let before = map::read_ymap(&res).unwrap();
    assert!(before.streaming_extents[1][0] == 299.0 + 70.0 && before.streaming_extents[0][2] == -65.0);

    let mut list = before.entities.clone();
    let half = std::f32::consts::FRAC_1_SQRT_2;
    (list[7].position, list[7].rotation, list[7].scale_z) = ([5000.0, -20.0, 30.0], [0.0, 0.0, half, half], 2.0);
    list.remove(3);
    list.push(map::Entity::new(joaat("prop_bench"), [1.0, 2.0, 3.0], 100.0));
    let bytes = mapedit::write(&res, &list, radius).unwrap().to_bytes().unwrap();
    mapedit::verify(&bytes, &list).unwrap();

    let res = Resource::parse(&bytes).unwrap();
    let m = map::read_ymap(&res).unwrap();
    assert_eq!(m.entities.len(), 300);
    assert_eq!((m.entities[6].archetype, m.entities[6].rotation), (107, [0.0, 0.0, half, half]));
    assert_eq!(res.u32(m.entities[6].addr + 120).unwrap(), 77, "fields we don't edit must survive");
    assert_eq!(m.entities[299].archetype, joaat("prop_bench"));
    assert!(m.streaming_extents[1][0] >= 5080.0, "extents must grow or the entity won't stream in");
}

#[test]
fn bad_edits_are_refused() {
    let res = furnished(1);
    let mut list = map::read_ymap(&res).unwrap().entities;
    list[0].position[0] = f32::NAN;
    assert!(mapedit::write(&res, &list, radius).is_err());
}

#[test]
fn interiors_can_join_a_map_that_had_none() {
    let mut mlo = map::Entity::new(9, [1.0; 3], 50.0);
    (mlo.is_mlo, mlo.rotation) = (true, [0.0, 0.0, 1.0, 0.0]);
    let list = [map::Entity::new(8, [0.0; 3], 50.0), mlo];
    let bytes = mapedit::write(&mapedit::blank("x").unwrap(), &list, radius).unwrap().to_bytes().unwrap();
    mapedit::verify(&bytes, &list).unwrap();
    let m = map::read_ymap(&Resource::parse(&bytes).unwrap()).unwrap();
    assert_eq!((m.name, m.entities[1].rotation), (joaat("x"), [0.0, 0.0, 1.0, 0.0]));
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
    let (files, problems) = rpf::list(&mut c, "a.rpf", None).unwrap();
    assert!(problems.is_empty());
    let mut get = |p: &str| rpf::extract(&mut c, files.iter().find(|f| f.path == p).unwrap_or_else(|| panic!("no {p}")), None).unwrap();
    assert_eq!(get("common/data/readme.txt"), text);
    assert_eq!(get("x64/tiny.dat"), [7]);
    assert_eq!(get("dlc.rpf/maps/a.ymap"), ymap());
}

/// Encrypt an archive's header the way the game does.
fn lock(a: &mut [u8], kind: u32, crypt: impl Fn(&mut [u8])) {
    let n = |o: usize| u32::from_le_bytes(a[o..o + 4].try_into().unwrap()) as usize;
    let (toc, names) = (16 + n(4) * 16, n(8));
    a[12..16].copy_from_slice(&kind.to_le_bytes());
    crypt(&mut a[16..toc]);
    crypt(&mut a[toc..toc + names]);
}

#[test]
fn encrypted_archives_open_with_the_keys() {
    let k = fake::keys();
    let mut inner = rpf::build([("a.ymap".to_string(), ymap())]).unwrap();
    let size = inner.len() as u32;
    lock(&mut inner, 0x0FEF_FFFF, |b| fake::encrypt_ng(&k, b, "Inner.rpf", size));
    // The name is part of the key, so an entry must keep the case it was locked with.
    let mut outer = rpf::build([("inner.rpf".to_string(), inner), ("b.txt".to_string(), b"plain".to_vec())]).unwrap();
    let at = outer.windows(9).position(|w| w == b"inner.rpf").unwrap();
    outer[at] = b'I';
    let mut locked_aes = outer.clone();
    let size = outer.len() as u32;
    lock(&mut outer, 0x0FEF_FFFF, |b| fake::encrypt_ng(&k, b, "x64a.rpf", size));
    lock(&mut locked_aes, 0x0FFF_FFF9, |b| fake::encrypt_aes(&k, b));

    for (name, a) in [("x64a.rpf", outer), ("anything.rpf", locked_aes)] {
        let mut c = Cursor::new(a);
        assert!(rpf::list(&mut c, name, None).is_err(), "must say it needs keys");
        let (files, problems) = rpf::list(&mut c, name, Some(&k)).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        let f = files.iter().find(|f| f.path == "Inner.rpf/a.ymap").unwrap();
        assert_eq!(rpf::extract(&mut c, f, Some(&k)).unwrap(), ymap());
    }
}

#[test]
fn archive_names_cannot_escape_the_output_folder() {
    let mut a = rpf::build([("ab".to_string(), vec![1])]).unwrap();
    let at = a.windows(3).position(|w| w == b"ab\0").unwrap();
    a[at..at + 2].copy_from_slice(b"..");
    let (files, problems) = rpf::list(&mut Cursor::new(a), "a.rpf", None).unwrap();
    assert!(files.is_empty() && problems.len() == 1);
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
        if let Ok((files, _)) = rpf::list(&mut c, "a.rpf", None) {
            files.iter().for_each(|f| drop(rpf::extract(&mut c, f, None)));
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
            "ytd" => {
                let list = texture::read_ytd(&res).unwrap();
                let mut a: Vec<u32> = list.iter().map(|t| t.hash()).collect();
                let mut b = texture::names(&std::fs::read(&p).unwrap()).unwrap();
                a.sort();
                b.sort();
                assert_eq!(a, b, "{p:?}");
                list
            }
            "ymap" => {
                map::read_ymap(&res).unwrap();
                let list = map::read_ymap(&res).unwrap().entities;
                mapedit::verify(&mapedit::write(&res, &list, |_| 0.0).unwrap().to_bytes().unwrap(), &list).unwrap();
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
