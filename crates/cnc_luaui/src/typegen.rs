//! Luau definition files from Rust types: the schemas `schemars` derives for serde types, turned
//! into Luau type aliases and `declare`d globals for `luau-lsp`.
//!
//! Mapping: structs are tables (fields that may be missing are optional), internally tagged
//! enums are unions of tables told apart by their tag, unit enums are unions of string literals,
//! untagged enums are unions, `Option<T>` is `T?`, sequences are `{ T }`, maps `{ [string]: T }`.
//! A schema with an `x-luau` string is that Luau type verbatim (functions, which JSON Schema
//! can't describe).

use std::collections::BTreeMap;
use std::fmt::Write;

use schemars::generate::SchemaSettings;
use schemars::{JsonSchema, SchemaGenerator};
use serde_json::{Map, Value};

use crate::props::{CommonProps, ImageFields, Layout, PointerEvent, TextFields};

/// A definitions file being put together.
pub struct Definitions {
    generator: SchemaGenerator,
    /// Luau names for schema definitions that differ from their Rust names.
    renames: BTreeMap<String, String>,
    /// Declarations, in order.
    body: String,
}

impl Default for Definitions {
    fn default() -> Self {
        Definitions { generator: SchemaGenerator::new(SchemaSettings::draft2020_12()), renames: BTreeMap::new(), body: String::new() }
    }
}

impl Definitions {
    /// The Luau type of `T`, defining the named types it uses.
    pub fn ty<T: JsonSchema>(&mut self) -> String {
        let schema = self.generator.subschema_for::<T>();
        self.expr(schema.as_value(), 0)
    }

    /// Defines `T` under the Luau name `name`.
    pub fn named<T: JsonSchema>(&mut self, name: &str) -> String {
        let schema = self.generator.subschema_for::<T>();
        if let Some(def) = schema.as_value().get("$ref").and_then(Value::as_str).and_then(|r| r.strip_prefix("#/$defs/")) {
            self.renames.insert(def.to_owned(), name.to_owned());
        }
        name.to_owned()
    }

    /// The schema of `T` itself, without defining `T` (the types it uses are defined).
    pub fn object<T: JsonSchema>(&mut self) -> Value {
        let mut generator = SchemaGenerator::new(SchemaSettings::draft2020_12());
        let mut root = generator.root_schema_for::<T>().to_value();
        if let Some(Value::Object(d)) = root.as_object_mut().and_then(|r| r.remove("$defs")) {
            self.generator.definitions_mut().extend(d);
        }
        root
    }

    /// The Luau type of a schema from [`Definitions::object`].
    pub fn expr_of(&self, schema: &Value) -> String {
        self.expr(schema, 0)
    }

    /// The description (doc comment) of `T`, if it has one.
    pub fn description<T: JsonSchema>(&mut self) -> Option<String> {
        let schema = self.generator.subschema_for::<T>();
        let resolved = self.resolve(schema.as_value()).clone();
        resolved.get("description").and_then(Value::as_str).map(str::to_owned)
    }

    /// Appends declarations verbatim.
    pub fn raw(&mut self, text: &str) {
        self.body.push_str(text);
        if !text.ends_with('\n') {
            self.body.push('\n');
        }
    }

    /// `declare name: { fn: (params) -> ret, ... }` from `(doc, name, params, ret)` entries.
    pub fn declare_table(&mut self, doc: Option<&str>, name: &str, entries: &[(Option<String>, String, String)]) {
        let mut out = String::new();
        comment(&mut out, doc, 0);
        writeln!(out, "declare {name}: {{").unwrap();
        for (doc, field, ty) in entries {
            comment(&mut out, doc.as_deref(), 1);
            writeln!(out, "\t{}: {ty},", key(field)).unwrap();
        }
        out.push_str("}\n\n");
        self.raw(&out);
    }

