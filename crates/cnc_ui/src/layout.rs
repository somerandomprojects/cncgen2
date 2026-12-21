//! UTFWin `.layout` files (the XML window graphs C&C (2013) inherited from Spore's UI toolkit).
//!
//! A layout is a tree of windows. Each window has an `Area` (left, top, right, bottom) relative to
//! its parent, optional drawables (images, button state strips, frames, progress bars), text, and
//! "WinProcs" that describe scaling/anchoring and effects. Images are referenced by
//! `type:group:instance` keys whose instance is the FNV-1 hash of the lowercase file stem.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use bevy::math::{Rect, Vec2};
use serde::Deserialize;

/// Resolution the HUD layouts were authored at.
pub const REFERENCE_SIZE: Vec2 = Vec2::new(1600.0, 1200.0);

// ---------- raw XML (serde) ----------

#[derive(Deserialize)]
struct RawGraph {
    #[serde(rename = "object", default)]
    objects: Vec<RawObject>,
}

#[derive(Deserialize, Clone)]
struct RawObject {
    #[serde(rename = "@cls")]
    cls: String,
    #[serde(rename = "prop", default)]
    props: Vec<RawProp>,
}

#[derive(Deserialize, Clone)]
struct RawProp {
    #[serde(rename = "@name")]
    name: String,
    #[serde(rename = "@type")]
    ty: String,
    #[serde(rename = "@value")]
    value: Option<String>,
    #[serde(rename = "@key")]
    key: Option<String>,
    #[serde(rename = "value", default)]
    values: Vec<RawValue>,
    #[serde(rename = "object", default)]
    objects: Vec<RawObject>,
    #[serde(rename = "struct", default)]
    structs: Vec<RawStruct>,
}

/// Array element: plain text, an image key, or (in object arrays) a code-registered object.
#[derive(Deserialize, Clone)]
struct RawValue {
    #[serde(rename = "@key")]
    key: Option<String>,
    #[serde(rename = "@cls")]
    cls: Option<String>,
    #[serde(rename = "$text")]
    text: Option<String>,
    #[serde(rename = "prop", default)]
    props: Vec<RawProp>,
}

impl RawValue {
    fn text(&self) -> &str {
        self.text.as_deref().unwrap_or("").trim()
    }
}

#[derive(Deserialize, Clone)]
struct RawStruct {
    #[serde(rename = "@cls")]
    cls: String,
    #[serde(rename = "prop", default)]
    props: Vec<RawProp>,
}

// ---------- typed model ----------

/// Image reference: FNV-1 hash of the lowercase file stem under `UTFWinAssets/images`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ImageKey(pub u32);

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    U32(u32),
    I32(i32),
    F32(f32),
    Bool(bool),
    Str(String),
    Rect(Rect),
    Point(Vec2),
    Image(Option<ImageKey>),
    List(Vec<Value>),
    Struct(String, Vec<(String, Value)>),
    Objects(Vec<Object>),
    Other(String),
}

/// Any `<object>`: a window, a drawable or a WinProc.
#[derive(Debug, Clone, PartialEq)]
pub struct Object {
    pub class: String,
    pub props: Vec<(String, Value)>,
}

impl Object {
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.props.iter().find(|(k, _)| k == name).map(|(_, v)| v)
    }

    pub fn u32(&self, name: &str) -> Option<u32> {
        match self.get(name)? {
            Value::U32(v) => Some(*v),
            Value::I32(v) => Some(*v as u32),
            _ => None,
        }
    }

    pub fn f32(&self, name: &str) -> Option<f32> {
        match self.get(name)? {
            Value::F32(v) => Some(*v),
            _ => None,
        }
    }

    pub fn bool(&self, name: &str) -> Option<bool> {
        match self.get(name)? {
            Value::Bool(v) => Some(*v),
            _ => None,
        }
    }

    pub fn str(&self, name: &str) -> Option<&str> {
        match self.get(name)? {
            Value::Str(v) => Some(v),
            _ => None,
        }
    }

    pub fn image(&self, name: &str) -> Option<ImageKey> {
        match self.get(name)? {
            Value::Image(k) => *k,
            _ => None,
        }
    }

    pub fn objects(&self, name: &str) -> &[Object] {
        match self.get(name) {
            Some(Value::Objects(o)) => o,
            _ => &[],
        }
    }

    /// `Borders` struct as left, top, right, bottom.
    pub fn borders(&self, name: &str) -> Option<[f32; 4]> {
        let Value::Struct(_, fields) = self.get(name)? else { return None };
        let f = |k: &str| fields.iter().find(|(n, _)| n == k).and_then(|(_, v)| if let Value::F32(x) = v { Some(*x) } else { None });
        Some([f("Left")?, f("Top")?, f("Right")?, f("Bottom")?])
    }
}

