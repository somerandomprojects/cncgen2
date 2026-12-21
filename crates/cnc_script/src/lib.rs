//! Scripting: Luau scenario scripts and game modes, their generated type definitions, and the pace
//! of headless runs. Re-exports `cnc_view` (and through it `cnc_sim`).

pub use cnc_view::*;

pub mod luau_types;
pub mod mode;
pub mod pace;
pub mod script;
