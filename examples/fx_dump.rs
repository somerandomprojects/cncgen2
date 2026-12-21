//! Prints the weapon-visual instances (fire effects, shots, projectiles, explosions) of blueprints.
//! `cargo run --example fx_dump -- <blueprint>...` (data path from `CNC_DATA`).

use rts_proto::ebx::Ebx;
use rts_proto::fb::Archive;

const CLASSES: &[&str] = &[
    "RtsWeaponComponentData",
    "RtsWeaponData",
    "RtsFireEffectData",
    "RtsShotConfigData",
    "RtsMissileEntityData",
    "ExplosionEntityData",
    "StraightMissileData",
];

fn main() -> anyhow::Result<()> {
    let data = std::env::var_os("CNC_DATA").expect("set CNC_DATA to the game's Data directory");
    let archive = Archive::open(&data)?;
    for name in std::env::args().skip(1) {
        let name = name.to_ascii_lowercase();
        if let Some(pattern) = name.strip_prefix("visuals:") {
            // Weapon visuals of every blueprint `<dir>/<dir>` under the pattern.
            let index = rts_proto::blueprint::NameIndex::build(&archive, &["_rts/", "systems/emitter/"])?;
            let mut resolver = rts_proto::weapon_visuals::Resolver::new(&archive, &index);
            let mut keys: Vec<String> = archive
                .ebx
                .keys()
                .filter(|k| {
                    k.contains(pattern) && {
                        let p: Vec<&str> = k.split('/').collect();
                        p.len() >= 2 && p[p.len() - 1] == p[p.len() - 2]
                    }
                })
                .cloned()
                .collect();
            keys.sort();
            for k in keys {
                let Ok(weapons) = resolver.unit(&k) else { continue };
                for (w, v) in weapons {
                    for b in &v.barrels {
                        let fire: Vec<_> = b.fire.iter().map(|f| f.effect.rsplit('/').next().unwrap_or_default().to_owned()).collect();
                        let shots: Vec<_> = b
                            .shots
                            .iter()
                            .map(|s| {
                                let p = s.projectile.clone().unwrap_or_default();
                                let short =
                                    |o: &Option<String>| o.as_deref().map_or("-".to_owned(), |n| n.rsplit('/').next().unwrap_or_default().to_owned());
                                format!(
                                    "spd {:.0} delay {:.2} rep {} every {:.2?} hit {}% mesh {} trail {} det {} g {:.1}",
                                    s.speed,
                                    s.delay,
                                    s.repeat,
                                    s.interval,
                                    s.hit_rate,
                                    short(&p.mesh),
                                    short(&p.trail),
                                    short(&p.detonation),
                                    p.gravity
                                )
                            })
                            .collect();
                        let m = b.mount;
                        let bone = m.bone.map_or(String::new(), |b| format!(" bone {b:#x}")) + if b.enabled { "" } else { " (off)" };
                        println!(
                            "{} | {w} | at ({:.2}, {:.2}, {:.2}){bone} | fire {fire:?} | {shots:?}",
                            k.rsplit('/').next().unwrap_or_default(),
                            m.position.x,
                            m.position.y,
                            m.position.z
                        );
                    }
                }
            }
            continue;
        }
        if let Some(prefix) = name.strip_prefix("classes:") {
            // Instance classes in effects under the prefix, and in the emitter documents they use.
            let index = rts_proto::blueprint::NameIndex::build(&archive, &["_rts/art/vfx/", "systems/emitter/"])?;
            let mut effect_classes = std::collections::BTreeMap::<String, u32>::new();
            let mut emitter_classes = std::collections::BTreeMap::<String, u32>::new();
            let mut seen = std::collections::HashSet::new();
            for k in archive.ebx.keys().filter(|k| k.starts_with(prefix)) {
                let Ok(ebx) = archive.read_ebx(k).and_then(|d| Ebx::parse(&d)) else { continue };
                if ebx.instances_of("EmitterEntityData").next().is_none() {
                    continue;
                }
                for inst in &ebx.instances {
                    *effect_classes.entry(inst.type_name.clone()).or_default() += 1;
                    let Some(rts_proto::ebx::Value::Import(i)) = inst.value.field("Emitter") else { continue };
                    let Some(doc) = ebx.imports.get(*i).and_then(|(f, _)| index.get(f)) else { continue };
                    if !seen.insert(doc.to_owned()) {
                        continue;
                    }
                    let Ok(doc) = archive.read_ebx(doc).and_then(|d| Ebx::parse(&d)) else { continue };
                    for c in doc.instances.iter().map(|i| i.type_name.clone()).collect::<std::collections::BTreeSet<_>>() {
                        *emitter_classes.entry(c).or_default() += 1;
                    }
                    // Template switches and disabled processors, as pseudo-classes.
                    for i in &doc.instances {
                        if i.type_name == "EmitterTemplateData" {
                            for f in [
                                "EmittableType",
                                "EmittableAlignment",
                                "FollowSpawnSource",
                                "LocalSpace",
                                "Emissive",
                                "RepeatParticleSpawning",
                                "KillParticlesWithEmitter",
                            ] {
                                let v = i.value.field(f).map(|v| compact(&doc, v, &index)).unwrap_or_default();
                                *emitter_classes.entry(format!("~{f}={v}")).or_default() += 1;
                            }
                        } else if i.value.field("Enable").and_then(|v| v.as_bool()) == Some(false) {
                            *emitter_classes.entry(format!("~disabled {}", i.type_name)).or_default() += 1;
                        }
                    }
                }
            }
            println!("effect-level classes:");
            let mut v: Vec<_> = effect_classes.into_iter().collect();
            v.sort_by_key(|x| std::cmp::Reverse(x.1));
            v.iter().for_each(|(c, n)| println!("  {n:6} {c}"));
            println!("emitter documents using each class ({} documents):", seen.len());
            let mut v: Vec<_> = emitter_classes.into_iter().collect();
            v.sort_by_key(|x| std::cmp::Reverse(x.1));
            v.iter().for_each(|(c, n)| println!("  {n:6} {c}"));
            continue;
        }
        if let Some(effect) = name.strip_prefix("effect:") {
            // An effect's emitter documents, compactly.
            let index = rts_proto::blueprint::NameIndex::build(&archive, &["_rts/art/vfx/", "systems/emitter/"])?;
            let effect = archive.ebx.keys().find(|k| k.ends_with(&format!("/{effect}")) || *k == effect).cloned().unwrap_or_default();
            let ebx = Ebx::parse(&archive.read_ebx(&effect)?)?;
            println!("== {effect}");
            for inst in ebx.instances_of("EmitterEntityData") {
                let Some(rts_proto::ebx::Value::Import(i)) = inst.value.field("Emitter") else { continue };
                let Some(doc) = ebx.imports.get(*i).and_then(|(f, _)| index.get(f)) else { continue };
                println!("-- emitter {doc} at {}", compact(&ebx, inst.value.field("Transform").unwrap_or(&rts_proto::ebx::Value::Null), &index));
                let d = Ebx::parse(&archive.read_ebx(doc)?)?;
                for (n, i) in d.instances.iter().enumerate() {
                    println!("  [{n}] {} {}", i.type_name, compact(&d, &i.value, &index));
                }
            }
            continue;
        }
        if let Some(pattern) = name.strip_prefix("powers:") {
            // Projectile visuals of every power weapon's shots.
            let index = rts_proto::blueprint::NameIndex::build(&archive, &["_rts/", "systems/emitter/"])?;
            let mut resolver = rts_proto::weapon_visuals::Resolver::new(&archive, &index);
            let mut keys: Vec<&String> = archive
                .ebx
                .keys()
                .filter(|k| k.starts_with("staticdata/playerdata/playerability") && k.contains(pattern) && k.contains("weapon"))
                .collect();
            keys.sort();
            for k in keys {
                let ebx = Ebx::parse(&archive.read_ebx(k)?)?;
                let mut seen = std::collections::BTreeSet::new();
                for inst in &ebx.instances {
                    let Some(bp) = inst.value.field("WeaponBlueprintName").and_then(|v| v.as_str()) else { continue };
                    let bp = bp.to_ascii_lowercase();
                    if !seen.insert(bp.clone()) {
                        continue;
                    }
                    let file = bp.rsplit('/').next().unwrap_or(&bp).to_owned();
                    let found = if archive.ebx.contains_key(&bp) {
                        Some(bp.clone())
                    } else {
                        archive.ebx.keys().find(|k| k.ends_with(&format!("/{file}"))).cloned()
                    };
                    let visual = found.as_deref().and_then(|f| resolver.projectile_blueprint(f));
                    println!("{} | {bp} -> {found:?} | {visual:?}", k.rsplit('/').next().unwrap_or(k));
                }
            }
            continue;
        }
        if let Some(pattern) = name.strip_prefix("list:") {
            let mut keys: Vec<&String> = archive.ebx.keys().filter(|k| k.contains(pattern)).collect();
            keys.sort();
            keys.iter().for_each(|k| println!("{k}"));
            continue;
        }
        let found =
            if archive.ebx.contains_key(&name) { Some(name.clone()) } else { archive.ebx.keys().find(|k| k.ends_with(&format!("/{name}"))).cloned() };
        let Some(found) = found else {
            println!("{name}: not found");
            continue;
        };
        let ebx = Ebx::parse(&archive.read_ebx(&found)?)?;
        println!("== {found}");
        for (i, inst) in ebx.instances.iter().enumerate() {
            if CLASSES.contains(&inst.type_name.as_str()) || std::env::var_os("FX_ALL").is_some() {
                println!("[{}] {} {:?}", i + 1, inst.type_name, inst.value);
            }
        }
        for (i, (f, _)) in ebx.imports.iter().enumerate() {
            println!("import {i}: {f:?}");
        }
    }
    Ok(())
}