/// 0xAARRGGBB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Argb(pub u32);

impl Argb {
    pub fn alpha(self) -> u8 {
        (self.0 >> 24) as u8
    }

    pub fn rgba(self) -> [u8; 4] {
        let [a, r, g, b] = self.0.to_be_bytes();
        [r, g, b, a]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
    /// Value 3 on image drawables: fill the window.
    Fill,
}

impl Align {
    fn from_u32(v: u32) -> Align {
        match v {
            1 => Align::Center,
            2 => Align::End,
            3 => Align::Fill,
            _ => Align::Start,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Drawable {
    Image {
        image: ImageKey,
        halign: Align,
        valign: Align,
        tiled: bool,
    },
    /// Horizontal strip of button states (normal, disabled, hover, pressed).
    ButtonStates {
        image: ImageKey,
    },
    /// Overlay state strip drawn over a background image (icon).
    ImageButton {
        overlay: Option<ImageKey>,
        background: Option<ImageKey>,
    },
    Frame {
        color: Argb,
        border: [f32; 4],
    },
    ProgressBar {
        fill: Argb,
        background: Argb,
    },
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextInfo {
    pub caption: Option<String>,
    /// String table key of `Localized Text` windows.
    pub string_id: Option<String>,
    pub style: u32,
    pub color: Argb,
    pub halign: Align,
    pub valign: Align,
}

/// How a window follows its parent's size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Placement {
    /// Fixed area in the reference resolution (scaled by the RTS scaling WinProcs).
    Area,
    /// `SimpleLayout` with anchor bits (1 left, 2 top, 4 right, 8 bottom): edges keep their distance.
    Anchored(u8),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub class: String,
    pub comment: Option<String>,
    pub flags: u32,
    pub area: Rect,
    pub fill: Argb,
    pub placement: Placement,
    pub drawables: Vec<Drawable>,
    pub text: Option<TextInfo>,
    /// WinProc class names (effects, scaling) that aren't otherwise modelled.
    pub procs: Vec<String>,
    pub children: Vec<Window>,
    pub raw: Object,
}

impl Window {
    pub fn visible(&self) -> bool {
        self.flags & 1 != 0
    }

    pub fn name(&self) -> &str {
        self.comment.as_deref().unwrap_or("")
    }

    /// Path segment for this window: its comment, else its caption, else its class.
    pub fn label(&self) -> &str {
        self.comment
            .as_deref()
            .or_else(|| self.text.as_ref().and_then(|t| t.caption.as_deref()).filter(|c| !c.trim().is_empty()))
            .unwrap_or(&self.class)
    }

    /// Depth-first search by `Comment`.
    pub fn find(&self, name: &str) -> Option<&Window> {
        if self.comment.as_deref() == Some(name) {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(name))
    }

    /// Absolute rects (reference px) of every window, keyed by slash-joined comment path.
    pub fn rects(&self, origin: Vec2, parent: Rect, out: &mut Vec<(String, Rect, bool)>, path: &str) {
        let rect = self.resolve(origin, parent);
        let path = if path.is_empty() { self.label().to_owned() } else { format!("{path}/{}", self.label()) };
        out.push((path.clone(), rect, self.visible()));
        for c in &self.children {
            c.rects(rect.min, rect, out, &path);
        }
    }

    /// Absolute rect given the parent's absolute rect.
    pub fn resolve(&self, origin: Vec2, parent: Rect) -> Rect {
        match self.placement {
            Placement::Anchored(anchor) if self.area.size() == Vec2::ZERO => {
                let _ = anchor;
                parent
            }
            _ => Rect::from_corners(origin + self.area.min, origin + self.area.max),
        }
    }
}

fn parse_u32(s: &str) -> Option<u32> {
    match s.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => s.parse::<i64>().ok().map(|v| v as u32),
    }
}

fn floats(s: &str) -> Vec<f32> {
    s.split(',').filter_map(|p| p.trim().parse().ok()).collect()
}

fn scalar(ty: &str, v: &str) -> Value {
    match ty {
        "uint32" | "uint8" => parse_u32(v).map_or(Value::Other(v.to_owned()), Value::U32),
        "int32" => v.parse().map_or(Value::Other(v.to_owned()), Value::I32),
        "float" => v.parse().map_or(Value::Other(v.to_owned()), Value::F32),
        "bool" => Value::Bool(v.eq_ignore_ascii_case("true")),
        "string" => Value::Str(v.to_owned()),
        "rectf" => match floats(v)[..] {
            [l, t, r, b] => Value::Rect(Rect { min: Vec2::new(l, t), max: Vec2::new(r, b) }),
            _ => Value::Other(v.to_owned()),
        },
        "pointf" => match floats(v)[..] {
            [x, y] => Value::Point(Vec2::new(x, y)),
            _ => Value::Other(v.to_owned()),
        },
        _ => Value::Other(v.to_owned()),
    }
}

fn image_key(key: &str) -> Option<ImageKey> {
    key.rsplit(':').next().and_then(|h| u32::from_str_radix(h, 16).ok()).filter(|h| *h != 0).map(ImageKey)
}

impl From<RawProp> for Value {
    fn from(p: RawProp) -> Value {
        if p.ty == "image" {
            return match (&p.key, p.values.len()) {
                (Some(k), _) => Value::Image(image_key(k)),
                (None, 0) => Value::Image(None),
                _ => Value::List(p.values.iter().map(|v| Value::Image(v.key.as_deref().or(Some(v.text())).and_then(image_key))).collect()),
            };
        }
        if p.ty == "object" {
            let coded = p.values.into_iter().filter_map(|v| {
                let props = v.props.into_iter().map(|q| (q.name.clone(), Value::from(q))).collect();
                v.cls.map(|class| Object { class, props })
            });
            return Value::Objects(p.objects.into_iter().map(Object::from).chain(coded).collect());
        }
        if p.ty == "struct" {
            return match p.structs.into_iter().next() {
                Some(s) => Value::Struct(s.cls, s.props.into_iter().map(|q| (q.name.clone(), Value::from(q))).collect()),
                None => Value::Other(String::new()),
            };
        }
        match p.value {
            Some(v) => scalar(&p.ty, &v),
            None => Value::List(p.values.iter().map(|v| scalar(&p.ty, v.text())).collect()),
        }
    }
}

impl From<RawObject> for Object {
    fn from(o: RawObject) -> Object {
        Object { class: o.cls, props: o.props.into_iter().map(|p| (p.name.clone(), Value::from(p))).collect() }
    }
}

fn drawable(o: &Object) -> Drawable {
    match o.class.as_str() {
        "ImageDrawable" => match o.image("Image") {
            Some(image) => Drawable::Image {
                image,
                halign: Align::from_u32(o.u32("AlignmentHorizontal").unwrap_or(0)),
                valign: Align::from_u32(o.u32("AlignmentVertical").unwrap_or(0)),
                tiled: o.u32("Tiling").unwrap_or(0) != 0,
            },
            None => Drawable::Other("ImageDrawable without image".into()),
        },
        "ButtonDrawableStandard" | "ButtonDrawableRadio" => match o.image("Image") {
            Some(image) => Drawable::ButtonStates { image },
            None => Drawable::Other(o.class.clone()),
        },
        "ImageButtonDrawable" | "ImageRadioButtonDrawable" => {
            Drawable::ImageButton { overlay: o.image("Overlay Image").or_else(|| o.image("Image")), background: o.image("Background Image") }
        }
        "FrameDrawable" => {
            let color = match o.get("Style") {
                Some(Value::Struct(_, f)) => f.iter().find_map(|(k, v)| match (k.as_str(), v) {
                    ("Color", Value::U32(c)) => Some(Argb(*c)),
                    _ => None,
                }),
                _ => None,
            };
            Drawable::Frame { color: color.unwrap_or(Argb(0xffffffff)), border: o.borders("BorderWidth").unwrap_or([1.0; 4]) }
        }
        "ProgressBarDrawable" => {
            Drawable::ProgressBar { fill: Argb(o.u32("Full Color").unwrap_or(0xffffffff)), background: Argb(o.u32("Background Color").unwrap_or(0)) }
        }
        other => Drawable::Other(other.to_owned()),
    }
}

impl From<Object> for Window {
    fn from(o: Object) -> Window {
        let mut procs = Vec::new();
        let mut placement = Placement::Area;
        for p in o.objects("WinProcs") {
            if p.class == "SimpleLayout" {
                placement = Placement::Anchored(p.u32("Anchor").unwrap_or(15) as u8);
            }
            procs.push(p.class.clone());
        }
        let drawables = ["FillDrawable", "ButtonDrawable", "Drawables"].iter().flat_map(|k| o.objects(k)).map(drawable).collect();
        let is_text = matches!(o.class.as_str(), "Text" | "Localized Text") || o.get("Caption").is_some();
        let text = is_text.then(|| TextInfo {
            caption: o.str("Caption").map(str::to_owned),
            string_id: o.str("HAL String ID").map(str::to_owned).filter(|s| !s.is_empty()),
            style: o.u32("TextFont").unwrap_or(1),
            color: Argb(o.u32("TextColor").unwrap_or(0xffffffff)),
            halign: Align::from_u32(o.u32("HorizontalAlign").or(o.u32("CaptionHAlign")).unwrap_or(0)),
            valign: Align::from_u32(o.u32("VerticalAlign").or(o.u32("CaptionVAlign")).unwrap_or(0)),
        });
        Window {
            class: o.class.clone(),
            comment: o.str("Comment").or(o.str("Commment")).map(str::to_owned).filter(|s| !s.is_empty()),
            flags: o.u32("WindowFlags").unwrap_or(0x3),
            area: match o.get("Area") {
                Some(Value::Rect(r)) => *r,
                _ => Rect::default(),
            },
            fill: Argb(o.u32("FillColor").unwrap_or(0)),
            placement,
            drawables,
            text,
            procs,
            children: o.objects("Children").iter().cloned().map(Window::from).collect(),
            raw: o,
        }
    }
}

/// A parsed `.layout` file.
#[derive(Debug, Clone)]
pub struct Layout {
    pub name: String,
    pub roots: Vec<Window>,
}

impl Layout {
    pub fn parse(name: &str, xml: &str) -> Result<Layout> {
        let graph: RawGraph = quick_xml::de::from_str(xml.trim_start_matches('\u{feff}')).with_context(|| format!("parsing layout {name}"))?;
        Ok(Layout { name: name.to_owned(), roots: graph.objects.into_iter().map(|o| Window::from(Object::from(o))).collect() })
    }

    pub fn root(&self) -> Option<&Window> {
        self.roots.first()
    }
}

/// FNV-1 (32-bit) as used for UTFWin resource keys.
pub fn fnv1(s: &str) -> u32 {
    s.bytes().fold(0x811c_9dc5u32, |h, b| h.wrapping_mul(0x0100_0193) ^ b as u32)
}

/// The `UTFWinAssets` folder: layouts by name, images by key, fonts by family, text styles by id.
pub struct UiAssets {
    pub root: PathBuf,
    layouts: HashMap<String, PathBuf>,
    images: HashMap<ImageKey, PathBuf>,
    pub styles: HashMap<u32, TextStyle>,
    fonts: Vec<PathBuf>,
}

/// One rule from `TextStyles.css`, inheritance already applied.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TextStyle {
    pub name: String,
    pub family: Option<String>,
    pub size: Option<f32>,
    pub bold: bool,
    pub italic: bool,
    pub color: Option<Argb>,
}

impl UiAssets {
    /// `game_root` is the install directory (parent of `Data`).
    pub fn scan(game_root: &Path) -> Result<UiAssets> {
        let root = game_root.join("UTFWinAssets");
        let mut layouts = HashMap::new();
        let mut images = HashMap::new();
        let mut fonts = Vec::new();
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
                let path = entry?.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let (Some(stem), Some(ext)) = (path.file_stem().and_then(|s| s.to_str()), path.extension().and_then(|e| e.to_str())) else {
                    continue;
                };
                match ext.to_ascii_lowercase().as_str() {
                    "layout" => {
                        layouts.insert(stem.to_ascii_lowercase(), path.clone());
                    }
                    "png" | "jpg" | "tga" | "bmp" => {
                        images.entry(ImageKey(fnv1(&stem.to_ascii_lowercase()))).or_insert(path.clone());
                    }
                    "ttf" | "otf" => fonts.push(path.clone()),
                    _ => {}
                }
            }
        }
        let css = std::fs::read_to_string(root.join("TextStyles.css")).unwrap_or_default();
        Ok(UiAssets { root, layouts, images, styles: parse_styles(&css), fonts })
    }

