//! The HUD's contract with `ui/`: the bindings the game publishes (`game.<name>()` in Luau), the
//! actions the UI sends back (`act.<name>(...)`), and the props of the game's native widgets.
//! `cargo xtask gen-types` writes their Luau types to `ui/types/game.d.luau`.

use cnc_luaui::host::NativeWidgets;
use cnc_luaui::props::Color;
use cnc_luaui::typegen::{self, Definitions};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A unit as the UI refers to it (an entity's bits).
pub type UnitId = u64;

/// The window in authored pixels (`h` is always 1200).
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Screen {
    pub w: f32,
    pub h: f32,
}

/// The player's money.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct Credits(pub i64);

/// The player's power grid.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Power {
    pub used: i64,
    pub produced: i64,
    pub low: bool,
}

/// A faction as the art names spell it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub enum FactionCode {
    #[serde(rename = "EU")]
    Eu,
    #[serde(rename = "APA")]
    Apa,
    #[serde(rename = "GLA")]
    Gla,
}

/// The player's general.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct General {
    pub rank: u32,
    pub xp: i64,
    /// Of the way to the next rank, 0..1 (1 at the top rank).
    pub progress: f32,
    /// Art name of the large portrait.
    pub portrait: Option<String>,
    pub faction: FactionCode,
}

/// Whole match seconds.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct Clock(pub f32);

/// Whether the match is paused.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct Paused(pub bool);

/// Placement or targeting help, while placing a structure or aiming a power.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct Hint(pub Option<String>);

/// One player in the team display.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct TeamSide {
    /// Art name of the general's small icon.
    pub portrait: Option<String>,
    pub faction: FactionCode,
    pub rank: u32,
    /// Seconds to the player's soonest charged superweapon.
    pub superweapon: Option<f32>,
    /// The player's colour, `#rrggbb`.
    pub color: String,
    pub defeated: bool,
}

/// The team display: the player and its allies, nearest the timer first, and the enemies.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Teams {
    pub allies: Vec<TeamSide>,
    pub enemies: Vec<TeamSide>,
}

/// A unit by id and blueprint.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct UnitRef {
    pub id: UnitId,
    pub def: String,
}

/// A selected unit's card.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct UnitCard {
    pub id: UnitId,
    pub def: String,
    pub name: String,
    pub hp: f32,
    pub max_hp: f32,
    pub structure: bool,
    /// Construction progress 0..1, while under construction.
    pub building: Option<f32>,
    /// Who is inside a garrison or transport, in boarding order (those still stepping in too).
    pub contents: Option<Vec<UnitRef>>,
    pub capacity: Option<u32>,
}

/// What the player has selected.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Selection {
    None,
    Single {
        unit: UnitCard,
        /// A selected tunnel: the units in its network.
        tunnel: Option<Vec<UnitRef>>,
    },
    Multi {
        units: Vec<UnitCard>,
    },
}

/// What a command grid button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OptionKind {
    Unit,
    Structure,
    Research,
    Deploy,
    Evacuate,
}

/// Where an upgrade stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResearchStatus {
    Available,
    Queued,
    Researched,
    Locked,
    Excluded,
}

/// A command grid button: a unit or structure to build, research, a squad to deploy, or an order.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct BuildOption {
    pub kind: OptionKind,
    /// The blueprint or upgrade id; none for orders.
    pub unit: Option<String>,
    /// Art of an upgrade or order; units show their build button.
    pub icon: Option<String>,
    pub name: String,
    pub description: String,
    pub cost: Option<i64>,
    /// Build time in seconds.
    pub time: Option<f32>,
    /// Power the structure adds (negative: uses).
    pub power: Option<i64>,
    pub mana: Option<f32>,
    /// How many are queued (inside, for an evacuate order).
    pub queued: u32,
    /// Done fraction of a deploy under way.
    pub progress: Option<f32>,
    pub enabled: bool,
    pub locked: bool,
    /// Why it can't be bought now.
    pub reason: Option<String>,
    pub state: Option<ResearchStatus>,
    /// What an upgrade applies to.
    pub scope: Option<String>,
    pub occupants: Option<u32>,
    pub capacity: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProductionMode {
    /// A producer: options queue.
    Enqueue,
    /// A builder: options are structures to place.
    Place,
    /// Orders only.
    Orders,
}

/// An item in a producer's queue.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct QueueEntry {
    pub unit: String,
    /// Position in the queue, for `act.cancel`.
    pub index: u32,
    /// Art of an upgrade; units show their build button.
    pub icon: Option<String>,
}

