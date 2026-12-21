//! The economy as the player sees it: "+$N" where money comes in, and each resource node's crate
//! pile sinking as it is worked (the rules are in `cnc_sim::economy`).

use bevy::prelude::*;

use super::models::{ModelAssets, ModelLibrary, spawn_neutral};
use super::{GameData, ViewStep};
pub use cnc_sim::economy::*;

/// Seconds a cash popup rises before it disappears.
const POPUP_LIFE: f32 = 1.6;

pub fn plugin(app: &mut App) {
    app.add_systems(Update, (show_income, rise_popups, show_supply_piles, sink_supply_piles).in_set(ViewStep::Presentation));
}

/// Only the player's own income shows, as in Generals (`SupplyCenterDockUpdate` floats the
/// amount for the locally controlled player); the other players' depots are elsewhere on the map.
fn show_income(mut commands: Commands, mut income: MessageReader<Income>) {
    for i in income.read().filter(|i| i.player == super::client::PLAYER) {
        popup(&mut commands, i.at.to_vec3(), i.amount);
    }
}

/// Rising "+$N" text where money came in.
#[derive(Component)]
pub struct CashPopup {
    at: Vec3,
    age: f32,
    pub amount: i64,
}

/// A resource center's crate pile shows how much is left: the blueprint's
/// `RtsStructureResourceSupplyControllerData` scrubs its `_Deplete_Full` clip by the resource
/// level (`SupplyAnimBinding.ResourceLevel`). The clip lowers the `CargoPile` bone from its full
/// pose (time 0) 5.2 m into the foundation (its end), so the crates sink out of sight as the node
/// is worked; `_Full` and `_Depleted` hold its two ends.
const DEPLETE_CLIP: &str = "_deplete_full";

/// The animated crate pile of a resource node, and its depletion clip's node and length.
#[derive(Component)]
struct SupplyPile {
    player: Entity,
    clip: AnimationNodeIndex,
    duration: f32,
}

/// Swaps each resource node's static level mesh for its skinned model, uncoloured like the
/// level's props, with the depletion clip ready to scrub.
#[allow(clippy::too_many_arguments)]
fn show_supply_piles(
    mut commands: Commands,
    data: Res<GameData>,
    ant: Res<super::animation::Ant>,
    library: Option<ResMut<ModelLibrary>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<crate::team_material::TeamMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut bindposes: ResMut<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
    mut clips: ResMut<Assets<AnimationClip>>,
    mut graphs: ResMut<Assets<AnimationGraph>>,
    nodes: Query<(Entity, &Transform, &ResourceNode), Without<SupplyPile>>,
    mut placed: Query<(&Transform, &crate::level::PlacedBlueprint, &mut Visibility), Without<ResourceNode>>,
    mut tried: Local<bool>,
) {
    let (Some(mut library), Some(ant)) = (library, ant.0.as_ref()) else { return };
    if *tried || nodes.is_empty() || placed.is_empty() {
        return;
    }
    *tried = true;
    for (e, tf, node) in &nodes {
        let Some(art) = data.catalog.unit(&node.def).and_then(|d| d.art_path.as_deref()) else { continue };
        // The animated mesh is the rig's (`ns_resourcecenter_skn_mesh`), filed under the folder.
        let Some(rig) = art.rsplit_once('/').map(|(dir, _)| format!("{dir}/{}", dir.rsplit('/').next().unwrap_or(dir))) else { continue };
        let mut assets = ModelAssets { meshes: &mut meshes, materials: &mut materials, images: &mut images };
        let Some(model) = library.get(&data.archive, &data.materials, &rig, &mut assets).filter(|m| m.skeleton().is_some()) else { continue };
        let skeleton = model.skeleton().expect("filtered above");
        let Some(decoded) = crate::anim::clips_for(ant, &model.art_path).into_iter().find(|c| c.name.to_ascii_lowercase().ends_with(DEPLETE_CLIP))
        else {
            continue;
        };
        let (graph, clip) = AnimationGraph::from_clip(clips.add(decoded.to_bevy(skeleton)));
        let (visual, joints) = spawn_neutral(&mut commands, e, model, &mut materials, &mut bindposes);
        skeleton.attach_animation(&mut commands, &joints, visual);
        commands.entity(visual).insert((AnimationPlayer::default(), AnimationGraphHandle(graphs.add(graph))));
        commands.entity(e).insert(SupplyPile { player: visual, clip, duration: decoded.duration });
        // The level's static copy of the same structure goes.
        for (ptf, p, mut visibility) in &mut placed {
            if p.0 == node.def && ptf.translation.xz().distance(tf.translation.xz()) < 2.0 {
                *visibility = Visibility::Hidden;
            }
        }
    }
}

/// Holds each crate pile at the point of its depletion clip that matches what is left.
fn sink_supply_piles(nodes: Query<(&ResourceNode, &SupplyPile)>, mut players: Query<&mut AnimationPlayer>) {
    for (node, pile) in &nodes {
        let Ok(mut player) = players.get_mut(pile.player) else { continue };
        let t = depletion_clip_time(node.remaining, node.max, crate::num::Num::from_f32(pile.duration)).to_f32();
        let active = match player.animation_mut(pile.clip) {
            Some(active) => active,
            None => player.play(pile.clip).pause(),
        };
        if active.seek_time() != t {
            active.seek_to(t);
        }
    }
}

fn popup(commands: &mut Commands, at: Vec3, amount: i64) {
    if amount <= 0 {
        return;
    }
    commands.spawn((
        CashPopup { at, age: 0.0, amount },
        Text::new(format!("+${amount}")),
        TextFont { font_size: bevy::text::FontSize::Px(18.0), ..default() },
        TextColor(Color::srgb(0.35, 1.0, 0.35)),
        Node { position_type: PositionType::Absolute, ..default() },
        Visibility::Hidden,
    ));
}

fn rise_popups(
    mut commands: Commands,
    time: Res<Time>,
    cam: Single<(&Camera, &GlobalTransform)>,
    ui_scale: Res<UiScale>,
    mut popups: Query<(Entity, &mut CashPopup, &mut Node, &mut Visibility, &mut TextColor)>,
) {
    let (camera, cam_tf) = *cam;
    // The viewport is in window pixels; UI nodes are laid out in UI pixels, scaled by `UiScale`.
    let scale = ui_scale.0.max(1e-3);
    for (e, mut p, mut node, mut vis, mut color) in &mut popups {
        p.age += time.delta_secs();
        if p.age >= POPUP_LIFE {
            commands.entity(e).despawn();
            continue;
        }
        let at = p.at + Vec3::Y * p.age * 6.0;
        match camera.world_to_viewport(cam_tf, at) {
            Ok(screen) => {
                node.left = Val::Px(screen.x / scale - 20.0);
                node.top = Val::Px(screen.y / scale);
                *vis = Visibility::Inherited;
            }
            Err(_) => *vis = Visibility::Hidden,
        }
        color.0 = color.0.with_alpha(1.0 - (p.age / POPUP_LIFE).powi(2));
    }
}
