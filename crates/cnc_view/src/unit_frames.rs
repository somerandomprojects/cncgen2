//! Unit frames: the original's in-world status over a unit (`unitFrame.layout`), drawn in screen
//! space over the unit's top. The health bar is the only selection indicator the original shows
//! (footage: no ground rings or brackets): selected units get one, and, as in Generals, so does
//! the unit under the cursor. Structures under construction add a build progress bar under it,
//! units in a control group show the group number to its left, and veterans wear their rank
//! chevron at its top right (see `veterancy`). Supply centers say how many harvesters work for
//! them out of the most they want (`Harvesters: 1/3`, the collector's `IdealHarvesterCount`).

use bevy::prelude::*;

use super::ViewStep;
use super::animation::Dying;
use super::client::Selected;
use super::construction::UnderConstruction;
use super::control::Hovered;
use super::economy::{Depot, Harvester, ResourceNode};
use super::garrison::Garrisoned;
use super::hud::ControlGroups;
use super::units::{Health, PlayerId, Unit};
use crate::ui::layout::{Argb, Layout, Window};

/// Geometry and colours of a unit frame, in layout pixels relative to the health bar
/// background's top-left corner.
#[derive(Resource, Clone, Debug, PartialEq)]
pub struct UnitFrameStyle {
    /// The health bar background (`HealthBarBG`).
    pub background: Vec2,
    /// The bar inside it.
    pub bar: Rect,
    /// Bar colours above the full threshold, between, and at or below the empty threshold.
    pub full: Color,
    pub mid: Color,
    pub empty: Color,
    pub full_threshold: f32,
    pub empty_threshold: f32,
    /// The build progress bar's background and colour, below the health bar.
    pub build_background: Rect,
    pub build: Color,
    /// The veterancy chevron.
    pub veterancy: Rect,
    /// The control group number, right-aligned in this box.
    pub groups: Rect,
    /// A supply center's harvester count, centred in this box, and its text with `X/X` for the
    /// numbers.
    pub ratio: Rect,
    pub ratio_caption: String,
}

impl Default for UnitFrameStyle {
    /// `unitFrame.layout`'s values.
    fn default() -> Self {
        let background = Rect::new(23.0, 19.0, 75.0, 24.0);
        let at = |r: Rect| Rect::from_corners(r.min - background.min, r.max - background.min);
        // The health bar sits centred in its background; the other windows hang off the bar.
        let bar = Rect::from_center_size(background.size() / 2.0, Vec2::new(50.0, 3.0));
        UnitFrameStyle {
            background: background.size(),
            bar,
            full: argb(Argb(0xff00ff00)),
            mid: argb(Argb(0xffffff00)),
            empty: argb(Argb(0xffff0000)),
            full_threshold: 0.66,
            empty_threshold: 0.33,
            build_background: at(Rect::new(23.0, 25.0, 75.0, 30.0)),
            build: argb(Argb(0xff2ca3ff)),
            veterancy: at(Rect::new(64.0, 5.0, 75.0, 16.0)),
            groups: Rect::new(bar.min.x - 91.0, bar.min.y - 7.0, bar.min.x - 2.0, bar.min.y + 11.0),
            ratio: Rect::new(bar.min.x - 46.0, bar.min.y + 12.0, bar.min.x + 122.0, bar.min.y + 30.0),
            ratio_caption: "Harvesters: X/X".into(),
        }
    }
}

fn argb(c: Argb) -> Color {
    let [r, g, b, a] = c.rgba();
    Color::srgba_u8(r, g, b, a)
}

