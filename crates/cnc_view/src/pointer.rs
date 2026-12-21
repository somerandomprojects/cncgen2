//! The mouse as the game sees it, and the cursor drawn for it.
//!
//! [`Pointer`] is the cursor position every input system reads: the window's cursor, or an
//! emulated one driven by scenario scripts through [`EmulatedInput`]. Emulated input enters the
//! same paths a real mouse does: Bevy's mouse-button and keyboard messages (which feed
//! `ButtonInput`) and picking's pointer events (which feed UI hover and clicks).
//!
//! The cursor itself is drawn by the game, not the OS: the original's `.ani`/`.cur` files from
//! `UTFWinAssets/cursors` animate at their own frame timing and are drawn at their native 32 px,
//! like the hardware cursors the original loaded, so they show up in offscreen captures too.

use std::collections::VecDeque;

use bevy::asset::RenderAssetUsages;
use bevy::camera::{NormalizedRenderTarget, RenderTarget};
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput, NativeKey};
use bevy::input::mouse::{MouseButtonInput, MouseScrollUnit, MouseWheel};
use bevy::input::touch::TouchPhase;
use bevy::picking::PickingSystems;
use bevy::picking::pointer::{Location, PointerAction, PointerButton, PointerId, PointerInput};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::window::{CursorOptions, PrimaryWindow};

pub use super::client::Pointer;
use super::client::Selected;
use super::control::{CameraMotion, Hovered, OrderContext, PLAYER, RtsCamera, SelectionDrag, camera_transform};
use super::economy::{Harvester, ResourceNode};
use super::hud::UiHovered;
use super::orders::ContextAction;
use super::placement::Placement;
use super::powers::PowerZones;
use super::production::Producer;
use super::units::{PlayerId, Structure};
use super::{GameData, Nav, ViewGround, ViewStep};
use crate::ui::cursor::{AnimatedCursor, decode_animated};

/// Input a script feeds in, one frame's worth at a time.
#[derive(Resource, Default)]
pub struct EmulatedInput {
    frames: VecDeque<Vec<Emulated>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Emulated {
    Move(PointerTarget),
    Button(MouseButton, ButtonState),
    Key(KeyCode, ButtonState),
    /// Mouse wheel lines; positive is away from the user.
    Wheel(f32),
}

/// Where to move the pointer: a viewport pixel, or over a ground point (x, z), projected with the
/// camera as it is when the move is delivered.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerTarget {
    Screen(Vec2),
    Ground(Vec2),
}

impl PointerTarget {
    pub fn lerp(self, to: PointerTarget, t: f32) -> PointerTarget {
        match (self, to) {
            (PointerTarget::Screen(a), PointerTarget::Screen(b)) => PointerTarget::Screen(a.lerp(b, t)),
            (PointerTarget::Ground(a), PointerTarget::Ground(b)) => PointerTarget::Ground(a.lerp(b, t)),
            (a, b) => {
                if t < 1.0 {
                    a
                } else {
                    b
                }
            }
        }
    }
}

impl EmulatedInput {
    /// Queues events to arrive together on one frame, after those already queued.
    pub fn push_frame(&mut self, events: Vec<Emulated>) {
        self.frames.push_back(events);
    }

    /// Frames until everything queued has been delivered.
    pub fn pending(&self) -> usize {
        self.frames.len()
    }
}

/// The game's cursors, in the order of the original's cursor table (`CnC.exe`), with their files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CursorKind {
    Default,
    Move,
    Attack,
    AttackMove,
    Follow,
    Garrison,
    Harvest,
    Deposit,
    NotAllowed,
    SetRallyPoint,
    /// Edge scrolling, by compass direction from north clockwise (screen up is north).
    Scroll(u8),
    Repair,
    CannotRepair,
    Ping,
    AbilityTargetSelect,
    AbilityTargetValid,
    AbilityTargetInvalid,
    TerrainDragScroll,
}

