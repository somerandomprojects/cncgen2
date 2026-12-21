//! Bevy-side loaders for C&C (2013) data: meshes, textures, animation, audio, levels, terrain
//! and lighting. Without the `render` feature, only what the simulation reads: terrain heights,
//! what a level places, skeletons and clip lengths, mesh bounds and triangles, material bindings,
//! and strings.

pub use cnc_fb::{blueprint, cache, dbo, ebx, fb, fbformat, materials, space, weapon_visuals};

pub mod anim;
#[cfg(feature = "render")]
pub mod audio;
#[cfg(feature = "render")]
pub mod decals;
#[cfg(feature = "render")]
pub mod fb_ao;
#[cfg(feature = "render")]
pub mod fb_bloom;
#[cfg(feature = "render")]
pub mod fb_fxaa;
#[cfg(feature = "render")]
pub mod fb_post;
pub mod fbassets;
pub mod heightfield;
pub mod layout;
#[cfg(feature = "render")]
pub mod level;
#[cfg(feature = "render")]
pub mod lighting;
pub mod loc;
pub mod outline;
#[cfg(feature = "render")]
pub mod quality;
#[cfg(feature = "render")]
pub mod scatter;
#[cfg(feature = "render")]
pub mod team_material;
#[cfg(feature = "render")]
pub mod terrain;
#[cfg(feature = "render")]
pub mod unit_effects;
pub mod vegetation;
#[cfg(feature = "render")]
pub mod water;
