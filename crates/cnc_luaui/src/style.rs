//! Props to Bevy layout and colour values; the prop types and their forms are in [`crate::props`].

use bevy::prelude::*;

use crate::props::{
    self, Align, CommonProps, Direction, Display as Disp, Edges, Justify, Layout, Length, Overflow as Over, Position, Scale, WrapMode,
};

pub fn val(l: &Length) -> Option<Val> {
    match l {
        Length::Px(n) => Some(Val::Px(*n)),
        Length::Str(s) => {
            let s = s.trim();
            if s == "auto" {
                return Some(Val::Auto);
            }
            let (number, unit) = s.split_at(s.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).unwrap_or(s.len()));
            let v: f32 = number.parse().ok()?;
            match unit {
                "" | "px" => Some(Val::Px(v)),
                "%" => Some(Val::Percent(v)),
                "vw" => Some(Val::Vw(v)),
                "vh" => Some(Val::Vh(v)),
                _ => None,
            }
        }
    }
}

pub fn rect(e: &Edges) -> Option<UiRect> {
    match e {
        Edges::All(l) => val(l).map(UiRect::all),
        Edges::List(l) => match &l[..] {
            [all] => Some(UiRect::all(val(all)?)),
            [v, h] => Some(UiRect::axes(val(h)?, val(v)?)),
            [t, r, b, l] => Some(UiRect::new(val(l)?, val(r)?, val(t)?, val(b)?)),
            _ => None,
        },
        Edges::Sides(s) => {
            let side = |a: &Option<Length>, b: &Option<Length>| a.as_ref().or(b.as_ref()).and_then(val).unwrap_or(Val::ZERO);
            Some(UiRect::new(side(&s.left, &s.x), side(&s.right, &s.x), side(&s.top, &s.y), side(&s.bottom, &s.y)))
        }
    }
}

pub fn color(c: &props::Color) -> Option<Color> {
    match c {
        props::Color::Str(s) => {
            let s = s.trim();
            match s {
                "none" | "transparent" => return Some(Color::NONE),
                "white" => return Some(Color::WHITE),
                "black" => return Some(Color::BLACK),
                _ => {}
            }
            let hex = s.strip_prefix('#')?;
            let digit = |i: usize, n: usize| u8::from_str_radix(hex.get(i..i + n)?, 16).ok();
            match hex.len() {
                3 => Some(Color::srgb_u8(digit(0, 1)? * 17, digit(1, 1)? * 17, digit(2, 1)? * 17)),
                6 => Some(Color::srgb_u8(digit(0, 2)?, digit(2, 2)?, digit(4, 2)?)),
                8 => Some(Color::srgba_u8(digit(0, 2)?, digit(2, 2)?, digit(4, 2)?, digit(6, 2)?)),
                _ => None,
            }
        }
        props::Color::Rgba(c) => match c[..] {
            [r, g, b] => Some(Color::srgb(r, g, b)),
            [r, g, b, a] => Some(Color::srgba(r, g, b, a)),
            _ => None,
        },
    }
}

fn justify_content(j: Justify) -> JustifyContent {
    match j {
        Justify::Start | Justify::FlexStart => JustifyContent::FlexStart,
        Justify::End | Justify::FlexEnd => JustifyContent::FlexEnd,
        Justify::Center => JustifyContent::Center,
        Justify::Between | Justify::SpaceBetween => JustifyContent::SpaceBetween,
        Justify::Around | Justify::SpaceAround => JustifyContent::SpaceAround,
        Justify::Evenly | Justify::SpaceEvenly => JustifyContent::SpaceEvenly,
        Justify::Stretch => JustifyContent::Stretch,
    }
}

fn align_items(a: Align) -> AlignItems {
    match a {
        Align::Auto => AlignItems::Default,
        Align::Start | Align::FlexStart => AlignItems::FlexStart,
        Align::End | Align::FlexEnd => AlignItems::FlexEnd,
        Align::Center => AlignItems::Center,
        Align::Stretch => AlignItems::Stretch,
        Align::Baseline => AlignItems::Baseline,
    }
}

fn align_self(a: Align) -> AlignSelf {
    match a {
        Align::Auto => AlignSelf::Auto,
        Align::Start | Align::FlexStart => AlignSelf::FlexStart,
        Align::End | Align::FlexEnd => AlignSelf::FlexEnd,
        Align::Center => AlignSelf::Center,
        Align::Stretch => AlignSelf::Stretch,
        Align::Baseline => AlignSelf::Baseline,
    }
}

