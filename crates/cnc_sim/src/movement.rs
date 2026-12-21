//! Ground movement, ported from Generals' AI (`GeneralsMD/Code/GameEngine/Source/GameLogic/`):
//! the move state (`AIInternalMoveToState` in `AI/AIStates.cpp`), path requests and the
//! time-sliced pathfind queue (`AIUpdateInterface::requestPath`, `doPathfind`, `computePath`;
//! `Pathfinder::processPathfindQueue`), the locomotor drive (`doLocomotor`), units bumping into
//! units (`processCollision`, `blockedBy`), moving out of a friend's way (`privateMoveAwayFromUnit`,
//! `Pathfinder::moveAllies`) and group moves (`AIGroup::groupMoveToPosition`).
//!
//! Aircraft keep their own flight (`air`, and `fly` here for helicopters).

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::pose::{Pose, yaw_facing};

use super::air::Jet;
use super::animation::WorkClip;
use super::construction::Constructing;
use super::economy::Harvester;
use super::garrison::{Boarding, Disembarking, Entering, Garrisoned, Touchdown};
use super::locomotor::{Body, Locomotor, Template};
use super::players::Players;
use super::repair::Repairing;
use super::status::{Status, speed_mult};
use super::tunnels::Entering as TunnelEntering;
use super::units::{AttackTarget, Builder, Flying, MoveTarget, PlayerId, Speed, Structure, Unit};
use super::{DT, GameData, Millis, Nav, SimId, SimIds, SimTick, Step};
use crate::blueprint::UnitKind;
use crate::lookup::LookupMap;
use crate::nav::{CELLS_PER_FRAME, CellRadius, Mover, NavGrid, Path, SURFACE_GROUND, UnitId, UnitInfo, UnitTable};
use crate::num::{Angle, Num, Vec2n, Vec3n};

pub fn plugin(app: &mut App) {
    if std::env::var_os("CNC_DIAG").is_some() {
        app.init_resource::<MoveDiag>().add_systems(Last, report_diag);
    }
    app.init_resource::<PathQueue>()
        .init_resource::<Table>()
        .add_message::<GroupMove>()
        .add_message::<MoveAside>()
        .add_systems(
            FixedUpdate,
            (drive_out, sync_grid, group_moves, start_moves, process_queue, move_units, collide, move_aside, fly).chain().in_set(Step::Movement),
        )
        .add_systems(FixedUpdate, aim_turrets.in_set(Step::Movement).after(fly));
}

// Generals counts these in logic frames; a tick is one (see `TICK_HZ`).
/// `MIN_REPATH_TIME`: 10 frames between re-plans of a moving goal.
const MIN_REPATH_TIME: u64 = 10;
/// A unit held up this long re-plans (`getNumFramesBlocked() > 2*LOGICFRAMES_PER_SECOND`).
const BLOCKED_REPATH: u32 = 2 * crate::TICK_HZ;
/// Asking for a path within three frames of the last makes it wait a second (`requestPath`).
const REPATH_SPIN: u64 = 3;
/// A second, in ticks.
const SECOND: u64 = crate::TICK_HZ as u64;
/// `PATHFIND_CELLS_PER_FRAME`.
const CELLS_PER_TICK: u32 = CELLS_PER_FRAME;
/// Generals' bump-speed easing per frame (`m_bumpSpeedLimit *= 0.95`, `*= 1.05`).
const BUMP_EASE_DOWN: Num = Num::ratio(95, 100);
const BUMP_EASE_UP: Num = Num::ratio(105, 100);
/// `AI_MOVE_OUT_OF_THE_WAY` lasts at most ten seconds.
const ASIDE_TIME: u64 = 10 * SECOND;
/// `FAST_AS_POSSIBLE`.
const FAST: Num = Num::int(999_999);

/// A freshly built unit driving straight out of its factory door, through the factory's own
/// footprint, before heading for `then`.
#[derive(Component)]
pub struct Exiting {
    pub to: Vec3n,
    pub then: Vec3n,
}

/// A move the player (or a script) ordered to `0`: its destination is adjusted to a free cell,
/// as Generals' `AIMoveToState` does. Moves set by errands (docking, entering, building) go
/// exactly where they're sent.
#[derive(Component)]
pub struct Ordered(pub Vec3n);

/// Units ordered together to `target`: each keeps its place relative to the group
/// (`AIGroup::groupMoveToPosition`).
#[derive(Message, Clone)]
pub struct GroupMove {
    pub units: Vec<Entity>,
    pub target: Vec3n,
}

/// A ground unit's movement state (`AIUpdateInterface`'s movement members).
#[derive(Component)]
pub struct Mobile {
    radius: CellRadius,
    /// Where it slides into once its move is over (`m_finalPosition`).
    final_position: Option<Vec2n>,
    /// Ignores friends in its way (`m_canPathThroughUnits`).
    through_units: bool,
    /// The tick until which it ignores units it bumps into (`m_ignoreCollisionsUntil`).
    ignore_collisions: u64,
    /// Ran into a unit this step (`m_isBlocked`), for how long (`m_blockedFrames`), and whether it
    /// is stuck behind it (`m_isBlockedAndStuck`).
    is_blocked: bool,
    blocked_for: u32,
    stuck: bool,
    /// Speed it may keep without running into the unit ahead (`m_curMaxBlockedSpeed`), and the
    /// limit eased back up after a bump (`m_bumpSpeedLimit`).
    max_blocked_speed: Num,
    bump_limit: Num,
    /// Tick of the last path (`m_pathTimestamp`).
    path_time: Option<u64>,
    /// Tick to queue for a path on after waiting out a quick re-request (`m_queueForPathFrame`).
    queue_at: Option<u64>,
    /// In the pathfind queue (`m_waitingForPath`).
    waiting: bool,
    /// The last path came from `findClosestPath` (`m_retryPath`).
    retry: bool,
    /// Moving out of the way of these units (`AI_MOVE_OUT_OF_THE_WAY`, `m_moveOutOfWay1/2`).
    aside: Option<Aside>,
    /// Where it last came to rest for a goal: the same goal again from there is done
    /// (an errand re-issuing a goal it can't reach).
    settled: Option<(Vec3n, Vec2n)>,
    /// The point on its path it last steered for (`computePointOnPath`), for `needToRotate`.
    steer: Option<Vec2n>,
    /// The structure or unit it is heading into, whose cells don't block it.
    ignore: UnitId,
}

struct Aside {
    from: [UnitId; 2],
    /// The tick it gives up on.
    until: u64,
    /// The move it was on before, resumed afterwards.
    resume: Option<Vec3n>,
}

impl Mobile {
    fn new(radius: CellRadius) -> Mobile {
        Mobile {
            radius,
            final_position: None,
            through_units: false,
            ignore_collisions: 0,
            is_blocked: false,
            blocked_for: 0,
            stuck: false,
            max_blocked_speed: FAST,
            bump_limit: FAST,
            path_time: None,
            queue_at: None,
            waiting: false,
            retry: false,
            aside: None,
            settled: None,
            steer: None,
            ignore: 0,
        }
    }
}

/// The move a unit is on (`AIInternalMoveToState`) and its path.
#[derive(Component)]
pub struct Route {
    /// The `MoveTarget` it serves.
    goal: Vec3n,
    /// Where it is going after adjustment (`m_goalPosition`).
    dest: Vec2n,
    /// The goal the current path was planned for (`m_pathGoalPosition`).
    path_goal: Vec2n,
    path: Option<Path>,
    /// The state waits for a path (the state's `m_waitingForPath`).
    waiting: bool,
    /// `getAdjustsDestination`: the destination is a free cell, reserved.
    adjusts: bool,
    /// Ends exactly on `dest` (ultra-accurate) rather than on its cell.
    exact: bool,
    /// The state's `m_pathTimestamp`, a tick.
    state_time: u64,
    /// Moving out of the way on a path it was given (`AIMoveOutOfTheWayState`): no re-planning.
    aside: bool,
    /// Grid revision the path was planned against.
    revision: u64,
}