impl UnitFrameStyle {
    /// Reads the frame from `unitFrame.layout`; windows it lacks keep the defaults.
    pub fn from_layout(layout: &Layout) -> UnitFrameStyle {
        let mut style = UnitFrameStyle::default();
        let Some(root) = layout.root() else { return style };
        let find = |name: &str| root.find(name);
        let area = |w: &Window| w.area;
        let Some(background) = find("Health Bar Background").map(area) else { return style };
        let at = |r: Rect| Rect::from_corners(r.min - background.min, r.max - background.min);
        style.background = background.size();
        if let Some(bar) = find("Health bar") {
            style.bar = Rect::from_center_size(background.size() / 2.0, bar.area.size());
            if let Some(d) = bar.raw.objects("FillDrawable").first() {
                let colour = |name: &str, fallback: Color| d.u32(name).map_or(fallback, |c| argb(Argb(c)));
                style.full = colour("Full Color", style.full);
                style.mid = colour("In Progress Color", style.mid);
                style.empty = colour("Empty Color", style.empty);
                style.full_threshold = d.f32("Full Threshold").unwrap_or(style.full_threshold);
                style.empty_threshold = d.f32("Empty Threshold").unwrap_or(style.empty_threshold);
            }
        }
        if let Some(build) = find("Build Progress Background") {
            style.build_background = at(build.area);
        }
        if let Some(d) = find("Build Progress").and_then(|w| w.raw.objects("FillDrawable").first().cloned()) {
            style.build = d.u32("Full Color").map_or(style.build, |c| argb(Argb(c)));
        }
        if let (Some(status), Some(proxy)) = (find("Unit status container"), find("Veterancy indicator proxy")) {
            style.veterancy = at(Rect::from_corners(status.area.min + proxy.area.min, status.area.min + proxy.area.max));
        }
        if let Some(groups) = find("Control Groups Indicator") {
            style.groups = Rect::from_corners(style.bar.min + groups.area.min, style.bar.min + groups.area.max);
        }
        if let Some(ratio) = find("Ideal Harvester Ratio") {
            style.ratio = Rect::from_corners(style.bar.min + ratio.area.min, style.bar.min + ratio.area.max);
            if let Some(caption) = ratio.text.as_ref().and_then(|t| t.caption.clone()) {
                style.ratio_caption = caption;
            }
        }
        style
    }

    /// A supply center's label for `assigned` harvesters out of `ideal`.
    pub fn harvester_ratio(&self, assigned: usize, ideal: i64) -> String {
        self.ratio_caption.replace("X/X", &format!("{assigned}/{ideal}"))
    }

    /// The bar colour at a health fraction.
    pub fn health_color(&self, fraction: f32) -> Color {
        if fraction >= self.full_threshold {
            self.full
        } else if fraction > self.empty_threshold {
            self.mid
        } else {
            self.empty
        }
    }
}

/// Layout pixels between the unit's top and the bottom of its frame.
const LIFT: f32 = 4.0;

/// Where a unit's frame goes: the health bar background's top-left in viewport pixels, given the
/// UI scale, or `None` off screen.
pub fn frame_origin(
    camera: &Camera,
    cam_tf: &GlobalTransform,
    tf: &GlobalTransform,
    unit: &Unit,
    style: &UnitFrameStyle,
    scale: f32,
) -> Option<Vec2> {
    let top = camera.world_to_viewport(cam_tf, tf.translation() + Vec3::Y * unit.height.to_f32()).ok()?;
    let size = camera.logical_viewport_size()?;
    let on_screen = top.cmpge(Vec2::ZERO).all() && top.cmple(size).all();
    on_screen.then(|| top - Vec2::new(style.background.x / 2.0, style.background.y + LIFT) * scale)
}

#[derive(Component)]
struct Frame {
    unit: Entity,
    bar: Entity,
    fill: Entity,
    build: Entity,
    build_fill: Entity,
    groups: Entity,
    ratio: Entity,
    ratio_text: Entity,
}

#[derive(Resource)]
struct FrameArt(Option<Handle<Image>>);

pub fn plugin(app: &mut App) {
    app.init_resource::<UnitFrameStyle>().add_systems(Startup, load).add_systems(Update, frames.in_set(ViewStep::Presentation));
}

fn load(mut commands: Commands, view: Res<super::ViewData>, mut style: ResMut<UnitFrameStyle>, mut images: ResMut<Assets<Image>>) {
    let path = view.data_dir.parent().map(|root| root.join("UTFWinAssets/layouts/unitFrame.layout"));
    match path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).map(|xml| Layout::parse("unitFrame", &xml)) {
        Some(Ok(layout)) => *style = UnitFrameStyle::from_layout(&layout),
        Some(Err(e)) => warn!("unit frame layout: {e:#}"),
        None => warn!("unit frame layout not found; using its known values"),
    }
    let background = view.ui.load("HealthBarBG").map_err(|e| warn!("health bar background: {e:#}")).ok().map(|i| images.add(i));
    commands.insert_resource(FrameArt(background));
}

