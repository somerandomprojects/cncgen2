//! Element props as typed Rust values: what a host node looks like, compared between renders to
//! decide whether its Bevy components need rewriting. Event handlers stay in Lua; props only
//! record that a handler exists.
//!
//! The same types describe the props to Luau: `cargo xtask gen-types` turns their schemas into
//! the element constructors' parameter types.
//!
//! Lengths: a number is authored pixels; strings take `px`, `%`, `vw`, `vh` suffixes or `auto`.
//! Boxes (`padding`, `margin`, `border`, `slice`): one length, `{ vertical, horizontal }`,
//! `{ top, right, bottom, left }`, or a map with any of `left`, `right`, `top`, `bottom`, `x`, `y`.
//! Colours: `#rgb`, `#rrggbb`, `#rrggbbaa`, `none`/`transparent`/`white`/`black`, or
//! `{ r, g, b [, a] }` in 0..1.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use mlua::{Function, Table, Value};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::{self, DeserializeOwned, IgnoredAny, IntoDeserializer};
use serde::{Deserialize, Serialize};

/// A length: authored pixels, or a string with a unit.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum Length {
    Px(f32),
    /// `"50%"`, `"10px"`, `"20vw"`, `"5vh"` or `"auto"`.
    Str(String),
}

/// Sides of a box, each optional; `x` covers left and right, `y` top and bottom.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct Sides {
    pub left: Option<Length>,
    pub right: Option<Length>,
    pub top: Option<Length>,
    pub bottom: Option<Length>,
    pub x: Option<Length>,
    pub y: Option<Length>,
}

/// A box: one length for all sides, `{ vertical, horizontal }`, `{ top, right, bottom, left }`,
/// or named sides.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum Edges {
    All(Length),
    List(Vec<Length>),
    Sides(Sides),
}

