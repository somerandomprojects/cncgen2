//! Integration tests against the real game data. They run only when `CNC_DATA` points at the
//! game's `Data` directory and pass trivially (with a note) otherwise, so plain `cargo test`
//! and CI stay data-free. `CNC_REQUIRE_DATA=1` (set by `mise run test-data`) turns a missing
//! `CNC_DATA` into a failure instead.
//!
//! Expected values come from independent sources: a separate Python reader of the archive
//! (asset counts, mesh section tables, texture headers) and vgmstream (decoded audio).

mod sim;

use std::path::PathBuf;
use std::sync::OnceLock;

use rts_proto::fb::{Archive, RES_MESH_SET, RES_TEXTURE};

fn archive() -> Option<&'static Archive> {
    static ARCHIVE: OnceLock<Option<Archive>> = OnceLock::new();
    ARCHIVE
        .get_or_init(|| {
            let data = PathBuf::from(std::env::var_os("CNC_DATA")?);
            Some(Archive::open(data).expect("CNC_DATA is set but the archive does not open"))
        })
        .as_ref()
}

/// A game-space position in Bevy space.
fn game(x: f32, y: f32, z: f32) -> bevy::math::Vec3 {
    rts_proto::space::vec3(bevy::math::Vec3::new(x, y, z))
}

/// The archive, or `None` (and a note) when game data is not available.
macro_rules! require_data {
    () => {
        match archive() {
            Some(a) => a,
            None => {
                assert!(std::env::var_os("CNC_REQUIRE_DATA").is_none(), "CNC_REQUIRE_DATA is set but CNC_DATA is not");
                eprintln!("skipped: CNC_DATA not set");
                return;
            }
        }
    };
}

#[test]
fn archive_indexes_every_shipping_asset() {
    let archive = require_data!();
    assert_eq!(archive.ebx.len(), 14760);
    assert_eq!(archive.res.len(), 5490);
    let count = |ty| archive.res.values().filter(|r| r.res_type == ty).count();
    assert_eq!(count(RES_MESH_SET), 2154);
    assert_eq!(count(RES_TEXTURE), 1339);
}

#[test]
fn mesh_sections_have_the_stored_vertex_and_index_counts() {
    let archive = require_data!();
    let mesh = rts_proto::fbassets::load_mesh_set(archive, "_rts/art/_asia/au_heavycannontank/au_heavycannontank_mesh").unwrap();
    assert_eq!(mesh.name, "_rts/art/_asia/au_heavycannontank/au_heavycannontank_Mesh");
    // The third section has no material (a shadow proxy) and is skipped.
    let sections: Vec<_> =
        mesh.sections.iter().map(|s| (s.material.as_str(), s.mesh.count_vertices(), s.mesh.indices().map_or(0, |i| i.len()))).collect();
    assert_eq!(sections, [("AU_HeavyCannonTank_FactionVehicle_2UV", 18484, 12678 * 3), ("AU_MediumCannonTank_tile01_AnimatedTread", 416, 384 * 3)]);
}

#[test]
fn texture_decodes_to_its_bc3_mip_chain() {
    let archive = require_data!();
    let image = rts_proto::fbassets::load_texture(archive, "_rts/art/_gla/gu_mediumcannontank/gu_mediumcannontank01_di", true).unwrap();
    let desc = &image.texture_descriptor;
    assert_eq!((desc.size.width, desc.size.height, desc.mip_level_count), (512, 512, 10));
    assert_eq!(desc.format, bevy::render::render_resource::TextureFormat::Bc3RgbaUnormSrgb);
    // BC3: 16 bytes per 4x4 block, at least one block per mip.
    let expected: usize = (0..10).map(|m| ((512usize >> m).div_ceil(4)).pow(2) * 16).sum();
    assert_eq!(image.data.as_ref().map(Vec::len), Some(expected));
}