#[allow(clippy::too_many_arguments)]
fn frames(
    mut commands: Commands,
    style: Res<UnitFrameStyle>,
    art: Option<Res<FrameArt>>,
    ui_scale: Res<UiScale>,
    hovered: Res<Hovered>,
    groups: Res<ControlGroups>,
    cam: Single<(&Camera, &GlobalTransform)>,
    units: Query<
        (Entity, &GlobalTransform, &Unit, &Health, &InheritedVisibility, Has<Selected>, Option<&UnderConstruction>),
        (Without<Dying>, Without<Garrisoned>),
    >,
    mut shown: Query<(Entity, &Frame, &mut Node, &mut Visibility)>,
    mut parts: Query<(&mut Node, &mut BackgroundColor, &mut Visibility), Without<Frame>>,
    mut texts: Query<&mut Text>,
    economy: HarvesterCount,
) {
    let Some(art) = art else { return };
    let (camera, cam_tf) = *cam;
    let scale = ui_scale.0.max(1e-3);
    // The bar shows on selected and hovered units; a supply center's harvester count always shows,
    // as in the original, so its frame stays up with just the label.
    let barred = |e: Entity, selected: bool| selected || hovered.0 == Some(e);
    let wanted =
        |e: Entity| units.get(e).ok().filter(|(_, _, _, _, seen, selected, _)| seen.get() && (barred(e, *selected) || economy.label(e).is_some()));
    let mut framed = Vec::new();
    for (frame_entity, frame, mut node, mut visibility) in &mut shown {
        let Some((e, tf, unit, health, _, selected, building)) = wanted(frame.unit) else {
            commands.entity(frame_entity).despawn();
            continue;
        };
        framed.push(e);
        let Some(origin) = frame_origin(camera, cam_tf, tf, unit, &style, scale) else {
            visibility.set_if_neq(Visibility::Hidden);
            continue;
        };
        visibility.set_if_neq(Visibility::Inherited);
        node.left = Val::Px(origin.x / scale);
        node.top = Val::Px(origin.y / scale);
        let bar = barred(e, selected);
        for part in [frame.bar, frame.fill] {
            if let Ok((_, _, mut v)) = parts.get_mut(part) {
                v.set_if_neq(if bar { Visibility::Inherited } else { Visibility::Hidden });
            }
        }
        let fraction = (health.hp.to_f32() / health.max.to_f32().max(1e-3)).clamp(0.0, 1.0);
        if let Ok((mut fill, mut colour, _)) = parts.get_mut(frame.fill) {
            fill.width = Val::Px(style.bar.width() * fraction);
            colour.0 = style.health_color(fraction);
        }
        for (part, show) in [(frame.build, bar && building.is_some()), (frame.build_fill, bar && building.is_some())] {
            if let Ok((_, _, mut v)) = parts.get_mut(part) {
                v.set_if_neq(if show { Visibility::Inherited } else { Visibility::Hidden });
            }
        }
        if let (Some(site), Ok((mut fill, ..))) = (building, parts.get_mut(frame.build_fill)) {
            fill.width = Val::Px(style.bar.width() * site.progress.to_f32().clamp(0.0, 1.0));
        }
        let ratio = economy.label(e).map(|(assigned, ideal)| style.harvester_ratio(assigned, ideal));
        if let Ok((_, _, mut v)) = parts.get_mut(frame.ratio) {
            v.set_if_neq(if ratio.is_some() { Visibility::Inherited } else { Visibility::Hidden });
        }
        if let (Some(label), Ok(mut text)) = (ratio, texts.get_mut(frame.ratio_text))
            && text.0 != label
        {
            text.0 = label;
        }
        if let Ok(mut text) = texts.get_mut(frame.groups) {
            // As in Generals, the group number shows on selected units only.
            let label: String = if selected { groups.numbers_of(e).map(|n| n.to_string()).collect() } else { String::new() };
            if text.0 != label {
                text.0 = label;
            }
        }
    }
    let new = units.iter().filter(|(e, ..)| !framed.contains(e) && wanted(*e).is_some()).map(|(e, ..)| e).collect::<Vec<_>>();
    for unit in new {
        spawn_frame(&mut commands, &style, &art, unit);
    }
}

