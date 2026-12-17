//! Conversion of computed styles into `taffy` styles for flex and grid containers.
//!
//! WebKit counterpart: `RenderFlexibleBox` and `RenderGrid` (here the algorithms come
//! from `taffy`; sinter lays out each item's contents itself).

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

fn dim(l: Length) -> Dimension {
    match l {
        Length::Px(p) => Dimension::length(p),
        Length::Percent(p) => Dimension::percent(p),
        Length::Auto => Dimension::auto(),
    }
}

fn lpa(l: Length) -> LengthPercentageAuto {
    match l {
        Length::Px(p) => LengthPercentageAuto::length(p),
        Length::Percent(p) => LengthPercentageAuto::percent(p),
        Length::Auto => LengthPercentageAuto::auto(),
    }
}

fn lp(l: Length) -> LengthPercentage {
    match l {
        Length::Px(p) => LengthPercentage::length(p),
        Length::Percent(p) => LengthPercentage::percent(p),
        Length::Auto => LengthPercentage::length(0.0),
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

fn min_track(b: Breadth) -> MinTrackSizingFunction {
    match b {
        Breadth::Px(p) => MinTrackSizingFunction::length(p),
        Breadth::Percent(p) => MinTrackSizingFunction::percent(p),
        Breadth::MinContent => MinTrackSizingFunction::min_content(),
        Breadth::MaxContent => MinTrackSizingFunction::max_content(),
        Breadth::Fr(_) | Breadth::Auto => MinTrackSizingFunction::auto(),
    }
}

fn max_track(b: Breadth) -> MaxTrackSizingFunction {
    match b {
        Breadth::Px(p) => MaxTrackSizingFunction::length(p),
        Breadth::Percent(p) => MaxTrackSizingFunction::percent(p),
        Breadth::Fr(f) => MaxTrackSizingFunction::fr(f),
        Breadth::MinContent => MaxTrackSizingFunction::min_content(),
        Breadth::MaxContent => MaxTrackSizingFunction::max_content(),
        Breadth::Auto => MaxTrackSizingFunction::auto(),
    }
}

fn track(t: Track) -> TrackSizingFunction {
    TrackSizingFunction {
        min: min_track(t.min),
        max: max_track(t.max),
    }
}

fn template(t: &GridTemplate) -> Vec<GridTemplateComponent<String>> {
    let mut out: Vec<GridTemplateComponent<String>> = t
        .tracks()
        .iter()
        .map(|tr| GridTemplateComponent::Single(track(*tr)))
        .collect();
    if let Some((fit, at, tr)) = t.auto_repeat {
        let count = if fit {
            RepetitionCount::AutoFit
        } else {
            RepetitionCount::AutoFill
        };
        let at = (at as usize).min(out.len());
        out.insert(at, taffy::style_helpers::repeat(count, vec![track(tr)]));
    }
    out
}

fn placement(g: GridLine) -> GridPlacement<String> {
    match g {
        GridLine::Auto => GridPlacement::Auto,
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
pub(crate) fn item_style(s: &ComputedStyle) -> taffy::Style<String> {
    let b = &s.boxes;
    taffy::Style {
        display: taffy::style::Display::Block,
        box_sizing: box_sizing(s),
        size: Size {
            width: dim(s.width),
            height: dim(s.height),
        },
        min_size: Size {
            width: lpa(b.min_width),
            height: lpa(b.min_height),
        },
        max_size: Size {
            width: s.max_width.map_or(LengthPercentageAuto::auto(), lpa),
            height: b.max_height.map_or(LengthPercentageAuto::auto(), lpa),
        },
        margin: Rect {
            left: lpa(s.margin[LEFT]),
            right: lpa(s.margin[RIGHT]),
            top: lpa(s.margin[TOP]),
            bottom: lpa(s.margin[BOTTOM]),
        },
        padding: Rect {
            left: lp(s.padding[LEFT]),
            right: lp(s.padding[RIGHT]),
            top: lp(s.padding[TOP]),
            bottom: lp(s.padding[BOTTOM]),
        },
        border: Rect {
            left: LengthPercentage::length(s.border_width[LEFT]),
            right: LengthPercentage::length(s.border_width[RIGHT]),
            top: LengthPercentage::length(s.border_width[TOP]),
            bottom: LengthPercentage::length(s.border_width[BOTTOM]),
        },
        flex_grow: b.flex_grow,
        flex_shrink: b.flex_shrink,
        flex_basis: dim(b.flex_basis),
        align_self: items(b.align_self),
        grid_column: Line {
            start: placement(b.grid_column.0),
            end: placement(b.grid_column.1),
        },
        grid_row: Line {
            start: placement(b.grid_row.0),
            end: placement(b.grid_row.1),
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
            width: lp(b.column_gap),
            height: lp(b.row_gap),
        },
        grid_template_columns: template(&b.grid_columns),
        grid_template_rows: template(&b.grid_rows),
        grid_auto_flow: if b.grid_auto_flow_column {
            GridAutoFlow::Column
        } else {
            GridAutoFlow::Row
        },
        ..Default::default()
    }
}