const SCROLL_FILES: [&str; 8] =
    ["ScrollNorth", "ScrollNortheast", "ScrollEast", "ScrollSoutheast", "ScrollSouth", "ScrollSouthwest", "ScrollWest", "ScrollNorthwest"];

impl CursorKind {
    pub const ALL: [CursorKind; 25] = [
        CursorKind::Default,
        CursorKind::Move,
        CursorKind::Attack,
        CursorKind::AttackMove,
        CursorKind::Follow,
        CursorKind::Garrison,
        CursorKind::Harvest,
        CursorKind::Deposit,
        CursorKind::NotAllowed,
        CursorKind::SetRallyPoint,
        CursorKind::Scroll(0),
        CursorKind::Scroll(1),
        CursorKind::Scroll(2),
        CursorKind::Scroll(3),
        CursorKind::Scroll(4),
        CursorKind::Scroll(5),
        CursorKind::Scroll(6),
        CursorKind::Scroll(7),
        CursorKind::Repair,
        CursorKind::CannotRepair,
        CursorKind::Ping,
        CursorKind::AbilityTargetSelect,
        CursorKind::AbilityTargetValid,
        CursorKind::AbilityTargetInvalid,
        CursorKind::TerrainDragScroll,
    ];

    pub fn file(self) -> String {
        let stem = match self {
            CursorKind::Default => return "Default.cur".into(),
            CursorKind::TerrainDragScroll => return "TerrainDragScroll.cur".into(),
            CursorKind::Move => "Move",
            CursorKind::Attack => "Attack",
            CursorKind::AttackMove => "AttackMove",
            CursorKind::Follow => "Follow",
            CursorKind::Garrison => "Garrison",
            CursorKind::Harvest => "Harvest",
            CursorKind::Deposit => "Deposit",
            CursorKind::NotAllowed => "NotAllowed",
            CursorKind::SetRallyPoint => "SetRallyPoint",
            CursorKind::Scroll(d) => SCROLL_FILES[d as usize % 8],
            CursorKind::Repair => "Repair",
            CursorKind::CannotRepair => "CannotRepair",
            CursorKind::Ping => "Ping",
            CursorKind::AbilityTargetSelect => "AbilityUnitTargetSelect",
            CursorKind::AbilityTargetValid => "AbilityUnitTargetValid",
            CursorKind::AbilityTargetInvalid => "AbilityUnitTargetInvalid",
        };
        format!("{stem}.ani")
    }

    /// The scroll cursor for a camera pan direction in screen space (x right, y down).
    pub fn scroll(dir: Vec2) -> Option<CursorKind> {
        if dir == Vec2::ZERO {
            return None;
        }
        // Compass angle clockwise from screen-up, in eighths.
        let angle = dir.x.atan2(-dir.y).to_degrees().rem_euclid(360.0);
        Some(CursorKind::Scroll(((angle / 45.0).round() as u8) % 8))
    }
}

/// What the cursor is over and what the player is doing, as far as the cursor cares.
#[derive(Debug, Clone, Default)]
pub struct CursorSituation {
    /// Middle-drag panning.
    pub dragging_camera: bool,
    /// Edge-scroll direction in screen space.
    pub scroll: Vec2,
    pub over_ui: bool,
    /// Targeting a player power: whether the point under the cursor is a legal target.
    pub power: Option<bool>,
    pub placing: bool,
    /// A selection box is being dragged.
    pub boxing: bool,
    /// The context action of the selection on the unit under the cursor.
    pub action: Option<ContextAction>,
    /// A repairer is over an own structure it could repair if it were damaged.
    pub cannot_repair: bool,
    /// A unit or structure is under the cursor.
    pub over_unit: bool,
    /// The selection has units of the player's that move.
    pub movers: bool,
    /// The ground under the cursor, if any, and whether ground units can stand there.
    pub ground: Option<bool>,
    /// The selection has a production structure of the player's.
    pub rally: bool,
}