    /// The finished file: `header` comment lines, the type aliases, then the declarations.
    pub fn render(&self, header: &str) -> String {
        let mut out: String = header.lines().map(|l| format!("-- {l}").trim_end().to_owned() + "\n").collect();
        out.push('\n');
        for (name, schema) in self.generator.definitions() {
            if inline_def(schema) {
                continue;
            }
            let luau = self.renames.get(name).cloned().unwrap_or_else(|| name.clone());
            comment(&mut out, schema.get("description").and_then(Value::as_str), 0);
            let ty = self.expr(schema, 0);
            let sep = if ty.starts_with('\n') { "" } else { " " };
            writeln!(out, "export type {luau} ={sep}{ty}\n").unwrap();
        }
        out.push_str(&self.body);
        out
    }

    fn resolve<'a>(&'a self, schema: &'a Value) -> &'a Value {
        match schema.get("$ref").and_then(Value::as_str).and_then(|r| r.strip_prefix("#/$defs/")) {
            Some(name) => self.generator.definitions().get(name).unwrap_or(schema),
            None => schema,
        }
    }

    /// Luau for a schema, as written at indentation `depth`.
    fn expr(&self, schema: &Value, depth: usize) -> String {
        let Some(obj) = schema.as_object() else {
            return if schema == &Value::Bool(false) { "never".into() } else { "unknown".into() };
        };
        if let Some(luau) = obj.get("x-luau").and_then(Value::as_str) {
            return luau.to_owned();
        }
        if let Some(name) = obj.get("$ref").and_then(Value::as_str).and_then(|r| r.strip_prefix("#/$defs/")) {
            let def = self.generator.definitions().get(name);
            return match def {
                Some(d) if inline_def(d) => self.expr(d, depth),
                _ => self.renames.get(name).cloned().unwrap_or_else(|| name.to_owned()),
            };
        }
        if let Some(c) = obj.get("const") {
            return literal(c);
        }
        if let Some(Value::Array(values)) = obj.get("enum") {
            return union(values.iter().map(literal).collect());
        }
        for key in ["oneOf", "anyOf"] {
            if let Some(Value::Array(options)) = obj.get(key) {
                let multiline = options.iter().any(|o| self.resolve(o).get("properties").is_some() && o.get("$ref").is_none());
                let parts: Vec<String> = options.iter().map(|o| self.expr(o, depth + usize::from(multiline))).collect();
                if multiline {
                    let mut out = String::new();
                    for (o, p) in options.iter().zip(&parts) {
                        out.push('\n');
                        comment(&mut out, o.get("description").and_then(Value::as_str), depth + 1);
                        write!(out, "{}| {p}", "\t".repeat(depth + 1)).unwrap();
                    }
                    return out;
                }
                return union(parts);
            }
        }
        if let Some(Value::Array(all)) = obj.get("allOf")
            && let [one] = &all[..]
        {
            return self.expr(one, depth);
        }
        let types: Vec<&str> = match obj.get("type") {
            Some(Value::String(t)) => vec![t.as_str()],
            Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        if types.is_empty() {
            return "unknown".into();
        }
        union(types.iter().map(|t| self.typed(obj, t, depth)).collect())
    }

    fn typed(&self, obj: &Map<String, Value>, ty: &str, depth: usize) -> String {
        match ty {
            "string" => "string".into(),
            "number" | "integer" => "number".into(),
            "boolean" => "boolean".into(),
            "null" => "nil".into(),
            "array" => {
                let item = match (obj.get("items"), obj.get("prefixItems")) {
                    (Some(items), _) => self.expr(items, depth),
                    (None, Some(Value::Array(prefix))) => {
                        let mut parts: Vec<String> = prefix.iter().map(|p| self.expr(p, depth)).collect();
                        parts.dedup();
                        union(parts)
                    }
                    _ => "unknown".into(),
                };
                format!("{{ {item} }}")
            }
            "object" => self.table(obj, depth),
            other => panic!("schema type {other:?} has no Luau equivalent"),
        }
    }

    fn table(&self, obj: &Map<String, Value>, depth: usize) -> String {
        let props = obj.get("properties").and_then(Value::as_object);
        let required: Vec<&str> = obj.get("required").and_then(Value::as_array).map_or(vec![], |r| r.iter().filter_map(Value::as_str).collect());
        let Some(props) = props.filter(|p| !p.is_empty()) else {
            return match obj.get("additionalProperties") {
                Some(Value::Object(v)) => format!("{{ [string]: {} }}", self.expr(&Value::Object(v.clone()), depth)),
                _ => "{}".into(),
            };
        };
        let indent = "\t".repeat(depth + 1);
        let mut out = String::from("{\n");
        for (name, schema) in props {
            comment(&mut out, schema.get("description").and_then(Value::as_str), depth + 1);
            let mut ty = self.expr(schema, depth + 1);
            if !required.contains(&name.as_str()) {
                ty = optional(ty);
            }
            writeln!(out, "{indent}{}: {ty},", key(name)).unwrap();
        }
        write!(out, "{}}}", "\t".repeat(depth)).unwrap();
        out
    }
}

/// Definitions of primitives (transparent newtypes) are written where they're used.
fn inline_def(schema: &Value) -> bool {
    let Some(obj) = schema.as_object() else { return true };
    if ["enum", "const", "oneOf", "anyOf", "allOf", "x-luau", "properties", "additionalProperties"].iter().any(|k| obj.contains_key(*k)) {
        return false;
    }
    let primitive = |t: &Value| matches!(t.as_str(), Some("string" | "number" | "integer" | "boolean" | "null"));
    match obj.get("type") {
        Some(Value::Array(ts)) => ts.iter().all(primitive),
        Some(t) => primitive(t),
        None => false,
    }
}

fn literal(v: &Value) -> String {
    match v {
        Value::String(s) => format!("{s:?}"),
        Value::Bool(b) => b.to_string(),
        Value::Null => "nil".into(),
        Value::Number(_) => "number".into(),
        _ => "unknown".into(),
    }
}

fn union(mut parts: Vec<String>) -> String {
    let nil = parts.iter().any(|p| p == "nil");
    parts.retain(|p| p != "nil");
    parts.dedup();
    let body = match &parts[..] {
        [] => return "nil".into(),
        [one] => one.clone(),
        many => many.join(" | "),
    };
    if nil { optional(body) } else { body }
}

/// `ty?`, parenthesised where needed.
fn optional(ty: String) -> String {
    if ty.ends_with('?') || ty == "unknown" || ty == "nil" {
        ty
    } else if ty.contains(" | ") || ty.contains("->") || ty.starts_with('\n') {
        format!("({ty})?")
    } else {
        format!("{ty}?")
    }
}

fn key(name: &str) -> String {
    let ident =
        name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if ident { name.to_owned() } else { format!("[{name:?}]") }
}

fn comment(out: &mut String, doc: Option<&str>, depth: usize) {
    for line in doc.into_iter().flat_map(str::lines) {
        writeln!(out, "{}-- {}", "\t".repeat(depth), line.trim_end()).unwrap();
    }
}

/// The tag field and the variants (name, fields in order) of an internally tagged enum.
pub fn tagged_variants<A: JsonSchema>() -> Result<(String, Vec<(String, Vec<String>)>), String> {
    let mut generator = SchemaGenerator::new(SchemaSettings::draft2020_12());
    let schema = generator.root_schema_for::<A>();
    let options = schema.get("oneOf").and_then(Value::as_array).ok_or("actions must be an internally tagged enum")?;
    let mut tag = None;
    let mut variants = Vec::new();
    for option in options {
        let props = option.get("properties").and_then(Value::as_object).ok_or("each action must be a struct or unit variant")?;
        let (field, name) = props
            .iter()
            .find_map(|(k, v)| Some((k.clone(), v.get("const")?.as_str()?.to_owned())))
            .ok_or("actions must be an internally tagged enum")?;
        if tag.get_or_insert_with(|| field.clone()) != &field {
            return Err("actions must share one tag field".into());
        }
        variants.push((name, props.keys().filter(|k| **k != field).cloned().collect()));
    }
    Ok((tag.ok_or("an action enum needs variants")?, variants))
}

/// `act`: a function per variant of the internally tagged enum `A`, taking its fields in order.
pub fn actions<A: JsonSchema>(defs: &mut Definitions, doc: Option<&str>) {
    // The enum itself isn't a Luau type, only its variants' fields.
    let root = defs.object::<A>();
    let (tag, _) = tagged_variants::<A>().expect("an internally tagged action enum");
    let mut entries = Vec::new();
    for option in root.get("oneOf").and_then(Value::as_array).into_iter().flatten() {
        let props = option.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
        let required: Vec<&str> = option.get("required").and_then(Value::as_array).map_or(vec![], |r| r.iter().filter_map(Value::as_str).collect());
        let name = props.get(&tag).and_then(|t| t.get("const")).and_then(Value::as_str).unwrap_or_default().to_owned();
        let params: Vec<String> = props
            .iter()
            .filter(|(k, _)| **k != tag)
            .map(|(k, s)| {
                let ty = defs.expr(s, 1);
                format!("{k}: {}", if required.contains(&k.as_str()) { ty } else { optional(ty) })
            })
            .collect();
        let doc = option.get("description").and_then(Value::as_str).map(str::to_owned);
        entries.push((doc, name, format!("({}) -> ()", params.join(", "))));
    }
    defs.declare_table(doc, "act", &entries);
}

/// Props every host kind takes: layout, colours, ordering, transform and pointer handling.
#[derive(JsonSchema)]
#[allow(dead_code)]
struct NodeProps {
    #[serde(flatten)]
    layout: Layout,
    #[serde(flatten)]
    common: CommonProps,
}

/// A native widget kind and its own props type, for the element constructor.
pub struct NativeKind {
    pub kind: &'static str,
    pub props: fn(&mut Definitions) -> Value,
}

impl NativeKind {
    pub fn new<P: JsonSchema>(kind: &'static str) -> NativeKind {
        NativeKind { kind, props: |defs| defs.object::<P>() }
    }
}

/// `unit_icon` -> `UnitIconProps`.
fn props_alias(kind: &str) -> String {
    let pascal: String = kind
        .split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next().map_or(String::new(), |f| f.to_ascii_uppercase().to_string() + c.as_str())
        })
        .collect();
    format!("{pascal}Props")
}

