//! The Bevy side: runs the [`Runtime`] each frame, applies its [`HostOp`]s to UI entities, turns
//! picking events into Lua handler calls, and keeps button state strips and opacity current.
//!
//! Host kinds: `node` (a flex box), `image` (original UI art by name), `text` (original text
//! styles), and native widgets the game registers in [`NativeWidgets`]. Their props are the
//! types in [`crate::props`]. Handlers are called with a [`PointerEvent`] in authored pixels. A
//! node with a handler takes the pointer; so do nodes with art or a background unless
//! `pickable = false`.
//!
//! The game publishes [`Binding`]s through [`UiBindings`] and receives its action type through
//! [`UiActions`].

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::SystemTime;

use bevy::picking::hover::Hovered;
use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy::text::{FontSize, FontWeight, Justify, LineBreak};
use cnc_ui::layout::{ImageKey, UiAssets, fnv1};
use cnc_ui::reference::{LayoutTag, UiImageCache, color as argb};
use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::props::{self as p, ImageMode, KindProps, PointerEvent, Prop, Props, Shadow, TextAlign, TextStyle};
use crate::runtime::{BindingValue, HostId, HostOp, ROOT, Runtime};
use crate::style;
use crate::typegen::NativeKind;

/// The original text styles' pixel sizes are for the authored 1600×1200 screen as UTFWin
/// measured them, which is a third larger than Bevy's em size.
pub const FONT_SCALE: f32 = 4.0 / 3.0;

/// Where the UI comes from and how it behaves.
#[derive(Resource, Clone)]
pub struct LuaUiConfig {
    /// Directory of the `.luau` modules.
    pub dir: PathBuf,
    /// Module returning the root component.
    pub entry: String,
    /// Game `Data` directory; art, fonts and text styles come from its sibling `UTFWinAssets`.
    pub data_dir: PathBuf,
    /// Exit with a failure on any UI error (headless runs).
    pub exit_on_error: bool,
    /// Re-run the modules when a file in `dir` changes.
    pub hot_reload: bool,
}

/// The UI plugin; `A` is what the UI's `act.*` functions send (see [`UiActions`]).
pub struct LuaUiPlugin<A> {
    pub config: LuaUiConfig,
    actions: std::marker::PhantomData<fn() -> A>,
}

impl<A> LuaUiPlugin<A> {
    pub fn new(config: LuaUiConfig) -> Self {
        LuaUiPlugin { config, actions: std::marker::PhantomData }
    }
}

/// The frame's UI update; order game systems that publish bindings before it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct LuaUiSystems;

/// A value the game publishes to the UI as `game.<NAME>()`.
pub trait Binding: Serialize + JsonSchema + PartialEq + Send + Sync + 'static {
    const NAME: &'static str;
}

/// Binding values for this frame, published by the game; the UI re-renders their readers when
/// a value changes.
#[derive(Resource, Default)]
pub struct UiBindings(HashMap<&'static str, Box<dyn BindingValue + Send + Sync>>);

impl UiBindings {
    pub fn set<B: Binding>(&mut self, value: B) {
        self.0.insert(B::NAME, Box::new(value));
    }
}

/// Actions the UI sent this frame, for the game to carry out: an internally tagged enum whose
/// variants are the `act.*` functions.
#[derive(Resource)]
pub struct UiActions<A>(pub Vec<A>);

impl<A> Default for UiActions<A> {
    fn default() -> Self {
        UiActions(Vec::new())
    }
}

type NativeFn = Box<dyn Fn(&mut World, Entity, &BTreeMap<String, Prop>) -> Result<(), String> + Send + Sync>;

/// Native widget kinds: per-kind setup run after the common props are applied, with the
/// widget's own props read as its type.
#[derive(Resource, Default)]
pub struct NativeWidgets {
    widgets: HashMap<&'static str, NativeFn>,
    kinds: Vec<NativeKind>,
}

impl NativeWidgets {
    pub fn register<P: DeserializeOwned + JsonSchema + 'static>(&mut self, kind: &'static str, setup: fn(&mut World, Entity, &P)) {
        self.widgets.insert(
            kind,
            Box::new(move |world, e, props| {
                let props = Prop::into_typed::<P>(props)?;
                setup(world, e, &props);
                Ok(())
            }),
        );
        self.kinds.retain(|k| k.kind != kind);
        self.kinds.push(NativeKind::new::<P>(kind));
    }

    /// The registered kinds, for the UI's type definitions.
    pub fn kinds(&self) -> &[NativeKind] {
        &self.kinds
    }

    /// Takes over the widgets of `other`, replacing those of the same kind.
    pub fn extend(&mut self, other: NativeWidgets) {
        for kind in other.kinds {
            self.kinds.retain(|k| k.kind != kind.kind);
            self.kinds.push(kind);
        }
        self.widgets.extend(other.widgets);
    }
}

