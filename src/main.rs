//! C&C (2013) prototype: a Bevy skirmish using the original game's Frostbite data.

mod game;

use game::Settings;

fn main() -> anyhow::Result<()> {
    let settings =
        Settings::from_env().ok_or_else(|| anyhow::anyhow!("set CNC_DATA, or put data_dir.txt with the game's Data path next to the exe"))?;
    game::run(settings)
}
