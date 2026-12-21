//! The in-game HUD's game side. The HUD itself is Luau (`ui/`, run by [`cnc_luaui`]); this module
//! publishes what it shows as read-only bindings, carries out the intents it sends back as
//! actions, and keeps the HUD-related input (control group keys, Esc) and the UI scale. The
//! bindings, actions and native widget props are typed in [`super::hud_api`].

use bevy::picking::PickingSystems;
use bevy::picking::hover::HoverMap;
use bevy::picking::pointer::PointerId;
use bevy::prelude::*;

use crate::num::Num;
use cnc_luaui::UiActions;
use cnc_luaui::host::{LuaUiConfig, LuaUiPlugin, LuaUiSystems, NativeWidgets, UiArt, UiBindings, UiStrings};

use super::air::Airfield;
use super::client::Selected;
pub use super::client::UiHovered;
use super::construction::{Constructing, UnderConstruction};
use super::control::{PLAYER, RtsCamera};
use super::deploy::{Deployer, Mana, can_deploy};
use super::garrison::Garrison;
use super::hud_api::{self as api, Action, FactionCode, IconVariant, MinimapFields, UnitIconFields};
use super::minimap::MinimapView;
use super::outcome::{EndFlow, Match};
use super::placement::{Placement, REFUSED_SHOWN, Refused, StartPlacement};
use super::players::{Players, Relation};
use super::power::PowerGrid;
use super::powers::{ActivatePower, Launch, Powers, Superweapon, Targeting};
use super::production::{Credits, Producer, build_time, cost, item_time};
use super::sound::PlayWave;
use super::tunnels::{Tunnel, TunnelNetwork};
use super::units::{Builder, Health, MoveTarget, PlayerId, Structure, Unit};
use super::upgrades::{ResearchState, Researched, StructureUpgrades, research_state, scope, side_queues, tier_unlocked};
use super::{CommandKind, CommandQueue, GameData, SimCommand, SimId, ViewStep};
use crate::blueprint::Faction;
use crate::ui::layout::{ImageKey, fnv1};
use crate::ui::reference::UiImageCache;
use cnc_sim::players::RANKS;
pub use cnc_sim::players::{Experience, rank_of};

/// Height the original HUD was authored for; the UI scale is window height / this.
const AUTHORED_HEIGHT: f32 = 1200.0;
/// Second press of a control group key within this many seconds centres the camera on it.
const DOUBLE_TAP: f32 = 0.4;
/// Most build options the grid shows.
const GRID: usize = 18;
const DIGITS: [KeyCode; 10] = [
    KeyCode::Digit1,
    KeyCode::Digit2,
    KeyCode::Digit3,
    KeyCode::Digit4,
    KeyCode::Digit5,
    KeyCode::Digit6,
    KeyCode::Digit7,
    KeyCode::Digit8,
    KeyCode::Digit9,
    KeyCode::Digit0,
];

/// Units bound to each control group (1..9, 0).
#[derive(Resource, Default)]
pub struct ControlGroups {
    groups: [Vec<Entity>; 10],
    last_press: Option<(usize, f32)>,
}

impl ControlGroups {
    pub fn bind(&mut self, group: usize, units: Vec<Entity>) {
        self.groups[group] = units;
    }

    /// The numbers (as on the keys) of the groups `unit` is bound to.
    pub fn numbers_of(&self, unit: Entity) -> impl Iterator<Item = usize> + '_ {
        (0..self.groups.len()).filter(move |&i| self.groups[i].contains(&unit)).map(|i| (i + 1) % 10)
    }
}

/// Powers launched and not yet landed: where and when they strike.
#[derive(Resource, Default)]
struct Strikes(Vec<(Vec3, f32)>);

pub fn plugin(app: &mut App) {
    let data_dir = app.world().resource::<super::ViewData>().data_dir.clone();
    let strings = UiStrings(app.world().resource::<GameData>().strings.clone());
    let unattended = ["CNC_SCRIPT", "CNC_SCREENSHOT", "CNC_HEADLESS"].iter().any(|v| std::env::var_os(v).is_some());
    let config = LuaUiConfig { dir: ui_dir(), entry: "hud".into(), data_dir, exit_on_error: unattended, hot_reload: true };
    app.insert_resource(strings)
        .init_resource::<UiHovered>()
        .init_resource::<ControlGroups>()
        .init_resource::<Strikes>()
        .add_plugins(LuaUiPlugin::<Action>::new(config))
        .configure_sets(Update, LuaUiSystems.in_set(ViewStep::Presentation))
        .add_systems(Startup, register_widgets)
        .add_systems(PreUpdate, track_ui_hover.after(PickingSystems::Hover))
        .add_systems(Update, (scale_ui, control_group_keys, pause_key, perform_actions).in_set(ViewStep::Input))
        .add_systems(
            Update,
            (publish_player, publish_selection, publish_production, publish_powers, publish_outcome)
                .in_set(ViewStep::Presentation)
                .before(LuaUiSystems),
        );
}

/// `CNC_UI_DIR`, else `ui/` in the working directory or beside an ancestor of the executable
/// (development builds run from `target/debug`), else the source tree's.
fn ui_dir() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("CNC_UI_DIR") {
        return dir.into();
    }
    let has_hud = |d: &std::path::Path| d.join("hud.luau").is_file();
    let cwd = std::path::PathBuf::from("ui");
    if has_hud(&cwd) {
        return cwd;
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(found) = exe.ancestors().map(|a| a.join("ui")).find(|d| has_hud(d))
    {
        return found;
    }
    // The repository root, two levels above this crate.
    std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).join("ui")
}

