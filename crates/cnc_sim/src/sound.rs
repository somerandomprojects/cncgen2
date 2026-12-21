//! What gameplay asks the sound to play: unit voices, weapon and death effects, announcements.

use bevy::prelude::*;

use crate::num::Vec3n;

pub fn plugin(app: &mut App) {
    app.add_message::<Voice>().add_message::<Sfx>().add_message::<PlayWave>();
}

#[derive(Clone, Copy, Debug)]
pub enum VoiceLine {
    Select,
    SelectMulti,
    Move,
    Attack,
}

/// A unit's spoken response.
#[derive(Message)]
pub struct Voice {
    pub unit: Entity,
    pub line: VoiceLine,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SfxKind {
    Fire,
    Death,
}

/// A non-positional voice line by wave asset name (taunts, announcements).
#[derive(Message)]
pub struct PlayWave(pub String);

/// A positional effect for a unit type.
#[derive(Message)]
pub struct Sfx {
    pub unit: String,
    pub kind: SfxKind,
    pub at: Vec3n,
}
