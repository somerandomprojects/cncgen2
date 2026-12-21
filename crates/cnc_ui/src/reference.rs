//! Ground-truth renderer: draws a layout exactly as authored, every window absolutely positioned
//! at its original pixel rect (reference resolution 1600×1200, scaled with `UiScale`).

use std::collections::HashMap;

use bevy::prelude::*;
use bevy::text::{FontWeight, Justify};

use super::layout::{Align, Argb, Drawable, ImageKey, UiAssets, Window};
use crate::loc::Strings;

/// Slash-joined window path inside its layout; reference and flex nodes share these, so their
/// computed rects can be compared.
#[derive(Component, Clone, Debug, PartialEq, Eq, Hash)]
pub struct LayoutTag(pub String);

/// Marks every node spawned by the reference renderer.
#[derive(Component)]
pub struct ReferenceNode;

/// Number of states in button state strips (normal, disabled, hover, pressed).
const BUTTON_STATES: f32 = 4.0;

/// Loaded UI images (with their pixel size) and registered fonts.
#[derive(Resource, Default)]
pub struct UiImageCache {
    images: HashMap<ImageKey, Option<(Handle<Image>, UVec2)>>,
    fonts: HashMap<std::path::PathBuf, Handle<Font>>,
}

impl UiImageCache {
    pub fn get(&mut self, assets: &UiAssets, images: &mut Assets<Image>, key: ImageKey) -> Option<(Handle<Image>, UVec2)> {
        self.images
            .entry(key)
            .or_insert_with(|| {
                let path = assets.image_path(key)?;
                let img = load_png(path)?;
                let size = img.size();
                Some((images.add(img), size))
            })
            .clone()
    }

    pub fn by_name(&mut self, assets: &UiAssets, images: &mut Assets<Image>, stem: &str) -> Option<Handle<Image>> {
        self.get(assets, images, ImageKey(super::layout::fnv1(&stem.to_ascii_lowercase()))).map(|(h, _)| h)
    }

    /// Loads the shipped fonts; styles then use them by handle (family lookup isn't reliable).
    pub fn load_fonts(&mut self, assets: &UiAssets, fonts: &mut Assets<Font>) {
        for path in assets.font_files() {
            if !self.fonts.contains_key(path)
                && let Ok(bytes) = std::fs::read(path)
            {
                self.fonts.insert(path.clone(), fonts.add(Font::from_bytes(bytes)));
            }
        }
    }

    /// `TextFont` for a style id: the matching shipped font file (weight/style chosen by file).
    pub fn text_font(&self, assets: &UiAssets, style_id: u32) -> TextFont {
        let style = assets.style(style_id);
        let mut font = TextFont { font_size: bevy::text::FontSize::Px(style.as_ref().and_then(|s| s.size).unwrap_or(12.0)), ..default() };
        if let Some(handle) = style.as_ref().and_then(|s| assets.font_for(s)).and_then(|p| self.fonts.get(p)) {
            font.font = handle.clone().into();
        } else if style.as_ref().is_some_and(|s| s.bold) {
            font.weight = FontWeight::BOLD;
        }
        font
    }
}

fn load_png(path: &std::path::Path) -> Option<Image> {
    use bevy::asset::RenderAssetUsages;
    use bevy::image::{CompressedImageFormats, ImageSampler, ImageType};
    let bytes = std::fs::read(path).ok()?;
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Image::from_buffer(
        &bytes,
        ImageType::Extension(&ext),
        CompressedImageFormats::NONE,
        true,
        ImageSampler::linear(),
        RenderAssetUsages::RENDER_WORLD,
    )
    .ok()
}

pub fn color(c: Argb) -> Color {
    let [r, g, b, a] = c.rgba();
    Color::srgba_u8(r, g, b, a)
}

fn justify(a: Align) -> (Justify, JustifyContent) {
    match a {
        Align::Center => (Justify::Center, JustifyContent::Center),
        Align::End => (Justify::Right, JustifyContent::FlexEnd),
        _ => (Justify::Left, JustifyContent::FlexStart),
    }
}

fn align_items(a: Align) -> AlignItems {
    match a {
        Align::Center => AlignItems::Center,
        Align::End => AlignItems::FlexEnd,
        _ => AlignItems::FlexStart,
    }
}

/// Context shared while spawning a layout.
pub struct Spawner<'a> {
    pub assets: &'a UiAssets,
    pub strings: Option<&'a Strings>,
    pub cache: &'a mut UiImageCache,
    pub images: &'a mut Assets<Image>,
    /// Also draw windows that are hidden until the game shows them (proxies, alternatives).
    pub show_hidden: bool,
    /// Tint applied to everything drawn (overlay mode uses translucency).
    pub tint: Color,
}

