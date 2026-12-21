//! Presentation: the simulation's units animated, its effects, sound and HUD, the minimap, the
//! camera and the player's input. Re-exports `cnc_sim` so modules here and above see one tree; a
//! module split between the crates re-exports its simulation half.

use bevy::prelude::*;
use bevy::render::view::screenshot::Screenshot;

pub use cnc_assets::{audio, decals, fb_post, level, lighting, quality, team_material, terrain, unit_effects};
/// The simulation's placement rule, named apart from the view's own `placement`.
pub use cnc_sim::placement as placement_rules;
pub use cnc_sim::*;
pub use cnc_ui as ui;

pub mod animation;
pub mod attached_fx;
pub mod client;
pub mod control;
pub mod economy;
pub mod effects;
pub mod feedback;
pub mod fog;
pub mod hud;
pub mod hud_api;
pub mod interpolate;
pub mod minimap;
pub mod models;
pub mod outcome;
pub mod overlays;
pub mod placement;
pub mod pointer;
pub mod powers;
pub mod sites;
pub mod sound;
pub mod trees;
pub mod tunnels;
pub mod unit_frames;
pub mod veterancy;
pub mod visibility;
pub mod weapon_fx;

/// Ordering of a frame in `Update`, which runs after the frame's simulation ticks (if any): the
/// player's input turns into commands for the next tick, the view catches up with what the ticks
/// did, then everything is drawn.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum ViewStep {
    Input,
    React,
    Presentation,
}

/// Everything that shows the simulation and turns this client's input into commands.
pub fn plugin(app: &mut App) {
    app.add_plugins((control::plugin, sound::plugin, hud::plugin, minimap::plugin, animation::plugin, effects::plugin, weapon_fx::plugin))
        .add_plugins((attached_fx::plugin, veterancy::plugin, pointer::plugin, feedback::plugin, unit_frames::plugin, interpolate::plugin))
        .add_plugins((models::plugin, placement::plugin, economy::plugin, fog::plugin, visibility::plugin, powers::plugin, tunnels::plugin))
        .add_plugins((outcome::plugin, overlays::plugin, trees::plugin, sites::plugin));
}

/// The simulation's ground in the view's floats.
pub trait ViewGround {
    /// `p` moved onto the ground under it.
    fn ground(&self, p: Vec3) -> Vec3;
}

impl ViewGround for GameData {
    fn ground(&self, p: Vec3) -> Vec3 {
        p.with_y(self.ground_n(crate::num::Vec2n::from_vec2(p.xz())).y.to_f32())
    }
}

/// What only the view reads of the game data: UI art, the level's lighting, and where the data
/// lives (UI layouts and cursors sit beside it).
#[derive(Resource)]
pub struct ViewData {
    /// The whole level, for drawing it: terrain, decals, scatter, ambient effects and more.
    pub level: crate::level::LevelScene,
    pub ui: crate::loc::UiImages,
    pub lighting: crate::lighting::LevelLighting,
    /// The game's `Data` directory.
    pub data_dir: std::path::PathBuf,
}

/// What the main camera renders to: the window, or an offscreen image in headless runs.
#[derive(Resource, Clone)]
pub struct ScreenTarget(pub Option<Handle<Image>>);

impl ScreenTarget {
    /// A screenshot of whatever the main camera renders to.
    pub fn screenshot(&self) -> Screenshot {
        match &self.0 {
            Some(image) => Screenshot::image(image.clone()),
            None => Screenshot::primary_window(),
        }
    }
}