/// The cursor for a situation. Camera motion wins over everything (the original picks scroll
/// cursors from the camera's velocity), then UI, modes, the context action under the cursor,
/// and finally what a right-click on the ground would do.
pub fn choose_cursor(s: &CursorSituation) -> CursorKind {
    if s.dragging_camera {
        return CursorKind::TerrainDragScroll;
    }
    if let Some(scroll) = CursorKind::scroll(s.scroll) {
        return scroll;
    }
    if s.over_ui {
        return CursorKind::Default;
    }
    if let Some(valid) = s.power {
        return if valid { CursorKind::AbilityTargetValid } else { CursorKind::AbilityTargetInvalid };
    }
    if s.placing || s.boxing {
        return CursorKind::Default;
    }
    match s.action {
        Some(ContextAction::Attack) => return CursorKind::Attack,
        // The data ships no resume-construction cursor (Generals had one); the repair hammer is
        // the nearest in meaning.
        Some(ContextAction::Repair | ContextAction::Resume) => return CursorKind::Repair,
        Some(ContextAction::Enter) => return CursorKind::Garrison,
        Some(ContextAction::Harvest) => return CursorKind::Harvest,
        Some(ContextAction::Deposit) => return CursorKind::Deposit,
        None => {}
    }
    if s.cannot_repair {
        return CursorKind::CannotRepair;
    }
    // Over a unit the selection has nothing to do with, a left click selects it.
    if s.over_unit {
        return CursorKind::Default;
    }
    if s.movers {
        return match s.ground {
            Some(true) => CursorKind::Move,
            Some(false) | None => CursorKind::NotAllowed,
        };
    }
    if s.rally && s.ground.is_some() {
        return CursorKind::SetRallyPoint;
    }
    CursorKind::Default
}

/// The decoded cursors, as images per frame.
#[derive(Resource, Default)]
struct CursorArt {
    cursors: Vec<(CursorKind, LoadedCursor)>,
}

struct LoadedCursor {
    frames: Vec<(Handle<Image>, Vec2)>,
    timing: AnimatedCursor,
}

impl CursorArt {
    fn get(&self, kind: CursorKind) -> Option<&LoadedCursor> {
        self.cursors.iter().find(|(k, _)| *k == kind).map(|(_, c)| c)
    }
}

/// The cursor showing and since when (real seconds), to run its animation from the start.
#[derive(Resource)]
pub struct ActiveCursor {
    pub kind: CursorKind,
    since: f32,
}

#[derive(Component)]
struct SoftwareCursor;

/// Native size of the game's cursors, px.
const CURSOR_SIZE: f32 = 32.0;

pub fn plugin(app: &mut App) {
    app.init_resource::<Pointer>()
        .init_resource::<EmulatedInput>()
        .init_resource::<CursorArt>()
        .insert_resource(ActiveCursor { kind: CursorKind::Default, since: 0.0 })
        .add_systems(Startup, load_cursors)
        .add_systems(Last, hide_os_cursor)
        .add_systems(First, (emulate.before(PickingSystems::Input), track_window_cursor).chain())
        .add_systems(Update, (choose, draw).chain().in_set(ViewStep::Presentation));
}