impl Spawner<'_> {
    fn tinted(&self, c: Color) -> Color {
        let t = self.tint.to_srgba();
        let s = c.to_srgba();
        Color::srgba(s.red * t.red, s.green * t.green, s.blue * t.blue, s.alpha * t.alpha)
    }

    /// Spawns `window` (and its subtree) under `parent`; `path` is the parent's tag path.
    pub fn spawn(&mut self, commands: &mut Commands, window: &Window, parent: Entity, path: &str) -> Entity {
        let path = if path.is_empty() { window.label().to_owned() } else { format!("{path}/{}", window.label()) };
        let fill = window.area.size() == Vec2::ZERO && matches!(window.placement, super::layout::Placement::Anchored(_));
        let mut node = if fill {
            Node { position_type: PositionType::Absolute, width: Val::Percent(100.0), height: Val::Percent(100.0), ..default() }
        } else {
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(window.area.min.x),
                top: Val::Px(window.area.min.y),
                width: Val::Px(window.area.width()),
                height: Val::Px(window.area.height()),
                ..default()
            }
        };
        if !window.visible() && !self.show_hidden {
            node.display = Display::None;
        }
        let entity = commands.spawn((node, LayoutTag(path.clone()), ReferenceNode, ChildOf(parent))).id();

        for d in &window.drawables {
            self.drawable(commands, entity, d);
        }
        // Plain windows carry editor captions that the game never draws.
        let draws_text = matches!(window.class.as_str(), "Text" | "Localized Text" | "Button");
        if let Some(text) = window.text.as_ref().filter(|_| draws_text) {
            let content = text
                .string_id
                .as_deref()
                .and_then(|id| self.strings.and_then(|s| s.get(id)))
                .map(str::to_owned)
                .or_else(|| text.caption.clone())
                .unwrap_or_default();
            if !content.trim().is_empty() {
                let style = self.assets.style(text.style);
                let style = style.as_ref();
                let font = self.cache.text_font(self.assets, text.style);
                let (justify_text, justify_content) = justify(text.halign);
                let text_color = style.and_then(|s| s.color).filter(|_| text.color.0 == 0xffffffff).unwrap_or(text.color);
                commands.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        width: Val::Percent(100.0),
                        height: Val::Percent(100.0),
                        justify_content,
                        align_items: align_items(text.valign),
                        ..default()
                    },
                    ReferenceNode,
                    ChildOf(entity),
                    children![(
                        Text::new(content),
                        font,
                        TextColor(self.tinted(color(text_color))),
                        TextLayout { justify: justify_text, ..default() },
                    )],
                ));
            }
        }
        for child in &window.children {
            self.spawn(commands, child, entity, &path);
        }
        entity
    }

    fn image(&mut self, key: ImageKey) -> Option<(Handle<Image>, UVec2)> {
        self.cache.get(self.assets, self.images, key)
    }

    fn layer(&self, commands: &mut Commands, parent: Entity, image: ImageNode) {
        commands.spawn((
            Node { position_type: PositionType::Absolute, width: Val::Percent(100.0), height: Val::Percent(100.0), ..default() },
            image,
            ReferenceNode,
            ChildOf(parent),
        ));
    }

    fn drawable(&mut self, commands: &mut Commands, parent: Entity, d: &Drawable) {
        let tint = self.tint;
        match d {
            Drawable::Image { image, halign, valign, tiled } => {
                let Some((handle, size)) = self.image(*image) else { return };
                let mut node = ImageNode::new(handle).with_color(tint);
                if *tiled {
                    node.image_mode = NodeImageMode::Tiled { tile_x: true, tile_y: true, stretch_value: 1.0 };
                    self.layer(commands, parent, node);
                } else if *halign == Align::Fill || *valign == Align::Fill {
                    node.image_mode = NodeImageMode::Stretch;
                    self.layer(commands, parent, node);
                } else {
                    // Natural size, aligned inside the window.
                    commands.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            width: Val::Percent(100.0),
                            height: Val::Percent(100.0),
                            justify_content: justify(*halign).1,
                            align_items: align_items(*valign),
                            ..default()
                        },
                        ReferenceNode,
                        ChildOf(parent),
                        children![(Node { width: Val::Px(size.x as f32), height: Val::Px(size.y as f32), flex_shrink: 0.0, ..default() }, node)],
                    ));
                }
            }
            Drawable::ButtonStates { image } => {
                let Some((handle, size)) = self.image(*image) else { return };
                let frame = Rect::new(0.0, 0.0, size.x as f32 / BUTTON_STATES, size.y as f32);
                self.layer(
                    commands,
                    parent,
                    ImageNode { rect: Some(frame), image_mode: NodeImageMode::Stretch, ..ImageNode::new(handle).with_color(tint) },
                );
            }
            Drawable::ImageButton { overlay, background } => {
                if let Some((handle, _)) = background.and_then(|k| self.image(k)) {
                    self.layer(commands, parent, ImageNode { image_mode: NodeImageMode::Stretch, ..ImageNode::new(handle).with_color(tint) });
                }
                if let Some((handle, size)) = overlay.and_then(|k| self.image(k)) {
                    let frame = Rect::new(0.0, 0.0, size.x as f32 / BUTTON_STATES, size.y as f32);
                    self.layer(
                        commands,
                        parent,
                        ImageNode { rect: Some(frame), image_mode: NodeImageMode::Stretch, ..ImageNode::new(handle).with_color(tint) },
                    );
                }
            }
            Drawable::Frame { color: c, border } => {
                commands.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        width: Val::Percent(100.0),
                        height: Val::Percent(100.0),
                        border: UiRect::new(Val::Px(border[0]), Val::Px(border[2]), Val::Px(border[1]), Val::Px(border[3])),
                        ..default()
                    },
                    BorderColor::all(self.tinted(color(*c))),
                    ReferenceNode,
                    ChildOf(parent),
                ));
            }
            Drawable::ProgressBar { fill, background } => {
                commands.spawn((
                    Node { position_type: PositionType::Absolute, width: Val::Percent(100.0), height: Val::Percent(100.0), ..default() },
                    BackgroundColor(self.tinted(color(*background))),
                    ReferenceNode,
                    ChildOf(parent),
                    children![(
                        Node { width: Val::Percent(60.0), height: Val::Percent(100.0), ..default() },
                        BackgroundColor(self.tinted(color(*fill)))
                    )],
                ));
            }
            Drawable::Other(_) => {}
        }
    }
}

/// Root node for a layout at the reference resolution.
pub fn reference_root(commands: &mut Commands, size: Vec2) -> Entity {
    commands.spawn((Node { position_type: PositionType::Absolute, width: Val::Px(size.x), height: Val::Px(size.y), ..default() }, ReferenceNode)).id()
}
