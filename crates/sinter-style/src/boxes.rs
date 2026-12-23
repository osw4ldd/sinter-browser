//! Box-model, positioning, flexbox and grid properties (M4).
//!
//! WebKit counterpart: the corresponding `RenderStyle` fields and
//! `Style::BuilderConverter` conversions.

use crate::css::Value;
use crate::grid_areas::Name;
use crate::values::{Length, Units, parse_length};
use crate::{LEFT, Sides};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
    /// Laid out as `relative` (no scroll-dependent offset).
    Sticky,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Float {
    None,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clear {
    None,
    Left,
    Right,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxSizing {
    ContentBox,
    BorderBox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexWrap {
    NoWrap,
    Wrap,
    WrapReverse,
}

/// Values shared by `justify-content`, `align-items`, `align-self`, `align-content`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    /// `normal` / `auto`: the property's default behavior.
    Normal,
    Start,
    End,
    FlexStart,
    FlexEnd,
    Center,
    Stretch,
    Baseline,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// One end of a grid track size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Breadth {
    Px(f32),
    Percent(f32),
    /// `calc()` of both: px + fraction. (Kept small: every style holds many tracks.)
    Sum(f32, f32),
    /// `min()` of both: at most px, at most the fraction.
    AtMost(f32, f32),
    Fr(f32),
    Auto,
    MinContent,
    MaxContent,
}

/// A grid track: `minmax(min, max)`; a plain size `s` is `minmax(s, s)`
/// (`1fr` is `minmax(auto, 1fr)`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Track {
    pub min: Breadth,
    pub max: Breadth,
}

/// Maximum explicit tracks kept per axis (keeps [`ComputedStyle`](crate::ComputedStyle) `Copy`).
pub const MAX_TRACKS: usize = 24;

/// `grid-template-columns` / `grid-template-rows` (line names are ignored).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridTemplate {
    tracks: [Track; MAX_TRACKS],
    len: u8,
    /// `repeat(auto-fill | auto-fit, track)`: (is auto-fit, insertion index, track).
    pub auto_repeat: Option<(bool, u8, Track)>,
}

impl GridTemplate {
    pub const NONE: GridTemplate = GridTemplate {
        tracks: [Track {
            min: Breadth::Auto,
            max: Breadth::Auto,
        }; MAX_TRACKS],
        len: 0,
        auto_repeat: None,
    };

    /// `repeat(n, auto)` (at most [`MAX_TRACKS`] tracks).
    pub fn repeat_auto(n: usize) -> GridTemplate {
        let mut t = GridTemplate::NONE;
        for _ in 0..n.min(MAX_TRACKS) {
            t.push(Track {
                min: Breadth::Auto,
                max: Breadth::Auto,
            });
        }
        t
    }

    pub fn tracks(&self) -> &[Track] {
        &self.tracks[..self.len as usize]
    }

    pub fn is_none(&self) -> bool {
        self.len == 0 && self.auto_repeat.is_none()
    }

    fn push(&mut self, t: Track) -> bool {
        if (self.len as usize) < MAX_TRACKS {
            self.tracks[self.len as usize] = t;
            self.len += 1;
            true
        } else {
            false
        }
    }
}

/// One edge of a grid placement (`grid-column-start` etc.).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridLine {
    Auto,
    /// 1-based line; negative counts from the end.
    Line(i16),
    Span(u16),
    /// An area name, or an edge of one (`main-start`).
    Named(Name),
}

/// Layout properties added in M4. None of them is inherited.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxProps {
    pub position: Position,
    /// `top`, `right`, `bottom`, `left` (index order [`crate::TOP`]…).
    pub inset: Sides<Length>,
    pub float: Float,
    pub clear: Clear,
    pub box_sizing: BoxSizing,
    /// `Auto` = 0.
    pub min_width: Length,
    pub min_height: Length,
    pub max_height: Option<Length>,
    /// `overflow` other than `visible`: establishes a block formatting context.
    pub overflow_clip: bool,
    /// `overflow: auto | scroll`: the clipped content can be scrolled.
    pub overflow_scroll: bool,
    pub flex_direction: FlexDirection,
    pub flex_wrap: FlexWrap,
    pub justify_content: Align,
    pub align_items: Align,
    pub align_self: Align,
    pub align_content: Align,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Length,
    pub order: i32,
    pub row_gap: Length,
    pub column_gap: Length,
    pub grid_columns: GridTemplate,
    pub grid_rows: GridTemplate,
    pub grid_auto_flow_column: bool,
    /// `grid-template-areas`: the rows, one per line of the interned text.
    pub grid_areas: Option<Name>,
    pub grid_column: (GridLine, GridLine),
    pub grid_row: (GridLine, GridLine),
    /// `z-index` (`None` = `auto`); used only by positioned boxes.
    pub z_index: Option<i32>,
    /// `border-spacing` (first value) of a table, px.
    pub border_spacing: f32,
    /// `border-collapse: collapse`.
    pub border_collapse: bool,
}

