//! Scenario scripts: `CNC_SCRIPT=path.luau` runs a Luau script that drives a match — waits,
//! orders, camera moves, screenshots, emulated mouse and keyboard — for testing and capturing
//! without input. Mode scripts (see `mode`) get the same API at startup and run in one go.
//!
//! The script runs as a coroutine resumed once per frame. The API is the [`api`] function's
//! globals, each with typed arguments and results; `cargo xtask gen-types` declares them in
//! `types/script.d.luau`. Script errors are logged with a traceback and end the run with exit
//! code 1.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use bevy::input::ButtonState;
use bevy::prelude::*;
use bevy::render::view::screenshot::save_to_disk;
use cnc_luaui::functions::Functions;
use cnc_luaui::typegen::Definitions;
use mlua::{Function, Lua, MultiValue, Thread, Value};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::air::{Jet, Phase};
use super::ammo::Ammo;
use super::animation::{Animator, Ant, rig_clips};
use super::construction::UnderConstruction;
use super::control::{PLAYER, RtsCamera};
use super::economy::{CashPopup, Harvester, OilWell};
use super::garrison::{Boarding, Disembarking, Garrison, Garrisoned, Hatch};
use super::mode::{self, MatchSetup};
use super::num::{Num, Vec2n, Vec3n};
use super::placement::Placement;
use super::placement_rules::PlacementError;
use super::players::{PlayerId, Players, Relation};
use super::pointer::{ActiveCursor, Emulated, EmulatedInput, Pointer, PointerTarget};
use super::production::{Credits, Producer};
use super::trees::Falling;
use crate::level::{PlacedBlueprint, PlacedTree};
use bevy::mesh::skinning::SkinnedMesh;

use super::client::Selected;
use super::combat::Volleys;
use super::command::Spawned;
use super::models::{ModelLibrary, ModelVisual, Rig};
use super::outcome::Match;
use super::pace::Pace;
use super::placement::PlacementPreview;
use super::players::SLOTS;
use super::sites::{BuildRig, SiteGhost, SiteStage};
use super::tunnels::InTunnel;
use super::units::{AttackTarget, Builder, Flying, Health, MoveTarget, Structure, Unit, start_position};
use super::veterancy::Veterancy;
use super::{CommandKind, CommandQueue, GameData, Nav, OrderCommand, ScreenTarget, SimCommand, SimId, SimTick, ViewGround, ViewStep};
use crate::anim::ClipRole;
use crate::blueprint::{Faction, UnitKind};
use crate::team_material::TeamMaterial;

pub fn plugin(app: &mut App) {
    let Some(path) = std::env::var_os("CNC_SCRIPT") else { return };
    let source = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            error!("script {}: {e}", path.to_string_lossy());
            std::process::exit(1);
        }
    };
    let name = path.to_string_lossy().into_owned();
    app.add_systems(
        Startup,
        (move |world: &mut World| match Runtime::new(world, &name, &source, false) {
            Ok(runtime) => world.insert_non_send(runtime),
            Err(e) => fail(&format!("{e}")),
        })
        .after(MatchSetup),
    )
    // Before orders are applied, so every system reading the script's orders sees them in the
    // same frame: entering a garrison is set up by one and cancelled by another otherwise.
    .add_systems(Update, run.in_set(ViewStep::Input));
}

/// Runs a mode script to the end and applies what it set up.
pub fn run_mode(world: &mut World, name: &str, source: &str) {
    let mut rt = match Runtime::new(world, name, source, true) {
        Ok(rt) => rt,
        Err(e) => fail(&format!("{e}")),
    };
    snapshot(world, &mut rt, 0.0);
    let result = rt.thread.resume::<MultiValue>(());
    let players = rt.shared.borrow().players.clone();
    if players.is_empty() {
        fail(&format!("{name}: a mode script must add the players"));
    }
    if let Some(mut library) = world.get_resource_mut::<ModelLibrary>() {
        library.set_tints(super::models::tints(&players));
    }
    world.insert_resource(players);
    let ops = std::mem::take(&mut rt.shared.borrow_mut().ops);
    for op in ops {
        apply(world, &mut rt, op);
    }

    match result {
        Err(e) => fail(&e.to_string()),
        Ok(_) if rt.thread.is_resumable() => fail(&format!("{name}: a mode script can't wait")),
        Ok(_) => {}
    }
}

fn fail(message: &str) -> ! {
    error!("script: {message}");
    std::process::exit(1);
}

/// A unit as scripts see it.
#[derive(Clone)]
struct UnitView {
    id: u32,
    def: String,
    team: PlayerId,
    pos: Vec3,
    /// Degrees about +Y, 0 facing -Z (as `spawn` takes it).
    yaw: f32,
    hp: f32,
    max_hp: f32,
    structure: bool,
    producer: bool,
    builder: bool,
    selected: bool,
    moving: bool,
    ammo: Option<u32>,
    flight: Option<Flight>,
    occupants: Option<usize>,
    garrisoned: bool,
    level: u32,
    in_tunnel: bool,
    queue: usize,
    shots: u32,
    transit: Transit,
    progress: Option<f32>,
    load: Option<f32>,
    /// Script id of its attack target.
    target: Option<u32>,
    /// Players that currently see it (themselves or through an ally).
    seen_by: Vec<u8>,
    visual: Option<Visual>,
}

/// A container's hatch and a unit's way in or out of one.
#[derive(Clone, Copy, Default)]
struct Transit {
    door: Option<Door>,
    altitude: Option<f32>,
    boarding: bool,
    exiting: bool,
}

#[derive(Default)]
struct Frame {
    time: f32,
    units: Vec<UnitView>,
    /// The level's start points.
    starts: Vec<Vec3>,
    /// The way each start camera looks, Bevy space.
    views: Vec<Vec3>,
    /// The structure being placed: why it can't go there, if it can't; its cells and how many
    /// of them are blocked.
    placement: Option<(String, Option<PlacementError>, usize, usize)>,
    credits: [i64; SLOTS],
    defeated: [bool; SLOTS],
    cursor: String,
    pointer: Option<Vec2>,
    wells: Vec<(Vec3, i64, bool)>,
    trees: Vec<TreeInfo>,
    /// The camera's focus, distance, pitch and yaw (degrees).
    camera: (Vec3, f32, f32, f32),
    /// Cash popups showing: their centre in pixels and amount.
    popups: Vec<(Vec2, i64)>,
    /// Entities placement draws.
    previews: usize,
}

enum Op {
    Move(Vec<u32>, Vec2),
    Attack(Vec<u32>, u32),
    Enter(Vec<u32>, u32),
    Repair(Vec<u32>, u32),
    Evacuate(u32),
    SetHp(u32, f32),
    SetSupply(Vec2, f32),
    Select(Vec<u32>),
    Enqueue(u32, String),
    Build(u32, String, Vec2, f32),
    Power(u32, Vec2),
    Research(u32, String),
    EnterTunnel(Vec<u32>, u32),
    ExitTunnel(Vec<u32>, u32),
    Deploy(u32, String),
    Experience(Vec<u32>, i64),
    /// Id, owner, blueprint name, where, yaw, and whether a structure steps off obstacles.
    Spawn(u32, PlayerId, String, Vec2, f32, bool),
    Park(u32),
    SetCredits(PlayerId, i64),
    Remove(Vec<u32>),
    Camera {
        x: Option<f32>,
        z: Option<f32>,
        distance: Option<f32>,
        yaw: Option<f32>,
        pitch: Option<f32>,
    },
    Screenshot(String),
    Speed(f32),
    Surrender(PlayerId),
    Ui(String, String),
    Group(usize, Vec<u32>),
    /// Emulated input, one entry per frame.
    Input(Vec<Vec<Emulated>>),
    Quit,
}

enum Wait {
    /// Until the simulation has run this tick.
    Until(u64),
    Frames(u32),
    /// Until emulated input has been delivered, then one frame for the game to act on it.
    Input {
        settle: bool,
    },
}

/// A player: its id (1 for the first the mode added), `"player"` (the local player), `"enemy"`
/// (the local player's first enemy) or `"neutral"` (the map's own objects).
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(untagged)]
enum PlayerRef {
    Id(u8),
    Named(PlayerName),
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum PlayerName {
    Player,
    Enemy,
    Neutral,
}

impl PlayerRef {
    fn id(self, players: &Players) -> mlua::Result<PlayerId> {
        let id = match self {
            PlayerRef::Named(PlayerName::Player) => PLAYER,
            PlayerRef::Named(PlayerName::Neutral) => return Ok(PlayerId::NEUTRAL),
            PlayerRef::Named(PlayerName::Enemy) => {
                return players.enemies_of(PLAYER).next().ok_or_else(|| mlua::Error::runtime("the player has no enemy"));
            }
            PlayerRef::Id(n) => PlayerId(n.wrapping_sub(1)),
        };
        players.get(id).map(|p| p.id).ok_or_else(|| mlua::Error::runtime(format!("no player {self:?}")))
    }
}

/// A player's id as scripts number it: 0 is the neutral player.
fn script_id(id: PlayerId) -> u8 {
    if id == PlayerId::NEUTRAL { 0 } else { id.0 + 1 }
}

/// How one player regards another.
#[derive(Clone, Copy, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum RelationName {
    Ally,
    Neutral,
    Enemy,
}

/// A player of the match.
#[derive(Clone, Debug, Serialize, JsonSchema)]
struct PlayerInfo {
    id: u8,
    faction: PlayableFaction,
    /// The general's id.
    general: Option<String>,
    /// Players with the same team are allies.
    team: u8,
    /// The level start point (1-based).
    start: usize,
    /// `#rrggbb`.
    color: String,
    /// The one the game is played as.
    is_local: bool,
    defeated: bool,
}

/// One player of a lineup: who plays and where. Unset fields take the defaults: the faction's
/// classic general, a free start point beside the first teammate's (else far from the other
/// players), the next free colour.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
struct PlayerSpec {
    faction: PlayableFaction,
    /// The general's id, or a unique part of it.
    general: Option<String>,
    team: u8,
    /// The level start point (1-based).
    start: Option<usize>,
    /// Slot in the player colours (1-8).
    color: Option<usize>,
}

/// The level start point (0-based) of a player.
fn start_of(players: &Players, player: PlayerRef) -> mlua::Result<usize> {
    let id = player.id(players)?;
    players.get(id).map(|p| p.start).ok_or_else(|| mlua::Error::runtime("the neutral player has no start point"))
}

