//! Sending the local player's units into a tunnel: right-click one of its tunnels with units
//! selected (the network itself is `cnc_sim::tunnels`).

use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use super::client::Selected;
use super::client::{PLAYER, UiHovered, cursor_to_ground};
use super::placement::Placement;
use super::powers::Targeting;
use super::units::{PlayerId, Structure, Unit};
use super::{GameData, ViewStep};
pub use cnc_sim::tunnels::*;

pub fn plugin(app: &mut App) {
    app.add_systems(Update, enter_orders.in_set(ViewStep::Input));
}

/// Right-clicking one of our tunnels with units selected sends them in.
#[allow(clippy::too_many_arguments)]
fn enter_orders(
    mouse: Res<ButtonInput<MouseButton>>,
    window: Single<&Window, With<PrimaryWindow>>,
    cam: Single<(&Camera, &GlobalTransform)>,
    data: Res<GameData>,
    placement: Res<Placement>,
    targeting: Res<Targeting>,
    ui: Res<UiHovered>,
    tunnels: Query<(Entity, &GlobalTransform, &Unit, &PlayerId), With<Tunnel>>,
    selected: Query<&crate::SimId, (With<Selected>, Without<Structure>)>,
    ids: Query<&crate::SimId>,
    mut queue: ResMut<crate::CommandQueue>,
) {
    if !mouse.just_pressed(MouseButton::Right) || placement.0.is_some() || targeting.0.is_some() || ui.0 {
        return;
    }
    let (camera, cam_tf) = *cam;
    let Some(cursor) = window.cursor_position() else { return };
    let Some(ground) = cursor_to_ground(data.terrain(), camera, cam_tf, cursor) else { return };
    let Some((tunnel, ..)) = tunnels
        .iter()
        .filter(|(_, tf, u, t)| **t == PLAYER && tf.translation().xz().distance(ground.xz()) < u.pick_radius.to_f32().max(8.0))
        .min_by(|a, b| a.1.translation().distance(ground).total_cmp(&b.1.translation().distance(ground)))
    else {
        return;
    };
    let Ok(&tunnel) = ids.get(tunnel) else { return };
    for &unit in &selected {
        queue.push(crate::SimCommand::player(PLAYER, crate::CommandKind::EnterTunnel { unit, tunnel }));
    }
}