/// Localised strings behind the UI's `loc` table.
#[derive(Resource, Clone)]
pub struct UiStrings(pub cnc_assets::loc::Strings);

/// Original UI assets.
#[derive(Resource)]
pub struct UiArt(pub Option<UiAssets>);

/// A UI node owned by the runtime.
#[derive(Component)]
pub struct LuaNode {
    pub id: HostId,
    pub kind: String,
    listens: u8,
    pub disabled: bool,
    /// Drives state strips: has click/press handlers or `button = true`.
    pub interactive: bool,
    pub name: Option<String>,
    /// Hover/press state forced by a script, for captures without a pointer.
    pub forced: Option<u32>,
    /// The layer drawing an `image` node's art. Bevy draws images inside a node's padding and
    /// measures them for layout, so the art sits on a child filling the node instead.
    art: Option<Entity>,
}

const EVENTS: [&str; 7] = ["click", "right_click", "double_click", "press", "release", "hover", "leave"];
/// Events a disabled node doesn't pass on.
const PRESSES: u8 = 0b1_1111;

fn event_bit(name: &str) -> u8 {
    EVENTS.iter().position(|e| *e == name).map_or(0, |i| 1 << i)
}

impl LuaNode {
    fn listens(&self, event: &str) -> bool {
        self.listens & event_bit(event) != 0
    }
}

/// A state strip image.
#[derive(Component)]
struct StateFrames {
    count: u32,
    size: Vec2,
    fixed: Option<u32>,
    /// Frame for disabled, normal, hover and pressed.
    states: [u32; 4],
}

/// Authored colours and opacity; [`apply_opacity`] writes the effective ones.
#[derive(Component, Clone, Copy)]
struct BaseColors {
    bg: Color,
    border: Option<Color>,
    image: Option<Color>,
    text: Option<Color>,
    opacity: f32,
}