/// The lineup `CNC_PLAYERS` asks for, else the one the scenario's `--!players` line does.
fn lineup() -> Result<Option<Vec<PlayerSpec>>, String> {
    let scenario = std::env::var_os("CNC_SCRIPT").and_then(|p| std::fs::read_to_string(p).ok());
    let spec = std::env::var("CNC_PLAYERS").ok().or_else(|| scenario.as_deref().and_then(|s| mode::declared(s, "players")).map(str::to_owned));
    spec.map(|s| parse_lineup(&s)).transpose()
}

/// `faction[.general]:team[@start]`, space or comma separated: `eu:1 gla.toxin:2 apa:1@4`.
fn parse_lineup(spec: &str) -> Result<Vec<PlayerSpec>, String> {
    spec.split([' ', ',']).filter(|p| !p.is_empty()).map(parse_player).collect()
}

fn parse_player(text: &str) -> Result<PlayerSpec, String> {
    let bad = || format!("{text:?}: a player is faction[.general]:team[@start]");
    let (who, place) = text.split_once(':').ok_or_else(bad)?;
    let (faction, general) = match who.split_once('.') {
        Some((f, g)) => (f, Some(g.to_owned())),
        None => (who, None),
    };
    let (team, start) = match place.split_once('@') {
        Some((t, s)) => (t, Some(s.parse().map_err(|_| bad())?)),
        None => (place, None),
    };
    let faction = PlayableFaction::deserialize(serde::de::value::StrDeserializer::<serde::de::value::Error>::new(faction))
        .map_err(|_| format!("{text:?}: unknown faction {faction:?}"))?;
    Ok(PlayerSpec { faction, general, team: team.parse().map_err(|_| bad())?, start, color: None })
}

/// A faction a player can play.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, JsonSchema)]
enum PlayableFaction {
    #[default]
    #[serde(rename = "eu", alias = "esc")]
    Eu,
    #[serde(rename = "apa")]
    Apa,
    #[serde(rename = "gla")]
    Gla,
}

impl PlayableFaction {
    fn faction(self) -> Faction {
        match self {
            PlayableFaction::Eu => Faction::Eu,
            PlayableFaction::Apa => Faction::Apa,
            PlayableFaction::Gla => Faction::Gla,
        }
    }
}

fn playable(faction: Faction) -> mlua::Result<PlayableFaction> {
    match faction {
        Faction::Eu => Ok(PlayableFaction::Eu),
        Faction::Apa => Ok(PlayableFaction::Apa),
        Faction::Gla => Ok(PlayableFaction::Gla),
        other => Err(mlua::Error::runtime(format!("{} isn't a playable faction", mode::faction_name(other)))),
    }
}

/// A unit id or an array of ids.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(untagged)]
enum Ids {
    One(u32),
    Many(Vec<u32>),
}

impl Ids {
    fn list(self) -> Vec<u32> {
        match self {
            Ids::One(id) => vec![id],
            Ids::Many(ids) => ids,
        }
    }
}

/// Which units `units` returns; every field is optional.
#[derive(Debug, Default, Deserialize, JsonSchema)]
struct UnitFilter {
    /// The owner.
    player: Option<PlayerRef>,
    /// The owner's team.
    team: Option<u8>,
    /// Part of the blueprint id, any case.
    def: Option<String>,
    structure: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

impl Button {
    fn mouse(self) -> MouseButton {
        match self {
            Button::Left => MouseButton::Left,
            Button::Right => MouseButton::Right,
            Button::Middle => MouseButton::Middle,
        }
    }
}

/// A `{ x, z }` ground point or a `{ px, py }` viewport pixel.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(untagged)]
enum Point {
    Ground { x: f32, z: f32 },
    Screen { px: f32, py: f32 },
}

impl Point {
    fn target(self) -> PointerTarget {
        match self {
            Point::Ground { x, z } => PointerTarget::Ground(Vec2::new(x, z)),
            Point::Screen { px, py } => PointerTarget::Screen(Vec2::new(px, py)),
        }
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
struct DragOptions {
    /// Default `left`.
    button: Option<Button>,
    /// Keep the button down at the end.
    hold: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
struct SpawnOptions {
    /// Step a structure off obstacles too.
    clear: Option<bool>,
}

/// Any subset of the camera's focus, distance, yaw and pitch (degrees).
#[derive(Debug, Deserialize, JsonSchema)]
struct CameraView {
    x: Option<f32>,
    z: Option<f32>,
    distance: Option<f32>,
    yaw: Option<f32>,
    pitch: Option<f32>,
}

/// What `ui` does to a HUD node, as the pointer would.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum UiEvent {
    Hover,
    Leave,
    Press,
    Release,
    Click,
    RightClick,
    DoubleClick,
}

impl UiEvent {
    fn name(self) -> &'static str {
        match self {
            UiEvent::Hover => "hover",
            UiEvent::Leave => "leave",
            UiEvent::Press => "press",
            UiEvent::Release => "release",
            UiEvent::Click => "click",
            UiEvent::RightClick => "right_click",
            UiEvent::DoubleClick => "double_click",
        }
    }
}

/// A plane's phase.
#[derive(Clone, Copy, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Flight {
    Parked,
    Takeoff,
    Airborne,
    Landing,
}

/// A garrison's or transport's hatch.
#[derive(Clone, Copy, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Door {
    Closed,
    Opening,
    Open,
    Closing,
}

/// A unit as scripts see it. Fields that don't apply to it are nil.
#[derive(Clone, Debug, Serialize, JsonSchema)]
struct UnitInfo {
    id: u32,
    /// The blueprint's short name.
    def: String,
    /// The owner's id; 0 for the neutral player.
    player: u8,
    /// The owner's team; 0 for the neutral player.
    team: u8,
    x: f32,
    y: f32,
    z: f32,
    /// Degrees about +Y, 0 facing -Z (as `spawn` takes it).
    yaw: f32,
    hp: f32,
    max_hp: f32,
    structure: bool,
    producer: bool,
    builder: bool,
    selected: bool,
    /// Whether it has somewhere to go, including a unit that stepped out of someone's way and is
    /// about to go back.
    moving: bool,
    /// Rounds left in a magazine.
    ammo: Option<u32>,
    flight: Option<Flight>,
    /// How many are inside a garrison.
    occupants: Option<u32>,
    garrisoned: bool,
    /// Veterancy level.
    level: u32,
    /// Inside a tunnel network.
    in_tunnel: bool,
    /// Items a producer has queued.
    queue: u32,
    /// Weapon volleys fired.
    shots: u32,
    door: Option<Door>,
    /// A helicopter's height above the ground.
    altitude: Option<f32>,
    /// Stepping into a garrison or transport.
    boarding: bool,
    /// Stepping out of one.
    exiting: bool,
    /// The unit it is attacking.
    target: Option<u32>,
    /// The players (ids) that currently see it, themselves or through an ally's eyes.
    seen_by: Vec<u8>,
    /// Construction progress 0..1, until finished.
    progress: Option<f32>,
    /// What a harvester carries.
    load: Option<f32>,
    /// Its model as drawn.
    visual: Option<Visual>,
}

/// A unit's model as drawn.
#[derive(Clone, Debug, Serialize, JsonSchema)]
struct Visual {
    /// The clip playing.
    clip: Option<String>,
    /// What the clip playing is for.
    role: Option<ClipUse>,
    /// Whether any part is skinned to the skeleton.
    skinned: bool,
    /// Whether every opaque part has a diffuse texture.
    textured: bool,
    /// Degrees like the unit's `yaw`: where the skeleton's body joint (`Chassis`, `Hips`) turns
    /// the model's forward.
    body_yaw: Option<f32>,
    /// Degrees like the unit's `yaw`: where an infantry weapon points, magazine to muzzle.
    aim_yaw: Option<f32>,
    /// Meshes drawn.
    parts: u32,
    /// How a structure under construction is drawn.
    site: Option<SiteLook>,
    /// Metres the model is sunk into the ground (a rising structure).
    sunk: f32,
    /// Whether the cargo a harvester carries on its own bones (the EU helicopter's crate, its
    /// `Crate*` joints) is drawn; `nil` for models without one.
    cargo: Option<bool>,
}

/// How a structure under construction is drawn.
#[derive(Clone, Copy, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum SiteLook {
    /// Placed, not started: the structure's ghost.
    Ghost,
    /// Its build rig.
    Rig,
    /// Its own model, rising out of the ground (no build rig).
    Rising,
}

/// What an animation clip is for.
#[derive(Clone, Copy, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ClipUse {
    Idle,
    Move,
    Attack,
    Hit,
    Death,
    Build,
    Other,
}

impl From<ClipRole> for ClipUse {
    fn from(role: ClipRole) -> Self {
        match role {
            ClipRole::Idle => ClipUse::Idle,
            ClipRole::Move => ClipUse::Move,
            ClipRole::Attack => ClipUse::Attack,
            ClipRole::Hit => ClipUse::Hit,
            ClipRole::Death => ClipUse::Death,
            ClipRole::Build => ClipUse::Build,
            ClipRole::Other => ClipUse::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum BlueprintKind {
    Vehicle,
    Aircraft,
    Infantry,
    Squad,
    Structure,
    Projectile,
    Other,
}

/// A unit or structure blueprint.
#[derive(Clone, Debug, Serialize, JsonSchema)]
struct Blueprint {
    /// Short name.
    def: String,
    kind: BlueprintKind,
    /// The data's unit type (`CommandCenter`, `Construction`, `ResourceDepot`, ...).
    #[serde(rename = "type")]
    unit_type: Option<String>,
    cost: i64,
    /// Whether it has a model.
    art: bool,
    /// Whether a weapon fires on its own.
    armed: bool,
    speed: f32,
    hovering: bool,
    fixed_wing: bool,
    airfield: bool,
    harvester: bool,
    /// Whether the model (every member, for a squad) has animation clips.
    animated: bool,
    /// Short names on its build list.
    builds: Vec<String>,
}

#[derive(Clone, Copy, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ResourceKind {
    Supply,
    Oil,
}

/// A resource node or oil well on the map.
#[derive(Clone, Debug, Serialize, JsonSchema)]
struct Resource {
    kind: ResourceKind,
    def: String,
    x: f32,
    z: f32,
}

/// Something the level gives a start point.
#[derive(Clone, Debug, Serialize, JsonSchema)]
struct StartObject {
    def: String,
    x: f32,
    z: f32,
    /// Degrees.
    yaw: f32,
}

/// A player role the level's description lists for a start point.
#[derive(Clone, Debug, Serialize, JsonSchema)]
struct RoleInfo {
    name: String,
    /// e.g. `Skirmish_AI`.
    role: String,
    /// The start point (1-based).
    start: usize,
}

/// An oil well.
#[derive(Clone, Debug, Serialize, JsonSchema)]
struct OilWellInfo {
    x: f32,
    z: f32,
    oil: i64,
    /// No derrick on it.
    free: bool,
}

/// A destructible tree of the level.
#[derive(Clone, Debug, Serialize, JsonSchema)]
struct TreeInfo {
    x: f32,
    z: f32,
    /// Its blueprint's short name, e.g. `afri_cf_tree_palm_01`.
    def: String,
    state: TreeState,
}

#[derive(Clone, Copy, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum TreeState {
    Standing,
    Falling,
    Down,
}

/// A cash popup: its centre in pixels and its amount.
#[derive(Clone, Debug, Serialize, JsonSchema)]
struct Popup {
    x: f32,
    y: f32,
    amount: i64,
}

/// The camera as it is.
#[derive(Clone, Debug, Serialize, JsonSchema)]
struct CameraState {
    x: f32,
    z: f32,
    distance: f32,
    /// Degrees.
    pitch: f32,
    /// Degrees.
    yaw: f32,
}

#[derive(Clone, Copy, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum PlacementReason {
    Blocked,
    NoOilWell,
    Unaffordable,
}

