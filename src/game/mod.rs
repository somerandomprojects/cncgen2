//! The playable prototype: a skirmish on an original map with units driven by the game's own data.

pub use cnc_script::*;

use std::path::PathBuf;

use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::render::view::screenshot::save_to_disk;

use cnc_script::audio::GameAudioPlugin;
use cnc_script::lighting::LightingPlugin;
use cnc_script::loc::UiImages;
use cnc_script::team_material::TeamMaterialPlugin;
use cnc_script::terrain::TerrainMaterialPlugin;

const DEFAULT_LEVEL: &str = "levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks";

/// Configuration read from the environment.
pub struct Settings {
    pub data_dir: PathBuf,
    pub level: String,
    /// Take a screenshot to this path after warm-up, then exit.
    pub screenshot: Option<(PathBuf, u32)>,
    /// Render offscreen with no window and no audio: screenshot and script runs unless
    /// `CNC_SHOW_WINDOW` is set, or any run with `CNC_HEADLESS`.
    pub headless: bool,
    /// Step game time as fast as possible and render only when needed (see `pace`): headless
    /// runs unless `CNC_REALTIME` is set.
    pub accelerated: bool,
}

impl Settings {
    /// `CNC_DATA` (else `data_dir.txt` beside the exe), `CNC_LEVEL` (else the scenario's `--!level`), `CNC_SCREENSHOT`, `CNC_SCREENSHOT_FRAMES`
    /// (or `CNC_SCREENSHOT_SECS`), `CNC_SCRIPT`, `CNC_SHOW_WINDOW`, `CNC_HEADLESS`, `CNC_REALTIME`.
    pub fn from_env() -> Option<Settings> {
        let data_dir = std::env::var_os("CNC_DATA").map(PathBuf::from).or_else(data_dir_file)?;
        // A scenario may name the level it needs in a `--!level <path>` line.
        let scenario = std::env::var_os("CNC_SCRIPT").and_then(|p| std::fs::read_to_string(p).ok());
        let declared = scenario.as_deref().and_then(|s| mode::declared(s, "level")).map(str::to_owned);
        let level = std::env::var("CNC_LEVEL").ok().or(declared).unwrap_or_else(|| DEFAULT_LEVEL.to_owned());
        // Pipelines compile asynchronously; new material variants can take a few hundred frames.
        let frames = std::env::var("CNC_SCREENSHOT_FRAMES").ok().and_then(|f| f.parse().ok()).unwrap_or(400);
        let screenshot = std::env::var_os("CNC_SCREENSHOT").map(|p| (p.into(), frames));
        // Unattended runs (screenshots, scenario scripts) render offscreen unless asked not to.
        let unattended = screenshot.is_some() || std::env::var_os("CNC_SCRIPT").is_some();
        let headless = std::env::var_os("CNC_HEADLESS").is_some() || (unattended && std::env::var_os("CNC_SHOW_WINDOW").is_none());
        let accelerated = headless && std::env::var_os("CNC_REALTIME").is_none();
        Some(Settings { data_dir, level, screenshot, headless, accelerated })
    }
}

fn data_dir_file() -> Option<PathBuf> {
    let file = std::env::current_exe().ok()?.with_file_name("data_dir.txt");
    let text = std::fs::read_to_string(file).ok()?;
    text.lines().map(str::trim).find(|l| !l.is_empty()).map(PathBuf::from)
}

pub fn run(settings: Settings) -> anyhow::Result<()> {
    let launched = std::time::Instant::now();
    // Decoded data is cached on disk between runs of the same build on the same game data.
    cnc_script::cache::set_global(cnc_script::cache::Cache::open(&settings.data_dir));
    let (data, nav, level) = GameData::load(&settings.data_dir, &settings.level)?;
    let ui = UiImages::from_data_dir(&settings.data_dir).map_err(|e| e.context("indexing UI images"))?;
    let lighting = lighting::load(&data.archive, &settings.level).map_err(|e| e.context("loading level lighting"))?;

    let mut app = App::new();
    app.insert_resource(data)
        .insert_resource(ViewData { level, ui, lighting, data_dir: settings.data_dir.clone() })
        .insert_resource(nav)
        .add_plugins(default_plugins(settings.headless))
        // The match keeps running at full rate in the background (Bevy's default drops to
        // low-power updates when unfocused); see `background_present_mode` for the vsync side.
        .insert_resource(bevy::winit::WinitSettings {
            focused_mode: bevy::winit::UpdateMode::Continuous,
            unfocused_mode: bevy::winit::UpdateMode::reactive(std::time::Duration::from_secs_f64(1.0 / 60.0)),
        })
        .add_systems(Update, background_present_mode)
        .add_plugins((TeamMaterialPlugin, TerrainMaterialPlugin, GameAudioPlugin, LightingPlugin))
        .add_plugins((cnc_sim::plugin, cnc_view::plugin, script::plugin, mode::plugin));
    // CNC_DIAG=1 logs frame times every second and how long the first frame took to arrive.
    if std::env::var_os("CNC_DIAG").is_some() {
        app.add_plugins((bevy::diagnostic::FrameTimeDiagnosticsPlugin::default(), bevy::diagnostic::LogDiagnosticsPlugin::default())).add_systems(
            Last,
            move |mut done: Local<bool>| {
                if !std::mem::replace(&mut *done, true) {
                    info!("first frame {:.0} ms after launch", launched.elapsed().as_secs_f64() * 1000.0);
                }
            },
        );
    }
    if let Some((path, frames)) = settings.screenshot {
        let mut secs: Vec<f32> =
            std::env::var("CNC_SCREENSHOT_SECS").map(|s| s.split(',').filter_map(|t| t.trim().parse().ok()).collect()).unwrap_or_default();
        secs.sort_by(f32::total_cmp);
        app.insert_resource(ScreenshotAfter { path, frames, pending: secs.into(), many: false, settle: None })
            .add_systems(Update, screenshot_and_exit);
    }
    if settings.headless {
        let size = window_size().unwrap_or(UVec2::new(1600, 900));
        app.add_plugins(bevy::app::ScheduleRunnerPlugin::run_loop(std::time::Duration::ZERO)).add_systems(
            PreStartup,
            move |mut commands: Commands, mut images: ResMut<Assets<Image>>| {
                let image = Image::new_target_texture(size.x, size.y, TextureFormat::Rgba8UnormSrgb, None);
                commands.insert_resource(ScreenTarget(Some(images.add(image))));
            },
        );
    } else {
        app.insert_resource(ScreenTarget(None));
    }
    // Last: in accelerated runs it replaces the schedule runner.
    pace::plugin(&mut app, settings.accelerated);
    // Failures (a script or UI error in an unattended run) end the process with their code.
    if let AppExit::Error(code) = app.run() {
        std::process::exit(code.get().into());
    }
    Ok(())
}