#[derive(Resource, Default)]
struct UiEvents(Vec<(Entity, &'static str, PointerEvent)>);

#[derive(Component)]
struct ErrorOverlay;

struct LuaUi {
    runtime: Runtime,
    entities: HashMap<HostId, Entity>,
    loaded: bool,
    stamp: Option<SystemTime>,
    next_poll: f64,
    /// The error on screen, until a reload clears it.
    shown_error: Option<String>,
}

impl<A: DeserializeOwned + JsonSchema + Send + Sync + 'static> Plugin for LuaUiPlugin<A> {
    fn build(&self, app: &mut App) {
        app.insert_resource(self.config.clone())
            .init_resource::<UiBindings>()
            .init_resource::<UiActions<A>>()
            .init_resource::<UiEvents>()
            .init_resource::<NativeWidgets>()
            .init_resource::<UiImageCache>()
            .add_systems(Startup, setup::<A>)
            .add_systems(Update, run::<A>.in_set(LuaUiSystems))
            .add_systems(PostUpdate, (state_frames, apply_opacity))
            .add_observer(on_click)
            .add_observer(on_press)
            .add_observer(on_release)
            .add_observer(on_enter)
            .add_observer(on_leave);
    }
}

fn setup<A: DeserializeOwned + JsonSchema + 'static>(world: &mut World) {
    let config = world.resource::<LuaUiConfig>().clone();
    let assets = match UiAssets::from_data_dir(&config.data_dir) {
        Ok(a) => Some(a),
        Err(e) => {
            warn!("UI assets: {e:#}");
            None
        }
    };
    if let Some(assets) = &assets {
        world.resource_scope(|world, mut cache: Mut<UiImageCache>| cache.load_fonts(assets, &mut world.resource_mut::<Assets<Font>>()));
    }
    world.insert_resource(UiArt(assets));
    let runtime = match Runtime::new() {
        Ok(r) => r,
        Err(e) => {
            error!("UI runtime: {e}");
            return;
        }
    };
    runtime.set_dir(&config.dir);
    if let Err(e) = runtime.set_actions::<A>() {
        error!("UI actions: {e}");
    }
    let strings = world.get_resource::<UiStrings>().map(|s| s.0.clone());
    if let Err(e) = runtime.set_loc(move |key| strings.as_ref().and_then(|s| s.get(key)).map(str::to_owned)) {
        error!("UI loc table: {e}");
    }
    let root = world
        .spawn((
            Node { position_type: PositionType::Absolute, width: Val::Percent(100.0), height: Val::Percent(100.0), ..default() },
            Pickable::IGNORE,
            LuaNode { id: ROOT, kind: "root".into(), listens: 0, disabled: false, interactive: false, name: None, forced: None, art: None },
        ))
        .id();
    world.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(8.0),
            top: Val::Px(8.0),
            max_width: Val::Percent(90.0),
            padding: UiRect::all(Val::Px(10.0)),
            ..default()
        },
        BackgroundColor(Color::srgba(0.25, 0.0, 0.0, 0.92)),
        GlobalZIndex(i32::MAX),
        Visibility::Hidden,
        Pickable::IGNORE,
        ErrorOverlay,
        children![(Text::new(""), TextFont::from_font_size(14.0), TextColor(Color::srgb(1.0, 0.85, 0.8)), Pickable::IGNORE)],
    ));
    world.insert_non_send(LuaUi { runtime, entities: HashMap::from([(ROOT, root)]), loaded: false, stamp: None, next_poll: 0.0, shown_error: None });
}

/// Newest modification time of the `.luau` files under `dir`.
fn newest(dir: &std::path::Path) -> Option<SystemTime> {
    let mut newest = None;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "luau") {
                let t = entry.metadata().ok()?.modified().ok()?;
                newest = newest.max(Some(t));
            }
        }
    }
    newest
}

fn run<A: Send + Sync + 'static>(world: &mut World) {
    let Some(mut ui) = world.remove_non_send::<LuaUi>() else { return };
    step::<A>(world, &mut ui);
    world.insert_non_send(ui);
}