/// FNV-1a 64 of little-endian PCM16 bytes.
fn fnv(samples: &[i16]) -> u64 {
    samples.iter().flat_map(|s| s.to_le_bytes()).fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

#[test]
fn sounds_decode_bit_exact_with_vgmstream() {
    use rts_proto::audio::{decode_sps, variations};
    let archive = require_data!();
    // (asset, channels, rate, frames, FNV-1a of vgmstream's PCM) for one SPS stream of each.
    let refs = [
        ("sound/vo/eng/waves/intel_responses/gla/gu_intel_lightreconvehicle_losses", 2, 48000, 53471, 0x911b_6054_ff69_ded5u64),
        ("sound/sfx/gla/gu_mediumcannontank/waves/gu_mediumcannontank_explo", 2, 48000, 114138, 0x09d9_5369_2c9c_fd0c),
        ("sound/sfx/gla/gu_mediumcannontank/waves/gu_mediumcannontank_move_loop", 1, 48000, 90447, 0x5d5b_2edb_699d_1e9c),
        ("sound/sfx/gla/gu_mediumcannontank/waves/gu_mediumcannontank_wpnfire", 2, 48000, 88735, 0x8086_f5ff_86e2_efaa),
    ];
    for (asset, channels, rate, frames, hash) in refs {
        let mut found = false;
        for v in variations(archive, asset).unwrap() {
            let chunk = archive.read_chunk(&v.chunk).unwrap();
            for &offset in &v.segments {
                let (c, _) = decode_sps(&chunk[offset..]).unwrap();
                found |= (c.channels, c.sample_rate, c.frames(), fnv(&c.samples)) == (channels, rate, frames, hash);
            }
        }
        assert!(found, "{asset}: no stream matches vgmstream");
    }
}

#[test]
fn every_level_loads() {
    let archive = require_data!();
    let levels = [
        "levels/frontendtest/frontendtest",
        "levels/mp/pve/firstplayable_mphorde_final/firstplayable_mphorde_final",
        "levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks",
        "levels/mp/pvp/dm_monsoon_3v3_mo/dm_monsoon_3v3_mo",
        "levels/mp/pvp/dm_oasis_2v2_jt/dm_oasis_2v2_jt",
        "levels/mp/pvp/dm_overpass_3v3_jks/dm_overpass_3v3_jks",
        "levels/mp/pvp/dm_smalltown_1v1_cr/dm_smalltown_1v1_cr",
        "levels/sp/alpha_tutorial/alpha_tutorial",
    ];
    for level in levels {
        let scene = rts_proto::level::load_level(archive, level);
        assert!(scene.is_ok(), "{level}: {:#}", scene.err().unwrap());
    }
}

/// Airfields, aircraft ammunition, repair and garrisons as the blueprints define them; values
/// read off the EBX with `examples/ebx_dump`.
#[test]
fn catalog_reads_airfields_ammo_repair_and_garrisons() {
    let archive = require_data!();
    let catalog = rts_proto::blueprint::UnitCatalog::load(archive).unwrap();
    let unit = |id: &str| catalog.unit(id).unwrap_or_else(|| panic!("{id} missing"));

    let bomber = unit("_rts/art/_eur/eu_airbomber/eu_airbomber");
    assert!(bomber.fixed_wing && !bomber.airfield);
    let ammo = bomber.ammo.as_ref().unwrap();
    assert_eq!((ammo.shots, ammo.reload_per_shot, ammo.disable_until_full), (3, 1.0, false));
    assert_eq!(ammo.weapons, ["Bombs"]);
    assert_eq!(bomber.max_bank_deg, Some(30.0));
    assert_eq!(
        unit("_rts/art/_asia/au_airfighter/au_airfighter").ammo.as_ref().map(|a| (a.shots, a.weapons.clone())),
        Some((4, vec!["Sidewinder".into()]))
    );

    let airfield = unit("_rts/art/_eur/es_airfield/es_airfield");
    assert!(airfield.airfield);
    let slots = &airfield.production.as_ref().unwrap().exclusive;
    assert_eq!(slots.len(), 2);
    assert!(slots.iter().all(|s| s.types == [bomber.id.clone()] && s.kill_occupier_on_producer_death));
    // Game-space values from the blueprint, converted.
    assert!((slots[0].spawn_point - game(14.4957, 0.0, 6.7175)).length() < 1e-3);
    assert!((airfield.natural_rally.unwrap() - game(14.2243, 0.0, 14.0450)).length() < 1e-3);
    let apa = &unit("_rts/art/_asia/as_airfield/as_airfield").production.as_ref().unwrap().exclusive;
    assert!(apa.iter().all(|s| s.types.len() == 2 && !s.kill_occupier_on_producer_death));

    let repair = unit("_rts/art/_eur/eu_constructionunit/eu_constructionunit").repair.as_ref().unwrap();
    assert_eq!(repair.categories, ["ProductionStructure", "CoreStructure", "TechnologyStructure", "11", "DefenseStructure"]);
    assert_eq!((repair.max_distance, repair.min_distance, repair.interval, repair.amount_per_tick), (1.5, 0.25, 1.0, 10.0));

    let bunker = unit("_rts/art/_eur/es_bunker/es_bunker").garrison.as_ref().unwrap();
    assert_eq!((bunker.capacity, bunker.can_attack, bunker.die_with_garrison), (3, true, true));
    assert_eq!((bunker.rally_distance, bunker.point_error, bunker.range_bonus), (6.0, 1.0, 8.0));
    assert!(bunker.include_infantry && !bunker.include_all && bunker.entity_types.is_empty());
    assert_eq!(bunker.fire_points.len(), 32);
    assert!(bunker.fire_points.iter().all(|p| p.field_of_view_deg == 120.0));
    assert_eq!(unit("_rts/art/_gla/gs_guardtower/gs_guardtower").garrison.as_ref().unwrap().entity_types.len(), 6);
    assert_eq!(unit("_rts/art/_eur/eu_riflesoldier/eu_riflesoldier01").garrison_size, Some(1));

    let (wait, extent) = unit("_rts/art/_eur/es_supplycenter/es_supplycenter").wait_point.unwrap();
    assert!((wait - game(0.7079, 0.0, 18.4014)).length() < 1e-3 && extent == 15.0);
}

#[test]
fn level_places_its_ambient_effects() {
    let archive = require_data!();
    let scene = rts_proto::level::load_level(archive, "levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks").unwrap();
    let mut names: Vec<&str> = scene.effects.iter().map(|(n, _)| n.as_str()).collect();
    names.sort();
    let rubbish = "_rts/art/vfx/ambient/rubbish/fx_wind_rubbish";
    assert_eq!(names, ["_rts/art/vfx/ambient/bird/fx_bird_circle", rubbish, rubbish, rubbish]);
    // layer13_fx places the first rubbish at game (-213.27, 40.0, 200.86).
    let first = scene.effects.iter().find(|(n, _)| n == rubbish).unwrap().1.translation;
    assert!((first - game(-213.27, 40.0, 200.86)).length() < 0.01, "{first}");
}

#[test]
fn oil_stain_quads_are_mesh_decals_placed_by_their_group_member() {
    // The original's decal pass at KapuKai's centre draws `glob_decals_oilstains15` three times
    // (instanced, Opacity 0.2) at these game positions, read from its instance buffer.
    let archive = require_data!();
    let scene = rts_proto::level::load_level(archive, "levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks").unwrap();
    let stains: Vec<_> = scene.mesh_decals.iter().filter(|d| d.mesh.ends_with("glob_decals_oilstains15_mesh")).collect();
    assert_eq!(stains.len(), 17);
    for p in [game(-48.8888, 20.0503, 54.195), game(50.5614, 20.0052, -54.5561), game(49.3856, 20.0052, -56.584)] {
        let d = stains.iter().find(|d| (d.transform.translation - p).length() < 0.01).expect("a captured instance");
        assert!((d.transform.scale.x - 8.3959).abs() < 1e-3 && d.opacity == 0.2, "{d:?}");
    }
    // Decals are not props.
    assert!(!scene.placements.iter().any(|p| p.mesh.contains("glob_decals")));
}

#[test]
fn level_start_cameras_look_toward_the_middle() {
    let archive = require_data!();
    let scene = rts_proto::level::load_level(archive, "levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks").unwrap();
    // layer2_design's `RtsCameraEntityData`: start point 1 at game (-276.26, 40, 321.75) with an
    // identity frame, start point 2 at (276.26, 40, -321.75) turned half a turn. A game camera
    // looks against its frame's forward, so the first looks along game -Z, the second along +Z.
    assert!((scene.start_positions[0] - game(-276.257, 40.0018, 321.746)).length() < 0.01);
    assert!((scene.start_positions[1] - game(276.257, 40.0018, -321.746)).length() < 0.01);
    assert!(scene.start_views[0].abs_diff_eq(game(0.0, 0.0, -1.0), 1e-4), "{}", scene.start_views[0]);
    assert!(scene.start_views[1].abs_diff_eq(game(0.0, 0.0, 1.0), 1e-4), "{}", scene.start_views[1]);
}

/// Monsoon's palms are placed objects (`ReferenceObjectData` in `layer11_buildings`: 38 of
/// palm_01, 2 of palm_02, 2 of palm_03, 18 of palm_04), each carrying its blueprint's
/// `VegetationTreeEntityData`; values read off the EBX with `examples/ebx_dump`.
#[test]
fn level_trees_carry_their_vegetation_data() {
    let archive = require_data!();
    let scene = rts_proto::level::load_level(archive, "levels/mp/pvp/dm_monsoon_3v3_mo/dm_monsoon_3v3_mo").unwrap();
    let trees: Vec<_> = scene.placements.iter().filter(|p| p.tree.is_some()).collect();
    let count = |name: &str| trees.iter().filter(|p| p.blueprint.as_deref().is_some_and(|b| b.ends_with(name))).count();
    assert_eq!((trees.len(), count("palm_01"), count("palm_02"), count("palm_03"), count("palm_04")), (60, 38, 2, 2, 18));
    assert!(trees.iter().all(|p| p.mesh.ends_with("_mesh") && p.mesh.contains("afri_cf_tree_palm_")));
    let palm = trees.iter().find(|p| p.blueprint.as_deref().is_some_and(|b| b.ends_with("palm_01"))).unwrap().tree.as_ref().unwrap();
    assert_eq!(palm.parents.len(), 13);
    assert_eq!((palm.stem_hitpoints, palm.branch_hitpoints), (100.0, 100.0));
    assert_eq!((palm.stem_stiffness, palm.stem_stiffness_spread, palm.stem_stiffness_inherit, palm.branch_stiffness), (3.0, 0.5, 1.0, 2.0));
    assert_eq!((palm.wind_stem, palm.wind_branch, palm.wind_micro), (2.0, 5.0, 0.0));
    assert_eq!((palm.use_impact_threshold, palm.impact_threshold, palm.collision_impact_multiplier), (false, 50.0, 1.0));
    assert_eq!(palm.fall_direction, (0.0, 360.0));
    assert_eq!(palm.parts_time_to_live_ms, 10000.0);
    assert!(palm.client_side_only);
    assert_eq!((&palm.tree_fall_effect, &palm.ground_impact_effect, &palm.stem_rip_effect), (&None, &None, &None));
    // The networked variant on SmallTown is softer and bends less.
    let town = rts_proto::level::load_level(archive, "levels/mp/pvp/dm_smalltown_1v1_cr/dm_smalltown_1v1_cr").unwrap();
    let skn = town.placements.iter().find(|p| p.blueprint.as_deref().is_some_and(|b| b.ends_with("palm_01_skn"))).unwrap().tree.as_ref().unwrap();
    assert_eq!((skn.branch_hitpoints, skn.stem_stiffness, skn.wind_stem, skn.wind_branch), (50.0, 1.0, 0.8, 2.0));
    assert!(!skn.client_side_only);
    // KapuKai's trees (marulas) are static model group members, not vegetation trees.
    let kapukai = rts_proto::level::load_level(archive, "levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks").unwrap();
    assert!(kapukai.placements.iter().all(|p| p.tree.is_none()));
    assert!(kapukai.placements.iter().any(|p| p.mesh.contains("afri_cf_tree_marula_01") && p.blueprint.is_none()));
}

#[test]
fn simulation_objects_are_the_ones_the_simulation_less_game_leaves_out() {
    // The original's frame at KapuKai's centre with no simulation running (tools/pixelmatch)
    // shows the jersey barriers and rubbish there but no shanty, boarded walls, chain-link fence
    // posts or tarp fence.
    let archive = require_data!();
    let scene = rts_proto::level::load_level(archive, "levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks").unwrap();
    use bevy::math::Vec3Swizzles;
    let at = |x: f32, z: f32, name: &str| {
        let p = game(x, 0.0, z);
        let found = scene.placements.iter().find(|pl| pl.mesh.contains(name) && pl.transform.translation.xz().distance(p.xz()) < 1.0);
        found.unwrap_or_else(|| panic!("no {name} at ({x}, {z})")).simulated
    };
    assert!(at(-60.87, -33.27, "afri_cb_shanty_11_op"));
    assert!(at(-4.9, -16.8, "glob_cp_wall_boarded_01"));
    assert!(at(-14.8, -13.1, "glob_cp_wall_boarded_02"));
    assert!(at(-30.4, -29.5, "glob_cp_fencechain_01"));
    assert!(at(-23.1, -38.8, "glob_cp_fencetarp_06"));
    assert!(!at(-28.9, -29.7, "glob_cpc_barrierjersey_02"));
    assert!(!at(-22.7, -37.4, "glob_cpc_barrierjersey_01"));
    assert!(!at(-4.8, -13.6, "glob_cp_trash_02"));
}

#[test]
fn terrain_decals_decode_as_the_game_draws_them() {
    // Counts from a separate Python reader of the resource; the vertex is one the game's decal draw
    // reads (RenderDoc's vertex input of the first `TR_Sand_Red_01` draw at KapuKai's centre).
    let archive = require_data!();
    let kapukai =
        rts_proto::decals::load(archive, "levels/mp/pvp/dm_kapukai_1v1_jks/jks_1v1_kapukai_terrain01/jks_1v1_kapukai_terrain01.streamingtree")
            .unwrap();
    assert_eq!(kapukai.records.len(), 232);
    assert_eq!(kapukai.indices.len(), 1_921_419);
    assert_eq!(kapukai.vertices.len(), 11_134_676 / 28);
    let count = |s: &str| kapukai.records.iter().filter(|r| r.shader == s).count();
    assert_eq!((count("tr_sand_red_02"), count("tr_sand_red_01"), count("tr_sand_red_06"), count("tr_sand_red_05")), (75, 63, 48, 46));
    let near = |v: &rts_proto::decals::DecalVertex| {
        (v.position[0] + 115.736_885).abs() < 1e-4 && (v.position[1] - 20.000_305).abs() < 1e-4 && v.position[2] == -34.0
    };
    let v = kapukai.vertices.iter().find(|v| near(v)).expect("the captured vertex");
    assert!((v.uv[0] - 0.544_033_5).abs() < 1e-6 && (v.uv[1] - 0.584_812).abs() < 1e-6, "{:?}", v.uv);
    assert!((v.fade[0] - 0.211_914).abs() < 1e-4, "{:?}", v.fade);
    // Monsoon mixes 28- and 44-byte vertices; the game draws its record 300 (`TR_Sand_Red_03`)
    // with 432 indices and record 358 (`TR_Sand_Red_03_A`) with 351.
    let monsoon =
        rts_proto::decals::load(archive, "levels/mp/pvp/dm_monsoon_3v3_mo/mo_mp_3v3_01_terrain/mo_mp_3v3_01_terrain.streamingtree").unwrap();
    assert_eq!(monsoon.records.len(), 507);
    assert_eq!(monsoon.indices.len(), 2_568_720 / 4);
    assert_eq!((monsoon.records[300].shader.as_str(), monsoon.records[300].index_count), ("tr_sand_red_03", 432));
    assert_eq!((monsoon.records[358].shader.as_str(), monsoon.records[358].index_count), ("tr_sand_red_03_a", 351));
}

#[test]
fn vehicle_effects_follow_movement_and_health() {
    use rts_proto::unit_effects::{self, When};
    let archive = require_data!();
    let names = rts_proto::blueprint::NameIndex::build(archive, &["_rts/"]).unwrap();
    let fx = unit_effects::load(archive, &names, "_rts/art/_asia/au_mediumcannontank/au_mediumcannontank").unwrap();
    // Two dust emitters under the movement component at game (±1.927, 0.118, -1.088), started on
    // move start and stopped on move stop.
    let dust: Vec<_> = fx.attached.iter().filter(|a| a.effect.ends_with("/fx_medwheeleddriving")).collect();
    assert_eq!(dust.len(), 2);
    for a in &dust {
        assert_eq!(a.when, When::Moving);
        assert_eq!(a.bone, None);
        let t = a.offset.translation;
        assert!((t.x.abs() - 1.927).abs() < 0.01 && (t.y - 0.118).abs() < 0.01 && (t.z - 1.088).abs() < 0.01, "{t}");
    }
    // Health states at 75% (smoke) and 40% (fire).
    let damage: Vec<_> = fx.damage.iter().map(|d| (d.effect.rsplit('/').next().unwrap(), d.range)).collect();
    assert_eq!(damage, [("fx_vehicle_damage_b_s", (0.4, 0.75)), ("fx_vehicle_damage_c_l", (0.0, 0.4))]);
}

#[test]
fn helicopter_harvester_raises_its_wash_from_the_crate_while_moving() {
    use rts_proto::audio::patch::name_hash;
    use rts_proto::unit_effects::{self, When};
    let archive = require_data!();
    let names = rts_proto::blueprint::NameIndex::build(archive, &["_rts/"]).unwrap();
    let fx = unit_effects::load(archive, &names, "_rts/art/_eur/eu_harvester/eu_harvester").unwrap();
    let wash: Vec<_> = fx.attached.iter().filter(|a| a.effect.ends_with("/fx_helo_movement")).collect();
    assert_eq!(wash.len(), 1);
    assert_eq!(wash[0].when, When::Moving);
    assert_eq!(wash[0].bone, Some(name_hash("FX_BigCrate")));
}

#[test]
fn harvester_clips_show_and_hide_the_crate() {
    use rts_proto::anim::{AntLibrary, ClipTag};
    let archive = require_data!();
    let ant = AntLibrary::load(archive).unwrap();
    let tag = |at: f32, value: bool| ClipTag { signal: "Harvester_Crate_InVisible_SIG".into(), at, value };
    // `SEQ_TRACKP0.EU_Harvester_*` sequences are 240 ticks long; `CrateUpTag` clears the signal at
    // tick 119 of the pick-up, `CrateDown` sets it at tick 120 of the drop-off.
    assert_eq!(ant.clip_tags("EU_Harvester_PicA"), [tag(119.0 / 240.0, false)]);
    assert_eq!(ant.clip_tags("EU_Harvester_DrpA"), [tag(0.5, true)]);
    assert!(ant.clip_tags("EU_Harvester_Hvr1").is_empty());
}

/// The move marker's clip: keys at frames 0 and 11..=19 (15 a second), each arrow turned out
/// about its bone at frame 11 (`Arrow1` and `Arrow4` 135°, the others 130°) and back by 19;
/// `SEQ_CursorMoveAnim` plays it at `Scale` 0.7261538 (its 38 ticks over 52). Read off the ANT
/// package with `examples/anim_report`.
#[test]
fn the_move_marker_clip_turns_its_arrows_out_and_back() {
    use rts_proto::anim::{AntLibrary, Track};
    let archive = require_data!();
    let ant = AntLibrary::load(archive).unwrap();
    let clip = ant.decode("CursorMoveAnim").unwrap();
    assert!((clip.duration - 19.0 / 15.0).abs() < 1e-4);
    assert_eq!(clip.times.len(), 10);
    assert!((clip.times[1] - 11.0 / 15.0).abs() < 1e-4);
    for (arrow, turn) in [("Arrow1", 135.0), ("Arrow2", 130.0), ("Arrow3", 130.0), ("Arrow4", 135.0)] {
        let Some((_, Track::Rotation(keys))) = clip.tracks.iter().find(|(b, t)| b == arrow && matches!(t, Track::Rotation(_))) else {
            panic!("no {arrow} rotation")
        };
        assert!((keys[1].angle_between(keys[0]).to_degrees() - turn).abs() < 1.0, "{arrow}: {:?}", keys[1]);
        assert!(keys[9].angle_between(keys[0]).to_degrees() < 1.0);
    }
    assert_eq!(ant.sequence_scale("CursorMoveAnim"), Some(0.7261538));
    assert_eq!(ant.sequence_scale("EU_Harvester_DrpA"), Some(1.0));
}

/// What drives through trees: `RtsMovementComponentData.CrusherType` is the only per-unit say
/// the data has (collision bodies are all keyframed; masses are 0 or 50000 regardless of size).
#[test]
fn crusher_types_split_heavy_vehicles_from_light_ones_and_infantry() {
    let archive = require_data!();
    let catalog = rts_proto::blueprint::UnitCatalog::load(archive).unwrap();
    let crusher = |id: &str| catalog.unit(id).and_then(|d| d.movement.as_ref()).map(|m| m.crusher.clone()).unwrap_or_else(|| panic!("{id}"));
    assert_eq!(crusher("_rts/art/_eur/eu_mediumcannontank/eu_mediumcannontank"), "HeavyCrusher");
    assert_eq!(crusher("_rts/art/_eur/eu_constructionunit/eu_constructionunit"), "HeavyCrusher");
    assert_eq!(crusher("_rts/art/_gla/gu_lightreconvehicle/gu_lightreconvehicle"), "LightCrusher");
    assert_eq!(crusher("_rts/art/_eur/eu_apc/eu_apc"), "NoCrushing");
    assert_eq!(crusher("_rts/art/_eur/eu_riflesoldier/eu_riflesoldier01"), "NoCrushing");
}

#[test]
fn structure_effects_follow_construction_and_production() {
    use rts_proto::audio::patch::name_hash;
    use rts_proto::unit_effects::{self, When};
    let archive = require_data!();
    let names = rts_proto::blueprint::NameIndex::build(archive, &["_rts/"]).unwrap();
    let fx = unit_effects::load(archive, &names, "_rts/art/_eur/es_commandcenter/es_commandcenter").unwrap();
    let find = |suffix: &str| fx.attached.iter().find(|a| a.effect.ends_with(suffix)).unwrap();
    // The construction sequence (length 1000) switches this track on at 2 and off at 900.
    assert_eq!(find("/fx_es_commandcenter_buildup_dust_concrete").when, When::Building(vec![(0.0, false), (0.002, true), (0.9, false)]));
    // Production starts the sequence that runs the steam vents, each on its fan bone.
    let steam = find("/fx_commonsteam");
    assert_eq!(steam.when, When::Producing);
    assert_eq!(steam.bone, Some(name_hash("FX_CommandCenter_Steam_fan_01")));
}

/// Veterancy, upgrade wiring and the tunnel/deploy/prop components, checked against the raw
/// instances printed by `examples/ebx_dump`.
#[test]
fn catalog_reads_progression_data() {
    use rts_proto::blueprint::{Effect, Evaluation, UnitCatalog};
    let archive = require_data!();
    let catalog = UnitCatalog::load(archive).unwrap();

    let tank = catalog.unit("_rts/art/_eur/eu_mediumcannontank/eu_mediumcannontank").unwrap();
    let levels: Vec<(i64, &[Effect])> = tank.veterancy.iter().map(|l| (l.experience, &l.effects[..])).collect();
    assert_eq!(
        levels,
        [
            (3, &[Effect::MaxHealth(90.0)][..]),
            (6, &[Effect::RegenWhenIdle(5.0)][..]),
            (10, &[Effect::RateOfFire { weapon: String::new(), change: -0.22, mode: Evaluation::Additive }][..]),
        ]
    );

    let overlord = catalog.unit("_rts/art/_asia/au_heavycannontank/au_heavycannontank").unwrap();
    assert!(!overlord.weapons.iter().find(|w| w.name == "Gat").unwrap().enabled, "the gatling waits for its upgrade");
    let gat = overlord.unit_upgrades.iter().find(|u| u.upgrade.ends_with("apa_overlordgat")).unwrap();
    assert_eq!(
        (&gat.parts_add[..], &gat.parts_remove[..], &gat.enable_weapons[..]),
        (&["Upgrade03".to_owned()][..], &["Upgrade01".to_owned(), "Upgrade02".to_owned()][..], &["Gat".to_owned()][..])
    );

    let factory = catalog.unit("_rts/art/_gla/gs_warfactory/gs_warfactory").unwrap();
    let toxin = factory.unit_upgrades.iter().find(|u| u.upgrade.ends_with("gla_toxinfactory2_upgrade")).unwrap();
    assert!(toxin.structure_stage);
    assert_eq!(toxin.attachments.iter().map(|(a, _)| a.as_str()).collect::<Vec<_>>(), ["_rts/art/_gla/gs_warfactory/gs_warfactory_upgradeb1"]);

    let entrance = catalog.unit("_rts/art/_gla/gs_tunnelnetwork/gs_tunnelnetwork_entrance").unwrap();
    let tunnel = entrance.tunnel.as_ref().unwrap();
    assert_eq!((tunnel.rally_distance, tunnel.garrison_point_error), (10.0, 2.0));

    let caster = catalog.unit("_rts/art/_asia/au_lightcasteraircraft/au_lightcasteraircraft").unwrap();
    let deploy = caster.forward_deploy.as_ref().unwrap();
    assert_eq!((deploy.mana_cost, deploy.deploy_time, deploy.units.len(), deploy.enabled), (40.0, 5.0, 6, false));
    assert_eq!(caster.mana.as_ref().map(|m| (m.max, m.regen)), Some((100.0, 2.0)));

    let wall = catalog.unit("_rts/art/_gla/gla_baseprops/gp_basewall/gp_basewall_01").unwrap();
    assert_eq!(wall.destructible.as_ref().and_then(|d| d.crushable.as_deref()), Some("HeavyCrushable"));
    let cc = catalog.unit("_rts/art/_gla/gs_commandcenter/gs_commandcenter").unwrap();
    assert_eq!(cc.power_exclusion_range, Some(75.0));
    assert!(catalog.unit("_rts/art/_gla/gs_oilderrick/gs_oilderrick").unwrap().built_on_existing);
}

/// Model-space transforms of every bone at a clip's first keys (bind pose where it has no track).
fn first_key_pose(skeleton: &rts_proto::anim::Skeleton, tracks: &[(String, rts_proto::anim::Track)]) -> Vec<bevy::math::Mat4> {
    use rts_proto::anim::Track;
    let mut model: Vec<bevy::math::Mat4> = Vec::new();
    for (i, name) in skeleton.names.iter().enumerate() {
        let mut local = skeleton.local[i];
        for (_, track) in tracks.iter().filter(|(j, _)| j.eq_ignore_ascii_case(name)) {
            match track {
                Track::Rotation(v) => local.rotation = v[0],
                Track::Translation(v) => local.translation = v[0],
                Track::Scale(_) => {}
            }
        }
        let m = local.to_matrix();
        model.push(skeleton.parents[i].map_or(m, |p| model[p] * m));
    }
    model
}

/// Degrees between a horizontal direction and Bevy's forward (−Z).
fn off_forward(v: bevy::math::Vec3) -> f32 {
    f32::atan2(-v.x, -v.z).to_degrees().abs()
}

#[test]
fn clips_start_with_the_body_in_its_bind_pose() {
    use rts_proto::anim::{AntLibrary, Skeleton, Track};
    let archive = require_data!();
    let library = AntLibrary::load(archive).unwrap();
    let chassis_first = |tracks: &[(String, Track)]| {
        tracks.iter().find_map(|(j, t)| match t {
            Track::Rotation(v) if j == "Chassis" => Some(v[0]),
            _ => None,
        })
    };
    // The cannon tank's clips key its chassis a quarter turn from the bind pose (cancelled by the
    // `AITrajectory` key in its move clip); the recon vehicle's keep it in the bind pose under a
    // root turn it doesn't cancel.
    for (rig, clip, raw_off) in [
        ("_rts/art/_eur/eu_mediumcannontank/eu_mediumcannontank", "EU_MediumCannonTank_MovA", 90.0),
        ("_rts/art/_eur/eu_mediumcannontank/eu_mediumcannontank", "EU_MediumCannonTank_AtnA", 90.0),
        ("_rts/art/_asia/au_lightreconvehicle/au_lightreconvehicle", "AU_LightReconVehicle_AtnA", 0.0),
        ("_rts/art/_asia/au_lightreconvehicle/au_lightreconvehicle", "AU_LightReconVehicle_MovA", 0.0),
    ] {
        let skeleton = Skeleton::load(archive, &format!("{rig}_skl")).unwrap();
        let bind = skeleton.local[skeleton.bone("Chassis").unwrap()].rotation;
        let data = library.decode(clip).unwrap();
        let raw = chassis_first(&data.tracks).unwrap();
        let corrected = chassis_first(&data.facing_corrected(&skeleton)).unwrap();
        assert!((raw.angle_between(bind).to_degrees() - raw_off).abs() < 6.0, "{clip}: raw first key {raw} vs bind {bind}");
        assert!(corrected.angle_between(bind).to_degrees() < 6.0, "{clip}: first key {corrected} vs bind {bind}");
    }
}

#[test]
fn posed_models_face_minus_z() {
    use bevy::math::Vec3;
    use rts_proto::anim::{AntLibrary, Skeleton};
    let archive = require_data!();
    let library = AntLibrary::load(archive).unwrap();
    let skeleton = |rig: &str| Skeleton::load(archive, &format!("{rig}_skl")).unwrap();
    let at = |sk: &Skeleton, pose: &[bevy::math::Mat4], bone: &str| pose[sk.bone(bone).unwrap()].w_axis.truncate();

    // The bind pose: the trajectory's end marker sits ahead of the unit.
    let tank = skeleton("_rts/art/_eur/eu_mediumcannontank/eu_mediumcannontank");
    let rifleman = skeleton("_rts/art/_eur/eu_riflesoldier/eu_riflesoldier");
    for sk in [&tank, &rifleman] {
        let end = sk.model[sk.bone("TrajectoryEnd").unwrap()].w_axis.truncate();
        assert!(end.z < 0.0 && off_forward(end) < 1.0, "{end}");
    }

    // A tank's chassis turns the model's forward onto −Z.
    for clip in ["EU_MediumCannonTank_AtnA", "EU_MediumCannonTank_MovA"] {
        let pose = first_key_pose(&tank, &library.decode(clip).unwrap().facing_corrected(&tank));
        let b = tank.bone("Chassis").unwrap();
        let forward = (pose[b] * tank.model[b].inverse()).transform_vector3(Vec3::NEG_Z);
        assert!(off_forward(forward) < 1.0, "{clip}: {forward}");
    }

    // Soldiers aim, stand guard and run with the rifle (magazine to muzzle) pointing ahead.
    let worker = skeleton("_rts/art/_gla/gu_constructionunit/gu_constructionunit");
    for (sk, clip) in [
        (&rifleman, "EU_RifleSoldier_AtnA"),
        (&rifleman, "EU_RifleSoldier_AtkA"),
        (&rifleman, "EU_RifleSoldier_GarA"),
        (&worker, "GU_ConstructionUnit_Cart_RunFwdA"),
    ] {
        let pose = first_key_pose(sk, &library.decode(clip).unwrap().facing_corrected(sk));
        let aim = at(sk, &pose, "Wep_VFXAttachment") - at(sk, &pose, "Wep_Mag");
        assert!(off_forward(aim) < 10.0, "{clip}: aims along {aim}");
    }
    // The worker runs with its toes ahead.
    let pose = first_key_pose(&worker, &library.decode("GU_ConstructionUnit_MovA").unwrap().facing_corrected(&worker));
    let feet = (at(&worker, &pose, "LeftToe") - at(&worker, &pose, "LeftFoot")) + (at(&worker, &pose, "RightToe") - at(&worker, &pose, "RightFoot"));
    assert!(off_forward(feet) < 30.0, "{feet}");
}

/// Infantry find their clips as the game does: the blueprint names an `ActorAsset`, whose config
/// puts a proxy bank behind the shared infantry state flow's proxies. Ids read off the blueprints
/// with `examples/ebx_dump`; clips off the banks' `AssetRefPairAsset`s and the locomotion's
/// `StreetMoveGroupItemControllerAsset`s.
#[test]
fn infantry_play_the_clips_their_actors_proxy_banks_give_them() {
    use rts_proto::anim::{ActorClip, AntLibrary, ClipRole};
    let archive = require_data!();
    let catalog =
        rts_proto::blueprint::UnitCatalog::load_blueprints(archive, &["_rts/art/_eur/eu_riflesoldier/eu_riflesoldier01".to_owned()]).unwrap();
    let binding = catalog.values().next().unwrap().anim.unwrap();
    assert_eq!((binding.actor, binding.root), (525673, 535114));

    const INFANTRY_FLOW: u32 = 535114;
    let library = AntLibrary::load(archive).unwrap();
    let named = |clips: &[ActorClip], role| {
        let mut names: Vec<String> = clips.iter().filter(|c| c.role == role).map(|c| c.name.clone()).collect();
        names.sort();
        names
    };
    let clip = |clips: &[ActorClip], name: &str| clips.iter().find(|c| c.name == name).cloned().unwrap_or_else(|| panic!("{name} missing"));

    // EU rifleman: its own idles and attack, the riflemen's shared runs and deaths.
    let rifle = library.actor_clips(binding.actor, binding.root).unwrap();
    assert_eq!(named(&rifle, ClipRole::Move), ["RifleShared_RunFwd", "RifleShared_RunFwdB", "RifleShared_RunFwdC"]);
    // The forward stride's `ItemSpeed`.
    assert_eq!(clip(&rifle, "RifleShared_RunFwd").rate, 0.9653725);
    assert_eq!(clip(&rifle, "RifleShared_RunFwd45").role, ClipRole::Other);
    assert_eq!(clip(&rifle, "RifleShared_RunOnSpot").role, ClipRole::Other);
    assert_eq!(named(&rifle, ClipRole::Attack), ["EU_RifleSoldier_AtkA"]);
    let deaths = ["A", "B", "C", "E", "F", "G", "L", "P", "Q", "R", "T"].map(|v| format!("RifleShared_Die{v}"));
    assert_eq!(named(&rifle, ClipRole::Death), deaths);
    let idles = ["AtnA", "AtnB", "AtnC", "BrdA", "BrdB", "BrdC", "BrdD", "BrdE", "BrdF"].map(|v| format!("EU_RifleSoldier_{v}"));
    assert_eq!(named(&rifle, ClipRole::Idle), idles);
    // The flow plays the hit reaction and the garrison pose itself.
    assert_eq!(clip(&rifle, "RifleShared_HitA").state.as_deref(), Some("Hit Reaction"));
    assert_eq!(named(&rifle, ClipRole::Hit), ["RifleShared_HitA"]);
    assert_eq!(clip(&rifle, "EU_RifleSoldier_GarA").state.as_deref(), Some("Garrison"));
    assert_eq!(clip(&rifle, "EU_RifleSoldier_TrnchAtkA").state.as_deref(), Some("Infantry_Entrenched_Attack_PC"));

    // APA elite flame soldier (no clips under its own name): the elite soldiers' shared set.
    let flame = library.actor_clips(538278, INFANTRY_FLOW).unwrap();
    assert_eq!(named(&flame, ClipRole::Move), ["EliteShared_RunFwdA", "EliteShared_RunFwdB"]);
    assert_eq!(named(&flame, ClipRole::Death).len(), 11);
    assert!(named(&flame, ClipRole::Death).iter().all(|n| n.starts_with("EliteShared_Die")));
    assert!(named(&flame, ClipRole::Idle).contains(&"AU_EliteFlame_AtnA".to_owned()));

    // GLA rebel: its own two runs among the riflemen's.
    let rebel = library.actor_clips(539179, INFANTRY_FLOW).unwrap();
    let runs = ["GU_RebelSoldier_RunFwd1", "GU_RebelSoldier_RunFwd2", "RifleShared_RunFwd", "RifleShared_RunFwdB", "RifleShared_RunFwdC"];
    assert_eq!(named(&rebel, ClipRole::Move), runs);
}

#[test]
fn impacts_come_from_the_material_grid() {
    use rts_proto::materials::MaterialGrid;
    let archive = require_data!();
    let names = rts_proto::blueprint::NameIndex::build(archive, &["_rts/"]).unwrap();
    let grid = MaterialGrid::load(archive, &names, "levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks").unwrap();
    let units = rts_proto::blueprint::UnitCatalog::load_blueprints(
        archive,
        &[
            "_rts/art/_eur/eu_mediumcannontank/eu_mediumcannontank".to_owned(),
            "_rts/art/_eur/eu_riflesoldier/eu_riflesoldier01".to_owned(),
            "_rts/art/_eur/eu_harvester/eu_harvester".to_owned(),
        ],
    )
    .unwrap();
    let tank = &units["_rts/art/_eur/eu_mediumcannontank/eu_mediumcannontank"];
    let rifleman = &units["_rts/art/_eur/eu_riflesoldier/eu_riflesoldier01"];
    let mut resolver = rts_proto::weapon_visuals::Resolver::new(archive, &names);
    let weapons = resolver.unit("_rts/art/_eur/eu_mediumcannontank/eu_mediumcannontank").unwrap();
    let shell = weapons.values().find_map(|w| w.projectile()).unwrap();
    // The tank's shell (physics material 17) against its own armour (35) and a rifleman (meat).
    assert_eq!((shell.material, tank.material), (Some(17), Some(35)));
    let impact = |surface| grid.impact(shell.material, surface).map(|e| e.rsplit('/').next().unwrap().to_owned());
    assert_eq!(impact(tank.material).as_deref(), Some("fx_cannonhit_thickmetal"));
    assert_eq!(impact(rifleman.material).as_deref(), Some("fx_cannonhit_meat"));
    // The supply center is concrete; its material is only in its physics resource.
    let (_, res) = archive.read_res("_rts/art/_eur/es_supplycenter/es_supplycenter_physics_0_win32").unwrap();
    let flags = rts_proto::materials::physics_resource_pair(&res).unwrap();
    let concrete = rts_proto::materials::PhysicsMaterials::shared(archive).of_flags(archive, flags);
    assert_eq!(impact(concrete).as_deref(), Some("fx_cannonhit_concrete"));
    // The ground is the default material: a shell leaves a decal there, no effect.
    assert_eq!(impact(None), None);
    // The tank's treads raise nothing from the default material; the harvester's downwash does.
    assert_eq!(tank.bone_materials.len(), 1);
    assert!(grid.relation(tank.bone_materials[0].material, None).and_then(|r| r.track.as_ref()).is_none());
    let harvester = &units["_rts/art/_eur/eu_harvester/eu_harvester"].bone_materials[0];
    assert_eq!(harvester.bones, ["Trajectory"]);
    let downwash = grid.relation(harvester.material, None).and_then(|r| r.track.as_deref());
    assert_eq!(downwash.map(|e| e.rsplit('/').next().unwrap()), Some("fx_helo_movement"));
}

#[test]
fn deaths_play_their_final_health_states_effects_unscaled() {
    use bevy::math::Vec3;
    let archive = require_data!();
    let units = rts_proto::blueprint::UnitCatalog::load_blueprints(
        archive,
        &[
            "_rts/art/_eur/eu_mediumcannontank/eu_mediumcannontank".to_owned(),
            "_rts/art/_eur/es_supplycenter/es_supplycenter".to_owned(),
            "_rts/art/_eur/eu_harvester/eu_harvester".to_owned(),
        ],
    )
    .unwrap();
    let deaths = |id: &str| -> Vec<(String, Vec3)> {
        units[id].death_effects.iter().map(|d| (d.effect.rsplit('/').next().unwrap().to_owned(), d.offset)).collect()
    };
    // A vehicle: the explosion of its `Health` 0 state.
    assert_eq!(deaths("_rts/art/_eur/eu_mediumcannontank/eu_mediumcannontank"), [("fx_vehicle_explosion_c".to_owned(), Vec3::ZERO)]);
    assert_eq!(deaths("_rts/art/_eur/eu_harvester/eu_harvester"), [("fx_vehicle_airexplosion_m".to_owned(), Vec3::ZERO)]);
    // A structure: its own death explosion, on the breakable part that goes at full damage, 4 m up.
    let supply = deaths("_rts/art/_eur/es_supplycenter/es_supplycenter");
    assert_eq!(supply.len(), 1);
    assert_eq!(supply[0].0, "fx_es_supplycenter_deathexplosion");
    assert!((supply[0].1 - game(-0.463_059_66, 4.033_955, -0.279_224_4)).length() < 1e-4);
}

#[test]
fn the_harvester_drop_clip_follows_the_deposit_phase() {
    use rts_proto::anim::{AntLibrary, gd};
    let archive = require_data!();
    let units = rts_proto::blueprint::UnitCatalog::load_blueprints(archive, &["_rts/art/_eur/eu_harvester/eu_harvester".to_owned()]).unwrap();
    let spec = units["_rts/art/_eur/eu_harvester/eu_harvester"].harvester.clone().unwrap();
    // DepositEngageTime 1 s, 190 at DepositRPS 190, DepositDisengageTime 1 s: 3 s on the dock.
    assert_eq!(spec.deposit_engage + spec.capacity as f32 / spec.deposit_rate + spec.deposit_disengage, 3.0);
    // The blueprint plays the drop-off through `RtsPlayAnimationData` on `DropOffCrate_PhC`, a
    // phase controller: the 8 s `EU_Harvester_DrpA` is scrubbed by the deposit's phase, not
    // played at its own speed (the pick-up is a state of the ANT state machine that runs its clip
    // to the end).
    let blueprint = rts_proto::ebx::Ebx::parse(&archive.read_ebx("_rts/art/_eur/eu_harvester/eu_harvester").unwrap()).unwrap();
    let play = blueprint.instances_of("RtsPlayAnimationData").next().unwrap();
    let controller = play.value.field("Controller").and_then(|c| c.field("AssetId")).and_then(|i| i.as_i64()).unwrap() as u32;
    let ant = AntLibrary::load(archive).unwrap();
    let (_, data) = archive.read_res(rts_proto::anim::MASTER_PACKAGE).unwrap();
    let package = gd::Package::parse(data).unwrap();
    let found = (0..package.object_count()).filter(|&i| package.type_name(i) == Some("PhaseControllerAsset")).find_map(|i| {
        let o = package.object(i).ok()?;
        matches!(o.field("__guid"), Some(gd::Value::Id(id)) if *id == controller).then(|| o.field("__name").cloned())?
    });
    assert!(matches!(found, Some(gd::Value::String(name)) if name == "DropOffCrate_PhC"));
    assert_eq!(ant.decode("EU_Harvester_DrpA").unwrap().duration, 8.0);
}
