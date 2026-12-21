//! What the original draws in the world in answer to the player's input:
//!
//! - the move marker, `_rts/art/ui/cursors/move`: four green arrows pointing in at the clicked
//!   point, which swing out over their outer ends into the ground and back up (see
//!   [`MarkerClip`]);
//! - a production structure's rally line while the structure is selected: a faint cyan strip
//!   along the ground from its exit to the rally point, drawn with the immediate-mode UI's
//!   `rallypoint_linesegment` texture (white at about 20% alpha), ending in a brighter dot;
//! - the selection marquee, a screen-space box styled by `selectionMarqueeLayout`.
//!
//! The original draws no path or target lines for moving or attacking units, and no marker for
//! attack orders.

use std::f32::consts::FRAC_PI_2;

use bevy::color::Alpha;
use bevy::image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor};
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::prelude::*;

pub use super::client::OVERLAY_EXPOSURE;
use super::client::Selected;
use super::control::{PLAYER, RtsCamera, SelectionDrag};
use super::models::{ModelAssets, ModelLibrary};
use super::pointer::Pointer;
use super::production::Producer;
use super::units::PlayerId;
use super::{GameData, ViewGround, ViewStep};
use crate::team_material::TeamMaterial;
use crate::ui::layout::{Drawable, Layout};

/// A move order to the ground at this point: show the move marker there.
#[derive(Message, Debug, Clone, Copy, PartialEq)]
pub struct MoveMarker(pub Vec3);

const MARKER_ART: &str = "_rts/art/ui/cursors/move";
/// What the marker's actor (`CursorMove`) plays: its idle proxy runs the sequence
/// `SEQ_CursorMoveAnim` once (`CursorMoveLooping`, `IsLoopControl` false), which plays this clip.
const MARKER_CLIP: &str = "CursorMoveAnim";
/// The marker's colour: its material's `Color` parameter is pure green, drawn by
/// `UI_EmissiveDoubleSided`; this bright, the frame's bloom gives it the footage's green glow.
/// The footage's arrows have a paler, cyan-white core, which the parameter alone doesn't explain.
const MARKER_EMISSIVE: f32 = 6.0;
/// Seconds the start-up speck of a marker stays, long enough for its pipeline to compile.
const WARM_UP: f32 = 20.0;

/// The marker's animation as the game plays it. The mesh's arrows float a metre over their
/// bones, which sit on the ground 1.26 m out from the centre; the clip turns each arrow 130-135°
/// outward about its bone and back, so it tips over its outer end into the ground and rises
/// again. The sequence plays the clip at `Scale` 0.726: footage shows it over about 0.9 s (the
/// clip's own 1.27 s × 0.726), the arrows gone from about 0.47 s to 0.58 s and back by 0.8 s.
#[derive(Debug, Clone, PartialEq)]
pub struct MarkerClip {
    /// Seconds of each key, as played.
    pub times: Vec<f32>,
    /// Each animated bone's rotation keys.
    pub bones: Vec<(String, Vec<Quat>)>,
}

impl MarkerClip {
    pub fn new(clip: &crate::anim::ClipData, scale: f32) -> MarkerClip {
        let bones = clip
            .tracks
            .iter()
            .filter_map(|(bone, track)| match track {
                crate::anim::Track::Rotation(keys) => Some((bone.clone(), keys.clone())),
                _ => None,
            })
            .collect();
        MarkerClip { times: clip.times.iter().map(|t| t * scale).collect(), bones }
    }

    /// When the marker is gone.
    pub fn duration(&self) -> f32 {
        self.times.last().copied().unwrap_or(0.0)
    }

    /// Bone `bone`'s rotation `age` seconds in, between the keys either side.
    pub fn rotation(&self, bone: usize, age: f32) -> Quat {
        let keys = &self.bones[bone].1;
        let next = self.times.partition_point(|t| *t <= age).min(keys.len());
        match next {
            0 => keys[0],
            n if n == keys.len() => keys[n - 1],
            n => {
                let (a, b) = (self.times[n - 1], self.times[n]);
                keys[n - 1].slerp(keys[n], (age - a) / (b - a).max(1e-6))
            }
        }
    }
}

