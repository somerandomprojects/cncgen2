//! Compares the original UTFWin layouts with the Luau UI (`ui/`), which it mounts with sample
//! bindings. Renders offscreen (no window, no audio); pass `CNC_SCREENSHOT` to save a capture.
//!
//! Env:
//! - `CNC_DATA`: game `Data` directory (layouts/images/fonts are read from its sibling `UTFWinAssets`).
//! - `CNC_LAYOUT`: layout name (default `bottomBarUI`); `list` prints all layouts.
//! - `CNC_UI_MODE`: `reference` (original rects), `flex` (the Luau UI), `overlay` (both: reference
//!   translucent + cyan outlines, Luau nodes with a `tag` magenta), `diff` (pixel difference
//!   image) or `dump` (prints every window's rect, art, text style and string, then exits).
//! - `CNC_UI_HIDDEN=1`: also draw windows the game shows only at runtime.
//! - `CNC_UI_PANEL`: sample selection: `single`, `multi`, `queue`, `none` or `pause`. End screen
//!   layouts (`EUGameVictory`, ...) show the Luau end screen.
//! - `CNC_UI_DIR`: the Luau UI to mount in `flex`/`overlay` modes (default `ui/`).
//! - `CNC_WINDOW=WxH` (default 1200x900), `CNC_SCREENSHOT=<png>` (saves and exits).
//! - `CNC_UI_FILL=1`: scale by window height like the game, instead of fitting a 1600×1200 box, to
//!   check behaviour at other aspect ratios.
//!
//! After layout it prints, per tagged Luau node, the difference between its computed rect and the
//! original window rect (reference pixels).

use std::path::PathBuf;

use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured, save_to_disk};
use cnc_luaui::host::{LuaNode, LuaUiConfig, LuaUiPlugin, LuaUiSystems, NativeWidgets, UiArt, UiBindings, UiStrings};
use cnc_view::hud_api::{self as api, Action, IconVariant, MinimapFields, UnitIconFields};
use rts_proto::fb::Archive;
use rts_proto::loc::Strings;
use rts_proto::ui::layout::{Layout, UiAssets};
use rts_proto::ui::reference::{LayoutTag, ReferenceNode, Spawner, UiImageCache, reference_root};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Reference,
    Flex,
    Overlay,
    Diff,
}

#[derive(Resource)]
struct Harness {
    assets: UiAssets,
    strings: Option<Strings>,
    layout: Layout,
    mode: Mode,
    show_hidden: bool,
    panel: String,
    size: Vec2,
    screenshot: Option<PathBuf>,
    frame: u32,
    /// Diff mode: reference capture, then flex capture.
    captures: Vec<Image>,
}

/// Flex-built nodes (as opposed to `ReferenceNode`s).
#[derive(Component)]
struct FlexRoot;

type AnyRoot = Or<(With<ReferenceNode>, With<FlexRoot>)>;