/// Delivers one frame of scripted input, as the window would.
fn emulate(
    mut queue: ResMut<EmulatedInput>,
    mut pointer: ResMut<Pointer>,
    mut buttons: MessageWriter<MouseButtonInput>,
    mut keys: MessageWriter<KeyboardInput>,
    mut wheel: MessageWriter<MouseWheel>,
    mut picking: MessageWriter<PointerInput>,
    targets: Query<&RenderTarget, With<Camera3d>>,
    primary: Query<Entity, With<PrimaryWindow>>,
    camera: Query<(&Camera, &RtsCamera)>,
    data: Res<GameData>,
) {
    let Some(events) = queue.frames.pop_front() else { return };
    pointer.emulated = true;
    let window = primary.single().unwrap_or(Entity::PLACEHOLDER);
    let target = targets.iter().find_map(|t| t.normalize(primary.single().ok()));
    let location = |position: Vec2| target.clone().map(|target: NormalizedRenderTarget| Location { target, position });
    for event in events {
        match event {
            Emulated::Move(target) => {
                let to = match target {
                    PointerTarget::Screen(p) => p,
                    PointerTarget::Ground(xz) => {
                        let Ok((camera, rts)) = camera.single() else { continue };
                        let view = GlobalTransform::from(camera_transform(rts));
                        let Ok(p) = camera.world_to_viewport(&view, data.ground(Vec3::new(xz.x, 0.0, xz.y))) else {
                            warn!("script: ground point {xz} is off screen");
                            continue;
                        };
                        p
                    }
                };
                let delta = to - pointer.pos.unwrap_or(to);
                pointer.pos = Some(to);
                if let Some(location) = location(to) {
                    picking.write(PointerInput::new(PointerId::Mouse, location, PointerAction::Move { delta }));
                }
            }
            Emulated::Button(button, state) => {
                buttons.write(MouseButtonInput { button, state, window });
                let pointer_button = match button {
                    MouseButton::Left => Some(PointerButton::Primary),
                    MouseButton::Right => Some(PointerButton::Secondary),
                    MouseButton::Middle => Some(PointerButton::Middle),
                    _ => None,
                };
                if let (Some(b), Some(location)) = (pointer_button, pointer.pos.and_then(location)) {
                    let action = if state == ButtonState::Pressed { PointerAction::Press(b) } else { PointerAction::Release(b) };
                    picking.write(PointerInput::new(PointerId::Mouse, location, action));
                }
            }
            Emulated::Wheel(y) => {
                wheel.write(MouseWheel { unit: MouseScrollUnit::Line, x: 0.0, y, window, phase: TouchPhase::Moved });
            }
            Emulated::Key(key_code, state) => {
                keys.write(KeyboardInput {
                    key_code,
                    logical_key: Key::Unidentified(NativeKey::Unidentified),
                    state,
                    text: None,
                    repeat: false,
                    window,
                });
            }
        }
    }
}

fn track_window_cursor(mut pointer: ResMut<Pointer>, window: Query<&Window, With<PrimaryWindow>>) {
    if pointer.emulated {
        return;
    }
    let pos = window.single().ok().and_then(Window::cursor_position);
    if pointer.pos != pos {
        pointer.pos = pos;
    }
}

fn load_cursors(mut art: ResMut<CursorArt>, view: Res<super::ViewData>, mut images: ResMut<Assets<Image>>) {
    let Some(dir) = view.data_dir.parent().map(|root| root.join("UTFWinAssets/cursors")) else { return };
    for kind in CursorKind::ALL {
        let path = dir.join(kind.file());
        let cursor = match std::fs::read(&path).map_err(anyhow::Error::from).and_then(|b| decode_animated(&b)) {
            Ok(c) => c,
            Err(e) => {
                warn!("cursor {}: {e:#}", path.display());
                continue;
            }
        };
        let frames = cursor
            .frames
            .iter()
            .map(|f| {
                let image = Image::new(
                    Extent3d { width: f.width, height: f.height, depth_or_array_layers: 1 },
                    TextureDimension::D2,
                    f.rgba.clone(),
                    TextureFormat::Rgba8UnormSrgb,
                    RenderAssetUsages::RENDER_WORLD,
                );
                (images.add(image), Vec2::new(f.hotspot.0 as f32, f.hotspot.1 as f32))
            })
            .collect();
        art.cursors.push((kind, LoadedCursor { frames, timing: cursor }));
    }
}

/// The game draws its own cursor, so the system one is hidden over the window (winit hides it
/// while the pointer is inside the window and shows it again outside). Kept up every frame: the
/// cursor art loads during `Startup` too, and a one-off check there can run before it has.
fn hide_os_cursor(art: Res<CursorArt>, mut windows: Query<&mut CursorOptions, With<PrimaryWindow>>) {
    let visible = art.get(CursorKind::Default).is_none();
    for mut options in &mut windows {
        if options.visible != visible {
            options.visible = visible;
        }
    }
}