impl BoxProps {
    pub const INITIAL: BoxProps = BoxProps {
        position: Position::Static,
        inset: [Length::Auto; 4],
        float: Float::None,
        clear: Clear::None,
        box_sizing: BoxSizing::ContentBox,
        min_width: Length::Auto,
        min_height: Length::Auto,
        max_height: None,
        overflow_clip: false,
        overflow_scroll: false,
        flex_direction: FlexDirection::Row,
        flex_wrap: FlexWrap::NoWrap,
        justify_content: Align::Normal,
        align_items: Align::Normal,
        align_self: Align::Normal,
        align_content: Align::Normal,
        flex_grow: 0.0,
        flex_shrink: 1.0,
        flex_basis: Length::Auto,
        order: 0,
        row_gap: Length::Auto,
        column_gap: Length::Auto,
        grid_columns: GridTemplate::NONE,
        grid_rows: GridTemplate::NONE,
        grid_auto_flow_column: false,
        grid_areas: None,
        grid_column: (GridLine::Auto, GridLine::Auto),
        grid_row: (GridLine::Auto, GridLine::Auto),
        z_index: None,
        border_spacing: 0.0,
        border_collapse: false,
    };

    /// Taken out of normal flow (`absolute`/`fixed`).
    pub fn is_out_of_flow(&self) -> bool {
        matches!(self.position, Position::Absolute | Position::Fixed)
    }

    pub fn is_positioned(&self) -> bool {
        self.position != Position::Static
    }
}

fn ident(v: &[Value]) -> Option<&str> {
    match v {
        [Value::Ident(i)] => Some(i),
        _ => None,
    }
}

fn align(k: &str) -> Option<Align> {
    Some(match k {
        "normal" | "auto" => Align::Normal,
        "start" | "self-start" | "left" => Align::Start,
        "end" | "self-end" | "right" => Align::End,
        "flex-start" => Align::FlexStart,
        "flex-end" => Align::FlexEnd,
        "center" => Align::Center,
        "stretch" => Align::Stretch,
        "baseline" | "first" | "last" => Align::Baseline,
        "space-between" => Align::SpaceBetween,
        "space-around" => Align::SpaceAround,
        "space-evenly" => Align::SpaceEvenly,
        _ => return None,
    })
}

/// Last keyword wins so `safe center` / `first baseline` work.
fn align_value(v: &[Value]) -> Option<Align> {
    v.iter().rev().find_map(|x| match x {
        Value::Ident(k) if k != "safe" && k != "unsafe" => align(k),
        _ => None,
    })
}

fn number(v: &Value) -> Option<f32> {
    match v {
        Value::Number(n) => Some(*n),
        _ => None,
    }
}

fn breadth(v: &Value, em: f32, rem: &Units) -> Option<Breadth> {
    Some(match v {
        Value::Dimension(n, u) if u == "fr" => Breadth::Fr(*n),
        Value::Ident(k) if k == "auto" => Breadth::Auto,
        Value::Ident(k) if k == "min-content" => Breadth::MinContent,
        Value::Ident(k) if k == "max-content" => Breadth::MaxContent,
        Value::Percentage(p) => Breadth::Percent(*p),
        _ => match parse_length(v, em, rem, false)? {
            Length::Px(p) => Breadth::Px(p),
            Length::Percent(p) => Breadth::Percent(p),
            Length::Calc(c) if c.min != f32::NEG_INFINITY => return None,
            Length::Calc(c) if c.max == f32::INFINITY => Breadth::Sum(c.px, c.percent),
            Length::Calc(c) if c.px == 0.0 => Breadth::AtMost(c.max, c.percent),
            Length::Calc(_) => return None,
            Length::Auto => Breadth::Auto,
        },
    })
}