/// `Pathfinder`'s request queue.
#[derive(Resource, Default)]
struct PathQueue(VecDeque<Entity>);

/// What the pathfinder knows of every unit, rebuilt each frame.
#[derive(Resource, Default)]
struct Table {
    units: UnitTable,
    /// Allied teams of each player, a bit per player.
    allies: [u32; 16],
    /// Grid ids of the units seen this frame.
    seen: Vec<UnitId>,
}

/// Units' pathfinder ids are their [`SimId`]s, so the grid's tie-breaks (`a.id < b.id`) and its
/// ordered tables come out the same in every run.
#[derive(SystemParam)]
struct Ids<'w, 's> {
    of: Query<'w, 's, &'static SimId>,
    by: Res<'w, SimIds>,
}

impl Ids<'_, '_> {
    fn id(&self, e: Entity) -> UnitId {
        self.of.get(e).map_or(0, |id| id.0)
    }

    fn entity(&self, id: UnitId) -> Entity {
        self.by.entity(SimId(id)).unwrap_or(Entity::PLACEHOLDER)
    }

    /// Entities in the order of their ids.
    fn sorted(&self, entities: impl Iterator<Item = Entity>) -> Vec<Entity> {
        let mut list: Vec<(UnitId, Entity)> = entities.map(|e| (self.id(e), e)).collect();
        list.sort_unstable_by_key(|(id, _)| *id);
        list.into_iter().map(|(_, e)| e).collect()
    }
}

fn crusher_level(crusher: &str) -> u8 {
    match crusher {
        "HeavyCrusher" => 2,
        "LightCrusher" => 1,
        _ => 0,
    }
}

/// Ground units: not structures, aircraft or passengers.
type Ground = (Without<Structure>, Without<Jet>, Without<Flying>, Without<Garrisoned>);

/// What a unit on an errand is heading into or onto.
type Errand = (Option<&'static Repairing>, Option<&'static Constructing>, Option<&'static Entering>, Option<&'static TunnelEntering>);

/// Busy with an errand: not to be shoved out of the way (`isBusy`).
type Busy = (Has<Harvester>, Has<Entering>, Has<Boarding>, Has<Disembarking>, Has<Constructing>, Has<Repairing>, Has<WorkClip>, Has<TunnelEntering>);

fn busy(b: (bool, bool, bool, bool, bool, bool, bool, bool)) -> bool {
    b.0 || b.1 || b.2 || b.3 || b.4 || b.5 || b.6 || b.7
}

/// The pathfinder's view of a unit.
#[allow(clippy::too_many_arguments)]
fn mover(id: UnitId, unit: &Unit, team: PlayerId, data: &GameData, table: &Table, mobile: Option<&Mobile>, harvester: bool, builder: bool) -> Mover {
    let def = data.catalog.unit(&unit.def);
    let movement = def.and_then(|d| d.movement.as_ref());
    Mover {
        id,
        radius: mobile.map_or_else(|| CellRadius::of(unit.radius, crate::nav::CELL_SIZE), |m| m.radius),
        surfaces: SURFACE_GROUND,
        crusher: movement.map_or(0, |m| crusher_level(&m.crusher)),
        allies: table.allies[team.index().min(15)],
        infantry: def.is_some_and(|d| matches!(d.kind, UnitKind::Infantry | UnitKind::Squad)),
        dozer: builder,
        harvester,
        ignore: mobile.map_or(0, |m| m.ignore),
        through_units: mobile.is_some_and(|m| m.through_units),
    }
}

/// Gives ground units their locomotor and movement state, records where every ground unit stands
/// (`updatePos`) and what the pathfinder should know about it, and frees the cells of units that
/// are gone or have left the ground.
#[allow(clippy::type_complexity)]
fn sync_grid(
    mut commands: Commands,
    data: Res<GameData>,
    players: Option<Res<Players>>,
    mut nav: ResMut<Nav>,
    mut table: ResMut<Table>,
    mut units: Query<
        (Entity, &Pose, &Unit, &PlayerId, &MoveTarget, Option<&AttackTarget>, Option<&mut Mobile>, Has<Locomotor>, Has<Exiting>, Busy, Errand),
        Ground,
    >,
    structures: Query<(Entity, &PlayerId), With<Structure>>,
    ids: Ids,
) {
    let mut allies = [0u32; 16];
    if let Some(players) = &players {
        for a in players.ids() {
            for b in players.ids() {
                if players.allied(a, b) {
                    allies[a.index().min(15)] |= 1 << b.index().min(15);
                }
            }
        }
    }
    for (i, a) in allies.iter_mut().enumerate() {
        *a |= 1 << i;
    }
    table.allies = allies;
    let mut infos = UnitTable::default();
    for (e, team) in &structures {
        infos.insert_structure(ids.id(e), team.0);
    }
    let mut seen = Vec::with_capacity(units.iter().len());
    for e in ids.sorted(units.iter().map(|(e, ..)| e)) {
        let Ok((e, tf, unit, team, mv, atk, mut mobile, has_loco, exiting, b, errand)) = units.get_mut(e) else { continue };
        if unit.speed <= Num::ZERO {
            continue;
        }
        let def = data.catalog.unit(&unit.def);
        let infantry = def.is_some_and(|d| matches!(d.kind, UnitKind::Infantry | UnitKind::Squad));
        let r = mobile.as_ref().map_or_else(|| CellRadius::of(unit.radius, nav.0.cell), |m| m.radius);
        // Heading into or onto something, its cells don't stand in the way (`ignoreObstacle`).
        if let Some(m) = mobile.as_mut() {
            let target = errand.0.map(|r| r.0).or(errand.1.map(|c| c.0)).or(errand.2.map(|g| g.0)).or(errand.3.map(|t| t.tunnel));
            let ignore = target.map_or(0, |t| ids.id(t));
            if m.ignore != ignore {
                m.ignore = ignore;
            }
        }
        if !has_loco && let Some(m) = def.and_then(|d| d.movement.as_ref()) {
            commands.entity(e).insert((Locomotor::new(Template::from_movement(m, infantry, nav.0.cell)), Mobile::new(r)));
        }
        let id = ids.id(e);
        seen.push(id);
        let pos = tf.pos.xz();
        nav.0.update_pos(id, r, pos);
        // Units at rest hold their cell as their goal, so others path round them.
        if mv.0.is_none() && !exiting && nav.0.goal_cell(id).is_none() {
            nav.0.update_goal(id, r, pos);
        }
        infos.insert(
            id,
            UnitInfo {
                team: team.0,
                infantry,
                moving: mv.0.is_some() || mobile.as_ref().is_some_and(|m| m.aside.is_some()),
                attacking: atk.is_some_and(|a| a.0.is_some()),
                busy: busy(b),
                crushable: None,
            },
        );
    }
    seen.sort_unstable();
    let gone: Vec<UnitId> = nav.0.units().filter(|id| seen.binary_search(id).is_err()).collect();
    for id in gone {
        nav.0.remove_unit(id);
    }
    table.units = infos;
    table.seen = seen;
}

fn drive_out(mut commands: Commands, data: Res<GameData>, mut q: Query<(Entity, &mut Pose, &mut Speed, &Unit, &Exiting)>) {
    for (e, mut tf, mut speed, unit, exit) in &mut q {
        let to = exit.to.xz() - tf.pos.xz();
        let left = to.length();
        if left < Num::ratio(3, 2) {
            // The rally point is a destination like an ordered one: a free cell near it.
            commands.entity(e).remove::<Exiting>().insert((MoveTarget(Some(exit.then)), Ordered(exit.then)));
            continue;
        }
        tf.yaw = tf.yaw.toward(yaw_facing(to), unit.turn_rate * DT);
        let drive = unit.speed * Num::ratio(3, 5);
        speed.0 = drive;
        let step = (drive * DT).min(left);
        tf.pos = data.ground_n(tf.pos.xz() + tf.forward_xz() * step);
    }
}