fn main() -> anyhow::Result<()> {
    let data = std::env::var_os("CNC_DATA").map(PathBuf::from).expect("set CNC_DATA to the game's Data directory");
    let assets = UiAssets::from_data_dir(&data)?;
    let name = std::env::var("CNC_LAYOUT").unwrap_or_else(|_| "bottomBarUI".into());
    if name == "list" || name == "all" {
        let (mut ok, mut windows) = (0, 0);
        for l in assets.layout_names() {
            match assets.load_layout(l) {
                Ok(layout) => {
                    ok += 1;
                    let mut rects = Vec::new();
                    if let Some(root) = layout.root() {
                        root.rects(Vec2::ZERO, Rect::default(), &mut rects, "");
                    }
                    windows += rects.len();
                    println!("{l}: {} windows", rects.len());
                }
                Err(e) => println!("{l}: ERROR {e:#}"),
            }
        }
        println!("parsed {ok}/{} layouts, {windows} windows", assets.layout_names().len());
        return Ok(());
    }
    let layout = assets.load_layout(&name)?;
    let strings = Archive::open(&data).and_then(|a| Strings::load(&a, "en")).ok();
    let strings_for_ui = strings.clone().unwrap_or_else(|| panic!("the harness needs the game's strings"));
    if std::env::var("CNC_UI_MODE").as_deref() == Ok("dump") {
        if let Some(root) = layout.root() {
            dump(&assets, strings.as_ref(), root, Vec2::ZERO, 0);
        }
        return Ok(());
    }
    let mode = match std::env::var("CNC_UI_MODE").as_deref() {
        Ok("flex") => Mode::Flex,
        Ok("overlay") => Mode::Overlay,
        Ok("diff") => Mode::Diff,
        _ => Mode::Reference,
    };
    let root = layout.root().expect("empty layout");
    let size = if root.area.size() == Vec2::ZERO { rts_proto::ui::layout::REFERENCE_SIZE } else { root.area.size() };
    let window: Vec<u32> = std::env::var("CNC_WINDOW").unwrap_or_else(|_| "1200x900".into()).split('x').filter_map(|v| v.parse().ok()).collect();
    let (w, h) = (window.first().copied().unwrap_or(1200), window.get(1).copied().unwrap_or(900));

    App::new()
        // Offscreen, with no window and no audio device: the harness only takes captures.
        .add_plugins(
            DefaultPlugins
                .set(WindowPlugin {
                    primary_window: None,
                    exit_condition: bevy::window::ExitCondition::DontExit,
                    close_when_requested: false,
                    ..default()
                })
                .disable::<bevy::winit::WinitPlugin>()
                .disable::<bevy::audio::AudioPlugin>(),
        )
        .add_plugins(bevy::app::ScheduleRunnerPlugin::run_loop(std::time::Duration::ZERO))
        .insert_resource(Target(UVec2::new(w, h), None))
        .insert_resource(ClearColor(Color::srgb(0.25, 0.3, 0.25)))
        .insert_resource(UiScale(if std::env::var_os("CNC_UI_FILL").is_some() {
            h as f32 / size.y
        } else {
            (w as f32 / size.x).min(h as f32 / size.y)
        }))
        .init_resource::<UiImageCache>()
        .insert_resource(Harness {
            assets,
            strings,
            layout,
            mode,
            show_hidden: std::env::var_os("CNC_UI_HIDDEN").is_some(),
            panel: std::env::var("CNC_UI_PANEL").unwrap_or_else(|_| "single".into()),
            size,
            screenshot: std::env::var_os("CNC_SCREENSHOT").map(PathBuf::from),
            frame: 0,
            captures: Vec::new(),
        })
        .insert_resource(UiStrings(strings_for_ui))
        .add_plugins(LuaUiPlugin::<Action>::new(LuaUiConfig {
            dir: std::env::var_os("CNC_UI_DIR").map_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"), PathBuf::from),
            entry: "hud".into(),
            data_dir: data.clone(),
            exit_on_error: false,
            hot_reload: true,
        }))
        .add_systems(Startup, setup)
        .add_systems(Update, (drive, feed_flex.before(LuaUiSystems)))
        .run();
    Ok(())
}

/// The offscreen image everything renders to, and its size.
#[derive(Resource)]
struct Target(UVec2, Option<Handle<Image>>);

impl Target {
    fn screenshot(&self) -> Screenshot {
        Screenshot::image(self.1.clone().expect("render target"))
    }
}

fn setup(
    mut commands: Commands,
    mut target: ResMut<Target>,
    mut harness: ResMut<Harness>,
    mut cache: ResMut<UiImageCache>,
    mut images: ResMut<Assets<Image>>,
    mut fonts: ResMut<Assets<Font>>,
) {
    let size = target.0;
    let image = images.add(Image::new_target_texture(size.x, size.y, bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb, None));
    target.1 = Some(image.clone());
    commands.spawn((Camera2d, bevy::camera::RenderTarget::Image(image.into()), IsDefaultUiCamera));
    cache.load_fonts(&harness.assets, &mut fonts);
    let mode = harness.mode;
    match mode {
        Mode::Reference | Mode::Diff => spawn_reference(&mut commands, &mut harness, &mut cache, &mut images, Color::WHITE, false),
        Mode::Flex => spawn_flex(&mut commands, &harness, false),
        Mode::Overlay => {
            spawn_flex(&mut commands, &harness, true);
            spawn_reference(&mut commands, &mut harness, &mut cache, &mut images, Color::srgba(1.0, 1.0, 1.0, 0.45), true);
        }
    }
}

fn spawn_reference(commands: &mut Commands, harness: &mut Harness, cache: &mut UiImageCache, images: &mut Assets<Image>, tint: Color, outline: bool) {
    let root = reference_root(commands, harness.size);
    let window = harness.layout.root().unwrap().clone();
    let mut spawner = Spawner { assets: &harness.assets, strings: harness.strings.as_ref(), cache, images, show_hidden: harness.show_hidden, tint };
    spawner.spawn(commands, &window, root, "");
    if outline {
        commands.queue(|world: &mut World| {
            let tagged: Vec<Entity> = world.query_filtered::<Entity, (With<LayoutTag>, With<ReferenceNode>)>().iter(world).collect();
            for e in tagged {
                world.entity_mut(e).insert(Outline::new(Val::Px(1.0), Val::ZERO, Color::srgb(0.0, 1.0, 1.0)));
            }
        });
    }
}