fn track(v: &Value, em: f32, rem: &Units) -> Option<Track> {
    match v {
        Value::Function(f, args) if f == "minmax" => {
            let parts: Vec<&Value> = args.iter().filter(|a| **a != Value::Comma).collect();
            let [a, b] = parts[..] else { return None };
            Some(Track {
                min: breadth(a, em, rem)?,
                max: breadth(b, em, rem)?,
            })
        }
        Value::Function(f, args) if f == "fit-content" => {
            let max = args.first().and_then(|a| breadth(a, em, rem))?;
            Some(Track {
                min: Breadth::Auto,
                max,
            })
        }
        _ => {
            let b = breadth(v, em, rem)?;
            Some(match b {
                Breadth::Fr(_) => Track {
                    min: Breadth::Auto,
                    max: b,
                },
                _ => Track { min: b, max: b },
            })
        }
    }
}

fn grid_template(v: &[Value], em: f32, rem: &Units) -> Option<GridTemplate> {
    let mut t = GridTemplate::NONE;
    if ident(v) == Some("none") {
        return Some(t);
    }
    for x in v {
        match x {
            Value::Function(f, args) if f == "repeat" => {
                let mut parts = args.split(|a| *a == Value::Comma);
                let count = parts.next()?;
                let tracks: Vec<Track> =
                    parts.flatten().filter_map(|a| track(a, em, rem)).collect();
                match count {
                    [Value::Ident(k)] if k == "auto-fill" || k == "auto-fit" => {
                        t.auto_repeat = Some((k == "auto-fit", t.len, *tracks.first()?));
                    }
                    [n] => {
                        let n = number(n)?.clamp(1.0, MAX_TRACKS as f32) as usize;
                        for _ in 0..n {
                            for tr in &tracks {
                                t.push(*tr);
                            }
                        }
                    }
                    _ => return None,
                }
            }
            // Line names (`[a]`) and unknown tokens are skipped.
            x => {
                if let Some(tr) = track(x, em, rem) {
                    t.push(tr);
                }
            }
        }
    }
    Some(t)
}

fn grid_line(v: &[Value]) -> Option<GridLine> {
    Some(match v {
        [Value::Ident(k)] if k == "auto" => GridLine::Auto,
        [Value::Number(n)] => GridLine::Line(*n as i16),
        [Value::Ident(k), Value::Number(n)] | [Value::Number(n), Value::Ident(k)]
            if k == "span" =>
        {
            GridLine::Span((*n).max(1.0) as u16)
        }
        // Area names. Lines named in the track list are not supported.
        [Value::Ident(k)] if k != "span" => Name::new(k).map_or(GridLine::Auto, GridLine::Named),
        _ => GridLine::Auto,
    })
}

fn grid_lines(v: &[Value]) -> Option<(GridLine, GridLine)> {
    let mut halves = v.split(|x| *x == Value::Slash);
    let start = grid_line(halves.next()?)?;
    let end = match halves.next() {
        Some(h) => grid_line(h)?,
        None => opposite(start),
    };
    Some((start, end))
}

/// The end of a placement that only gives the start: a name stands for both.
fn opposite(start: GridLine) -> GridLine {
    match start {
        GridLine::Named(_) => start,
        _ => GridLine::Auto,
    }
}