/// The selected unit's command grid.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct ProductionPanel {
    pub id: UnitId,
    pub def: String,
    pub name: String,
    pub mode: ProductionMode,
    pub options: Vec<BuildOption>,
    pub queue: Vec<QueueEntry>,
    /// Done fraction of the head of the queue.
    pub progress: Option<f32>,
}

/// The selected unit's command grid, when it has one.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct Production(pub Option<ProductionPanel>);

/// A production structure in the strip.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Producer {
    pub id: UnitId,
    pub def: String,
    pub queued: u32,
    /// Done fraction of the head of its queue.
    pub progress: Option<f32>,
    pub selected: bool,
}

/// The strip of the player's production structures.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct Producers(pub Vec<Producer>);

/// A general power slot.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct PowerSlot {
    /// Slot index, for `act.power`.
    pub index: u32,
    pub name: String,
    pub description: String,
    pub icon: Option<String>,
    pub icon_disabled: Option<String>,
    pub ready: bool,
    /// Seconds until it's charged.
    pub cooldown: f32,
    /// Seconds a full charge takes.
    pub recharge: f32,
    /// General rank it needs.
    pub rank: u32,
    pub superweapon: bool,
    /// Why it can't be used now.
    pub reason: Option<String>,
    /// Whether the player is aiming it.
    pub targeting: bool,
}

/// The general's powers and superweapons.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct Powers(pub Vec<PowerSlot>);

/// The player's idle builders.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct IdleBuilders {
    pub count: u32,
    pub def: String,
}

/// The player's idle builders, when there are any.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct Idle(pub Option<IdleBuilders>);

/// A control group.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Group {
    /// 0..9; 9 is the `0` key.
    pub index: u32,
    pub count: u32,
    /// The first unit's blueprint, when the group is set.
    pub def: Option<String>,
}

/// The ten control groups.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct Groups(pub Vec<Group>);

/// A launched power on its way.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Strike {
    /// Screen position of the target in authored pixels.
    pub x: f32,
    pub y: f32,
    /// Milliseconds to the strike.
    pub left: f32,
}

/// Launched powers on their way.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct Strikes(pub Vec<Strike>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Playing,
    /// The end screen.
    End,
    /// The statistics after it.
    Stats,
}

/// A statistics row: its label and a value per side.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct StatRow {
    pub label: String,
    pub values: Vec<String>,
}

/// How the match ended.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MatchResult {
    pub victory: bool,
    pub draw: bool,
    /// The player's faction.
    pub faction: FactionCode,
    /// Match time, `MM:SS`.
    pub time: String,
    /// Column headings, one per player: the player first, then its allies, then the others.
    pub sides: Vec<String>,
    /// Each column's player colour, `#rrggbb`.
    pub colors: Vec<String>,
    pub rows: Vec<StatRow>,
}

/// The match's end flow.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Outcome {
    pub phase: Phase,
    /// Once the match is over.
    pub result: Option<MatchResult>,
}

cnc_luaui::bindings! {
    fn declare_bindings;
    Screen => "screen",
    Credits => "credits",
    Power => "power",
    General => "general",
    Clock => "clock",
    Paused => "paused",
    Hint => "hint",
    Teams => "teams",
    Selection => "selection",
    Production => "production",
    Producers => "producers",
    Powers => "powers",
    Idle => "idle",
    Groups => "groups",
    Strikes => "strikes",
    Outcome => "outcome",
}

/// What the HUD asks the game to do.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    /// Queue a unit or upgrade at a production structure.
    Enqueue {
        producer: UnitId,
        unit: String,
    },
    /// Cancel the queue entry at `index`.
    Cancel {
        producer: UnitId,
        index: u32,
    },
    /// Start placing a structure for a builder.
    Place {
        builder: UnitId,
        structure: String,
    },
    Research {
        producer: UnitId,
        upgrade: String,
    },
    /// Forward-deploy a squad from an aircraft.
    Deploy {
        unit: UnitId,
        squad: String,
    },
    /// Let everyone out of a garrison or transport.
    Evacuate {
        building: UnitId,
    },
    /// Let a unit out of the tunnel network at `tunnel`.
    ExitTunnel {
        unit: UnitId,
        tunnel: UnitId,
    },
    /// Fire (or aim) the power in a slot.
    Power {
        index: u32,
    },
    /// Select exactly these units.
    Select {
        ids: Vec<UnitId>,
    },
    SelectGroup {
        index: u32,
    },
    /// Keep only the selected units of this blueprint.
    SelectType {
        def: String,
    },
    /// Select an idle builder.
    SelectIdle,
    /// Toggle the pause menu.
    Pause,
    Surrender,
    Quit,
    Restart,
    /// Play the general's taunt.
    Taunt,
    /// From the end screen to the statistics.
    ShowStats,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IconVariant {
    Build,
    BuildInactive,
    Portrait,
    Selection,
    Production,
    Group,
    Idle,
}

