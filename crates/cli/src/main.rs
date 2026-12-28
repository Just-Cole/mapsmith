use mapsmith_core::{drawable, hash, map, meta, resource::Resource, rpf, texture, Error};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::{env, fs, process};

const HELP: &str = "mapsmith: tools for GTA V map files

  mapsmith info FILE...                    what's in .ydr .ytd .ymap .ytyp files
  mapsmith json FILE [NAMES]               a .ymap or .ytyp as JSON
  mapsmith textures FILE OUTDIR            save the textures in a .ytd or .ydr as .dds
  mapsmith ls ARCHIVE                      list an .rpf, nested archives included
  mapsmith extract ARCHIVE OUTDIR [TEXT]   unpack an .rpf (only paths containing TEXT)
  mapsmith pack FOLDER ARCHIVE             build an .rpf from a folder
  mapsmith move IN.ymap OUT.ymap N X Y Z   move entity number N

NAMES is a text file with one asset name per line, used to turn hashes into names.
Names of the files beside FILE are always used.";

type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let r = match a.as_slice() {
        ["info", files @ ..] if !files.is_empty() => files.iter().try_for_each(|f| info(f)),
        ["json", f] => json(f, None),
        ["json", f, n] => json(f, Some(n)),
        ["textures", f, out] => textures(f, out),
        ["ls", f] => ls(f),
        ["extract", f, out] => extract(f, out, ""),
        ["extract", f, out, t] => extract(f, out, t),
        ["pack", dir, out] => pack(dir, out),
        ["move", i, o, n, x, y, z] => move_entity(i, o, n, [x, y, z]),
        _ => {
            println!("{HELP}");
            return;
        }
    };
    if let Err(e) = r {
        eprintln!("error: {e}");
        process::exit(1);
    }
}

fn load(f: &str) -> Res<Resource> {
    let b = fs::read(f).map_err(|e| format!("{f}: {e}"))?;
    Ok(Resource::parse(&b).map_err(|e| format!("{f}: {e}"))?)
}