    pub fn from_data_dir(data_dir: &Path) -> Result<UiAssets> {
        Self::scan(data_dir.parent().context("data directory has no parent")?)
    }

    pub fn font_files(&self) -> &[PathBuf] {
        &self.fonts
    }

    pub fn layout_names(&self) -> Vec<&str> {
        let mut v: Vec<&str> = self.layouts.keys().map(String::as_str).collect();
        v.sort();
        v
    }

    pub fn load_layout(&self, name: &str) -> Result<Layout> {
        let key = name.trim_end_matches(".layout").to_ascii_lowercase();
        let path = self.layouts.get(&key).with_context(|| format!("layout {name} not found"))?;
        Layout::parse(name, &std::fs::read_to_string(path)?)
    }

    pub fn image_path(&self, key: ImageKey) -> Option<&Path> {
        self.images.get(&key).map(PathBuf::as_path)
    }

    /// Image file by stem name, e.g. `buildBG`.
    pub fn image_by_name(&self, stem: &str) -> Option<&Path> {
        self.image_path(ImageKey(fnv1(&stem.to_ascii_lowercase())))
    }

    /// Text style by id, with the family dropped when no shipped font provides it (so text falls
    /// back to the default font instead of not rendering).
    pub fn style(&self, id: u32) -> Option<TextStyle> {
        let mut style = self.styles.get(&id)?.clone();
        if self.font_for(&style).is_none() {
            style.family = None;
        }
        Some(style)
    }

