//! Prints the unit catalog per faction and general build lists.
//! `cargo run --example catalog_dump [unit-id-substring]` (data path from `CNC_DATA`).

use std::path::PathBuf;
use std::time::Instant;

use rts_proto::blueprint::{UnitCatalog, UnitDef, UnitKind};
use rts_proto::fb::Archive;

fn short(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

fn row(u: &UnitDef) -> String {
    let speed = u.movement.as_ref().map_or("-".into(), |m| format!("{:.1}", m.speed));
    let sight = u.awareness.as_ref().map_or("-".into(), |a| format!("{:.0}", a.range));
    let armor = u.armor.as_ref().map_or("-".into(), |a| format!("{} {:?}", a.rating, a.vulnerabilities));
    let weapons: Vec<String> = u
        .weapons
        .iter()
        .map(|w| {
            let bonus: Vec<String> = w.bonuses.iter().map(|b| format!("+{}%{}", b.bonus_percent, b.damage_type)).collect();
            format!("{} dmg{} r{:.0} rof{:.2}s {} {}", w.name, w.damage, w.range, w.rate_of_fire, w.target, bonus.join(","))
        })
        .collect();
    let power = u.power.as_ref().map_or(String::new(), |p| format!(" pow+{}-{}", p.produced, p.used));
    format!(
        "{:<36} {:<10} {:<20} ${:>5} {:>5}s hp{:>6} spd {:>5} sight {:>4} armor {:<22}{} | {}",
        short(&u.id),
        format!("{:?}", u.kind),
        format!("{}/{}", u.category.as_deref().unwrap_or("-"), u.unit_type.as_deref().unwrap_or("-")),
        u.cost.gold,
        u.build_time.map_or("-".into(), |t| format!("{t:.0}")),
        u.max_health.map_or("-".into(), |h| format!("{h:.0}")),
        speed,
        sight,
        armor,
        power,
        weapons.join(" ; "),
    )
}

fn main() -> anyhow::Result<()> {
    let data = std::env::var_os("CNC_DATA").map(PathBuf::from).expect("set CNC_DATA to the game's Data directory");
    let t = Instant::now();
    let archive = Archive::open(&data)?;
    println!("archive: {:?}", t.elapsed());
    let t = Instant::now();
    let catalog = UnitCatalog::load(&archive)?;
    println!("catalog: {} units, {} generals in {:?}\n", catalog.units.len(), catalog.generals.len(), t.elapsed());

    if let Some(filter) = std::env::args().nth(1) {
        for u in catalog.units.values().filter(|u| u.id.contains(&filter)) {
            println!("{u:#?}");
        }
        return Ok(());
    }

    for faction in &catalog.factions {
        println!("== {:?} ({}) ==", faction.faction, faction.collection);
        let mut units: Vec<&UnitDef> = faction.units.iter().filter_map(|id| catalog.unit(id)).collect();
        units.sort_by_key(|u| (format!("{:?}", u.kind), u.cost.gold, u.id.clone()));
        for u in units {
            if matches!(u.kind, UnitKind::Projectile | UnitKind::Other) || u.max_health.is_none() {
                continue;
            }
            println!("  {}", row(u));
        }
        println!();
    }

    println!("== Build lists ==");
    for g in &catalog.generals {
        let producers: Vec<&UnitDef> =
            catalog.units.values().filter(|u| u.faction == g.faction && u.production.as_ref().is_some_and(|p| !p.build_list.is_empty())).collect();
        println!("{} ({:?}) powers: {:?}", short(&g.id), g.faction, g.powers.iter().map(|p| short(p)).collect::<Vec<_>>());
        for p in producers {
            let opts: Vec<String> = catalog
                .build_options(Some(g), &p.id)
                .iter()
                .map(|o| format!("{}{}{}", short(&o.unit), if o.unlocked { "" } else { "(locked)" }, if o.from_general { "*" } else { "" }))
                .collect();
            println!("  {:<28} {}", short(&p.id), opts.join(", "));
        }
    }

    println!("\n== Economy ==");
    for f in &catalog.factions {
        println!("{:?}: low power adds {:?}% build time", f.faction, f.low_power_build_time_increase);
    }
    for u in catalog.units.values() {
        if let Some(h) = &u.harvester {
            println!(
                "  harvester {:<30} carries {} {} | {} harvest points | gather {}s + {}/s + {}s | unload {}s + {}/s + {}s",
                short(&u.id),
                h.capacity,
                h.resource,
                h.harvest_point_cost,
                h.harvest_engage,
                h.harvest_rate,
                h.harvest_disengage,
                h.deposit_engage,
                h.deposit_rate,
                h.deposit_disengage
            );
        }
        if let Some(c) = &u.collector {
            let depositors: Vec<&str> = c.depositors.iter().map(|d| short(d)).collect();
            println!(
                "  collector {:<30} {} from {:?}, dock {:.1?} wait {:.1?} ({} m), ideal {} harvesters",
                short(&u.id),
                c.resource,
                depositors,
                c.deposit_point,
                c.wait_point,
                c.wait_distance,
                c.ideal_harvesters
            );
        }
        if let Some(d) = &u.distributor {
            println!(
                "  distributor {:<28} {} {} every {}s up to {} (autostart {}), on existing structure: {}",
                short(&u.id),
                d.amount,
                d.resource,
                d.period,
                d.max_resources,
                d.autostart,
                u.built_on_existing
            );
        }
        if let Some(h) = &u.harvestable {
            println!(
                "  resource node {:<26} {} {}, {} harvest points, wait {:.1?} ({} m)",
                short(&u.id),
                h.max_resources,
                h.resource,
                h.harvest_points.len(),
                h.wait_point,
                h.wait_distance
            );
        }
        if let Some(oil) = u.oil_supply {
            println!("  oil well {:<31} {oil} oil", short(&u.id));
        }
    }

    // Coverage summary.
    let all: Vec<&UnitDef> = catalog.units.values().collect();
    let count = |f: &dyn Fn(&UnitDef) -> bool| all.iter().filter(|u| f(u)).count();
    println!(
        "\ncoverage: {} units | cost {} | build time {} | health {} | armor {} | movement {} | weapons {} | art {} | built_by {} | unmapped-any {}",
        all.len(),
        count(&|u| u.cost.gold > 0),
        count(&|u| u.build_time.is_some()),
        count(&|u| u.max_health.is_some()),
        count(&|u| u.armor.is_some()),
        count(&|u| u.movement.is_some()),
        count(&|u| !u.weapons.is_empty()),
        count(&|u| u.art_path.is_some()),
        count(&|u| !u.built_by.is_empty()),
        count(&|u| !u.unmapped.is_empty()),
    );
    let mut unmapped: std::collections::BTreeMap<&str, usize> = Default::default();
    for u in &all {
        for t in &u.unmapped {
            *unmapped.entry(t).or_default() += 1;
        }
    }
    println!("unmapped component classes: {unmapped:?}");
    Ok(())
}