/// `unit_icon`: a unit's art.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct UnitIconFields {
    /// Blueprint id.
    pub unit: String,
    /// Which of its images (default `build`).
    pub variant: Option<IconVariant>,
    pub tint: Option<Color>,
}

/// `minimap`: the minimap view.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct MinimapFields {}

/// The game's native widgets, set up by `unit_icon` and `minimap`.
pub fn native_widgets(
    unit_icon: fn(&mut bevy::prelude::World, bevy::prelude::Entity, &UnitIconFields),
    minimap: fn(&mut bevy::prelude::World, bevy::prelude::Entity, &MinimapFields),
) -> NativeWidgets {
    let mut widgets = NativeWidgets::default();
    widgets.register("unit_icon", unit_icon);
    widgets.register("minimap", minimap);
    widgets
}

/// `ui/types/game.d.luau`.
pub fn definitions() -> String {
    let mut defs = Definitions::default();
    let natives = native_widgets(|_, _, _| {}, |_, _, _| {});
    typegen::framework(&mut defs, natives.kinds());
    declare_bindings(&mut defs);
    typegen::actions::<Action>(&mut defs, Some("Intents for the game; each carries out at the start of the next frame."));
    defs.render(
        "Globals of the HUD's Luau (`ui/`). Generated by `cargo xtask gen-types` from\n`crates/cnc_view/src/hud_api.rs` and `crates/cnc_luaui`; don't edit.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use mlua::Lua;

    /// Runs `source` with the HUD's bindings and actions, and returns the actions it sent.
    fn run(source: &str, bindings: impl FnOnce(&cnc_luaui::Runtime)) -> Result<Vec<Action>, String> {
        let rt = cnc_luaui::Runtime::new().unwrap();
        rt.set_actions::<Action>().unwrap();
        bindings(&rt);
        let lua: &Lua = rt.lua();
        lua.load(source).exec().map_err(|e| e.to_string())?;
        Ok(rt.take_actions())
    }

    #[test]
    fn actions_from_lua_arrive_typed() {
        let sent = run(
            r#"
            act.enqueue(7, "units/eu_tank")
            act.select({ 1, 2 })
            act.exit_tunnel(3, 4)
            act.pause()
            "#,
            |_| {},
        )
        .unwrap();
        assert_eq!(
            sent,
            vec![
                Action::Enqueue { producer: 7, unit: "units/eu_tank".into() },
                Action::Select { ids: vec![1, 2] },
                Action::ExitTunnel { unit: 3, tunnel: 4 },
                Action::Pause,
            ]
        );
    }

    #[test]
    fn a_malformed_action_is_rejected_with_its_signature() {
        let e = run(r#"act.cancel(7, "first")"#, |_| {}).unwrap_err();
        assert!(e.contains(r#"act.cancel(producer, index): invalid type: string "first""#), "{e}");
    }

    #[test]
    fn bindings_round_trip_to_lua() {
        let selection = Selection::Single {
            unit: UnitCard {
                id: 4_294_967_298,
                def: "units/eu_bunker".into(),
                name: "Bunker".into(),
                hp: 900.0,
                max_hp: 1000.0,
                structure: true,
                building: None,
                contents: Some(vec![UnitRef { id: 5, def: "units/eu_rifle".into() }]),
                capacity: Some(3),
            },
            tunnel: None,
        };
        let outcome = Outcome { phase: Phase::Playing, result: None };
        run(
            r#"
            local s = game.selection()
            assert(s.kind == "single" and s.tunnel == nil)
            assert(s.unit.id == 4294967298 and s.unit.name == "Bunker" and s.unit.building == nil)
            assert(s.unit.contents[1].def == "units/eu_rifle" and s.unit.capacity == 3)
            local o = game.outcome()
            assert(o.phase == "playing" and o.result == nil)
            assert(game.hint() == nil and game.credits() == 1200)
            "#,
            |rt| {
                rt.set_binding(Selection::NAME, selection);
                rt.set_binding(Outcome::NAME, outcome);
                rt.set_binding(Hint::NAME, Hint(None));
                rt.set_binding(Credits::NAME, Credits(1200));
            },
        )
        .unwrap();
    }

    use cnc_luaui::Binding;
}