fn step<A: Send + Sync + 'static>(world: &mut World, ui: &mut LuaUi) {
    let config = world.resource::<LuaUiConfig>().clone();
    let now = world.resource::<Time<Real>>().elapsed_secs_f64();
    for (name, value) in std::mem::take(&mut world.resource_mut::<UiBindings>().0) {
        ui.runtime.set_binding_boxed(name, value);
    }

    let mut errors = Vec::new();
    let reload = if !ui.loaded {
        true
    } else if config.hot_reload && now >= ui.next_poll {
        ui.next_poll = now + 0.25;
        let stamp = newest(&config.dir);
        stamp != ui.stamp
    } else {
        false
    };
    if reload {
        ui.stamp = newest(&config.dir);
        match ui.runtime.load(&config.entry) {
            Ok(()) => {
                if ui.loaded {
                    info!("UI reloaded");
                }
                ui.shown_error = None;
            }
            Err(e) => errors.push(format!("loading {}: {e}", config.entry)),
        }
        ui.loaded = true;
    }

    let events = std::mem::take(&mut world.resource_mut::<UiEvents>().0);
    for (entity, event, payload) in events {
        if let Some(node) = world.get::<LuaNode>(entity) {
            let id = node.id;
            ui.runtime.dispatch(id, event, &payload);
        }
    }

    let ops = ui.runtime.update(now);
    for op in ops {
        if let Err(e) = apply(world, ui, op) {
            errors.push(e);
        }
    }
    let actions = ui.runtime.take_actions::<A>();
    world.resource_mut::<UiActions<A>>().0.extend(actions);

    errors.extend(ui.runtime.take_errors());
    if !errors.is_empty() {
        for e in &errors {
            error!("UI: {e}");
        }
        if config.exit_on_error {
            world.write_message(AppExit::from_code(1));
        }
        ui.shown_error = errors.last().cloned();
    }
    let shown = ui.shown_error.clone().unwrap_or_default();
    let mut overlay = world.query_filtered::<(&mut Visibility, &Children), With<ErrorOverlay>>();
    let Ok((mut vis, children)) = overlay.single_mut(world) else { return };
    vis.set_if_neq(if shown.is_empty() { Visibility::Hidden } else { Visibility::Inherited });
    let text = children[0];
    if let Some(mut t) = world.get_mut::<Text>(text)
        && t.0 != shown
    {
        t.0 = shown;
    }
}

fn apply(world: &mut World, ui: &mut LuaUi, op: HostOp) -> Result<(), String> {
    match op {
        HostOp::Create { id, kind } => {
            let e = world
                .spawn((
                    Node::default(),
                    Pickable::IGNORE,
                    LuaNode { id, kind, listens: 0, disabled: false, interactive: false, name: None, forced: None, art: None },
                ))
                .id();
            ui.entities.insert(id, e);
        }
        HostOp::Props { id, props } => {
            if let Some(&e) = ui.entities.get(&id) {
                return apply_props(world, e, &props);
            }
        }
        HostOp::Children { id, children } => {
            let Some(&parent) = ui.entities.get(&id) else { return Ok(()) };
            let art = world.get::<LuaNode>(parent).and_then(|n| n.art);
            let children: Vec<Entity> = art.into_iter().chain(children.iter().filter_map(|c| ui.entities.get(c).copied())).collect();
            world.entity_mut(parent).replace_children(&children);
        }
        HostOp::Destroy { id } => {
            let Some(e) = ui.entities.remove(&id) else { return Ok(()) };
            let below: Vec<Entity> = descendants(world, e).collect();
            for d in below {
                if let Some(node) = world.get::<LuaNode>(d) {
                    ui.entities.remove(&node.id);
                }
            }
            world.entity_mut(e).despawn();
        }
    }
    Ok(())
}

fn descendants(world: &World, e: Entity) -> impl Iterator<Item = Entity> + '_ {
    let mut stack: Vec<Entity> = world.get::<Children>(e).map(|c| c.to_vec()).unwrap_or_default();
    std::iter::from_fn(move || {
        let next = stack.pop()?;
        if let Some(c) = world.get::<Children>(next) {
            stack.extend(c.iter());
        }
        Some(next)
    })
}