/// A colour: `#rgb`, `#rrggbb`, `#rrggbbaa`, a name, or `{ r, g, b [, a] }` in 0..1.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum Color {
    Str(String),
    Rgba(Vec<f32>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub enum Direction {
    #[serde(rename = "row")]
    Row,
    #[serde(rename = "column")]
    Column,
    #[serde(rename = "row-reverse")]
    RowReverse,
    #[serde(rename = "column-reverse")]
    ColumnReverse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub enum WrapMode {
    #[serde(rename = "wrap")]
    Wrap,
    #[serde(rename = "wrap-reverse")]
    WrapReverse,
    #[serde(rename = "nowrap")]
    NoWrap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub enum Justify {
    #[serde(rename = "start")]
    Start,
    #[serde(rename = "flex-start")]
    FlexStart,
    #[serde(rename = "end")]
    End,
    #[serde(rename = "flex-end")]
    FlexEnd,
    #[serde(rename = "center")]
    Center,
    #[serde(rename = "between")]
    Between,
    #[serde(rename = "space-between")]
    SpaceBetween,
    #[serde(rename = "around")]
    Around,
    #[serde(rename = "space-around")]
    SpaceAround,
    #[serde(rename = "evenly")]
    Evenly,
    #[serde(rename = "space-evenly")]
    SpaceEvenly,
    #[serde(rename = "stretch")]
    Stretch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub enum Align {
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "start")]
    Start,
    #[serde(rename = "flex-start")]
    FlexStart,
    #[serde(rename = "end")]
    End,
    #[serde(rename = "flex-end")]
    FlexEnd,
    #[serde(rename = "center")]
    Center,
    #[serde(rename = "stretch")]
    Stretch,
    #[serde(rename = "baseline")]
    Baseline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Position {
    Relative,
    Absolute,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Display {
    Flex,
    None,
    Grid,
    Block,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Overflow {
    Visible,
    Hidden,
    Clip,
    ClipX,
    ClipY,
}

/// `scale`: one factor or `{ x, y }`.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum Scale {
    Uniform(f32),
    Axes(Vec<f32>),
}

/// An element key: unique among its siblings.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum Key {
    Num(f64),
    Str(String),
}

/// Pointer position in authored pixels, and the button for clicks and presses.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PointerEvent {
    pub x: f32,
    pub y: f32,
    pub button: Option<PointerButton>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PointerButton {
    Left,
    Right,
    Middle,
}

/// An `on_*` handler. The function stays in Lua; every handler compares equal, so new closures
/// don't count as changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Handler;

impl<'de> Deserialize<'de> for Handler {
    fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        IgnoredAny::deserialize(d).map(|_| Handler)
    }
}

impl JsonSchema for Handler {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Handler".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        generator.subschema_for::<PointerEvent>();
        json_schema!({ "x-luau": "(PointerEvent) -> ()" })
    }
}

/// Flex layout; Bevy's field names work as well as the short ones.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct Layout {
    pub w: Option<Length>,
    pub width: Option<Length>,
    pub h: Option<Length>,
    pub height: Option<Length>,
    pub min_width: Option<Length>,
    pub min_height: Option<Length>,
    pub max_width: Option<Length>,
    pub max_height: Option<Length>,
    pub left: Option<Length>,
    pub right: Option<Length>,
    pub top: Option<Length>,
    pub bottom: Option<Length>,
    pub basis: Option<Length>,
    pub flex_basis: Option<Length>,
    pub grow: Option<f32>,
    pub flex_grow: Option<f32>,
    /// Authored layouts are exact: nothing shrinks unless asked to (default 0).
    pub shrink: Option<f32>,
    pub flex_shrink: Option<f32>,
    pub aspect_ratio: Option<f32>,
    pub gap: Option<Length>,
    pub row_gap: Option<Length>,
    pub column_gap: Option<Length>,
    pub padding: Option<Edges>,
    pub margin: Option<Edges>,
    pub border: Option<Edges>,
    pub direction: Option<Direction>,
    pub flex_direction: Option<Direction>,
    /// `true` wraps the flex items; on `text`, `false` keeps the text on one line.
    pub wrap: Option<bool>,
    pub flex_wrap: Option<WrapMode>,
    pub justify: Option<Justify>,
    pub justify_content: Option<Justify>,
    pub align: Option<Align>,
    pub align_items: Option<Align>,
    pub align_self: Option<Align>,
    pub align_content: Option<Justify>,
    pub position: Option<Position>,
    pub position_type: Option<Position>,
    pub display: Option<Display>,
    pub overflow: Option<Overflow>,
}

/// What every host kind takes besides layout: colours, ordering, transform and pointer handling.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct CommonProps {
    pub key: Option<Key>,
    pub bg: Option<Color>,
    pub border_color: Option<Color>,
    /// Multiplies the alpha of this node and everything below it.
    pub opacity: Option<f32>,
    pub visible: Option<bool>,
    /// Order among siblings.
    pub z: Option<i32>,
    pub global_z: Option<i32>,
    /// `{ x, y }` lengths.
    pub translate: Option<Vec<Length>>,
    pub scale: Option<Scale>,
    /// Degrees.
    pub rotate: Option<f32>,
    /// Whether the node takes the pointer; by default nodes with a handler, art or a background do.
    pub pickable: Option<bool>,
    /// Takes the pointer without handlers, so clicks don't reach the world.
    pub block: Option<bool>,
    /// Drives the state strips below it without handlers.
    pub button: Option<bool>,
    /// Keeps clicks and presses from its handlers (hover still fires).
    pub disabled: Option<bool>,
    /// A label scenario scripts can find the node by.
    pub name: Option<String>,
    /// The original layout window this node reproduces, for the UI harness.
    pub tag: Option<String>,
    pub on_click: Option<Handler>,
    pub on_right_click: Option<Handler>,
    pub on_double_click: Option<Handler>,
    pub on_press: Option<Handler>,
    pub on_release: Option<Handler>,
    pub on_hover: Option<Handler>,
    pub on_leave: Option<Handler>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageMode {
    Stretch,
    Tile,
    TileX,
    TileY,
    Auto,
    /// Nine-slice with the `slice` border.
    Slice,
}

