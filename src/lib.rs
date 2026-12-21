//! The RTS prototype on C&C (2013) data. Data readers live in `cnc_fb`, Bevy-side loaders in
//! `cnc_assets` and the UI in `cnc_ui`; they're re-exported here under their old paths. The game
//! itself is `cnc_sim`, `cnc_view` and `cnc_script`, put together by the binary; this library stays
//! off them, so the data tools in `examples/` and the tests don't relink on every game change.

pub use cnc_assets::{anim, audio, decals, fb_post, fbassets, level, lighting, loc, team_material, terrain, unit_effects, vegetation};
pub use cnc_fb::{blueprint, cache, dbo, ebx, fb, fbformat, materials, space, weapon_visuals};
pub use cnc_ui as ui;
