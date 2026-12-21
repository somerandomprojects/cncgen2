//! GLA tunnel network (`RtsTunnelAccessComponentData` on the entrance and its exits). Each side's
//! tunnels share one network, like Generals' `TunnelTracker`: a unit that walks into any of them
//! (to the structure's garrison point) can come out of any other, and when the side's last tunnel
//! falls everyone inside dies. Infantry may always enter; vehicles once the network has its
//! "Vehicle Access" upgrade (the upgrade the tunnels list). The data has no capacity; Generals'
//! `MaxTunnelCapacity` of 10 is used.
//!
//! Units inside keep their entity (health, veterancy, upgrades) but are parked off the map,
//! hidden, unselectable and without orders until they leave.

use bevy::prelude::*;

use crate::num::{Angle, Num, Vec3n, n};
use crate::pose::{Basis, Pose, yaw_facing};

use super::animation::Dying;
use super::construction::UnderConstruction;
use super::players::SLOTS;
use super::units::{AttackTarget, Flying, Health, MoveTarget, PlayerId, Structure, Unit};
use super::upgrades::Upgraded;
use super::{GameData, Step};
use crate::blueprint::{TunnelAccess, UnitKind};

/// Units one side's network holds (Generals' `MaxTunnelCapacity`).
pub const CAPACITY: usize = 10;
/// Where units inside wait: off the map, where nothing sees or reaches them.
const PARKED: Vec3n = Vec3n::new(Num::int(100_000), Num::int(-1000), Num::int(100_000));

/// A finished tunnel structure.
#[derive(Component)]
pub struct Tunnel(pub TunnelAccess);

/// Units inside each side's network, in the order they went in.
#[derive(Resource, Default)]
pub struct TunnelNetwork(pub [Vec<Entity>; SLOTS]);

/// A unit inside a network.
#[derive(Component)]
pub struct InTunnel;

/// A unit walking into a tunnel, to `goal` by its mouth.
#[derive(Component)]
pub struct Entering {
    pub tunnel: Entity,
    pub goal: Vec3n,
}

/// Take a unit into a tunnel (it walks there first).
#[derive(Message)]
pub struct EnterTunnel {
    pub unit: Entity,
    pub tunnel: Entity,
}

/// Let a unit out of its side's network at `tunnel`.
#[derive(Message)]
pub struct ExitTunnel {
    pub unit: Entity,
    pub tunnel: Entity,
}

pub fn plugin(app: &mut App) {
    app.init_resource::<TunnelNetwork>()
        .add_message::<EnterTunnel>()
        .add_message::<ExitTunnel>()
        .add_systems(FixedUpdate, (track_tunnels, keep_parked).before(Step::Input))
        .add_systems(FixedUpdate, (order_entry, arrive, exit, cave_in).chain().in_set(Step::Combat));
}

/// Where a tunnel takes units in and lets them out, world space.
pub fn mouth(tf: &Pose, access: &TunnelAccess) -> Vec3n {
    tf.pos + Basis::of(tf).apply(Vec3n::from_vec3(access.garrison_point))
}

/// Where units leaving a tunnel head: out from its mouth, away from the structure's centre.
pub fn exit_point(tf: &Pose, access: &TunnelAccess) -> Vec3n {
    let mouth = mouth(tf, access);
    let out = (mouth - tf.pos).xz().normalize_or(tf.forward_xz()).extend_xz(Num::ZERO);
    mouth + out * n(access.rally_distance)
}

/// Where a unit walks to go in: the mouth, or (when the mouth lies inside the structure's
/// footprint) the first open ground out from it.
fn approach(nav: &super::Nav, tf: &Pose, access: &TunnelAccess, radius: Num) -> Vec3n {
    let mouth = mouth(tf, access);
    let out = (exit_point(tf, access) - mouth).normalize_or_zero();
    (0..40).map(|i| mouth + out * Num::from_int(i * 2)).find(|p| nav.passable(p.xz(), radius)).unwrap_or(mouth)
}

/// Whether a unit of `kind` may use a network; vehicles need the network's vehicle upgrade.
pub fn admits(kind: UnitKind, vehicles: bool) -> bool {
    match kind {
        UnitKind::Infantry | UnitKind::Squad => true,
        UnitKind::Vehicle => vehicles,
        _ => false,
    }
}

