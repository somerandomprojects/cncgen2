# Scenario scripts

`CNC_SCRIPT=scenarios/<name>.luau` runs a Luau script that drives a match: waits, orders, camera
moves and screenshots. Runs are headless (no window, no audio) unless `CNC_SHOW_WINDOW=1`.
Relative screenshot paths resolve against the working directory.

```
CNC_SCRIPT=scenarios/battle.luau cargo xtask run
cargo xtask scenarios battle move_*   # several at once, each in target/scenarios/<name>/
```

The game's rules advance in simulation ticks, 30 a game second (the game's own `MaxSimFps`, and
Generals' logic frame rate); orders (the player's, the HUD's and a script's) are commands applied at the start of the next tick. Headless runs don't follow the
wall clock: each app update simulates exactly one tick, as fast as the CPU allows, and only every
few updates are drawn. `wait(seconds)` is game seconds, rounded up to whole ticks; `ticks(n)` waits
n ticks. `frames(n)` counts rendered frames: headless, every update is drawn while it waits, so it
spans n ticks (n/30 s at speed 1); in a real-time run a frame may span no tick or several, so use
`ticks` or `wait` to let orders take effect. Waits for emulated input draw every update too. `screenshot()` first draws a few
steps with game time paused until the picture has settled (temporal effects caught up, every shader
compiled), so it shows the moment it was asked for; the script waits meanwhile. `CNC_REALTIME=1`
runs in real time instead, e.g. for `hud_reload`, which waits for an edit made from outside.

The API is declared, with its types, in `types/script.d.luau` (generated from
`crates/cnc_script/src/script.rs` by `cargo xtask gen-types`); scripts are `--!strict` and
`mise run lint` type-checks them.

A match starts with a mode script from `modes/`, which adds the players (faction, general, team,
start point) and places the starting forces and money: `skirmish` (the default; the alpha's start
of a supply center, harvesters and construction units, and $10,000 a player), `hq` (a command
center start), `sandbox` (bases and armies of everything, for testing) or `empty`.
`CNC_MODE=<name>` chooses one; otherwise a scenario names the mode it needs in a leading
`--!mode <name>` comment, and runs on top of it.

The modes play a 1v1 of EU against GLA unless a lineup is asked for: `CNC_PLAYERS`, else a
scenario's `--!players` line, lists the players as `faction[.general]:team[@start]`, e.g.
`eu:1 gla:1 eu:1 gla:2 eu:2 gla:2` for a 3v3. Players on the same team are allies; unset start
points go beside the first teammate's. The first player is the one the game is played as; the
others are scripted. `CNC_LEVEL`, else a scenario's `--!level` line, picks the map
(`skirmish_3v3` plays Monsoon).