/// What exactly is in the way.
#[derive(Clone, Copy, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum PlacementDetail {
    Unknown,
    NoOilWell,
    OffMap,
    Cliff,
    Water,
    Structure,
    Obstacle,
    EnemyUnit,
    Unaffordable,
}

/// The structure being placed.
#[derive(Clone, Debug, Serialize, JsonSchema)]
struct PlacementInfo {
    def: String,
    valid: bool,
    /// Why it can't go there.
    reason: Option<PlacementReason>,
    /// What exactly stops it.
    detail: Option<PlacementDetail>,
    cells: u32,
    blocked: u32,
}

fn key_code(name: &str) -> mlua::Result<KeyCode> {
    let lower = name.to_ascii_lowercase();
    let code = match lower.as_str() {
        "shift" => KeyCode::ShiftLeft,
        "ctrl" | "control" => KeyCode::ControlLeft,
        "alt" => KeyCode::AltLeft,
        "esc" | "escape" => KeyCode::Escape,
        "space" => KeyCode::Space,
        "enter" => KeyCode::Enter,
        "home" => KeyCode::Home,
        _ => {
            let normalized = match name.chars().collect::<Vec<_>>()[..] {
                [c] if c.is_ascii_alphabetic() => format!("Key{}", c.to_ascii_uppercase()),
                [c] if c.is_ascii_digit() => format!("Digit{c}"),
                _ => name.to_owned(),
            };
            KeyCode::deserialize(serde::de::value::StrDeserializer::<serde::de::value::Error>::new(&normalized))
                .map_err(|_| mlua::Error::runtime(format!("unknown key {name:?}")))?
        }
    };
    Ok(code)
}

#[derive(Default)]
struct Shared {
    frame: Frame,
    /// The nav grid, lent to the script while it runs.
    nav: Option<Nav>,
    ops: Vec<Op>,
    /// Next script unit id.
    next_id: u32,
    players: Players,
}

/// What scripts can ask about the data and the map, gathered once.
#[derive(Default)]
struct Info {
    blueprints: HashMap<Faction, Vec<Blueprint>>,
    /// Every blueprint by short name.
    all: HashMap<String, Blueprint>,
    resources: Vec<Resource>,
    /// Objects the level gives each start point.
    start_objects: Vec<(usize, StartObject)>,
    roles: Vec<RoleInfo>,
    generals: Vec<(Option<Faction>, String)>,
}