fn apply_props(world: &mut World, e: Entity, props: &Props) -> Result<(), String> {
    let kind = world.get::<LuaNode>(e).map(|n| n.kind.clone()).unwrap_or_default();
    let image = props.image().and_then(|i| image_node(world, i));
    let text = props.text().map(|t| text_bundle(world, t, props.layout.wrap));
    let c = &props.common;

    let bg = c.bg.as_ref().and_then(style::color).unwrap_or(Color::NONE);
    let listens = props.handlers().iter().filter(|(_, on)| *on).fold(0u8, |m, (ev, _)| m | event_bit(ev));
    let interactive = listens & PRESSES != 0 || c.button == Some(true);
    let pickable = c.pickable.unwrap_or(listens != 0 || image.is_some() || bg.alpha() > 0.0 || c.block == Some(true));
    let base = BaseColors {
        bg,
        border: c.border_color.as_ref().and_then(style::color),
        image: None,
        text: text.as_ref().map(|t| t.2.0),
        opacity: c.opacity.unwrap_or(1.0),
    };

    let mut em = world.entity_mut(e);
    em.insert((style::node(&props.layout), BackgroundColor(bg), base));
    match base.border {
        Some(c) => em.insert(BorderColor::all(c)),
        None => em.remove::<BorderColor>(),
    };
    match c.z {
        Some(z) => em.insert(ZIndex(z)),
        None => em.remove::<ZIndex>(),
    };
    match c.global_z {
        Some(z) => em.insert(GlobalZIndex(z)),
        None => em.remove::<GlobalZIndex>(),
    };
    em.insert(if c.visible == Some(false) { Visibility::Hidden } else { Visibility::Inherited });
    match style::transform(c) {
        Some(t) => em.insert(t),
        None => em.insert(UiTransform::IDENTITY),
    };
    em.insert(if pickable { Pickable::default() } else { Pickable::IGNORE });
    match &c.tag {
        Some(tag) => em.insert(LayoutTag(tag.clone())),
        None => em.remove::<LayoutTag>(),
    };
    if interactive && !em.contains::<Hovered>() {
        em.insert(Hovered::default());
    }
    if let Some(mut node) = em.get_mut::<LuaNode>() {
        node.listens = listens;
        node.interactive = interactive;
        node.disabled = c.disabled == Some(true);
        node.name = c.name.clone();
    }
    let art = em.get::<LuaNode>().and_then(|n| n.art);
    match (image, art) {
        (Some((img, frames)), art) => {
            let layer = match art {
                Some(a) => a,
                None => {
                    let a = world
                        .spawn((
                            Node { position_type: PositionType::Absolute, width: Val::Percent(100.0), height: Val::Percent(100.0), ..default() },
                            BackgroundColor(Color::NONE),
                            Pickable::IGNORE,
                            ChildOf(e),
                        ))
                        .id();
                    world.entity_mut(e).insert_children(0, &[a]);
                    if let Some(mut n) = world.get_mut::<LuaNode>(e) {
                        n.art = Some(a);
                    }
                    a
                }
            };
            let mut layer = world.entity_mut(layer);
            layer.insert((BaseColors { bg: Color::NONE, border: None, image: Some(img.color), text: None, opacity: 1.0 }, img));
            match frames {
                Some(f) => layer.insert(f),
                None => layer.remove::<StateFrames>(),
            };
        }
        (None, Some(a)) => {
            world.entity_mut(a).remove::<(ImageNode, StateFrames)>();
        }
        (None, None) => {}
    }
    let mut em = world.entity_mut(e);
    if let Some((text, font, color, layout, shadow)) = text {
        em.insert((text, font, color, layout));
        match shadow {
            Some(s) => em.insert(s),
            None => em.remove::<TextShadow>(),
        };
    }
    if let KindProps::Native(own) = &props.kind {
        world
            .resource_scope(|world, widgets: Mut<NativeWidgets>| widgets.widgets.get(kind.as_str()).map_or(Ok(()), |setup| setup(world, e, own)))
            .map_err(|err| format!("{kind}: {err}"))?;
    }
    Ok(())
}

