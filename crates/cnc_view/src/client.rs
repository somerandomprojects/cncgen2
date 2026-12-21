//! This client's state: the side it plays, its camera, its pointer and whether the cursor is over
//! the HUD. The simulation knows nothing of a local player; the view shows the match as `PLAYER`
//! sees it and sends commands as `PLAYER`.

use bevy::prelude::*;

use crate::level::Heightfield;
use crate::players::PlayerId;

/// The side this client plays: the first player of the lineup.
pub const PLAYER: PlayerId = PlayerId(0);

/// A unit or structure this client has selected.
#[derive(Component)]
pub struct Selected;

#[derive(Component)]
pub struct RtsCamera {
    pub focus: Vec3,
    pub distance: f32,
    pub yaw: f32,
    /// Degrees below the horizon.
    pub pitch: f32,
}

/// True while the mouse is over a visible HUD element; world clicks are ignored then.
#[derive(Resource, Default)]
pub struct UiHovered(pub bool);

/// Where the mouse is, in logical pixels of the main camera's viewport.
#[derive(Resource, Default)]
pub struct Pointer {
    pub pos: Option<Vec2>,
    /// A script drives the pointer; the window's cursor no longer moves it.
    pub emulated: bool,
}

/// The world UI's overlays are unlit, but the scene's auto-exposure still scales them; at the
/// start view it brightens them about threefold over what the footage shows, so their colours
/// are scaled down by this to match it.
pub const OVERLAY_EXPOSURE: f32 = 0.35;

/// Ray-marches the terrain heightfield, then refines the hit by bisection.
pub fn cursor_to_ground(terrain: &Heightfield, cam: &Camera, cam_tf: &GlobalTransform, cursor: Vec2) -> Option<Vec3> {
    ray_to_ground(terrain, cam.viewport_to_world(cam_tf, cursor).ok()?)
}

pub fn ray_to_ground(terrain: &Heightfield, ray: Ray3d) -> Option<Vec3> {
    let above = |t: f32| {
        let p = ray.get_point(t);
        p.y > terrain.height_at_bevy(p.x, p.z)
    };
    const STEP: f32 = 4.0;
    let mut t = 0.0;
    while t < 5000.0 {
        if !above(t + STEP) {
            let (mut lo, mut hi) = (t, t + STEP);
            for _ in 0..16 {
                let mid = (lo + hi) * 0.5;
                if above(mid) { lo = mid } else { hi = mid }
            }
            return Some(ray.get_point(hi));
        }
        t += STEP;
    }
    None
}
