//! Minimap: a hill-shaded image of the playable area with unit markers and the camera's view.
//! Left click or drag moves the camera there; right click sends the selection there.
//!
//! Two layers: the terrain under the shroud, redrawn only when the fog changes, and a markers
//! layer over it (units, resources, the camera's view) redrawn every frame, so markers and the
//! view frame move smoothly without re-shading the map. The look follows the footage: units as
//! house-coloured dots, structures as squares, resource centers as yellow squares and oil wells
//! as yellow dots, the view as a white outline; the shroud darkens the map to the game's
//! `Shroud.Minimap*Transparence` (hidden 0.55, explored 0.75, visible 1).

use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::ui::RelativeCursorPosition;

use super::client::Selected;
use super::control::{PLAYER, RtsCamera, cursor_to_ground};
use super::economy::{OilWell, ResourceNode};
use super::fog::Ghost;
use super::players::{PlayerId, Players};
use super::units::Structure;
use super::{CommandKind, CommandQueue, GameData, OrderCommand, SimCommand, SimId, ViewGround, ViewStep};
use crate::space;

const SIZE: usize = 256;
/// `Shroud.MinimapHiddenTransparence`, `Shroud.MinimapExploredTransparence` (`CnC.exe` defaults).
const SHROUD_HIDDEN: f32 = 0.55;
const SHROUD_EXPLORED: f32 = 0.75;
const RESOURCE_YELLOW: [u8; 3] = [235, 215, 40];
/// Area around start positions and landmarks the minimap covers, m (matches the nav grid).
const MARGIN: f32 = 130.0;

/// The HUD's minimap widget; the map image goes into it.
#[derive(Component)]
pub struct MinimapView;

#[derive(Resource)]
struct Minimap {
    /// Square area shown, game XZ: north-up like the game's minimap, game +X to the right and
    /// game +Z down.
    area: Rect,
    base: Vec<u8>,
    image: Handle<Image>,
    /// Markers and the view, transparent elsewhere.
    markers: Handle<Image>,
    /// The fog update the terrain layer shows.
    fog_shown: Option<u64>,
}

/// The markers layer over the minimap image.
#[derive(Component)]
struct MarkersLayer;

pub fn plugin(app: &mut App) {
    app.add_systems(Startup, build_base)
        .add_systems(Update, attach.in_set(ViewStep::Presentation))
        .add_systems(Update, input.in_set(ViewStep::Input))
        .add_systems(Update, (shade_fog, draw_markers).in_set(ViewStep::Presentation));
}

impl Minimap {
    /// Pixel of a Bevy XZ position.
    fn to_pixel(&self, p: Vec2) -> Vec2 {
        (space::xz(p) - self.area.min) / self.area.size() * SIZE as f32
    }

    /// Bevy XZ position at a fraction of the image (0..1, top-left origin).
    fn to_world(&self, uv: Vec2) -> Vec2 {
        space::xz(self.area.min + uv * self.area.size())
    }
}

fn build_base(mut commands: Commands, mut images: ResMut<Assets<Image>>, data: Res<GameData>, view: Res<super::ViewData>) {
    let (min, max) = data.level.playable_bounds(crate::num::Num::from_f32(MARGIN));
    let bounds = Rect::from_corners(min.to_vec2(), max.to_vec2());
    let side = bounds.width().max(bounds.height());
    let area = Rect::from_center_size(space::xz(bounds.center()), Vec2::splat(side));
    let terrain = data.terrain();
    let surface = &view.level.terrain;
    let layers = surface.layer_albedos(&data.archive);
    let extent = terrain.extent();
    let step = side / SIZE as f32;
    // Light from the upper left of the map (game -X, -Z), like the original's shaded minimaps.
    let light = Vec3::new(-0.6, 0.9, -0.5).normalize();
    let mut base = vec![0u8; SIZE * SIZE * 4];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let p = area.min + (Vec2::new(x as f32, y as f32) + 0.5) * step;
            let h = |dx: f32, dz: f32| terrain.height_at(p.x + dx, p.y + dz);
            let normal = Vec3::new(h(-step, 0.0) - h(step, 0.0), 2.0 * step, h(0.0, -step) - h(0.0, step)).normalize();
            let shade = 0.55 + 0.6 * normal.dot(light).max(0.0);
            let uv = (p - terrain.origin) / extent;
            let ground = surface.albedo_at(&layers, uv) * shade;
            let i = (y * SIZE + x) * 4;
            base[i..i + 4].copy_from_slice(&[to_srgb(ground.x), to_srgb(ground.y), to_srgb(ground.z), 255]);
        }
    }
    let mut layer = |pixels: Vec<u8>| {
        images.add(Image::new(
            Extent3d { width: SIZE as u32, height: SIZE as u32, depth_or_array_layers: 1 },
            TextureDimension::D2,
            pixels,
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::RENDER_WORLD | RenderAssetUsages::MAIN_WORLD,
        ))
    };
    let image = layer(base.clone());
    let markers = layer(vec![0; SIZE * SIZE * 4]);
    commands.insert_resource(Minimap { area, base, image, markers, fog_shown: None });
}