/// `AIGroup::groupMoveToPosition`, the plain move: the member nearest the point goes to it, and
/// the others keep their offsets from that member (at most six of their own radii), each on a free
/// cell not far round from the point (`computeIndividualDestination`).
#[allow(clippy::type_complexity)]
fn group_moves(
    mut moves: MessageReader<GroupMove>,
    data: Res<GameData>,
    mut nav: ResMut<Nav>,
    table: Res<Table>,
    mut units: Query<(&Pose, &Unit, &PlayerId, &mut MoveTarget, Option<&Mobile>, Has<Harvester>, Has<Builder>), (Ground, Without<Jet>)>,
    mut commands: Commands,
    ids: Ids,
) {
    let orders: Vec<GroupMove> = moves.read().cloned().collect();
    // Every unit ordered this frame lets go of its cell before any gets a destination, so units
    // swapping places don't find each other's cells taken.
    for e in orders.iter().flat_map(|o| &o.units) {
        nav.0.remove_goal(ids.id(*e));
    }
    for order in &orders {
        let target = order.target.xz();
        let mut members: Vec<(Entity, Vec2n, Num)> =
            order.units.iter().filter_map(|&e| units.get(e).ok().map(|(tf, u, ..)| (e, tf.pos.xz(), u.radius))).collect();
        if members.is_empty() {
            continue;
        }
        // Nearest the point first: they get the first pick of cells.
        members.sort_by(|a, b| a.1.distance_squared(target).cmp(&b.1.distance_squared(target)).then(ids.id(a.0).cmp(&ids.id(b.0))));
        let center = members[0].1;
        let single = members.len() == 1;
        for (e, pos, radius) in members {
            let Ok((_, unit, team, mut mv, mobile, harvester, builder)) = units.get_mut(e) else { continue };
            let m = mover(ids.id(e), unit, *team, &data, &table, mobile, harvester, builder);
            let offset = pos - center;
            let dest = target + offset.normalize_or_zero() * offset.length().min(Num::int(6) * radius);
            let goal = if single {
                nav.0.adjust_destination(&m, &table.units, pos, dest, None, true)
            } else {
                nav.0.adjust_destination(&m, &table.units, pos, dest, Some(target), false)
            };
            let goal = goal.unwrap_or_else(|| nav.0.snap_closest_goal_position(&m, &table.units, dest));
            nav.0.update_goal(m.id, m.radius, goal);
            let goal = data.ground_n(goal);
            mv.0 = Some(goal);
            commands.entity(e).insert(Ordered(goal));
        }
    }
}

/// `AIInternalMoveToState::onEnter`: a new goal gets its destination (adjusted to a free cell for
/// ordered moves), reserves it and asks for a path; an errand's goal that moves on is followed
/// without starting over. A unit whose goal is gone ends its move.
#[allow(clippy::type_complexity)]
fn start_moves(
    mut commands: Commands,
    tick: Res<SimTick>,
    data: Res<GameData>,
    mut nav: ResMut<Nav>,
    table: Res<Table>,
    mut queue: ResMut<PathQueue>,
    mut units: Query<
        (
            Entity,
            &Pose,
            &Unit,
            &PlayerId,
            &mut MoveTarget,
            &mut Mobile,
            &mut Locomotor,
            Option<&mut Route>,
            Option<&Ordered>,
            Has<Harvester>,
            Has<Builder>,
        ),
        Ground,
    >,
    ids: Ids,
) {
    let now = tick.0;
    // Units ordered on in the same frame move as one command: they let go of their cells first,
    // as `AIGroup` releases its members' goals before handing out destinations.
    let order = ids.sorted(units.iter().map(|(e, ..)| e));
    for &e in &order {
        let Ok((e, _, _, _, mv, mobile, _, route, ordered, ..)) = units.get(e) else { continue };
        if let Some(goal) = mv.0
            && route.is_none_or(|r| r.goal != goal)
            && (ordered.is_some_and(|o| o.0 == goal) || mobile.aside.is_some())
        {
            nav.0.remove_goal(ids.id(e));
        }
    }
    for e in order {
        let Ok((e, tf, unit, team, mut mv, mut mobile, mut loco, route, ordered, harvester, builder)) = units.get_mut(e) else { continue };
        let pos = tf.pos.xz();
        let Some(goal) = mv.0 else {
            if let Some(route) = route {
                end_move(&mut commands, e, ids.id(e), &mut nav.0, &mut mobile, pos, None, route.adjusts);
            }
            continue;
        };
        if route.as_ref().is_some_and(|r| r.goal == goal) {
            continue;
        }
        let ordered = ordered.is_some_and(|o| o.0 == goal) || mobile.aside.is_some();
        if !ordered && let Some(mut route) = route.filter(|r| !r.adjusts && !r.aside) {
            // An errand's goal moved: follow it, re-planning when it has moved far enough.
            route.goal = goal;
            route.dest = goal.xz();
            continue;
        }
        if mobile.settled.is_some_and(|(g, at)| g == goal && at.distance(pos) < Num::ONE) {
            mv.0 = None;
            continue;
        }
        mobile.settled = None;
        let m = mover(ids.id(e), unit, *team, &data, &table, Some(&mobile), harvester, builder);
        let mut dest = goal.xz();
        if ordered {
            let adjusted = nav
                .0
                .adjust_destination(&m, &table.units, pos, dest, None, true)
                .unwrap_or_else(|| nav.0.snap_closest_goal_position(&m, &table.units, dest));
            nav.0.update_goal(m.id, m.radius, adjusted);
            dest = adjusted;
        }
        loco.start_move();
        mobile.final_position = None;
        let route = Route {
            goal,
            dest,
            path_goal: dest,
            path: None,
            waiting: true,
            adjusts: ordered,
            // A lone unit's free destination is kept as it was clicked (TheSuperHackers' fix in
            // `adjustDestination`); errands go exactly where they're sent.
            exact: !ordered || dest == goal.xz(),
            state_time: now,
            aside: false,
            revision: nav.0.revision(),
        };
        request_path(&mut queue, e, &mut mobile, now);
        commands.entity(e).insert(route);
    }
}

/// `AIUpdateInterface::requestPath`: joins the pathfind queue, or, asking again within three
/// frames, waits a second first.
fn request_path(queue: &mut PathQueue, e: Entity, mobile: &mut Mobile, now: u64) {
    mobile.waiting = true;
    if mobile.path_time.is_some_and(|t| t + REPATH_SPIN >= now) {
        mobile.queue_at = Some(now + SECOND);
        if mobile.stuck {
            mobile.ignore_collisions = now + 2 * SECOND;
            mobile.blocked_for = 0;
            mobile.is_blocked = false;
            mobile.stuck = false;
        }
        return;
    }
    if !queue.0.contains(&e) {
        queue.0.push_back(e);
    }
}

/// The move is over (`friend_endingMove`, then `update` with `m_movementComplete`): the path goes,
/// and the unit slides into its goal cell if it is near it, or else into the cell it is in, which
/// becomes its goal. A move to an exact point ends on that point when it is within a cell
/// (`AIInternalMoveToState::onExit` for ultra-accurate locomotors). An errand called off by its
/// own system (in reach of its target) just stops: its cell is where it stands.
#[allow(clippy::too_many_arguments)]
fn end_move(commands: &mut Commands, e: Entity, id: UnitId, nav: &mut NavGrid, mobile: &mut Mobile, pos: Vec2n, exact: Option<Vec2n>, adjusts: bool) {
    commands.entity(e).remove::<Route>();
    mobile.waiting = false;
    mobile.queue_at = None;
    if let Some(dest) = exact.filter(|d| d.distance(pos) < nav.cell) {
        mobile.final_position = Some(dest);
        nav.update_goal(id, mobile.radius, dest);
    } else if !adjusts {
        nav.update_goal(id, mobile.radius, pos);
    } else if let Some(goal) = nav.goal_position(id) {
        let goal = if goal.distance(pos) >= nav.cell { nav.snap_position(mobile.radius, pos) } else { goal };
        mobile.final_position = Some(goal);
        nav.update_goal(id, mobile.radius, goal);
    }
    mobile.through_units = false;
    if let Some(aside) = mobile.aside.take() {
        // Back to what it was doing.
        if let Some(resume) = aside.resume {
            commands.entity(e).insert((MoveTarget(Some(resume)), Ordered(resume)));
        }
    }
}