/// Sample bindings so every part of the HUD has something to show; `unit` fields are art names
/// here (the harness has no unit catalog), which its `unit_icon` widget draws directly.
fn demo_bindings(bindings: &mut UiBindings, panel: &str, layout: &str) {
    let unit = |def: &str, name: &str, cost: i64| api::BuildOption {
        kind: api::OptionKind::Unit,
        unit: Some(def.into()),
        icon: None,
        name: name.into(),
        description: "Mid-range cannon tank. Strong against vehicles.".into(),
        cost: Some(cost),
        time: Some(18.0),
        power: None,
        mana: None,
        queued: 0,
        progress: None,
        enabled: true,
        locked: false,
        reason: None,
        state: None,
        scope: None,
        occupants: None,
        capacity: None,
    };
    let mut options = vec![
        unit("EU_MediumCannonTank", "Medium Tank", 900),
        unit("EU_HeavyRailgunTank", "Railgun Tank", 1000),
        unit("EU_LightReconVehicle", "Recon Vehicle", 500),
        unit("EU_MediumRocketVehicle", "Rocket Vehicle", 800),
        unit("EU_Harvester", "Harvester", 600),
        unit("EU_APC", "APC", 700),
        unit("EU_HeavyLaserTank", "Laser Tank", 1500),
    ];
    options[1].queued = 2;
    options[6].enabled = false;
    options[6].locked = true;
    options[6].reason = Some("Requires an upgrade".into());
    let entry = |unit: &str, index: u32| api::QueueEntry { unit: unit.into(), index, icon: None };
    let queue = vec![entry("EU_HeavyRailgunTank", 0), entry("EU_HeavyRailgunTank", 1), entry("EU_APC", 2)];
    let production = api::ProductionPanel {
        id: 7,
        def: "ES_WarFactory".into(),
        name: "War Factory".into(),
        mode: api::ProductionMode::Enqueue,
        options,
        queue: if panel == "queue" { queue } else { Vec::new() },
        progress: Some(0.4),
    };
    let card = |id: u64, def: &str, name: &str, hp: f32, max_hp: f32, structure: bool| api::UnitCard {
        id,
        def: def.into(),
        name: name.into(),
        hp,
        max_hp,
        structure,
        building: None,
        contents: None,
        capacity: None,
    };
    let tank = |id: u64, hp: f32| card(id, "EU_MediumCannonTank", "Medium Tank", hp, 800.0, false);
    let selection = match panel {
        "multi" => api::Selection::Multi { units: (0..7).map(|i| tank(10 + i, 800.0 - i as f32 * 90.0)).collect() },
        "none" => api::Selection::None,
        "queue" => api::Selection::Single { unit: card(7, "ES_WarFactory", "War Factory", 3000.0, 3000.0, true), tunnel: None },
        _ => api::Selection::Single { unit: tank(10, 560.0), tunnel: None },
    };
    let lower = layout.to_ascii_lowercase();
    let outcome = if lower.ends_with("gamevictory") || lower.ends_with("gamedefeat") {
        let faction = match lower.split("game").next() {
            Some("apa") => api::FactionCode::Apa,
            Some("gla") => api::FactionCode::Gla,
            _ => api::FactionCode::Eu,
        };
        api::Outcome {
            phase: api::Phase::End,
            result: Some(api::MatchResult {
                victory: lower.ends_with("victory"),
                draw: false,
                faction,
                time: "12:34".into(),
                sides: vec!["You (EU)".into(), "Enemy (GLA)".into()],
                colors: vec!["#5f6ad6".into(), "#b82c2d".into()],
                rows: Vec::new(),
            }),
        }
    } else {
        api::Outcome { phase: api::Phase::Playing, result: None }
    };
    let power = |i: u32, icon: &str, ready: bool, cooldown: f32| api::PowerSlot {
        index: i,
        name: icon.into(),
        description: String::new(),
        icon: Some(icon.into()),
        icon_disabled: Some(format!("{icon}_bw")),
        ready,
        cooldown,
        recharge: 120.0,
        rank: 1,
        superweapon: false,
        reason: None,
        targeting: false,
    };
    bindings.set(api::Screen { w: 1600.0, h: 1200.0 });
    bindings.set(api::Credits(12500));
    bindings.set(api::Power { used: 30, produced: 110, low: false });
    bindings.set(api::General { rank: 3, xp: 10, progress: 0.4, portrait: Some("AG_UrbanConbat_01_UP".into()), faction: api::FactionCode::Eu });
    bindings.set(api::Clock(507.0));
    bindings.set(api::Paused(panel == "pause"));
    bindings.set(api::Hint(None));
    let side = |portrait: &str, faction, rank, superweapon, color: &str| api::TeamSide {
        portrait: Some(portrait.into()),
        faction,
        rank,
        superweapon,
        color: color.into(),
        defeated: false,
    };
    bindings.set(api::Teams {
        allies: vec![side("EG_Basic_01", api::FactionCode::Eu, 3, Some(95.0), "#5f6ad6")],
        enemies: vec![side("GG_Basic_01", api::FactionCode::Gla, 1, None, "#b82c2d")],
    });
    bindings.set(api::Groups(
        (0..10).map(|i| api::Group { index: i, count: if i < 3 { i + 2 } else { 0 }, def: (i < 3).then(|| "EU_MediumCannonTank".into()) }).collect(),
    ));
    bindings.set(api::Strikes(Vec::new()));
    bindings.set(api::Idle(Some(api::IdleBuilders { count: 1, def: "EU_ConstructionUnit".into() })));
    bindings.set(selection);
    bindings.set(api::Production((panel != "none" && panel != "multi").then_some(production)));
    bindings.set(api::Producers(vec![
        api::Producer { id: 7, def: "ES_WarFactory".into(), queued: 3, progress: Some(0.4), selected: true },
        api::Producer { id: 8, def: "ES_Barracks".into(), queued: 0, progress: None, selected: false },
    ]));
    bindings.set(api::Powers(vec![power(0, "AirRaid", true, 0.0), power(1, "Bulwark", false, 74.0)]));
    bindings.set(outcome);
}

