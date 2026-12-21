//! Global Lua functions with typed arguments and results, declared to Luau from the same types.
//!
//! A function's arguments are a struct whose fields are its parameters in order (`Option` ones
//! may be left out); its results are `()` or a tuple of serializable values. The same
//! registration code either installs the functions into a Lua state or declares them in a
//! [`Definitions`] file.

use mlua::{Lua, LuaSerdeExt, MultiValue, Value};
use schemars::JsonSchema;
use serde::Serialize;
use serde::de::{DeserializeOwned, IntoDeserializer};
use serde_json::Value as Schema;

use crate::typegen::Definitions;

/// Where registrations go.
pub enum Functions<'a> {
    Install(&'a Lua),
    Declare(&'a mut Definitions),
}

/// Results of a function: nothing, or a tuple of values.
pub trait Returns {
    fn into_lua(self, lua: &Lua) -> mlua::Result<MultiValue>;
    fn luau(defs: &mut Definitions) -> String;
}

fn plain<T: Serialize>(lua: &Lua, v: &T) -> mlua::Result<Value> {
    let options = mlua::serde::SerializeOptions::new().serialize_none_to_null(false).serialize_unit_to_null(false).set_array_metatable(false);
    lua.to_value_with(v, options)
}

impl Returns for () {
    fn into_lua(self, _: &Lua) -> mlua::Result<MultiValue> {
        Ok(MultiValue::new())
    }

    fn luau(_: &mut Definitions) -> String {
        "()".into()
    }
}

macro_rules! returns {
    ($($t:ident),+) => {
        impl<$($t: Serialize + JsonSchema),+> Returns for ($($t,)+) {
            #[allow(non_snake_case)]
            fn into_lua(self, lua: &Lua) -> mlua::Result<MultiValue> {
                let ($($t,)+) = self;
                Ok(MultiValue::from_iter([$(plain(lua, &$t)?),+]))
            }

            fn luau(defs: &mut Definitions) -> String {
                let all = [$(defs.ty::<$t>()),+];
                if all.len() == 1 { all[0].clone() } else { format!("({})", all.join(", ")) }
            }
        }
    };
}

returns!(A);
returns!(A, B);
returns!(A, B, C);

/// A positional argument, read through mlua's deserializer.
struct Arg(Value);

/// A call's arguments: a sequence, or nothing for `()`.
struct Args(Vec<Value>);

impl<'de> serde::Deserializer<'de> for Args {
    type Error = mlua::Error;

    fn deserialize_any<V: serde::de::Visitor<'de>>(self, visitor: V) -> mlua::Result<V::Value> {
        visitor.visit_seq(serde::de::value::SeqDeserializer::new(self.0.into_iter().map(Arg)))
    }

    fn deserialize_unit<V: serde::de::Visitor<'de>>(self, visitor: V) -> mlua::Result<V::Value> {
        visitor.visit_unit()
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf option unit_struct
        newtype_struct seq tuple tuple_struct map struct enum identifier ignored_any
    }
}

impl<'de> IntoDeserializer<'de, mlua::Error> for Arg {
    type Deserializer = mlua::serde::Deserializer;

    fn into_deserializer(self) -> mlua::serde::Deserializer {
        mlua::serde::Deserializer::new(self.0)
    }
}

/// The parameters of `A`, by name. Missing arguments are nil, so only `Option` ones may be left
/// out (their types already allow nil).
fn params<A: JsonSchema>(defs: &mut Definitions) -> Vec<(String, Schema)> {
    let schema = defs.object::<A>();
    schema.get("properties").and_then(Schema::as_object).cloned().unwrap_or_default().into_iter().collect()
}

impl Functions<'_> {
    /// Defines the global `name`, documented by `doc`.
    pub fn function<A, R, F>(&mut self, name: &str, doc: &str, f: F) -> mlua::Result<()>
    where
        A: DeserializeOwned + JsonSchema,
        R: Returns,
        F: Fn(&Lua, A) -> mlua::Result<R> + 'static,
    {
        match self {
            Functions::Install(lua) => lua.globals().set(name, install(lua, name, f)?),
            Functions::Declare(defs) => {
                declare::<A, R>(defs, name, doc);
                Ok(())
            }
        }
    }

    /// Installs `name` without declaring it: a helper behind a Luau wrapper declared with
    /// [`Functions::declare`].
    pub fn hidden<A, R, F>(&mut self, name: &str, f: F) -> mlua::Result<()>
    where
        A: DeserializeOwned + JsonSchema,
        R: Returns,
        F: Fn(&Lua, A) -> mlua::Result<R> + 'static,
    {
        match self {
            Functions::Install(lua) => lua.globals().set(name, install(lua, name, f)?),
            Functions::Declare(_) => Ok(()),
        }
    }

    /// Declares a function defined in Luau.
    pub fn declare<A: JsonSchema, R: Returns>(&mut self, name: &str, doc: &str) {
        if let Functions::Declare(defs) = self {
            declare::<A, R>(defs, name, doc);
        }
    }

    /// A function serde can't describe (variadic, say), with its Luau `signature` verbatim:
    /// `(params): results`.
    pub fn untyped(
        &mut self,
        name: &str,
        doc: &str,
        signature: &str,
        f: impl Fn(&Lua, MultiValue) -> mlua::Result<()> + 'static,
    ) -> mlua::Result<()> {
        match self {
            Functions::Install(lua) => lua.globals().set(name, lua.create_function(move |lua, args| f(lua, args))?),
            Functions::Declare(defs) => {
                defs.raw(&format!("{}declare function {name}{signature}\n", doc_comment(doc)));
                Ok(())
            }
        }
    }
}

