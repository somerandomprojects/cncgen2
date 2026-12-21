//! Structures under construction as the original draws them: a placed site its builder hasn't
//! started on yet is the structure's white ghost (the placement preview, footage); once building
//! starts it is the structure's build rig (`<art>bld`: scaffolding and cranes whose `_BldA` clip
//! assembles the structure), scrubbed by the simulation's progress (see `animation::drive`). A
//! structure without a rig rises out of the ground instead. Finished, it is its own model again.
//! Progress is blended between ticks like poses (see `interpolate`), so the build moves smoothly
//! while the rules advance it in ticks.

use bevy::app::RunFixedMainLoopSystems;
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::prelude::*;

use super::construction::UnderConstruction;
use super::interpolate::{ShowLatest, alpha};
use super::models::{Look, ModelAssets, ModelLibrary, ModelVisual, Models, look_model, spawn_model, spawn_preview};
use super::{GameData, ViewStep};
use crate::num::Num;
use crate::team_material::TeamMaterial;

/// What a site is drawn as.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiteStage {
    /// Placed, not started: the structure's ghost.
    Ghost,
    /// Being built (or left part-built): its build rig.
    Rig,
    /// Being built, without a rig: its own model, sunk by what is left to build.
    Rising,
}

/// The build rig a site shows (a [`SiteStage::Rig`]).
#[derive(Component)]
pub struct BuildRig;

/// The ghost a site shows (a [`SiteStage::Ghost`]).
#[derive(Component)]
pub struct SiteGhost;

/// A site's progress at the last two ticks, and as shown this frame.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct SiteProgress {
    prev: f32,
    curr: f32,
    pub shown: f32,
}

#[derive(Resource)]
pub struct GhostMaterial(Handle<StandardMaterial>);

pub fn plugin(app: &mut App) {
    app.add_systems(Startup, |mut commands: Commands, mut mats: ResMut<Assets<StandardMaterial>>| {
        commands.insert_resource(GhostMaterial(mats.add(super::placement::ghost_material(true))));
    })
    .add_systems(FixedLast, record_progress)
    .add_systems(RunFixedMainLoop, blend_progress.in_set(RunFixedMainLoopSystems::AfterFixedMainLoop))
    // After the models: a site's first frame replaces the model its look just got.
    .add_systems(Update, show_sites.after(super::models::attach_models).in_set(ViewStep::React))
    .add_systems(Update, raise_sites.in_set(ViewStep::Presentation));
}

fn record_progress(mut commands: Commands, mut sites: Query<(Entity, &UnderConstruction, Option<&mut SiteProgress>)>) {
    for (e, site, progress) in &mut sites {
        match progress {
            Some(mut p) => {
                p.prev = p.curr;
                p.curr = site.progress.to_f32();
            }
            None => {
                let progress = site.progress.to_f32();
                commands.entity(e).insert(SiteProgress { prev: progress, curr: progress, shown: progress });
            }
        }
    }
}

fn blend_progress(fixed: Res<Time<Fixed>>, latest: Res<ShowLatest>, mut sites: Query<&mut SiteProgress>) {
    let alpha = alpha(&fixed, &latest);
    for mut p in &mut sites {
        let shown = p.prev + (p.curr - p.prev) * alpha;
        p.shown = shown;
    }
}

/// The stage a site is drawn at.
fn stage(site: &UnderConstruction, has_rig: bool) -> SiteStage {
    if site.progress <= Num::ZERO {
        SiteStage::Ghost
    } else if has_rig {
        SiteStage::Rig
    } else {
        SiteStage::Rising
    }
}