/// A source rectangle in the image's pixels.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct SourceRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// `image`: original UI art by name.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct ImageFields {
    /// File stem under `UTFWinAssets/images`.
    pub image: Option<String>,
    pub mode: Option<ImageMode>,
    /// Border for `mode = "slice"`, in source pixels.
    pub slice: Option<Edges>,
    /// A horizontal state strip of this many frames: 0 disabled, 1 normal, 2 hover, 3 pressed,
    /// following the nearest button at or above it.
    pub frames: Option<u32>,
    /// Fixes the strip's frame.
    pub frame: Option<u32>,
    /// The frames for disabled, normal, hover and pressed.
    pub states: Option<Vec<u32>>,
    pub rect: Option<SourceRect>,
    pub tint: Option<Color>,
    pub flip_x: Option<bool>,
    pub flip_y: Option<bool>,
}

/// A `TextStyles.css` style by name or id.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum TextStyle {
    Id(u32),
    Name(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

/// A drop shadow: `true` for the default, or its offset and colour.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum Shadow {
    On(bool),
    Custom { x: Option<f32>, y: Option<f32>, color: Option<Color> },
}

/// `text`: original text styles. String or number children are the text.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct TextFields {
    pub text: Option<String>,
    pub style: Option<TextStyle>,
    /// Pixels; overrides the style's size.
    pub size: Option<f32>,
    pub color: Option<Color>,
    pub bold: Option<bool>,
    pub text_align: Option<TextAlign>,
    pub shadow: Option<Shadow>,
}

/// Props of a host node: the common ones and those of its kind.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Props {
    pub layout: Layout,
    pub common: CommonProps,
    pub kind: KindProps,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum KindProps {
    #[default]
    Node,
    Image(ImageFields),
    Text(TextFields),
    /// A native widget's own props, for it to read as its type (see [`Prop::into_typed`]).
    Native(BTreeMap<String, Prop>),
}

impl Props {
    pub fn image(&self) -> Option<&ImageFields> {
        match &self.kind {
            KindProps::Image(i) => Some(i),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&TextFields> {
        match &self.kind {
            KindProps::Text(t) => Some(t),
            _ => None,
        }
    }

    /// The node's handlers by event name (`click`, `hover`, ...).
    pub fn handlers(&self) -> [(&'static str, bool); 7] {
        let c = &self.common;
        [
            ("click", c.on_click.is_some()),
            ("right_click", c.on_right_click.is_some()),
            ("double_click", c.on_double_click.is_some()),
            ("press", c.on_press.is_some()),
            ("release", c.on_release.is_some()),
            ("hover", c.on_hover.is_some()),
            ("leave", c.on_leave.is_some()),
        ]
    }
}

/// An untyped prop value, kept for native widgets until they read their own props type.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Prop {
    Bool(bool),
    Num(f64),
    Str(String),
    List(Vec<Prop>),
    Map(BTreeMap<String, Prop>),
}

impl Prop {
    /// Reads a native widget's props as its typed props.
    pub fn into_typed<P: DeserializeOwned>(props: &BTreeMap<String, Prop>) -> Result<P, String> {
        let map = de::value::MapDeserializer::<_, de::value::Error>::new(props.iter().map(|(k, v)| (k.as_str(), v)));
        serde_path_to_error::deserialize(map).map_err(|e| format!("{}: {}", e.path(), e.inner()))
    }
}

impl<'de> IntoDeserializer<'de, de::value::Error> for &Prop {
    type Deserializer = PropDeserializer<'de>;

    fn into_deserializer(self) -> PropDeserializer<'de> {
        PropDeserializer(self.clone(), std::marker::PhantomData)
    }
}

pub struct PropDeserializer<'de>(Prop, std::marker::PhantomData<&'de ()>);

