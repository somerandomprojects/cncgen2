//! Prints localized names, descriptions and UI art coverage for the unit catalog.
//! `cargo run --example loc_dump [string-key...]` (data path from `CNC_DATA`); with keys, prints only those strings.

use std::collections::BTreeSet;
use std::path::PathBuf;

use rts_proto::blueprint::{NameIndex, UnitCatalog, UnitDef, UnitKind};
use rts_proto::fb::Archive;
use rts_proto::loc::{Strings, UiImages, object_text};

fn short(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

fn text<'a>(strings: &'a Strings, key: Option<&str>) -> &'a str {
    key.and_then(|k| strings.get(k)).unwrap_or("?")
}

fn main() -> anyhow::Result<()> {
    let data = std::env::var_os("CNC_DATA").map(PathBuf::from).expect("set CNC_DATA to the game's Data directory");
    let archive = Archive::open(&data)?;
    let keys: Vec<String> = std::env::args().skip(1).collect();
    if !keys.is_empty() {
        let strings = Strings::load(&archive, "en")?;
        for key in keys {
            println!("{key}: {}", strings.get(&key).unwrap_or("?"));
        }
        return Ok(());
    }
    let catalog = UnitCatalog::load(&archive)?;
    let strings = Strings::load(&archive, "en")?;
    let images = UiImages::from_data_dir(&data)?;
    println!("{} strings, {} UI images\n", strings.len(), images.len());

    let playable = |u: &&UnitDef| !matches!(u.kind, UnitKind::Projectile | UnitKind::Other) && u.max_health.is_some();
    let mut stats = [0usize; 5];
    for faction in &catalog.factions {
        println!("== {:?} ==", faction.faction);
        let mut units: Vec<&UnitDef> = faction.units.iter().filter_map(|id| catalog.unit(id)).filter(playable).collect();
        units.sort_by_key(|u| (u.cost.gold, u.id.clone()));
        for u in units {
            let name = text(&strings, u.display_name_key.as_deref());
            let desc = text(&strings, u.description_key.as_deref());
            let button = u.build_button.as_deref().is_some_and(|b| images.path(b).is_some());
            let portrait = u.portrait.as_deref().is_some_and(|p| images.path(p).is_some());
            stats[0] += 1;
            stats[1] += (name != "?") as usize;
            stats[2] += (desc != "?") as usize;
            stats[3] += button as usize;
            stats[4] += portrait as usize;
            println!("  {:<34} {:<28} [{}{}] {}", short(&u.id), name, if button { "B" } else { "-" }, if portrait { "P" } else { "-" }, desc);
        }
        println!();
    }
    println!("units: {} | name {} | description {} | build button {} | portrait {}\n", stats[0], stats[1], stats[2], stats[3], stats[4]);

    println!("== Generals ==");
    let mut powers = BTreeSet::new();
    let names = NameIndex::build(&archive, &["staticdata/generals/"])?;
    let mut titled = 0;
    for g in &catalog.generals {
        let title = strings.general_title(&archive, &names, &g.id);
        titled += title.is_some() as usize;
        let icon = g.icon.as_deref().is_some_and(|i| images.path(i).is_some());
        println!("  {:<34} {:<44} icon {}", short(&g.id), title.unwrap_or("?"), if icon { "yes" } else { "no" });
        powers.extend(g.powers.iter().cloned());
    }
    println!("generals: {} | titled {}\n", catalog.generals.len(), titled);

    let mut objects: BTreeSet<String> = powers;
    for u in catalog.units.values() {
        objects.extend(u.abilities.iter().cloned());
        objects.extend(u.upgrades.iter().cloned());
    }
    let (mut named, mut iconed) = (0, 0);
    println!("== Abilities, upgrades, powers (first 25) ==");
    for (i, id) in objects.iter().enumerate() {
        let Ok(t) = object_text(&archive, id) else { continue };
        let name = text(&strings, t.name_key.as_deref());
        let icon = t.icon.as_deref().is_some_and(|i| images.path(i).is_some());
        named += (name != "?") as usize;
        iconed += icon as usize;
        if i < 25 {
            println!("  {:<48} {:<32} icon {:<3} {}", short(id), name, if icon { "yes" } else { "no" }, text(&strings, t.description_key.as_deref()));
        }
    }
    println!("objects: {} | named {} | icon {}", objects.len(), named, iconed);
    Ok(())
}
