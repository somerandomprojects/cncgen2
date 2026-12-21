//! Prints a level's material grid: for each pair of grid rows, the impact and track effects.
//! `cargo run --example material_grid <level>` (e.g. `levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks`)
//! with `CNC_DATA` set.
fn main() -> anyhow::Result<()> {
    let archive = rts_proto::fb::Archive::open(std::path::PathBuf::from(std::env::var_os("CNC_DATA").expect("set CNC_DATA")))?;
    let level = std::env::args().nth(1).expect("level");
    let names = rts_proto::blueprint::NameIndex::build(&archive, &["_rts/"])?;
    let grid = rts_proto::materials::MaterialGrid::load(&archive, &names, &level)?;
    let rows: Vec<String> = grid.rows.iter().enumerate().filter(|(_, r)| **r != 0).map(|(m, r)| format!("{m}:{r}")).collect();
    println!("material:row {}", rows.join(" "));
    let mut cells: Vec<_> = grid.cells.iter().collect();
    cells.sort_by_key(|(k, _)| **k);
    for ((r, c), relation) in cells {
        println!("{r:2} x {c:2}: impacts {:?} track {:?}", relation.impacts, relation.track);
    }
    Ok(())
}