/// Where the marker stands at ground point `at`, `reach` (its arrows' bones' distance from the
/// centre) across: at the ground's height, tilted to the slope across that reach, so every arrow
/// turns about a point on the ground and sinks into it as far on a slope as on the flat.
pub fn ground_frame(height: impl Fn(f32, f32) -> f32, at: Vec2, reach: f32) -> Transform {
    let h = |dx: f32, dz: f32| height(at.x + dx, at.y + dz);
    let normal = Vec3::new(h(-reach, 0.0) - h(reach, 0.0), 2.0 * reach, h(0.0, -reach) - h(0.0, reach)).normalize();
    Transform::from_translation(Vec3::new(at.x, h(0.0, 0.0), at.y)).with_rotation(Quat::from_rotation_arc(Vec3::Y, normal))
}

#[derive(Component)]
struct Marker {
    age: f32,
    clip: std::sync::Arc<MarkerClip>,
    /// Joint entity of each of the clip's bones.
    joints: Vec<Option<Entity>>,
}

#[derive(Resource)]
struct MarkerMaterial(Handle<StandardMaterial>);

/// `RtsUIIMSettingsAsset.RallyPointTextureAsset` (`_rts/art/ui/immediatemode/rtsuiimmediatemodesettings`).
const RALLY_TEXTURE: &str = "_rts/art/ui/immediatemode/rallypoint_linesegment";
/// `RtsWorldUISettings.RallyPointLineColor` has no value in the data; this is the footage's colour
/// where the line ends (sRGB 66, 155, 181). The texture's own alpha makes the strip faint.
const RALLY_COLOR: Color = Color::srgb(0.26, 0.61, 0.71);
/// Footage: the strip is about 13 px wide at 1080p from the farthest zoom, ~0.8 m.
const RALLY_WIDTH: f32 = 0.8;
const RALLY_DOT_RADIUS: f32 = 0.7;
/// Height of the strip above the ground, m.
const RALLY_LIFT: f32 = 0.2;

#[derive(Resource)]
struct RallyArt {
    line: Handle<StandardMaterial>,
    dot: Handle<StandardMaterial>,
    dot_mesh: Handle<Mesh>,
}

/// A rally line drawn for a selected production structure, with the ends it was built for.
#[derive(Component)]
struct RallyLine {
    producer: Entity,
    ends: (Vec3, Vec3),
    mesh: Handle<Mesh>,
}

#[derive(Component)]
struct RallyDot(Entity);

/// The marquee's look, from `selectionMarqueeLayout`.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct MarqueeStyle {
    pub fill: Color,
    pub border: Color,
    pub width: f32,
}

impl Default for MarqueeStyle {
    /// The layout's values: fill `0x1190a1bc`, a 1 px frame of `0xffb6b6bd`.
    fn default() -> Self {
        MarqueeStyle { fill: Color::srgba_u8(0x90, 0xa1, 0xbc, 0x11), border: Color::srgba_u8(0xb6, 0xb6, 0xbd, 0xff), width: 1.0 }
    }
}

impl MarqueeStyle {
    fn from_layout(layout: &Layout) -> Option<MarqueeStyle> {
        let window = layout.root()?;
        let (color, border) = window.drawables.iter().find_map(|d| match d {
            Drawable::Frame { color, border } => Some((*color, border[0])),
            _ => None,
        })?;
        let rgba = |argb: crate::ui::layout::Argb| {
            let [r, g, b, a] = argb.rgba();
            Color::srgba_u8(r, g, b, a)
        };
        Some(MarqueeStyle { fill: rgba(window.fill), border: rgba(color), width: border })
    }
}

#[derive(Component)]
struct Marquee;

pub fn plugin(app: &mut App) {
    app.add_message::<MoveMarker>()
        .init_resource::<MarqueeStyle>()
        .add_systems(Startup, setup)
        .add_systems(Update, (spawn_markers, animate_markers, rally_lines, marquee).in_set(ViewStep::Presentation));
}