/// Linear colour channel to an sRGB byte.
fn to_srgb(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let s = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round() as u8
}

/// Puts the image into the HUD's minimap window once it exists.
fn attach(mut commands: Commands, minimap: Res<Minimap>, slots: Query<Entity, (With<MinimapView>, Without<ImageNode>)>) {
    for slot in &slots {
        commands.entity(slot).insert((ImageNode::new(minimap.image.clone()), RelativeCursorPosition::default(), Pickable::default())).with_child((
            ImageNode::new(minimap.markers.clone()),
            Node { position_type: PositionType::Absolute, width: Val::Percent(100.0), height: Val::Percent(100.0), ..default() },
            Pickable::IGNORE,
            MarkersLayer,
        ));
    }
}

#[allow(clippy::too_many_arguments)]
fn input(
    mouse: Res<ButtonInput<MouseButton>>,
    minimap: Option<Res<Minimap>>,
    data: Res<GameData>,
    slot: Query<&RelativeCursorPosition, With<MinimapView>>,
    mut camera: Single<&mut RtsCamera>,
    selected: Query<(&SimId, &PlayerId), (With<Selected>, Without<Structure>)>,
    mut queue: ResMut<CommandQueue>,
) {
    let (Some(minimap), Ok(cursor)) = (minimap, slot.single()) else { return };
    let Some(uv) = cursor.normalized.filter(|_| cursor.cursor_over()) else { return };
    // `normalized` is relative to the node centre, -0.5..0.5.
    let world = minimap.to_world(uv + 0.5);
    if mouse.pressed(MouseButton::Left) {
        camera.focus = data.ground(Vec3::new(world.x, 0.0, world.y));
    }
    if mouse.just_pressed(MouseButton::Right) {
        let to = data.ground(Vec3::new(world.x, 0.0, world.y));
        let mut units: Vec<SimId> = selected.iter().filter(|(_, team)| **team == PLAYER).map(|(id, _)| *id).collect();
        units.sort();
        for unit in units {
            queue.push(SimCommand::player(PLAYER, CommandKind::Order { unit, order: OrderCommand::Move(crate::num::Vec3n::from_vec3(to)) }));
        }
    }
}

/// The shroud's brightness at a point for the player: visible, explored or never seen.
fn shroud(fog: &super::fog::Fog, p: Vec2) -> f32 {
    let p = crate::num::Vec2n::from_vec2(p);
    if fog.visible(PLAYER, p) {
        1.0
    } else if fog.explored(PLAYER, p) {
        SHROUD_EXPLORED
    } else {
        SHROUD_HIDDEN
    }
}

/// Darkens the terrain layer where the player can't see, whenever the fog has changed.
fn shade_fog(minimap: Option<ResMut<Minimap>>, mut images: ResMut<Assets<Image>>, fog: Option<Res<super::fog::Fog>>) {
    let (Some(mut minimap), Some(fog)) = (minimap, fog) else { return };
    if minimap.fog_shown == Some(fog.updates()) {
        return;
    }
    minimap.fog_shown = Some(fog.updates());
    let mut pixels = minimap.base.clone();
    for y in 0..SIZE {
        for x in 0..SIZE {
            let k = shroud(&fog, minimap.to_world((Vec2::new(x as f32, y as f32) + 0.5) / SIZE as f32));
            if k < 1.0 {
                let i = (y * SIZE + x) * 4;
                for c in &mut pixels[i..i + 3] {
                    *c = (*c as f32 * k) as u8;
                }
            }
        }
    }
    if let Some(mut image) = images.get_mut(&minimap.image) {
        image.data = Some(pixels);
    }
}

/// An RGBA layer the markers are drawn into.
struct Canvas(Vec<u8>);