/// Localised name for a unit, falling back to its blueprint file name.
pub fn display_name(data: &GameData, unit: &str) -> String {
    let def = data.catalog.unit(unit);
    def.and_then(|d| d.display_name_key.as_deref())
        .and_then(|k| data.strings.get(k))
        .map(str::to_owned)
        .unwrap_or_else(|| unit.rsplit('/').next().unwrap_or(unit).to_owned())
}

fn description(data: &GameData, unit: &str) -> String {
    data.catalog.unit(unit).and_then(|d| d.description_key.as_deref()).and_then(|k| data.strings.get(k)).unwrap_or_default().to_owned()
}

/// Fraction of the way from the current rank to the next (1 at the top rank).
fn rank_progress(xp: i64) -> f32 {
    let passed = rank_of(xp) as usize - 1;
    let floor = if passed == 0 { 0 } else { RANKS[passed - 1] };
    RANKS.get(passed).map_or(1.0, |&next| (xp - floor) as f32 / (next - floor) as f32)
}

fn faction_code(faction: Faction) -> FactionCode {
    match faction {
        Faction::Apa => FactionCode::Apa,
        Faction::Gla => FactionCode::Gla,
        _ => FactionCode::Eu,
    }
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// The players in display order: the player, its allies, then everyone else.
fn display_order(players: &Players) -> Vec<PlayerId> {
    let mut order: Vec<PlayerId> = std::iter::once(PLAYER).chain(players.allies_of(PLAYER)).collect();
    let rest: Vec<PlayerId> = players.ids().filter(|p| !order.contains(p)).collect();
    order.extend(rest);
    order
}

/// The general's type word in its art names (`basic` for the classic general).
fn general_kind(g: &crate::blueprint::GeneralDef) -> Option<&str> {
    let kind = g.id.rsplit('/').next()?.split('_').nth(1)?.trim_end_matches("general");
    Some(if kind == "classic" { "basic" } else { kind })
}

/// Art names for a side's general: the large `UserPortraits/<faction>G_<type>_01_UP` portrait,
/// and the small team-display icon.
fn general_art(data: &GameData, players: &Players, art: Option<&crate::ui::layout::UiAssets>, team: PlayerId) -> (Option<String>, Option<String>) {
    let Some(g) = players.general(data, team) else { return (None, None) };
    let exists = |name: &str| art.is_some_and(|a| a.image_by_name(name).is_some());
    let prefix = match players.faction(team) {
        Faction::Eu => "EG",
        Faction::Apa => "AG",
        _ => "GG",
    };
    let kind = general_kind(g).unwrap_or("basic");
    let large = [format!("{prefix}_{kind}_01_UP"), format!("{prefix}_Basic_01_UP")].into_iter().find(|n| exists(n));
    let small = g.icon.clone().filter(|n| exists(n)).or_else(|| large.clone());
    (large.or_else(|| small.clone()), small)
}

/// The player's taunt line: `generalsdialog/<faction>/<letter>g_<type>_01_taunt`.
fn taunt_wave(data: &GameData, players: &Players, team: PlayerId) -> Option<String> {
    let g = players.general(data, team)?;
    let kind = general_kind(g)?;
    let (folder, letter) = match players.faction(team) {
        Faction::Eu => ("eu", "e"),
        Faction::Apa => ("apa", "a"),
        _ => ("gla", "g"),
    };
    let wanted = [
        format!("sound/vo/eng/waves/generalsdialog/{folder}/{letter}g_{kind}_01_taunt"),
        format!("sound/vo/eng/waves/generalsdialog/{folder}/{letter}g_basic_01_taunt"),
    ];
    wanted.into_iter().find(|w| data.archive.ebx.contains_key(w))
}

/// `MM:SS` of whole seconds, rounding up.
fn clock(secs: f32) -> String {
    let secs = secs.max(0.0).ceil() as u64;
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

/// Entity ids as the UI sees them.
fn id(e: Entity) -> u64 {
    e.to_bits()
}

fn entity(id: api::UnitId) -> Option<Entity> {
    Entity::try_from_bits(id)
}

fn register_widgets(mut widgets: ResMut<NativeWidgets>) {
    widgets.extend(api::native_widgets(unit_icon, minimap));
}

fn minimap(world: &mut World, e: Entity, _: &MinimapFields) {
    world.entity_mut(e).insert((MinimapView, Pickable::default()));
}

/// Art name for a unit's `variant` image, if the art exists.
pub fn unit_art(data: &GameData, art: &crate::ui::layout::UiAssets, unit: &str, variant: IconVariant) -> Option<String> {
    let def = data.catalog.unit(unit)?;
    let button = def.build_button.as_deref();
    let candidates: Vec<String> = match variant {
        IconVariant::Portrait => def.portrait.iter().cloned().chain(button.map(str::to_owned)).collect(),
        IconVariant::BuildInactive => button.iter().flat_map(|b| [format!("{b}_In"), b.to_string()]).collect(),
        IconVariant::Selection => button.iter().flat_map(|b| [format!("SB_{b}"), b.to_string()]).collect(),
        IconVariant::Production => button.iter().flat_map(|b| [format!("PB_{b}"), b.to_string()]).collect(),
        IconVariant::Group => button.iter().flat_map(|b| [format!("CtrlGroup_{b}"), b.to_string()]).collect(),
        IconVariant::Idle => button.iter().flat_map(|b| [format!("{b}_Idle"), b.to_string()]).collect(),
        IconVariant::Build => button.iter().map(|b| b.to_string()).collect(),
    };
    candidates.into_iter().find(|n| art.image_by_name(n).is_some())
}

fn unit_icon(world: &mut World, e: Entity, props: &UnitIconFields) {
    let unit = props.unit.clone();
    let variant = props.variant.unwrap_or(IconVariant::Build);
    let tint = props.tint.as_ref().and_then(cnc_luaui::style::color).unwrap_or(Color::WHITE);
    let handle = world.resource_scope(|world, mut cache: Mut<UiImageCache>| {
        world.resource_scope(|world, mut images: Mut<Assets<Image>>| {
            let art = world.resource::<UiArt>().0.as_ref()?;
            let data = world.resource::<GameData>();
            let missing = match variant {
                IconVariant::Portrait => "MissingUnitPortrait",
                IconVariant::Selection => "MissingSelectionButton",
                _ => "MissingBuildButton",
            };
            let name = unit_art(data, art, &unit, variant).unwrap_or_else(|| missing.to_owned());
            cache.get(art, &mut images, ImageKey(fnv1(&name.to_ascii_lowercase()))).map(|(h, _)| h)
        })
    });
    let mut em = world.entity_mut(e);
    match handle {
        Some(h) => em.insert(ImageNode { image_mode: NodeImageMode::Stretch, color: tint, ..ImageNode::new(h) }),
        None => em.remove::<ImageNode>(),
    };
}

/// Scales the HUD to the main camera's output (the window, or the offscreen image when headless).
fn scale_ui(camera: Single<&Camera, With<Camera3d>>, mut scale: ResMut<UiScale>) {
    let Some(size) = camera.logical_target_size() else { return };
    let s = size.y / AUTHORED_HEIGHT;
    if (scale.0 - s).abs() > f32::EPSILON {
        scale.0 = s;
    }
}

fn track_ui_hover(hover: Res<HoverMap>, nodes: Query<(), With<ComputedNode>>, mut hovered: ResMut<UiHovered>) {
    hovered.0 = hover.get(&PointerId::Mouse).is_some_and(|hits| hits.keys().any(|e| nodes.contains(*e)));
}

/// Ctrl+digit binds the selection to a group; digit selects it; a quick second press centres on it.
fn control_group_keys(
    mut commands: Commands,
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    mut groups: ResMut<ControlGroups>,
    selected: Query<Entity, With<Selected>>,
    units: Query<(&Transform, &PlayerId), With<Unit>>,
    mut camera: Single<&mut RtsCamera>,
) {
    let ctrl = keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight);
    for (i, key) in DIGITS.iter().enumerate() {
        if !keys.just_pressed(*key) {
            continue;
        }
        if ctrl {
            groups.groups[i] = selected.iter().filter(|e| units.get(*e).is_ok_and(|(_, t)| *t == PLAYER)).collect();
            continue;
        }
        groups.groups[i].retain(|e| units.contains(*e));
        if groups.groups[i].is_empty() {
            continue;
        }
        let now = time.elapsed_secs();
        if groups.last_press.is_some_and(|(g, t)| g == i && now - t < DOUBLE_TAP) {
            let positions: Vec<Vec3> = groups.groups[i].iter().filter_map(|e| units.get(*e).ok()).map(|(t, _)| t.translation).collect();
            camera.focus = positions.iter().sum::<Vec3>() / positions.len() as f32;
        }
        groups.last_press = Some((i, now));
        select_only(&mut commands, &selected, &groups.groups[i]);
    }
}

fn select_only(commands: &mut Commands, selected: &Query<Entity, With<Selected>>, units: &[Entity]) {
    for e in selected {
        commands.entity(e).remove::<Selected>();
    }
    for &e in units {
        commands.entity(e).insert(Selected);
    }
}

/// Esc opens/closes the pause menu unless it's cancelling placement or targeting.
fn pause_key(
    keys: Res<ButtonInput<KeyCode>>,
    placement: Res<Placement>,
    targeting: Res<Targeting>,
    flow: Res<EndFlow>,
    mut time: ResMut<Time<Virtual>>,
) {
    if keys.just_pressed(KeyCode::Escape) && placement.0.is_none() && targeting.0.is_none() && matches!(*flow, EndFlow::Playing) {
        toggle_pause(&mut time);
    }
}

fn toggle_pause(time: &mut Time<Virtual>) {
    if time.is_paused() {
        time.unpause();
    } else {
        time.pause();
    }
}

/// Carries out what the UI asked for last frame.
#[allow(clippy::too_many_arguments)]
fn perform_actions(
    mut commands: Commands,
    mut actions: ResMut<UiActions<Action>>,
    data: Res<GameData>,
    players: Res<Players>,
    groups: Res<ControlGroups>,
    mut time: ResMut<Time<Virtual>>,
    mut flow: ResMut<EndFlow>,
    selected: Query<(Entity, &Unit), With<Selected>>,
    mine: Query<&PlayerId, With<Unit>>,
    idle_builders: Query<(Entity, &PlayerId, &MoveTarget), (With<Builder>, Without<Constructing>)>,
    mut writers: (MessageWriter<StartPlacement>, MessageWriter<ActivatePower>, MessageWriter<PlayWave>, MessageWriter<AppExit>),
    (mut queue, ids): (ResMut<CommandQueue>, Query<&SimId>),
) {
    let (place, power, wave, exit) = &mut writers;
    let own = |e: Entity| mine.get(e).is_ok_and(|t| *t == PLAYER);
    let sim = |e: Entity| ids.get(e).ok().copied();
    let mut command = |kind: CommandKind| queue.push(SimCommand::player(PLAYER, kind));
    let reselect = |commands: &mut Commands, ids: &mut dyn Iterator<Item = Entity>| {
        for (e, _) in &selected {
            commands.entity(e).remove::<Selected>();
        }
        for e in ids {
            commands.entity(e).insert(Selected);
        }
    };
    for action in std::mem::take(&mut actions.0) {
        let mine = |id: api::UnitId| entity(id).filter(|e| own(*e));
        match action {
            Action::Enqueue { producer, unit } => {
                if let Some(producer) = mine(producer).and_then(sim) {
                    command(CommandKind::Enqueue { producer, unit });
                }
            }
            Action::Cancel { producer, index } => {
                if let Some(producer) = mine(producer).and_then(sim) {
                    command(CommandKind::Cancel { producer, index });
                }
            }
            Action::Place { builder, structure } => {
                if let Some(builder) = mine(builder) {
                    place.write(StartPlacement { builder, structure });
                }
            }
            Action::Research { producer, upgrade } => {
                if let Some(producer) = mine(producer).and_then(sim) {
                    command(CommandKind::Research { producer, upgrade });
                }
            }
            Action::Deploy { unit, squad } => {
                if let Some(unit) = mine(unit).and_then(sim) {
                    command(CommandKind::Deploy { unit, squad });
                }
            }
            Action::Evacuate { building } => {
                if let Some(container) = mine(building).and_then(sim) {
                    command(CommandKind::Evacuate { container });
                }
            }
            Action::ExitTunnel { unit, tunnel } => {
                if let (Some(unit), Some(tunnel)) = (entity(unit).and_then(sim), mine(tunnel).and_then(sim)) {
                    command(CommandKind::ExitTunnel { unit, tunnel });
                }
            }
            Action::Power { index } => {
                power.write(ActivatePower(index as usize));
            }
            Action::Select { ids } => reselect(&mut commands, &mut ids.into_iter().filter_map(mine)),
            Action::SelectGroup { index } => {
                if let Some(group) = groups.groups.get(index as usize) {
                    reselect(&mut commands, &mut group.iter().copied().filter(|e| own(*e)));
                }
            }
            Action::SelectIdle => {
                let idle = idle_builders.iter().filter(|(_, t, mv)| **t == PLAYER && mv.0.is_none()).map(|(e, ..)| e).min();
                reselect(&mut commands, &mut idle.into_iter());
            }
            Action::SelectType { def } => {
                for (e, u) in &selected {
                    if u.def != def {
                        commands.entity(e).remove::<Selected>();
                    }
                }
            }
            Action::Pause => {
                if matches!(*flow, EndFlow::Playing) {
                    toggle_pause(&mut time);
                }
            }
            Action::Surrender => {
                time.unpause();
                command(CommandKind::Surrender { player: PLAYER });
            }
            Action::Quit => {
                exit.write(AppExit::Success);
            }
            Action::Restart => super::outcome::restart_match(exit),
            Action::Taunt => {
                if let Some(w) = taunt_wave(&data, &players, PLAYER) {
                    wave.write(PlayWave(w));
                }
            }
            Action::ShowStats => {
                if matches!(*flow, EndFlow::End { .. }) {
                    *flow = EndFlow::Stats;
                }
            }
        }
    }
}

/// Credits, power, general, clock, teams, groups, hints and strike timers.
#[allow(clippy::too_many_arguments)]
fn publish_player(
    mut bindings: ResMut<UiBindings>,
    (data, players, outcome): (Res<GameData>, Res<Players>, Res<Match>),
    art: Res<UiArt>,
    credits: Res<Credits>,
    experience: Res<Experience>,
    grid: Res<PowerGrid>,
    time: Res<Time<Virtual>>,
    (placement, refused, real): (Res<Placement>, Res<Refused>, Res<Time<Real>>),
    (powers, targeting): (Res<Powers>, Res<Targeting>),
    groups: Res<ControlGroups>,
    units: Query<&Unit>,
    superweapons: Query<(&Superweapon, &PlayerId)>,
    camera: Single<(&Camera, &GlobalTransform), With<Camera3d>>,
    scale: Res<UiScale>,
    mut launches: MessageReader<Launch>,
    mut strikes: ResMut<Strikes>,
) {
    let b = &mut *bindings;
    let (cam, cam_tf) = *camera;
    let size = cam.logical_target_size().unwrap_or(Vec2::new(1600.0, 900.0));
    b.set(api::Screen { w: (size.x / scale.0).round(), h: AUTHORED_HEIGHT });
    b.set(api::Credits(credits.0[PLAYER.index()]));
    let power = grid.0[PLAYER.index()];
    b.set(api::Power { used: power.used, produced: power.produced, low: power.low() });
    let art = art.0.as_ref();
    let xp = experience.0[PLAYER.index()];
    let (portrait, _) = general_art(&data, &players, art, PLAYER);
    b.set(api::General {
        rank: rank_of(xp) as u32,
        xp,
        progress: (rank_progress(xp) * 100.0).round() / 100.0,
        portrait,
        faction: faction_code(players.faction(PLAYER)),
    });
    b.set(api::Clock(time.elapsed_secs().floor()));
    b.set(api::Paused(time.is_paused()));

    let side = |team: PlayerId| {
        let (_, icon) = general_art(&data, &players, art, team);
        let soonest = superweapons.iter().filter(|(_, t)| **t == team).map(|(sw, _)| sw.remaining().to_f32()).reduce(f32::min);
        api::TeamSide {
            portrait: icon,
            faction: faction_code(players.faction(team)),
            rank: rank_of(experience.0[team.index()]) as u32,
            superweapon: soonest.map(f32::ceil),
            color: hex(players.color(team)),
            defeated: outcome.defeated[team.index()],
        }
    };
    let (allies, enemies): (Vec<_>, Vec<_>) = display_order(&players).into_iter().partition(|&p| players.allied(PLAYER, p));
    b.set(api::Teams { allies: allies.into_iter().map(side).collect(), enemies: enemies.into_iter().map(side).collect() });

    let groups = (0..10)
        .map(|i| {
            let alive: Vec<&Unit> = groups.groups[i].iter().filter_map(|e| units.get(*e).ok()).collect();
            api::Group { index: i as u32, count: alive.len() as u32, def: alive.first().map(|u| u.def.clone()) }
        })
        .collect();
    b.set(api::Groups(groups));

    let refused = refused.0.filter(|(_, at)| real.elapsed_secs() - at < REFUSED_SHOWN).map(|(reason, _)| reason.message().to_owned());
    let hint = if let Some(placing) = &placement.0 {
        let controls = "Left click: place    R: rotate    Right click / Esc: cancel";
        Some(placing.error.map_or(controls.to_owned(), |e| format!("{}    {controls}", e.message())))
    } else if refused.is_some() {
        refused
    } else {
        targeting.0.and_then(|i| powers.of(PLAYER).get(i)).map(|p| format!("{}    Left click: target    Right click / Esc: cancel", p.name))
    };
    b.set(api::Hint(hint));

    let now = time.elapsed_secs();
    strikes
        .0
        .extend(launches.read().filter(|l| l.delay > crate::num::Num::ZERO && l.team == PLAYER).map(|l| (l.at.to_vec3(), now + l.delay.to_f32())));
    strikes.0.retain(|(_, t)| *t > now);
    let shown = strikes
        .0
        .iter()
        .filter_map(|(at, t)| {
            let p = cam.world_to_viewport(cam_tf, *at).ok()? / scale.0;
            Some(api::Strike { x: p.x.round(), y: p.y.round(), left: ((t - now) * 1000.0).ceil() })
        })
        .collect();
    b.set(api::Strikes(shown));
}

/// Head-of-queue done fraction, in whole percent.
fn head_done(data: &GameData, producer: &Producer) -> Option<f32> {
    let head = producer.queue.first()?;
    Some(((producer.progress() / item_time(data, &producer.def, head)).to_f32().clamp(0.0, 1.0) * 100.0).floor() / 100.0)
}

/// What's selected: one unit's card, or the units of a multi-selection.
fn publish_selection(
    mut bindings: ResMut<UiBindings>,
    data: Res<GameData>,
    selected: Query<(Entity, &Unit, &Health, &PlayerId, Has<Structure>, Option<&UnderConstruction>), With<Selected>>,
    idle: Query<(Entity, &Unit, &PlayerId, &MoveTarget), (With<Builder>, Without<Constructing>)>,
    (network, tunnels, units, garrisons): (Res<TunnelNetwork>, Query<(), With<Tunnel>>, Query<&Unit>, Query<&Garrison>),
) {
    let idle: Vec<_> = idle.iter().filter(|(_, _, t, mv)| **t == PLAYER && mv.0.is_none()).collect();
    bindings.set(api::Idle(idle.first().map(|(_, u, ..)| api::IdleBuilders { count: idle.len() as u32, def: u.def.clone() })));
    let mut mine: Vec<_> = selected.iter().filter(|(_, _, _, t, ..)| **t == PLAYER).collect();
    mine.sort_by_key(|(e, ..)| *e);
    let unit_ref = |e: &Entity| Some(api::UnitRef { id: id(*e), def: units.get(*e).ok()?.def.clone() });
    let card = |(e, u, h, _, structure, building): &(Entity, &Unit, &Health, &PlayerId, bool, Option<&UnderConstruction>)| api::UnitCard {
        id: id(*e),
        def: u.def.clone(),
        name: display_name(&data, &u.def),
        hp: h.hp.max(Num::ZERO).ceil().to_f32(),
        max_hp: h.max.ceil().to_f32(),
        structure: *structure,
        building: building.map(|b| (b.progress.to_f32() * 100.0).floor() / 100.0),
        contents: None,
        capacity: None,
    };
    let value = match &mine[..] {
        [] => api::Selection::None,
        [one] if tunnels.contains(one.0) && !network.0[PLAYER.index()].is_empty() => {
            api::Selection::Single { unit: card(one), tunnel: Some(network.0[PLAYER.index()].iter().filter_map(unit_ref).collect()) }
        }
        [one] => {
            let mut unit = card(one);
            // A garrison or transport lists who is inside (those still stepping in too).
            if let Ok(garrison) = garrisons.get(one.0)
                && !garrison.occupants.is_empty()
            {
                unit.contents = Some(garrison.occupants.iter().filter_map(|(o, _)| unit_ref(o)).collect());
                unit.capacity = Some(garrison.def.capacity);
            }
            api::Selection::Single { unit, tunnel: None }
        }
        many => api::Selection::Multi { units: many.iter().map(card).collect() },
    };
    bindings.set(value);
}

/// Why an option can't be built now, if it can't.
fn lock_reason(data: &GameData, unlocked: bool, funds: i64, price: i64, room: bool) -> Option<String> {
    if !unlocked {
        return Some(data.strings.get("TOOLTIP_Locked").unwrap_or("Requires an upgrade").to_owned());
    }
    if !room {
        return Some("No room".into());
    }
    (funds < price).then(|| data.strings.get("TOOLTIP_InsufficientFunds").unwrap_or("Insufficient funds").to_owned())
}

/// Localised name of an upgrade, falling back to its file name.
fn upgrade_name(data: &GameData, upgrade: &str) -> String {
    data.catalog
        .upgrade(upgrade)
        .and_then(|u| u.display_name_key.as_deref())
        .and_then(|k| data.strings.get(k))
        .map(str::to_owned)
        .unwrap_or_else(|| upgrade.rsplit('/').next().unwrap_or(upgrade).to_owned())
}

/// Description and gameplay notes of an upgrade.
fn upgrade_description(data: &GameData, upgrade: &str) -> String {
    let def = data.catalog.upgrade(upgrade);
    let text = |key: Option<&String>| key.and_then(|k| data.strings.get(k)).filter(|t| !t.is_empty());
    [text(def.and_then(|d| d.description_key.as_ref())), text(def.and_then(|d| d.notes_key.as_ref()))]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
}

/// Art for a queue entry that isn't a unit (an upgrade's icon).
fn item_icon(data: &GameData, item: &str) -> Option<String> {
    match data.catalog.unit(item) {
        Some(_) => None,
        None => data.catalog.upgrade(item).and_then(|u| u.button_icon.clone()),
    }
}

/// Button art for emptying a garrison.
const EVACUATE_ICON: &str = "StandardAbility_UnGarrison";

fn research_status(state: ResearchState) -> api::ResearchStatus {
    match state {
        ResearchState::Available => api::ResearchStatus::Available,
        ResearchState::Queued => api::ResearchStatus::Queued,
        ResearchState::Researched => api::ResearchStatus::Researched,
        ResearchState::Locked => api::ResearchStatus::Locked,
        ResearchState::Excluded => api::ResearchStatus::Excluded,
    }
}

/// A grid option with nothing set but what every option has.
fn option(kind: api::OptionKind, name: String, description: String) -> api::BuildOption {
    api::BuildOption {
        kind,
        unit: None,
        icon: None,
        name,
        description,
        cost: None,
        time: None,
        power: None,
        mana: None,
        queued: 0,
        progress: None,
        enabled: true,
        locked: false,
        reason: None,
        state: None,
        scope: None,
        occupants: None,
        capacity: None,
    }
}

/// The selected unit's command grid: a producer's units (and the structures it places, like
/// tunnel exits) then its research; a builder's structures; an aircraft's forward-deploy squads;
/// a garrison's evacuate order. Also the selected producer's queue and the production strip.
#[allow(clippy::too_many_arguments)]
fn publish_production(
    mut bindings: ResMut<UiBindings>,
    data: Res<GameData>,
    credits: Res<Credits>,
    selected: Query<(Entity, &Unit, &PlayerId, Option<&Producer>, Has<Builder>), (With<Selected>, Without<UnderConstruction>)>,
    any_selected: Query<(), With<Selected>>,
    producers: Query<(Entity, &Producer, &PlayerId, Has<Selected>), (With<Structure>, Without<UnderConstruction>)>,
    (researched, upgrades, all_producers): (Res<Researched>, Query<&StructureUpgrades>, Query<(&Producer, &PlayerId)>),
    (deployers, garrisons, airfields): (Query<(&Deployer, &Mana)>, Query<&Garrison>, Query<&Airfield>),
) {
    let funds = credits.0[PLAYER.index()];
    let mine: Vec<_> = selected.iter().filter(|(_, _, t, ..)| **t == PLAYER).collect();
    let production = match (&mine[..], any_selected.iter().count()) {
        ([(e, unit, team, producer, builder)], 1) => {
            let team = **team;
            let e = *e;
            let def = producer.map_or(&unit.def, |p| &p.def);
            let mut options: Vec<api::BuildOption> = Vec::new();
            if producer.is_some() || *builder {
                let own = upgrades.get(e).ok();
                let tier = own.is_some_and(|o| tier_unlocked(&data.catalog, def, &o.0));
                let airfield = airfields.get(e).ok();
                for o in data.catalog.build_options(None, def).iter().filter(|o| data.catalog.unit(&o.unit).is_some()) {
                    let structure = data.catalog.unit(&o.unit).is_some_and(|d| d.kind == crate::blueprint::UnitKind::Structure);
                    let price = cost(&data, &o.unit);
                    // Planes also need a free parking place; a producer's queue holds nine.
                    let room = match producer {
                        Some(p) if !structure => {
                            p.queue.len() < super::production::MAX_QUEUE
                                && airfield.filter(|a| a.takes(&o.unit)).is_none_or(|a| a.has_room(&o.unit, &p.queue))
                        }
                        _ => true,
                    };
                    let unlocked = o.unlocked || tier;
                    let reason = lock_reason(&data, unlocked, funds, price, room);
                    let power = data.catalog.unit(&o.unit).and_then(|d| d.power.as_ref()).map(|p| p.produced - p.used);
                    let kind = if producer.is_some() && !structure { api::OptionKind::Unit } else { api::OptionKind::Structure };
                    options.push(api::BuildOption {
                        unit: Some(o.unit.clone()),
                        cost: Some(price),
                        time: Some(build_time(&data, &o.unit).to_f32()),
                        power: power.filter(|p| *p != 0),
                        queued: producer.map_or(0, |p| p.queue.iter().filter(|u| **u == o.unit).count() as u32),
                        enabled: reason.is_none(),
                        locked: !unlocked,
                        reason,
                        ..option(kind, display_name(&data, &o.unit), description(&data, &o.unit))
                    });
                }
                if let Some(p) = producer {
                    let side = side_queues(team, all_producers.iter());
                    for entry in data.catalog.unit(def).and_then(|d| d.production.as_ref()).map_or(&[][..], |p| &p.research[..]) {
                        let (done, queued) = scope(entry, team, &researched, own, &p.queue, &side);
                        let state = research_state(entry, &done, &queued, tier);
                        let reason = match state {
                            ResearchState::Researched => Some("Researched".to_owned()),
                            ResearchState::Locked => lock_reason(&data, false, funds, 0, true),
                            ResearchState::Excluded => Some("Excluded by another choice".to_owned()),
                            ResearchState::Queued => Some("Queued".to_owned()),
                            ResearchState::Available => {
                                lock_reason(&data, true, funds, entry.cost.gold, p.queue.len() < super::production::MAX_QUEUE)
                            }
                        };
                        options.push(api::BuildOption {
                            unit: Some(entry.upgrade.clone()),
                            icon: item_icon(&data, &entry.upgrade),
                            cost: Some(entry.cost.gold),
                            time: Some(item_time(&data, def, &entry.upgrade).to_f32()),
                            scope: Some(if entry.target == "Self" { "This structure" } else { "All units" }.to_owned()),
                            state: Some(research_status(state)),
                            enabled: reason.is_none(),
                            locked: state == ResearchState::Locked,
                            reason,
                            ..option(api::OptionKind::Research, upgrade_name(&data, &entry.upgrade), upgrade_description(&data, &entry.upgrade))
                        });
                    }
                }
            }
            if let Ok((deployer, mana)) = deployers.get(e)
                && let Some(fd) = data.catalog.unit(&unit.def).and_then(|d| d.forward_deploy.as_ref())
            {
                for squad in &fd.units {
                    let price = cost(&data, squad);
                    let pending = deployer.pending.as_ref().filter(|(s, _)| s == squad);
                    let enabled = can_deploy(mana.value, Num::from_f32(fd.mana_cost), funds, price, deployer.pending.is_some());
                    options.push(api::BuildOption {
                        unit: Some(squad.clone()),
                        cost: Some(price),
                        mana: Some(fd.mana_cost),
                        time: Some(fd.deploy_time),
                        progress: pending.map(|(_, left)| 1.0 - (left.to_f32() / fd.deploy_time.max(0.1)).clamp(0.0, 1.0)),
                        enabled,
                        reason: (!enabled).then(|| if deployer.pending.is_some() { "Deploying" } else { "Not enough mana or credits" }.to_owned()),
                        ..option(api::OptionKind::Deploy, display_name(&data, squad), description(&data, squad))
                    });
                }
            }
            // A garrison with people inside offers to let them out; the badge counts them.
            if let Ok(garrison) = garrisons.get(e)
                && !garrison.occupants.is_empty()
            {
                let inside = garrison.occupants.len() as u32;
                options.push(api::BuildOption {
                    icon: Some(EVACUATE_ICON.to_owned()),
                    occupants: Some(inside),
                    capacity: Some(garrison.def.capacity),
                    queued: inside,
                    ..option(api::OptionKind::Evacuate, "Evacuate".into(), "Order everyone inside to get out.".into())
                });
            }
            options.truncate(GRID);
            if options.is_empty() && producer.is_none() {
                None
            } else {
                let queue = producer.map_or(Vec::new(), |p| {
                    p.queue.iter().enumerate().map(|(i, u)| api::QueueEntry { unit: u.clone(), index: i as u32, icon: item_icon(&data, u) }).collect()
                });
                Some(api::ProductionPanel {
                    id: id(e),
                    def: def.clone(),
                    name: display_name(&data, def),
                    mode: if producer.is_some() {
                        api::ProductionMode::Enqueue
                    } else if *builder {
                        api::ProductionMode::Place
                    } else {
                        api::ProductionMode::Orders
                    },
                    options,
                    queue,
                    progress: producer.and_then(|p| head_done(&data, p)),
                })
            }
        }
        _ => None,
    };
    bindings.set(api::Production(production));

    let mut strip: Vec<_> = producers.iter().filter(|(_, _, t, _)| **t == PLAYER).collect();
    strip.sort_by_key(|(e, ..)| *e);
    let strip = strip
        .iter()
        .map(|(e, p, _, sel)| api::Producer {
            id: id(*e),
            def: p.def.clone(),
            queued: p.queue.len() as u32,
            progress: head_done(&data, p),
            selected: *sel,
        })
        .collect();
    bindings.set(api::Producers(strip));
}

fn publish_powers(
    mut bindings: ResMut<UiBindings>,
    data: Res<GameData>,
    powers: Res<Powers>,
    targeting: Res<Targeting>,
    experience: Res<Experience>,
) {
    let rank = rank_of(experience.0[PLAYER.index()]);
    let list = powers
        .of(PLAYER)
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let reason = if p.superweapon && p.structures == 0 {
                p.structure.as_deref().map(|s| format!("Requires {}", display_name(&data, s)))
            } else if !p.superweapon && rank < p.rank {
                Some(format!("Requires general rank {}", p.rank))
            } else if p.cooldown() > crate::num::Num::ZERO {
                let secs = p.cooldown().ceil_int() as u64;
                let format = data.strings.get("TOOLTIP_RechargeTimeFormat").unwrap_or("Ready in {0:s}:{1:s}");
                Some(format.replace("{0:s}", &format!("{:02}", secs / 60)).replace("{1:s}", &format!("{:02}", secs % 60)))
            } else {
                None
            };
            api::PowerSlot {
                index: i as u32,
                name: p.name.clone(),
                description: p.description.clone(),
                icon: p.icon.clone(),
                icon_disabled: p.icon_disabled.clone(),
                ready: p.ready(rank),
                cooldown: p.cooldown().ceil().to_f32(),
                recharge: p.recharge.to_f32(),
                rank: p.rank,
                superweapon: p.superweapon,
                reason,
                targeting: targeting.0 == Some(i),
            }
        })
        .collect();
    bindings.set(api::Powers(list));
}