fn align_content(j: Justify) -> AlignContent {
    match j {
        Justify::Start | Justify::FlexStart => AlignContent::FlexStart,
        Justify::End | Justify::FlexEnd => AlignContent::FlexEnd,
        Justify::Center => AlignContent::Center,
        Justify::Stretch => AlignContent::Stretch,
        Justify::Between | Justify::SpaceBetween => AlignContent::SpaceBetween,
        Justify::Around | Justify::SpaceAround => AlignContent::SpaceAround,
        Justify::Evenly | Justify::SpaceEvenly => AlignContent::SpaceEvenly,
    }
}

/// The flex layout described by `layout`; the short names win over Bevy's.
pub fn node(layout: &Layout) -> Node {
    let mut n = Node::default();
    let l = layout;
    let len = |a: &Option<Length>, b: &Option<Length>| a.as_ref().or(b.as_ref()).and_then(val);
    let len1 = |a: &Option<Length>| a.as_ref().and_then(val);

    if let Some(v) = len(&l.w, &l.width) {
        n.width = v;
    }
    if let Some(v) = len(&l.h, &l.height) {
        n.height = v;
    }
    if let Some(v) = len1(&l.min_width) {
        n.min_width = v;
    }
    if let Some(v) = len1(&l.min_height) {
        n.min_height = v;
    }
    if let Some(v) = len1(&l.max_width) {
        n.max_width = v;
    }
    if let Some(v) = len1(&l.max_height) {
        n.max_height = v;
    }
    if let Some(v) = len1(&l.left) {
        n.left = v;
    }
    if let Some(v) = len1(&l.right) {
        n.right = v;
    }
    if let Some(v) = len1(&l.top) {
        n.top = v;
    }
    if let Some(v) = len1(&l.bottom) {
        n.bottom = v;
    }
    if let Some(v) = len(&l.basis, &l.flex_basis) {
        n.flex_basis = v;
    }
    if let Some(v) = l.grow.or(l.flex_grow) {
        n.flex_grow = v;
    }
    // Authored layouts are exact: nothing shrinks unless asked to.
    n.flex_shrink = l.shrink.or(l.flex_shrink).unwrap_or(0.0);
    n.aspect_ratio = l.aspect_ratio;
    if let Some(v) = len1(&l.gap) {
        n.row_gap = v;
        n.column_gap = v;
    }
    if let Some(v) = len1(&l.row_gap) {
        n.row_gap = v;
    }
    if let Some(v) = len1(&l.column_gap) {
        n.column_gap = v;
    }
    if let Some(r) = l.padding.as_ref().and_then(rect) {
        n.padding = r;
    }
    if let Some(r) = l.margin.as_ref().and_then(rect) {
        n.margin = r;
    }
    if let Some(r) = l.border.as_ref().and_then(rect) {
        n.border = r;
    }
    if let Some(d) = l.direction.or(l.flex_direction) {
        n.flex_direction = match d {
            Direction::Row => FlexDirection::Row,
            Direction::Column => FlexDirection::Column,
            Direction::RowReverse => FlexDirection::RowReverse,
            Direction::ColumnReverse => FlexDirection::ColumnReverse,
        };
    }
    match (l.wrap, l.flex_wrap) {
        (_, Some(WrapMode::WrapReverse)) => n.flex_wrap = FlexWrap::WrapReverse,
        (Some(true), _) | (_, Some(WrapMode::Wrap)) => n.flex_wrap = FlexWrap::Wrap,
        _ => {}
    }
    if let Some(j) = l.justify.or(l.justify_content) {
        n.justify_content = justify_content(j);
    }
    if let Some(a) = l.align.or(l.align_items) {
        n.align_items = align_items(a);
    }
    if let Some(a) = l.align_self {
        n.align_self = align_self(a);
    }
    if let Some(a) = l.align_content {
        n.align_content = align_content(a);
    }
    if l.position.or(l.position_type) == Some(Position::Absolute) {
        n.position_type = PositionType::Absolute;
    }
    match l.display {
        Some(Disp::None) => n.display = Display::None,
        Some(Disp::Grid) => n.display = Display::Grid,
        Some(Disp::Block) => n.display = Display::Block,
        _ => {}
    }
    match l.overflow {
        Some(Over::Hidden | Over::Clip) => n.overflow = Overflow::clip(),
        Some(Over::ClipX) => n.overflow = Overflow::clip_x(),
        Some(Over::ClipY) => n.overflow = Overflow::clip_y(),
        _ => {}
    }
    n
}