impl Canvas {
    fn put(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        if (0..SIZE as i32).contains(&x) && (0..SIZE as i32).contains(&y) {
            let i = (y as usize * SIZE + x as usize) * 4;
            self.0[i..i + 4].copy_from_slice(&rgba);
        }
    }

    /// A filled square `2 * half + 1` px across with a dark one-pixel rim.
    fn square(&mut self, p: Vec2, half: i32, rgb: [u8; 3]) {
        let (cx, cy) = (p.x as i32, p.y as i32);
        for dy in -half - 1..=half + 1 {
            for dx in -half - 1..=half + 1 {
                let rim = dx.abs() > half || dy.abs() > half;
                self.put(cx + dx, cy + dy, if rim { [0, 0, 0, 160] } else { [rgb[0], rgb[1], rgb[2], 255] });
            }
        }
    }

    /// A round dot `radius` px across its middle.
    fn dot(&mut self, p: Vec2, radius: f32, rgb: [u8; 3]) {
        let r = radius.ceil() as i32;
        for dy in -r..=r {
            for dx in -r..=r {
                let d = Vec2::new(dx as f32 + 0.5, dy as f32 + 0.5) + p.fract() - Vec2::splat(0.5);
                let cover = (radius + 0.5 - d.length()).clamp(0.0, 1.0);
                if cover > 0.0 {
                    self.put(p.x as i32 + dx, p.y as i32 + dy, [rgb[0], rgb[1], rgb[2], (cover * 255.0) as u8]);
                }
            }
        }
    }

    fn line(&mut self, a: Vec2, b: Vec2, rgba: [u8; 4]) {
        let steps = a.distance(b).ceil().max(1.0) as usize;
        for s in 0..=steps {
            let p = a.lerp(b, s as f32 / steps as f32);
            self.put(p.x as i32, p.y as i32, rgba);
        }
    }
}

/// Redraws the markers layer: cheap enough for every frame (a cleared 256 px layer and a few
/// hundred pixels).
#[allow(clippy::too_many_arguments)]
fn draw_markers(
    minimap: Option<Res<Minimap>>,
    mut images: ResMut<Assets<Image>>,
    data: Res<GameData>,
    players: Res<Players>,
    units: Query<(&Transform, &PlayerId, Has<Structure>, Has<Selected>, &Visibility)>,
    ghosts: Query<&Transform, With<Ghost>>,
    nodes: Query<&Transform, With<ResourceNode>>,
    wells: Query<&Transform, With<OilWell>>,
    cam: Single<(&Camera, &GlobalTransform)>,
) {
    let Some(minimap) = minimap else { return };
    let mut canvas = Canvas(vec![0; SIZE * SIZE * 4]);
    for tf in &nodes {
        canvas.square(minimap.to_pixel(tf.translation.xz()), 3, RESOURCE_YELLOW);
    }
    for tf in &wells {
        canvas.dot(minimap.to_pixel(tf.translation.xz()), 2.0, RESOURCE_YELLOW);
    }
    // Enemy structures as last seen, dimmed.
    for tf in &ghosts {
        canvas.square(minimap.to_pixel(tf.translation.xz()), 2, [140, 50, 40]);
    }
    for (tf, team, structure, selected, visibility) in &units {
        // Enemies the fog hides on screen are hidden here too.
        if *visibility == Visibility::Hidden {
            continue;
        }
        let p = minimap.to_pixel(tf.translation.xz());
        let color = if selected { [255, 255, 255] } else { players.allegiance_color(PLAYER, *team) };
        if structure {
            canvas.square(p, 2, color);
        } else {
            canvas.dot(p, 1.5, color);
        }
    }
    // The camera's view: screen corners projected onto the terrain.
    let (camera, cam_tf) = *cam;
    if let Some(size) = camera.logical_viewport_size() {
        let corners = [Vec2::ZERO, Vec2::new(size.x, 0.0), size, Vec2::new(0.0, size.y)];
        let ground: Vec<Vec2> =
            corners.iter().filter_map(|c| cursor_to_ground(data.terrain(), camera, cam_tf, *c)).map(|p| minimap.to_pixel(p.xz())).collect();
        if ground.len() == 4 {
            for i in 0..4 {
                canvas.line(ground[i], ground[(i + 1) % 4], [255, 255, 255, 230]);
            }
        }
    }
    if let Some(mut image) = images.get_mut(&minimap.markers) {
        image.data = Some(canvas.0);
    }
}
