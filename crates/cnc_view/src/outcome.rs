//! The end of a match as the player sees it: the victory or defeat screen, then the statistics
//! (the result itself is `cnc_sim::outcome`), and the switches that end a match for testing.
//!
//! The data's debug hotkeys (`input/defaultrtshotkeymapping`) are honoured: Shift+Home
//! (`RtsDebug.InstantWin`) defeats the enemy, Shift+End (`RtsDebug.InstantLose`) the player.
//!
//! `CNC_END=<secs>:<destroy|surrender>[:stats]` scripts an ending for screenshots: at `secs` of
//! game time either the enemy base (structures and builders) is destroyed or the player
//! surrenders; with `stats` the end screen is clicked through to the statistics once it has faded in.

use bevy::prelude::*;

use super::client::PLAYER;
use super::players::{PlayerId, Players};
use super::units::{Builder, Structure, Unit};
use super::{CommandKind, CommandQueue, SimCommand, SimId, ViewStep};
pub use cnc_sim::outcome::*;

pub fn plugin(app: &mut App) {
    app.init_resource::<EndFlow>()
        .add_systems(Update, (debug_hotkeys, scripted_end).in_set(ViewStep::Input))
        .add_systems(Update, show_end_screen.in_set(ViewStep::React));
    if let Some(end) = std::env::var("CNC_END").ok().and_then(|s| parse_scripted_end(&s)) {
        app.insert_resource(end);
    }
}

/// Which end-of-match screen is up; the HUD draws it and moves on to the statistics.
#[derive(Resource, Default)]
pub enum EndFlow {
    #[default]
    Playing,
    /// The victory or defeat screen, shown at this real time.
    End {
        shown_at: f32,
    },
    Stats,
}

/// Seconds the end screen takes to fade in (the `Fade` WinProc of `<faction>Game<result>.layout`).
const END_FADE_SECS: f32 = 3.5;

/// `CNC_END`.
#[derive(Resource)]
struct ScriptedEnd {
    at: f32,
    surrender: bool,
    stats: bool,
    done: bool,
}

fn parse_scripted_end(spec: &str) -> Option<ScriptedEnd> {
    let mut parts = spec.split(':');
    let at = parts.next()?.trim().parse().ok()?;
    let surrender = match parts.next()?.trim() {
        "destroy" => false,
        "surrender" => true,
        _ => return None,
    };
    let stats = parts.next().is_some_and(|p| p.trim() == "stats");
    Some(ScriptedEnd { at, surrender, stats, done: false })
}

fn debug_hotkeys(keys: Res<ButtonInput<KeyCode>>, players: Res<Players>, mut queue: ResMut<crate::CommandQueue>) {
    if !(keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight)) {
        return;
    }
    let surrender = |player| crate::SimCommand::host(crate::CommandKind::Surrender { player });
    if keys.just_pressed(KeyCode::Home) {
        for enemy in players.enemies_of(PLAYER) {
            queue.push(surrender(enemy));
        }
    }
    if keys.just_pressed(KeyCode::End) {
        queue.push(surrender(PLAYER));
    }
}

/// `CNC_END`: at its time the player surrenders, or the host destroys the enemy bases.
fn scripted_end(
    script: Option<ResMut<ScriptedEnd>>,
    tick: Res<super::SimTick>,
    players: Res<Players>,
    targets: Query<(&SimId, &PlayerId, Has<Structure>, Has<Builder>), With<Unit>>,
    mut queue: ResMut<CommandQueue>,
) {
    let Some(mut script) = script else { return };
    if script.done || tick.secs().to_f32() < script.at {
        return;
    }
    script.done = true;
    if script.surrender {
        info!("CNC_END: player surrenders");
        queue.push(SimCommand::player(PLAYER, CommandKind::Surrender { player: PLAYER }));
        return;
    }
    info!("CNC_END: destroying the enemy bases");
    for (&unit, ..) in
        targets.iter().sort::<&SimId>().filter(|(_, team, structure, builder)| players.hostile(PLAYER, **team) && (*structure || *builder))
    {
        queue.push(SimCommand::host(CommandKind::SetHp { unit, hp: crate::num::Num::ZERO }));
    }
}
/// Opens the end screen when the match is decided; `CNC_END=…:stats` clicks through to the
/// statistics once it has faded in.
fn show_end_screen(mut over: MessageReader<MatchOver>, mut flow: ResMut<EndFlow>, time: Res<Time<Real>>, script: Option<Res<ScriptedEnd>>) {
    if over.read().last().is_some() {
        *flow = EndFlow::End { shown_at: time.elapsed_secs() };
    }
    if let (EndFlow::End { shown_at }, Some(script)) = (&*flow, script)
        && script.stats
        && time.elapsed_secs() - shown_at > END_FADE_SECS + 0.5
    {
        *flow = EndFlow::Stats;
    }
}

/// Starts the same match afresh in a new process (same arguments and environment) and exits this
/// one. Every module sets itself up at startup, so a new process is the one complete reset.
pub fn restart_match(exit: &mut MessageWriter<AppExit>) {
    match std::env::current_exe().and_then(|exe| std::process::Command::new(exe).args(std::env::args_os().skip(1)).spawn()) {
        Ok(_) => {
            exit.write(AppExit::Success);
        }
        Err(e) => warn!("restart failed: {e}"),
    }
}