fn short(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

impl Info {
    fn gather(world: &World) -> Info {
        let data = world.resource::<GameData>();
        let ant = world.get_resource::<Ant>().and_then(|a| a.0.as_ref());
        let animated =
            |d: &crate::blueprint::UnitDef| d.art_path.as_deref().is_some_and(|art| ant.is_none_or(|ant| !rig_clips(ant, art, Some(d)).is_empty()));
        let view = |d: &crate::blueprint::UnitDef| {
            let members: Vec<&crate::blueprint::UnitDef> = d.squad.iter().filter_map(|m| data.catalog.unit(&m.unit)).collect();
            let movement = d.movement.as_ref();
            Blueprint {
                def: short(&d.id).to_owned(),
                kind: match d.kind {
                    UnitKind::Vehicle => BlueprintKind::Vehicle,
                    UnitKind::Aircraft => BlueprintKind::Aircraft,
                    UnitKind::Infantry => BlueprintKind::Infantry,
                    UnitKind::Squad => BlueprintKind::Squad,
                    UnitKind::Structure => BlueprintKind::Structure,
                    UnitKind::Projectile => BlueprintKind::Projectile,
                    UnitKind::Other => BlueprintKind::Other,
                },
                unit_type: d.unit_type.clone(),
                cost: d.cost.gold,
                art: d.art_path.is_some(),
                armed: d.weapons.iter().any(|w| w.rate_of_fire < 1000.0),
                speed: movement.map_or(0.0, |m| m.speed),
                hovering: movement.is_some_and(|m| m.locomotion == "Hovering"),
                fixed_wing: d.fixed_wing,
                airfield: d.airfield,
                harvester: d.harvester.is_some() || members.iter().any(|m| m.harvester.is_some()),
                animated: if d.squad.is_empty() { animated(d) } else { members.len() == d.squad.len() && members.iter().all(|m| animated(m)) },
                builds: d.production.iter().flat_map(|p| &p.build_list).map(|e| short(&e.product).to_owned()).collect(),
            }
        };
        let blueprints =
            data.catalog.factions.iter().map(|f| (f.faction, f.units.iter().filter_map(|id| data.catalog.unit(id)).map(view).collect())).collect();
        let all = data.catalog.units.values().map(|d| (short(&d.id).to_owned(), view(d))).collect();
        let mut resources = Vec::new();
        let mut start_objects = Vec::new();
        for l in &data.level.landmarks {
            let Some(def) = data.catalog.unit(&l.blueprint) else { continue };
            let (def_name, at) = (short(&def.id).to_owned(), l.position.xz());
            if let Some(owner) = l.owner {
                let yaw = l.rotation.to_euler(EulerRot::YXZ).0.to_degrees();
                start_objects.push((owner, StartObject { def: def_name, x: at.x, z: at.y, yaw }));
            } else if def.harvestable.is_some() {
                resources.push(Resource { kind: ResourceKind::Supply, def: def_name, x: at.x, z: at.y });
            } else if def.oil_supply.is_some() {
                resources.push(Resource { kind: ResourceKind::Oil, def: def_name, x: at.x, z: at.y });
            }
        }
        let generals = data.catalog.generals.iter().map(|g| (g.faction, g.id.clone())).collect();
        let level = &world.resource::<super::ViewData>().level;
        let roles = level.roles.iter().map(|r| RoleInfo { name: r.name.clone(), role: r.role.clone(), start: r.start + 1 }).collect();
        Info { blueprints, all, resources, start_objects, roles, generals }
    }
}

struct Runtime {
    _lua: Lua,
    thread: Thread,
    shared: Rc<RefCell<Shared>>,
    wait: Option<Wait>,
    done: bool,
    /// Frames left before exiting after `quit()`, so screenshots finish saving.
    quitting: Option<u32>,
    /// Screenshots waiting to be taken: Bevy captures one per render target per frame.
    shots: std::collections::VecDeque<String>,
    ids: HashMap<Entity, u32>,
    entities: HashMap<u32, Entity>,
    /// A mode script: its commands run at once, as the match's setup before the first tick.
    mode: bool,
    /// Script ids of units whose `Spawn` command hasn't run yet.
    spawning: std::collections::HashSet<u32>,
    /// Ops held back until the units they name have been spawned, in order.
    deferred: Vec<Op>,
    spawned: bevy::ecs::message::MessageCursor<Spawned>,
}

/// Arguments of the script functions, in order.
mod args {
    use super::*;

    #[derive(JsonSchema)]
    #[expect(dead_code, reason = "declares a function defined in Luau")]
    pub struct Seconds {
        pub seconds: f32,
    }

    #[derive(JsonSchema)]
    #[expect(dead_code, reason = "declares a function defined in Luau")]
    pub struct Frames {
        pub n: u32,
    }

    #[derive(JsonSchema)]
    #[expect(dead_code, reason = "declares a function defined in Luau")]
    pub struct Ticks {
        pub n: u32,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Units {
        pub ids: Ids,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Unit {
        pub id: u32,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct UnitsAt {
        pub ids: Ids,
        pub x: f32,
        pub z: f32,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct UnitsOnto {
        pub ids: Ids,
        pub target: u32,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Container {
        pub container: u32,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct SetHp {
        pub id: u32,
        pub hp: f32,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct SetSupply {
        /// A ground point; the resource node nearest to it is set.
        pub x: f32,
        pub z: f32,
        /// Resources left, clamped to the node's `MaxResources`.
        pub amount: f32,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Enqueue {
        pub producer: u32,
        /// Blueprint id or short name.
        pub def: String,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Build {
        pub builder: u32,
        /// The end of the structure's blueprint id.
        pub def: String,
        pub x: f32,
        pub z: f32,
        /// Degrees.
        pub yaw: Option<f32>,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Research {
        pub structure: u32,
        /// Part of the upgrade's id.
        pub upgrade: String,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Tunnel {
        pub ids: Ids,
        pub tunnel: u32,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Deploy {
        pub aircraft: u32,
        /// Part of the squad's id.
        pub squad: String,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Experience {
        pub ids: Ids,
        pub xp: i64,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Spawn {
        pub player: PlayerRef,
        /// The blueprint's short name, or the end of its id.
        pub def: String,
        pub x: f32,
        pub z: f32,
        /// Degrees.
        pub yaw: Option<f32>,
        pub options: Option<SpawnOptions>,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Airfield {
        pub airfield: u32,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Player {
        pub player: PlayerRef,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Pair {
        pub a: PlayerRef,
        pub b: PlayerRef,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct SetCredits {
        pub player: PlayerRef,
        pub amount: i64,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct AddPlayer {
        pub player: PlayerSpec,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Faction {
        pub faction: PlayableFaction,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Name {
        pub name: String,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Offset {
        pub x: f32,
        pub z: f32,
        /// Degrees.
        pub yaw: f32,
        pub ahead: f32,
        pub right: f32,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Power {
        /// HUD slot, 0-based.
        pub slot: u32,
        pub x: f32,
        pub z: f32,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Camera {
        pub view: CameraView,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Path {
        pub path: String,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Speed {
        pub multiplier: f32,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Group {
        /// 0-based; 9 is the `0` key.
        pub index: u32,
        pub ids: Ids,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Ui {
        pub event: UiEvent,
        pub name: String,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Ground {
        pub x: f32,
        pub z: f32,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Pixel {
        pub px: f32,
        pub py: f32,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct MouseButton {
        /// Default `left`.
        pub button: Option<Button>,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Drag {
        pub from: Point,
        pub to: Point,
        pub options: Option<DragOptions>,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Key {
        /// A Bevy `KeyCode` name (`"KeyA"`, `"Digit1"`, `"ShiftLeft"`) or `"shift"`, `"ctrl"`,
        /// `"alt"`, `"esc"`, a letter or a digit.
        pub name: String,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Wheel {
        /// Positive zooms in.
        pub notches: f32,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct UnitsFilter {
        pub filter: Option<UnitFilter>,
    }

    #[derive(Deserialize, JsonSchema)]
    pub struct Passable {
        pub x: f32,
        pub z: f32,
        /// Default 0.
        pub radius: Option<f32>,
    }
}

/// The script API: installs the globals into a script's Lua, or declares them for
/// `types/script.d.luau`. Mode scripts can `add_player`; scenario scripts can't.
fn api(f: &mut Functions, shared: &Rc<RefCell<Shared>>, info: &Rc<Info>, mode: bool) -> mlua::Result<()> {
    // An order recorded for the end of the frame.
    macro_rules! order {
        ($name:literal, $doc:literal, |$a:ident: $args:ty| $op:expr) => {{
            let s = shared.clone();
            f.function($name, $doc, move |_, $a: $args| {
                s.borrow_mut().ops.push($op);
                Ok(())
            })?;
        }};
    }
    // A query of the frame's state.
    macro_rules! query {
        ($name:literal, $doc:literal, |$s:ident, $a:ident: $args:ty| $body:expr) => {{
            let sh = shared.clone();
            f.function($name, $doc, move |_, $a: $args| {
                let $s = sh.borrow();
                Ok($body)
            })?;
        }};
    }
    // Emulated input: a helper behind a Luau wrapper that waits for it.
    macro_rules! input {
        ($name:literal, $doc:literal, |$a:ident: $args:ty| $frames:expr) => {{
            let s = shared.clone();
            f.hidden(concat!("__", $name), move |_, $a: $args| {
                s.borrow_mut().ops.push(Op::Input($frames));
                Ok(())
            })?;
            f.declare::<$args, ()>($name, $doc);
        }};
    }

    f.declare::<args::Seconds, ()>("wait", "Suspends the script for game seconds: the simulation ticks they span (30 a second).");
    f.declare::<args::Ticks, ()>("ticks", "Suspends the script for simulation ticks (30 a game second).");
    f.declare::<args::Frames, ()>(
        "frames",
        "Suspends the script for rendered frames, however many ticks they span: headless runs simulate one tick per frame and draw every frame while it waits (see scenarios/README.md); a real-time run may draw several frames per tick.",
    );
    query!("now", "Game seconds since start: the ticks simulated so far, at 30 a second.", |s, _no_args: ()| (s.frame.time,));
    query!("units", "The units matching `filter`.", |s, a: args::UnitsFilter| {
        let filter = a.filter.unwrap_or_default();
        let owner = filter.player.map(|p| p.id(&s.players)).transpose()?;
        let def = filter.def.map(|d| d.to_ascii_lowercase());
        let found: Vec<UnitInfo> = s
            .frame
            .units
            .iter()
            .filter(|u| {
                owner.is_none_or(|o| u.team == o)
                    && filter.team.is_none_or(|t| s.players.get(u.team).is_some_and(|p| p.team == t))
                    && def.as_ref().is_none_or(|d| u.def.to_ascii_lowercase().contains(d.as_str()))
                    && filter.structure.is_none_or(|st| u.structure == st)
            })
            .map(|u| u.info(&s.players))
            .collect();
        (found,)
    });
    query!("unit", "One unit, while it exists.", |s, a: args::Unit| (s.frame.units.iter().find(|u| u.id == a.id).map(|u| u.info(&s.players)),));
    query!("oil_wells", "The map's oil wells.", |s, _no_args: ()| {
        let wells: Vec<OilWellInfo> = s.frame.wells.iter().map(|&(p, oil, free)| OilWellInfo { x: p.x, z: p.z, oil, free }).collect();
        (wells,)
    });
    query!("trees", "The level's destructible trees, standing, falling or down.", |s, _no_args: ()| (s.frame.trees.clone(),));
    query!("passable", "Whether the nav grid lets a unit of `radius` stand at a ground point.", |s, a: args::Passable| {
        (s.nav.as_ref().is_some_and(|nav| nav.passable(Vec2n::from_vec2(Vec2::new(a.x, a.z)), Num::from_f32(a.radius.unwrap_or(0.0)))),)
    });
    query!("start", "A player's start position and facing (toward the map centre): `x, z, yaw` (degrees).", |s, a: args::Player| {
        let p = s.frame.starts.get(start_of(&s.players, a.player)?).copied().unwrap_or_default();
        (p.x, p.z, mode::start_yaw(p))
    });
    query!(
        "start_view",
        "The yaw (degrees) that turns a structure to the player's start camera, the way the game's structures are modelled to be seen.",
        |s, a: args::Player| (mode::facing_view_yaw(s.frame.views.get(start_of(&s.players, a.player)?).copied().unwrap_or(Vec3::NEG_Z)),)
    );
    query!("start_count", "How many start points the level has.", |s, _no_args: ()| (s.frame.starts.len() as u32,));
    f.function("offset", "The point `ahead` metres in front of and `right` metres to the right of `x, z` facing `yaw`.", |_, a: args::Offset| {
        let p = mode::offset(Vec2::new(a.x, a.z), a.yaw, a.ahead, a.right);
        Ok((p.x, p.y))
    })?;
    query!("credits", "A player's money.", |s, a: args::Player| (s.frame.credits[a.player.id(&s.players)?.index()],));
    {
        let s = shared.clone();
        f.function("set_credits", "Sets a player's money.", move |_, a: args::SetCredits| {
            let mut shared = s.borrow_mut();
            let id = a.player.id(&shared.players)?;
            shared.ops.push(Op::SetCredits(id, a.amount));
            Ok(())
        })?;
    }
    query!("players", "The match's players, by id.", |s, _no_args: ()| {
        let list: Vec<PlayerInfo> = s
            .players
            .iter()
            .map(|p| {
                let [r, g, b] = s.players.color(p.id);
                Ok(PlayerInfo {
                    id: script_id(p.id),
                    faction: playable(p.faction)?,
                    general: p.general.as_deref().map(|g| short(g).to_owned()),
                    team: p.team,
                    start: p.start + 1,
                    color: format!("#{r:02x}{g:02x}{b:02x}"),
                    is_local: p.id == PLAYER,
                    defeated: s.frame.defeated[p.id.index()],
                })
            })
            .collect::<mlua::Result<_>>()?;
        (list,)
    });
    query!("relation", "How player `a` regards player `b`.", |s, a: args::Pair| {
        let relation = match s.players.relation(a.a.id(&s.players)?, a.b.id(&s.players)?) {
            Relation::Ally => RelationName::Ally,
            Relation::Neutral => RelationName::Neutral,
            Relation::Enemy => RelationName::Enemy,
        };
        (relation,)
    });
    query!("allies", "The other players of the player's team, by id.", |s, a: args::Player| {
        (s.players.allies_of(a.player.id(&s.players)?).map(script_id).collect::<Vec<_>>(),)
    });
    query!("enemies", "The player's enemies, by id.", |s, a: args::Player| {
        (s.players.enemies_of(a.player.id(&s.players)?).map(script_id).collect::<Vec<_>>(),)
    });
    {
        let s = shared.clone();
        f.function("faction", "A player's faction.", move |_, a: args::Player| {
            let shared = s.borrow();
            Ok((playable(shared.players.faction(a.player.id(&shared.players)?))?,))
        })?;
    }
    {
        let (s, inf) = (shared.clone(), info.clone());
        f.function("general", "A player's general's id.", move |_, a: args::Player| {
            let shared = s.borrow();
            let id = a.player.id(&shared.players)?;
            let Some(player) = shared.players.get(id) else { return Ok((None,)) };
            let classic = || {
                inf.generals.iter().filter(|(f, _)| *f == Some(player.faction)).map(|(_, id)| id).min_by_key(|id| !id.contains("classic")).cloned()
            };
            Ok((player.general.clone().or_else(classic).map(|id| short(&id).to_owned()),))
        })?;
    }
    f.function(
        "lineup",
        "The players asked for by `CNC_PLAYERS` (or a scenario's `--!players` line), e.g. `eu:1 gla:2 apa:1@3`: `faction[.general]:team[@start]` each; nil if none was.",
        |_, _: ()| Ok((lineup().map_err(mlua::Error::runtime)?,)),
    )?;
    {
        let (s, inf) = (shared.clone(), info.clone());
        f.function("add_player", "Mode scripts: adds a player to the match and returns its id.", move |_, a: args::AddPlayer| {
            if !mode {
                return Err(mlua::Error::runtime("add_player is for mode scripts; the players are set up before a scenario starts"));
            }
            let spec = a.player;
            let faction = spec.faction.faction();
            let general = match spec.general {
                None => None,
                Some(want) => {
                    let found: Vec<&String> = inf
                        .generals
                        .iter()
                        .filter(|(f, id)| *f == Some(faction) && (id == &want || short(id).contains(want.as_str())))
                        .map(|(_, id)| id)
                        .collect();
                    match found[..] {
                        [id] => Some(id.clone()),
                        [] => return Err(mlua::Error::runtime(format!("no {} general matches {want:?}", mode::faction_name(faction)))),
                        _ => return Err(mlua::Error::runtime(format!("{want:?} matches several generals: {found:?}"))),
                    }
                }
            };
            let mut shared = s.borrow_mut();
            let starts: Vec<Vec2n> = shared.frame.starts.iter().map(|p| Vec2n::from_vec2(p.xz())).collect();
            let players = &mut shared.players;
            let start = match spec.start {
                Some(n) if (1..=starts.len()).contains(&n) => n - 1,
                Some(n) => return Err(mlua::Error::runtime(format!("start point {n}: the level has {}", starts.len()))),
                None => players
                    .pick_start(&starts, spec.team)
                    .ok_or_else(|| mlua::Error::runtime(format!("no free start point: the level has {}", starts.len())))?,
            };
            let color = spec.color.map(|c| c.saturating_sub(1));
            let id = players.add(faction, general, spec.team, start, color).ok_or_else(|| mlua::Error::runtime("the match is full"))?;
            Ok((script_id(id),))
        })?;
    }
    {
        let inf = info.clone();
        f.function("blueprints", "The faction's units and structures.", move |_, a: args::Faction| {
            Ok((inf.blueprints.get(&a.faction.faction()).cloned().unwrap_or_default(),))
        })?;
        let inf = info.clone();
        f.function("blueprint", "Any blueprint by short name.", move |_, a: args::Name| Ok((inf.all.get(&a.name).cloned(),)))?;
        let inf = info.clone();
        f.function("resources", "The map's resource nodes and oil wells.", move |_, _: ()| Ok((inf.resources.clone(),)))?;
        let inf = info.clone();
        let inf2 = info.clone();
        f.function("roles", "The player roles the level's description lists, by start point.", move |_, _: ()| Ok((inf2.roles.clone(),)))?;
        let s = shared.clone();
        f.function("start_objects", "What the level gives the player's start point (`OwnedBy`).", move |_, a: args::Player| {
            let index = start_of(&s.borrow().players, a.player)?;
            Ok((inf.start_objects.iter().filter(|(owner, _)| *owner == index).map(|(_, o)| o.clone()).collect::<Vec<_>>(),))
        })?;
    }
    order!(
        "move",
        "Moves units to a point through the player's orders: planes take off for it and a group moves as one, each unit keeping its place in it.",
        |a: args::UnitsAt| Op::Move(a.ids.list(), Vec2::new(a.x, a.z))
    );
    order!("attack", "Attacks a unit.", |a: args::UnitsOnto| Op::Attack(a.ids.list(), a.target));
    order!("select", "Selects exactly these units.", |a: args::Units| Op::Select(a.ids.list()));
    order!("enter", "Garrisons a structure, boards a transport, or sends planes back to an airfield.", |a: args::UnitsOnto| Op::Enter(
        a.ids.list(),
        a.target
    ));
    order!("load", "Boards a transport (as `enter`).", |a: args::UnitsOnto| Op::Enter(a.ids.list(), a.target));
    order!("repair", "Repairs a unit or structure.", |a: args::UnitsOnto| Op::Repair(a.ids.list(), a.target));
    order!("evacuate", "Lets everyone out of a garrison or transport.", |a: args::Container| Op::Evacuate(a.container));
    order!("unload", "Lets everyone out of a transport (as `evacuate`).", |a: args::Container| Op::Evacuate(a.container));
    order!("set_hp", "Sets a unit's health, to stage damage for a test.", |a: args::SetHp| Op::SetHp(a.id, a.hp));
    order!("set_supply", "Sets what the resource node nearest to a ground point has left.", |a: args::SetSupply| Op::SetSupply(
        Vec2::new(a.x, a.z),
        a.amount
    ));
    order!("enqueue", "Queues a unit at a production structure.", |a: args::Enqueue| Op::Enqueue(a.producer, a.def));
    order!("build", "Founds a structure with a construction unit.", |a: args::Build| Op::Build(
        a.builder,
        a.def,
        Vec2::new(a.x, a.z),
        a.yaw.unwrap_or(0.0)
    ));
    order!("research", "Researches an upgrade at a structure.", |a: args::Research| Op::Research(a.structure, a.upgrade));
    order!("enter_tunnel", "Into a side's tunnel network.", |a: args::Tunnel| Op::EnterTunnel(a.ids.list(), a.tunnel));
    order!("exit_tunnel", "Out of the network at one of its tunnels.", |a: args::Tunnel| Op::ExitTunnel(a.ids.list(), a.tunnel));
    order!("deploy", "Forward-deploys a listed squad from an aircraft.", |a: args::Deploy| Op::Deploy(a.aircraft, a.squad));
    order!("experience", "Credits units with experience, as if they had made kills.", |a: args::Experience| Op::Experience(a.ids.list(), a.xp));
    {
        let s = shared.clone();
        f.function(
            "spawn",
            "Places a unit or finished structure, working at once (nav obstacle, production and rally point, economy); returns its id, live from the next frame.\nUnits step off obstacles to the nearest free spot; structures stay where they are put unless `clear` is set.\nA squad places each member at its formation slot and returns the leader's id; one with a build list (GLA's workers) is placed whole.",
            move |_, a: args::Spawn| {
                let mut shared = s.borrow_mut();
                let id = shared.next_id;
                shared.next_id += 1;
                let clear = a.options.and_then(|o| o.clear).unwrap_or(false);
                let owner = a.player.id(&shared.players)?;
                shared.ops.push(Op::Spawn(id, owner, a.def, Vec2::new(a.x, a.z), a.yaw.unwrap_or(0.0), clear));
                Ok((id,))
            },
        )?;
    }
    order!("park", "A plane on each free parking place of an airfield.", |a: args::Airfield| Op::Park(a.airfield));
    order!("remove", "Takes units off the map at once (no death).", |a: args::Units| Op::Remove(a.ids.list()));
    order!("power", "Fires the player's power in a HUD slot at a point.", |a: args::Power| Op::Power(a.slot, Vec2::new(a.x, a.z)));
    order!("camera", "Moves the camera.", |a: args::Camera| Op::Camera {
        x: a.view.x,
        z: a.view.z,
        distance: a.view.distance,
        yaw: a.view.yaw,
        pitch: a.view.pitch
    });
    order!("screenshot", "Captures the next frame to a PNG; headless runs first let the picture settle, with game time paused.", |a: args::Path| {
        Op::Screenshot(a.path)
    });
    order!("speed", "Sets the game speed.", |a: args::Speed| Op::Speed(a.multiplier));
    {
        let s = shared.clone();
        f.function("surrender", "Surrenders a player.", move |_, a: args::Player| {
            let mut shared = s.borrow_mut();
            let id = a.player.id(&shared.players)?;
            shared.ops.push(Op::Surrender(id));
            Ok(())
        })?;
    }
    order!("quit", "Exits once pending screenshots are saved.", |_a: ()| Op::Quit);
    order!("group", "Binds a control group to units.", |a: args::Group| Op::Group(a.index as usize, a.ids.list()));
    order!(
        "ui",
        "Acts on the HUD node named `name` as the pointer would. Hover and press hold the node's state art in that state until leave/release.",
        |a: args::Ui| Op::Ui(a.event.name().to_owned(), a.name)
    );
    input!("cursor", "Moves the pointer over a ground point and waits until the game has seen it.", |a: args::Ground| vec![vec![Emulated::Move(
        PointerTarget::Ground(Vec2::new(a.x, a.z))
    )]]);
    input!("cursor_screen", "Moves the pointer to a viewport pixel (top-left origin).", |a: args::Pixel| vec![vec![Emulated::Move(
        PointerTarget::Screen(Vec2::new(a.px, a.py))
    )]]);
    input!("click", "Clicks a mouse button. Two clicks in a row make a double click.", |a: args::MouseButton| {
        let b = a.button.unwrap_or_default().mouse();
        vec![vec![Emulated::Button(b, ButtonState::Pressed)], vec![Emulated::Button(b, ButtonState::Released)]]
    });
    input!("press", "Presses a mouse button.", |a: args::MouseButton| vec![vec![Emulated::Button(
        a.button.unwrap_or_default().mouse(),
        ButtonState::Pressed
    )]]);
    input!("release", "Releases a mouse button.", |a: args::MouseButton| vec![vec![Emulated::Button(
        a.button.unwrap_or_default().mouse(),
        ButtonState::Released
    )]]);
    input!("drag", "Drags from one point to another; the button is released at the end unless `hold` is set.", |a: args::Drag| {
        let options = a.options.unwrap_or_default();
        let b = options.button.unwrap_or_default().mouse();
        let (from, to) = (a.from.target(), a.to.target());
        // A press, then the pointer travels over several frames, like a hand would.
        const STEPS: usize = 8;
        let mut frames = vec![vec![Emulated::Move(from)], vec![Emulated::Button(b, ButtonState::Pressed)]];
        frames.extend((1..=STEPS).map(|i| vec![Emulated::Move(from.lerp(to, i as f32 / STEPS as f32))]));
        if options.hold != Some(true) {
            frames.push(vec![Emulated::Button(b, ButtonState::Released)]);
        }
        frames
    });
    {
        let s = shared.clone();
        f.hidden("__key_down", move |_, a: args::Key| {
            s.borrow_mut().ops.push(Op::Input(vec![vec![Emulated::Key(key_code(&a.name)?, ButtonState::Pressed)]]));
            Ok(())
        })?;
        let s = shared.clone();
        f.hidden("__key_up", move |_, a: args::Key| {
            s.borrow_mut().ops.push(Op::Input(vec![vec![Emulated::Key(key_code(&a.name)?, ButtonState::Released)]]));
            Ok(())
        })?;
        f.declare::<args::Key, ()>("key_down", "Presses a key.");
        f.declare::<args::Key, ()>("key_up", "Releases a key.");
        f.declare::<args::Key, ()>("key", "Presses and releases a key.");
    }
    input!("wheel", "Turns the mouse wheel.", |a: args::Wheel| vec![vec![Emulated::Wheel(a.notches)]]);
    query!("camera_state", "The camera as it is.", |s, _no_args: ()| {
        let (focus, distance, pitch, yaw) = s.frame.camera;
        (CameraState { x: focus.x, z: focus.z, distance, pitch, yaw },)
    });
    query!("placement", "The structure being placed, if any.", |s, _no_args: ()| {
        let placement = s.frame.placement.clone().map(|(def, error, cells, blocked)| PlacementInfo {
            def,
            valid: error.is_none(),
            reason: error.map(|e| match e {
                PlacementError::NoOilWell => PlacementReason::NoOilWell,
                PlacementError::Unaffordable => PlacementReason::Unaffordable,
                _ => PlacementReason::Blocked,
            }),
            detail: error.map(|e| match e {
                PlacementError::Unknown => PlacementDetail::Unknown,
                PlacementError::NoOilWell => PlacementDetail::NoOilWell,
                PlacementError::OffMap => PlacementDetail::OffMap,
                PlacementError::Cliff => PlacementDetail::Cliff,
                PlacementError::Water => PlacementDetail::Water,
                PlacementError::Structure => PlacementDetail::Structure,
                PlacementError::Obstacle => PlacementDetail::Obstacle,
                PlacementError::EnemyUnit => PlacementDetail::EnemyUnit,
                PlacementError::Unaffordable => PlacementDetail::Unaffordable,
            }),
            cells: cells as u32,
            blocked: blocked as u32,
        });
        (placement,)
    });
    query!("popups", "Cash popups showing: where (pixels, their centre) and how much.", |s, _no_args: ()| {
        let popups: Vec<Popup> = s.frame.popups.iter().map(|(at, amount)| Popup { x: at.x, y: at.y, amount: *amount }).collect();
        (popups,)
    });
    query!("placement_previews", "How many things placement draws (its ghost, cells and power ring): none once it's over.", |s, _no_args: ()| {
        (s.frame.previews as u32,)
    });
    query!("cursor_kind", "The cursor showing, by its file stem (`\"Move\"`, `\"Attack\"`, ...).", |s, _no_args: ()| (s.frame.cursor.clone(),));
    query!("pointer", "The pointer's pixel position, or nil.", |s, _no_args: ()| (s.frame.pointer.map(|p| p.x), s.frame.pointer.map(|p| p.y)));
    f.untyped("log", "Logs its arguments.", "(...: unknown): ()", |_, args| {
        let text: Vec<String> = args.iter().map(|v| v.to_string().unwrap_or_else(|_| format!("<{}>", v.type_name()))).collect();
        info!("script: {}", text.join(" "));
        Ok(())
    })?;
    Ok(())
}

/// The Luau half of the API: waits and the input calls that wait for their input.
const PRELUDE: &str = r#"
function wait(seconds) coroutine.yield("time", seconds) end
function ticks(n) coroutine.yield("ticks", n) end
function frames(n) coroutine.yield("frames", n) end
local function input() coroutine.yield("input", 0) end
function cursor(x, z) __cursor(x, z); input() end
function cursor_screen(px, py) __cursor_screen(px, py); input() end
function click(button) __click(button); input() end
function press(button) __press(button); input() end
function release(button) __release(button); input() end
function drag(from, to, opts) __drag(from, to, opts); input() end
function key_down(name) __key_down(name); input() end
function key_up(name) __key_up(name); input() end
function key(name) __key_down(name); __key_up(name); input() end
function wheel(notches) __wheel(notches); input() end
"#;

/// `types/script.d.luau`.
pub fn definitions() -> String {
    let mut defs = Definitions::default();
    let shared = Rc::new(RefCell::new(Shared::default()));
    let info = Rc::new(Info::default());
    api(&mut Functions::Declare(&mut defs), &shared, &info, true).expect("declaring the script API");
    defs.render(
        "Globals of scenario scripts (`scenarios/`) and mode scripts (`modes/`). Generated by\n`cargo xtask gen-types` from `crates/cnc_script/src/script.rs`; don't edit.\n\nQueries see the state as of the last simulation tick; orders are commands that apply at the\nstart of the next tick. Mode scripts run in one go before the first tick: they can't wait, and\ntheir orders set up the match as they go.",
    )
}

impl Runtime {
    fn new(world: &World, name: &str, source: &str, mode: bool) -> mlua::Result<Runtime> {
        let lua = Lua::new();
        // A mode script adds the players; scenarios play the ones it added.
        let players = if mode { Players::new() } else { world.get_resource::<Players>().cloned().unwrap_or_default() };
        let shared = Rc::new(RefCell::new(Shared { next_id: 1, players, ..Default::default() }));
        let info = Rc::new(Info::gather(world));
        api(&mut Functions::Install(&lua), &shared, &info, mode)?;
        lua.load(PRELUDE).set_name("=prelude").exec()?;
        lua.sandbox(true)?;

        let main: Function = lua.load(source).set_name(format!("@{name}")).into_function()?;
        let thread = lua.create_thread(main)?;
        Ok(Runtime {
            _lua: lua,
            thread,
            shared,
            wait: None,
            done: false,
            quitting: None,
            shots: Default::default(),
            ids: HashMap::new(),
            entities: HashMap::new(),
            mode,
            spawning: Default::default(),
            deferred: Vec::new(),
            spawned: Default::default(),
        })
    }

    fn id(&mut self, e: Entity) -> u32 {
        if let Some(&id) = self.ids.get(&e) {
            return id;
        }
        let id = {
            let mut shared = self.shared.borrow_mut();
            shared.next_id += 1;
            shared.next_id - 1
        };
        self.bind(id, e);
        id
    }

    fn bind(&mut self, id: u32, e: Entity) {
        self.ids.insert(e, id);
        self.entities.insert(id, e);
    }
}

impl UnitView {
    fn info(&self, players: &Players) -> UnitInfo {
        UnitInfo {
            id: self.id,
            def: short(&self.def).to_owned(),
            player: script_id(self.team),
            team: players.get(self.team).map_or(0, |p| p.team),
            x: self.pos.x,
            y: self.pos.y,
            z: self.pos.z,
            yaw: self.yaw,
            hp: self.hp,
            max_hp: self.max_hp,
            structure: self.structure,
            producer: self.producer,
            builder: self.builder,
            selected: self.selected,
            moving: self.moving,
            ammo: self.ammo,
            flight: self.flight,
            occupants: self.occupants.map(|n| n as u32),
            garrisoned: self.garrisoned,
            level: self.level,
            in_tunnel: self.in_tunnel,
            queue: self.queue as u32,
            shots: self.shots,
            door: self.transit.door,
            altitude: self.transit.altitude,
            boarding: self.transit.boarding,
            exiting: self.transit.exiting,
            progress: self.progress,
            load: self.load,
            target: self.target,
            seen_by: self.seen_by.clone(),
            visual: self.visual.clone(),
        }
    }
}

fn run(world: &mut World) {
    let Some(mut rt) = world.remove_non_send::<Runtime>() else { return };
    step(world, &mut rt);
    world.insert_non_send(rt);
}

/// Frames `quit()` waits at most for pending screenshots, and at least after the last one.
const QUIT_SETTLE_CAP: u32 = 600;
const QUIT_SETTLE_MIN: u32 = 10;

fn step(world: &mut World, rt: &mut Runtime) {
    // Every update, whatever the script waits for: the simulation's reports of spawned units
    // last only a few updates, and ops held back for them go out as soon as they can.
    bind_spawned(world, rt);
    apply_ops(world, rt, Vec::new());
    // Accelerated runs (see `pace`) draw every step while waiting for frames or input; a
    // capture, and the script with it, waits until the picture has settled.
    let mut pace = world.resource_mut::<Pace>();
    if matches!(rt.wait, Some(Wait::Frames(_) | Wait::Input { .. })) || rt.quitting.is_some() {
        pace.hold(1);
    }
    if !rt.shots.is_empty() && !pace.capture_ready() {
        return;
    }
    if let Some(path) = rt.shots.pop_front() {
        let shot = world.resource::<ScreenTarget>().screenshot();
        world.spawn(shot).observe(save_to_disk(path));
    }
    // After `quit()`, wait until every screenshot has been captured and saved (screenshot
    // entities are despawned once captured), then a few frames for the save, capped so a
    // stuck capture can't hang the run.
    if let Some(left) = &mut rt.quitting {
        let pending = world.query_filtered::<(), With<bevy::render::view::screenshot::Screenshot>>().iter(world).count();
        *left = left.saturating_sub(1);
        if *left == 0 || (pending == 0 && rt.shots.is_empty() && *left < QUIT_SETTLE_CAP - QUIT_SETTLE_MIN) {
            world.write_message(AppExit::Success);
        }
        return;
    }
    if rt.done {
        return;
    }
    let tick = *world.resource::<SimTick>();
    let time = tick.secs().to_f32();
    match &mut rt.wait {
        Some(Wait::Until(t)) if tick.0 < *t => return,
        Some(Wait::Frames(n)) if *n > 0 => {
            *n -= 1;
            return;
        }
        Some(Wait::Input { .. }) if world.resource::<EmulatedInput>().pending() > 0 => return,
        Some(Wait::Input { settle }) if *settle => {
            *settle = false;
            return;
        }
        _ => rt.wait = None,
    }

    snapshot(world, rt, time);
    rt.shared.borrow_mut().nav = world.remove_resource::<Nav>();
    let result = rt.thread.resume::<MultiValue>(());
    if let Some(nav) = rt.shared.borrow_mut().nav.take() {
        world.insert_resource(nav);
    }
    let ops = std::mem::take(&mut rt.shared.borrow_mut().ops);
    apply_ops(world, rt, ops);
    match result {
        Err(e) => fail(&e.to_string()),
        Ok(yielded) if rt.thread.is_resumable() => {
            let kind = yielded.front().and_then(|v| v.as_string()).map(|s| s.to_string_lossy());
            let amount = match yielded.get(1) {
                Some(Value::Integer(i)) => *i as f32,
                Some(Value::Number(n)) => *n as f32,
                _ => 0.0,
            };
            rt.wait = match kind.as_deref() {
                Some("time") => Some(Wait::Until(tick.0 + crate::ticks(Num::from_f32(amount)))),
                Some("ticks") => Some(Wait::Until(tick.0 + amount.max(0.0) as u64)),
                Some("frames") => Some(Wait::Frames(amount.max(0.0) as u32)),
                Some("input") => Some(Wait::Input { settle: true }),
                _ => None,
            };
        }
        Ok(_) => {
            info!("script finished");
            rt.done = true;
        }
    }
}

fn door(hatch: &Hatch) -> Door {
    match hatch {
        Hatch::Closed => Door::Closed,
        Hatch::Opening { .. } => Door::Opening,
        Hatch::Open { .. } => Door::Open,
        Hatch::Closing { .. } => Door::Closing,
    }
}

/// Each unit's [`Visual`], by unit entity.
fn visuals(world: &mut World) -> HashMap<Entity, Visual> {
    let mut q = world.query_filtered::<
        (&ChildOf, &Children, &Transform, Option<&Rig>, Option<&Animator>, Option<&AnimationPlayer>),
        Or<(With<ModelVisual>, With<BuildRig>, With<SiteGhost>)>,
    >();
    let mut stages = world.query::<&SiteStage>();
    let mut meshes = world.query_filtered::<(), With<Mesh3d>>();
    let mut parts = world.query::<(Option<&MeshMaterial3d<TeamMaterial>>, Has<SkinnedMesh>)>();
    let mut globals = world.query::<&GlobalTransform>();
    let mut names = world.query::<&Name>();
    let (stages, meshes, parts, globals, names) =
        (stages.query(world), meshes.query(world), parts.query(world), globals.query(world), names.query(world));
    let (materials, library) = (world.resource::<Assets<TeamMaterial>>(), world.get_resource::<ModelLibrary>());
    q.iter(world)
        .map(|(parent, children, visual_tf, rig, animator, player)| {
            let drawn = children.iter().filter(|c| meshes.contains(*c)).count() as u32;
            let site = stages.get(parent.parent()).ok().map(|s| match s {
                SiteStage::Ghost => SiteLook::Ghost,
                SiteStage::Rig => SiteLook::Rig,
                SiteStage::Rising => SiteLook::Rising,
            });
            let parts: Vec<_> = children.iter().filter_map(|c| parts.get(c).ok()).filter(|(m, _)| m.is_some()).collect();
            // Glass and other see-through parts have no diffuse texture in the data.
            let opaque: Vec<_> =
                parts.iter().filter_map(|(m, _)| materials.get(&(*m)?.0)).filter(|m| !matches!(m.base.alpha_mode, AlphaMode::Blend)).collect();
            let textured = !opaque.is_empty() && opaque.iter().all(|m| m.base.base_color_texture.is_some());
            let yaw = |f: Vec3| f32::atan2(-f.x, -f.z).to_degrees();
            let skeleton = rig.and_then(|rig| Some((rig, library?.peek(&rig.model)?.skeleton()?)));
            let joint = |bone: usize| {
                let (rig, _) = skeleton?;
                globals.get(*rig.joints.get(bone)?).ok().map(GlobalTransform::compute_transform)
            };
            let body_yaw = skeleton.and_then(|(_, skeleton)| {
                let bone = skeleton.body_bone()?;
                let bind = Transform::from_matrix(skeleton.model[bone]).rotation;
                Some(yaw(joint(bone)?.rotation * bind.inverse() * Vec3::NEG_Z))
            });
            let aim_yaw = skeleton.and_then(|(_, skeleton)| {
                let (muzzle, mag) = (joint(skeleton.bone("Wep_VFXAttachment")?)?, joint(skeleton.bone("Wep_Mag")?)?);
                Some(yaw(muzzle.translation - mag.translation))
            });
            let playing = animator.zip(player).and_then(|(a, p)| a.playing(p));
            // Drawn as last propagated: a hidden joint is scaled to nothing.
            let cargo: Vec<bool> = rig
                .into_iter()
                .flat_map(|rig| rig.joints.iter())
                .filter(|&&j| names.get(j).is_ok_and(|n| n.as_str().to_ascii_lowercase().starts_with("crate")))
                .filter_map(|&j| globals.get(j).ok().map(|g| g.compute_transform().scale.max_element() > 0.01))
                .collect();
            let visual = Visual {
                clip: playing.map(|(name, _)| name.to_owned()),
                role: playing.map(|(_, role)| role.into()),
                skinned: parts.iter().any(|(_, s)| *s),
                textured,
                body_yaw,
                aim_yaw,
                parts: drawn,
                site,
                sunk: -visual_tf.translation.y,
                cargo: (!cargo.is_empty()).then(|| cargo.iter().any(|&c| c)),
            };
            (parent.parent(), visual)
        })
        .collect()
}

fn snapshot(world: &mut World, rt: &mut Runtime, time: f32) {
    let mut yaws = world.query_filtered::<(Entity, &Transform), With<Unit>>();
    let yaws: HashMap<Entity, f32> = yaws.iter(world).map(|(e, tf)| (e, tf.rotation.to_euler(EulerRot::YXZ).0.to_degrees())).collect();
    let mut transit = world.query::<(Entity, Option<&Garrison>, Option<&Flying>, Has<Boarding>, Has<Disembarking>)>();
    let transit: HashMap<Entity, Transit> = transit
        .iter(world)
        .map(|(e, g, f, boarding, exiting)| {
            (e, Transit { door: g.map(|g| door(&g.hatch)), altitude: f.map(|f| f.altitude.to_f32()), boarding, exiting })
        })
        .collect();
    let visuals = visuals(world);
    let mut q = world.query::<(
        Entity,
        &Unit,
        &PlayerId,
        &Transform,
        Option<&Health>,
        Has<Structure>,
        Has<Producer>,
        Has<Builder>,
        Has<Selected>,
        Option<&MoveTarget>,
        (Option<&Ammo>, Option<&Jet>, Option<&Garrison>, Has<Garrisoned>),
        (Option<&Veterancy>, Has<InTunnel>, Option<&Producer>, Option<&Volleys>, Option<&UnderConstruction>),
    )>();
    let found: Vec<_> = q
        .iter(world)
        .map(|(e, u, t, tf, h, s, p, b, sel, mv, (ammo, jet, garrison, garrisoned), (vet, tunnel, queue, volleys, building))| {
            let flight = jet.map(|j| match j.phase {
                Phase::Parked => Flight::Parked,
                Phase::TakingOff => Flight::Takeoff,
                Phase::Airborne => Flight::Airborne,
                Phase::Landing { .. } => Flight::Landing,
            });
            let extra = (
                ammo.map(|a| a.shots),
                flight,
                garrison.map(|g| g.occupants.len()),
                garrisoned,
                vet.map_or(0, |v| v.level),
                tunnel,
                queue.map_or(0, |q| q.queue.len()),
                volleys.map_or(0, |v| v.fired),
                building.map(|b| b.progress.to_f32()),
            );
            (
                e,
                u.def.clone(),
                *t,
                tf.translation,
                h.map_or((0.0, 0.0), |h| (h.hp.to_f32(), h.max.to_f32())),
                s,
                p,
                b,
                sel,
                mv.is_some_and(|m| m.0.is_some()),
                extra,
            )
        })
        .collect();
    let mut loads = world.query::<(Entity, &Harvester)>();
    let loads: HashMap<Entity, f32> = loads.iter(world).map(|(e, h)| (e, h.load.to_f32())).collect();
    let mut attacks = world.query::<(Entity, &AttackTarget)>();
    let attacks: HashMap<Entity, Entity> = attacks.iter(world).filter_map(|(e, a)| Some((e, a.0?))).collect();
    let players = world.get_resource::<Players>().cloned().unwrap_or_default();
    let fog = world.get_resource::<super::fog::Fog>();
    let units = found
        .into_iter()
        .map(
            |(
                e,
                def,
                team,
                pos,
                (hp, max_hp),
                structure,
                producer,
                builder,
                selected,
                moving,
                (ammo, flight, occupants, garrisoned, level, in_tunnel, queue, shots, progress),
            )| UnitView {
                id: rt.id(e),
                def,
                team,
                pos,
                yaw: yaws.get(&e).copied().unwrap_or_default(),
                hp,
                max_hp,
                structure,
                producer,
                builder,
                selected,
                moving,
                ammo,
                flight,
                occupants,
                garrisoned,
                level,
                in_tunnel,
                queue,
                shots,
                transit: transit.get(&e).copied().unwrap_or_default(),
                progress,
                load: loads.get(&e).copied(),
                target: attacks.get(&e).map(|&t| rt.id(t)),
                seen_by: players.ids().filter(|&p| fog.is_none_or(|f| f.visible(p, crate::num::Vec2n::from_vec2(pos.xz())))).map(script_id).collect(),
                visual: visuals.get(&e).cloned(),
            },
        )
        .collect();
    let data = world.resource::<GameData>();
    let count = data.level.start_positions.len().max(2);
    let starts = (0..count).map(|i| start_position(data, i).to_vec3()).collect();
    let views = (0..count).map(|i| data.level.start_views.get(i).map_or(if i % 2 == 0 { Vec3::NEG_Z } else { Vec3::Z }, |v| v.to_vec3())).collect();
    let placement = world
        .resource::<Placement>()
        .0
        .as_ref()
        .map(|p| (short(p.structure()).to_owned(), p.error, p.cells.len(), p.cells.iter().filter(|c| !c.1).count()));
    let credits = world.get_resource::<Credits>().map_or([0; SLOTS], |c| c.0);
    let defeated = world.get_resource::<Match>().map_or([false; SLOTS], |m| m.defeated);
    let cursor = world.resource::<ActiveCursor>().kind.file();
    let cursor = cursor.split('.').next().unwrap_or_default().to_owned();
    let pointer = world.resource::<Pointer>().pos;
    let wells = world.query::<(&Transform, &OilWell)>().iter(world).map(|(tf, w)| (tf.translation, w.oil, w.derrick.is_none())).collect();
    let trees = world
        .query::<(&Transform, &PlacedTree, Option<&PlacedBlueprint>, Option<&Falling>)>()
        .iter(world)
        .map(|(tf, _, blueprint, falling)| TreeInfo {
            x: tf.translation.x,
            z: tf.translation.z,
            def: blueprint.map_or("", |b| short(&b.0)).to_owned(),
            state: match falling {
                None => TreeState::Standing,
                Some(f) if f.falling() => TreeState::Falling,
                Some(_) => TreeState::Down,
            },
        })
        .collect();
    let camera =
        world.query::<&RtsCamera>().iter(world).next().map_or((Vec3::ZERO, 0.0, 0.0, 0.0), |c| (c.focus, c.distance, c.pitch, c.yaw.to_degrees()));
    let popups = world
        .query::<(&CashPopup, &UiGlobalTransform, &InheritedVisibility)>()
        .iter(world)
        .filter(|(_, _, seen)| seen.get())
        .map(|(p, tf, _)| (tf.translation, p.amount))
        .collect();
    let previews = world.query_filtered::<(), With<PlacementPreview>>().iter(world).count();
    rt.shared.borrow_mut().frame =
        Frame { time, units, starts, views, placement, credits, defeated, cursor, pointer, wells, trees, camera, popups, previews };
}

/// The live entities behind script unit ids.
fn alive(rt: &Runtime, world: &World, ids: &[u32]) -> Vec<Entity> {
    ids.iter().filter_map(|id| rt.entities.get(id).copied()).filter(|e| world.get_entity(*e).is_ok()).collect()
}

/// The simulation ids of the live units behind script unit ids.
fn sim_ids(rt: &Runtime, world: &World, ids: &[u32]) -> Vec<SimId> {
    alive(rt, world, ids).into_iter().filter_map(|e| world.get::<SimId>(e).copied()).collect()
}

/// Binds the script ids of units the simulation has spawned since the last step.
fn bind_spawned(world: &mut World, rt: &mut Runtime) {
    let placed: Vec<Spawned> = rt.spawned.read(world.resource::<Messages<Spawned>>()).copied().collect();
    for Spawned { tag, entity } in placed {
        rt.spawning.remove(&tag);
        if let Some(entity) = entity {
            rt.bind(tag, entity);
        }
    }
}

/// Applies ops in order, holding back the first one that names a unit still to be spawned, and
/// everything after it, until it has been.
fn apply_ops(world: &mut World, rt: &mut Runtime, ops: Vec<Op>) {
    let mut ops: Vec<Op> = std::mem::take(&mut rt.deferred).into_iter().chain(ops).collect();
    let mut held = false;
    for op in ops.drain(..) {
        held = held || op.names().iter().any(|id| rt.spawning.contains(id));
        if held {
            rt.deferred.push(op);
        } else {
            apply(world, rt, op);
        }
    }
}

impl Op {
    /// Script ids the op names.
    fn names(&self) -> Vec<u32> {
        match self {
            Op::Move(ids, _) | Op::Select(ids) | Op::Experience(ids, _) | Op::Remove(ids) | Op::Group(_, ids) => ids.clone(),
            Op::Attack(ids, t) | Op::Enter(ids, t) | Op::Repair(ids, t) | Op::EnterTunnel(ids, t) | Op::ExitTunnel(ids, t) => {
                ids.iter().copied().chain([*t]).collect()
            }
            Op::Evacuate(id) | Op::SetHp(id, _) | Op::Enqueue(id, _) | Op::Build(id, ..) | Op::Research(id, _) | Op::Deploy(id, _) | Op::Park(id) => {
                vec![*id]
            }
            _ => Vec::new(),
        }
    }
}

/// Sends a command to the simulation: queued for the next tick, or for a mode script's setup run
/// at once.
fn command(world: &mut World, rt: &mut Runtime, kind: CommandKind) {
    let command = SimCommand::host(kind);
    if !rt.mode {
        if let CommandKind::Spawn { tag, .. } = command.kind {
            rt.spawning.insert(tag);
        }
        world.resource_mut::<CommandQueue>().push(command);
        return;
    }
    let placed = super::command::execute(world, &command);
    if let (CommandKind::Spawn { tag, .. }, Some(e)) = (&command.kind, placed) {
        rt.bind(*tag, e);
    }
}

fn apply(world: &mut World, rt: &mut Runtime, op: Op) {
    let ground = |world: &World, p: Vec2| world.resource::<GameData>().ground(Vec3::new(p.x, 0.0, p.y));
    let one = |rt: &Runtime, world: &World, id: u32| sim_ids(rt, world, &[id]).pop();
    match op {
        Op::Move(ids, at) => {
            // Like the player's orders: the units move as a group (see `movement::group_moves`).
            let units = sim_ids(rt, world, &ids);
            let target = ground(world, at);
            for &unit in &units {
                command(world, rt, CommandKind::Order { unit, order: OrderCommand::Move(Vec3n::from_vec3(target)) });
            }
            command(world, rt, CommandKind::GroupMove { units, target: Vec3n::from_vec3(target) });
        }
        Op::Attack(ids, target) => {
            let Some(target) = one(rt, world, target) else { return warn!("script: attack target {target} is gone") };
            let units = sim_ids(rt, world, &ids);
            command(world, rt, CommandKind::Target { units, target });
        }
        Op::Enter(ids, target) => order_onto(world, rt, &ids, target, OrderCommand::Enter),
        Op::Repair(ids, target) => order_onto(world, rt, &ids, target, OrderCommand::Repair),
        Op::Evacuate(building) => match one(rt, world, building) {
            Some(container) => command(world, rt, CommandKind::Evacuate { container }),
            None => warn!("script: structure {building} is gone"),
        },
        Op::SetSupply(at, amount) => command(world, rt, CommandKind::SetSupply { at: Vec2n::from_vec2(at), amount: Num::from_f32(amount) }),
        Op::SetHp(id, hp) => {
            if let Some(unit) = one(rt, world, id) {
                command(world, rt, CommandKind::SetHp { unit, hp: Num::from_f32(hp) });
            }
        }
        Op::Select(ids) => {
            let selected: Vec<Entity> = world.query_filtered::<Entity, With<Selected>>().iter(world).collect();
            for e in selected {
                world.entity_mut(e).remove::<Selected>();
            }
            for e in alive(rt, world, &ids) {
                world.entity_mut(e).insert(Selected);
            }
        }
        Op::Enqueue(producer, unit) => match one(rt, world, producer) {
            Some(producer) => {
                // A blueprint id, or the short name `blueprints` and `blueprint` give.
                let catalog = &world.resource::<GameData>().catalog;
                let unit = match catalog.unit(&unit) {
                    Some(_) => unit,
                    None => catalog.units.values().find(|d| short(&d.id) == unit).map_or(unit, |d| d.id.clone()),
                };
                command(world, rt, CommandKind::Enqueue { producer, unit });
            }
            None => warn!("script: producer {producer} is gone"),
        },
        Op::Build(builder, structure, at, yaw) => match one(rt, world, builder) {
            Some(builder) => {
                let at = ground(world, at).xz();
                let quarter_turns = super::placement_rules::quarter_turns_of(Num::from_f32(yaw.to_radians()));
                let catalog = &world.resource::<GameData>().catalog;
                let Some(structure) = catalog.units.values().find(|d| d.id.ends_with(structure.as_str())).map(|d| d.id.clone()) else {
                    return warn!("script: no blueprint ends with {structure:?}");
                };
                command(world, rt, CommandKind::FoundSite { builder, structure, at: Vec2n::from_vec2(at), quarter_turns });
            }
            None => warn!("script: builder {builder} is gone"),
        },
        Op::Power(slot, at) => {
            let at = ground(world, at);
            command(world, rt, CommandKind::FirePower { player: PLAYER, slot, at: Vec3n::from_vec3(at) });
        }
        Op::Research(structure, name) => {
            let Some(producer) = alive(rt, world, &[structure]).pop() else { return warn!("script: structure {structure} is gone") };
            let def = world.get::<Producer>(producer).map(|p| p.def.clone()).unwrap_or_default();
            let found = world
                .resource::<GameData>()
                .catalog
                .unit(&def)
                .and_then(|d| d.production.as_ref())
                .and_then(|p| p.research.iter().find(|r| r.upgrade.contains(name.as_str())))
                .map(|r| r.upgrade.clone());
            match (found, world.get::<SimId>(producer).copied()) {
                (Some(upgrade), Some(producer)) => command(world, rt, CommandKind::Research { producer, upgrade }),
                _ => warn!("script: {def} researches nothing matching {name:?}"),
            }
        }
        Op::EnterTunnel(ids, tunnel) => {
            let Some(tunnel) = one(rt, world, tunnel) else { return warn!("script: tunnel {tunnel} is gone") };
            for unit in sim_ids(rt, world, &ids) {
                command(world, rt, CommandKind::EnterTunnel { unit, tunnel });
            }
        }
        Op::ExitTunnel(ids, tunnel) => {
            let Some(tunnel) = one(rt, world, tunnel) else { return warn!("script: tunnel {tunnel} is gone") };
            for unit in sim_ids(rt, world, &ids) {
                command(world, rt, CommandKind::ExitTunnel { unit, tunnel });
            }
        }
        Op::Deploy(aircraft, name) => {
            let Some(unit) = alive(rt, world, &[aircraft]).pop() else { return warn!("script: aircraft {aircraft} is gone") };
            let def = world.get::<Unit>(unit).map(|u| u.def.clone()).unwrap_or_default();
            let squad = world
                .resource::<GameData>()
                .catalog
                .unit(&def)
                .and_then(|d| d.forward_deploy.as_ref())
                .and_then(|f| f.units.iter().find(|u| u.contains(name.as_str())))
                .cloned();
            match (squad, world.get::<SimId>(unit).copied()) {
                (Some(squad), Some(unit)) => command(world, rt, CommandKind::Deploy { unit, squad }),
                _ => warn!("script: {def} deploys nothing matching {name:?}"),
            }
        }
        Op::Experience(ids, xp) => {
            let units = sim_ids(rt, world, &ids);
            command(world, rt, CommandKind::Experience { units, xp });
        }
        Op::Spawn(id, player, name, at, yaw, clear) => {
            let transform = Transform::from_translation(ground(world, at)).with_rotation(Quat::from_rotation_y(yaw.to_radians()));
            command(world, rt, CommandKind::Spawn { player, name, pose: super::pose::Pose::from_transform(&transform), clear, tag: id });
        }
        Op::Park(id) => match one(rt, world, id) {
            Some(airfield) => command(world, rt, CommandKind::Park { airfield }),
            None => warn!("script: airfield {id} is gone"),
        },
        Op::SetCredits(player, amount) => command(world, rt, CommandKind::SetCredits { player, amount }),
        Op::Remove(ids) => {
            let units = sim_ids(rt, world, &ids);
            command(world, rt, CommandKind::Remove { units });
        }
        Op::Camera { x, z, distance, yaw, pitch } => {
            let data_ground = |world: &World, p: Vec3| world.resource::<GameData>().ground(p);
            let mut q = world.query::<&mut RtsCamera>();
            let Ok(cam) = q.single(world) else { return };
            let mut focus = cam.focus;
            focus.x = x.unwrap_or(focus.x);
            focus.z = z.unwrap_or(focus.z);
            let focus = data_ground(world, focus);
            let Ok(mut cam) = q.single_mut(world) else { return };
            cam.focus = focus;
            cam.distance = distance.unwrap_or(cam.distance);
            cam.yaw = yaw.map_or(cam.yaw, f32::to_radians);
            cam.pitch = pitch.unwrap_or(cam.pitch);
        }
        Op::Screenshot(path) => {
            if let Some(dir) = std::path::Path::new(&path).parent().filter(|d| !d.as_os_str().is_empty()) {
                let _ = std::fs::create_dir_all(dir);
            }
            rt.shots.push_back(path);
        }
        Op::Speed(mult) => world.resource_mut::<Time<Virtual>>().set_relative_speed(mult.max(0.0)),
        Op::Surrender(player) => command(world, rt, CommandKind::Surrender { player }),
        Op::Ui(event, name) => {
            if !cnc_luaui::simulate(world, &name, &event) {
                warn!("script: no UI node named {name:?}");
            }
        }
        Op::Group(index, ids) => {
            let units = alive(rt, world, &ids);
            match world.get_resource_mut::<super::hud::ControlGroups>() {
                Some(mut groups) if index < 10 => groups.bind(index, units),
                _ => warn!("script: no control group {index}"),
            }
        }
        Op::Input(frames) => {
            let mut queue = world.resource_mut::<EmulatedInput>();
            for events in frames {
                queue.push_frame(events);
            }
        }
        Op::Quit => rt.quitting = Some(QUIT_SETTLE_CAP),
    }
}

/// Orders units onto a target unit, e.g. to garrison or repair it.
fn order_onto(world: &mut World, rt: &mut Runtime, ids: &[u32], target: u32, order: fn(SimId) -> OrderCommand) {
    let Some(target) = sim_ids(rt, world, &[target]).pop() else { return warn!("script: target {target} is gone") };
    for unit in sim_ids(rt, world, ids) {
        command(world, rt, CommandKind::Order { unit, order: order(target) });
    }
}
