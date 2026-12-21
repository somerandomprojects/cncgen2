//! Player-ability assets (`staticdata/playerdata/playerability/**`) as they are stored; the
//! simulation classifies them into the behaviour the game runs for them.

use bevy::math::Vec3;
use serde::Deserialize;

use crate::ebx::Ref;
use crate::space;

/// Fields shared by every `RtsPlayer*Ability` class; absent ones default to zero.
#[derive(Deserialize, Default, Debug, Clone)]
#[serde(rename_all = "PascalCase", default)]
pub struct AbilityData {
    #[serde(rename = "$type")]
    pub class: String,
    pub button_image: Option<String>,
    pub button_background_image: Option<String>,
    #[serde(rename = "HalId_DisplayName")]
    pub name_key: Option<String>,
    #[serde(rename = "HalId_Description")]
    pub description_key: Option<String>,
    /// Milliseconds.
    pub recharge_time: f32,
    /// Milliseconds between targeting and the effect.
    pub delay_before_activation: f32,
    pub cursor_diameter: f32,
    pub radius: f32,
    pub duration: f32,
    pub base_damage: f32,
    pub damage: f32,
    pub number_of_bombers: u32,
    pub time_to_target: f32,
    pub main_damage: f32,
    #[serde(rename = "DOTDuration")]
    pub dot_duration: f32,
    #[serde(rename = "DOTBaseDamage")]
    pub dot_base_damage: f32,
    pub sub_reticule_radius: f32,
    pub sub_reticule_base_damage: f32,
    pub super_weapon_ability: bool,
    #[serde(rename = "AOE")]
    pub aoe: Option<Ref>,
    pub deployments: Vec<Deployment>,
}

#[derive(Deserialize, Default, Debug, Clone)]
#[serde(rename_all = "PascalCase", default)]
pub struct Deployment {
    pub number_to_deploy: u32,
}

/// `RtsWeaponAbility*` area of effect.
#[derive(Deserialize, Default, Debug, Clone)]
#[serde(rename_all = "PascalCase", default)]
pub struct AoeData {
    #[serde(rename = "$type")]
    pub class: String,
    pub radius: f32,
    /// Seconds the area keeps applying its effects.
    pub persistence: f32,
    pub damage_bands: Vec<BandData>,
    pub effect_appliers: Vec<Ref>,
}

#[derive(Deserialize, Default, Debug, Clone, Copy)]
#[serde(rename_all = "PascalCase", default)]
pub struct BandData {
    pub damage: f32,
    pub range: f32,
}

/// Any `Rts*Applier` (buff/debuff); only the fields of its own class are non-zero.
#[derive(Deserialize, Default, Debug, Clone)]
#[serde(rename_all = "PascalCase", default)]
pub struct ApplierData {
    #[serde(rename = "$type")]
    pub class: String,
    pub duration: f32,
    pub override_range: f32,
    pub movement_rate: f32,
    pub amount: f32,
    pub health_regen_per_second: f32,
    pub damage: f32,
    pub frequency: f32,
}

#[derive(Deserialize, Default, Debug, Clone)]
#[serde(rename_all = "PascalCase", default)]
pub struct WeaponData {
    pub shots: Vec<Ref>,
}

#[derive(Deserialize, Default, Debug, Clone, Copy)]
#[serde(default)]
pub struct V3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

/// One projectile of a power's weapon: spawned at `initial_position` relative to the target.
#[derive(Deserialize, Default, Debug, Clone)]
#[serde(rename_all = "PascalCase", default)]
pub struct ShotData {
    pub weapon_blueprint_name: String,
    pub initial_position: V3,
    pub initial_direction: V3,
    pub initial_speed: f32,
    pub spawn_delay: f32,
}

#[derive(Deserialize, Default, Debug, Clone)]
#[serde(rename_all = "PascalCase", default)]
pub struct ExplosionData {
    pub blast_radius: f32,
    pub shockwave_radius: f32,
}

impl V3 {
    /// The game-space vector in Bevy space.
    pub fn bevy(self) -> Vec3 {
        space::array([self.x, self.y, self.z])
    }
}