/// `Pathfinder::processPathfindQueue`: paths for the units waiting in turn, until the tick's
/// searches have looked at [`CELLS_PER_TICK`] cells.
#[allow(clippy::type_complexity)]
fn process_queue(
    tick: Res<SimTick>,
    data: Res<GameData>,
    mut nav: ResMut<Nav>,
    table: Res<Table>,
    mut queue: ResMut<PathQueue>,
    mut units: Query<(Entity, &Pose, &Unit, &PlayerId, &mut Mobile, Option<&mut Route>, Has<Harvester>, Has<Builder>), Ground>,
    mut asides: Local<Vec<(UnitId, UnitId)>>,
    diag: Option<ResMut<MoveDiag>>,
    mut aside_writer: MessageWriter<MoveAside>,
    ids: Ids,
) {
    let started = std::time::Instant::now();
    let now = tick.0;
    // Waiting out a quick re-request.
    for e in ids.sorted(units.iter().map(|(e, ..)| e)) {
        let Ok((e, _, _, _, mut mobile, ..)) = units.get_mut(e) else { continue };
        if mobile.queue_at.is_some_and(|t| now >= t) {
            mobile.queue_at = None;
            if !queue.0.contains(&e) {
                queue.0.push_back(e);
            }
        }
    }
    nav.0.cells_examined = 0;
    let mut searches = 0;
    while nav.0.cells_examined < CELLS_PER_TICK
        && let Some(e) = queue.0.pop_front()
    {
        let Ok((e, tf, unit, team, mut mobile, route, harvester, builder)) = units.get_mut(e) else { continue };
        let Some(mut route) = route else {
            mobile.waiting = false;
            continue;
        };
        if !mobile.waiting {
            continue;
        }
        mobile.waiting = false;
        searches += 1;
        let m = mover(ids.id(e), unit, *team, &data, &table, Some(&mobile), harvester, builder);
        let pos = tf.pos.xz();
        compute_path(&mut nav.0, &table.units, &m, &mut mobile, &mut route, pos, now, &mut asides);
        if route.adjusts
            && let Some(last) = route.path.as_ref().and_then(|p| p.last())
        {
            nav.0.update_goal(m.id, m.radius, last);
        }
    }
    for (unit, from) in asides.drain(..) {
        aside_writer.write(MoveAside { unit: ids.entity(unit), from: ids.entity(from) });
    }
    if let Some(mut diag) = diag {
        diag.record(started, searches, true);
    }
}

/// `AIUpdateInterface::computePath`.
#[allow(clippy::too_many_arguments)]
fn compute_path(
    nav: &mut NavGrid,
    units: &UnitTable,
    m: &Mover,
    mobile: &mut Mobile,
    route: &mut Route,
    pos: Vec2n,
    now: u64,
    asides: &mut Vec<(UnitId, UnitId)>,
) {
    if route.aside {
        // `AIMoveOutOfTheWayState::computePath`: keep the given path; stuck, ignore friends.
        if mobile.stuck {
            mobile.through_units = true;
        }
        mobile.path_time = Some(now);
        mobile.blocked_for = 0;
        mobile.stuck = false;
        return;
    }
    mobile.retry = false;
    let dest = route.dest;
    // Not a final goal (an errand's point) in plain sight: straight there.
    let mut path = if !route.adjusts && nav.is_line_passable(m, units, pos, dest, false, true) {
        Some(Path::straight(pos, dest))
    } else {
        let valid = nav.cell_of(dest).is_some();
        let found = valid.then(|| nav.find_path(m, units, pos, dest)).flatten();
        // Exact moves end on the point itself, not its cell (`updateLastNode` for ultra-accurate
        // locomotors): errands always, a lone unit's order when the path ends in or beside its cell
        // (a pinched cell gives way to its neighbour on the path).
        let beside = |l: Vec2n| {
            let (a, b) = (nav.unit_cell(l, m.radius), nav.unit_cell(dest, m.radius));
            (a.0 - b.0).abs() <= 1 && (a.1 - b.1).abs() <= 1
        };
        found.map(|mut p| {
            if route.exact && (!route.adjusts || p.last().is_some_and(beside)) {
                p.set_last(dest);
            }
            p
        })
    };
    if path.is_none() && route.path.is_none() {
        path = nav.find_closest_path(m, units, pos, dest, mobile.stuck, Num::ZERO).map(|(p, _)| p);
        mobile.retry = true;
    }
    match path {
        Some(p) => {
            for ally in nav.allies_in_the_way(m, units, &p) {
                asides.push((ally, m.id));
            }
            route.path = Some(p);
            route.revision = nav.revision();
        }
        None if route.path.is_some() && mobile.stuck => {
            // Stuck with nowhere better to go: stop and wait a second.
            route.path = None;
            mobile.queue_at = Some(now + SECOND);
            mobile.final_position = Some(nav.snap_position(m.radius, pos));
            mobile.waiting = true;
        }
        None => {}
    }
    mobile.path_time = Some(now);
    mobile.blocked_for = 0;
    mobile.is_blocked = false;
    mobile.stuck = false;
}

/// A unit asks `unit` to get out of its way (`aiMoveAwayFromUnit`).
#[derive(Message, Clone, Copy)]
struct MoveAside {
    unit: Entity,
    from: Entity,
}

/// `AIInternalMoveToState::update` and `AIUpdateInterface::doLocomotor`: follow the path, re-plan
/// when held up or when the grid changed, arrive, or (with no move) slide into the final position
/// and hold still.
#[allow(clippy::type_complexity)]
fn move_units(
    mut commands: Commands,
    tick: Res<SimTick>,
    data: Res<GameData>,
    mut nav: ResMut<Nav>,
    table: Res<Table>,
    mut queue: ResMut<PathQueue>,
    mut units: Query<
        (
            Entity,
            &mut Pose,
            &Unit,
            &PlayerId,
            &mut MoveTarget,
            &mut Speed,
            &mut Mobile,
            &mut Locomotor,
            Option<&mut Route>,
            Option<&Status>,
            Has<Harvester>,
            Has<Builder>,
        ),
        (Ground, Without<Exiting>),
    >,
    diag: Option<ResMut<MoveDiag>>,
    ids: Ids,
) {
    let started = std::time::Instant::now();
    let now = tick.0;
    for e in ids.sorted(units.iter().map(|(e, ..)| e)) {
        let Ok((e, mut tf, unit, team, mut mv, mut speed, mut mobile, mut loco, route, status, harvester, builder)) = units.get_mut(e) else {
            continue;
        };
        let pos = tf.pos.xz();
        let mut body = body_of(&tf, speed.0);
        if mobile.is_blocked {
            mobile.blocked_for += 1;
        } else {
            mobile.blocked_for = 0;
        }
        mobile.is_blocked = false;
        let top_speed = unit.speed * speed_mult(status);
        let mut moved = false;
        let mut still_blocked = false;
        if let Some(mut route) = route {
            let m = mover(ids.id(e), unit, *team, &data, &table, Some(&mobile), harvester, builder);
            match step_route(&mut nav.0, &table.units, &m, &mut mobile, &mut loco, &mut route, &mut body, &mut queue, e, top_speed, now) {
                Step2::Continue(blocked) => {
                    moved = true;
                    still_blocked = blocked;
                }
                Step2::Wait => {}
                Step2::Arrived | Step2::Failed => {
                    mobile.settled = Some((route.goal, pos));
                    mv.0 = None;
                    let exact = route.exact.then_some(route.dest);
                    let adjusts = route.adjusts;
                    end_move(&mut commands, e, ids.id(e), &mut nav.0, &mut mobile, pos, exact, adjusts);
                }
            }
        }
        if !moved {
            // `doLocomotor` with no goal: slide into the final position, at two cells a second.
            if let Some(fp) = mobile.final_position {
                let cell = nav.0.cell;
                let d = fp - body.pos;
                let len = d.length();
                if len < Num::ratio(5, 100) * cell {
                    body.pos = fp;
                    mobile.final_position = None;
                } else {
                    body.pos += d / len.max(Num::ONE) * (Num::TWO * cell * DT).min(len);
                }
            }
            loco.maintain(&mut body);
        }
        // Held up but no longer turning toward its way on: it counts as blocked for just this frame.
        if !still_blocked && mobile.blocked_for > 1 {
            mobile.blocked_for = 1;
        }
        mobile.max_blocked_speed = FAST;
        speed.0 = body.forward_speed().max(Num::ZERO);
        tf.pos = data.ground_n(body.pos);
        tf.yaw = yaw_of_body(body.angle);
    }
    if let Some(mut diag) = diag {
        diag.record(started, 0, false);
    }
}

