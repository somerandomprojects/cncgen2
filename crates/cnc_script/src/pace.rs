//! Headless pacing. Unattended runs advance the game one simulation tick ([`STEP`]) per app update
//! as fast as the CPU allows, instead of following the wall clock, and draw only every
//! [`RENDER_EVERY`]th update: in between, the app runs just its main schedule, with no extraction
//! to the render world and no rendering. One tick an update, never more, keeps a scripted run the
//! same run after run: the script sees every tick, so its orders land on the same ticks however
//! long each one took to simulate. Anything that needs a correct picture [`hold`](Pace::hold)s drawing on. A
//! capture first lets the picture settle (see [`Pace::capture_ready`]) with game time stopped, so
//! it shows the moment it was asked for. `CNC_REALTIME=1` turns this off; windowed runs never
//! use it.
//!
//! `Time<Real>` follows the same steps (see `TimeUpdateStrategy::ManualDuration`), so the systems
//! that read it (cursor animation, camera easing, UI hot-reload polling) see one step per frame.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bevy::app::{PluginsState, SubApps};
use bevy::ecs::message::{MessageRegistry, ShouldUpdateMessages};
use bevy::prelude::*;
use bevy::render::render_resource::PipelineCache;
use bevy::render::view::screenshot::Screenshot;
use bevy::render::{Render, RenderApp, RenderSystems};
use bevy::time::TimeUpdateStrategy;

/// Game (and `Time<Real>`) seconds per update in accelerated runs: one simulation tick.
pub const STEP: Duration = cnc_view::TICK;
/// Steps between drawn ones while nothing holds drawing on; keeps assets and pipelines moving
/// into the render world.
const RENDER_EVERY: u64 = 8;
/// Consecutive drawn steps before a capture: temporal effects (exposure, ambient occlusion,
/// anti-aliasing history) catch up.
pub const SETTLE_FRAMES: u32 = 8;
/// Drawn steps after which a capture stops waiting for pipelines that never finish compiling.
const SETTLE_CAP: u32 = 600;

#[derive(Resource)]
pub struct Pace {
    accelerated: bool,
    hold: u32,
    /// Whether the step that just ran is drawn; decided at its end.
    draw: bool,
    /// Consecutive steps drawn up to the last one.
    streak: u32,
    step: u64,
    /// A capture is waiting for the picture to settle; game time stands still meanwhile.
    settling: bool,
    /// The game speed to restore once a capture has settled.
    stopped: Option<f64>,
    /// Render pipelines still compiling, counted in the render world.
    compiling: Arc<AtomicUsize>,
}

impl Pace {
    /// Draws this step and the `steps - 1` after it.
    pub fn hold(&mut self, steps: u32) {
        self.hold = self.hold.max(steps);
    }

    /// Whether a capture taken this step shows what a real-time run would: always, unless
    /// accelerated; otherwise once [`SETTLE_FRAMES`] steps in a row have been drawn and every
    /// pipeline has compiled. Until then it draws every step and pauses game time.
    pub fn capture_ready(&mut self) -> bool {
        let settled =
            !self.accelerated || (self.streak >= SETTLE_FRAMES && (self.compiling.load(Ordering::Relaxed) == 0 || self.streak >= SETTLE_CAP));
        self.settling = !settled;
        self.hold(if settled { 2 } else { 1 });
        settled
    }
}

/// Without acceleration only adds the [`Pace`] resource, which then never holds anything back.
pub fn plugin(app: &mut App, accelerated: bool) {
    let compiling = Arc::new(AtomicUsize::new(0));
    app.insert_resource(Pace { accelerated, hold: 0, draw: true, streak: 0, step: 0, settling: false, stopped: None, compiling: compiling.clone() });
    if !accelerated {
        return;
    }
    app.insert_resource(TimeUpdateStrategy::ManualDuration(STEP))
        .insert_resource(cnc_view::interpolate::ShowLatest(true))
        .add_systems(Last, choose_drawn)
        .set_runner(run);
    // The render world sends the wall-clock time every frame it renders; the steps set the time
    // here instead, and the main world would warn on every step it didn't get one.
    app.world_mut().remove_resource::<bevy::time::TimeReceiver>();
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render.add_systems(
            Render,
            (move |cache: Res<PipelineCache>| compiling.store(cache.waiting_pipelines().count(), Ordering::Relaxed)).in_set(RenderSystems::Cleanup),
        );
    }
}

/// Decides, at the end of each step, whether it is drawn.
fn choose_drawn(mut pace: ResMut<Pace>, shots: Query<(), With<Screenshot>>, mut messages: ResMut<MessageRegistry>, mut time: ResMut<Time<Virtual>>) {
    // Stopped by speed rather than `pause`, which the HUD shows as the pause menu.
    if pace.settling && pace.stopped.is_none() {
        pace.stopped = Some(time.relative_speed_f64());
        time.set_relative_speed_f64(0.0);
    } else if !pace.settling
        && let Some(speed) = pace.stopped.take()
    {
        time.set_relative_speed_f64(speed);
    }
    let draw = pace.hold > 0 || pace.step.is_multiple_of(RENDER_EVERY) || !shots.is_empty();
    pace.hold = pace.hold.saturating_sub(1);
    pace.step += 1;
    pace.streak = if draw { pace.streak.saturating_add(1) } else { 0 };
    pace.draw = draw;
    // Messages live two updates; the render world reads asset events and the like only when a
    // step is drawn, so between two drawn steps messages are updated at most once.
    if !draw {
        messages.should_update = ShouldUpdateMessages::Waiting;
    }
}

/// `App::update` split in two: every step runs the main schedule; only drawn steps extract to
/// the render world, render, and clear change trackers (removed components, which the render
/// world also reads).
fn run(mut app: App) -> AppExit {
    if app.plugins_state() != PluginsState::Cleaned {
        while app.plugins_state() == PluginsState::Adding {
            bevy::tasks::tick_global_task_pools_on_main_thread();
        }
        app.finish();
        app.cleanup();
    }
    loop {
        let SubApps { main, sub_apps } = app.sub_apps_mut();
        main.run_default_schedule();
        if main.world().resource::<Pace>().draw {
            for sub_app in sub_apps.values_mut() {
                sub_app.extract(main.world_mut());
                sub_app.update();
            }
            main.world_mut().clear_trackers();
        }
        if let Some(exit) = app.should_exit() {
            return exit;
        }
    }
}