fn publish_outcome(mut bindings: ResMut<UiBindings>, state: Res<Match>, flow: Res<EndFlow>, players: Res<Players>) {
    let phase = match *flow {
        EndFlow::Playing => api::Phase::Playing,
        EndFlow::End { .. } => api::Phase::End,
        EndFlow::Stats => api::Phase::Stats,
    };
    let result = state.result.filter(|_| phase != api::Phase::Playing).map(|(winner, at)| {
        let order = display_order(&players);
        let column = |f: &dyn Fn(&super::outcome::SideStats) -> String| order.iter().map(|t| f(&state.stats[t.index()])).collect::<Vec<_>>();
        let rows = [
            ("Units built", column(&|s| s.units_built.to_string())),
            ("Units lost", column(&|s| s.units_lost.to_string())),
            ("Units destroyed", column(&|s| s.units_destroyed.to_string())),
            ("Structures built", column(&|s| s.structures_built.to_string())),
            ("Structures lost", column(&|s| s.structures_lost.to_string())),
            ("Structures destroyed", column(&|s| s.structures_destroyed.to_string())),
            ("Credits earned", column(&|s| format!("${}", s.credits_earned))),
            ("Credits spent", column(&|s| format!("${}", s.credits_spent))),
            ("Score", column(&|s| s.score().to_string())),
        ];
        let faction = |t: PlayerId| match faction_code(players.faction(t)) {
            FactionCode::Eu => "EU",
            FactionCode::Apa => "APA",
            FactionCode::Gla => "GLA",
        };
        let own_team = players.get(PLAYER).map(|p| p.team);
        api::MatchResult {
            victory: winner.is_some() && winner == own_team,
            draw: winner.is_none(),
            faction: faction_code(players.faction(PLAYER)),
            time: clock(at.to_f32()),
            sides: order
                .iter()
                .map(|&t| {
                    let who = match players.relation(PLAYER, t) {
                        _ if t == PLAYER => "You",
                        Relation::Ally => "Ally",
                        _ => "Enemy",
                    };
                    format!("{who} ({})", faction(t))
                })
                .collect(),
            colors: order.iter().map(|&t| hex(players.color(t))).collect(),
            rows: rows.into_iter().map(|(label, values)| api::StatRow { label: label.to_owned(), values }).collect(),
        }
    });
    bindings.set(api::Outcome { phase, result });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_follow_the_thresholds() {
        assert_eq!([0, 2, 3, 7, 8, 40, 99].map(rank_of), [1, 1, 2, 2, 3, 6, 6]);
        // Rank 2 spans 3..8 experience: 3 points in is 3/5 of the way.
        assert_eq!(rank_progress(6), 0.6);
        assert_eq!(rank_progress(40), 1.0);
    }

    #[test]
    fn clock_rounds_up_to_whole_seconds() {
        assert_eq!(clock(0.0), "00:00");
        assert_eq!(clock(59.2), "01:00");
        assert_eq!(clock(754.0), "12:34");
    }
}