enum Step2 {
    /// Moving; whether a unit still holds it up while it turns.
    Continue(bool),
    Wait,
    Arrived,
    Failed,
}

/// One step of `AIInternalMoveToState::update` and `doLocomotor` on a path.
#[allow(clippy::too_many_arguments)]
fn step_route(
    nav: &mut NavGrid,
    units: &UnitTable,
    m: &Mover,
    mobile: &mut Mobile,
    loco: &mut Locomotor,
    route: &mut Route,
    body: &mut Body,
    queue: &mut PathQueue,
    e: Entity,
    top_speed: Num,
    now: u64,
) -> Step2 {
    if let Some(aside) = &mobile.aside
        && now > aside.until
    {
        return Step2::Arrived;
    }
    if route.waiting {
        route.state_time = now;
        if mobile.waiting || mobile.queue_at.is_some() {
            return Step2::Wait;
        }
        let Some(last) = route.path.as_ref().and_then(|p| p.last()) else { return Step2::Failed };
        route.waiting = false;
        route.path_goal = route.dest;
        if route.adjusts {
            nav.update_goal(m.id, m.radius, last);
        } else {
            nav.remove_goal(m.id);
        }
    }
    let mut force = route.path.is_none() || route.revision != nav.revision();
    if mobile.stuck || mobile.blocked_for > BLOCKED_REPATH {
        force = true;
    }
    if (force || now - route.state_time > MIN_REPATH_TIME) && (force || !same_position(body.pos, route.path_goal, route.dest)) {
        route.state_time = now;
        route.path_goal = route.dest;
        if !mobile.waiting && mobile.queue_at.is_none() {
            request_path(queue, e, mobile, now);
        }
        if route.path.is_none() {
            return Step2::Wait;
        }
    }
    let Some(path) = route.path.as_ref() else { return Step2::Wait };
    let last = path.last().unwrap_or(route.dest);
    let (goal, along) = nav.point_on_path(m, units, path, body.pos);
    let cell = nav.cell;
    // `getLocomotorDistanceToGoal`: along the path, or straight to its end when that is further.
    let direct = body.pos.distance(last);
    let dist = if along < cell || along < direct { direct } else { along };
    if dist < loco.template.close_enough {
        return Step2::Arrived;
    }
    // `doLocomotor`, POSITION_ON_PATH.
    let mut speed = top_speed;
    let mut blocked = mobile.blocked_for > 0;
    if blocked && speed > mobile.max_blocked_speed {
        speed = mobile.max_blocked_speed;
        mobile.bump_limit = mobile.bump_limit.min(speed);
        mobile.bump_limit *= BUMP_EASE_DOWN;
        speed = mobile.bump_limit;
    } else {
        blocked = false;
        if mobile.bump_limit < FAST {
            mobile.bump_limit = mobile.bump_limit.max(speed * Num::ratio(2, 10)) * BUMP_EASE_UP;
        }
        speed = speed.min(mobile.bump_limit);
    }
    mobile.steer = Some(goal);
    loco.ultra_accurate = route.exact && dist < Num::TWO * cell;
    loco.move_towards(body, goal, along, speed, &mut blocked);
    Step2::Continue(blocked)
}

/// `isSamePosition`: the goal moved less than a tenth of the distance to it.
fn same_position(pos: Vec2n, prev: Vec2n, cur: Vec2n) -> bool {
    prev.distance_squared(cur) <= pos.distance_squared(cur) / Num::int(100)
}

/// The locomotor's body for a unit's pose moving at `speed` along its facing. The body's angle
/// is from +x toward +z; the pose's yaw turns -Z: the one is the other less a quarter turn,
/// negated.
fn body_of(pose: &Pose, speed: Num) -> Body {
    let angle = Angle::wrap(-Num::FRAC_PI_2 - pose.yaw.0);
    Body { pos: pose.pos.xz(), angle, vel: Vec2n::from_angle(angle.0) * speed }
}

/// The pose yaw that faces the way a body at `angle` does.
fn yaw_of_body(angle: Angle) -> Angle {
    Angle::wrap(-Num::FRAC_PI_2 - angle.0)
}

/// A unit's state as the others see it when they bump into it.
#[derive(Clone)]
struct Snap {
    entity: Entity,
    id: UnitId,
    pos: Vec2n,
    dir: Vec2n,
    vel: Vec2n,
    radius: Num,
    infantry: bool,
    dozer: bool,
    /// `isMoving`.
    moving: bool,
    /// `m_locomotorGoalType != NONE`: steering along a path.
    steering: bool,
    waiting: bool,
    busy: bool,
    idle: bool,
    /// Ticks it has been held up.
    blocked_for: u32,
    /// Pointing within 6° of where its path leads (`needToRotate` is false).
    aligned: bool,
    /// Where its move goes (`getGoalPosition`), with a goal cell (`getPathfindGoalCell`).
    goal: Option<Vec2n>,
    aside_from: [UnitId; 2],
    ignoring: bool,
}

/// `AIUpdateInterface::hasHigherPathPriority`: construction units, then vehicles over infantry,
/// then the unit in front.
fn higher_priority(a: &Snap, b: &Snap) -> bool {
    if a.dozer != b.dozer {
        return a.dozer;
    }
    if a.infantry != b.infantry {
        return !a.infantry;
    }
    if a.dir.dot(b.dir) <= Num::ZERO {
        return a.id < b.id;
    }
    let ahead = (a.dir + b.dir).dot(b.pos - a.pos);
    if ahead > Num::ZERO {
        return false;
    }
    if ahead < Num::ZERO {
        return true;
    }
    a.id < b.id
}

/// Angle from `a`'s facing to the direction of `p` (`getRelativeAngle2D`).
fn relative_angle(a: &Snap, p: Vec2n) -> Num {
    angle_between(a.dir, p - a.pos)
}

/// The signed angle turning `from` onto `to` (as `Vec2::angle_to`); zero for a point on top.
fn angle_between(from: Vec2n, to: Vec2n) -> Num {
    if to.length_squared() < Num::ratio(1, 100_000_000) {
        return Num::ZERO;
    }
    from.perp_dot(to).atan2(from.dot(to))
}

