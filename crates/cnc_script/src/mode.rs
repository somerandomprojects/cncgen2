//! Match setup: a Luau mode script decides each side's faction and general, what stands at each
//! start position and the starting credits, once at startup before the first frame of play.
//!
//! `CNC_MODE=<name>` runs `modes/<name>.luau` (or a path to a `.luau` file). Without it, a
//! scenario script can name its mode in a leading `--!mode <name>` line; otherwise the mode is
//! `skirmish`. Mode scripts use the scenario API (see `script`) and must not wait; `set_side` is
//! theirs alone.
//!
//! The game data has no starting forces or money: a level only places its start points (as the
//! players' start cameras) and the neutral resources, and `RtsPlayerData` carries a faction's
//! powers and portraits. So `skirmish` follows Generals' multiplayer start.

use bevy::prelude::*;

pub use super::players::MatchSetup;
use super::players::Players;
use crate::blueprint::Faction;

const DEFAULT_MODE: &str = "skirmish";

pub fn faction_name(faction: Faction) -> &'static str {
    match faction {
        Faction::Apa => "apa",
        Faction::Gla => "gla",
        Faction::Usa => "usa",
        Faction::Any => "any",
        Faction::Eu => "eu",
    }
}

/// The mode a scenario script asks for in a `--!mode <name>` line among its leading comments.
pub fn declared_mode(source: &str) -> Option<&str> {
    declared(source, "mode")
}

/// The value of a `--!<key> <value>` line among a script's leading comments.
pub fn declared<'a>(source: &'a str, key: &str) -> Option<&'a str> {
    source
        .lines()
        .map(str::trim)
        .take_while(|l| l.is_empty() || l.starts_with("--"))
        .find_map(|l| {
            let rest = l.strip_prefix("--!")?.strip_prefix(key)?;
            (rest.is_empty() || rest.starts_with(char::is_whitespace)).then_some(rest)
        })
        .map(str::trim)
        .filter(|m| !m.is_empty())
}

/// The mode to run: `CNC_MODE`, else the scenario's declared mode, else `skirmish`.
fn chosen_mode<'a>(env: Option<&'a str>, scenario: Option<&'a str>) -> &'a str {
    env.or_else(|| scenario.and_then(declared_mode)).unwrap_or(DEFAULT_MODE)
}

/// A mode's script: a `.luau` path as given, else `modes/<name>.luau` in the working directory,
/// beside an ancestor of the executable (development builds run from `target/debug`), or in the
/// source tree.
fn mode_file(mode: &str) -> std::path::PathBuf {
    if mode.ends_with(".luau") {
        return mode.into();
    }
    let rel = std::path::Path::new("modes").join(format!("{mode}.luau"));
    if rel.is_file() {
        return rel;
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(found) = exe.ancestors().map(|a| a.join(&rel)).find(|p| p.is_file())
    {
        return found;
    }
    // The repository root, two levels above this crate.
    std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).join(rel)
}

/// Yaw in degrees (about +Y, 0 = facing -Z, Bevy's forward) of a side at `start` facing the map
/// centre.
///
/// The start cameras' orientations aren't a usable facing: on some maps both cameras look the
/// same way.
pub fn start_yaw(start: Vec3) -> f32 {
    let dir = (-start).with_y(0.0).normalize_or(Vec3::NEG_Z);
    (-dir.x).atan2(-dir.z).to_degrees()
}

/// Yaw in degrees (as [`start_yaw`]) of a structure turned the way a camera looking along `view`
/// (horizontal, Bevy space) sees it as modelled: its forward along the view.
///
/// The one level whose designers placed the players' command centers (the horde map's
/// `layer3_design`, `OwnedBy` start points 1 and 2) has both at identity rotation, with both start
/// cameras looking along game +Z; Generals likewise places the starting building at the
/// structure's fixed placement angle rather than facing the map centre. The structures are
/// modelled for that view: their doors and rally points point toward its lower right.
pub fn facing_view_yaw(view: Vec3) -> f32 {
    (-view.x).atan2(-view.z).to_degrees()
}

/// The ground point `ahead` metres in front of and `right` metres to the right of `at`, facing
/// `yaw` degrees.
pub fn offset(at: Vec2, yaw: f32, ahead: f32, right: f32) -> Vec2 {
    let rot = Quat::from_rotation_y(yaw.to_radians());
    let forward = (rot * Vec3::NEG_Z).xz();
    let side = (rot * Vec3::X).xz();
    at + forward * ahead + side * right
}

