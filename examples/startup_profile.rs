//! Times each start-up loading step of the game, without opening a window.
//! `CNC_DATA=<Data dir> [CNC_LEVEL=<level>] cargo run --release --example startup_profile`

use std::path::PathBuf;
use std::time::Instant;

use cnc_sim::nav::NavGrid;
use rts_proto::blueprint::UnitCatalog;
use rts_proto::cache::{Cache, cached};
use rts_proto::fb::{Archive, ArchiveIndex};
use rts_proto::fbassets::MaterialDb;
use rts_proto::loc::{Strings, UiImages};
use rts_proto::{level, lighting};

const DEFAULT_LEVEL: &str = "levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks";

fn main() -> anyhow::Result<()> {
    let data = std::env::var_os("CNC_DATA").map(PathBuf::from).expect("set CNC_DATA to the game's Data directory");
    let level_name = std::env::var("CNC_LEVEL").unwrap_or_else(|_| DEFAULT_LEVEL.to_owned());
    let total = Instant::now();
    let mut step = Instant::now();
    let mut lap = |name: &str| {
        println!("{name:<12} {:>7.0} ms", step.elapsed().as_secs_f64() * 1000.0);
        step = Instant::now();
    };
    // The same on-disk cache the game uses (CNC_NO_CACHE disables it).
    rts_proto::cache::set_global(Cache::open(&data));
    let cache = rts_proto::cache::global();
    let index = cached(cache, "archive", || ArchiveIndex::build(&data))?;
    let archive = Archive::with_index(&data, index);
    lap("archive");
    let _materials = cached(cache, "materials", || MaterialDb::build(&archive))?;
    lap("materials");
    let _catalog = cached(cache, "catalog", || UnitCatalog::load(&archive))?;
    lap("catalog");
    let scene = cached(cache, &format!("level/{level_name}"), || level::load_level(&archive, &level_name))?;
    lap("level");
    let _nav = NavGrid::build(&archive, &scene)?;
    lap("nav");
    let _strings = Strings::load(&archive, "en")?;
    lap("strings");
    let _ui = UiImages::from_data_dir(&data)?;
    lap("ui images");
    let _lighting = lighting::load(&archive, &level_name)?;
    lap("lighting");
    println!("{:<12} {:>7.0} ms", "total", total.elapsed().as_secs_f64() * 1000.0);
    // What the first frame additionally pays: decoding every prop mesh the level places.
    let meshes: std::collections::BTreeSet<&str> = scene.placements.iter().map(|p| p.mesh.as_str()).collect();
    let t = Instant::now();
    let decoded = meshes.iter().filter(|m| rts_proto::fbassets::load_mesh_set(&archive, m).is_ok()).count();
    println!("{:<12} {:>7.0} ms  ({decoded}/{} prop meshes)", "prop meshes", t.elapsed().as_secs_f64() * 1000.0, meshes.len());
    Ok(())
}