/// `translate = { x, y }`, `scale = s | { x, y }`, `rotate = degrees`.
pub fn transform(c: &CommonProps) -> Option<UiTransform> {
    if c.translate.is_none() && c.scale.is_none() && c.rotate.is_none() {
        return None;
    }
    let mut t = UiTransform::IDENTITY;
    if let Some([x, y]) = c.translate.as_deref() {
        t.translation = Val2::new(val(x).unwrap_or(Val::ZERO), val(y).unwrap_or(Val::ZERO));
    }
    match &c.scale {
        Some(Scale::Uniform(s)) => t.scale = Vec2::splat(*s),
        Some(Scale::Axes(a)) => {
            if let [x, y] = a[..] {
                t.scale = Vec2::new(x, y);
            }
        }
        None => {}
    }
    if let Some(deg) = c.rotate {
        t.rotation = Rot2::degrees(deg);
    }
    Some(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::Sides;

    fn px(n: f32) -> Length {
        Length::Px(n)
    }

    fn s(v: &str) -> Length {
        Length::Str(v.into())
    }

    #[test]
    fn lengths_take_units() {
        assert_eq!(val(&px(72.0)), Some(Val::Px(72.0)));
        assert_eq!(val(&s("50%")), Some(Val::Percent(50.0)));
        assert_eq!(val(&s("-3px")), Some(Val::Px(-3.0)));
        assert_eq!(val(&s("10vh")), Some(Val::Vh(10.0)));
        assert_eq!(val(&s("auto")), Some(Val::Auto));
        assert_eq!(val(&s("wide")), None);
    }

    #[test]
    fn boxes_follow_css_shorthand_order() {
        let v = Val::Px;
        assert_eq!(rect(&Edges::All(px(4.0))), Some(UiRect::all(v(4.0))));
        // { vertical, horizontal }
        assert_eq!(rect(&Edges::List(vec![px(1.0), px(2.0)])), Some(UiRect::new(v(2.0), v(2.0), v(1.0), v(1.0))));
        // { top, right, bottom, left }
        let trbl = Edges::List(vec![px(1.0), px(2.0), px(3.0), px(4.0)]);
        assert_eq!(rect(&trbl), Some(UiRect::new(v(4.0), v(2.0), v(1.0), v(3.0))));
        let map = Edges::Sides(Sides { left: Some(px(5.0)), y: Some(px(6.0)), ..Default::default() });
        assert_eq!(rect(&map), Some(UiRect::new(v(5.0), Val::ZERO, v(6.0), v(6.0))));
    }

    #[test]
    fn colours_parse_hex_and_names() {
        let c = |v: &str| color(&props::Color::Str(v.into()));
        assert_eq!(c("#ff8000"), Some(Color::srgb_u8(255, 128, 0)));
        assert_eq!(c("#ff800080"), Some(Color::srgba_u8(255, 128, 0, 128)));
        assert_eq!(c("#fff"), Some(Color::srgb_u8(255, 255, 255)));
        assert_eq!(c("none"), Some(Color::NONE));
        assert_eq!(color(&props::Color::Rgba(vec![1.0, 0.0, 0.0, 0.5])), Some(Color::srgba(1.0, 0.0, 0.0, 0.5)));
        assert_eq!(c("#ff80"), None);
    }

    #[test]
    fn node_reads_short_and_bevy_names_and_never_shrinks_by_default() {
        let n = node(&Layout {
            w: Some(px(72.0)),
            flex_direction: Some(Direction::Column),
            justify: Some(Justify::Between),
            align: Some(Align::Center),
            position: Some(Position::Absolute),
            gap: Some(px(3.0)),
            ..Default::default()
        });
        assert_eq!(n.width, Val::Px(72.0));
        assert_eq!(n.flex_direction, FlexDirection::Column);
        assert_eq!(n.justify_content, JustifyContent::SpaceBetween);
        assert_eq!(n.align_items, AlignItems::Center);
        assert_eq!(n.position_type, PositionType::Absolute);
        assert_eq!((n.row_gap, n.column_gap), (Val::Px(3.0), Val::Px(3.0)));
        assert_eq!(n.flex_shrink, 0.0);
        assert_eq!(node(&Layout { shrink: Some(1.0), ..Default::default() }).flex_shrink, 1.0);
    }
}