fn spawn_frame(commands: &mut Commands, style: &UnitFrameStyle, art: &FrameArt, unit: Entity) {
    let px = |r: Rect| Node {
        position_type: PositionType::Absolute,
        left: Val::Px(r.min.x),
        top: Val::Px(r.min.y),
        width: Val::Px(r.width()),
        height: Val::Px(r.height()),
        ..default()
    };
    let root = commands
        .spawn((
            Node { position_type: PositionType::Absolute, width: Val::Px(style.background.x), height: Val::Px(style.background.y), ..default() },
            Visibility::Hidden,
            GlobalZIndex(4),
            Pickable::IGNORE,
        ))
        .id();
    let background = |commands: &mut Commands, r: Rect| {
        let mut e = commands.spawn((px(r), Pickable::IGNORE, ChildOf(root)));
        match &art.0 {
            Some(image) => e.insert(ImageNode::new(image.clone())),
            None => e.insert(BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.85))),
        };
        e.id()
    };
    let bar = background(commands, Rect::from_corners(Vec2::ZERO, style.background));
    let fill = commands.spawn((px(style.bar), BackgroundColor(style.full), Pickable::IGNORE, ChildOf(root))).id();
    let build = background(commands, style.build_background);
    let build_bar = Rect::from_center_size(style.build_background.center(), style.bar.size());
    let build_fill = commands.spawn((px(build_bar), BackgroundColor(style.build), Visibility::Hidden, Pickable::IGNORE, ChildOf(root))).id();
    commands.entity(build).insert(Visibility::Hidden);
    let groups = commands
        .spawn((
            px(style.groups),
            Text::new(""),
            TextFont { font_size: bevy::text::FontSize::Px(12.0), ..default() },
            TextColor(Color::WHITE),
            TextLayout::justify(Justify::Right),
            Pickable::IGNORE,
            ChildOf(root),
        ))
        .id();
    // Centred under the bar, on a dark plate fitted to the text (footage).
    let ratio = commands
        .spawn((
            Node { justify_content: JustifyContent::Center, align_items: AlignItems::Center, ..px(style.ratio) },
            Visibility::Hidden,
            Pickable::IGNORE,
            ChildOf(root),
        ))
        .id();
    let ratio_text = commands
        .spawn((
            Node { padding: UiRect::axes(Val::Px(3.0), Val::Px(1.0)), ..default() },
            BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.6)),
            Text::new(""),
            TextFont { font_size: bevy::text::FontSize::Px(12.0), ..default() },
            TextColor(Color::WHITE),
            Pickable::IGNORE,
            ChildOf(ratio),
        ))
        .id();
    commands.entity(root).insert(Frame { unit, bar, fill, build, build_fill, groups, ratio, ratio_text });
}

