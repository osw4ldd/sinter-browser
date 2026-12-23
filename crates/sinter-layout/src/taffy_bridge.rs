//! Conversion of computed styles into `taffy` styles for flex and grid containers.
//!
//! WebKit counterpart: `RenderFlexibleBox` and `RenderGrid` (here the algorithms come
//! from `taffy`; sinter lays out each item's contents itself).

use sinter_style::grid_areas::Areas;
use sinter_style::{
    Align, BOTTOM, BoxSizing, Breadth, ComputedStyle, FlexDirection, FlexWrap, GridLine,
    GridTemplate, LEFT, Length, RIGHT, TOP, Track,
};
use taffy::prelude::{
    Dimension, GridPlacement, LengthPercentage, LengthPercentageAuto, Line, Rect, Size,
    TaffyGridLine, TaffyGridSpan,
};
use taffy::style::{
    AlignContent, AlignItems, GridAutoFlow, GridTemplateComponent, MaxTrackSizingFunction,
    MinTrackSizingFunction, RepetitionCount, TrackSizingFunction,
};

/// taffy resolves percentages itself; math functions are resolved here against the
/// container (`basis`, `None` when it is not known yet). For grid items that is an
/// approximation: CSS uses the item's grid area.
fn resolved(l: Length, basis: Option<f32>) -> Length {
    match l {
        Length::Calc(c) => basis.map_or(Length::Auto, |b| Length::Px(c.resolve(b))),
        l => l,
    }
}

fn dim(l: Length, basis: Option<f32>) -> Dimension {
    match resolved(l, basis) {
        Length::Px(p) => Dimension::length(p),
        Length::Percent(p) => Dimension::percent(p),
        Length::Auto | Length::Calc(_) => Dimension::auto(),
    }
}

fn lpa(l: Length, basis: Option<f32>) -> LengthPercentageAuto {
    match resolved(l, basis) {
        Length::Px(p) => LengthPercentageAuto::length(p),
        Length::Percent(p) => LengthPercentageAuto::percent(p),
        Length::Auto | Length::Calc(_) => LengthPercentageAuto::auto(),
    }
}

fn lp(l: Length, basis: Option<f32>) -> LengthPercentage {
    match resolved(l, basis) {
        Length::Px(p) => LengthPercentage::length(p),
        Length::Percent(p) => LengthPercentage::percent(p),
        Length::Auto | Length::Calc(_) => LengthPercentage::length(0.0),
    }
}

fn items(a: Align) -> Option<AlignItems> {
    Some(match a {
        Align::Normal => return None,
        Align::Start => AlignItems::START,
        Align::End => AlignItems::END,
        Align::FlexStart | Align::SpaceBetween => AlignItems::FLEX_START,
        Align::FlexEnd => AlignItems::FLEX_END,
        Align::Center | Align::SpaceAround | Align::SpaceEvenly => AlignItems::CENTER,
        Align::Stretch => AlignItems::STRETCH,
        Align::Baseline => AlignItems::BASELINE,
    })
}

fn content(a: Align) -> Option<AlignContent> {
    Some(match a {
        Align::Normal => return None,
        Align::Start => AlignContent::START,
        Align::End => AlignContent::END,
        Align::FlexStart | Align::Baseline => AlignContent::FLEX_START,
        Align::FlexEnd => AlignContent::FLEX_END,
        Align::Center => AlignContent::CENTER,
        Align::Stretch => AlignContent::STRETCH,
        Align::SpaceBetween => AlignContent::SPACE_BETWEEN,
        Align::SpaceAround => AlignContent::SPACE_AROUND,
        Align::SpaceEvenly => AlignContent::SPACE_EVENLY,
    })
}

/// Resolves math functions against the container's size along the axis.
fn resolved_track(b: Breadth, basis: Option<f32>) -> Breadth {
    match b {
        Breadth::Sum(px, f) => basis.map_or(Breadth::Auto, |b| Breadth::Px(px + f * b)),
        Breadth::AtMost(px, f) => Breadth::Px(basis.map_or(px, |b| px.min(f * b))),
        b => b,
    }
}

fn min_track(b: Breadth) -> MinTrackSizingFunction {
    match b {
        Breadth::Px(p) => MinTrackSizingFunction::length(p),
        Breadth::Percent(p) => MinTrackSizingFunction::percent(p),
        Breadth::MinContent => MinTrackSizingFunction::min_content(),
        Breadth::MaxContent => MinTrackSizingFunction::max_content(),
        Breadth::Fr(_) | Breadth::Auto | Breadth::Sum(..) | Breadth::AtMost(..) => {
            MinTrackSizingFunction::auto()
        }
    }
}

fn max_track(b: Breadth) -> MaxTrackSizingFunction {
    match b {
        Breadth::Px(p) => MaxTrackSizingFunction::length(p),
        Breadth::Percent(p) => MaxTrackSizingFunction::percent(p),
        Breadth::Fr(f) => MaxTrackSizingFunction::fr(f),
        Breadth::MinContent => MaxTrackSizingFunction::min_content(),
        Breadth::MaxContent => MaxTrackSizingFunction::max_content(),
        Breadth::Auto | Breadth::Sum(..) | Breadth::AtMost(..) => MaxTrackSizingFunction::auto(),
    }
}

fn track(t: Track, basis: Option<f32>) -> TrackSizingFunction {
    TrackSizingFunction {
        min: min_track(resolved_track(t.min, basis)),
        max: max_track(resolved_track(t.max, basis)),
    }
}

