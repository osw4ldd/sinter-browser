//! What `<img>` and `<canvas>` elements ask for with their attributes. Scripts, layout
//! and the loader must read them alike.

use crate::{Document, NodeId};

/// The `crossorigin` attribute (HTML "CORS settings attributes").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CrossOrigin {
    /// No attribute: the picture loads from anywhere, and scripts may not read the pixels
    /// of one from another origin.
    #[default]
    None,
    /// Other origins must allow the page to read the picture.
    Anonymous,
    /// The same, with cookies.
    UseCredentials,
}

/// A picture to load. The same address loaded with another `crossorigin` is another
/// picture, because only one of them may be readable.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImageKey {
    /// Absolute URL.
    pub url: String,
    pub cors: CrossOrigin,
}

impl ImageKey {
    /// A picture loaded without CORS.
    pub fn plain(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            cors: CrossOrigin::None,
        }
    }
}

/// HTML "rules for parsing non-negative integers".
fn parse_non_negative(s: &str) -> Option<u32> {
    let s = s.trim_start_matches([' ', '\t', '\n', '\x0c', '\r']);
    let (negative, digits) = match s.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    let n: u32 = digits[..end].parse().ok()?;
    (n <= i32::MAX as u32 && (!negative || n == 0)).then_some(n)
}

impl Document {
    /// Address of an `<img>`'s picture as written: `src`, else the first candidate of
    /// `srcset`.
    pub fn image_source(&self, node: NodeId) -> Option<&str> {
        self.attr(node, "src")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.attr(node, "srcset")?
                    .split(',')
                    .next()?
                    .split_whitespace()
                    .next()
            })
    }

    /// The `crossorigin` attribute of `node`.
    pub fn cross_origin(&self, node: NodeId) -> CrossOrigin {
        match self.attr(node, "crossorigin") {
            None => CrossOrigin::None,
            Some(v) if v.eq_ignore_ascii_case("use-credentials") => CrossOrigin::UseCredentials,
            Some(_) => CrossOrigin::Anonymous,
        }
    }

    /// Bitmap size of a `<canvas>`, from its attributes (300 by 150 without valid ones).
    pub fn canvas_size(&self, node: NodeId) -> (u32, u32) {
        let side = |name, default| {
            self.attr(node, name)
                .and_then(parse_non_negative)
                .unwrap_or(default)
        };
        (side("width", 300), side("height", 150))
    }

    /// Whether a `<canvas>` was ever created: scripts may read and draw images.
    pub fn has_canvas(&self) -> bool {
        self.has_canvas
    }

    /// `<canvas>` elements whose `width` or `height` was set or removed since the last
    /// call, which clears them even if the value stayed.
    pub fn take_canvas_changes(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.canvas_changes)
    }

    pub(crate) fn note_canvas_attr(&mut self, id: NodeId, name: &str) {
        if matches!(name, "width" | "height") && self.local_name(id) == Some("canvas") {
            self.canvas_changes.push(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_sizes_follow_the_integer_rules() {
        let size = |attrs: &str| {
            let d = Document::parse_html(&format!("<canvas {attrs}></canvas>"));
            d.canvas_size(d.find_element("canvas").unwrap())
        };
        assert_eq!(size(""), (300, 150));
        assert_eq!(size("width=20 height=' 30px'"), (20, 30));
        assert_eq!(size("width=+7.9 height=0"), (7, 0));
        assert_eq!(size("width=-5 height=x"), (300, 150));
        assert_eq!(size("width=99999999999 height=1"), (300, 1));
    }

    #[test]
    fn canvas_size_changes_are_noted() {
        let mut d = Document::parse_html("<canvas width=5></canvas><img width=5>");
        let c = d.find_element("canvas").unwrap();
        let i = d.find_element("img").unwrap();
        assert!(d.take_canvas_changes().is_empty());
        let before = d.generation();
        d.set_attr(c, "WIDTH", "5");
        assert_eq!(d.generation(), before, "nothing to lay out again");
        d.set_attr(i, "width", "6");
        d.set_attr(c, "class", "a");
        assert_eq!(d.take_canvas_changes(), [c]);
        d.remove_attr(c, "width");
        assert_eq!(d.take_canvas_changes(), [c]);
    }

    #[test]
    fn image_sources_and_cors() {
        let d = Document::parse_html(
            "<img id=a src=' a.png ' srcset='b.png 2x'><img id=b src='' srcset='c.png 1x, d.png 2x' \
             crossorigin><img id=c crossorigin=Use-Credentials>",
        );
        let id = |s| d.element_by_id(s).unwrap();
        assert_eq!(d.image_source(id("a")), Some("a.png"));
        assert_eq!(d.image_source(id("b")), Some("c.png"));
        assert_eq!(d.image_source(id("c")), None);
        assert_eq!(d.cross_origin(id("a")), CrossOrigin::None);
        assert_eq!(d.cross_origin(id("b")), CrossOrigin::Anonymous);
        assert_eq!(d.cross_origin(id("c")), CrossOrigin::UseCredentials);
    }
}
