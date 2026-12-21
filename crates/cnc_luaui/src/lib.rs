//! A React-like UI framework on Luau: components are Lua functions returning element trees,
//! hooks keep their state, and a reconciler turns changes into Bevy UI node updates.
//!
//! - [`runtime`]: components, hooks, bindings, actions and the reconciler (no Bevy).
//! - [`host`]: the Bevy plugin applying the reconciler's operations to UI nodes.
//! - [`props`]: the typed props of host nodes; [`style`]: props to Bevy layout values.
//! - [`typegen`]: Luau definition files for the UI's globals, from the same Rust types;
//!   [`functions`]: typed global functions declared the same way (the scenario script API).

pub mod functions;
pub mod host;
pub mod props;
pub mod runtime;
#[cfg(test)]
mod runtime_tests;
pub mod style;
pub mod typegen;

pub use host::{Binding, LuaNode, LuaUiConfig, LuaUiPlugin, LuaUiSystems, NativeWidgets, UiActions, UiBindings, simulate};
pub use props::{Prop, Props};
pub use runtime::{BindingValue, HostId, HostOp, ROOT, Runtime};

/// Implements [`Binding`] for each type under its `game.<name>()` name, and defines `$declare`,
/// which adds the `game` table of them to a [`typegen::Definitions`].
#[macro_export]
macro_rules! bindings {
    ($vis:vis fn $declare:ident; $($ty:ty => $name:literal),* $(,)?) => {
        $(impl $crate::Binding for $ty {
            const NAME: &'static str = $name;
        })*

        $vis fn $declare(defs: &mut $crate::typegen::Definitions) {
            let entries = vec![$((defs.description::<$ty>(), $name.to_owned(), format!("() -> {}", defs.ty::<$ty>()))),*];
            defs.declare_table(Some("Game state, read-only. A component re-renders when a binding it read changes."), "game", &entries);
        }
    };
}
