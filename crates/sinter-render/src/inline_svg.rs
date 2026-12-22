//! Inline `<svg>`: each outermost element is serialized to a standalone SVG
//! document, with the page's computed `fill`, `stroke` and `color` written in,
//! and decoded like an image. Layout treats the element as replaced content.
//!
//! Known limits: other SVG properties set from page stylesheets (such as
//! `stroke-width`) are not applied, and system colors use their light values.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use sinter_dom::{Document, NodeId, NodeKind};
use sinter_style::{Color, ComputedStyle, Length, StyledKind, StyledNode, SvgPaint};

/// Longest serialized document; larger drawings are not painted.
const MAX_XML: usize = 1 << 20;
/// Most elements copied for one drawing, `<use>` targets included.
const MAX_NODES: usize = 20_000;

/// Outermost inline `<svg>` elements of the styled tree with their documents.
pub(crate) fn collect(doc: &Document, root: &StyledNode) -> Vec<(NodeId, String)> {
    let mut out = Vec::new();
    let mut ids = None;
    visit(doc, root, &mut ids, &mut out);
    out
}

fn visit<'d>(
    doc: &'d Document,
    n: &StyledNode,
    ids: &mut Option<HashMap<&'d str, NodeId>>,
    out: &mut Vec<(NodeId, String)>,
) {
    if matches!(&n.kind, StyledKind::Element(t) if t == "svg") {
        if let Some(xml) = serialize(doc, n, ids) {
            out.push((n.node, xml));
        }
        return;
    }
    for c in &n.children {
        visit(doc, c, ids, out);
    }
}

struct Writer<'a> {
    doc: &'a Document,
    styles: HashMap<NodeId, &'a ComputedStyle>,
    out: String,
    /// `id`s copied so far, and the ones referenced.
    written: HashSet<String>,
    wanted: Vec<String>,
    nodes: usize,
}

fn serialize<'d>(
    doc: &'d Document,
    svg: &StyledNode,
    ids: &mut Option<HashMap<&'d str, NodeId>>,
) -> Option<String> {
    let mut w = Writer {
        doc,
        styles: HashMap::new(),
        out: String::new(),
        written: HashSet::new(),
        wanted: Vec::new(),
        nodes: 0,
    };
    add_styles(svg, &mut w.styles);
    let s = &svg.style;
    w.out.push_str("<svg xmlns=\"http://www.w3.org/2000/svg\"");
    let _ = write!(w.out, " color=\"{}\"", css_color(s.color));
    // Rasterize at the used size when it is known, so enlarged icons stay sharp.
    let fixed = match (s.width, s.height) {
        (Length::Px(a), Length::Px(b))
            if a > 0.0 && b > 0.0 && s.padding == [Length::Px(0.0); 4] =>
        {
            let _ = write!(w.out, " width=\"{a}\" height=\"{b}\"");
            true
        }
        _ => false,
    };
    w.attributes(svg.node, Some(s), Some(fixed));
    w.out.push('>');
    for &c in &doc.node(svg.node).children {
        w.node(c, true);
    }
    // `<use>` and paint references into other drawings (icon sprites).
    let mut next = 0;
    while let Some(id) = w.wanted.get(next).cloned() {
        next += 1;
        if w.written.contains(&id) {
            continue;
        }
        let ids = ids.get_or_insert_with(|| {
            let mut map = HashMap::new();
            for e in doc.elements() {
                if let Some(id) = doc.attr(e, "id") {
                    map.entry(id).or_insert(e);
                }
            }
            map
        });
        if let Some(&target) = ids.get(id.as_str()) {
            w.out.push_str("<defs>");
            w.node(target, false);
            w.out.push_str("</defs>");
        }
        w.written.insert(id);
    }
    w.out.push_str("</svg>");
    (w.out.len() <= MAX_XML && w.nodes <= MAX_NODES).then_some(w.out)
}

fn add_styles<'a>(n: &'a StyledNode, out: &mut HashMap<NodeId, &'a ComputedStyle>) {
    if matches!(n.kind, StyledKind::Element(_)) {
        out.insert(n.node, &n.style);
    }
    for c in &n.children {
        add_styles(c, out);
    }
}