fn setup(
    mut commands: Commands,
    data: Res<GameData>,
    view: Res<super::ViewData>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut style: ResMut<MarqueeStyle>,
) {
    commands.insert_resource(MarkerMaterial(materials.add(StandardMaterial {
        base_color: LinearRgba::rgb(0.0, MARKER_EMISSIVE, 0.0).into(),
        unlit: true,
        double_sided: true,
        cull_mode: None,
        fog_enabled: false,
        ..default()
    })));
    // The texture repeats along the strip.
    let texture =
        crate::fbassets::load_texture(&data.archive, RALLY_TEXTURE, true).map_err(|e| warn!("{RALLY_TEXTURE}: {e:#}")).ok().map(|mut image| {
            image.sampler =
                ImageSampler::Descriptor(ImageSamplerDescriptor { address_mode_v: ImageAddressMode::Repeat, ..ImageSamplerDescriptor::linear() });
            images.add(image)
        });
    let overlay = |color: Color, texture: Option<Handle<Image>>| StandardMaterial {
        base_color: color,
        base_color_texture: texture,
        alpha_mode: AlphaMode::Blend,
        unlit: true,
        double_sided: true,
        cull_mode: None,
        fog_enabled: false,
        depth_bias: 20.0,
        ..default()
    };
    commands.insert_resource(RallyArt {
        line: materials.add(overlay((RALLY_COLOR.to_linear() * OVERLAY_EXPOSURE).with_alpha(1.0).into(), texture)),
        dot: materials.add(overlay((RALLY_COLOR.to_linear() * 0.75).with_alpha(0.85).into(), None)),
        dot_mesh: meshes.add(Circle::new(RALLY_DOT_RADIUS).mesh().resolution(16)),
    });
    let path = view.data_dir.parent().map(|root| root.join("UTFWinAssets/layouts/selectionMarqueeLayout.layout"));
    let parsed = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|xml| Layout::parse("selectionMarqueeLayout", &xml).ok());
    match parsed.as_ref().and_then(MarqueeStyle::from_layout) {
        Some(s) => *style = s,
        None => warn!("selection marquee layout not found; using its known values"),
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_markers(
    mut commands: Commands,
    mut requests: MessageReader<MoveMarker>,
    data: Res<GameData>,
    ant: Res<super::animation::Ant>,
    library: Option<ResMut<ModelLibrary>>,
    material: Res<MarkerMaterial>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut team_materials: ResMut<Assets<TeamMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut bindposes: ResMut<Assets<SkinnedMeshInverseBindposes>>,
    old: Query<Entity, With<Marker>>,
    camera: Query<&RtsCamera>,
    mut clip: Local<Option<Option<std::sync::Arc<MarkerClip>>>>,
    mut warmed: Local<bool>,
) {
    // The marker's pipeline compiles asynchronously, which can take longer than the marker
    // lives; a speck of one under the camera at the start gets it compiled in time.
    let (at, scale, age) = match requests.read().last() {
        Some(MoveMarker(at)) => (*at, 1.0, 0.0),
        None if !*warmed => match camera.single() {
            Ok(rts) => (rts.focus, 1e-3, -WARM_UP),
            Err(_) => return,
        },
        None => return,
    };
    let Some(mut library) = library else { return };
    let clip = clip.get_or_insert_with(|| {
        let ant = ant.0.as_ref()?;
        let decoded = ant.decode(MARKER_CLIP).map_err(|e| warn!("{MARKER_CLIP}: {e:#}")).ok()?;
        Some(std::sync::Arc::new(MarkerClip::new(&decoded, ant.sequence_scale(MARKER_CLIP).unwrap_or(1.0))))
    });
    let Some(clip) = clip.clone() else { return };
    let mut assets = ModelAssets { meshes: &mut meshes, materials: &mut team_materials, images: &mut images };
    let Some(model) = library.get(&data.archive, &data.materials, MARKER_ART, &mut assets) else { return };
    let Some(skeleton) = model.skeleton() else { return };
    *warmed = true;
    // One marker at a time, as with a single cursor.
    for e in &old {
        commands.entity(e).despawn();
    }
    let bones: Vec<Option<usize>> = clip.bones.iter().map(|(bone, _)| skeleton.bone(bone)).collect();
    let reach = bones.iter().flatten().map(|&b| skeleton.model[b].w_axis.truncate().xz().length()).fold(0.0, f32::max);
    let transform = ground_frame(|x, z| data.terrain().height_at_bevy(x, z), at.xz(), reach).with_scale(Vec3::splat(scale));
    let root = commands.spawn((transform, Visibility::default())).id();
    let joints = skeleton.spawn_joints(&mut commands, root);
    let skin = skeleton.skinned_mesh(joints.clone(), &mut bindposes);
    for (mesh, skinned) in model.meshes() {
        let mut part = commands.spawn((Mesh3d(mesh.clone()), MeshMaterial3d(material.0.clone()), bevy::light::NotShadowCaster, ChildOf(root)));
        if skinned {
            part.insert(skin.clone());
        }
    }
    let joints = bones.iter().map(|b| b.map(|b| joints[b])).collect();
    commands.entity(root).insert(Marker { age, clip, joints });
}

fn animate_markers(mut commands: Commands, time: Res<Time>, mut markers: Query<(Entity, &mut Marker)>, mut joints: Query<&mut Transform>) {
    for (e, mut marker) in &mut markers {
        marker.age += time.delta_secs();
        if marker.age >= marker.clip.duration() {
            commands.entity(e).despawn();
            continue;
        }
        for (bone, joint) in marker.joints.iter().enumerate() {
            if let Some(mut tf) = joint.and_then(|j| joints.get_mut(j).ok()) {
                tf.rotation = marker.clip.rotation(bone, marker.age);
            }
        }
    }
}

/// Where a production structure's units come out: its production spawn point, else 30 m out of
/// its front.
fn exit_point(data: &GameData, tf: &Transform, producer: &Producer) -> Vec3 {
    data.catalog
        .unit(&producer.def)
        .and_then(|s| s.production.as_ref())
        .and_then(|p| p.spawn_point)
        .map_or(tf.translation + tf.forward().as_vec3() * 30.0, |p| tf.transform_point(p))
}

/// A strip `RALLY_WIDTH` wide following the ground from `from` to `to`, its texture repeating
/// every width along it.
fn rally_strip(data: &GameData, from: Vec2, to: Vec2) -> Mesh {
    use bevy::asset::RenderAssetUsages;
    use bevy::mesh::{Indices, PrimitiveTopology};
    let length = from.distance(to);
    let along = (to - from).normalize_or(Vec2::X);
    let side = along.perp() * RALLY_WIDTH * 0.5;
    let steps = ((length / 2.0).ceil() as usize).max(1);
    let (mut positions, mut uvs, mut indices) = (Vec::new(), Vec::new(), Vec::new());
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let c = from.lerp(to, t);
        for (k, p) in [c - side, c + side].into_iter().enumerate() {
            positions.push([p.x, data.terrain().height_at_bevy(p.x, p.y) + RALLY_LIFT, p.y]);
            uvs.push([k as f32, t * length / RALLY_WIDTH]);
        }
        if i > 0 {
            let b = (i as u32 - 1) * 2;
            indices.extend([b, b + 1, b + 2, b + 1, b + 3, b + 2]);
        }
    }
    let normals = vec![[0.0, 1.0, 0.0]; positions.len()];
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(indices))
}