/// Tunnels that finished building join their side's network.
fn track_tunnels(
    mut commands: Commands,
    data: Res<GameData>,
    new: Query<(Entity, &Unit), (With<Structure>, Without<Tunnel>, Without<UnderConstruction>, Without<Dying>)>,
) {
    for (e, unit) in &new {
        if let Some(access) = data.catalog.unit(&unit.def).and_then(|d| d.tunnel.clone()) {
            commands.entity(e).insert(Tunnel(access));
        }
    }
}

/// Units inside stay parked and without orders.
fn keep_parked(
    mut commands: Commands,
    tick: Res<super::SimTick>,
    mut inside: Query<(Entity, &mut Pose, &mut MoveTarget, &mut AttackTarget), With<InTunnel>>,
) {
    for (e, mut tf, mut mv, mut atk) in &mut inside {
        if tf.pos != PARKED {
            tf.pos = PARKED;
            commands.entity(e).insert(super::units::Teleported(tick.0));
        }
        mv.0 = None;
        atk.0 = None;
    }
}

/// Whether `team`'s network lets vehicles in: one of its tunnels has an upgrade applied.
fn vehicles_allowed(team: PlayerId, tunnels: &Query<(Entity, &Pose, &Unit, &PlayerId, &Tunnel, Option<&Upgraded>), Without<Dying>>) -> bool {
    tunnels.iter().any(|(_, _, _, t, _, up)| *t == team && up.is_some_and(|u| !u.applied.is_empty()))
}

#[allow(clippy::type_complexity)]
fn order_entry(
    mut commands: Commands,
    data: Res<GameData>,
    mut orders: MessageReader<EnterTunnel>,
    nav: Res<super::Nav>,
    tunnels: Query<(Entity, &Pose, &Unit, &PlayerId, &Tunnel, Option<&Upgraded>), Without<Dying>>,
    units: Query<(&Unit, &PlayerId, Has<Flying>), (Without<Structure>, Without<InTunnel>)>,
) {
    for order in orders.read() {
        let Ok((_, tf, _, tunnel_team, Tunnel(access), _)) = tunnels.get(order.tunnel) else { continue };
        let Ok((unit, team, flying)) = units.get(order.unit) else { continue };
        let kind = data.catalog.unit(&unit.def).map_or(UnitKind::Other, |d| d.kind);
        if team != tunnel_team || flying || !admits(kind, vehicles_allowed(*team, &tunnels)) {
            continue;
        }
        let goal = approach(&nav, tf, access, unit.radius);
        commands.entity(order.unit).insert((Entering { tunnel: order.tunnel, goal }, MoveTarget(Some(goal)), AttackTarget(None)));
    }
}

/// Units that reach the mouth go in, while the network has room; a new order cancels the walk.
#[allow(clippy::type_complexity)]
fn arrive(
    mut commands: Commands,
    tick: Res<super::SimTick>,
    mut network: ResMut<TunnelNetwork>,
    tunnels: Query<(&Pose, &Unit, &Tunnel), Without<Dying>>,
    mut walkers: Query<(Entity, &crate::SimId, &mut Pose, &Unit, &PlayerId, &Entering, &MoveTarget), (Without<Tunnel>, Without<Dying>)>,
) {
    for (e, _, mut tf, unit, team, entering, mv) in walkers.iter_mut().sort::<&crate::SimId>() {
        let Ok((ttf, tunnel_unit, Tunnel(access))) = tunnels.get(entering.tunnel) else {
            commands.entity(e).remove::<Entering>();
            continue;
        };
        // Another order takes the unit elsewhere.
        if mv.0.is_some_and(|goal| goal.xz().distance(entering.goal.xz()) > Num::HALF) {
            commands.entity(e).remove::<Entering>();
            continue;
        }
        let there = tf.pos.xz().distance(entering.goal.xz()) <= n(access.garrison_point_error) + unit.radius + Num::TWO;
        let at_wall = tf.pos.xz().distance(ttf.pos.xz()) <= tunnel_unit.pick_radius + unit.radius + Num::TWO;
        if !there && !at_wall {
            continue;
        }
        let inside = &mut network.0[team.index()];
        if inside.len() >= CAPACITY {
            commands.entity(e).remove::<Entering>().insert(MoveTarget(None));
            continue;
        }
        inside.push(e);
        debug!("{} went into {team:?}'s tunnels ({} inside)", unit.def, inside.len());
        tf.pos = PARKED;
        commands.entity(e).remove::<Entering>().insert((InTunnel, MoveTarget(None), super::units::Teleported(tick.0)));
    }
}

