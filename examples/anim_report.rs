//! Decodes every ANT clip and reports coverage and decoder sanity checks (no window).
//! `cargo run --example anim_report [unit-art-path ...]` with `CNC_DATA` set.

use rts_proto::anim::{self, AntLibrary, Skeleton, Track, gd};
use rts_proto::fb;

fn main() -> anyhow::Result<()> {
    let dir = std::env::var_os("CNC_DATA").expect("set CNC_DATA to the game's Data directory");
    let archive = fb::Archive::open(std::path::PathBuf::from(dir))?;
    let t = std::time::Instant::now();
    let (_, data) = archive.read_res(anim::MASTER_PACKAGE)?;
    let package = gd::Package::parse(data)?;
    println!("package: {} objects ({:?})", package.object_count(), t.elapsed());

    // Raw codec output: quaternion norms before normalisation, and continuity across 8-key blocks.
    let mut vbr = (0, 0, 0usize);
    let (mut norm_err, mut norm_n) = (0f64, 0usize);
    let (mut within, mut across, mut wn, mut an) = (0f64, 0f64, 0usize, 0usize);
    for i in 0..package.object_count() {
        match package.type_name(i) {
            Some("VbrAnimationAsset") => {
                vbr.0 += 1;
                let a: anim::VbrAnimation = gd::from_value(&package.object(i)?)?;
                match anim::decode_vbr(&a) {
                    Ok(keys) => {
                        vbr.1 += 1;
                        for track in &keys.rotations {
                            for (k, q) in track.iter().enumerate() {
                                let n = (q.iter().map(|x| x * x).sum::<f32>()).sqrt();
                                norm_err += (n - 1.0).abs() as f64;
                                norm_n += 1;
                                if k > 0 {
                                    let p = &track[k - 1];
                                    let d = (0..4).map(|l| (q[l] / n - p[l]).abs()).fold(0f32, f32::max) as f64;
                                    if k % 8 == 0 {
                                        across += d;
                                        an += 1;
                                    } else {
                                        within += d;
                                        wn += 1;
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => {
                        vbr.2 += 1;
                        if vbr.2 <= 5 {
                            println!("  decode error: {e:#}");
                        }
                    }
                }
            }
            _ => continue,
        }
    }
    println!(
        "VBR clips: {} decoded of {} ({} failed); mean |quat norm - 1| {:.5}; mean max key step within blocks {:.4}, across blocks {:.4}",
        vbr.1,
        vbr.0,
        vbr.2,
        norm_err / norm_n.max(1) as f64,
        within / wn.max(1) as f64,
        across / an.max(1) as f64
    );

    let library = AntLibrary::from_package(package)?;
    let names: Vec<String> = library.clip_names().map(str::to_owned).collect();
    let (mut ok, mut joints) = (0, 0usize);
    let mut roles = std::collections::HashMap::new();
    for name in &names {
        if let Ok(c) = library.decode(name) {
            ok += 1;
            joints += c.tracks.len();
            *roles.entry(format!("{:?}", c.role)).or_insert(0) += 1;
        }
    }
    println!("clip controllers: {ok} decoded of {}; {joints} joint tracks; roles {roles:?}", names.len());
    // ANIM_GREP=<substring>: list every clip whose name contains it (case-insensitive).
    if let Ok(needle) = std::env::var("ANIM_GREP") {
        let needle = needle.to_ascii_lowercase();
        let mut hits: Vec<&String> = names.iter().filter(|n| n.to_ascii_lowercase().contains(&needle)).collect();
        hits.sort();
        for name in hits {
            println!("  {name}");
        }
        return Ok(());
    }

    let units: Vec<String> = std::env::args().skip(1).collect();
    let units = if units.is_empty() {
        vec![
            "_rts/art/_gla/gu_mediumcannontank/gu_mediumcannontank".to_owned(),
            "_rts/art/_eur/eu_riflesoldier/eu_riflesoldier".to_owned(),
            "_rts/art/_eur/es_warfactory/es_warfactory".to_owned(),
            "_rts/art/_eur/es_commandcenter/es_commandcenterbld".to_owned(),
        ]
    } else {
        units
    };
    // Blueprints among the arguments play their animation actor's clips on their master skeleton.
    let wanted: Vec<String> = units.iter().filter(|u| archive.ebx.contains_key(u.as_str())).cloned().collect();
    let blueprints = rts_proto::blueprint::UnitCatalog::load_blueprints(&archive, &wanted)?;
    for unit in &units {
        let def = blueprints.get(unit);
        let art = def.and_then(|d| d.art_path.as_deref()).unwrap_or(unit);
        // Clips are filed under the unit's own name, else its folder's (squad members).
        let folder = art.rsplit_once('/').map(|(dir, _)| format!("{dir}/{}", dir.rsplit('/').next().unwrap_or(dir)));
        let rig = [Some(art.to_owned()), folder].into_iter().flatten().find(|r| !library.clips_for_unit(r).is_empty()).unwrap_or(art.to_owned());
        let binding = def.and_then(|d| d.anim).map(|a| (a.actor, a.root));
        let clips = library.unit_clips(&rig, binding);
        // ANIM_SKELETON=<art path>: the skeleton to match against, for rigs that borrow another's.
        let master = def.and_then(|d| d.master_skeleton.as_deref()).map(|m| m.trim_end_matches("_mskl").to_owned());
        let skeleton_of = std::env::var("ANIM_SKELETON").ok().or(master).unwrap_or_else(|| unit.clone());
        let skeleton =
            anim::find_skeleton(&archive, &rig).or_else(|| anim::find_skeleton(&archive, &skeleton_of)).map(|s| Skeleton::load(&archive, &s));
        // ANIM_SUMMARY: one line per unit, its clips per role by name alone and with its actor, the
        // clip it moves with, and the least share of a clip's tracks its skeleton has joints for.
        if std::env::var_os("ANIM_SUMMARY").is_some() {
            use anim::ClipRole::*;
            let count = |clips: &[anim::ActorClip]| {
                [Idle, Move, Attack, Death, Hit].map(|r| clips.iter().filter(|c| c.role == r).count().to_string()).join("/")
            };
            let before = library.unit_clips(&rig, None);
            let sk = skeleton.as_ref().and_then(|s| s.as_ref().ok());
            let coverage = clips
                .iter()
                .filter(|c| c.role != Other)
                .filter_map(|c| library.decode(&c.name).ok())
                .map(|c| c.tracks.iter().filter(|(j, _)| sk.is_some_and(|s| s.bone(j).is_some())).count() as f32 / c.tracks.len().max(1) as f32)
                .fold(f32::NAN, f32::min);
            let mover = clips.iter().filter(|c| c.role == Move).map(|c| format!("{} x{:.2}", c.name, c.rate)).next().unwrap_or_default();
            let short = unit.rsplit('/').next().unwrap_or(unit);
            println!(
                "{short:<32} I/M/A/D/H before {:<12} after {:<12} move {mover:<36} on skeleton {:.0}%",
                count(&before),
                count(&clips),
                coverage * 100.0
            );
            continue;
        }
        println!("\n{unit}: {} clips (rig {rig}, binding {binding:?})", clips.len());
        // ANIM_BONES: every bone with its parent and bind position in model space (Bevy axes).
        if let (Some(Ok(sk)), Some(_)) = (&skeleton, std::env::var_os("ANIM_BONES")) {
            for (i, name) in sk.names.iter().enumerate() {
                let parent = sk.parents[i].map_or("-", |p| sk.names[p].as_str());
                let at = sk.model[i].w_axis.truncate();
                println!("  bone {name:<28} parent {parent:<24} at ({:6.2}, {:6.2}, {:6.2})", at.x, at.y, at.z);
            }
        }
        for clip in clips {
            let name = &clip.name;
            let c = match library.decode(name) {
                Ok(c) => c,
                Err(e) => {
                    println!("  {name}: {e:#}");
                    continue;
                }
            };
            // Bind-pose agreement of the first key, for rotations of joints the skeleton has.
            let (mut matched, mut angle, mut n) = (0, 0f32, 0);
            if let Some(Ok(sk)) = &skeleton {
                for (joint, track) in &c.tracks {
                    let Some(b) = sk.bone(joint) else { continue };
                    matched += 1;
                    if let Track::Rotation(v) = track {
                        let d = v[0].angle_between(sk.local[b].rotation).to_degrees();
                        // ANIM_JOINTS: list joints whose first key strays far from the bind pose.
                        let root = matches!(joint.to_ascii_lowercase().as_str(), "aitrajectory" | "trajectory" | "trajectoryend" | "reference");
                        if (d > 20.0 || root) && std::env::var_os("ANIM_JOINTS").is_some() {
                            println!("      {joint}: {d:.1}° first key {:?} bind {:?}", v[0], sk.local[b].rotation);
                        }
                        angle += d;
                        n += 1;
                    }
                }
            }
            println!(
                "  {name:<40} {:?} x{:.2} ({}) {:>5.2}s {:>3} keys {:>3} tracks, {matched} on skeleton, first-key vs bind {:>6.1}° avg{}",
                clip.role,
                clip.rate,
                clip.state.as_deref().unwrap_or("by name"),
                c.duration,
                c.times.len(),
                c.tracks.len(),
                if n > 0 { angle / n as f32 } else { f32::NAN },
                if c.additive { " (additive)" } else { "" }
            );
        }
    }
    Ok(())
}