/// While a production structure of the player's is selected, its rally line along the ground.
#[allow(clippy::too_many_arguments)]
fn rally_lines(
    mut commands: Commands,
    data: Res<GameData>,
    art: Res<RallyArt>,
    mut meshes: ResMut<Assets<Mesh>>,
    producers: Query<(Entity, &Transform, &PlayerId, &Producer), With<Selected>>,
    mut lines: Query<(Entity, &mut RallyLine)>,
    mut dots: Query<(&RallyDot, &mut Transform), Without<Producer>>,
) {
    let shown: Vec<(Entity, Vec3, Vec3)> = producers
        .iter()
        .filter(|(_, _, team, _)| **team == PLAYER)
        .filter_map(|(e, tf, _, p)| Some((e, exit_point(&data, tf, p), p.rally?.to_vec3())))
        .collect();
    for (e, line) in &lines {
        if !shown.iter().any(|(p, ..)| *p == line.producer) {
            commands.entity(e).despawn();
        }
    }
    for &(producer, from, to) in &shown {
        let end = data.ground(to) + Vec3::Y * RALLY_LIFT * 1.5;
        match lines.iter_mut().find(|(_, l)| l.producer == producer) {
            Some((e, mut line)) => {
                if line.ends != (from, to) {
                    line.ends = (from, to);
                    if let Some(mut mesh) = meshes.get_mut(&line.mesh) {
                        *mesh = rally_strip(&data, from.xz(), to.xz());
                    }
                }
                for (dot, mut tf) in &mut dots {
                    if dot.0 == e {
                        tf.translation = end;
                    }
                }
            }
            None => {
                let mesh = meshes.add(rally_strip(&data, from.xz(), to.xz()));
                let line = commands
                    .spawn((
                        Mesh3d(mesh.clone()),
                        MeshMaterial3d(art.line.clone()),
                        Transform::default(),
                        bevy::light::NotShadowCaster,
                        RallyLine { producer, ends: (from, to), mesh },
                    ))
                    .id();
                commands.entity(line).with_child((
                    Mesh3d(art.dot_mesh.clone()),
                    MeshMaterial3d(art.dot.clone()),
                    Transform::from_translation(end).with_rotation(Quat::from_rotation_x(-FRAC_PI_2)),
                    bevy::light::NotShadowCaster,
                    RallyDot(line),
                ));
            }
        }
    }
}