/// `grid-template-areas`: `None` when invalid, `Some(None)` for `none`.
fn grid_areas(v: &[Value]) -> Option<Option<Name>> {
    if ident(v) == Some("none") {
        return Some(None);
    }
    let rows: Option<Vec<&str>> = v
        .iter()
        .map(|x| match x {
            Value::Str(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    Some(Name::new(&rows.filter(|r| !r.is_empty())?.join("\n")))
}

/// The `grid-template` shorthand (also `grid`, without `auto-flow`).
fn grid_template_shorthand(b: &mut BoxProps, v: &[Value], em: f32, rem: &Units) {
    let mut halves = v.split(|x| *x == Value::Slash);
    let (Some(rows), columns) = (halves.next(), halves.next()) else {
        return;
    };
    b.grid_columns = columns
        .and_then(|c| grid_template(c, em, rem))
        .unwrap_or(GridTemplate::NONE);
    let strings: Vec<Value> = rows
        .iter()
        .filter(|x| matches!(x, Value::Str(_)))
        .cloned()
        .collect();
    b.grid_areas = grid_areas(&strings).flatten();
    if strings.is_empty() {
        b.grid_rows = grid_template(rows, em, rem).unwrap_or(GridTemplate::NONE);
        return;
    }
    // `"a b" 40px "c d"`: each string is a row, followed by its size if not `auto`.
    let mut template = GridTemplate::NONE;
    let auto = Track {
        min: Breadth::Auto,
        max: Breadth::Auto,
    };
    for (i, x) in rows.iter().enumerate() {
        if matches!(x, Value::Str(_)) {
            let size = rows.get(i + 1).and_then(|n| track(n, em, rem));
            template.push(size.unwrap_or(auto));
        }
    }
    b.grid_rows = template;
}

/// Applies a box/positioning/flex/grid declaration. Returns `false` when `name`
/// is not one of these properties.
pub(crate) fn apply(b: &mut BoxProps, name: &str, v: &[Value], em: f32, rem: &Units) -> bool {
    let len = |x: &Value, auto: bool| parse_length(x, em, rem, auto);
    let single = |auto: bool| match v {
        [x] => len(x, auto),
        _ => None,
    };
    let k = ident(v);
    match name {
        "position" => {
            if let Some(p) = k.and_then(|k| match k {
                "static" => Some(Position::Static),
                "relative" => Some(Position::Relative),
                "absolute" => Some(Position::Absolute),
                "fixed" => Some(Position::Fixed),
                "sticky" | "-webkit-sticky" => Some(Position::Sticky),
                _ => None,
            }) {
                b.position = p;
            }
        }
        "top" | "right" | "bottom" | "left" => {
            if let Some(l) = single(true) {
                let i = match name {
                    "top" => 0,
                    "right" => 1,
                    "bottom" => 2,
                    _ => LEFT,
                };
                b.inset[i] = l;
            }
        }
        "inset" => {
            let ls: Option<Vec<Length>> = v.iter().map(|x| len(x, true)).collect();
            if let Some(s) = ls.as_deref().and_then(crate::four) {
                b.inset = s;
            }
        }
        "float" => {
            if let Some(f) = k.and_then(|k| match k {
                "none" => Some(Float::None),
                "left" | "inline-start" => Some(Float::Left),
                "right" | "inline-end" => Some(Float::Right),
                _ => None,
            }) {
                b.float = f;
            }
        }
        "clear" => {
            if let Some(c) = k.and_then(|k| match k {
                "none" => Some(Clear::None),
                "left" | "inline-start" => Some(Clear::Left),
                "right" | "inline-end" => Some(Clear::Right),
                "both" => Some(Clear::Both),
                _ => None,
            }) {
                b.clear = c;
            }
        }
        "z-index" => match v {
            [Value::Number(n)] if n.fract() == 0.0 => b.z_index = Some(*n as i32),
            _ if k == Some("auto") => b.z_index = None,
            _ => return false,
        },
        "border-spacing" => match v.first().and_then(|x| len(x, false)) {
            Some(Length::Px(px)) => b.border_spacing = px.max(0.0),
            _ => return false,
        },
        "border-collapse" => match k {
            Some("collapse") => b.border_collapse = true,
            Some("separate") => b.border_collapse = false,
            _ => return false,
        },
        "box-sizing" => match k {
            Some("border-box") => b.box_sizing = BoxSizing::BorderBox,
            Some("content-box") => b.box_sizing = BoxSizing::ContentBox,
            _ => {}
        },
        "min-width" => {
            if let Some(l) = single(true) {
                b.min_width = l;
            }
        }
        "min-height" => {
            if let Some(l) = single(true) {
                b.min_height = l;
            }
        }
        "max-height" => {
            if k == Some("none") {
                b.max_height = None;
            } else if let Some(l) = single(false) {
                b.max_height = Some(l);
            }
        }
        "overflow" | "overflow-x" | "overflow-y" => {
            b.overflow_clip = v
                .iter()
                .any(|x| matches!(x, Value::Ident(i) if i != "visible"));
            // Only the vertical axis scrolls; `overflow-x` alone does not.
            if name != "overflow-x" {
                b.overflow_scroll = v
                    .iter()
                    .any(|x| matches!(x, Value::Ident(i) if i == "auto" || i == "scroll"));
            }
        }
        "flex-direction" => {
            if let Some(d) = k.and_then(flex_direction) {
                b.flex_direction = d;
            }
        }
        "flex-wrap" => {
            if let Some(w) = k.and_then(flex_wrap) {
                b.flex_wrap = w;
            }
        }
        "flex-flow" => {
            for x in v {
                if let Value::Ident(k) = x {
                    if let Some(d) = flex_direction(k) {
                        b.flex_direction = d;
                    } else if let Some(w) = flex_wrap(k) {
                        b.flex_wrap = w;
                    }
                }
            }
        }
        "justify-content" => {
            if let Some(a) = align_value(v) {
                b.justify_content = a;
            }
        }
        "align-items" => {
            if let Some(a) = align_value(v) {
                b.align_items = a;
            }
        }
        "align-self" => {
            if let Some(a) = align_value(v) {
                b.align_self = a;
            }
        }
        "align-content" => {
            if let Some(a) = align_value(v) {
                b.align_content = a;
            }
        }
        "place-items" => {
            if let Some(a) = v.first().and_then(|x| align_value(std::slice::from_ref(x))) {
                b.align_items = a;
            }
        }
        "place-content" => {
            if let Some(a) = v.first().and_then(|x| align_value(std::slice::from_ref(x))) {
                b.align_content = a;
            }
            if let Some(a) = v.last().and_then(|x| align_value(std::slice::from_ref(x))) {
                b.justify_content = a;
            }
        }
        "flex-grow" => {
            if let Some(n) = v.first().and_then(number) {
                b.flex_grow = n.max(0.0);
            }
        }
        "flex-shrink" => {
            if let Some(n) = v.first().and_then(number) {
                b.flex_shrink = n.max(0.0);
            }
        }
        "flex-basis" => {
            if k == Some("content") {
                b.flex_basis = Length::Auto;
            } else if let Some(l) = single(true) {
                b.flex_basis = l;
            }
        }
        "flex" => flex_shorthand(b, v, em, rem),
        "order" => {
            if let Some(n) = v.first().and_then(number) {
                b.order = n as i32;
            }
        }
        "gap" | "grid-gap" => {
            let ls: Vec<Length> = v.iter().filter_map(|x| len(x, false)).collect();
            match ls[..] {
                [g] => (b.row_gap, b.column_gap) = (g, g),
                [r, c] => (b.row_gap, b.column_gap) = (r, c),
                _ => {}
            }
        }
        "row-gap" | "grid-row-gap" => {
            if let Some(l) = single(false) {
                b.row_gap = l;
            }
        }
        "column-gap" | "grid-column-gap" => {
            if let Some(l) = single(false) {
                b.column_gap = l;
            }
        }
        "grid-template-columns" => {
            if let Some(t) = grid_template(v, em, rem) {
                b.grid_columns = t;
            }
        }
        "grid-template-rows" => {
            if let Some(t) = grid_template(v, em, rem) {
                b.grid_rows = t;
            }
        }
        "grid-template-areas" => {
            if let Some(a) = grid_areas(v) {
                b.grid_areas = a;
            }
        }
        "grid-template" => grid_template_shorthand(b, v, em, rem),
        "grid"
            if !v
                .iter()
                .any(|x| matches!(x, Value::Ident(i) if i == "auto-flow")) =>
        {
            grid_template_shorthand(b, v, em, rem);
        }
        "grid-area" => {
            let mut parts = v.split(|x| *x == Value::Slash).map(grid_line);
            let mut next = |default: GridLine| parts.next().flatten().unwrap_or(default);
            let row = next(GridLine::Auto);
            let column = next(opposite(row));
            let row_end = next(opposite(row));
            let column_end = next(opposite(column));
            b.grid_row = (row, row_end);
            b.grid_column = (column, column_end);
        }
        "grid-auto-flow" => {
            b.grid_auto_flow_column = v
                .iter()
                .any(|x| matches!(x, Value::Ident(i) if i == "column"));
        }
        "grid-column" => {
            if let Some(l) = grid_lines(v) {
                b.grid_column = l;
            }
        }
        "grid-row" => {
            if let Some(l) = grid_lines(v) {
                b.grid_row = l;
            }
        }
        "grid-column-start" => {
            if let Some(l) = grid_line(v) {
                b.grid_column.0 = l;
            }
        }
        "grid-column-end" => {
            if let Some(l) = grid_line(v) {
                b.grid_column.1 = l;
            }
        }
        "grid-row-start" => {
            if let Some(l) = grid_line(v) {
                b.grid_row.0 = l;
            }
        }
        "grid-row-end" => {
            if let Some(l) = grid_line(v) {
                b.grid_row.1 = l;
            }
        }
        _ => return false,
    }
    true
}

fn flex_direction(k: &str) -> Option<FlexDirection> {
    Some(match k {
        "row" => FlexDirection::Row,
        "row-reverse" => FlexDirection::RowReverse,
        "column" => FlexDirection::Column,
        "column-reverse" => FlexDirection::ColumnReverse,
        _ => return None,
    })
}

fn flex_wrap(k: &str) -> Option<FlexWrap> {
    Some(match k {
        "nowrap" => FlexWrap::NoWrap,
        "wrap" => FlexWrap::Wrap,
        "wrap-reverse" => FlexWrap::WrapReverse,
        _ => return None,
    })
}

/// `flex: none | auto | <grow> [<shrink>] [<basis>]`.
fn flex_shorthand(b: &mut BoxProps, v: &[Value], em: f32, rem: &Units) {
    match ident(v) {
        Some("none") => {
            (b.flex_grow, b.flex_shrink, b.flex_basis) = (0.0, 0.0, Length::Auto);
            return;
        }
        Some("auto") => {
            (b.flex_grow, b.flex_shrink, b.flex_basis) = (1.0, 1.0, Length::Auto);
            return;
        }
        Some("initial") => {
            (b.flex_grow, b.flex_shrink, b.flex_basis) = (0.0, 1.0, Length::Auto);
            return;
        }
        _ => {}
    }
    let mut nums = Vec::new();
    let mut basis = None;
    for x in v {
        match x {
            Value::Number(n) if nums.len() < 2 && !(*n == 0.0 && nums.len() == 2) => nums.push(*n),
            _ => basis = parse_length(x, em, rem, true).or(basis),
        }
    }
    if nums.is_empty() && basis.is_none() {
        return;
    }
    b.flex_grow = nums.first().copied().unwrap_or(1.0).max(0.0);
    b.flex_shrink = nums.get(1).copied().unwrap_or(1.0).max(0.0);
    // A unitless-only `flex: 1` sets the basis to 0%.
    b.flex_basis = basis.unwrap_or(Length::Percent(0.0));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css;

    fn props(decls: &str) -> BoxProps {
        let mut b = BoxProps::INITIAL;
        let rem = Units {
            rem: 16.0,
            vw: 10.0,
            vh: 8.0,
        };
        for d in css::parse_declaration_list(decls) {
            apply(&mut b, &d.name, &d.value, 16.0, &rem);
        }
        b
    }

    #[test]
    fn flex_shorthand_and_alignment() {
        let b = props("flex: 1; justify-content: space-between; align-items: safe center");
        assert_eq!((b.flex_grow, b.flex_shrink), (1.0, 1.0));
        assert_eq!(b.flex_basis, Length::Percent(0.0));
        assert_eq!(b.justify_content, Align::SpaceBetween);
        assert_eq!(b.align_items, Align::Center);
        let b = props("flex: 0 0 200px; flex-flow: column wrap");
        assert_eq!((b.flex_grow, b.flex_shrink), (0.0, 0.0));
        assert_eq!(b.flex_basis, Length::Px(200.0));
        assert_eq!(b.flex_direction, FlexDirection::Column);
        assert_eq!(b.flex_wrap, FlexWrap::Wrap);
    }

    #[test]
    fn grid_templates_and_placement() {
        let b = props(
            "grid-template-columns: 200px repeat(2, minmax(0, 1fr)) auto; grid-column: 1 / span 2; gap: 8px 16px",
        );
        let t = b.grid_columns.tracks();
        assert_eq!(t.len(), 4);
        assert_eq!(t[0].max, Breadth::Px(200.0));
        assert_eq!(t[1].min, Breadth::Px(0.0));
        assert_eq!(t[1].max, Breadth::Fr(1.0));
        assert_eq!(b.grid_column, (GridLine::Line(1), GridLine::Span(2)));
        assert_eq!(
            (b.row_gap, b.column_gap),
            (Length::Px(8.0), Length::Px(16.0))
        );
        let b = props("grid-template-columns: repeat(auto-fill, minmax(10rem, 1fr))");
        let (fit, at, tr) = b.grid_columns.auto_repeat.expect("auto repeat");
        assert!(!fit);
        assert_eq!(at, 0);
        assert_eq!(tr.min, Breadth::Px(160.0));
    }

    #[test]
    fn positioning_and_sizing() {
        let b = props(
            "position: absolute; inset: 0 auto auto 10px; box-sizing: border-box; float: left; max-height: 50%",
        );
        assert!(b.is_out_of_flow());
        assert_eq!(
            b.inset,
            [
                Length::Px(0.0),
                Length::Auto,
                Length::Auto,
                Length::Px(10.0)
            ]
        );
        assert_eq!(b.box_sizing, BoxSizing::BorderBox);
        assert_eq!(b.float, Float::Left);
        assert_eq!(b.max_height, Some(Length::Percent(0.5)));
    }
}