fn image_node(world: &mut World, props: &p::ImageFields) -> Option<(ImageNode, Option<StateFrames>)> {
    let name = props.image.clone()?;
    let found = world.resource_scope(|world, mut cache: Mut<UiImageCache>| {
        world.resource_scope(|world, mut images: Mut<Assets<Image>>| {
            let art = world.get_resource::<UiArt>()?.0.as_ref()?;
            cache.get(art, &mut images, ImageKey(fnv1(&name.to_ascii_lowercase())))
        })
    });
    let Some((handle, size)) = found else {
        warn_once(world, format!("UI image {name:?} not found"));
        return None;
    };
    let size = size.as_vec2();
    let mut img = ImageNode::new(handle);
    img.image_mode = match props.mode {
        Some(ImageMode::Tile) => NodeImageMode::Tiled { tile_x: true, tile_y: true, stretch_value: 1.0 },
        Some(ImageMode::TileX) => NodeImageMode::Tiled { tile_x: true, tile_y: false, stretch_value: 1.0 },
        Some(ImageMode::TileY) => NodeImageMode::Tiled { tile_x: false, tile_y: true, stretch_value: 1.0 },
        Some(ImageMode::Auto) => NodeImageMode::Auto,
        Some(ImageMode::Slice) => {
            let r = props.slice.as_ref().and_then(style::rect).unwrap_or_default();
            let px = |v: Val| if let Val::Px(p) = v { p } else { 0.0 };
            NodeImageMode::Sliced(TextureSlicer {
                border: BorderRect { min_inset: Vec2::new(px(r.left), px(r.top)), max_inset: Vec2::new(px(r.right), px(r.bottom)) },
                ..default()
            })
        }
        Some(ImageMode::Stretch) | None => NodeImageMode::Stretch,
    };
    if let Some(c) = props.tint.as_ref().and_then(style::color) {
        img.color = c;
    }
    img.flip_x = props.flip_x == Some(true);
    img.flip_y = props.flip_y == Some(true);
    if let Some(r) = &props.rect {
        img.rect = Some(Rect::new(r.x, r.y, r.x + r.w, r.y + r.h));
    }
    let states = match props.states.as_deref() {
        Some(&[a, b, c, d]) => [a, b, c, d],
        _ => [0, 1, 2, 3],
    };
    let frames = props.frames.filter(|n| *n > 1).map(|count| StateFrames { count, size, fixed: props.frame, states });
    if let Some(f) = &frames {
        let frame = f.fixed.unwrap_or(f.states[1]).min(f.count - 1);
        img.rect = Some(strip_rect(f, frame));
    }
    Some((img, frames))
}

fn strip_rect(f: &StateFrames, frame: u32) -> Rect {
    let w = f.size.x / f.count as f32;
    Rect::new(w * frame as f32, 0.0, w * (frame + 1) as f32, f.size.y)
}

fn text_bundle(world: &mut World, props: &p::TextFields, wrap: Option<bool>) -> (Text, TextFont, TextColor, TextLayout, Option<TextShadow>) {
    let content = props.text.clone().unwrap_or_default();
    let cache = world.resource::<UiImageCache>();
    let art = world.resource::<UiArt>().0.as_ref();
    let id = match &props.style {
        Some(TextStyle::Id(n)) => Some(*n),
        Some(TextStyle::Name(name)) => art.and_then(|a| a.styles.iter().find(|(_, s)| s.name.eq_ignore_ascii_case(name)).map(|(id, _)| *id)),
        None => None,
    }
    .unwrap_or(1);
    let (mut font, css_color) = match art {
        Some(a) => (cache.text_font(a, id), a.style(id).and_then(|s| s.color)),
        None => (TextFont::default(), None),
    };
    font.font_size = match props.size {
        Some(px) => FontSize::Px(px),
        None => match font.font_size {
            FontSize::Px(px) => FontSize::Px(px * FONT_SCALE),
            other => other,
        },
    };
    if props.bold == Some(true) {
        font.weight = FontWeight::BOLD;
    }
    let color = props.color.as_ref().and_then(style::color).or(css_color.map(argb)).unwrap_or(Color::WHITE);
    let justify = match props.text_align {
        Some(TextAlign::Center) => Justify::Center,
        Some(TextAlign::Right) => Justify::Right,
        Some(TextAlign::Left) | None => Justify::Left,
    };
    let linebreak = if wrap == Some(false) { LineBreak::NoWrap } else { LineBreak::WordBoundary };
    let shadow_color = Color::srgba(0.0, 0.0, 0.0, 0.8);
    let shadow = match &props.shadow {
        Some(Shadow::On(true)) => Some(TextShadow { offset: Vec2::splat(1.0), color: shadow_color }),
        Some(Shadow::Custom { x, y, color }) => Some(TextShadow {
            offset: Vec2::new(x.unwrap_or(1.0), y.unwrap_or(1.0)),
            color: color.as_ref().and_then(style::color).unwrap_or(shadow_color),
        }),
        Some(Shadow::On(false)) | None => None,
    };
    (Text::new(content), font, TextColor(color), TextLayout { justify, linebreak }, shadow)
}