fn template(t: &GridTemplate, basis: Option<f32>) -> Vec<GridTemplateComponent<String>> {
    let mut out: Vec<GridTemplateComponent<String>> = t
        .tracks()
        .iter()
        .map(|tr| GridTemplateComponent::Single(track(*tr, basis)))
        .collect();
    if let Some((fit, at, tr)) = t.auto_repeat {
        let count = if fit {
            RepetitionCount::AutoFit
        } else {
            RepetitionCount::AutoFill
        };
        let at = (at as usize).min(out.len());
        out.insert(
            at,
            taffy::style_helpers::repeat(count, vec![track(tr, basis)]),
        );
    }
    out
}

fn placement(g: GridLine) -> GridPlacement<String> {
    match g {
        // Names are resolved by `item_style`.
        GridLine::Auto | GridLine::Named(_) => GridPlacement::Auto,
        GridLine::Line(i) => GridPlacement::from_line_index(i),
        GridLine::Span(n) => GridPlacement::from_span(n),
    }
}

fn box_sizing(s: &ComputedStyle) -> taffy::style::BoxSizing {
    match s.boxes.box_sizing {
        BoxSizing::BorderBox => taffy::style::BoxSizing::BorderBox,
        BoxSizing::ContentBox => taffy::style::BoxSizing::ContentBox,
    }
}

/// Style of a flex/grid item. Its contents are measured by sinter's own layout.
/// `container` is the container's content size, `column` whether it is a column flexbox.
pub(crate) fn item_style(
    s: &ComputedStyle,
    container: (f32, Option<f32>),
    column: bool,
    areas: &Areas,
) -> taffy::Style<String> {
    let b = &s.boxes;
    let (cw, ch) = (Some(container.0), container.1);
    let grid_column = areas.resolve(b.grid_column, false);
    let grid_row = areas.resolve(b.grid_row, true);
    taffy::Style {
        display: taffy::style::Display::Block,
        box_sizing: box_sizing(s),
        size: Size {
            width: dim(s.width, cw),
            height: dim(s.height, ch),
        },
        min_size: Size {
            width: lpa(b.min_width, cw),
            height: lpa(b.min_height, ch),
        },
        max_size: Size {
            width: s
                .max_width
                .map_or(LengthPercentageAuto::auto(), |l| lpa(l, cw)),
            height: b
                .max_height
                .map_or(LengthPercentageAuto::auto(), |l| lpa(l, ch)),
        },
        margin: Rect {
            left: lpa(s.margin[LEFT], cw),
            right: lpa(s.margin[RIGHT], cw),
            top: lpa(s.margin[TOP], cw),
            bottom: lpa(s.margin[BOTTOM], cw),
        },
        padding: Rect {
            left: lp(s.padding[LEFT], cw),
            right: lp(s.padding[RIGHT], cw),
            top: lp(s.padding[TOP], cw),
            bottom: lp(s.padding[BOTTOM], cw),
        },
        border: Rect {
            left: LengthPercentage::length(s.border_width[LEFT]),
            right: LengthPercentage::length(s.border_width[RIGHT]),
            top: LengthPercentage::length(s.border_width[TOP]),
            bottom: LengthPercentage::length(s.border_width[BOTTOM]),
        },
        flex_grow: b.flex_grow,
        flex_shrink: b.flex_shrink,
        flex_basis: dim(b.flex_basis, if column { ch } else { cw }),
        align_self: items(b.align_self),
        grid_column: Line {
            start: placement(grid_column.0),
            end: placement(grid_column.1),
        },
        grid_row: Line {
            start: placement(grid_row.0),
            end: placement(grid_row.1),
        },
        ..Default::default()
    }
}

/// Style of the container itself, positioned at its content box (its own padding
/// and border are handled by sinter's block layout).
pub(crate) fn container_style(
    s: &ComputedStyle,
    width: f32,
    height: Option<f32>,
) -> taffy::Style<String> {
    let b = &s.boxes;
    let grid = s.display.is_grid();
    taffy::Style {
        display: if grid {
            taffy::style::Display::Grid
        } else {
            taffy::style::Display::Flex
        },
        size: Size {
            width: Dimension::length(width),
            height: height.map_or(Dimension::auto(), Dimension::length),
        },
        flex_direction: match b.flex_direction {
            FlexDirection::Row => taffy::style::FlexDirection::Row,
            FlexDirection::RowReverse => taffy::style::FlexDirection::RowReverse,
            FlexDirection::Column => taffy::style::FlexDirection::Column,
            FlexDirection::ColumnReverse => taffy::style::FlexDirection::ColumnReverse,
        },
        flex_wrap: match b.flex_wrap {
            FlexWrap::NoWrap => taffy::style::FlexWrap::NoWrap,
            FlexWrap::Wrap => taffy::style::FlexWrap::Wrap,
            FlexWrap::WrapReverse => taffy::style::FlexWrap::WrapReverse,
        },
        justify_content: content(b.justify_content).unwrap_or(taffy::style::JustifyContent::NORMAL),
        align_items: items(b.align_items).unwrap_or(AlignItems::NORMAL),
        align_content: content(b.align_content).unwrap_or(AlignContent::NORMAL),
        gap: Size {
            width: lp(b.column_gap, Some(width)),
            height: lp(b.row_gap, height),
        },
        grid_template_columns: template(&b.grid_columns, Some(width)),
        grid_template_rows: template(&b.grid_rows, height),
        grid_auto_flow: if b.grid_auto_flow_column {
            GridAutoFlow::Column
        } else {
            GridAutoFlow::Row
        },
        ..Default::default()
    }
}