/// The selection box while one is dragged.
fn marquee(
    mut commands: Commands,
    drag: Res<SelectionDrag>,
    pointer: Res<Pointer>,
    style: Res<MarqueeStyle>,
    ui_scale: Res<UiScale>,
    mut boxes: Query<(&mut Node, &mut Visibility), With<Marquee>>,
) {
    let Ok((mut node, mut visibility)) = boxes.single_mut() else {
        commands.spawn((
            Node { position_type: PositionType::Absolute, border: UiRect::all(Val::Px(style.width)), ..default() },
            BackgroundColor(style.fill),
            BorderColor::all(style.border),
            Visibility::Hidden,
            GlobalZIndex(40),
            Pickable::IGNORE,
            Marquee,
        ));
        return;
    };
    let Some(rect) = drag.rect(pointer.pos) else {
        visibility.set_if_neq(Visibility::Hidden);
        return;
    };
    let scale = ui_scale.0.max(1e-3);
    node.left = Val::Px(rect.min.x / scale);
    node.top = Val::Px(rect.min.y / scale);
    node.width = Val::Px(rect.width() / scale);
    node.height = Val::Px(rect.height() / scale);
    // The frame stays one device pixel wide at any UI scale.
    node.border = UiRect::all(Val::Px(style.width / scale));
    visibility.set_if_neq(Visibility::Inherited);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marquee_style_comes_from_its_layout() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<graph class="Layout" type="Layout">
  <object cls="Window" clsid="0x4ec1b8d8">
    <prop name="Area" propid="0xeec1b005" type="rectf" value="10,10,13,13" />
    <prop name="FillColor" propid="0xeec1b006" type="uint32" value="0x1190a1bc" />
    <prop name="FillDrawable" propid="0xeec1b007" type="object">
      <object cls="FrameDrawable" clsid="0x030d54b9">
        <prop name="Style" propid="0x030d0001" type="struct" count="1">
          <struct cls="FrameStyle" clsid="FrameStyle">
            <prop name="BorderType" propid="1" type="int32" value="2" />
            <prop name="Color" propid="2" type="uint32" value="0xffb6b6bd" />
          </struct>
        </prop>
        <prop name="BorderWidth" propid="0x030d0000" type="struct">
          <struct cls="Borders" clsid="Borders">
            <prop name="Left" propid="1" type="float" value="1" />
            <prop name="Top" propid="2" type="float" value="1" />
            <prop name="Right" propid="3" type="float" value="1" />
            <prop name="Bottom" propid="4" type="float" value="1" />
          </struct>
        </prop>
      </object>
    </prop>
  </object>
</graph>"#;
        let style = MarqueeStyle::from_layout(&Layout::parse("selectionMarqueeLayout", xml).unwrap()).unwrap();
        assert_eq!(style, MarqueeStyle::default());
        assert_eq!(style.fill.to_srgba().to_u8_array(), [0x90, 0xa1, 0xbc, 0x11]);
        assert_eq!(style.border.to_srgba().to_u8_array(), [0xb6, 0xb6, 0xbd, 0xff]);
        assert_eq!(style.width, 1.0);
    }

    /// `CursorMoveAnim` as the data has it: keys at frames 0 and 11..=19 at 15 frames a second,
    /// the far arrow (`Arrow4`, its bone 1.26 m out along +Z) turning about X by these quaternion
    /// x components (w makes them unit), played at its sequence's `Scale` 0.7261538.
    fn far_arrow() -> MarkerClip {
        let frames = [0.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 17.0, 18.0, 19.0];
        let x = [0.0, 0.92, 0.84, 0.71, 0.62, 0.43, 0.30, 0.17, 0.07, 0.0];
        let keys = x.iter().map(|&x: &f32| Quat::from_xyzw(x, 0.0, 0.0, (1.0 - x * x).sqrt())).collect();
        let clip = crate::anim::ClipData {
            name: MARKER_CLIP.into(),
            role: crate::anim::ClipRole::Other,
            duration: 19.0 / 15.0,
            times: frames.iter().map(|f| f / 15.0).collect(),
            tracks: vec![("Arrow4".into(), crate::anim::Track::Rotation(keys))],
            additive: false,
            root_keys: Vec::new(),
        };
        MarkerClip::new(&clip, 0.7261538)
    }

    /// How high over the ground the far arrow's points are `age` seconds in. Its mesh arches over
    /// its bone (on the ground): these (height, along Z) points from the bone run from its tip to
    /// its tail.
    fn far_arrow_heights(clip: &MarkerClip, age: f32) -> Vec<f32> {
        let r = clip.rotation(0, age);
        let profile = [(0.98, -0.80), (1.19, -0.35), (1.25, -0.17), (1.23, 0.28), (1.08, 0.65), (0.84, 0.94)];
        profile.iter().map(|&(y, z)| (r * Vec3::new(0.0, y, z)).y).collect()
    }

    #[test]
    fn the_marker_arrows_tip_into_the_ground_and_rise_again_on_the_footage_timing() {
        let clip = far_arrow();
        let top = |age: f32| far_arrow_heights(&clip, age).into_iter().fold(f32::MIN, f32::max);
        let buried = |age: f32| far_arrow_heights(&clip, age).iter().filter(|h| **h < 0.0).count();
        // Gone after the 0.92 s the sequence plays it for (footage: about 1 s).
        assert!((clip.duration() - 0.92).abs() < 0.01, "{}", clip.duration());
        // At full size on the click (footage: all four arrows at once).
        assert!(clip.rotation(0, 0.0).angle_between(Quat::IDENTITY) < 1e-3);
        assert!(top(0.0) > 1.2);
        // Wholly underground at its deepest, and mostly from 0.47 s to 0.58 s (footage: no arrow
        // shows from about 0.47 s to 0.58 s)...
        assert!(top(0.533) < 0.0, "showing at its deepest: top {}", top(0.533));
        for age in [0.47, 0.5, 0.55, 0.58] {
            assert!(buried(age) >= 4, "{} of 6 points buried at {age} s", buried(age));
        }
        // ...after swinging out over its outer end, not the centre.
        assert!((clip.rotation(0, 0.25) * Vec3::Y).z > 0.5);
        // Back up and within 40° of lying flat by 0.8 s (footage: full size again).
        assert!(clip.rotation(0, 0.8).angle_between(Quat::IDENTITY) < 40f32.to_radians());
        assert!(top(0.8) > 0.8);
    }

    #[test]
    fn the_marker_turns_its_arrows_about_the_ground_on_a_slope() {
        // A plane rising 20° toward +X and 10° toward -Z.
        let (sx, sz) = (20f32.to_radians().tan(), -(10f32.to_radians().tan()));
        let height = |x: f32, z: f32| 5.0 + sx * x + sz * z;
        let at = Vec2::new(30.0, -12.0);
        let frame = ground_frame(height, at, 1.26);
        assert!(frame.translation.distance(Vec3::new(30.0, height(30.0, -12.0), -12.0)) < 1e-4);
        // Each arrow's bone (on the model's ground, 1.26 m out) lands on the slope.
        for bone in [Vec3::new(-1.25, 0.0, 0.0), Vec3::new(1.27, 0.0, 0.0), Vec3::new(0.0, 0.0, -1.26), Vec3::new(0.0, 0.0, 1.26)] {
            let p = frame.transform_point(bone);
            assert!((p.y - height(p.x, p.z)).abs() < 0.01, "{bone} lands {} off the ground", p.y - height(p.x, p.z));
        }
        // Flat ground leaves it upright.
        assert!(ground_frame(|_, _| 3.0, at, 1.26).rotation.angle_between(Quat::IDENTITY) < 1e-5);
    }
}
