//! The page's text as one string, for selection, copying and find.
//!
//! Text runs of the display list are joined in paint order: a space between
//! runs on the same line that do not touch, a newline between lines. Offsets
//! are `char` indices into that string; [`TextIndex::rects`] maps a range
//! back to highlight rectangles in page coordinates.

use std::ops::Range;

use sinter_layout::{FontSpec, Rect, TextMeasurer};

use crate::{DisplayItem, DisplayList};

#[derive(Debug, Clone)]
struct Run {
    start: usize,
    chars: Vec<char>,
    rect: Rect,
    font: FontSpec,
}

/// Flattened page text with the runs it came from.
#[derive(Debug, Clone, Default)]
pub struct TextIndex {
    text: Vec<char>,
    runs: Vec<Run>,
}

impl TextIndex {
    pub fn new(list: &DisplayList) -> TextIndex {
        let mut index = TextIndex::default();
        let mut prev: Option<Rect> = None;
        for item in &list.items {
            let DisplayItem::Text {
                rect, text, font, ..
            } = item
            else {
                continue;
            };
            let chars: Vec<char> = text.chars().filter(|c| *c != '\u{200B}').collect();
            if chars.is_empty() {
                continue;
            }
            if let Some(p) = prev {
                let same_line = (rect.y - p.y).abs() < rect.height.min(p.height) / 2.0;
                if !same_line {
                    index.text.push('\n');
                } else if rect.x > p.x + p.width + 1.0
                    && index.text.last().is_some_and(|c| !c.is_whitespace())
                    && !chars[0].is_whitespace()
                {
                    index.text.push(' ');
                }
            }
            index.runs.push(Run {
                start: index.text.len(),
                chars: chars.clone(),
                rect: *rect,
                font: *font,
            });
            index.text.extend(chars);
            prev = Some(*rect);
        }
        index
    }

    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The text in `range` (clamped).
    pub fn slice(&self, range: Range<usize>) -> String {
        let end = range.end.min(self.text.len());
        self.text[range.start.min(end)..end].iter().collect()
    }

    /// Offset of the character boundary nearest to page point (`x`, `y`): in
    /// the run under the point, else the nearest run on that line, else the
    /// end of the closest line above (or the start of the text).
    pub fn hit(&self, x: f32, y: f32, m: &dyn TextMeasurer) -> Option<usize> {
        let on_line: Vec<&Run> = self
            .runs
            .iter()
            .filter(|r| y >= r.rect.y && y < r.rect.y + r.rect.height)
            .collect();
        if let Some(run) = on_line
            .iter()
            .min_by(|a, b| dist_x(a, x).total_cmp(&dist_x(b, x)))
        {
            return Some(run.start + boundary_in(run, x - run.rect.x, m));
        }
        let above = self
            .runs
            .iter()
            .filter(|r| r.rect.y + r.rect.height <= y)
            .max_by(|a, b| {
                (a.rect.y, a.rect.x)
                    .partial_cmp(&(b.rect.y, b.rect.x))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        match above {
            Some(r) => Some(r.start + r.chars.len()),
            None => self.runs.first().map(|r| r.start),
        }
    }

    /// Highlight rectangles (page coordinates) for `range`.
    pub fn rects(&self, range: Range<usize>, m: &dyn TextMeasurer) -> Vec<Rect> {
        let mut out = Vec::new();
        for r in &self.runs {
            let (a, b) = (
                range.start.max(r.start),
                range.end.min(r.start + r.chars.len()),
            );
            if a >= b {
                continue;
            }
            let prefix: String = r.chars[..a - r.start].iter().collect();
            let upto: String = r.chars[..b - r.start].iter().collect();
            let (x0, x1) = (m.measure(&prefix, r.font), m.measure(&upto, r.font));
            out.push(Rect {
                x: r.rect.x + x0,
                y: r.rect.y,
                width: (x1 - x0).max(1.0),
                height: r.rect.height,
            });
        }
        out
    }

    /// Case-insensitive matches of `needle` (whitespace in the page counts as
    /// equal to a space in the needle).
    pub fn find(&self, needle: &str) -> Vec<Range<usize>> {
        let fold = |c: char| {
            if c.is_whitespace() {
                ' '
            } else {
                c.to_lowercase().next().unwrap_or(c)
            }
        };
        let needle: Vec<char> = needle.chars().map(fold).collect();
        if needle.is_empty() || needle.len() > self.text.len() {
            return Vec::new();
        }
        let hay: Vec<char> = self.text.iter().copied().map(fold).collect();
        let mut out = Vec::new();
        let mut i = 0;
        while i + needle.len() <= hay.len() {
            if hay[i..i + needle.len()] == needle[..] {
                out.push(i..i + needle.len());
                i += needle.len();
            } else {
                i += 1;
            }
        }
        out
    }

    /// Top of the first run touching `offset` (for scrolling a match into view).
    pub fn y_of(&self, offset: usize) -> Option<f32> {
        self.runs
            .iter()
            .find(|r| offset < r.start + r.chars.len().max(1))
            .map(|r| r.rect.y)
    }
}

fn dist_x(r: &Run, x: f32) -> f32 {
    if x < r.rect.x {
        r.rect.x - x
    } else if x > r.rect.x + r.rect.width {
        x - r.rect.x - r.rect.width
    } else {
        0.0
    }
}

/// Character boundary in `run` closest to `dx` px from its left edge.
fn boundary_in(run: &Run, dx: f32, m: &dyn TextMeasurer) -> usize {
    let mut prev = 0.0;
    let mut s = String::new();
    for (i, c) in run.chars.iter().enumerate() {
        s.push(*c);
        let w = m.measure(&s, run.font);
        if dx < (prev + w) / 2.0 {
            return i;
        }
        prev = w;
    }
    run.chars.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Page;
    use sinter_layout::ApproxMeasurer;

    #[test]
    fn joins_runs_and_maps_ranges_back() {
        let page = Page::new(
            "<body style='margin:0;font:10px/10px sans-serif'><p style='margin:0'>Hello <b>big</b> world</p><p style='margin:0'>Second line</p></body>",
        );
        let list = page.layout(800.0, &ApproxMeasurer);
        let idx = TextIndex::new(&list);
        let text = idx.slice(0..idx.len());
        assert_eq!(text, "Hello big world\nSecond line");
        assert_eq!(idx.find("BIG WORLD"), vec![6..15]);
        assert_eq!(idx.find("o"), vec![4..5, 11..12, 19..20]);
        // 5px per character: x = 32 is nearest the boundary before "big" (offset 6).
        assert_eq!(idx.hit(32.0, 5.0, &ApproxMeasurer), Some(6));
        assert_eq!(idx.hit(5.0, 15.0, &ApproxMeasurer), Some(17), "second line");
        let r = idx.rects(16..22, &ApproxMeasurer);
        assert_eq!(r.len(), 1);
        assert_eq!((r[0].x, r[0].y, r[0].width), (0.0, 10.0, 30.0));
    }
}