/// `AIUpdateInterface::blockedBy`: `a` can't keep going for `b`.
fn blocked_by(a: &Snap, b: &Snap, cell: Num) -> bool {
    if let Some(goal) = a.goal
        && (goal.x - a.pos.x).abs() < cell
        && (goal.y - a.pos.y).abs() < cell
    {
        // Approaching its goal, it ignores what's in the way.
        return false;
    }
    let d = a.pos - b.pos;
    let cur = d.length_squared();
    // `INFANTRY_MOVES_THROUGH_INFANTRY` (defined in Generals' `AIPathfind.h`): soldiers never
    // hold up soldiers.
    if a.infantry && b.infantry {
        return false;
    }
    if cur < cell * cell * Num::ratio(1, 10_000) {
        return higher_priority(b, a);
    }
    let dot = a.dir.dot(b.dir);
    if a.blocked_for > crate::TICK_HZ && dot <= Num::ZERO {
        return false;
    }
    let collision = relative_angle(a, b.pos);
    let other = relative_angle(b, a.pos);
    let mut limit = Num::FRAC_PI_4;
    if collision.abs() > Num::FRAC_PI_2 {
        return false;
    }
    if !b.steering {
        limit *= Num::ratio(3, 4);
    }
    if collision.abs() > limit {
        if dot <= Num::ZERO {
            return false;
        }
        if b.steering && other.abs() > limit {
            // Running into each other? Unit vectors one step on: closer, or apart.
            let next = d + (a.dir - b.dir);
            if cur > next.length_squared() {
                if higher_priority(a, b) {
                    return false;
                }
            } else {
                return false;
            }
        } else {
            return false;
        }
    }
    true
}

/// `AIUpdateInterface::calculateMaxBlockedSpeed`: the speed `a` can keep without running into `b`.
fn max_blocked_speed(a: &Snap, b: &Snap) -> Num {
    let to = (b.pos - a.pos).normalize_or_zero();
    let factor = to.dot(b.dir);
    if factor < Num::ZERO {
        return Num::ZERO;
    }
    let away = b.vel.length() * factor;
    let toward = to.dot(a.dir);
    // Barely closing in (or not at all), it may go as fast as it likes; this keeps the quotient
    // in range.
    if away >= toward * FAST {
        return FAST;
    }
    away / toward
}

/// Units bumping into units (`PhysicsBehavior::onCollide` to `AIUpdateInterface::processCollision`):
/// held-up units slow to what the unit ahead allows, wait, ask it out of the way, or count as
/// stuck; idle units on top of each other spread out.
#[allow(clippy::type_complexity)]
fn collide(
    tick: Res<SimTick>,
    data: Res<GameData>,
    mut nav: ResMut<Nav>,
    table: Res<Table>,
    mut units: Query<(Entity, &Pose, &Unit, &PlayerId, &Speed, &mut Mobile, Option<&Route>, &MoveTarget, Busy, Has<Builder>, Has<Harvester>), Ground>,
    mut asides: MessageWriter<MoveAside>,
    mut commands: Commands,
    ids: Ids,
) {
    let now = tick.0;
    let cell = nav.0.cell;
    let snaps: Vec<Snap> = ids
        .sorted(units.iter().map(|(e, ..)| e))
        .into_iter()
        .filter_map(|e| units.get(e).ok())
        .map(|(e, tf, unit, _, speed, mobile, route, mv, b, builder, _)| {
            let dir = tf.forward_xz();
            // `needToRotate`: more than 6° off the point it steers for.
            let to = mobile.steer.filter(|_| route.is_some_and(|r| r.path.is_some())).map(|s| s - tf.pos.xz());
            let aligned =
                to.is_none_or(|to| to.length_squared() < Num::ratio(1, 1_000_000) || angle_between(dir, to).abs() <= Num::PI / Num::int(30));
            Snap {
                entity: e,
                id: ids.id(e),
                pos: tf.pos.xz(),
                dir,
                vel: dir * speed.0,
                radius: unit.radius,
                infantry: data.catalog.unit(&unit.def).is_some_and(|d| matches!(d.kind, UnitKind::Infantry | UnitKind::Squad)),
                dozer: builder,
                moving: mv.0.is_some() || mobile.aside.is_some(),
                steering: route.is_some_and(|r| r.path.is_some()),
                waiting: mobile.waiting,
                busy: busy(b),
                idle: mv.0.is_none() && mobile.aside.is_none(),
                blocked_for: mobile.blocked_for,
                aligned: aligned && !mobile.waiting,
                goal: route.map(|r| r.dest),
                aside_from: mobile.aside.as_ref().map_or([0, 0], |a| a.from),
                ignoring: mobile.ignore_collisions > now || mobile.through_units,
            }
        })
        .collect();
    // Buckets of a few cells for finding neighbours.
    let size = cell * Num::int(4);
    let bucket = |p: Vec2n| ((p.x / size).floor_int() as i32, (p.y / size).floor_int() as i32);
    let mut grid: LookupMap<(i32, i32), Vec<usize>> = LookupMap::new();
    for (i, s) in snaps.iter().enumerate() {
        grid.get_or_insert_with(bucket(s.pos), Vec::new).push(i);
    }
    let mut outcomes: BTreeMap<usize, Outcome> = BTreeMap::new();
    let mut relocate: Vec<(Entity, Vec2n)> = Vec::new();
    for (i, a) in snaps.iter().enumerate() {
        let (bx, by) = bucket(a.pos);
        let mut near: Vec<usize> =
            (bx - 1..=bx + 1).flat_map(|x| (by - 1..=by + 1).map(move |y| (x, y))).filter_map(|k| grid.get(&k)).flatten().copied().collect();
        near.sort_unstable();
        for j in near {
            if i == j {
                continue;
            }
            let b = &snaps[j];
            if a.pos.distance(b.pos) >= a.radius + b.radius {
                continue;
            }
            let out = outcomes.entry(i).or_default();
            if a.ignoring {
                continue;
            }
            if a.moving {
                if !blocked_by(a, b, cell) {
                    continue;
                }
                out.blocked = true;
                if b.moving && b.waiting {
                    continue;
                }
                out.max_speed = out.max_speed.min(max_blocked_speed(a, b));
                // A vehicle held up by infantry asks it out of the way.
                if !b.aside_from.contains(&a.id) && b.infantry && !a.infantry {
                    if !b.busy {
                        asides.write(MoveAside { unit: b.entity, from: a.entity });
                    }
                    continue;
                }
                if a.aligned {
                    if !b.moving {
                        out.stuck = true;
                    } else if blocked_by(b, a, cell) && b.aligned && !higher_priority(a, b) {
                        // Deadlocked: the lower priority unit gets out of the way.
                        asides.write(MoveAside { unit: a.entity, from: b.entity });
                    }
                } else {
                    out.rotating = true;
                }
            } else if !b.moving && a.pos.distance_squared(b.pos) < cell * cell / Num::int(4) && a.idle && !a.busy {
                // On top of each other: the idle one finds a cell of its own.
                relocate.push((a.entity, a.pos));
            }
        }
    }
    for (i, out) in outcomes {
        let Ok((.., mut mobile, _, _, _, _, _)) = units.get_mut(snaps[i].entity) else { continue };
        if out.blocked {
            mobile.is_blocked = true;
            mobile.max_blocked_speed = mobile.max_blocked_speed.min(out.max_speed);
            // Generals' one frame blocked is one tick here.
            if mobile.blocked_for == 0 || out.rotating {
                mobile.blocked_for = 1;
            }
            if out.stuck {
                mobile.stuck = true;
            }
        }
    }
    for (e, pos) in relocate {
        let Ok((_, _, unit, team, _, mobile, _, _, _, builder, harvester)) = units.get(e) else { continue };
        let m = mover(ids.id(e), unit, *team, &data, &table, Some(mobile), harvester, builder);
        if let Some(spot) = nav.0.adjust_to_possible_destination(&m, &table.units, pos, pos)
            && spot.distance(pos) > Num::ratio(1, 100)
        {
            nav.0.update_goal(m.id, m.radius, spot);
            let goal = data.ground_n(spot);
            commands.entity(e).insert((MoveTarget(Some(goal)), Ordered(goal)));
        }
    }
}

