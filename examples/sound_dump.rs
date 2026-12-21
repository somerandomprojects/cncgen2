//! Prints sound EBX assets as indented trees: `cargo run --example sound_dump -- <ebx name or substring>...`.
//! With `--list <substring>` lists matching asset names instead; `--unit <blueprint>...` prints a
//! blueprint's sound wiring with the patches and VO it resolves to. Data path from `CNC_DATA`.

use rts_proto::ebx::{Ebx, Value};
use rts_proto::fb::Archive;

fn print(ebx: &Ebx, v: &Value, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    match v {
        Value::Struct(fields) => {
            for (k, v) in fields {
                if k == "$type" {
                    continue;
                }
                match v {
                    Value::Struct(_) => {
                        let ty = v.type_name().unwrap_or("");
                        out.push_str(&format!("{pad}{k}: <{ty}>\n"));
                        print(ebx, v, depth + 1, out);
                    }
                    Value::Array(items) if items.is_empty() => {}
                    Value::Array(items) => {
                        out.push_str(&format!("{pad}{k}: [{}]\n", items.len()));
                        for (i, item) in items.iter().enumerate() {
                            if matches!(item, Value::Struct(_)) {
                                out.push_str(&format!("{pad}  [{i}] <{}>\n", item.type_name().unwrap_or("")));
                                print(ebx, item, depth + 2, out);
                            } else {
                                out.push_str(&format!("{pad}  [{i}] {}\n", scalar(ebx, item)));
                            }
                        }
                    }
                    _ => out.push_str(&format!("{pad}{k}: {}\n", scalar(ebx, v))),
                }
            }
        }
        _ => out.push_str(&format!("{pad}{}\n", scalar(ebx, v))),
    }
}

fn scalar(ebx: &Ebx, v: &Value) -> String {
    match v {
        Value::Instance(i) => match ebx.instance(v) {
            Some(inst) => format!("#{} {}", i - 1, inst.type_name),
            None => "null".into(),
        },
        Value::Import(i) => match ebx.imports.get(*i) {
            Some((f, inst)) => format!("import {} / {}", hex(f), hex(inst)),
            None => format!("import {i}?"),
        },
        Value::String(s) => format!("{:?}", s.as_deref().unwrap_or("")),
        Value::Enum(n, name) => name.clone().unwrap_or_else(|| n.to_string()),
        Value::Guid(g) => hex(g),
        Value::Bytes(b) => format!("{} bytes", b.len()),
        other => format!("{other:?}"),
    }
}

fn hex(g: &[u8; 16]) -> String {
    g.iter().map(|b| format!("{b:02x}")).collect()
}

fn main() -> anyhow::Result<()> {
    let data = std::env::var_os("CNC_DATA").expect("set CNC_DATA to the game's Data directory");
    let archive = Archive::open(&data)?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--list") {
        let mut names: Vec<&String> = archive.ebx.keys().filter(|n| args[1..].iter().all(|a| n.contains(a.as_str()))).collect();
        names.sort();
        for n in names {
            println!("{n}");
        }
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--unit") {
        return units(&archive, &args[1..]);
    }
    for name in &args {
        let ebx = Ebx::parse(&archive.read_ebx(name)?)?;
        let mut out = format!("=== {name}\n");
        for (i, inst) in ebx.instances.iter().enumerate() {
            out.push_str(&format!("#{i} {} {}\n", inst.type_name, hex(&inst.guid)));
            print(&ebx, &inst.value, 1, &mut out);
        }
        println!("{out}");
    }
    Ok(())
}

fn units(archive: &Archive, blueprints: &[String]) -> anyhow::Result<()> {
    use rts_proto::audio::{patch, vo, wiring};
    let names = rts_proto::blueprint::NameIndex::build(archive, &["sound/"])?;
    let bank = vo::load(archive, &names, "eng")?;
    println!("vo: {} events, {} conversations, {} queues", bank.events.len(), bank.conversations.len(), bank.queues.len());
    let scopes = patch::load_scopes(archive)?;
    let mixer = patch::Mixer::load(archive)?;
    println!("scopes {}, mix groups {}, presets {:?}", scopes.len(), mixer.groups.len(), mixer.presets.keys().collect::<Vec<_>>());
    for bp in blueprints {
        let sounds = wiring::load(archive, &names, bp, |g| bank.by_guid(g).map(|e| e.name.clone()))?;
        println!("== {bp}");
        for (t, a) in &sounds.bindings {
            match a {
                wiring::Action::Patch { patch: p, event } => {
                    let summary = match patch::load_patch(archive, &names, p) {
                        Ok(pp) => {
                            let out = pp.output();
                            format!(
                                "loop={} loud={} out={:?} gain={:?} group={} scope={:?} samplers={:?}",
                                pp.looping,
                                pp.loudness,
                                out.map(|o| o.kind),
                                out.map(|o| o.gain_db),
                                out.and_then(|o| o.mix_group).map_or("-", |g| mixer.group_name(&g)),
                                pp.scope.and_then(|s| scopes.get(&s)).map(|s| (&s.name, s.max)),
                                pp.samplers
                                    .iter()
                                    .map(|s| format!(
                                        "{}:{:?} p{:?} trig{:?} rel{:?}",
                                        s.wave.as_deref().unwrap_or("-").rsplit('/').next().unwrap_or(""),
                                        s.loop_mode,
                                        s.pitch,
                                        s.triggers.iter().map(|t| t.event).collect::<Vec<_>>(),
                                        s.releases
                                    ))
                                    .collect::<Vec<_>>()
                            )
                        }
                        Err(e) => format!("ERR {e:#}"),
                    };
                    println!("  {t:?} -> {p} ev {event}\n      {summary}");
                }
                wiring::Action::Vo(g) => match bank.by_guid(g) {
                    Some(e) => {
                        let convs: Vec<String> = e
                            .conversations
                            .iter()
                            .map(|&c| {
                                let c = &bank.conversations[c];
                                format!(
                                    "prio{} p{} int{} cond{} q{} takes{} patch {}",
                                    c.priority,
                                    c.probability,
                                    c.interval,
                                    c.conditional,
                                    c.queue.and_then(|q| bank.queues.get(&q)).map_or("-", |q| q.name.as_str()),
                                    c.takes.len(),
                                    c.patch.as_deref().unwrap_or("-")
                                )
                            })
                            .collect();
                        println!("  {t:?} -> VO {}/{} {convs:?}", e.logic, e.name);
                    }
                    None => println!("  {t:?} -> VO ? {}", hex(g)),
                },
            }
        }
        println!("  health {:?}", sounds.health_states);
        println!(
            "  clicks sel {:?} move {:?} atk {:?} am {:?}",
            sounds.select_click, sounds.move_click, sounds.attack_click, sounds.attack_move_click
        );
    }
    Ok(())
}