/// Works out the cursor from the pointer's situation.
#[allow(clippy::too_many_arguments)]
fn choose(
    time: Res<Time<Real>>,
    mut active: ResMut<ActiveCursor>,
    pointer: Res<Pointer>,
    ui: Res<UiHovered>,
    camera: Res<CameraMotion>,
    drag: Res<SelectionDrag>,
    placement: Res<Placement>,
    targeting: Res<super::powers::Targeting>,
    hovered: Res<Hovered>,
    context: OrderContext,
    nav: Res<Nav>,
    zones: PowerZones,
    keys: Res<ButtonInput<KeyCode>>,
    selected: Query<(Entity, &PlayerId, Has<Structure>, Has<Harvester>, Option<&Producer>), With<Selected>>,
    nodes: Query<(&Transform, &ResourceNode)>,
) {
    if pointer.pos.is_none() {
        return;
    }
    let mine = || selected.iter().filter(|(_, team, ..)| **team == PLAYER);
    let movers = || mine().filter(|(_, _, structure, ..)| !structure);
    let force = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let target = hovered.0;
    let mut action = target.and_then(|t| movers().find_map(|(e, ..)| context.action(e, t)));
    if action.is_none() && force && target.is_some_and(|t| movers().any(|(e, ..)| context.can_force_attack(e, t))) {
        action = Some(ContextAction::Attack);
    }
    if action.is_none()
        && target.is_none()
        && let Some(p) = hovered.1
    {
        let on_node =
            nodes.iter().any(|(tf, n)| tf.translation.xz().distance(p.xz()) < n.radius(crate::num::Vec3n::from_vec3(tf.translation)).to_f32());
        if on_node && movers().any(|(.., harvester, _)| harvester) {
            action = Some(ContextAction::Harvest);
        }
    }
    let ground = hovered.1.map(|p| nav.0.cell_of(crate::num::Vec2n::from_vec2(p.xz())).is_some_and(|c| !nav.0.is_blocked(c)));
    let situation = CursorSituation {
        dragging_camera: camera.dragging,
        scroll: camera.edge,
        over_ui: ui.0,
        power: targeting.0.map(|_| hovered.1.is_some_and(|p| zones.lands(p))),
        placing: placement.0.is_some(),
        boxing: drag.boxing,
        action,
        cannot_repair: target.is_some_and(|t| movers().any(|(e, ..)| context.cannot_repair(e, t))),
        over_unit: target.is_some(),
        movers: movers().next().is_some(),
        ground,
        rally: mine().any(|(.., producer)| producer.is_some_and(|p| p.rally.is_some())),
    };
    let kind = choose_cursor(&situation);
    if kind != active.kind {
        *active = ActiveCursor { kind, since: time.elapsed_secs() };
    }
}