#[derive(Clone, Copy)]
struct Outcome {
    blocked: bool,
    stuck: bool,
    rotating: bool,
    max_speed: Num,
}

impl Default for Outcome {
    fn default() -> Self {
        Outcome { blocked: false, stuck: false, rotating: false, max_speed: FAST }
    }
}

type AsideQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Pose,
        &'static Unit,
        &'static PlayerId,
        &'static mut MoveTarget,
        &'static mut Mobile,
        Option<&'static mut Route>,
        Busy,
        Has<Harvester>,
        Has<Builder>,
    ),
    Ground,
>;

/// A unit's path and footprint as they stand this frame: one handed out this frame, else its
/// route's.
fn path_of(units: &AsideQuery, given: &LookupMap<Entity, Path>, e: Entity) -> Option<(Path, CellRadius)> {
    let (.., mobile, route, _, _, _) = units.get(e).ok()?;
    let path = given.get(&e).cloned().or_else(|| route.and_then(|r| r.path.clone()))?;
    Some((path, mobile.radius))
}

/// `AIUpdateInterface::privateMoveAwayFromUnit`: a path that takes the unit clear of the asker's
/// path (and the previous asker's), followed for up to ten seconds (`AI_MOVE_OUT_OF_THE_WAY`);
/// the friends on that path are asked in turn (`moveAllies`, two deep).
#[allow(clippy::type_complexity)]
fn move_aside(
    mut requests: MessageReader<MoveAside>,
    mut commands: Commands,
    tick: Res<SimTick>,
    data: Res<GameData>,
    mut nav: ResMut<Nav>,
    table: Res<Table>,
    mut units: AsideQuery,
    ids: Ids,
) {
    let now = tick.0;
    let mut pending: Vec<(MoveAside, u32)> = requests.read().map(|r| (*r, 1)).collect();
    pending.reverse();
    // Paths handed out this frame, before their routes are in place.
    let mut given: LookupMap<Entity, Path> = LookupMap::new();
    while let Some((req, depth)) = pending.pop() {
        if given.contains_key(&req.unit) || req.unit == req.from {
            continue;
        }
        let Some((asker_path, asker_radius)) = path_of(&units, &given, req.from) else { continue };
        let prev = units.get(req.unit).ok().and_then(|(.., mobile, _, _, _, _)| mobile.aside.as_ref().map(|a| a.from[0]));
        let prev_path = prev.filter(|&p| p != 0).and_then(|p| path_of(&units, &given, ids.entity(p))).map(|(p, _)| p);
        let Ok((e, tf, unit, team, mut mv, mut mobile, route, b, harvester, builder)) = units.get_mut(req.unit) else { continue };
        if busy(b) {
            continue;
        }
        let from_id = ids.id(req.from);
        if let Some(aside) = &mobile.aside
            && aside.from.contains(&from_id)
        {
            if mobile.is_blocked {
                mobile.ignore_collisions = now + 2 * SECOND;
            }
            continue;
        }
        let prev = mobile.aside.as_ref().map_or(0, |a| a.from[0]);
        let resume = mobile.aside.as_ref().map_or_else(|| mv.0.filter(|_| route.as_ref().is_some_and(|r| !r.aside)), |a| a.resume);
        let m = mover(ids.id(e), unit, *team, &data, &table, Some(&mobile), harvester, builder);
        let pos = tf.pos.xz();
        let mut path = nav.0.move_away_from_path(&m, &table.units, pos, asker_radius, &asker_path, prev_path.as_ref());
        if path.is_none() && !mobile.through_units {
            mobile.through_units = true;
            let m = Mover { through_units: true, ..m };
            path = nav.0.move_away_from_path(&m, &table.units, pos, asker_radius, &asker_path, prev_path.as_ref());
        }
        let Some(path) = path else { continue };
        let Some(last) = path.last() else { continue };
        given.insert(e, path.clone());
        if depth < 2 {
            for ally in nav.0.allies_in_the_way(&m, &table.units, &path) {
                pending.push((MoveAside { unit: ids.entity(ally), from: e }, depth + 1));
            }
        }
        nav.0.update_goal(m.id, m.radius, last);
        let goal = data.ground_n(last);
        mobile.aside = Some(Aside { from: [from_id, prev], until: now + ASIDE_TIME, resume });
        mobile.waiting = false;
        mobile.queue_at = None;
        mobile.final_position = None;
        mv.0 = Some(goal);
        let route = Route {
            goal,
            dest: last,
            path_goal: last,
            path: Some(path),
            waiting: false,
            adjusts: true,
            exact: false,
            state_time: now,
            aside: true,
            revision: nav.0.revision(),
        };
        commands.entity(e).insert((route, Ordered(goal)));
    }
}

/// `CNC_DIAG`: the slowest tick's route planning and steering, and path searches, each second.
#[derive(Resource, Default)]
struct MoveDiag {
    plan_worst: Duration,
    steer_worst: Duration,
    steer_total: Duration,
    searches: usize,
    frames: u32,
}

impl MoveDiag {
    fn record(&mut self, started: std::time::Instant, searches: usize, planning: bool) {
        let took = started.elapsed();
        if planning {
            self.plan_worst = self.plan_worst.max(took);
            self.searches += searches;
        } else {
            self.steer_worst = self.steer_worst.max(took);
            self.steer_total += took;
            self.frames += 1;
        }
    }
}

/// Logs once a second of wall time: a diagnostic only, it changes no game state.
fn report_diag(mut diag: ResMut<MoveDiag>, mut since: Local<Option<std::time::Instant>>) {
    let now = std::time::Instant::now();
    if since.is_some_and(|t| now - t < Duration::from_secs(1)) {
        return;
    }
    *since = Some(now);
    if diag.frames > 0 {
        info!(
            "movement: planning worst {} ms ({} searches), steering worst {} ms avg {} ms over {} frames",
            Millis(diag.plan_worst),
            diag.searches,
            Millis(diag.steer_worst),
            Millis(diag.steer_total / diag.frames),
            diag.frames
        );
    }
    *diag = MoveDiag::default();
}

/// Climbs aircraft to cruise height and holds them there over the terrain; a helicopter held
/// down to take passengers on or off descends to the ground instead. Helicopters fly straight to
/// their move goal.
#[allow(clippy::type_complexity)]
pub fn fly(
    data: Res<GameData>,
    mut q: Query<(&mut Pose, &mut Flying, Has<Touchdown>, &mut MoveTarget, &mut Speed, &Unit, Option<&Status>), (Without<Jet>, Without<Garrisoned>)>,
) {
    const CLIMB_RATE: Num = Num::int(6);
    for (mut tf, mut flying, down, mut mv, mut speed, unit, status) in &mut q {
        let goal = if down { Num::ZERO } else { flying.cruise };
        let step = CLIMB_RATE * DT;
        let altitude = flying.altitude;
        flying.altitude = altitude + (goal - altitude).clamp(-step, step);
        speed.0 = Num::ZERO;
        if let Some(target) = mv.0
            && flying.up()
        {
            let to = target.xz() - tf.pos.xz();
            let left = to.length();
            let reach = (unit.radius * Num::HALF).max(Num::ONE);
            if left <= reach {
                mv.0 = None;
            } else {
                let dir = to / left;
                tf.yaw = tf.yaw.toward(yaw_facing(to), unit.turn_rate * DT);
                let top = unit.speed * speed_mult(status);
                let alignment = tf.forward_xz().dot(dir).max(Num::ZERO);
                let flown = top * alignment * alignment;
                speed.0 = flown;
                let travel = (flown.max(top * Num::ratio(3, 10)) * DT).min(left);
                let at = tf.pos.xz() + dir * travel;
                tf.pos.x = at.x;
                tf.pos.z = at.y;
            }
        }
        tf.pos.y = data.ground_n(tf.pos.xz()).y + flying.altitude;
    }
}