/// Bevy's plugins; headless runs drop the window, its event loop and audio output.
fn default_plugins(headless: bool) -> bevy::app::PluginGroupBuilder {
    if headless {
        DefaultPlugins
            .set(WindowPlugin {
                primary_window: None,
                exit_condition: bevy::window::ExitCondition::DontExit,
                close_when_requested: false,
                ..default()
            })
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
    } else {
        DefaultPlugins.set(WindowPlugin { primary_window: Some(window_config()), ..default() }).build()
    }
}

/// Windows throttles vsync presentation of background windows to a few fps, so an unfocused
/// window presents without vsync, capped at 60 Hz by the unfocused update mode.
fn background_present_mode(mut focus: MessageReader<bevy::window::WindowFocused>, mut windows: Query<&mut Window>) {
    use bevy::window::PresentMode;
    let forced = std::env::var_os("CNC_NO_VSYNC").is_some() || std::env::var_os("CNC_SCREENSHOT").is_some();
    for event in focus.read() {
        let Ok(mut window) = windows.get_mut(event.window) else { continue };
        let mode = if event.focused && !forced { PresentMode::AutoVsync } else { PresentMode::AutoNoVsync };
        if window.present_mode != mode {
            window.present_mode = mode;
        }
    }
}

/// `CNC_WINDOW=WxH` sets the window size (with a fixed scale factor, for reproducible screenshots).
fn window_config() -> Window {
    let mut window = Window { title: "C&C prototype (Bevy)".into(), ..default() };
    // Windows throttles vsync presentation of background windows to a few fps, which stalls
    // unattended runs (screenshots, demos); CNC_NO_VSYNC or CNC_SCREENSHOT presents without vsync.
    if std::env::var_os("CNC_NO_VSYNC").is_some() || std::env::var_os("CNC_SCREENSHOT").is_some() {
        window.present_mode = bevy::window::PresentMode::AutoNoVsync;
    }
    if let Some(size) = window_size() {
        window.resolution = bevy::window::WindowResolution::new(size.x, size.y).with_scale_factor_override(1.0);
    }
    window
}

/// `CNC_WINDOW=WxH`.
fn window_size() -> Option<UVec2> {
    let spec = std::env::var("CNC_WINDOW").ok()?;
    let v: Vec<u32> = spec.split('x').filter_map(|p| p.parse().ok()).collect();
    match v[..] {
        [w, h] => Some(UVec2::new(w, h)),
        _ => None,
    }
}

#[derive(Resource)]
struct ScreenshotAfter {
    path: PathBuf,
    /// Frames to warm up before a single frame-counted shot (no `CNC_SCREENSHOT_SECS`).
    frames: u32,
    /// `CNC_SCREENSHOT_SECS=t1,t2,...`: game times to capture at, in order. With more than one,
    /// each file gets a `_<t>` suffix so one run captures a whole sequence.
    pending: std::collections::VecDeque<f32>,
    many: bool,
    /// Frames left before the run exits after the last capture (screenshots save asynchronously).
    settle: Option<u32>,
}

fn screenshot_and_exit(
    mut commands: Commands,
    time: Res<Time>,
    target: Res<ScreenTarget>,
    mut shot: ResMut<ScreenshotAfter>,
    mut pace: ResMut<pace::Pace>,
    mut exit: MessageWriter<AppExit>,
) {
    if let Some(left) = &mut shot.settle {
        pace.hold(1);
        *left = left.saturating_sub(1);
        if *left == 0 {
            exit.write(AppExit::Success);
        }
        return;
    }
    let path = if shot.pending.is_empty() {
        shot.frames = shot.frames.saturating_sub(1);
        if shot.frames > 0 || !pace.capture_ready() {
            return;
        }
        shot.path.clone()
    } else {
        shot.many |= shot.pending.len() > 1;
        if time.elapsed_secs() < shot.pending[0] || !pace.capture_ready() {
            return;
        }
        let t = shot.pending.pop_front().unwrap_or_default();
        if shot.many {
            let stem = shot.path.file_stem().unwrap_or_default().to_string_lossy();
            let ext = shot.path.extension().map_or("png".into(), |e| e.to_string_lossy());
            shot.path.with_file_name(format!("{stem}_{t}.{ext}"))
        } else {
            shot.path.clone()
        }
    };
    commands.spawn(target.screenshot()).observe(save_to_disk(path));
    if shot.pending.is_empty() {
        shot.settle = Some(30);
    }
}