#[derive(Resource, Default)]
struct Warned(std::collections::HashSet<String>);

fn warn_once(world: &mut World, message: String) {
    let mut warned = world.get_resource_or_insert_with(Warned::default);
    if warned.0.insert(message.clone()) {
        warn!("{message}");
    }
}

/// Picks each strip's frame from its button: disabled, normal, hover or pressed.
fn state_frames(
    mouse: Res<ButtonInput<MouseButton>>,
    nodes: Query<(&LuaNode, Option<&Hovered>)>,
    parents: Query<&ChildOf>,
    mut images: Query<(Entity, &StateFrames, &mut ImageNode)>,
) {
    for (e, frames, mut image) in &mut images {
        let frame = frames.fixed.unwrap_or_else(|| {
            let mut at = Some(e);
            while let Some(cur) = at {
                if let Ok((node, hovered)) = nodes.get(cur)
                    && node.interactive
                {
                    let state = if node.disabled {
                        0
                    } else if let Some(f) = node.forced {
                        f
                    } else {
                        match (hovered.is_some_and(Hovered::get), mouse.pressed(MouseButton::Left)) {
                            (true, true) => 3,
                            (true, false) => 2,
                            _ => 1,
                        }
                    };
                    return frames.states[state as usize];
                }
                at = parents.get(cur).ok().map(ChildOf::parent);
            }
            frames.states[1]
        });
        let rect = Some(strip_rect(frames, frame.min(frames.count - 1)));
        if image.rect != rect {
            image.rect = rect;
        }
    }
}

/// Effective colours: authored ones times the product of `opacity` down the tree.
fn apply_opacity(
    roots: Query<Entity, (With<LuaNode>, Without<ChildOf>)>,
    children: Query<&Children>,
    mut nodes: Query<(&BaseColors, &mut BackgroundColor, Option<&mut BorderColor>, Option<&mut ImageNode>, Option<&mut TextColor>)>,
) {
    let mut stack: Vec<(Entity, f32)> = roots.iter().map(|e| (e, 1.0)).collect();
    while let Some((e, inherited)) = stack.pop() {
        let mut o = inherited;
        if let Ok((base, mut bg, border, image, text)) = nodes.get_mut(e) {
            o *= base.opacity;
            let fade = |c: Color| c.with_alpha(c.alpha() * o);
            bg.set_if_neq(BackgroundColor(fade(base.bg)));
            if let (Some(mut b), Some(c)) = (border, base.border) {
                b.set_if_neq(BorderColor::all(fade(c)));
            }
            if let (Some(mut i), Some(c)) = (image, base.image)
                && i.color != fade(c)
            {
                i.color = fade(c);
            }
            if let (Some(mut t), Some(c)) = (text, base.text) {
                t.set_if_neq(TextColor(fade(c)));
            }
        }
        if let Ok(kids) = children.get(e) {
            stack.extend(kids.iter().map(|k| (k, o)));
        }
    }
}

