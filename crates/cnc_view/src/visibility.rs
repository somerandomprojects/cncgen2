//! Which of the simulation's entities are drawn. The simulation says what is out of sight in its own
//! terms (a unit inside a garrison or tunnel, a shell waiting to fall) and what each player sees;
//! the view turns that, for the local player, into `Visibility`.

use bevy::prelude::*;

use super::client::PLAYER;
use super::fog::{Fog, FogOwner};
use super::garrison::Garrisoned;
use super::players::{PlayerId, Players};
use super::tunnels::InTunnel;
use super::{SimId, ViewStep};

/// Hidden from everyone by the rules.
type Inside = (Has<Garrisoned>, Has<InTunnel>, Has<super::powers::Waiting>);

pub fn plugin(app: &mut App) {
    app.add_systems(Update, (drawable, show, show_owned).chain().in_set(ViewStep::React));
}

/// Simulation entities get a `Visibility`, so what the view hangs off them is drawn.
fn drawable(mut commands: Commands, new: Query<Entity, (With<SimId>, Without<Visibility>)>) {
    for e in &new {
        commands.entity(e).insert(Visibility::default());
    }
}

/// Inside something, or someone else's out of the local player's sight: hidden.
#[allow(clippy::type_complexity)]
fn show(
    fog: Option<Res<Fog>>,
    players: Res<Players>,
    mut q: Query<(&Transform, Option<&PlayerId>, Option<&FogOwner>, Inside, &mut Visibility), With<SimId>>,
) {
    for (tf, owner, fog_owner, (garrisoned, in_tunnel, waiting), mut vis) in &mut q {
        let owner = owner.copied().or(fog_owner.map(|f| f.0));
        let unseen = owner.is_some_and(|o| !players.allied(PLAYER, o))
            && fog.as_ref().is_some_and(|f| !f.disabled() && !f.visible(PLAYER, crate::num::Vec2n::from_vec2(tf.translation.xz())));
        let hidden = garrisoned || in_tunnel || waiting || unseen;
        vis.set_if_neq(if hidden { Visibility::Hidden } else { Visibility::Inherited });
    }
}

/// The view's own entities a player owns (effects, debris) are hidden outside the local player's
/// sight, unless they are the player's or an ally's.
fn show_owned(fog: Option<Res<Fog>>, players: Res<Players>, mut owned: Query<(&GlobalTransform, &FogOwner, &mut Visibility), Without<SimId>>) {
    let Some(fog) = fog.filter(|f| !f.disabled()) else { return };
    for (tf, owner, mut vis) in &mut owned {
        if players.allied(PLAYER, owner.0) {
            continue;
        }
        let shown = fog.visible(PLAYER, crate::num::Vec2n::from_vec2(tf.translation().xz()));
        vis.set_if_neq(if shown { Visibility::Inherited } else { Visibility::Hidden });
    }
}