/// A value without class names or default-ish noise; imports by asset name.
fn compact(ebx: &Ebx, v: &rts_proto::ebx::Value, index: &rts_proto::blueprint::NameIndex) -> String {
    use rts_proto::ebx::Value;
    match v {
        Value::Struct(fields) => {
            let parts: Vec<String> = fields
                .iter()
                .filter(|(k, _)| k != "$type" && !matches!(k.as_str(), "Flags" | "IndexInBlueprint" | "Components" | "right" | "up" | "forward"))
                .map(|(k, v)| if k == "$" { compact(ebx, v, index) } else { format!("{k}={}", compact(ebx, v, index)) })
                .filter(|s| !s.is_empty() && s != "{}")
                .collect();
            format!("{{{}}}", parts.join(" "))
        }
        Value::Array(items) => format!("[{}]", items.iter().map(|i| compact(ebx, i, index)).collect::<Vec<_>>().join(", ")),
        Value::Import(i) => {
            ebx.imports.get(*i).and_then(|(f, _)| index.get(f)).map_or(format!("import{i}"), |n| n.rsplit('/').next().unwrap_or(n).to_owned())
        }
        Value::Instance(i) => format!("#{}", i.saturating_sub(1)),
        Value::Float(f) => format!("{f:.3}"),
        Value::Enum(_, Some(n)) => n.clone(),
        Value::String(Some(s)) => format!("{s:?}"),
        other => format!("{other:?}"),
    }
}
