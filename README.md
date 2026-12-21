# cncgen2

An RTS prototype in [Bevy](https://bevyengine.org) that loads the assets of the cancelled 2013
Command & Conquer (the Frostbite 2 "Generals 2" alpha) and plays a skirmish with them.

![A battle on KapuKai](docs/screenshots/battle.jpg)

The original's game rules ran on EA's servers and never shipped, so the simulation is rebuilt.
Movement and pathfinding are ported from C&C Generals. Unit stats, weapons, costs, build lists
and timings come from the alpha's own data.

| | |
|---|---|
| ![Base](docs/screenshots/base.jpg) | ![Air units](docs/screenshots/air.jpg) |
| ![Construction: ghost, build rig, finished](docs/screenshots/construction.jpg) | ![A tank breaking palms](docs/screenshots/trees.jpg) |

## What works

- **Asset pipeline.** Readers for the Frostbite 2 formats: superbundles, EBX (decoded with serde),
  meshes, skeletons and ANT animations, textures, terrain, the shader database, effects, audio,
  localisation and UI layouts. Decoded assets are cached on disk.
- **Rendering close to the original.** The original's camera, deferred lighting with AO and
  decals, terrain layer blending, water, scatter and foliage wind, the Frostbite effect emitters,
  bloom, colour grading and FXAA. Scenes are checked against RenderDoc captures of the original
  (`tools/pixelmatch/`).
- **Simulation.** It runs at 30 ticks a second, as the data's `MaxSimFps` says.
  - Fixed-point maths, so the same commands give the same match bit for bit.
  - Every order is a serialisable command, ready for replays or networking.
  - Rendering interpolates between ticks.
- **Gameplay.**
  - The three factions (EU, APA, GLA), with the original start: a supply center, harvesters and
    builders.
  - Economy, construction with build rigs, production and rally points, power, upgrades and
    veterancy.
  - Combat with projectiles, beams, garrisons, transports, aircraft, generals' powers and
    superweapons.
  - Fog of war; destructible props and trees; two to six players in teams.
- **Movement** from C&C Generals: a cell grid with occupancy, zones, A*, locomotors, group moves,
  and units moving out of each other's way.
- **HUD** in the original's style, written in Luau with a React-like UI library. Its API is typed
  and generated from Rust.
- **Scripting.** Game modes (`modes/`) and test scenarios (`scenarios/`) are strict, typed Luau.
  - A scenario spawns units, gives orders, moves the camera, emulates input and takes
    screenshots.
  - Scenarios run headless, faster than real time.

## Running

You need the alpha's game files; they are not part of this repository.

```sh
mise install                 # pinned tools: Rust, luau-lsp, StyLua, nextest
export CNC_DATA=/path/to/the/game/Data
cargo xtask run              # build and start a skirmish
```

Alternatively, put a `data_dir.txt` holding the data path next to the executable.

- **Lineup.** `CNC_PLAYERS` picks the players, e.g. `eu:1 gla:2 apa:2` (`faction:team`).
- **Mode.** `CNC_MODE` picks a script from `modes/` (`skirmish`, `hq`, `sandbox`, `empty`).
- **Scenario.** `CNC_SCRIPT=scenarios/<name>.luau` runs a scenario. It runs headless unless
  `CNC_SHOW_WINDOW` is set.

Controls:

| Input | Action |
|---|---|
| Left click, drag | Select |
| Right click | Order |
| WASD, screen edges, middle drag | Pan |
| Q, E | Rotate |
| Wheel | Zoom |

## Layout

| Crate | What it holds |
|---|---|
| `crates/cnc_fb` | Frostbite readers: archives, EBX, blueprints, coordinates |
| `crates/cnc_assets` | Meshes, materials, shaders, terrain, animation, effects, audio, level data |
| `crates/cnc_sim` | The deterministic simulation: rules, movement, navigation, commands. No rendering |
| `crates/cnc_view` | Presentation: models, animation, effects, sound, HUD, input → commands |
| `crates/cnc_script` | Luau runtime for modes and scenarios, headless pacing |
| `crates/cnc_ui`, `crates/cnc_luaui` | UI layouts and the Luau UI host |
| `crates/xtask` | `cargo xtask build / run / scenarios / gen-types / nightly` |

## Development

Tools are pinned in `mise.toml`; `mise install` sets them up.

- **Build.**
  - `cargo xtask build -j 8` builds with the `dev` feature, which links Bevy as a shared library,
    so a change relinks only the small game binary. Linking uses `rust-lld`.
  - The view and script crates build unoptimised. The simulation builds optimised even in dev,
    because fixed-point maths is slow without optimisation.
  - `cargo build --release` is the optimised build.
- **Fast tests.** `mise run test` runs the unit tests and the integration tests that need no game
  data, with `cargo-nextest`. CI runs these and `mise run lint`.
- **Slow tests.**
  - `mise run test-data` checks the readers against the game data.
  - `cargo xtask scenarios [PATTERN...]` runs scenario scripts three headless games at a time, and
    prints a pass/fail summary with durations and peak memory. See `scenarios/README.md`.
- **Nightly.** `mise run nightly` runs the data tests and every scenario. With `CNC_GAME` and
  `FBCAPTURE` set, it also runs the pixel-match comparison against the original. That needs a
  capture harness for the original game, which isn't part of this repository.

## Status

This is a prototype. Many things don't match the original yet: effects, some animations, impact
decals, AI (there is none) and menus. It may never be finished.

## Licence

GNU General Public License v3.0 or later; see `LICENSE`. Gameplay systems use EA's C&C Generals
source as a reference (<https://github.com/TheSuperHackers/GeneralsGameCode>).

Command & Conquer and its assets belong to Electronic Arts. This project includes none of them.
