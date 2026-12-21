//! Veteran units wear the game's rank chevrons (`UnitFrames/VeterancyLevel2..4`) at the top right
//! of their unit frame, where `unitFrame.layout` puts its veterancy indicator, and a level-up arrow
//! rises over a unit as it gains a level.

use bevy::prelude::*;

use super::ViewStep;
use super::unit_frames::{UnitFrameStyle, frame_origin};
use super::units::Unit;
use crate::ui::reference::UiImageCache;
use cnc_luaui::host::UiArt;
pub use cnc_sim::veterancy::*;

pub fn plugin(app: &mut App) {
    app.init_resource::<ChevronArt>().add_systems(Update, (load_art, level_ups, chevrons).chain().in_set(ViewStep::Presentation));
}

/// Level-up arrow rising over a unit.
#[derive(Component)]
pub struct LevelUp {
    pub unit: Entity,
    pub age: f32,
}

/// Each unit that gains a level gets its arrow, where the HUD is up.
fn level_ups(mut commands: Commands, mut leveled: MessageReader<LeveledUp>, hud: Option<Res<UiArt>>) {
    for LeveledUp { unit, .. } in leveled.read() {
        if hud.is_some() {
            commands.spawn((
                Node { position_type: PositionType::Absolute, ..default() },
                Visibility::Hidden,
                LevelUp { unit: *unit, age: 0.0 },
                Pickable::IGNORE,
            ));
        }
    }
}

/// Seconds the level-up arrow shows: `veterancyIndicator.layout`'s fade and glide time.
const LEVEL_UP_SHOW: f32 = 1.5;
/// The level-up arrow sits this far right of the chevron and glides this far up as it fades
/// (`veterancyIndicator.layout`), layout px.
const LEVEL_UP_OFFSET: Vec2 = Vec2::new(12.0, 0.0);
const LEVEL_UP_GLIDE: Vec2 = Vec2::new(0.0, -20.0);

/// Rank chevron over a veteran unit.
#[derive(Component)]
struct Chevron {
    unit: Entity,
    level: u32,
}

#[derive(Resource, Default)]
struct ChevronArt {
    ranks: [Option<Handle<Image>>; 3],
    level_up: Option<Handle<Image>>,
    loaded: bool,
}

fn load_art(mut art: ResMut<ChevronArt>, hud: Option<Res<UiArt>>, mut cache: ResMut<UiImageCache>, mut images: ResMut<Assets<Image>>) {
    let Some(assets) = hud.as_ref().filter(|_| !art.loaded).and_then(|h| h.0.as_ref()) else { return };
    art.ranks = [2, 3, 4].map(|n| cache.by_name(assets, &mut images, &format!("VeterancyLevel{n}")));
    art.level_up = cache.by_name(assets, &mut images, "VeterancyLevelUp");
    art.loaded = true;
}

/// Places the chevrons (and level-up arrows) over their units each frame; units hidden in the
/// fog, or gone, lose theirs.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn chevrons(
    mut commands: Commands,
    time: Res<Time>,
    art: Res<ChevronArt>,
    ui_scale: Res<UiScale>,
    style: Res<UnitFrameStyle>,
    cam: Single<(&Camera, &GlobalTransform)>,
    units: Query<(Entity, &GlobalTransform, &Unit, &Veterancy, &InheritedVisibility)>,
    mut marks: Query<(Entity, &Chevron, &mut Node, &mut Visibility), Without<LevelUp>>,
    mut ups: Query<(Entity, &mut LevelUp, &mut Node, &mut Visibility, Option<&mut ImageNode>), Without<Chevron>>,
) {
    if !art.loaded {
        return;
    }
    let (camera, cam_tf) = *cam;
    let scale = ui_scale.0.max(1e-3);
    let chevron = style.veterancy.size();
    // UI position of the chevron, shifted by `offset` layout px.
    let screen = |tf: &GlobalTransform, unit: &Unit, offset: Vec2| {
        let origin = frame_origin(camera, cam_tf, tf, unit, &style, scale)?;
        Some(origin / scale + style.veterancy.min + offset)
    };
    let mut marked = Vec::new();
    for (e, chevron, mut node, mut vis) in &mut marks {
        let Ok((_, tf, unit, vet, seen)) = units.get(chevron.unit) else {
            commands.entity(e).despawn();
            continue;
        };
        if vet.level != chevron.level {
            commands.entity(e).despawn();
            continue;
        }
        marked.push(chevron.unit);
        match screen(tf, unit, Vec2::ZERO).filter(|_| seen.get()) {
            Some(p) => {
                node.left = Val::Px(p.x);
                node.top = Val::Px(p.y);
                vis.set_if_neq(Visibility::Inherited);
            }
            None => {
                vis.set_if_neq(Visibility::Hidden);
            }
        }
    }
    // Enemy veterans wear chevrons too; the fog hides them with the unit.
    for (e, _, _, vet, _) in &units {
        let Some(image) = vet.level.checked_sub(1).and_then(|i| art.ranks.get(i.min(2) as usize)).cloned().flatten() else { continue };
        if marked.contains(&e) {
            continue;
        }
        commands.spawn((
            Node { position_type: PositionType::Absolute, width: Val::Px(chevron.x), height: Val::Px(chevron.y), ..default() },
            ImageNode::new(image),
            Visibility::Hidden,
            GlobalZIndex(5),
            Chevron { unit: e, level: vet.level },
            Pickable::IGNORE,
        ));
    }
    for (e, mut up, mut node, mut vis, image) in &mut ups {
        up.age += time.delta_secs();
        let Ok((_, tf, unit, _, seen)) = units.get(up.unit) else {
            commands.entity(e).despawn();
            continue;
        };
        if up.age > LEVEL_UP_SHOW {
            commands.entity(e).despawn();
            continue;
        }
        if image.is_none()
            && let Some(arrow) = art.level_up.clone()
        {
            commands.entity(e).insert((ImageNode::new(arrow), GlobalZIndex(6)));
        }
        let t = up.age / LEVEL_UP_SHOW;
        if let Some(mut image) = image {
            image.color = image.color.with_alpha(1.0 - t);
        }
        match screen(tf, unit, LEVEL_UP_OFFSET + LEVEL_UP_GLIDE * t).filter(|_| seen.get()) {
            Some(p) => {
                node.width = Val::Px(chevron.x);
                node.height = Val::Px(chevron.y);
                node.left = Val::Px(p.x);
                node.top = Val::Px(p.y);
                vis.set_if_neq(Visibility::Inherited);
            }
            None => {
                vis.set_if_neq(Visibility::Hidden);
            }
        }
    }
}
