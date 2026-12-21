//! Prints the visual environments each level applies and the lighting derived from them.
//! `cargo run --example ve_dump` (data path from `CNC_DATA`).

use rts_proto::{fb::Archive, lighting};

const LEVELS: &[&str] = &[
    "levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks",
    "levels/mp/pvp/dm_smalltown_1v1_cr/dm_smalltown_1v1_cr",
    "levels/mp/pvp/dm_oasis_2v2_jt/dm_oasis_2v2_jt",
    "levels/mp/pvp/dm_monsoon_3v3_mo/dm_monsoon_3v3_mo",
    "levels/mp/pvp/dm_overpass_3v3_jks/dm_overpass_3v3_jks",
    "levels/mp/pve/firstplayable_mphorde_final/firstplayable_mphorde_final",
    "levels/sp/alpha_tutorial/alpha_tutorial",
];

fn main() -> anyhow::Result<()> {
    let data = std::env::var_os("CNC_DATA").expect("set CNC_DATA to the game's Data directory");
    let archive = Archive::open(&data)?;
    for level in LEVELS {
        match lighting::load(&archive, level) {
            Ok(l) => {
                let el = l.sun_direction.y.asin().to_degrees();
                println!("{level}\n  sources {:?}\n  sun elev {el:.1}° dir {:?} color {:?}", l.sources, l.sun_direction, l.sun_color);
                println!(
                    "  sky {:?} ground {:?} tonemap {:?} vignette {:?} ao {:?}",
                    l.sky_color, l.ground_color, l.tonemap, l.vignette, l.ambient_occlusion
                );
                println!("  envmap {:?} gradient {:?} panorama {:?}", l.static_envmap, l.sky_gradient, l.panorama);
            }
            Err(e) => println!("{level}: {e:#}"),
        }
    }
    Ok(())
}