    /// Best font file for a CSS family: file stems compared without spaces/case, then weight/style.
    pub fn font_for(&self, style: &TextStyle) -> Option<&Path> {
        let family = style.family.as_deref()?.to_ascii_lowercase().replace(' ', "");
        let mut candidates: Vec<&PathBuf> = self
            .fonts
            .iter()
            .filter(|p| {
                p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.to_ascii_lowercase().replace(['-', '_', ' '], "").starts_with(&family))
            })
            .collect();
        candidates.sort_by_key(|p| {
            let s = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
            let bold = s.contains("bol") || s.ends_with('b') || s.contains("bi");
            let italic = s.contains("ita") || s.ends_with('i');
            (bold != style.bold) as u8 + (italic != style.italic) as u8 + s.contains("ex") as u8
        });
        candidates.first().map(|p| p.as_path())
    }
}

/// `Name(id) : Parent { key: value; ... }` rules; ids are decimal or hex.
fn parse_styles(css: &str) -> HashMap<u32, TextStyle> {
    let text: String = css.lines().map(|l| l.split("//").next().unwrap_or("")).collect::<Vec<_>>().join("\n");
    let mut by_name: HashMap<String, (Option<String>, TextStyle, Option<u32>)> = HashMap::new();
    for rule in text.split('}') {
        let Some((head, body)) = rule.split_once('{') else { continue };
        let (selector, parent) = match head.split_once(':') {
            Some((s, p)) => (s.trim(), Some(p.trim().to_owned())),
            None => (head.trim(), None),
        };
        let (name, id) = match selector.split_once('(') {
            Some((n, rest)) => (n.trim().to_owned(), parse_u32(rest.trim_end_matches(')').trim())),
            None => (selector.to_owned(), None),
        };
        let mut style = TextStyle { name: name.clone(), ..Default::default() };
        for decl in body.split(';') {
            let Some((k, v)) = decl.split_once(':') else { continue };
            let v = v.trim().trim_matches('"');
            match k.trim() {
                "font-family" => style.family = Some(v.to_owned()),
                "font-size" => style.size = v.trim_end_matches("px").trim_end_matches("pt").parse().ok(),
                "font-weight" => style.bold = v == "bold",
                "font-style" => style.italic = v == "italic" || v == "oblique",
                "color" => style.color = v.strip_prefix('#').and_then(|h| u32::from_str_radix(h, 16).ok()).map(Argb),
                _ => {}
            }
        }
        by_name.insert(name, (parent, style, id));
    }
    let resolve = |name: &str| -> TextStyle {
        let mut chain = Vec::new();
        let mut cur = Some(name.to_owned());
        while let Some(n) = cur.take() {
            if chain.len() > 8 {
                break;
            }
            if let Some((parent, style, _)) = by_name.get(&n) {
                chain.push(style.clone());
                cur = parent.clone();
            }
        }
        let mut out = TextStyle { name: name.to_owned(), ..Default::default() };
        for s in chain.iter().rev() {
            out.family = s.family.clone().or(out.family);
            out.size = s.size.or(out.size);
            out.bold |= s.bold;
            out.italic |= s.italic;
            out.color = s.color.or(out.color);
        }
        out
    };
    by_name.iter().filter_map(|(name, (_, _, id))| id.map(|id| (id, resolve(name)))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_window_tree_with_typed_props() {
        let xml = r#"<?xml version="1.0"?><graph class="Layout" type="Layout">
          <object cls="Window" clsid="1">
            <prop name="WindowFlags" propid="1" type="uint32" value="0x00002003" />
            <prop name="Area" propid="2" type="rectf" value="10,20,110,70" />
            <prop name="Comment" propid="Comment" type="string" value="Box" />
            <prop name="FillDrawable" propid="3" type="object">
              <object cls="ImageDrawable" clsid="4">
                <prop name="Image" propid="5" type="image" key="2f7d0004:4f5ee58d:000000009dcb1886" />
                <prop name="AlignmentHorizontal" propid="6" type="uint32" value="3" />
                <prop name="AlignmentVertical" propid="7" type="uint32" value="3" />
                <prop name="Tiling" propid="8" type="uint32" value="1" />
              </object>
            </prop>
            <prop name="Children" propid="9" type="object" count="1">
              <object cls="Localized Text" clsid="a">
                <prop name="Area" propid="2" type="rectf" value="1,2,3,4" />
                <prop name="HAL String ID" propid="b" type="string" value="HUD_MenuButton" />
                <prop name="Text Scaling" propid="c" type="int32" count="2"><value>10</value><value>50</value></prop>
              </object>
            </prop>
          </object></graph>"#;
        let layout = Layout::parse("t", xml).unwrap();
        let root = layout.root().unwrap();
        assert!(root.visible());
        assert_eq!(root.name(), "Box");
        assert_eq!(root.area, Rect::new(10.0, 20.0, 110.0, 70.0));
        assert_eq!(root.drawables, vec![Drawable::Image { image: ImageKey(0x9dcb1886), halign: Align::Fill, valign: Align::Fill, tiled: true }]);
        let text = root.children[0].text.as_ref().unwrap();
        assert_eq!(text.string_id.as_deref(), Some("HUD_MenuButton"));
        assert_eq!(root.children[0].raw.get("Text Scaling"), Some(&Value::List(vec![Value::I32(10), Value::I32(50)])));
    }

    #[test]
    fn image_keys_hash_lowercase_stems() {
        // `ImageButtonStates.png` is referenced as 9dcb1886 throughout the HUD layouts.
        assert_eq!(fnv1("imagebuttonstates"), 0x9dcb1886);
    }

    #[test]
    fn text_styles_inherit_and_map_ids() {
        let css = "Base(1) { font-family:\"Verdana\"; font-size:12px; }\nChild(0x10) : Base { font-weight:bold; color:#ffff0000; }";
        let styles = parse_styles(css);
        let child = &styles[&0x10];
        assert_eq!((child.family.as_deref(), child.size, child.bold), (Some("Verdana"), Some(12.0), true));
        assert_eq!(child.color, Some(Argb(0xffff0000)));
    }
}
