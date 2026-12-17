//! Tables as grids.
//!
//! Sinter lays tables out with its grid engine: the table element becomes a
//! grid with one `auto` column per table column, rows and row groups become
//! `display: contents`, and every cell gets an explicit grid area computed
//! here from the HTML table model (HTML §4.9.12 "forming a table", simplified:
//! header rows first, footer rows last, `colspan`/`rowspan` with cells skipping
//! slots taken by earlier row spans). `border-spacing` becomes the grid gap.
//!
//! Differences from CSS 2 table layout: no `border-collapse` conflict
//! resolution (collapsed tables just have no spacing), no column or row
//! backgrounds, no `vertical-align` in cells, and auto columns share extra
//! width like grid tracks instead of by the table algorithm's percentages.

use std::collections::HashMap;

use sinter_dom::{Document, NodeId};

use crate::boxes::{GridLine, GridTemplate, MAX_TRACKS};
use crate::{ComputedStyle, Length};

/// Largest `colspan` / `rowspan` honoured (HTML caps colspan at 1000; grids
/// this large are not useful on screen).
const MAX_SPAN: usize = 64;
/// Most rows or columns placed; cells beyond are dropped by the grid engine.
const MAX_LINES: usize = 4000;

/// Grid area of a cell or caption (1-based lines).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub row: u16,
    pub row_span: u16,
    pub col: u16,
    /// `0` for a caption: spans every column.
    pub col_span: u16,
    /// `cellpadding` of the table, in px.
    pub padding: Option<u16>,
}

/// A table's grid shape and its cells' places.
#[derive(Debug, Default)]
pub struct TableGrid {
    pub columns: usize,
    pub rows: usize,
    pub places: HashMap<NodeId, Place>,
}

fn elements<'a>(doc: &'a Document, id: NodeId) -> impl Iterator<Item = (NodeId, &'a str)> + 'a {
    doc.node(id)
        .children
        .iter()
        .filter_map(move |&c| doc.local_name(c).map(|n| (c, n)))
}

fn span_attr(doc: &Document, id: NodeId, name: &str) -> usize {
    doc.attr(id, name)
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(1)
        .min(MAX_SPAN)
}

/// Forms the grid of the `<table>` element `table`.
pub fn form(doc: &Document, table: NodeId) -> TableGrid {
    let (mut head, mut body, mut foot, mut captions) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (c, name) in elements(doc, table) {
        match name {
            "caption" => captions.push(c),
            "tr" => body.push(c),
            "thead" | "tbody" | "tfoot" => {
                let rows = elements(doc, c).filter(|(_, n)| *n == "tr").map(|(r, _)| r);
                match name {
                    "thead" => head.extend(rows),
                    "tfoot" => foot.extend(rows),
                    _ => body.extend(rows),
                }
            }
            _ => {}
        }
    }
    let padding = doc
        .attr(table, "cellpadding")
        .and_then(|v| v.trim().trim_end_matches("px").parse::<u16>().ok());
    let first_row = usize::from(!captions.is_empty());
    let mut grid = TableGrid::default();
    // Slots taken by row spans from earlier rows: (row, column).
    let mut taken: std::collections::HashSet<(usize, usize)> = std::collections::HashSet::new();
    for (r, row) in head
        .iter()
        .chain(&body)
        .chain(&foot)
        .enumerate()
        .take(MAX_LINES)
    {
        let mut col = 0;
        for (cell, name) in elements(doc, *row) {
            if name != "td" && name != "th" {
                continue;
            }
            while taken.contains(&(r, col)) {
                col += 1;
            }
            if col >= MAX_LINES {
                break;
            }
            let (cs, rs) = (
                span_attr(doc, cell, "colspan"),
                span_attr(doc, cell, "rowspan"),
            );
            for dr in 1..rs {
                for dc in 0..cs {
                    taken.insert((r + dr, col + dc));
                }
            }
            grid.places.insert(
                cell,
                Place {
                    row: (first_row + r + 1) as u16,
                    row_span: rs as u16,
                    col: (col + 1) as u16,
                    col_span: cs as u16,
                    padding,
                },
            );
            col += cs;
            grid.columns = grid.columns.max(col);
            grid.rows = grid.rows.max(r + rs);
        }
    }
    // Only the first caption is shown above the table (caption-side: top).
    if let Some(&c) = captions.first() {
        grid.places.insert(
            c,
            Place {
                row: 1,
                row_span: 1,
                col: 1,
                col_span: 0,
                padding: None,
            },
        );
    }
    grid
}

/// Turns the table element's style into its grid container style.
pub fn apply_to_table(s: &mut ComputedStyle, t: &TableGrid, cellspacing: Option<&str>) {
    let b = &mut s.boxes;
    if (1..=MAX_TRACKS).contains(&t.columns) {
        b.grid_columns = GridTemplate::repeat_auto(t.columns);
    }
    let spacing = cellspacing
        .and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok())
        .unwrap_or(b.border_spacing);
    let gap = if b.border_collapse {
        0.0
    } else {
        spacing.max(0.0)
    };
    b.row_gap = Length::Px(gap);
    b.column_gap = Length::Px(gap);
}

/// Applies a cell's (or caption's) grid area and the table's `cellpadding`.
pub fn apply_to_cell(s: &mut ComputedStyle, p: &Place) {
    let line = |n: u16| GridLine::Line(n.min(i16::MAX as u16) as i16);
    s.boxes.grid_row = (line(p.row), GridLine::Span(p.row_span.max(1)));
    s.boxes.grid_column = if p.col_span == 0 {
        (GridLine::Line(1), GridLine::Line(-1))
    } else {
        (line(p.col), GridLine::Span(p.col_span))
    };
    // `cellpadding` is a presentational hint: it replaces only the UA padding.
    if let Some(px) = p.padding
        && s.padding == [Length::Px(1.0); 4]
    {
        s.padding = [Length::Px(f32::from(px)); 4];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place_of(doc: &Document, t: &TableGrid, id: &str) -> Place {
        let node = doc.element_by_id(id).expect("id");
        t.places[&node]
    }

    #[test]
    fn spans_skip_taken_slots_and_header_rows_come_first() {
        let doc = Document::parse_html(
            "<table id=t><caption id=cap>c</caption>\
             <tbody><tr><td id=a rowspan=2>a</td><td id=b colspan=2>b</td></tr>\
             <tr><td id=c>c</td><td id=d>d</td></tr></tbody>\
             <thead><tr><th id=h>h</th></tr></thead></table>",
        );
        let t = form(&doc, doc.element_by_id("t").expect("table"));
        assert_eq!(t.columns, 3);
        assert_eq!(t.rows, 3);
        let p = |id| place_of(&doc, &t, id);
        assert_eq!(
            (p("cap").row, p("cap").col_span),
            (1, 0),
            "caption spans the top"
        );
        assert_eq!(p("h").row, 2, "thead first");
        assert_eq!((p("a").row, p("a").col, p("a").row_span), (3, 1, 2));
        assert_eq!((p("b").col, p("b").col_span), (2, 2));
        assert_eq!(
            (p("c").row, p("c").col),
            (4, 2),
            "skips the slot under the rowspan"
        );
        assert_eq!(p("d").col, 3);
    }
}
