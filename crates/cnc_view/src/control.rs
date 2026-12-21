//! Player input: RTS camera, selection, move/attack orders, and the on-screen overlays.

use bevy::ecs::system::SystemParam;
use bevy::input::mouse::AccumulatedMouseScroll;
use bevy::prelude::*;

use super::air::{Airfield, Jet};
use super::animation::Dying;
use super::client::Selected;
use super::client::ray_to_ground;
pub use super::client::{PLAYER, RtsCamera, cursor_to_ground};
use super::construction::{Constructing, UnderConstruction};
use super::economy::{Depot, Harvester, OilWell, ResourceNode};
use super::feedback::MoveMarker;
use super::garrison::{Garrison, Garrisonable, Garrisoned, can_enter};
use super::hud::{ControlGroups, UiHovered};
use super::orders::{Abilities, ContextAction, Target, context_order};
use super::placement::Placement;
use super::players::{PlayerId, Players, Relation};
use super::pointer::Pointer;
use super::production::Producer;
use super::repair::Repairer;
use super::sound::{Voice, VoiceLine};
use super::units::{Builder, Health, Structure, Unit, Weapons, start_position};
use super::{CommandKind, CommandQueue, GameData, MAP_HALF, OrderCommand, SimCommand, SimId, ViewGround, ViewStep};
use crate::fb_post::FbPost;
use crate::level::Heightfield;
use crate::lighting::{self, LightingAssets};

/// The game's camera (`RtsCamera.DefaultCameraBehavior` 3, "Custom", set up in the initfs
/// `Scripts/Game.cfg`): one zoom control moves distance and pitch together, from 65 m at 30° to
/// 150 m at 52°, in steps of `RtsCamera.ZoomStepAmount` (0.05) of that range; the vertical FOV is
/// 25° and a match starts zoomed all the way out. The capture of the running game confirms the
/// start: `viewMatrix` pitched 52° down, 150 m from the ground, `projMatrix` 25° tall.
pub struct Zoom {
    pub distance: f32,
    pub pitch: f32,
}

pub const ZOOM_NEAR: Zoom = Zoom { distance: 65.0, pitch: 30.0 };
pub const ZOOM_FAR: Zoom = Zoom { distance: 150.0, pitch: 52.0 };
const ZOOM_STEP: f32 = 0.05;
pub const CAMERA_FOV_DEG: f32 = 25.0;
/// Time constant the zoom eases toward its target with, s. The game's wheel handler
/// (`CnC.exe` 0x6a36e0) only moves a target fraction by `ZoomStepAmount` per notch, clamped to
/// 0..1; the camera follows it. Its follow rate isn't in the settings, so this is ours: a step
/// settles in about a third of a second.
const ZOOM_EASE: f32 = 0.08;
/// Time constant the pan speed eases toward the held direction's speed with, s (ours, as above).
const PAN_EASE: f32 = 0.12;

/// Distance and pitch at a zoom fraction (0 nearest, 1 farthest), as the game's camera has them.
pub fn zoom(t: f32) -> Zoom {
    let t = t.clamp(0.0, 1.0);
    Zoom { distance: ZOOM_NEAR.distance.lerp(ZOOM_FAR.distance, t), pitch: ZOOM_NEAR.pitch.lerp(ZOOM_FAR.pitch, t) }
}

/// Moves `current` toward `target` as a first-order lag with time constant `tau`: the same
/// path whatever the frame rate.
pub fn ease(current: f32, target: f32, dt: f32, tau: f32) -> f32 {
    target + (current - target) * (-dt / tau.max(1e-6)).exp()
}

/// The zoom fraction of a camera distance.
fn zoom_fraction(distance: f32) -> f32 {
    ((distance - ZOOM_NEAR.distance) / (ZOOM_FAR.distance - ZOOM_NEAR.distance)).clamp(0.0, 1.0)
}

#[derive(Component)]
struct HudText;

/// A left-button press on the world that may become a selection box.
#[derive(Resource, Default)]
pub struct SelectionDrag {
    /// Where the button went down.
    pub start: Option<Vec2>,
    /// The press has moved far enough to be a box rather than a click.
    pub boxing: bool,
    /// The last click, to recognise double clicks: real seconds and position.
    last_click: Option<(f32, Vec2)>,
}

impl SelectionDrag {
    /// The box being dragged, in viewport pixels.
    pub fn rect(&self, cursor: Option<Vec2>) -> Option<Rect> {
        self.boxing.then_some(Rect::from_corners(self.start?, cursor?))
    }
}

/// Pointer travel below which a press and release is a click, px.
const CLICK_SLOP: f32 = 5.0;
/// Windows' default double-click time, s.
const DOUBLE_CLICK: f32 = 0.5;

/// How the camera is being moved by the mouse this frame.
#[derive(Resource, Default)]
pub struct CameraMotion {
    /// Middle-drag panning.
    pub dragging: bool,
    /// Edge-scroll direction in screen space (x right, y down).
    pub edge: Vec2,
}

pub fn plugin(app: &mut App) {
    app.init_resource::<SelectionDrag>()
        .init_resource::<Hovered>()
        .init_resource::<CameraMotion>()
        .configure_sets(Update, (ViewStep::Input, ViewStep::React, ViewStep::Presentation).chain())
        .add_systems(Startup, ((spawn_lighting, spawn_camera).chain().after(super::players::MatchSetup), spawn_debug_text))
        .add_systems(PostStartup, demo_orders)
        .add_systems(Update, (camera_control, hover, selection, issue_orders).chain().in_set(ViewStep::Input))
        .add_systems(Update, (update_hud, fit_shadow_slices).in_set(ViewStep::Presentation));
}

/// The unit or structure under the cursor, if any is visible there, and the ground point under it.
#[derive(Resource, Default)]
pub struct Hovered(pub Option<Entity>, pub Option<Vec3>);