impl<'de> de::Deserializer<'de> for PropDeserializer<'de> {
    type Error = de::value::Error;

    fn deserialize_any<V: de::Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.0 {
            Prop::Bool(b) => visitor.visit_bool(b),
            // Lua has one number type; whole numbers also read as integers.
            Prop::Num(n) if n.fract() == 0.0 && n.abs() < 9.0e15 => visitor.visit_i64(n as i64),
            Prop::Num(n) => visitor.visit_f64(n),
            Prop::Str(s) => visitor.visit_string(s),
            Prop::List(l) => visitor.visit_seq(de::value::SeqDeserializer::new(l.iter())),
            Prop::Map(m) => visitor.visit_map(de::value::MapDeserializer::new(m.iter().map(|(k, v)| (k.as_str(), v)))),
        }
    }

    fn deserialize_option<V: de::Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_some(self)
    }

    fn deserialize_enum<V: de::Visitor<'de>>(self, _: &'static str, _: &'static [&'static str], visitor: V) -> Result<V::Value, Self::Error> {
        match self.0 {
            Prop::Str(s) => visitor.visit_enum(s.into_deserializer()),
            other => PropDeserializer(other, std::marker::PhantomData).deserialize_any(visitor),
        }
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf unit unit_struct
        newtype_struct seq tuple tuple_struct map struct identifier ignored_any
    }
}

/// Keys of an element's props table that aren't props.
const RESERVED: [&str; 1] = ["children"];

/// The field names of `T`, from its schema.
fn fields<T: JsonSchema>() -> HashSet<String> {
    let schema = schemars::schema_for!(T);
    schema.get("properties").and_then(|p| p.as_object()).map_or_else(HashSet::new, |p| p.keys().cloned().collect())
}

fn known(kind: &str) -> &'static HashSet<String> {
    static COMMON: OnceLock<HashSet<String>> = OnceLock::new();
    static IMAGE: OnceLock<HashSet<String>> = OnceLock::new();
    static TEXT: OnceLock<HashSet<String>> = OnceLock::new();
    let common = || {
        let mut f = fields::<Layout>();
        f.extend(fields::<CommonProps>());
        f.extend(RESERVED.map(str::to_owned));
        f
    };
    match kind {
        "image" => IMAGE.get_or_init(|| common().into_iter().chain(fields::<ImageFields>()).collect()),
        "text" => TEXT.get_or_init(|| common().into_iter().chain(fields::<TextFields>()).collect()),
        _ => COMMON.get_or_init(common),
    }
}

/// A deserialization error's message, without mlua's prefix.
pub(crate) fn message(e: &mlua::Error) -> String {
    match e {
        mlua::Error::DeserializeError(m) => m.clone(),
        other => other.to_string(),
    }
}

/// Reads the props table as a `T`, ignoring keys `T` doesn't have. Handlers read as nil; they
/// stay in Lua.
fn read<T: DeserializeOwned>(table: &Table) -> mlua::Result<T> {
    let options = mlua::serde::DeserializeOptions::new().deny_unsupported_types(false);
    let de = mlua::serde::Deserializer::new_with_options(Value::Table(table.clone()), options);
    serde_path_to_error::deserialize(de).map_err(|e| mlua::Error::runtime(format!("prop {}: {}", e.path(), message(e.inner()))))
}