/// A turret's yaw from the unit's facing (radians about +Y, 0 forward), and what it was a tick
/// ago, for the view to blend between.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct Turret {
    pub yaw: Angle,
    pub prev: Angle,
}

/// Turrets turn toward their unit's attack target at the turret speed, and back to rest without one.
fn aim_turrets(mut units: Query<(&Pose, &AttackTarget, &Unit, &mut Turret)>, targets: Query<&Pose>) {
    for (pose, atk, unit, mut turret) in &mut units {
        // Yaw in the unit's frame that turns -Z (model forward) toward the target; rest pose otherwise.
        let want = atk
            .0
            .and_then(|e| targets.get(e).ok())
            .map(|target| crate::pose::rotate_y(target.pos - pose.pos, Angle(-pose.yaw.0)))
            .filter(|d| d.xz().length_squared() > Num::ratio(1, 10_000))
            .map_or(Angle::ZERO, |d| Angle::wrap((-d.x).atan2(-d.z)));
        let step = unit.turret_speed * DT;
        turret.prev = turret.yaw;
        turret.yaw = turret.yaw.toward(want, step);
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;

    #[test]
    fn turrets_turn_toward_the_target_at_the_turret_speed_the_short_way() {
        let mut world = World::new();
        let unit = Unit {
            def: String::new(),
            speed: Num::ZERO,
            turn_rate: Num::ZERO,
            turret_speed: Num::int(3),
            radius: Num::ONE,
            pick_radius: Num::ONE,
            height: Num::ONE,
        };
        // Facing -Z; the target straight behind and a little to the right (+X): half a turn less a
        // bit, so the short way round is clockwise, through +X.
        let target = world.spawn(Pose::at(crate::num::Vec3n::new(Num::ratio(1, 10), Num::ZERO, Num::int(50)))).id();
        let shooter = world.spawn((Pose::default(), AttackTarget(Some(target)), unit, Turret::default())).id();
        world.run_system_once(aim_turrets).unwrap();
        let turret = *world.get::<Turret>(shooter).unwrap();
        // 3 rad/s for a tick; the target's yaw is atan2(-0.1, -50), just short of -π.
        assert_eq!(turret.yaw, Angle::ZERO.turned(-Num::int(3) * DT));
        for _ in 0..60 {
            world.run_system_once(aim_turrets).unwrap();
        }
        // atan2(-0.1, -50) = -π + atan(0.1 / 50).
        let want = -std::f32::consts::PI + (0.1f32 / 50.0).atan();
        let yaw = world.get::<Turret>(shooter).unwrap().yaw.0.to_f32();
        assert!((yaw - want).abs() < 1e-5, "it settles on the target: {yaw} vs {want}");
        // The target steps across to the left: the turret crosses the back (±π) by a hair rather
        // than swinging all the way round.
        world.entity_mut(target).insert(Pose::at(crate::num::Vec3n::new(-Num::ratio(1, 10), Num::ZERO, Num::int(50))));
        world.run_system_once(aim_turrets).unwrap();
        let yaw = world.get::<Turret>(shooter).unwrap().yaw.0.to_f32();
        assert!((yaw + want).abs() < 1e-5, "{yaw} vs {}", -want);
        // The aim is in the unit's frame: a unit facing -X (a quarter turn) with its target ahead
        // keeps its turret at rest.
        let ahead = world.spawn(Pose::at(crate::num::Vec3n::new(Num::int(-50), Num::ZERO, Num::ZERO))).id();
        let turned = Pose { yaw: Angle(Num::FRAC_PI_2), ..default() };
        let unit = Unit {
            def: String::new(),
            speed: Num::ZERO,
            turn_rate: Num::ZERO,
            turret_speed: Num::int(3),
            radius: Num::ONE,
            pick_radius: Num::ONE,
            height: Num::ONE,
        };
        let other = world.spawn((turned, AttackTarget(Some(ahead)), unit, Turret::default())).id();
        world.run_system_once(aim_turrets).unwrap();
        assert!(world.get::<Turret>(other).unwrap().yaw.0.abs() < Num::ratio(1, 100_000));
        // With no target it turns back to rest.
        world.entity_mut(shooter).insert(AttackTarget(None));
        for _ in 0..60 {
            world.run_system_once(aim_turrets).unwrap();
        }
        assert_eq!(world.get::<Turret>(shooter).unwrap().yaw, Angle::ZERO);
    }

    fn snap(id: u64, x: i32, infantry: bool) -> Snap {
        Snap {
            entity: Entity::PLACEHOLDER,
            id,
            pos: Vec2n::new(Num::int(x), Num::ZERO),
            dir: Vec2n::X,
            vel: Vec2n::ZERO,
            radius: Num::TWO,
            infantry,
            dozer: false,
            moving: true,
            steering: true,
            waiting: false,
            busy: false,
            idle: false,
            blocked_for: 0,
            aligned: true,
            goal: Some(Vec2n::new(Num::int(100), Num::ZERO)),
            aside_from: [0, 0],
            ignoring: false,
        }
    }

    #[test]
    fn soldiers_never_hold_up_soldiers() {
        // Both heading +x, the second just ahead of the first (`blockedBy`).
        let cell = Num::int(4);
        assert!(!blocked_by(&snap(1, 0, true), &snap(2, 3, true), cell), "infantry run through infantry");
        assert!(blocked_by(&snap(1, 0, false), &snap(2, 3, false), cell), "a vehicle is held up by the one ahead");
        assert!(blocked_by(&snap(1, 0, true), &snap(2, 3, false), cell), "a soldier is held up by a vehicle");
    }

    #[test]
    fn the_angle_between_directions_is_signed_counterclockwise() {
        let close = |a: Num, b: Num| (a - b).abs() < Num::ratio(1, 100_000);
        let (x, y) = (Vec2n::X, Vec2n::Y);
        assert!(close(angle_between(x, y * Num::int(5)), Num::FRAC_PI_2), "+x to +y is a quarter turn left");
        assert!(close(angle_between(x, -y), -Num::FRAC_PI_2), "+x to -y is a quarter turn right");
        assert!(close(angle_between(x, x + y), Num::FRAC_PI_4));
        assert!(close(angle_between(x, -x).abs(), Num::PI));
        assert_eq!(angle_between(x, Vec2n::ZERO), Num::ZERO, "a point on top is dead ahead");
    }

    #[test]
    fn a_held_up_unit_keeps_the_speed_of_the_unit_ahead() {
        let mut a = snap(1, 0, false);
        let mut b = snap(2, 3, false);
        b.vel = Vec2n::new(Num::int(3), Num::ZERO);
        assert_eq!(max_blocked_speed(&a, &b), Num::int(3), "ahead, going its way at 3");
        // Ahead and off to the side, going its way: only the part of its speed along the line
        // between them, over how much of the follower's heading points at it.
        b.pos = Vec2n::new(Num::int(3), Num::int(3));
        assert!((max_blocked_speed(&a, &b) - Num::int(3)).abs() < Num::ratio(1, 10_000));
        b.dir = -Vec2n::X;
        assert_eq!(max_blocked_speed(&a, &b), Num::ZERO, "coming the other way: stop");
        // Heading past it, or all but past it: no limit.
        b.dir = Vec2n::X;
        a.dir = Vec2n::new(Num::ONE, -Num::ONE).normalize_or_zero();
        assert_eq!(max_blocked_speed(&a, &b), FAST);
        b.pos = Vec2n::new(Num::int(3), Num::ZERO);
        a.dir = Vec2n::new(Num::ratio(1, 10_000_000), -Num::ONE);
        assert_eq!(max_blocked_speed(&a, &b), FAST);
    }
}