/// The unit whose bounds the ray passes closest to, relative to their size.
fn pick<'a>(ray: Ray3d, units: impl Iterator<Item = (Entity, Vec3, &'a Unit)>) -> Option<Entity> {
    units
        .filter_map(|(e, at, u)| {
            let (height, pick_radius) = (u.height.to_f32(), u.pick_radius.to_f32());
            let centre = at + Vec3::Y * height * 0.5;
            let along = (centre - ray.origin).dot(*ray.direction);
            let miss = (ray.origin + *ray.direction * along).distance(centre);
            (miss < pick_radius.max(height * 0.5).max(3.0)).then_some((e, miss / pick_radius.max(1.0)))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(e, _)| e)
}

#[allow(clippy::type_complexity)]
fn hover(
    data: Res<GameData>,
    pointer: Res<Pointer>,
    cam: Single<(&Camera, &GlobalTransform)>,
    units: Query<(Entity, &GlobalTransform, &Unit, &InheritedVisibility), (Without<Garrisoned>, Without<Dying>)>,
    ui: Res<UiHovered>,
    mut hovered: ResMut<Hovered>,
) {
    let (camera, cam_tf) = *cam;
    let cursor = pointer.pos.filter(|_| !ui.0);
    let ray = cursor.and_then(|c| camera.viewport_to_world(cam_tf, c).ok());
    hovered.1 = cursor.and_then(|c| cursor_to_ground(data.terrain(), camera, cam_tf, c));
    hovered.0 = ray.and_then(|ray| pick(ray, units.iter().filter(|(.., v)| v.get()).map(|(e, tf, u, _)| (e, tf.translation(), u))));
}

/// What a right-click on a target means for one of the player's units.
#[derive(SystemParam)]
pub struct OrderContext<'w, 's> {
    data: Res<'w, GameData>,
    players: Res<'w, Players>,
    actors: Query<
        'w,
        's,
        (
            &'static Unit,
            Option<&'static Garrisonable>,
            Option<&'static Repairer>,
            Option<&'static Jet>,
            Option<&'static Weapons>,
            Has<Builder>,
            Option<&'static Harvester>,
            &'static PlayerId,
        ),
    >,
    targets: Query<
        'w,
        's,
        (
            &'static Unit,
            &'static PlayerId,
            Option<&'static Health>,
            Option<&'static Garrison>,
            Option<&'static Airfield>,
            Has<UnderConstruction>,
            Option<&'static Depot>,
        ),
    >,
    constructing: Query<'w, 's, (Entity, &'static Constructing)>,
}

impl OrderContext<'_, '_> {
    pub fn action(&self, unit: Entity, target: Entity) -> Option<ContextAction> {
        if unit == target {
            return None;
        }
        let (actor, garrisonable, repairer, jet, weapons, builds, harvester, actor_team) = self.actors.get(unit).ok()?;
        let (tunit, team, health, garrison, airfield, building, depot) = self.targets.get(target).ok()?;
        let abilities = Abilities {
            garrison_size: garrisonable.map(|g| g.0),
            repairs: repairer.map(|r| r.def.categories.clone()).unwrap_or_default(),
            jet: jet.is_some(),
            armed: weapons.is_some_and(|w| !w.0.is_empty()),
            builds,
            harvests: harvester.map(|h| h.spec.resource.clone()),
        };
        let garrison = garrison.filter(|_| !building);
        let target_info = Target {
            own: self.players.allied(PLAYER, *team),
            neutral: self.players.relation(PLAYER, *team) == Relation::Neutral,
            category: self.data.catalog.unit(&tunit.def).and_then(|d| d.category.clone()),
            damaged: !building && health.is_some_and(|h| h.hp < h.max),
            garrison_room: garrison.map(|g| g.room()),
            garrison_accepts: garrison.is_some_and(|g| garrisonable.is_some_and(|size| can_enter(&self.data, g, actor, size.0))),
            airfield_for_jet: jet
                .is_some_and(|j| airfield.is_some_and(|a| j.home.is_some_and(|(home, _)| home == target) || a.free_slot(&actor.def).is_some())),
            unfinished: building,
            being_built: self.constructing.iter().any(|(b, site)| b != unit && site.0 == target),
            ours: team == actor_team,
            collects: depot.map(|d| d.spec.resource.clone()),
        };
        context_order(&abilities, &target_info)
    }

    /// Ctrl-click force attack: an armed unit fires on anything but itself.
    pub fn can_force_attack(&self, unit: Entity, target: Entity) -> bool {
        unit != target
            && self.actors.get(unit).is_ok_and(|(_, _, _, _, weapons, ..)| weapons.is_some_and(|w| !w.0.is_empty()))
            && self.targets.contains(target)
    }

    /// A repairer over a friendly, finished structure it repairs, which has nothing to repair.
    pub fn cannot_repair(&self, unit: Entity, target: Entity) -> bool {
        let (Ok((_, _, Some(repairer), ..)), Ok((tunit, team, health, _, _, building, _))) = (self.actors.get(unit), self.targets.get(target)) else {
            return false;
        };
        let category = self.data.catalog.unit(&tunit.def).and_then(|d| d.category.clone());
        self.players.allied(PLAYER, *team)
            && !building
            && health.is_some_and(|h| h.hp >= h.max)
            && category.is_some_and(|c| repairer.def.categories.contains(&c))
    }
}

/// Yaw 0 looks the way the game's camera does, north-up like the minimap: along game -Z, which
/// is Bevy +Z, with game +X (Bevy -X) to the right of the screen.
pub fn camera_transform(c: &RtsCamera) -> Transform {
    let pitch = c.pitch.to_radians();
    let offset = Quat::from_rotation_y(c.yaw) * Vec3::new(0.0, pitch.sin(), -pitch.cos()) * c.distance;
    Transform::from_translation(c.focus + offset).looking_at(c.focus, Vec3::Y)
}

/// The camera yaw that looks along a horizontal direction.
pub fn yaw_toward(dir: Vec3) -> f32 {
    dir.x.atan2(dir.z)
}

/// The ground directions to the right of and up the screen for a camera yaw.
pub fn screen_axes(yaw: f32) -> (Vec3, Vec3) {
    let turn = Quat::from_rotation_y(yaw);
    (turn * Vec3::NEG_X, turn * Vec3::Z)
}

#[derive(Resource)]
struct Lighting(LightingAssets);

/// The level's sun, sky dome and ambient light from its visual environment.
fn spawn_lighting(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    data: Res<GameData>,
    view: Res<super::ViewData>,
) {
    let assets = lighting::spawn_lighting(&mut commands, &mut meshes, &mut mats, &mut images, &data.archive, &view.lighting);
    commands.insert_resource(Lighting(assets));
}

fn spawn_camera(
    mut commands: Commands,
    data: Res<GameData>,
    view: Res<super::ViewData>,
    players: Res<Players>,
    lit: Res<Lighting>,
    target: Res<super::ScreenTarget>,
) {
    // The level's start camera for the player's start point, zoomed all the way out.
    let start = start_position(&data, players.start(PLAYER)).to_vec3();
    let looking = data.level.start_views.get(players.start(PLAYER)).map_or(Vec3::Z, |v| v.to_vec3());
    let mut cam = RtsCamera { focus: data.ground(start), distance: ZOOM_FAR.distance, yaw: yaw_toward(looking), pitch: ZOOM_FAR.pitch };
    let mut fov = CAMERA_FOV_DEG;
    // CNC_CAMERA="x,z,distance[,yaw[,pitch[,fov]]]" (degrees) overrides the start view (handy with
    // CNC_SCREENSHOT).
    if let Ok(spec) = std::env::var("CNC_CAMERA") {
        let v: Vec<f32> = spec.split(',').filter_map(|p| p.trim().parse().ok()).collect();
        if let [x, z, distance, ref rest @ ..] = v[..] {
            cam.focus = data.ground(Vec3::new(x, 0.0, z));
            cam.distance = distance;
            cam.yaw = rest.first().copied().unwrap_or(0.0).to_radians();
            cam.pitch = rest.get(1).copied().unwrap_or(zoom(zoom_fraction(distance)).pitch);
            fov = rest.get(2).copied().unwrap_or(CAMERA_FOV_DEG);
        }
    }
    // CNC_VIEW="ex,ey,ez,fx,fy,fz[,fov]": an eye and view direction in game space, as the
    // original's captured `cameraPos` and view matrix have them (tools/pixelmatch).
    if let Ok(spec) = std::env::var("CNC_VIEW") {
        let v: Vec<f32> = spec.split(',').filter_map(|p| p.trim().parse().ok()).collect();
        if let [ex, ey, ez, fx, fy, fz, ref rest @ ..] = v[..]
            && let Some(eye) = view_from_eye(data.terrain(), crate::space::vec3(Vec3::new(ex, ey, ez)), crate::space::vec3(Vec3::new(fx, fy, fz)))
        {
            cam = eye;
            fov = rest.first().copied().unwrap_or(CAMERA_FOV_DEG);
        }
    }
    let mut camera = commands.spawn((Camera3d::default(), camera_transform(&cam), cam));
    if let Some(image) = &target.0 {
        // With no window, the UI needs to be told which camera it draws over.
        camera.insert((bevy::camera::RenderTarget::Image(image.clone().into()), IsDefaultUiCamera));
    }
    lighting::configure_camera(&mut camera, &view.lighting, &lit.0, fov.to_radians());
    // CNC_BRIGHTNESS=0..1: the game menu's brightness slider (0.5 is the default and neutral).
    if let Some(norm) = std::env::var("CNC_BRIGHTNESS").ok().and_then(|b| b.parse::<f32>().ok()) {
        camera.entry::<FbPost>().and_modify(move |mut post| *post = post.with_brightness(norm));
    }
}

/// Refits the sun's shadow slices to the ground in view, as the game does: from 20 m
/// (`RtsCamera.ShadowNearOffset`) before the nearest ground on screen to the farthest.
fn fit_shadow_slices(
    data: Res<GameData>,
    cam: Single<(&Camera, &GlobalTransform), With<RtsCamera>>,
    mut lights: Query<&mut bevy::light::CascadeShadowConfig, With<DirectionalLight>>,
) {
    const NEAR_OFFSET: f32 = 20.0;
    let (camera, cam_tf) = *cam;
    let Some(size) = camera.logical_viewport_size() else { return };
    let forward = cam_tf.forward().as_vec3();
    let depth = |px: Vec2| cursor_to_ground(data.terrain(), camera, cam_tf, px).map(|p| (p - cam_tf.translation()).dot(forward));
    let near = [Vec2::new(0.0, size.y), Vec2::new(size.x * 0.5, size.y), size].into_iter().filter_map(depth).reduce(f32::min);
    let far = [Vec2::ZERO, Vec2::new(size.x * 0.5, 0.0), Vec2::new(size.x, 0.0)].into_iter().filter_map(depth).reduce(f32::max);
    let Some(near) = near else { return };
    // Sky at the top of the screen: cover a long way out.
    let far = far.unwrap_or(near * 4.0);
    let fitted = lighting::shadow_slices(near - NEAR_OFFSET, far);
    for mut config in &mut lights {
        if config.bounds != fitted.bounds {
            *config = fitted.clone();
        }
    }
}

/// `CNC_DEBUG_HUD=1`: unit counts, selection and controls in the top-left corner.
fn spawn_debug_text(mut commands: Commands) {
    if std::env::var_os("CNC_DEBUG_HUD").is_none() {
        return;
    }
    commands.spawn((
        Text::new(""),
        TextFont { font_size: bevy::text::FontSize::Px(16.0), ..default() },
        TextColor(Color::WHITE),
        Node { position_type: PositionType::Absolute, left: Val::Px(10.0), top: Val::Px(10.0), ..default() },
        HudText,
    ));
}

/// The camera that looks from `eye` along `forward` (Bevy space), focused where that ray meets
/// the ground.
fn view_from_eye(terrain: &Heightfield, eye: Vec3, forward: Vec3) -> Option<RtsCamera> {
    let focus = ray_to_ground(terrain, Ray3d::new(eye, Dir3::new(forward).ok()?))?;
    let offset = eye - focus;
    let distance = offset.length();
    Some(RtsCamera { focus, distance, yaw: (-offset.x).atan2(-offset.z), pitch: (offset.y / distance).asin().to_degrees() })
}

/// Camera motion carried between frames: the zoom the wheel asked for and the pan velocity.
#[derive(Default)]
struct CameraEasing {
    /// Zoom fraction the camera eases toward, and the distance it last set, to notice another
    /// system (a script, a power's view) moving the camera directly.
    zoom: Option<(f32, f32)>,
    /// Ground velocity, m/s.
    pan: Vec3,
}

#[allow(clippy::too_many_arguments)]
fn camera_control(
    data: Res<GameData>,
    players: Res<Players>,
    time: Res<Time<Real>>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    scroll: Res<AccumulatedMouseScroll>,
    pointer: Res<Pointer>,
    mut motion: ResMut<CameraMotion>,
    mut cam: Single<(&mut Transform, &mut RtsCamera, &Camera)>,
    mut grab: Local<Option<Vec3>>,
    mut easing: Local<CameraEasing>,
) {
    let (tf, rc, camera) = &mut *cam;
    let dt = time.delta_secs();
    let mut pan = Vec2::ZERO;
    let held = |a: KeyCode, b: KeyCode| keys.pressed(a) || keys.pressed(b);
    if held(KeyCode::KeyW, KeyCode::ArrowUp) {
        pan.y -= 1.0;
    }
    if held(KeyCode::KeyS, KeyCode::ArrowDown) {
        pan.y += 1.0;
    }
    if held(KeyCode::KeyA, KeyCode::ArrowLeft) {
        pan.x -= 1.0;
    }
    if held(KeyCode::KeyD, KeyCode::ArrowRight) {
        pan.x += 1.0;
    }
    // Middle-drag grabs the ground: the world point under the cursor stays under it.
    let cursor = pointer.pos;
    if !mouse.pressed(MouseButton::Middle) {
        *grab = None;
    } else if let Some(c) = cursor {
        let view = GlobalTransform::from(camera_transform(rc));
        match *grab {
            None => *grab = cursor_to_ground(data.terrain(), camera, &view, c),
            Some(anchor) => {
                let hit = camera
                    .viewport_to_world(&view, c)
                    .ok()
                    .and_then(|ray| ray.intersect_plane(anchor, InfinitePlane3d::new(Vec3::Y)).map(|t| ray.get_point(t)));
                if let Some(p) = hit {
                    rc.focus += (anchor - p).with_y(0.0);
                }
            }
        }
    }
    let mut edge = Vec2::ZERO;
    if let (Some(c), Some(size)) = (cursor.filter(|_| grab.is_none()), camera.logical_viewport_size()) {
        let m = 8.0;
        edge.x = (c.x > size.x - m) as i32 as f32 - (c.x < m) as i32 as f32;
        edge.y = (c.y > size.y - m) as i32 as f32 - (c.y < m) as i32 as f32;
    }
    // `Rts.ScreenEdgeScrollSpeed` and `Rts.CameraKeyboardScrollSpeed` are both 50 by default:
    // edges and keys pan alike, each axis on its own (so diagonals are faster, as in the game).
    pan = (pan + edge).clamp(Vec2::splat(-1.0), Vec2::splat(1.0));
    let dragging = grab.is_some();
    if motion.edge != edge || motion.dragging != dragging {
        *motion = CameraMotion { dragging, edge };
    }
    if keys.pressed(KeyCode::KeyQ) {
        rc.yaw -= 1.5 * dt;
    }
    if keys.pressed(KeyCode::KeyE) {
        rc.yaw += 1.5 * dt;
    }
    // The game's `resetCamera`: back to the start orientation and zoom.
    if keys.just_pressed(KeyCode::Home) {
        rc.yaw = yaw_toward(data.level.start_views.get(players.start(PLAYER)).map_or(Vec3::Z, |v| v.to_vec3()));
        easing.zoom = Some((1.0, rc.distance));
    }
    // Panning speeds up and slows down smoothly; a grab moves the camera 1:1 instead.
    let (right, up) = screen_axes(rc.yaw);
    let wanted = if dragging { Vec3::ZERO } else { (right * pan.x - up * pan.y) * rc.distance * 0.9 };
    easing.pan = Vec3::new(ease(easing.pan.x, wanted.x, dt, PAN_EASE), 0.0, ease(easing.pan.z, wanted.z, dt, PAN_EASE));
    if easing.pan.length_squared() < 1e-4 {
        easing.pan = Vec3::ZERO;
    }
    let focus = (rc.focus + easing.pan * dt).clamp(Vec3::splat(-MAP_HALF.to_f32()), Vec3::splat(MAP_HALF.to_f32()));
    rc.focus = data.ground(focus);
    // Someone else moved the camera's distance: follow them, not the old target.
    if easing.zoom.is_some_and(|(_, set)| (set - rc.distance).abs() > 1e-3) {
        easing.zoom = None;
    }
    if scroll.delta.y != 0.0 {
        let from = easing.zoom.map_or(zoom_fraction(rc.distance), |(target, _)| target);
        let notches = scroll.delta.y.signum() * scroll.delta.y.abs().round().clamp(1.0, 3.0);
        easing.zoom = Some(((from - notches * ZOOM_STEP).clamp(0.0, 1.0), rc.distance));
    }
    if let Some((target, _)) = easing.zoom {
        let mut f = ease(zoom_fraction(rc.distance), target, dt, ZOOM_EASE);
        if (f - target).abs() < 1e-4 {
            f = target;
        }
        let z = zoom(f);
        (rc.distance, rc.pitch) = (z.distance, z.pitch);
        easing.zoom = (f != target).then_some((target, rc.distance));
    }
    **tf = camera_transform(rc);
}

/// A selection candidate in the viewport: the entity, where it projects to, and whether it is a structure.
pub type OnScreen = (Entity, Vec2, bool);

/// What a selection box takes, as in Generals' `SelectionTranslator`: the mobile units inside it;
/// a structure only when it is the one thing of the player's in the box.
pub fn box_selection(rect: Rect, candidates: &[OnScreen]) -> Vec<Entity> {
    let inside: Vec<&OnScreen> = candidates.iter().filter(|(_, at, _)| rect.contains(*at)).collect();
    let units: Vec<Entity> = inside.iter().filter(|(.., structure)| !structure).map(|(e, ..)| *e).collect();
    if !units.is_empty() {
        return units;
    }
    match inside[..] {
        [(e, _, true)] => vec![*e],
        _ => Vec::new(),
    }
}

/// The selection after a click. `picked` is the player's unit under the cursor, `alike` the
/// player's units of its type on screen (for a double click). Shift adds to the selection, and
/// shift-clicking a selected unit takes it out; a click on nothing clears the selection unless
/// shift is held.
pub fn click_selection(current: &[Entity], picked: Option<Entity>, alike: &[Entity], shift: bool, double: bool) -> Vec<Entity> {
    let Some(picked) = picked else {
        return if shift { current.to_vec() } else { Vec::new() };
    };
    let mut next = if shift { current.to_vec() } else { Vec::new() };
    if double {
        for e in alike.iter().chain([&picked]) {
            if !next.contains(e) {
                next.push(*e);
            }
        }
        return next;
    }
    if shift && current.contains(&picked) {
        next.retain(|e| *e != picked);
    } else if !next.contains(&picked) {
        next.push(picked);
    }
    next
}

#[allow(clippy::too_many_arguments)]
fn selection(
    mut commands: Commands,
    time: Res<Time<Real>>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut drag: ResMut<SelectionDrag>,
    pointer: Res<Pointer>,
    cam: Single<(&Camera, &GlobalTransform)>,
    units: Query<(Entity, &GlobalTransform, &PlayerId, &Unit, Has<Structure>, &InheritedVisibility), (Without<Garrisoned>, Without<Dying>)>,
    selected: Query<Entity, With<Selected>>,
    mut voice: MessageWriter<Voice>,
    placement: Res<Placement>,
    targeting: Res<super::powers::Targeting>,
    ui: Res<UiHovered>,
) {
    let Some(cursor) = pointer.pos else { return };
    // While a structure or power follows the cursor, clicks belong to it.
    if placement.0.is_some() || targeting.0.is_some() {
        drag.start = None;
        drag.boxing = false;
        return;
    }
    if mouse.just_pressed(MouseButton::Left) && !ui.0 {
        drag.start = Some(cursor);
    }
    if let Some(start) = drag.start {
        drag.boxing |= start.distance(cursor) >= CLICK_SLOP;
    }
    if !mouse.just_released(MouseButton::Left) {
        return;
    }
    let boxing = std::mem::take(&mut drag.boxing);
    let Some(start) = drag.start.take() else { return };
    let (camera, cam_tf) = *cam;
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let current: Vec<Entity> = selected.iter().collect();
    let viewport = camera.logical_viewport_rect().unwrap_or(Rect::new(0.0, 0.0, f32::MAX, f32::MAX));
    // The player's units that can be seen, where they show on screen (at half height).
    let on_screen: Vec<(OnScreen, &Unit)> = units
        .iter()
        .filter(|(_, _, team, _, _, seen)| **team == PLAYER && seen.get())
        .filter_map(|(e, tf, _, u, structure, _)| {
            let at = camera.world_to_viewport(cam_tf, tf.translation() + Vec3::Y * u.height.to_f32() * 0.5).ok()?;
            Some(((e, at, structure), u))
        })
        .collect();

    let next = if boxing {
        let picked = box_selection(Rect::from_corners(start, cursor), &on_screen.iter().map(|(c, _)| *c).collect::<Vec<_>>());
        let mut next = if shift { current.clone() } else { Vec::new() };
        next.extend(picked.into_iter().filter(|e| !current.contains(e) || !shift));
        next
    } else {
        // Click: the player's unit or structure whose bounds the cursor ray passes closest to.
        let Ok(ray) = camera.viewport_to_world(cam_tf, cursor) else { return };
        let picked =
            pick(ray, units.iter().filter(|(_, _, t, _, _, seen)| **t == PLAYER && seen.get()).map(|(e, tf, _, u, ..)| (e, tf.translation(), u)));
        let now = time.elapsed_secs();
        let double = drag.last_click.is_some_and(|(t, at)| now - t <= DOUBLE_CLICK && at.distance(cursor) < CLICK_SLOP);
        drag.last_click = if double { None } else { Some((now, cursor)) };
        // A double click on a unit takes every unit of its type on screen; structures don't mass-select.
        let def = picked.and_then(|p| on_screen.iter().find(|((e, _, structure), _)| *e == p && !structure)).map(|(_, u)| u.def.clone());
        let alike: Vec<Entity> = on_screen
            .iter()
            .filter(|((_, at, structure), u)| !structure && viewport.contains(*at) && def.as_ref() == Some(&u.def))
            .map(|((e, ..), _)| *e)
            .collect();
        click_selection(&current, picked, &alike, shift, double && def.is_some())
    };
    for &e in current.iter().filter(|e| !next.contains(e)) {
        commands.entity(e).remove::<Selected>();
    }
    let added: Vec<Entity> = next.iter().copied().filter(|e| !current.contains(e)).collect();
    for &e in &added {
        commands.entity(e).insert(Selected);
    }
    if let Some(&first) = added.first().filter(|e| units.get(**e).is_ok_and(|u| !u.4)) {
        let line = if next.len() > 1 { VoiceLine::SelectMulti } else { VoiceLine::Select };
        voice.write(Voice { unit: first, line });
    }
}

/// Right-click: each selected unit gets the context order for what is under the cursor
/// (attack, repair, garrison or board, land), or moves there as a group. Ctrl forces an attack;
/// right-clicking a loaded transport that is itself selected unloads it.
#[allow(clippy::too_many_arguments)]
pub fn issue_orders(
    data: Res<GameData>,
    (mouse, keys, pointer): (Res<ButtonInput<MouseButton>>, Res<ButtonInput<KeyCode>>, Res<Pointer>),
    cam: Single<(&Camera, &GlobalTransform)>,
    sel: Query<(Entity, &SimId, &Unit, &PlayerId, &Transform, Has<Harvester>), (With<Selected>, Without<Structure>)>,
    nodes: Query<(&SimId, &Transform, &ResourceNode)>,
    producers: Query<(&SimId, &Producer, &PlayerId), With<Selected>>,
    ids: Query<&SimId>,
    mut queue: ResMut<CommandQueue>,
    mut voice: MessageWriter<Voice>,
    placement: Res<Placement>,
    targeting: Res<super::powers::Targeting>,
    ui: Res<UiHovered>,
    hovered: Res<Hovered>,
    context: OrderContext,
    mut marker: MessageWriter<MoveMarker>,
    containers: Query<&Garrison>,
) {
    if !mouse.just_pressed(MouseButton::Right) || placement.0.is_some() || targeting.0.is_some() || ui.0 {
        return;
    }
    let Some(cursor) = pointer.pos else { return };
    let (camera, cam_tf) = *cam;
    let Some(p) = cursor_to_ground(data.terrain(), camera, cam_tf, cursor) else { return };
    let mut command = |kind: CommandKind| queue.push(SimCommand::player(PLAYER, kind));
    // With a production structure selected, right-click sets where new units gather.
    for (&producer, ..) in producers.iter().filter(|(_, p, team)| **team == PLAYER && p.rally.is_some()) {
        command(CommandKind::SetRally { producer, at: crate::num::Vec3n::from_vec3(p) });
    }
    let force = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    // Right-click on a resource node sends harvesters to work it; any other order stops them harvesting.
    let node = nodes
        .iter()
        .find(|(_, tf, n)| tf.translation.xz().distance(p.xz()) < n.radius(crate::num::Vec3n::from_vec3(tf.translation)).to_f32())
        .map(|(id, ..)| *id);
    let mut mine: Vec<(Entity, SimId, bool)> = sel.iter().filter(|(_, _, _, t, ..)| **t == PLAYER).map(|(e, id, .., h)| (e, *id, h)).collect();
    mine.sort_by_key(|m| m.1);
    let n = mine.len().max(1);
    let mut first = None;
    let mut movers: Vec<SimId> = Vec::new();
    for &(e, id, harvester) in &mine {
        // Right-click on an own collector: unload there and use it from then on.
        if let Some(depot) = hovered.0.filter(|t| context.action(e, *t) == Some(ContextAction::Deposit)).and_then(|t| ids.get(t).ok()) {
            command(CommandKind::Dock { harvester: id, depot: *depot });
            first.get_or_insert(e);
            continue;
        }
        if harvester {
            command(CommandKind::Harvest { harvester: id, node });
            if node.is_some() {
                first.get_or_insert(e);
                continue;
            }
        }
        // Right-clicking a loaded transport, selected on its own, lets its passengers out.
        if n == 1 && hovered.0 == Some(e) && containers.get(e).is_ok_and(|g| !g.occupants.is_empty()) {
            command(CommandKind::Evacuate { container: id });
            continue;
        }
        let action = hovered.0.and_then(|t| {
            let action = context.action(e, t).or_else(|| (force && context.can_force_attack(e, t)).then_some(ContextAction::Attack));
            Some((action?, *ids.get(t).ok()?))
        });
        let order = match action {
            Some((ContextAction::Attack, t)) => OrderCommand::Attack(t),
            Some((ContextAction::Repair, t)) => OrderCommand::Repair(t),
            Some((ContextAction::Resume, t)) => OrderCommand::Resume(t),
            Some((ContextAction::Enter, t)) => OrderCommand::Enter(t),
            Some((ContextAction::Harvest | ContextAction::Deposit, _)) | None => {
                movers.push(id);
                first.get_or_insert(e);
                continue;
            }
        };
        command(CommandKind::Order { unit: id, order });
        first.get_or_insert(e);
    }
    // Movers go as a group, each keeping its place in it (see `movement::group_moves`).
    for &unit in &movers {
        command(CommandKind::Order { unit, order: OrderCommand::Move(crate::num::Vec3n::from_vec3(p)) });
    }
    if !movers.is_empty() {
        command(CommandKind::GroupMove { units: movers, target: crate::num::Vec3n::from_vec3(p) });
        marker.write(MoveMarker(p));
    }
    if let Some(unit) = first {
        voice.write(Voice { unit, line: VoiceLine::Move });
    }
}

fn update_hud(
    text: Option<Single<&mut Text, With<HudText>>>,
    data: Res<GameData>,
    units: Query<(&PlayerId, &Unit, &Health, Has<Selected>), Without<Structure>>,
    players: Res<Players>,
) {
    let Some(mut text) = text else { return };
    let count = |friendly: bool| units.iter().filter(|(t, ..)| players.allied(PLAYER, **t) == friendly).count();
    let selected: Vec<String> = units
        .iter()
        .filter(|(.., s)| *s)
        .map(|(_, u, h, _)| {
            let name = data.catalog.unit(&u.def).map_or(u.def.as_str(), |d| d.id.rsplit('/').next().unwrap_or(&d.id));
            format!("{name} {:.0}/{:.0}", h.hp, h.max)
        })
        .take(6)
        .collect();
    text.0 = format!(
        "Our units: {}  Others: {}\nSelected: {}\n\
         LMB click/drag: select (Shift adds)  RMB: move\n\
         WASD/edges/MMB drag: pan  Q/E: rotate  Home: reset view  Wheel: zoom",
        count(true),
        count(false),
        if selected.is_empty() { "-".to_owned() } else { selected.join(", ") },
    );
}

/// `CNC_DEMO=1`: every army advances on its nearest enemy's base, for testing without input.
#[allow(clippy::too_many_arguments)]
fn demo_orders(
    mut commands: Commands,
    data: Res<GameData>,
    players: Res<Players>,
    units: Query<(&SimId, &PlayerId, &Unit), Without<Structure>>,
    producers: Query<(Entity, &PlayerId, &Producer)>,
    builders: Query<(Entity, &Transform, &Unit), (With<Builder>, With<PlayerId>)>,
    all_builders: Query<(Entity, &Transform, &Unit), With<Builder>>,
    units_by_team: Query<(Entity, &PlayerId), (With<Unit>, Without<Structure>)>,
    mut groups: ResMut<ControlGroups>,
    teams: Query<&PlayerId>,
    ids: Query<&SimId>,
    mut queue: ResMut<CommandQueue>,
    wells: Query<(&Transform, &OilWell)>,
    nav: Res<super::Nav>,
) {
    if std::env::var_os("CNC_DEMO").is_none() {
        return;
    }
    let builders = builders.iter().filter(|(e, ..)| teams.get(*e).is_ok_and(|t| *t == PLAYER));
    // Our construction unit founds the first structure on its list that isn't a command center.
    let mut builders = builders;
    if let Some((builder, builder_tf, unit)) = builders.find(|(.., u)| data.catalog.unit(&u.def).is_some()) {
        let options = data.catalog.build_options(None, &unit.def);
        let pick = options
            .iter()
            .filter(|o| o.unlocked)
            .map(|o| &o.unit)
            .find(|u| data.catalog.unit(u).is_some_and(|d| d.unit_type.as_deref() != Some("CommandCenter") && d.cost.gold > 0));
        if let Some(structure) = pick {
            let own = start_position(&data, players.start(PLAYER)).to_vec3();
            let dir = (-own).with_y(0.0).normalize_or(Vec3::Z);
            let mut at = data.ground(builder_tf.translation - dir.cross(Vec3::Y) * 70.0);
            // Derricks go on the free oil well with the shortest drive.
            let drive = |to: Vec3| {
                let beside = to + (builder_tf.translation - to).with_y(0.0).normalize_or(Vec3::Z) * 20.0;
                let builder = crate::nav::Mover::ground(0, crate::nav::CellRadius::of(unit.radius, nav.0.cell));
                let (from, to) = (crate::num::Vec2n::from_vec2(builder_tf.translation.xz()), crate::num::Vec2n::from_vec2(beside.xz()));
                nav.0.quick_does_path_exist(&builder, from, to).then(|| builder_tf.translation.distance(beside))
            };
            if data.catalog.unit(structure).is_some_and(|d| d.built_on_existing)
                && let Some((well, _)) = wells
                    .iter()
                    .filter(|(_, w)| w.derrick.is_none() && w.oil > 0)
                    .filter_map(|(tf, _)| Some((tf.translation, drive(tf.translation)?)))
                    .min_by(|a, b| a.1.total_cmp(&b.1))
            {
                at = well;
            }
            let yaw = Quat::from_rotation_arc(Vec3::NEG_Z, dir).to_euler(EulerRot::YXZ).0;
            let quarter_turns = crate::placement_rules::quarter_turns_of(crate::num::Num::from_f32(yaw));
            // Founding the site is handled after the army orders below, so the builder heads for it.
            if let Ok(&builder) = ids.get(builder) {
                let structure = structure.clone();
                queue.push(SimCommand::player(
                    PLAYER,
                    CommandKind::FoundSite { builder, structure, at: crate::num::Vec2n::from_vec2(at.xz()), quarter_turns },
                ));
            }
        }
    }
    // CNC_DEMO_SELECT: "army" selects all our units (bound to groups 1 and 2), "builder" the
    // construction unit; otherwise our factory is selected.
    let select = std::env::var("CNC_DEMO_SELECT").unwrap_or_default();
    if select == "army" {
        let army: Vec<Entity> = units_by_team.iter().filter(|(_, t)| **t == PLAYER).map(|(e, _)| e).collect();
        for &e in &army {
            commands.entity(e).insert(Selected);
        }
        groups.bind(0, army.clone());
        groups.bind(1, army.into_iter().take(3).collect());
    } else if select == "builder"
        && let Some((e, ..)) = all_builders.iter().find(|(e, ..)| teams.get(*e).is_ok_and(|t| *t == PLAYER))
    {
        commands.entity(e).insert(Selected);
    }
    // Select our factory and queue its first two units, which shows the build menu at work.
    for (e, _, producer) in producers.iter().filter(|(_, t, _)| **t == PLAYER && select.is_empty()) {
        let options = data.catalog.build_options(None, &producer.def);
        if options.len() < 2 {
            continue;
        }
        commands.entity(e).insert(Selected);
        let Ok(&producer) = ids.get(e) else { break };
        for option in options.iter().filter(|o| o.unlocked).take(2) {
            queue.push(SimCommand::player(PLAYER, CommandKind::Enqueue { producer, unit: option.unit.clone() }));
        }
        break;
    }
    for team in players.ids() {
        let own = start_position(&data, players.start(team)).to_vec3();
        let Some(target) = players
            .enemies_of(team)
            .map(|enemy| start_position(&data, players.start(enemy)).to_vec3())
            .min_by(|a, b| a.distance(own).total_cmp(&b.distance(own)))
        else {
            continue;
        };
        // Stop short of the base so the armies meet in the field, in a loose block formation.
        let center = own.lerp(target, 0.55);
        let dir = (target - own).with_y(0.0).normalize_or(Vec3::Z);
        let side = dir.cross(Vec3::Y);
        let mut army: Vec<_> = units.iter().filter(|(_, t, _)| **t == team).collect();
        army.sort_by_key(|(id, ..)| **id);
        for (i, (&unit, _, u)) in army.into_iter().enumerate() {
            let spacing = (u.radius.to_f32() * 2.5).max(12.0);
            let offset = side * ((i % 5) as f32 - 2.0) * spacing - dir * (i / 5) as f32 * spacing;
            let to = data.ground(center + offset);
            queue.push(SimCommand::player(team, CommandKind::Order { unit, order: OrderCommand::Move(crate::num::Vec3n::from_vec3(to)) }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(i: u32) -> Entity {
        Entity::from_raw_u32(i).unwrap()
    }

    /// Where a game-space point lands in a 1280×720 view of `cam`, in pixels from the top left.
    fn pixel(cam: &RtsCamera, game: Vec3) -> Vec2 {
        use bevy::camera::CameraProjection;
        let projection = PerspectiveProjection { fov: CAMERA_FOV_DEG.to_radians(), aspect_ratio: 1280.0 / 720.0, ..default() };
        let view = camera_transform(cam).to_matrix().inverse();
        let clip = projection.get_clip_from_view() * view * crate::space::vec3(game).extend(1.0);
        let ndc = clip.truncate() / clip.w;
        Vec2::new((ndc.x + 1.0) * 640.0, (1.0 - ndc.y) * 360.0)
    }

    #[test]
    fn the_start_view_sees_the_ground_where_the_game_does() {
        // The capture of the game on KapuKai looks at the map centre from its farthest zoom with
        // no turn; its depth buffer puts these game positions at these pixels (trees, a shed, a
        // fence on the right, open ground in the corners).
        let samples = [
            ((40.0, 40.0), (-65.42, 20.03, -44.22)),
            ((1240.0, 40.0), (65.52, 20.04, -44.21)),
            ((440.0, 200.0), (-19.50, 22.70, -17.68)),
            ((1240.0, 360.0), (53.18, 24.85, 3.84)),
            ((40.0, 440.0), (-51.79, 23.38, 11.46)),
            ((1240.0, 680.0), (48.05, 20.03, 32.57)),
        ];
        let cam = RtsCamera { focus: crate::space::vec3(Vec3::new(0.0, 20.03, 0.0)), distance: ZOOM_FAR.distance, yaw: 0.0, pitch: ZOOM_FAR.pitch };
        for ((x, y), (gx, gy, gz)) in samples {
            let at = pixel(&cam, Vec3::new(gx, gy, gz));
            assert!(at.distance(Vec2::new(x, y)) < 3.0, "game ({gx}, {gy}, {gz}) at {at}, captured at ({x}, {y})");
        }
    }

    #[test]
    fn easing_takes_the_same_path_at_any_frame_rate() {
        // One 100 ms step lands where ten 10 ms steps do.
        let once = ease(0.0, 1.0, 0.1, 0.08);
        let mut many = 0.0;
        for _ in 0..10 {
            many = ease(many, 1.0, 0.01, 0.08);
        }
        assert!((once - many).abs() < 1e-5, "{once} vs {many}");
        // A first-order lag covers 1 - 1/e of the way in one time constant, and never overshoots.
        assert!((ease(0.0, 1.0, 0.08, 0.08) - (1.0 - (-1.0f32).exp())).abs() < 1e-5);
        assert!(ease(0.0, 1.0, 10.0, 0.08) <= 1.0);
        assert_eq!(ease(0.4, 0.4, 0.016, 0.08), 0.4);
    }

    #[test]
    fn zooming_moves_distance_and_pitch_together() {
        let (near, far, half) = (zoom(0.0), zoom(1.0), zoom(0.5));
        assert_eq!((near.distance, near.pitch), (65.0, 30.0));
        assert_eq!((far.distance, far.pitch), (150.0, 52.0));
        assert_eq!((half.distance, half.pitch), (107.5, 41.0));
        assert_eq!(zoom(1.5).distance, 150.0);
    }

    #[test]
    fn a_box_takes_the_units_inside_it_whichever_way_it_was_dragged() {
        let candidates = [(e(1), Vec2::new(10.0, 10.0), false), (e(2), Vec2::new(50.0, 50.0), false), (e(3), Vec2::new(200.0, 10.0), false)];
        let down_right = Rect::from_corners(Vec2::new(0.0, 0.0), Vec2::new(100.0, 100.0));
        let up_left = Rect::from_corners(Vec2::new(100.0, 100.0), Vec2::new(0.0, 0.0));
        assert_eq!(box_selection(down_right, &candidates), [e(1), e(2)]);
        assert_eq!(box_selection(up_left, &candidates), [e(1), e(2)]);
    }

    #[test]
    fn a_box_takes_a_structure_only_when_it_is_alone() {
        let rect = Rect::new(0.0, 0.0, 100.0, 100.0);
        let unit = (e(1), Vec2::new(10.0, 10.0), false);
        let factory = (e(2), Vec2::new(50.0, 50.0), true);
        let barracks = (e(3), Vec2::new(60.0, 60.0), true);
        assert_eq!(box_selection(rect, &[unit, factory]), [e(1)]);
        assert_eq!(box_selection(rect, &[factory]), [e(2)]);
        assert_eq!(box_selection(rect, &[factory, barracks]), Vec::<Entity>::new());
    }

    #[test]
    fn a_click_selects_one_and_shift_adds_or_removes() {
        let current = [e(1), e(2)];
        assert_eq!(click_selection(&current, Some(e(3)), &[], false, false), [e(3)]);
        assert_eq!(click_selection(&current, Some(e(3)), &[], true, false), [e(1), e(2), e(3)]);
        assert_eq!(click_selection(&current, Some(e(2)), &[], true, false), [e(1)]);
        assert_eq!(click_selection(&current, None, &[], false, false), Vec::<Entity>::new());
        assert_eq!(click_selection(&current, None, &[], true, false), [e(1), e(2)]);
    }

    #[test]
    fn a_double_click_selects_the_units_alike_on_screen() {
        let alike = [e(3), e(4), e(5)];
        assert_eq!(click_selection(&[e(1)], Some(e(4)), &alike, false, true), [e(3), e(4), e(5)]);
        assert_eq!(click_selection(&[e(1)], Some(e(4)), &alike, true, true), [e(1), e(3), e(4), e(5)]);
    }
}