fn doc_comment(doc: &str) -> String {
    doc.lines().map(|l| format!("-- {l}\n")).collect()
}

fn declare<A: JsonSchema, R: Returns>(defs: &mut Definitions, name: &str, doc: &str) {
    let params: Vec<String> = params::<A>(defs).into_iter().map(|(p, schema)| format!("{p}: {}", defs.expr_of(&schema))).collect();
    let ret = R::luau(defs);
    defs.raw(&format!("{}declare function {name}({}): {ret}\n", doc_comment(doc), params.join(", ")));
}

fn install<A, R, F>(lua: &Lua, name: &str, f: F) -> mlua::Result<mlua::Function>
where
    A: DeserializeOwned + JsonSchema,
    R: Returns,
    F: Fn(&Lua, A) -> mlua::Result<R> + 'static,
{
    let mut defs = Definitions::default();
    let names: Vec<String> = params::<A>(&mut defs).into_iter().map(|(p, _)| p).collect();
    let name = name.to_owned();
    lua.create_function(move |lua, args: MultiValue| {
        // Missing trailing arguments are nil, so optional parameters can be left out.
        let mut args: Vec<Value> = args.into_iter().collect();
        if args.len() < names.len() {
            args.resize(names.len(), Value::Nil);
        }
        let parsed: A = serde_path_to_error::deserialize(Args(args)).map_err(|e| {
            let at = e.path().iter().next().and_then(|s| match s {
                serde_path_to_error::Segment::Seq { index } => names.get(*index).cloned(),
                _ => None,
            });
            let message = crate::props::message(e.inner());
            match at {
                Some(p) => mlua::Error::runtime(format!("{name}: {p}: {message}")),
                None => mlua::Error::runtime(format!("{name}({}): {message}", names.join(", "))),
            }
        })?;
        f(lua, parsed)?.into_lua(lua)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize, JsonSchema)]
    struct MoveArgs {
        ids: Vec<u32>,
        x: f32,
        /// Defaults to 0.
        yaw: Option<f32>,
    }

    #[derive(Serialize, JsonSchema)]
    struct Spot {
        x: f32,
        tag: Option<String>,
    }

    fn register(f: &mut Functions) -> mlua::Result<()> {
        f.function("go", "Moves units.", |_, a: MoveArgs| Ok((a.ids.len() as f32 * a.x + a.yaw.unwrap_or(0.0),)))?;
        f.function("spot", "A spot.", |_, ()| Ok((Spot { x: 1.5, tag: None }, 2u32)))
    }

    #[test]
    fn functions_read_positional_arguments_and_return_values() {
        let lua = Lua::new();
        register(&mut Functions::Install(&lua)).unwrap();
        let (a, b): (f32, f32) = lua.load("return go({ 1, 2 }, 3), go({ 1 }, 3, 1)").eval().unwrap();
        assert_eq!((a, b), (6.0, 4.0));
        let ok: bool = lua.load("local s, n = spot(); return s.x == 1.5 and s.tag == nil and n == 2").eval().unwrap();
        assert!(ok);
    }

    #[test]
    fn a_wrong_argument_is_an_error_naming_the_parameter() {
        let lua = Lua::new();
        register(&mut Functions::Install(&lua)).unwrap();
        let e = lua.load(r#"go({ 1 }, "far")"#).exec().unwrap_err().to_string();
        assert!(e.contains("go: x: invalid type: string \"far\""), "{e}");
        let e = lua.load("go({ 1 })").exec().unwrap_err().to_string();
        assert!(e.contains("go: x:"), "{e}");
    }

    #[test]
    fn declarations_follow_the_types() {
        let mut defs = Definitions::default();
        register(&mut Functions::Declare(&mut defs)).unwrap();
        let out = defs.render("h");
        assert!(out.contains("-- Moves units.\ndeclare function go(ids: { number }, x: number, yaw: number?): number\n"), "{out}");
        assert!(out.contains("declare function spot(): (Spot, number)\n"), "{out}");
    }
}