fn file_name(f: &str) -> String {
    Path::new(f).file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn ext(f: &str) -> String {
    Path::new(f).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

/// Asset names we can guess from the files next to this one.
fn names(f: &str, list: Option<&str>) -> Res<HashMap<u32, String>> {
    let mut out = HashMap::new();
    let mut add = |s: &str| {
        out.insert(hash::name_hash(s), s.to_ascii_lowercase());
    };
    let dir = Path::new(f).parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    for e in fs::read_dir(dir)?.flatten() {
        if let Some(s) = e.path().file_stem() {
            add(&s.to_string_lossy());
        }
    }
    if let Some(l) = list {
        fs::read_to_string(l)?.lines().map(str::trim).filter(|l| !l.is_empty()).for_each(add);
    }
    Ok(out)
}

fn info(f: &str) -> Res<()> {
    let res = load(f)?;
    println!("{f}  (version {}, {} KB system, {} KB graphics)", res.version, res.sys.len() / 1024, res.gfx.len() / 1024);
    let n = names(f, None)?;
    let at = |e: Error| format!("{f}: {e}");
    match ext(f).as_str() {
        "ydr" => {
            let d = drawable::read_ydr(&res).map_err(at)?;
            println!("  model {:?}, radius {:.2}, {} materials, {} textures inside", d.name, d.radius, d.shaders.len(), d.textures.len());
            for (l, name) in d.lods.iter().zip(["high", "medium", "low", "very low"]) {
                if !l.is_empty() {
                    let (v, t) = l.iter().fold((0, 0), |a, m| (a.0 + m.positions.len(), a.1 + m.indices.len() / 3));
                    println!("  {name}: {} meshes, {v} vertices, {t} triangles", l.len());
                }
            }
        }
        "ytd" => {
            for t in texture::read_ytd(&res).map_err(at)? {
                println!("  {} {}x{} {:?}, {} mips", t.name, t.width, t.height, t.format, t.levels);
            }
        }
        "ymap" => {
            let m = map::read_ymap(&res).map_err(at)?;
            println!("  map {}, {} entities", meta::label(m.name, &n), m.entities.len());
            for (i, e) in m.entities.iter().enumerate() {
                println!("  [{i}] {}{} at {:?}", meta::label(e.archetype, &n), if e.is_mlo { " (MLO)" } else { "" }, e.position);
            }
        }
        "ytyp" => {
            for a in map::read_ytyp(&res).map_err(at)? {
                println!("  {} (textures: {}), {} rooms, {} interior entities", meta::label(a.name, &n), meta::label(a.texture_dictionary, &n), a.rooms.len(), a.mlo_entities.len());
            }
        }
        _ => println!("  nothing more to show for this type yet"),
    }
    Ok(())
}

fn json(f: &str, list: Option<&str>) -> Res<()> {
    let res = load(f)?;
    let root = meta::Meta::parse(&res)?.root()?;
    println!("{}", serde_json::to_string_pretty(&meta::Value::Struct(root).to_json(&names(f, list)?))?);
    Ok(())
}

fn textures(f: &str, out: &str) -> Res<()> {
    let res = load(f)?;
    let list = if ext(f) == "ydr" { drawable::read_ydr(&res)?.textures } else { texture::read_ytd(&res)? };
    fs::create_dir_all(out)?;
    for t in &list {
        let safe: String = t.name.chars().map(|c| if c.is_alphanumeric() || "_-+. ".contains(c) { c } else { '_' }).collect();
        fs::write(Path::new(out).join(safe + ".dds"), t.to_dds(&res)?)?;
    }
    println!("saved {} textures", list.len());
    Ok(())
}

fn ls(f: &str) -> Res<()> {
    let (files, problems) = rpf::list(&mut fs::File::open(f)?, &file_name(f), None)?;
    files.iter().for_each(|x| println!("{}", x.path));
    problems.iter().for_each(|p| eprintln!("skipped {p}"));
    Ok(())
}

fn extract(f: &str, out: &str, text: &str) -> Res<()> {
    let mut r = fs::File::open(f)?;
    let (files, mut problems) = rpf::list(&mut r, &file_name(f), None)?;
    let mut n = 0;
    for x in files.iter().filter(|x| x.path.contains(text)) {
        // A nested archive's contents go in a folder of the same name, so skip the archive itself.
        if files.iter().any(|y| y.path.starts_with(&format!("{}/", x.path))) {
            continue;
        }
        match rpf::extract(&mut r, x, None) {
            Ok(b) => {
                let p = Path::new(out).join(&x.path);
                fs::create_dir_all(p.parent().unwrap())?;
                fs::write(p, b)?;
                n += 1;
            }
            Err(e) => problems.push(format!("{}: {e}", x.path)),
        }
    }
    println!("extracted {n} files");
    problems.iter().for_each(|p| eprintln!("skipped {p}"));
    Ok(())
}

fn pack(dir: &str, out: &str) -> Res<()> {
    fn walk(root: &Path, d: PathBuf, v: &mut Vec<(String, Vec<u8>)>) -> std::io::Result<()> {
        for e in fs::read_dir(d)? {
            let p = e?.path();
            if p.is_dir() {
                walk(root, p, v)?;
            } else {
                v.push((p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"), fs::read(&p)?));
            }
        }
        Ok(())
    }
    let mut v = Vec::new();
    walk(Path::new(dir), dir.into(), &mut v)?;
    let n = v.len();
    fs::write(out, rpf::build(v)?)?;
    println!("packed {n} files");
    Ok(())
}

fn move_entity(i: &str, o: &str, n: &str, p: [&str; 3]) -> Res<()> {
    let mut res = load(i)?;
    let n: usize = n.parse()?;
    let m = map::read_ymap(&res)?;
    let e = m.entities.get(n).ok_or("no entity with that number")?;
    let t = map::Transform {
        position: [p[0].parse()?, p[1].parse()?, p[2].parse()?],
        rotation: e.rotation,
        scale_xy: e.scale_xy,
        scale_z: e.scale_z,
    };
    map::set_entity_transform(&mut res, n, t, 50.0)?;
    fs::write(o, res.to_bytes()?)?;
    println!("moved entity {n} from {:?} to {:?}", e.position, t.position);
    Ok(())
}