/// The harness's stand-in for the game's `unit_icon` widget: `unit` names the art directly.
fn harness_unit_icon(world: &mut World, e: Entity, props: &UnitIconFields) {
    let unit = props.unit.as_str();
    let name = match props.variant.unwrap_or(IconVariant::Build) {
        IconVariant::Selection => format!("SB_{unit}"),
        IconVariant::Production => format!("PB_{unit}"),
        IconVariant::Group => format!("CtrlGroup_{unit}"),
        IconVariant::Portrait => format!("{unit}_Portrait"),
        IconVariant::BuildInactive => format!("{unit}_In"),
        IconVariant::Build | IconVariant::Idle => unit.to_owned(),
    };
    let handle = world.resource_scope(|world, mut cache: Mut<UiImageCache>| {
        world.resource_scope(|world, mut images: Mut<Assets<Image>>| {
            let art = world.resource::<UiArt>().0.as_ref()?;
            cache.by_name(art, &mut images, &name).or_else(|| cache.by_name(art, &mut images, unit))
        })
    });
    if let Some(h) = handle {
        world.entity_mut(e).insert(ImageNode { image_mode: NodeImageMode::Stretch, ..ImageNode::new(h) });
    }
}

fn harness_minimap(world: &mut World, e: Entity, _: &MinimapFields) {
    world.entity_mut(e).insert(BackgroundColor(Color::srgb(0.12, 0.13, 0.1)));
}

fn spawn_flex(commands: &mut Commands, harness: &Harness, outline: bool) {
    let _ = harness;
    commands.queue(|world: &mut World| {
        world.resource_mut::<NativeWidgets>().extend(api::native_widgets(harness_unit_icon, harness_minimap));
    });
    if outline {
        commands.queue(|world: &mut World| {
            world.insert_resource(OutlineFlex);
        });
    }
}

#[derive(Resource)]
struct OutlineFlex;

/// Keeps the demo bindings published and outlines tagged flex nodes in overlay mode.
fn feed_flex(
    harness: Res<Harness>,
    mut bindings: ResMut<UiBindings>,
    outline: Option<Res<OutlineFlex>>,
    mut commands: Commands,
    tagged: Query<Entity, (With<LayoutTag>, Without<ReferenceNode>, Without<Outline>)>,
) {
    demo_bindings(&mut bindings, &harness.panel, &harness.layout.name);
    if outline.is_some() {
        for e in &tagged {
            commands.entity(e).insert(Outline::new(Val::Px(1.0), Val::ZERO, Color::srgb(1.0, 0.0, 1.0)));
        }
    }
}