impl Writer<'_> {
    /// Copies `id` and its subtree. `styled`: its parent is in the styled tree,
    /// so an element without a style is `display: none`.
    fn node(&mut self, id: NodeId, styled: bool) {
        if self.nodes > MAX_NODES || self.out.len() > MAX_XML {
            return;
        }
        self.nodes += 1;
        let doc = self.doc;
        let NodeKind::Element { local_name, .. } = &doc.node(id).kind else {
            if let NodeKind::Text(t) = &doc.node(id).kind {
                escape(t, &mut self.out);
            }
            return;
        };
        let name = tag_name(local_name);
        if matches!(
            name,
            "script" | "title" | "desc" | "metadata" | "foreignObject"
        ) || !is_xml_name(name)
        {
            return;
        }
        let style = self.styles.get(&id).copied();
        if style.is_none() && styled && name != "style" {
            return;
        }
        let _ = write!(self.out, "<{name}");
        self.attributes(id, style, None);
        self.out.push('>');
        for &c in &doc.node(id).children {
            self.node(c, style.is_some());
        }
        let _ = write!(self.out, "</{name}>");
    }

    /// Writes an element's attributes; `root` is set for the outermost `<svg>`
    /// and tells whether its size was already written.
    fn attributes(&mut self, id: NodeId, style: Option<&ComputedStyle>, root: Option<bool>) {
        let NodeKind::Element { attrs, .. } = &self.doc.node(id).kind else {
            return;
        };
        let mut seen = HashSet::new();
        for a in attrs {
            let name = attribute_name(&a.name);
            let computed = match name {
                "fill" => style.is_some_and(|s| s.fill != SvgPaint::Reference),
                "stroke" => style.is_some_and(|s| s.stroke != SvgPaint::Reference),
                "color" => root.is_some(),
                "width" | "height" => root == Some(true),
                _ => false,
            };
            if computed
                || name.starts_with("xmlns")
                || name.starts_with("on")
                || !is_xml_name(name)
                || !seen.insert(name)
            {
                continue;
            }
            if name == "id" {
                self.written.insert(a.value.clone());
            }
            let value = if name == "style" {
                std::borrow::Cow::Owned(presentation(&a.value, root.is_some()))
            } else {
                std::borrow::Cow::Borrowed(a.value.as_str())
            };
            self.references(name, &value);
            let _ = write!(self.out, " {name}=\"");
            escape(&value, &mut self.out);
            self.out.push('"');
        }
        let Some(style) = style else { return };
        for (name, paint) in [("fill", style.fill), ("stroke", style.stroke)] {
            let value = match paint {
                SvgPaint::Initial | SvgPaint::Reference => continue,
                SvgPaint::None => "none".to_owned(),
                SvgPaint::Color(c) => css_color(c),
                SvgPaint::CurrentColor => css_color(style.color),
            };
            let _ = write!(self.out, " {name}=\"{value}\"");
        }
    }

    fn references(&mut self, name: &str, value: &str) {
        if name == "href" {
            if let Some(id) = value.trim().strip_prefix('#') {
                self.wanted.push(id.to_owned());
            }
            return;
        }
        for part in value.split("url(").skip(1) {
            let target = part.split(')').next().unwrap_or("");
            let target = target.trim().trim_matches(['"', '\'']);
            if let Some(id) = target.strip_prefix('#') {
                self.wanted.push(id.to_owned());
            }
        }
    }
}