pub fn plugin(app: &mut App) {
    let env = std::env::var("CNC_MODE").ok();
    let scenario = std::env::var_os("CNC_SCRIPT").and_then(|p| std::fs::read_to_string(p).ok());
    let path = mode_file(chosen_mode(env.as_deref(), scenario.as_deref()));
    let source = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            error!("mode {}: {e}", path.display());
            std::process::exit(1);
        }
    };
    let name = path.to_string_lossy().into_owned();
    info!("mode {name}");
    app.init_resource::<Players>().add_systems(Startup, (move |world: &mut World| super::script::run_mode(world, &name, &source)).in_set(MatchSetup));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scenario_names_its_mode_in_a_leading_comment() {
        assert_eq!(declared_mode("--!mode sandbox\n-- The armies meet.\nmove()"), Some("sandbox"));
        assert_eq!(declared_mode("-- The armies meet.\n\n--!mode  empty \nlocal x = 1"), Some("empty"));
        assert_eq!(declared_mode("-- The armies meet.\nlocal x = 1\n--!mode sandbox"), None, "only the leading comments count");
        assert_eq!(declared_mode("--!mode\nlocal x = 1"), None);
        assert_eq!(declared_mode("--!strict\nlocal x = 1"), None);
    }

    #[test]
    fn a_scenario_names_its_lineup_in_a_leading_comment() {
        let source = "--!strict\n--!mode skirmish\n--!players eu:1 gla:2 apa:3\nquit()";
        assert_eq!(declared(source, "players"), Some("eu:1 gla:2 apa:3"));
        assert_eq!(declared(source, "mode"), Some("skirmish"));
        assert_eq!(declared("--!modes x\n--!mode empty", "mode"), Some("empty"));
    }

    #[test]
    fn the_environment_overrides_the_scenarios_mode() {
        let scenario = Some("--!mode sandbox\nquit()");
        assert_eq!(chosen_mode(None, None), "skirmish");
        assert_eq!(chosen_mode(None, Some("quit()")), "skirmish");
        assert_eq!(chosen_mode(None, scenario), "sandbox");
        assert_eq!(chosen_mode(Some("empty"), scenario), "empty");
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn a_side_faces_the_map_centre() {
        // On the centre's +Z side it faces -Z (Bevy's forward); on its -X side it faces +X.
        assert!(close(start_yaw(Vec3::new(0.0, 30.0, 300.0)), 0.0));
        assert!(close(start_yaw(Vec3::new(-300.0, 0.0, 0.0)), -90.0));
        assert!(close(start_yaw(Vec3::new(300.0, 0.0, 0.0)), 90.0));
        assert!(close(start_yaw(Vec3::new(0.0, 0.0, -300.0)).abs(), 180.0));
        // And a unit spawned with that yaw looks at the centre.
        let start = Vec3::new(-276.0, 40.0, -321.0);
        let forward = Quat::from_rotation_y(start_yaw(start).to_radians()) * Vec3::NEG_Z;
        assert!(forward.xz().dot(-start.xz().normalize()) > 0.9999);
    }

    #[test]
    fn a_structure_faces_the_start_camera() {
        // The horde map's start cameras look along game +Z (Bevy -Z) and its command centers sit
        // at identity rotation: yaw 0.
        assert!(close(facing_view_yaw(Vec3::NEG_Z), 0.0));
        // KapuKai's second start camera looks along game -Z (Bevy +Z): turned half way round.
        assert!(close(facing_view_yaw(Vec3::Z).abs(), 180.0));
        // Whichever way the camera looks, the structure's forward looks the same way.
        let yaw = facing_view_yaw(Vec3::X);
        assert!((Quat::from_rotation_y(yaw.to_radians()) * Vec3::NEG_Z).abs_diff_eq(Vec3::X, 1e-5));
    }

    #[test]
    fn offsets_follow_the_facing() {
        // Facing -Z: ahead is -Z, right is +X.
        assert!(offset(Vec2::new(10.0, 20.0), 0.0, 5.0, 2.0).distance(Vec2::new(12.0, 15.0)) < 1e-4);
        // Facing +X (yaw -90): ahead is +X, right is +Z.
        assert!(offset(Vec2::ZERO, -90.0, 5.0, 2.0).distance(Vec2::new(5.0, 2.0)) < 1e-4);
    }
}