/// Logical (reference px) rect of a laid-out node.
fn node_rect(node: &ComputedNode, tf: &UiGlobalTransform) -> Rect {
    let inv = node.inverse_scale_factor;
    let size = node.size * inv;
    let center = tf.translation * inv;
    Rect::from_center_size(center, size)
}

fn report(harness: &Harness, nodes: &Query<(&LayoutTag, &ComputedNode, &UiGlobalTransform, Has<ReferenceNode>)>) {
    let mut reference = Vec::new();
    let root = harness.layout.root().unwrap();
    root.rects(Vec2::ZERO, Rect::from_corners(Vec2::ZERO, harness.size), &mut reference, "");
    let mut errors = Vec::new();
    for (tag, node, tf, is_reference) in nodes {
        if is_reference {
            continue;
        }
        let Some((_, want, _)) = reference.iter().find(|(p, ..)| *p == tag.0) else {
            println!("  unmatched flex tag {}", tag.0);
            continue;
        };
        let got = node_rect(node, tf);
        let err = (got.min - want.min).abs().max((got.max - want.max).abs()).max_element();
        errors.push((err, tag.0.clone(), got, *want));
    }
    if errors.is_empty() {
        return;
    }
    errors.sort_by(|a, b| b.0.total_cmp(&a.0));
    println!("rect error (reference px) for {} elements of {}:", errors.len(), harness.layout.name);
    for (err, tag, got, want) in errors.iter().take(15) {
        println!(
            "  {err:6.2}  {tag}\n          flex ({:.1},{:.1})-({:.1},{:.1})  original ({:.1},{:.1})-({:.1},{:.1})",
            got.min.x, got.min.y, got.max.x, got.max.y, want.min.x, want.min.y, want.max.x, want.max.y
        );
    }
    let n = errors.len() as f32;
    let mean = errors.iter().map(|e| e.0).sum::<f32>() / n;
    let within = errors.iter().filter(|e| e.0 <= 2.0).count();
    println!("summary: max {:.2} px, mean {:.2} px, {}/{} within 2 px", errors[0].0, mean, within, errors.len());
}

fn drive(
    mut commands: Commands,
    target: Res<Target>,
    mut harness: ResMut<Harness>,
    nodes: Query<(&LayoutTag, &ComputedNode, &UiGlobalTransform, Has<ReferenceNode>)>,
    roots: Query<Entity, AnyRoot>,
    lua_roots: Query<Entity, (With<LuaNode>, Without<ChildOf>)>,
    pending: Query<(), With<Screenshot>>,
    mut exit: MessageWriter<AppExit>,
) {
    harness.frame += 1;
    // Diff mode captures the reference first, with the Luau UI hidden.
    if harness.mode == Mode::Diff && harness.frame < 5 {
        for e in &lua_roots {
            commands.entity(e).insert(Visibility::Hidden);
        }
    }
    const SETTLE: u32 = 20;
    if harness.frame == SETTLE {
        report(&harness, &nodes);
    }
    if harness.mode == Mode::Diff {
        // Reference capture at SETTLE, then rebuild as flex and capture again.
        match harness.frame {
            f if f == SETTLE => {
                commands
                    .spawn(target.screenshot())
                    .observe(|shot: On<ScreenshotCaptured>, mut h: ResMut<Harness>| h.captures.push(shot.image.clone()));
            }
            f if f == SETTLE + 5 => {
                for e in &roots {
                    if let Ok(mut ec) = commands.get_entity(e) {
                        ec.despawn();
                    }
                }
                for e in &lua_roots {
                    commands.entity(e).insert(Visibility::Inherited);
                }
            }
            f if f == 2 * SETTLE + 5 => {
                report(&harness, &nodes);
                commands
                    .spawn(target.screenshot())
                    .observe(|shot: On<ScreenshotCaptured>, mut h: ResMut<Harness>| h.captures.push(shot.image.clone()));
            }
            f if f == 2 * SETTLE + 15 => {
                if let [a, b] = &harness.captures[..] {
                    let (diff, changed, mean) = pixel_diff(a, b);
                    println!("pixel diff: {:.2}% pixels differ (>24/255), mean abs error {mean:.2}", changed * 100.0);
                    if let Some(path) = &harness.screenshot
                        && let Ok(img) = diff.try_into_dynamic()
                    {
                        let _ = img.to_rgba8().save(path);
                    }
                }
                exit.write(AppExit::Success);
            }
            _ => {}
        }
        return;
    }
    if let Some(path) = harness.screenshot.clone() {
        if harness.frame == SETTLE + 10 {
            commands.spawn(target.screenshot()).observe(save_to_disk(path));
        }
        // Headless frames are fast: exit once the capture has been taken (its entity is
        // despawned) and saved, not after a fixed frame count; give up after a long while.
        if harness.frame > SETTLE + 20 && (pending.is_empty() || harness.frame > SETTLE + 5000) {
            exit.write(AppExit::Success);
        }
    }
}