/// Keeps each site drawn as its stage asks, and gives a finished one its own model back.
#[allow(clippy::too_many_arguments)]
pub fn show_sites(
    mut commands: Commands,
    data: Res<GameData>,
    infos: Res<Models>,
    library: Option<ResMut<ModelLibrary>>,
    ghost_material: Res<GhostMaterial>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut team_mats: ResMut<Assets<TeamMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut bindposes: ResMut<Assets<SkinnedMeshInverseBindposes>>,
    sites: Query<(Entity, &super::units::Unit, Ref<Look>, &UnderConstruction, Option<&SiteStage>, Option<&Children>)>,
    mut finished: RemovedComponents<UnderConstruction>,
    done: Query<(&Look, &SiteStage, Option<&Children>), (Without<UnderConstruction>, Without<super::animation::Dying>)>,
    drawn: Query<(), Or<(With<ModelVisual>, With<BuildRig>, With<SiteGhost>)>>,
) {
    let Some(mut library) = library else { return };
    let mut assets = ModelAssets { meshes: &mut meshes, materials: &mut team_mats, images: &mut images };
    let clear = |commands: &mut Commands, children: Option<&Children>| {
        for child in children.into_iter().flat_map(|c| c.iter()).filter(|c| drawn.contains(*c)) {
            commands.entity(child).despawn();
        }
    };
    for (e, unit, look, site, shown, children) in &sites {
        let art = data.catalog.unit(&unit.def).and_then(|d| d.art_path.clone());
        let rig = art.as_ref().map(|a| format!("{a}bld")).filter(|bld| data.archive.res.contains_key(&format!("{bld}_skn_mesh")));
        let want = stage(site, rig.is_some());
        if shown == Some(&want) && !look.is_changed() {
            continue;
        }
        clear(&mut commands, children);
        match want {
            SiteStage::Ghost => {
                let key = art.as_deref().map_or_else(|| look.key.clone(), |a| super::placement::preview_key(&data, a));
                if let Some(model) = library.get(&data.archive, &data.materials, &key, &mut assets) {
                    let ghost = spawn_preview(&mut commands, e, model, &mut bindposes, &ghost_material.0);
                    commands.entity(ghost).remove::<ModelVisual>().insert(SiteGhost);
                }
            }
            SiteStage::Rig => {
                if let Some(model) = rig.and_then(|bld| library.get(&data.archive, &data.materials, &bld, &mut assets)) {
                    let rig = spawn_model(&mut commands, e, model, look.team, &mut bindposes);
                    commands.entity(rig).remove::<ModelVisual>().insert(BuildRig);
                }
            }
            SiteStage::Rising => {
                if let Some(model) = look_model(&mut library, &data, &infos, &look.key, &mut assets) {
                    spawn_model(&mut commands, e, model, look.team, &mut bindposes);
                }
            }
        }
        commands.entity(e).insert(want);
    }
    for e in finished.read() {
        let Ok((look, &stage, children)) = done.get(e) else { continue };
        commands.entity(e).remove::<(SiteStage, SiteProgress)>();
        if stage == SiteStage::Rising {
            continue;
        }
        clear(&mut commands, children);
        if let Some(model) = look_model(&mut library, &data, &infos, &look.key, &mut assets) {
            spawn_model(&mut commands, e, model, look.team, &mut bindposes);
        }
    }
}

/// How far below the ground a rising structure's model sits at a progress: easing out so the
/// last part of the build visibly settles into place.
pub fn sunk(progress: f32, height: f32) -> f32 {
    let shown = 1.0 - (1.0 - progress.clamp(0.0, 1.0)).powi(2);
    (1.0 - shown) * height
}

/// Structures without a build rig rise out of the ground as construction progresses.
fn raise_sites(
    sites: Query<(&UnderConstruction, &SiteProgress, &SiteStage, &Children)>,
    mut visuals: Query<&mut Transform, With<ModelVisual>>,
    mut finished: RemovedComponents<UnderConstruction>,
    children: Query<&Children>,
) {
    for (site, progress, stage, kids) in &sites {
        if *stage != SiteStage::Rising {
            continue;
        }
        for kid in kids.iter() {
            if let Ok(mut tf) = visuals.get_mut(kid) {
                tf.translation.y = -sunk(progress.shown, site.height.to_f32());
            }
        }
    }
    for site in finished.read() {
        for kid in children.get(site).into_iter().flat_map(|c| c.iter()) {
            if let Ok(mut tf) = visuals.get_mut(kid) {
                tf.translation.y = 0.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_is_a_ghost_until_building_starts_then_its_rig_or_its_rising_model() {
        let mut site = UnderConstruction::new(Num::int(10), Num::int(20));
        assert_eq!(stage(&site, true), SiteStage::Ghost);
        assert_eq!(stage(&site, false), SiteStage::Ghost);
        site.progress = Num::ratio(1, 100);
        assert_eq!(stage(&site, true), SiteStage::Rig);
        assert_eq!(stage(&site, false), SiteStage::Rising);
    }
}