/// The declarations of a `style` attribute the SVG renderer should see. Those
/// using `var()` were resolved by the page's cascade; on the root element, the
/// ones the page itself applies to the box are dropped too.
fn presentation(style: &str, root: bool) -> String {
    style
        .split(';')
        .filter(|d| {
            let Some((name, value)) = d.split_once(':') else {
                return false;
            };
            let boxed = matches!(
                name.trim().to_ascii_lowercase().as_str(),
                "opacity" | "transform" | "display" | "visibility" | "filter" | "width" | "height"
            );
            !value.contains("var(") && !(root && boxed)
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn css_color(c: Color) -> String {
    let [r, g, b, a] = match c {
        Color::Rgba { r, g, b, a } => [r, g, b, a],
        Color::LightDark { light, .. } => light,
        Color::Canvas | Color::AccentColorText => [255, 255, 255, 255],
        Color::LinkText | Color::AccentColor => [0, 0, 238, 255],
        Color::GrayText => [109, 109, 109, 255],
        Color::ButtonFace => [239, 239, 239, 255],
        Color::ButtonBorder => [118, 118, 118, 255],
        Color::CanvasText | Color::CurrentColor => [0, 0, 0, 255],
    };
    format!("rgba({r},{g},{b},{})", f32::from(a) / 255.0)
}

/// Restores the camel case that `createElement` lowercases.
fn tag_name(name: &str) -> &str {
    match name {
        "clippath" => "clipPath",
        "foreignobject" => "foreignObject",
        "lineargradient" => "linearGradient",
        "radialgradient" => "radialGradient",
        "textpath" => "textPath",
        _ => name,
    }
}

/// Restores the camel case that `setAttribute` lowercases; `xlink:href` is `href`.
fn attribute_name(name: &str) -> &str {
    match name {
        "xlink:href" => "href",
        "viewbox" => "viewBox",
        "preserveaspectratio" => "preserveAspectRatio",
        "gradientunits" => "gradientUnits",
        "gradienttransform" => "gradientTransform",
        "spreadmethod" => "spreadMethod",
        "patternunits" => "patternUnits",
        "patterntransform" => "patternTransform",
        "clippathunits" => "clipPathUnits",
        "maskunits" => "maskUnits",
        _ => name,
    }
}

fn is_xml_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // Not allowed in XML.
            c if c < ' ' && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{ApproxMeasurer, DisplayItem, Page};

    /// Pixel (B, G, R, A) at the centre of each painted image, with its size.
    fn images(html: &str) -> Vec<([u8; 4], f32, f32)> {
        Page::new(html)
            .layout(800.0, &ApproxMeasurer)
            .items
            .iter()
            .filter_map(|i| match i {
                DisplayItem::Image { rect, image, .. } => {
                    let d = &image.0;
                    let at = ((d.height / 2 * d.width + d.width / 2) * 4) as usize;
                    let px = d.pixels[at..at + 4].try_into().expect("pixel");
                    Some((px, rect.width, rect.height))
                }
                _ => None,
            })
            .collect()
    }

    const RED: [u8; 4] = [0, 0, 255, 255];
    const BLUE: [u8; 4] = [255, 0, 0, 255];
    const PATH: &str = "<path d='M0 0h10v10H0z'/>";

    #[test]
    fn inline_svg_paints_with_page_colors() {
        let got = images(&format!(
            "<!doctype html><style>.f{{fill:red}} .c{{color:blue;fill:currentColor}} .p path{{fill:blue}}</style>\
             <svg class=f viewBox='0 0 10 10' width=20 height=20>{PATH}</svg>\
             <svg class=c viewBox='0 0 10 10' width=2em height=2em>{PATH}</svg>\
             <svg class='f p' viewBox='0 0 10 10'>{PATH}</svg>\
             <svg class=f viewBox='0 0 10 10'><path fill='#00f' data-x='&nbsp;' @click=y d='M0 0h10v10H0z'/></svg>"
        ));
        assert_eq!(
            got,
            [
                (RED, 20.0, 20.0),
                (BLUE, 32.0, 32.0),
                (BLUE, 10.0, 10.0),
                (BLUE, 10.0, 10.0)
            ]
        );
    }

    #[test]
    fn use_resolves_other_drawings_and_hidden_ones_do_not_paint() {
        let got = images(&format!(
            "<!doctype html><svg style='display:none'><symbol id=i viewBox='0 0 10 10'>{PATH}</symbol></svg>\
             <svg width=10 height=10 style='fill:red'><use xlink:href='#i'/></svg>"
        ));
        assert_eq!(got, [(RED, 10.0, 10.0)]);
    }
}