/// Per-pixel absolute difference, amplified ×4 for visibility.
fn pixel_diff(a: &Image, b: &Image) -> (Image, f32, f32) {
    let (da, db) = (a.data.as_deref().unwrap_or(&[]), b.data.as_deref().unwrap_or(&[]));
    let mut out = a.clone();
    let mut changed = 0usize;
    let mut total = 0u64;
    let data = out.data.as_mut().expect("screenshot data");
    for (i, px) in data.chunks_exact_mut(4).enumerate() {
        let (pa, pb) = (&da[i * 4..i * 4 + 4], &db[i * 4..i * 4 + 4]);
        let d: Vec<u8> = (0..3).map(|c| pa[c].abs_diff(pb[c])).collect();
        let m = *d.iter().max().unwrap();
        total += m as u64;
        if m > 24 {
            changed += 1;
        }
        for c in 0..3 {
            px[c] = d[c].saturating_mul(4);
        }
        px[3] = 255;
    }
    let n = (data.len() / 4).max(1) as f32;
    (out, changed as f32 / n, total as f32 / n)
}

/// `CNC_UI_MODE=dump`: every window with its absolute rect, art, fill, text style and string.
fn dump(assets: &UiAssets, strings: Option<&Strings>, w: &rts_proto::ui::layout::Window, origin: Vec2, depth: usize) {
    use rts_proto::ui::layout::Drawable;
    let rect = w.resolve(origin, Rect::from_corners(origin, origin + REFERENCE));
    let name = |k: rts_proto::ui::layout::ImageKey| {
        assets.image_path(k).and_then(|p| p.file_stem()).map_or_else(|| format!("{:08x}", k.0), |s| s.to_string_lossy().into_owned())
    };
    let art: Vec<String> = w
        .drawables
        .iter()
        .map(|d| match d {
            Drawable::Image { image, halign, valign, tiled } => {
                format!("img:{}{}{}", name(*image), if *tiled { " tiled" } else { "" }, format_args!(" {halign:?}/{valign:?}"))
            }
            Drawable::ButtonStates { image } => format!("states:{}", name(*image)),
            Drawable::ImageButton { overlay, background } => format!("imgbtn:{:?}/{:?}", overlay.map(name), background.map(name)),
            Drawable::Frame { color, border } => format!("frame:{:08x} {border:?}", color.0),
            Drawable::ProgressBar { fill, background } => format!("progress:{:08x}/{:08x}", fill.0, background.0),
            Drawable::Other(o) => format!("other:{o}"),
        })
        .collect();
    let text = w.text.as_ref().map(|t| {
        let style = assets.styles.get(&t.style).map_or(String::from("?"), |s| s.name.clone());
        let content = t
            .string_id
            .as_deref()
            .and_then(|id| strings.and_then(|s| s.get(id)).map(|s| format!("{id}={s:?}")))
            .or(t.caption.clone().map(|c| format!("{c:?}")));
        format!(" text[{style}({}) {:08x} {:?}/{:?} {}]", t.style, t.color.0, t.halign, t.valign, content.unwrap_or_default())
    });
    println!(
        "{}{} <{}> {:.1},{:.1} {:.1}x{:.1}{}{} {} procs{:?}",
        "  ".repeat(depth),
        w.label(),
        w.class,
        rect.min.x,
        rect.min.y,
        rect.width(),
        rect.height(),
        if w.visible() { "" } else { " HIDDEN" },
        if w.fill.0 != 0 { format!(" fill:{:08x}", w.fill.0) } else { String::new() },
        art.join(" "),
        w.procs,
    );
    if let Some(t) = text {
        println!("{}  {t}", "  ".repeat(depth));
    }
    for c in &w.children {
        dump(assets, strings, c, rect.min, depth + 1);
    }
}

const REFERENCE: Vec2 = Vec2::new(1600.0, 1200.0);
