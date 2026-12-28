//! Write a small interior and the map that places it, for another program to read:
//! cargo run --example test_interior OUT
use mapsmith_core::{hash::name_hash, map::Entity, mapedit, mlo::*, resource::Resource};
use std::{env, error::Error, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    let out = PathBuf::from(env::args().nth(1).ok_or("test_interior OUT")?);
    fs::create_dir_all(&out)?;
    let office = ModelType {
        name: name_hash("shell_office1"),
        texture_dictionary: name_hash("shell_office1_txd"),
        solid: true,
        lod_dist: 120.0,
        bounds: [[-1.0, -2.0, -3.0], [1.0, 2.0, 3.0]],
        center: [0.0; 3],
        radius: 4.0,
    };
    let ranch = ModelType { name: name_hash("shell_ranch"), solid: false, ..office.clone() };
    let start = blank("test_types", &[office, ranch], Some("test_int"))?;
    let mut m = read_mlos(&start)?.remove(0);
    m.bounds = [[-5.0, -5.0, 0.0], [5.0, 5.0, 3.0]];
    m.entities = vec![
        Entity::new(name_hash("shell_office1"), [1.0, 2.0, 3.0], 100.0),
        Entity { rotation: [0.0, 0.0, 0.5f32.sqrt(), 0.5f32.sqrt()], ..Entity::new(name_hash("shell_ranch"), [4.0, 5.0, 6.0], 80.0) },
    ];
    m.rooms = vec![Room { objects: vec![0], ..Room::new("limbo", [[0.0; 3]; 2]) }, Room { objects: vec![1], ..Room::new("main_room", m.bounds) }];
    m.portals = vec![Portal {
        from: 1, to: 0, flags: 0, mirror_priority: 0, opacity: 0, audio_occlusion: 0,
        corners: vec![[0.0, 5.0, 0.0], [0.0, 5.0, 2.0], [1.0, 5.0, 2.0], [1.0, 5.0, 0.0]],
        objects: vec![1],
    }];
    let first = write(&start, &m)?.to_bytes()?;
    verify(&first, &m)?;
    // Edit what was just written, because that's what people will do.
    let first = Resource::parse(&first)?;
    let mut m = read_mlos(&first)?.remove(0);
    m.entities.push(Entity::new(name_hash("shell_ranch"), [9.0, 9.0, 9.0], 10.0));
    m.rooms[1].objects.push(2);
    let second = write(&first, &m)?.to_bytes()?;
    verify(&second, &m)?;
    fs::write(out.join("test_types.ytyp"), second)?;

    let place = Entity { is_mlo: true, ..Entity::new(name_hash("test_int"), [100.0, 200.0, 30.0], 300.0) };
    let mut map = mapedit::write(&mapedit::blank("test_place")?, &[place], |_| 10.0)?;
    mapedit::set_exits(&mut map, name_hash("test_int"), 1)?;
    fs::write(out.join("test_place.ymap"), map.to_bytes()?)?;
    Ok(())
}