fn exit(
    mut commands: Commands,
    tick: Res<super::SimTick>,
    data: Res<GameData>,
    mut orders: MessageReader<ExitTunnel>,
    mut network: ResMut<TunnelNetwork>,
    tunnels: Query<(&Pose, &PlayerId, &Tunnel), Without<Dying>>,
    mut inside: Query<(&mut Pose, &PlayerId), (With<InTunnel>, Without<Tunnel>)>,
) {
    for order in orders.read() {
        let (Ok((ttf, tunnel_team, Tunnel(access))), Ok((mut tf, team))) = (tunnels.get(order.tunnel), inside.get_mut(order.unit)) else {
            continue;
        };
        if tunnel_team != team {
            continue;
        }
        network.0[team.index()].retain(|u| *u != order.unit);
        let from = data.ground_n(mouth(ttf, access).xz());
        let to = data.ground_n(exit_point(ttf, access).xz());
        *tf = Pose { pos: from, yaw: yaw_facing((to - from).xz()), pitch: Angle::ZERO, roll: Angle::ZERO };
        commands.entity(order.unit).remove::<InTunnel>().insert((MoveTarget(Some(to)), super::units::Teleported(tick.0)));
    }
}

/// When a side has no tunnel left standing, the units inside die (Generals' cave-in).
fn cave_in(mut network: ResMut<TunnelNetwork>, tunnels: Query<&PlayerId, (With<Tunnel>, Without<Dying>)>, mut health: Query<&mut Health>) {
    for team in (0..SLOTS as u8).map(PlayerId) {
        let inside = &mut network.0[team.index()];
        inside.retain(|e| health.contains(*e));
        if inside.is_empty() || tunnels.iter().any(|t| *t == team) {
            continue;
        }
        for e in inside.drain(..) {
            if let Ok(mut h) = health.get_mut(e) {
                h.hp = Num::ZERO;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vehicles_need_the_network_upgrade() {
        assert!(admits(UnitKind::Infantry, false));
        assert!(!admits(UnitKind::Vehicle, false));
        assert!(admits(UnitKind::Vehicle, true));
        assert!(!admits(UnitKind::Aircraft, true), "aircraft never use tunnels");
    }

    #[test]
    fn units_leave_outward_from_the_mouth() {
        // The tunnels' garrison point is (8, 0, 8) in the data, units rally 10 m out.
        let access = TunnelAccess { garrison_point: bevy::math::vec3(8.0, 0.0, -8.0), garrison_point_error: 2.0, rally_distance: 10.0 };
        let tf = Pose::at(Vec3n::new(Num::int(100), Num::ZERO, Num::int(50)));
        assert_eq!(mouth(&tf, &access), Vec3n::new(Num::int(108), Num::ZERO, Num::int(42)));
        let out = exit_point(&tf, &access);
        assert!((out.distance(mouth(&tf, &access)) - Num::int(10)).abs() < Num::ratio(1, 10_000));
        assert!(out.distance(tf.pos) > mouth(&tf, &access).distance(tf.pos));
    }

    #[test]
    fn the_mouth_turns_with_the_tunnel() {
        let access = TunnelAccess { garrison_point: bevy::math::vec3(8.0, 0.0, -8.0), garrison_point_error: 2.0, rally_distance: 10.0 };
        // A quarter turn left takes the tunnel's -Z (its front) to -X.
        let tf = Pose::at(Vec3n::new(Num::int(100), Num::ZERO, Num::int(50))).with_yaw(Angle(Num::FRAC_PI_2));
        let want = Vec3n::new(Num::int(92), Num::ZERO, Num::int(42));
        assert!(mouth(&tf, &access).distance(want) < Num::ratio(1, 10_000), "{:?}", mouth(&tf, &access));
    }
}