/// The runtime's own globals: `h` with typed props per host kind (`natives` too), the hooks and
/// `loc`.
pub fn framework(defs: &mut Definitions, natives: &[NativeKind]) {
    defs.ty::<PointerEvent>();
    defs.named::<NodeProps>("NodeProps");
    let common = defs.object::<NodeProps>();
    let mut own = vec![("image", defs.object::<ImageFields>()), ("text", defs.object::<TextFields>())];
    for n in natives {
        own.push((n.kind, (n.props)(defs)));
    }
    // Written out in full: Luau doesn't check string literals against an intersection's fields.
    let mut aliases = String::new();
    let mut overloads = vec!["((kind: \"node\", props: NodeProps?, children: Child?) -> Child)".to_owned()];
    for (kind, fields) in &own {
        let alias = props_alias(kind);
        let mut merged = common.clone();
        for key in ["properties", "required"] {
            match (merged.get_mut(key), fields.get(key)) {
                (Some(Value::Object(m)), Some(Value::Object(f))) => m.extend(f.clone()),
                (Some(Value::Array(m)), Some(Value::Array(f))) => m.extend(f.iter().cloned()),
                (None, Some(f)) => {
                    merged[key] = f.clone();
                }
                _ => {}
            }
        }
        comment(&mut aliases, fields.get("description").and_then(Value::as_str), 0);
        writeln!(aliases, "export type {alias} = {}\n", defs.expr_of(&merged)).unwrap();
        overloads.push(format!("((kind: {kind:?}, props: {alias}?, children: Child?) -> Child)"));
    }
    overloads.push("(<P>(component: (P) -> Child, props: P, children: Child?) -> Child)".into());
    overloads.push("((component: () -> Child) -> Child)".into());
    defs.raw(&format!(
        r#"{aliases}-- What `h` builds; only the runtime reads it.
export type Element = {{ kind: unknown, props: unknown, children: unknown, key: unknown }}

-- What a component returns and what children are: elements, text, nested lists; booleans and
-- `nil` are skipped.
export type Child = Element | string | number | boolean | nil | {{ Child }}

-- An element: a host kind with its props, or a component with its props. Returns `Child`
-- rather than `Element` because Luau types an array literal by its first item, and children
-- lists like `{{ h(A), cond and h(B) }}` have to start out as `Child`.
declare h: {}

-- Sets a state to a value, or to a function of the current one.
export type Setter<T> = ((T) -> ()) & (((T) -> T) -> ())

-- State kept across renders (initially `initial`, or what it returns), and its setter.
declare use_state: (<T>(initial: () -> T) -> (T, Setter<T>)) & (<T>(initial: T) -> (T, Setter<T>))
-- Runs after rendering when a dependency changed (every render without `deps`); may return a
-- cleanup function.
declare function use_effect(effect: () -> (() -> ())?, deps: {{ unknown }}?): ()
-- Recomputes when a dependency changed.
declare function use_memo<T>(compute: () -> T, deps: {{ unknown }}?): T
-- A table whose `current` field survives re-renders.
declare function use_ref<T>(initial: T): {{ current: T }}
-- Re-renders every frame; returns the time in seconds and the frame's delta.
declare function use_frame(): (number, number)

-- Localised strings: `loc("KEY", fallback)` is the string, else `fallback`, else the key.
declare function loc(key: string, fallback: string?): string
"#,
        overloads.join("\n\t& ")
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};

    /// A thing.
    #[derive(Serialize, JsonSchema)]
    #[allow(dead_code)]
    struct Thing {
        id: u64,
        /// Missing while unknown.
        name: Option<String>,
        parts: Option<Vec<Part>>,
        tags: BTreeMap<String, f32>,
        pair: (f32, f32),
        #[serde(default)]
        level: u32,
    }

    #[derive(Serialize, JsonSchema)]
    #[allow(dead_code)]
    struct Part {
        def: String,
    }

    #[derive(Serialize, JsonSchema)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    #[allow(dead_code)]
    enum Pick {
        None,
        One { thing: Thing },
    }

    /// How many.
    #[derive(Serialize, JsonSchema)]
    #[serde(transparent)]
    #[allow(dead_code)]
    struct Count(i64);

    #[derive(Deserialize, JsonSchema)]
    #[serde(tag = "type", rename_all = "snake_case")]
    #[allow(dead_code)]
    enum Act {
        /// Queue one.
        Enqueue {
            producer: u64,
            unit: String,
        },
        Pause,
    }

    #[test]
    fn structs_enums_options_and_maps_become_luau_types() {
        let mut defs = Definitions::default();
        assert_eq!(defs.ty::<Pick>(), "Pick");
        assert_eq!(defs.ty::<Count>(), "number");
        let out = defs.render("header");
        assert!(out.starts_with("-- header\n"), "{out}");
        let thing = "-- A thing.\nexport type Thing = {\n\tid: number,\n\t-- Missing while unknown.\n\tname: string?,\n\tparts: { Part }?,\n\ttags: { [string]: number },\n\tpair: { number },\n\tlevel: number?,\n}\n";
        assert!(out.contains(thing), "{out}");
        assert!(out.contains("export type Pick =\n\t| {\n\t\tkind: \"none\",\n\t}\n\t| {\n\t\tkind: \"one\",\n\t\tthing: Thing,\n\t}\n"), "{out}");
        assert!(!out.contains("Count"), "primitives are inlined: {out}");
    }

    #[test]
    fn actions_are_functions_taking_their_fields_in_order() {
        let mut defs = Definitions::default();
        actions::<Act>(&mut defs, None);
        let out = defs.render("h");
        assert!(
            out.contains("declare act: {\n\t-- Queue one.\n\tenqueue: (producer: number, unit: string) -> (),\n\tpause: () -> (),\n}\n"),
            "{out}"
        );
        assert_eq!(
            tagged_variants::<Act>().unwrap(),
            ("type".into(), vec![("enqueue".into(), vec!["producer".into(), "unit".into()]), ("pause".into(), vec![])])
        );
    }
}