/// Places the cursor image at the pointer, on its current animation frame.
fn draw(
    mut commands: Commands,
    time: Res<Time<Real>>,
    art: Res<CursorArt>,
    active: Res<ActiveCursor>,
    pointer: Res<Pointer>,
    ui_scale: Res<UiScale>,
    mut cursor: Query<(&mut Node, &mut ImageNode, &mut Visibility), With<SoftwareCursor>>,
) {
    let Some(loaded) = art.get(active.kind).or_else(|| art.get(CursorKind::Default)) else { return };
    let frame = loaded.timing.frame_at(time.elapsed_secs() - active.since);
    let Some((image, hotspot)) = loaded.frames.get(frame).cloned() else { return };
    // Node sizes are multiplied by the UI scale; the cursor keeps its native pixel size.
    let scale = ui_scale.0.max(1e-3);
    let Ok((mut node, mut image_node, mut visibility)) = cursor.single_mut() else {
        commands.spawn((
            Node { position_type: PositionType::Absolute, width: Val::Px(CURSOR_SIZE / scale), height: Val::Px(CURSOR_SIZE / scale), ..default() },
            ImageNode::new(image),
            GlobalZIndex(i32::MAX),
            Pickable::IGNORE,
            SoftwareCursor,
        ));
        return;
    };
    let Some(pos) = pointer.pos else {
        visibility.set_if_neq(Visibility::Hidden);
        return;
    };
    visibility.set_if_neq(Visibility::Inherited);
    let at = (pos - hotspot) / scale;
    node.left = Val::Px(at.x);
    node.top = Val::Px(at.y);
    node.width = Val::Px(CURSOR_SIZE / scale);
    node.height = Val::Px(CURSOR_SIZE / scale);
    if image_node.image != image {
        image_node.image = image;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::cursor::CursorImage;

    #[test]
    fn the_os_cursor_hides_once_the_games_cursor_is_loaded() {
        let mut world = World::new();
        world.init_resource::<CursorArt>();
        let window = world.spawn((CursorOptions::default(), PrimaryWindow)).id();
        let visible = |world: &mut World| {
            world.run_system_cached(hide_os_cursor).unwrap();
            world.get::<CursorOptions>(window).unwrap().visible
        };
        assert!(visible(&mut world), "no art yet: keep the OS cursor");
        let image = CursorImage { width: 1, height: 1, hotspot: (0, 0), rgba: vec![0; 4] };
        let timing = AnimatedCursor { frames: vec![image], steps: Vec::new() };
        world.resource_mut::<CursorArt>().cursors.push((CursorKind::Default, LoadedCursor { frames: Vec::new(), timing }));
        assert!(!visible(&mut world), "the game's arrow is drawn: hide the OS one");
        // Something showing it again (a window recreated, another system) is undone next frame.
        world.get_mut::<CursorOptions>(window).unwrap().visible = true;
        assert!(!visible(&mut world));
    }

    fn with(f: impl FnOnce(&mut CursorSituation)) -> CursorKind {
        let mut s = CursorSituation::default();
        f(&mut s);
        choose_cursor(&s)
    }

    #[test]
    fn the_cursor_table_names_the_shipped_files() {
        // The order and names of the original's table in CnC.exe.
        let files: Vec<String> = CursorKind::ALL.iter().map(|k| k.file()).collect();
        assert_eq!(
            files,
            [
                "Default.cur",
                "Move.ani",
                "Attack.ani",
                "AttackMove.ani",
                "Follow.ani",
                "Garrison.ani",
                "Harvest.ani",
                "Deposit.ani",
                "NotAllowed.ani",
                "SetRallyPoint.ani",
                "ScrollNorth.ani",
                "ScrollNortheast.ani",
                "ScrollEast.ani",
                "ScrollSoutheast.ani",
                "ScrollSouth.ani",
                "ScrollSouthwest.ani",
                "ScrollWest.ani",
                "ScrollNorthwest.ani",
                "Repair.ani",
                "CannotRepair.ani",
                "Ping.ani",
                "AbilityUnitTargetSelect.ani",
                "AbilityUnitTargetValid.ani",
                "AbilityUnitTargetInvalid.ani",
                "TerrainDragScroll.cur",
            ]
        );
    }

    #[test]
    fn scroll_cursors_point_the_way_the_camera_pans() {
        // Screen space: x right, y down.
        assert_eq!(CursorKind::scroll(Vec2::new(0.0, -1.0)), Some(CursorKind::Scroll(0)));
        assert_eq!(CursorKind::scroll(Vec2::new(1.0, -1.0)), Some(CursorKind::Scroll(1)));
        assert_eq!(CursorKind::scroll(Vec2::new(1.0, 0.0)), Some(CursorKind::Scroll(2)));
        assert_eq!(CursorKind::scroll(Vec2::new(1.0, 1.0)), Some(CursorKind::Scroll(3)));
        assert_eq!(CursorKind::scroll(Vec2::new(0.0, 1.0)), Some(CursorKind::Scroll(4)));
        assert_eq!(CursorKind::scroll(Vec2::new(-1.0, 1.0)), Some(CursorKind::Scroll(5)));
        assert_eq!(CursorKind::scroll(Vec2::new(-1.0, 0.0)), Some(CursorKind::Scroll(6)));
        assert_eq!(CursorKind::scroll(Vec2::new(-1.0, -1.0)), Some(CursorKind::Scroll(7)));
        assert_eq!(CursorKind::scroll(Vec2::ZERO), None);
        assert_eq!(CursorKind::Scroll(5).file(), "ScrollSouthwest.ani");
    }

    #[test]
    fn nothing_selected_shows_the_arrow() {
        assert_eq!(with(|_| {}), CursorKind::Default);
        assert_eq!(with(|s| s.ground = Some(true)), CursorKind::Default);
        assert_eq!(with(|s| s.over_unit = true), CursorKind::Default);
    }

    #[test]
    fn units_selected_over_ground_move_or_cannot() {
        assert_eq!(with(|s| (s.movers, s.ground) = (true, Some(true))), CursorKind::Move);
        assert_eq!(with(|s| (s.movers, s.ground) = (true, Some(false))), CursorKind::NotAllowed);
        assert_eq!(with(|s| (s.movers, s.ground) = (true, None)), CursorKind::NotAllowed);
    }

    #[test]
    fn context_actions_have_their_cursors() {
        let action = |a| with(|s| (s.movers, s.over_unit, s.action, s.ground) = (true, true, Some(a), Some(true)));
        assert_eq!(action(ContextAction::Attack), CursorKind::Attack);
        assert_eq!(action(ContextAction::Repair), CursorKind::Repair);
        assert_eq!(action(ContextAction::Resume), CursorKind::Repair);
        assert_eq!(action(ContextAction::Enter), CursorKind::Garrison);
        assert_eq!(action(ContextAction::Harvest), CursorKind::Harvest);
        assert_eq!(action(ContextAction::Deposit), CursorKind::Deposit);
        assert_eq!(with(|s| (s.movers, s.over_unit, s.cannot_repair) = (true, true, true)), CursorKind::CannotRepair);
    }

    #[test]
    fn a_selected_factory_sets_its_rally_point_on_the_ground() {
        assert_eq!(with(|s| (s.rally, s.ground) = (true, Some(true))), CursorKind::SetRallyPoint);
        assert_eq!(with(|s| (s.rally, s.ground) = (true, None)), CursorKind::Default);
        // Units in the selection move instead.
        assert_eq!(with(|s| (s.rally, s.movers, s.ground) = (true, true, Some(true))), CursorKind::Move);
    }

    #[test]
    fn modes_override_the_context() {
        let busy = |s: &mut CursorSituation| (s.movers, s.over_unit, s.action, s.ground) = (true, true, Some(ContextAction::Attack), Some(true));
        assert_eq!(
            with(|s| {
                busy(s);
                s.power = Some(true);
            }),
            CursorKind::AbilityTargetValid
        );
        assert_eq!(with(|s| s.power = Some(false)), CursorKind::AbilityTargetInvalid);
        assert_eq!(
            with(|s| {
                busy(s);
                s.placing = true;
            }),
            CursorKind::Default
        );
        assert_eq!(
            with(|s| {
                busy(s);
                s.boxing = true;
            }),
            CursorKind::Default
        );
        assert_eq!(
            with(|s| {
                busy(s);
                s.over_ui = true;
            }),
            CursorKind::Default
        );
    }

    #[test]
    fn camera_motion_wins_over_everything() {
        let all = |s: &mut CursorSituation| {
            (s.movers, s.over_unit, s.action, s.ground, s.over_ui, s.power) = (true, true, Some(ContextAction::Attack), Some(true), true, Some(true))
        };
        assert_eq!(
            with(|s| {
                all(s);
                s.scroll = Vec2::new(0.0, 1.0);
            }),
            CursorKind::Scroll(4)
        );
        assert_eq!(
            with(|s| {
                all(s);
                s.scroll = Vec2::new(0.0, 1.0);
                s.dragging_camera = true;
            }),
            CursorKind::TerrainDragScroll
        );
    }
}