/// How many harvesters work for each of the player's (and allies') supply centers: those ordered
/// to one, and the rest at the nearest of their owner's to the node they work, where they unload.
#[derive(bevy::ecs::system::SystemParam)]
pub struct HarvesterCount<'w, 's> {
    players: Res<'w, super::players::Players>,
    harvesters: Query<'w, 's, (&'static Harvester, &'static PlayerId, &'static Transform), Without<Dying>>,
    depots: Query<'w, 's, (Entity, &'static Depot, &'static PlayerId, &'static Transform), (Without<UnderConstruction>, Without<Dying>)>,
    nodes: Query<'w, 's, &'static Transform, With<ResourceNode>>,
}

impl HarvesterCount<'_, '_> {
    /// Harvesters assigned to `depot` and the most it wants, if it is a friendly supply center.
    pub fn label(&self, depot: Entity) -> Option<(usize, i64)> {
        let (_, spec, owner, _) = self.depots.get(depot).ok()?;
        if !self.players.allied(super::client::PLAYER, *owner) {
            return None;
        }
        let assigned = self
            .harvesters
            .iter()
            .filter(|(h, team, tf)| *team == owner && h.spec.resource == spec.spec.resource && self.home(h, team, tf) == Some(depot))
            .count();
        Some((assigned, spec.spec.ideal_harvesters))
    }

    fn home(&self, h: &Harvester, team: &PlayerId, tf: &Transform) -> Option<Entity> {
        let usable = |(_, d, t, _): &(Entity, &Depot, &PlayerId, &Transform)| *t == team && d.spec.resource == h.spec.resource;
        if let Some(d) = h.depot.filter(|d| self.depots.get(*d).is_ok_and(|q| usable(&q))) {
            return Some(d);
        }
        let from = h.node.and_then(|n| self.nodes.get(n).ok()).unwrap_or(tf).translation;
        self.depots
            .iter()
            .filter(usable)
            .min_by(|a, b| a.3.translation.distance_squared(from).total_cmp(&b.3.translation.distance_squared(from)))
            .map(|(e, ..)| e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The health bar, its background and the build progress bar of `unitFrame.layout`, trimmed.
    const LAYOUT: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<graph class="Layout" type="Layout">
  <object cls="Window" clsid="0x4ec1b8d8">
    <prop name="Area" propid="0xeec1b005" type="rectf" value="0,0,0,0" />
    <prop name="Children" propid="0xeec1b00c" type="object" count="4">
      <object cls="Window" clsid="0x4ec1b8d8">
        <prop name="Area" propid="0xeec1b005" type="rectf" value="-2,5,75,16" />
        <prop name="Comment" propid="Comment" type="string" value="Unit status container" />
        <prop name="Children" propid="0xeec1b00c" type="object" count="1">
          <object cls="Window" clsid="0x4ec1b8d8">
            <prop name="Area" propid="0xeec1b005" type="rectf" value="66,0,77,11" />
            <prop name="Comment" propid="Comment" type="string" value="Veterancy indicator proxy" />
          </object>
        </prop>
      </object>
      <object cls="Window" clsid="0x4ec1b8d8">
        <prop name="Area" propid="0xeec1b005" type="rectf" value="0,11,50,14" />
        <prop name="Comment" propid="Comment" type="string" value="Non-garrison Stuff" />
        <prop name="Children" propid="0xeec1b00c" type="object" count="2">
          <object cls="RtsGroupListDisplay" clsid="0x0bc3b02c">
            <prop name="Area" propid="0xeec1b005" type="rectf" value="-91,-7,-2,11" />
            <prop name="Comment" propid="Comment" type="string" value="Control Groups Indicator" />
          </object>
          <object cls="ProgressBar" clsid="0x0bc3a130">
            <prop name="Area" propid="0xeec1b005" type="rectf" value="0,0,50,3" />
            <prop name="FillDrawable" propid="0xeec1b007" type="object">
              <object cls="ProgressBarDrawable" clsid="0xb03c1b90">
                <prop name="Full Color" propid="0xb03c0003" type="uint32" value="0xff00ff00" />
                <prop name="In Progress Color" propid="0xb03c0002" type="uint32" value="0xffffff00" />
                <prop name="Empty Color" propid="0xb03c0001" type="uint32" value="0xffff0000" />
                <prop name="Full Threshold" propid="0xb03c0005" type="float" value="0.66" />
                <prop name="Empty Threshold" propid="0xb03c0006" type="float" value="0.33" />
              </object>
            </prop>
            <prop name="Comment" propid="Comment" type="string" value="Health bar" />
          </object>
        </prop>
      </object>
      <object cls="Window" clsid="0x4ec1b8d8">
        <prop name="Area" propid="0xeec1b005" type="rectf" value="23,19,75,24" />
        <prop name="Comment" propid="Comment" type="string" value="Health Bar Background" />
      </object>
      <object cls="Window" clsid="0x4ec1b8d8">
        <prop name="Area" propid="0xeec1b005" type="rectf" value="23,25,75,30" />
        <prop name="Comment" propid="Comment" type="string" value="Build Progress Background" />
      </object>
    </prop>
  </object>
</graph>"#;

    fn style() -> UnitFrameStyle {
        UnitFrameStyle::from_layout(&Layout::parse("unitFrame", LAYOUT).unwrap())
    }

    #[test]
    fn health_bars_go_green_yellow_red_at_the_layout_thresholds() {
        let s = style();
        let rgb = |c: Color| c.to_srgba().to_u8_array();
        assert_eq!(rgb(s.health_color(1.0)), [0, 255, 0, 255]);
        assert_eq!(rgb(s.health_color(0.7)), [0, 255, 0, 255]);
        assert_eq!(rgb(s.health_color(0.5)), [255, 255, 0, 255]);
        assert_eq!(rgb(s.health_color(0.34)), [255, 255, 0, 255]);
        assert_eq!(rgb(s.health_color(0.2)), [255, 0, 0, 255]);
        assert_eq!(rgb(s.health_color(0.0)), [255, 0, 0, 255]);
    }

    #[test]
    fn the_layout_not_built_in_values_decides() {
        let edited = LAYOUT.replace("66,0,77,11", "60,0,71,11").replace(r#"value="0.66""#, r#"value="0.5""#);
        let s = UnitFrameStyle::from_layout(&Layout::parse("unitFrame", &edited).unwrap());
        assert_eq!(s.veterancy, Rect::new(35.0, -14.0, 46.0, -3.0));
        assert_eq!(s.health_color(0.55).to_srgba().to_u8_array(), [0, 255, 0, 255]);
    }

    #[test]
    fn frame_geometry_hangs_off_the_health_bar_background() {
        let s = style();
        // The 52x5 background frames the 50x3 bar with a 1 px border.
        assert_eq!(s.background, Vec2::new(52.0, 5.0));
        assert_eq!(s.bar, Rect::new(1.0, 1.0, 51.0, 4.0));
        // The build bar's background sits 6 px under the health bar's.
        assert_eq!(s.build_background, Rect::new(0.0, 6.0, 52.0, 11.0));
        // The chevron's right edge lines up with the background's, 3 px above it.
        assert_eq!(s.veterancy, Rect::new(41.0, -14.0, 52.0, -3.0));
        // The group number ends 2 px left of the bar.
        assert_eq!(s.groups.max.x, s.bar.min.x - 2.0);
        assert_eq!(s.harvester_ratio(1, 3), "Harvesters: 1/3");
        assert_eq!(s, UnitFrameStyle::default());
    }
}