/// Reads a Lua props table as the props of a `kind` node, and its `on_*` handlers. Props the
/// kind doesn't take are an error, except on native widgets, which read their own.
pub fn from_lua(kind: &str, table: &Table) -> mlua::Result<(Props, HashMap<String, Function>)> {
    let mut handlers = HashMap::new();
    let mut own = BTreeMap::new();
    let builtin = matches!(kind, "node" | "image" | "text");
    for pair in table.pairs::<Value, Value>() {
        let (k, v) = pair?;
        let Value::String(k) = k else { continue };
        let k = k.to_str()?.to_owned();
        if let Value::Function(f) = &v {
            if !k.starts_with("on_") {
                return Err(mlua::Error::runtime(format!("prop {k:?} is a function; only on_* props take handlers")));
            }
            handlers.insert(k.clone(), f.clone());
        }
        if known(kind).contains(&k) {
            continue;
        }
        if builtin {
            return Err(mlua::Error::runtime(format!("{kind} takes no prop {k:?}")));
        }
        let de = mlua::serde::Deserializer::new(v);
        let value = serde_path_to_error::deserialize(de).map_err(|e| mlua::Error::runtime(format!("prop {k}: {}", message(e.inner()))))?;
        own.insert(k, value);
    }
    let kind = match kind {
        "node" => KindProps::Node,
        "image" => KindProps::Image(read(table)?),
        "text" => KindProps::Text(read(table)?),
        _ => KindProps::Native(own),
    };
    let mut common: CommonProps = read(table)?;
    for (name, slot) in [
        ("on_click", &mut common.on_click),
        ("on_right_click", &mut common.on_right_click),
        ("on_double_click", &mut common.on_double_click),
        ("on_press", &mut common.on_press),
        ("on_release", &mut common.on_release),
        ("on_hover", &mut common.on_hover),
        ("on_leave", &mut common.on_leave),
    ] {
        *slot = handlers.contains_key(name).then_some(Handler);
    }
    Ok((Props { layout: read(table)?, common, kind }, handlers))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mlua::Lua;

    fn props(kind: &str, source: &str) -> mlua::Result<(Props, HashMap<String, Function>)> {
        let lua = Lua::new();
        let t: Table = lua.load(source).eval()?;
        from_lua(kind, &t)
    }

    #[test]
    fn splits_handlers_and_reads_typed_values() {
        let (p, handlers) = props(
            "image",
            r#"return { key = "k", width = 72, image = "buildBG", padding = { 1, 2 }, slice = { left = 4 }, frames = 4, on_click = function() end }"#,
        )
        .unwrap();
        assert_eq!(p.layout.width, Some(Length::Px(72.0)));
        assert_eq!(p.layout.padding, Some(Edges::List(vec![Length::Px(1.0), Length::Px(2.0)])));
        assert_eq!(p.common.key, Some(Key::Str("k".into())));
        assert_eq!(p.common.on_click, Some(Handler));
        let image = p.image().unwrap();
        assert_eq!(image.image.as_deref(), Some("buildBG"));
        assert_eq!(image.slice, Some(Edges::Sides(Sides { left: Some(Length::Px(4.0)), ..Default::default() })));
        assert_eq!(image.frames, Some(4));
        assert!(handlers.contains_key("on_click"));
    }

    #[test]
    fn functions_outside_handlers_are_rejected() {
        assert!(props("node", "return { width = function() end }").is_err());
    }

    #[test]
    fn wrong_types_and_unknown_props_name_the_prop() {
        let e = props("node", r#"return { direction = "sideways" }"#).unwrap_err().to_string();
        assert!(e.contains("direction"), "{e}");
        let e = props("node", "return { image = \"x\" }").unwrap_err().to_string();
        assert!(e.contains("node takes no prop \"image\""), "{e}");
    }

    #[test]
    fn native_widgets_read_their_own_props() {
        #[derive(Deserialize, Debug, PartialEq)]
        struct Icon {
            unit: String,
            count: u32,
            tint: Option<Color>,
        }
        let (p, _) = props("unit_icon", r##"return { w = 4, unit = "tank", count = 3, tint = "#fff" }"##).unwrap();
        assert_eq!(p.layout.w, Some(Length::Px(4.0)));
        let KindProps::Native(extra) = &p.kind else { panic!("{p:?}") };
        let icon: Icon = Prop::into_typed(extra).unwrap();
        assert_eq!(icon, Icon { unit: "tank".into(), count: 3, tint: Some(Color::Str("#fff".into())) });
        let e = Prop::into_typed::<Icon>(&BTreeMap::from([("unit".into(), Prop::Num(1.0))])).unwrap_err();
        assert!(e.contains("unit"), "{e}");
    }
}