fn payload(position: Vec2, scale: f32, button: Option<PointerButton>) -> PointerEvent {
    let p = position / scale.max(f32::EPSILON);
    let button = button.map(|b| match b {
        PointerButton::Primary => p::PointerButton::Left,
        PointerButton::Secondary => p::PointerButton::Right,
        PointerButton::Middle => p::PointerButton::Middle,
    });
    PointerEvent { x: p.x, y: p.y, button }
}

fn on_click(mut ev: On<PointerClick>, nodes: Query<&LuaNode>, scale: Res<UiScale>, mut events: ResMut<UiEvents>) {
    let target = ev.event_target();
    let Ok(node) = nodes.get(target) else { return };
    let name = match ev.button {
        PointerButton::Primary => "click",
        PointerButton::Secondary => "right_click",
        PointerButton::Middle => return,
    };
    let mut wanted: Vec<&'static str> = vec![name];
    if name == "click" && ev.count == 2 {
        wanted.push("double_click");
    }
    let listened: Vec<_> = wanted.into_iter().filter(|w| node.listens(w)).collect();
    if listened.is_empty() {
        return;
    }
    ev.propagate(false);
    if node.disabled {
        return;
    }
    for w in listened {
        events.0.push((target, w, payload(ev.pointer.position, scale.0, Some(ev.button))));
    }
}

fn on_press(mut ev: On<PointerPress>, nodes: Query<&LuaNode>, scale: Res<UiScale>, mut events: ResMut<UiEvents>) {
    let target = ev.event_target();
    if let Ok(node) = nodes.get(target)
        && node.listens("press")
    {
        ev.propagate(false);
        if !node.disabled {
            events.0.push((target, "press", payload(ev.pointer.position, scale.0, Some(ev.button))));
        }
    }
}

fn on_release(mut ev: On<PointerRelease>, nodes: Query<&LuaNode>, scale: Res<UiScale>, mut events: ResMut<UiEvents>) {
    let target = ev.event_target();
    if let Ok(node) = nodes.get(target)
        && node.listens("release")
    {
        ev.propagate(false);
        if !node.disabled {
            events.0.push((target, "release", payload(ev.pointer.position, scale.0, Some(ev.button))));
        }
    }
}

fn on_enter(ev: On<PointerEnter>, nodes: Query<&LuaNode>, scale: Res<UiScale>, mut events: ResMut<UiEvents>) {
    let target = ev.event_target();
    if nodes.get(target).is_ok_and(|n| n.listens("hover")) {
        events.0.push((target, "hover", payload(ev.pointer.position, scale.0, None)));
    }
}

fn on_leave(ev: On<PointerLeave>, nodes: Query<&LuaNode>, scale: Res<UiScale>, mut events: ResMut<UiEvents>) {
    let target = ev.event_target();
    if nodes.get(target).is_ok_and(|n| n.listens("leave")) {
        events.0.push((target, "leave", payload(ev.pointer.position, scale.0, None)));
    }
}

/// Scenario support: sends `event` to the node named `name` as if the pointer did it, forcing
/// its state strips to hover (`hover`), pressed (`press`) or normal (`leave`, `release`).
/// Returns whether such a node exists.
pub fn simulate(world: &mut World, name: &str, event: &str) -> bool {
    let mut q = world.query::<(Entity, &mut LuaNode)>();
    let Some((entity, mut node)) = q.iter_mut(world).find(|(_, n)| n.name.as_deref() == Some(name)) else { return false };
    node.forced = match event {
        "hover" => Some(2),
        "press" => Some(3),
        "leave" => None,
        "release" | "click" => node.forced.map(|_| 2),
        _ => node.forced,
    };
    let listens = node.listens(event) && !(node.disabled && event_bit(event) & PRESSES != 0);
    if listens {
        let event: &'static str = EVENTS.iter().find(|e| **e == event).copied().unwrap_or("click");
        world.resource_mut::<UiEvents>().0.push((entity, event, PointerEvent { x: 0.0, y: 0.0, button: Some(p::PointerButton::Left) }));
    }
    true
}
