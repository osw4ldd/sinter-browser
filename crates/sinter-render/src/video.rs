//! `<video>` boxes: their size, poster image, and where a frame goes in them.
//!
//! A display list holds a [`DisplayItem::Video`](crate::DisplayItem::Video) per
//! element, not its pixels: the embedder looks up the current frame when it paints,
//! so a new frame needs a repaint but no layout.

use sinter_dom::{ImageKey, NodeId};
use sinter_layout::Rect;

use crate::{ImageRef, Page};

/// Size of a video box while neither the video's nor the poster's is known
/// (HTML §4.8.8).
const DEFAULT_SIZE: (f32, f32) = (300.0, 150.0);

/// Size of the controls of an `<audio>` element.
const AUDIO_SIZE: (f32, f32) = (300.0, 40.0);

/// The largest rectangle with the proportions `width` : `height` centred in `area`
/// (`object-fit: contain`, the initial value for `<video>`).
pub fn contain(area: &Rect, width: f32, height: f32) -> Rect {
    if width <= 0.0 || height <= 0.0 {
        return *area;
    }
    let scale = (area.width / width).min(area.height / height);
    let (w, h) = (width * scale, height * scale);
    Rect {
        x: area.x + (area.width - w) / 2.0,
        y: area.y + (area.height - h) / 2.0,
        width: w,
        height: h,
    }
}

impl Page {
    /// Whether `node` is a video or audio element, drawn as a `DisplayItem::Video`.
    pub(crate) fn is_media(&self, node: NodeId) -> bool {
        matches!(self.doc.local_name(node), Some("video" | "audio"))
    }

    pub fn is_audio(&self, node: NodeId) -> bool {
        self.doc.local_name(node) == Some("audio")
    }

    /// Absolute URL of a `<video>` element's poster.
    pub(crate) fn poster_url(&self, node: NodeId) -> Option<String> {
        let raw = self.doc.attr(node, "poster")?;
        (!raw.trim().is_empty()).then(|| self.absolute_url(raw))?
    }

    pub(crate) fn poster(&self, node: NodeId) -> Option<ImageRef> {
        if self.is_audio(node) {
            return None;
        }
        self.ready_image(&ImageKey::plain(self.poster_url(node)?))
    }

    /// Natural size of a video box: the video's own, else the poster's, else 300×150.
    /// An audio box has the size of its controls.
    pub(crate) fn video_box(&self, node: NodeId) -> (f32, f32) {
        if self.is_audio(node) {
            return AUDIO_SIZE;
        }
        self.videos
            .get(&node)
            .copied()
            .or_else(|| Some(self.poster(node)?.0.natural_size()))
            .unwrap_or(DEFAULT_SIZE)
    }

    /// Stores the picture size of `node`'s video (`None` = nothing loaded).
    /// Returns whether layout changes.
    pub fn set_video_size(&mut self, node: NodeId, size: Option<(u32, u32)>) -> bool {
        let size = size
            .filter(|&(w, h)| w > 0 && h > 0)
            .map(|(w, h)| (w as f32, h as f32));
        let old = match size {
            Some(s) => self.videos.insert(node, s),
            None => self.videos.remove(&node),
        };
        old != size
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sinter_dom::ImageKey;
    use sinter_image::DecodedImage;
    use sinter_layout::{ApproxMeasurer, Rect};

    use super::contain;
    use crate::{DisplayItem, Page, View};

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// Rect and poster size of the page's video.
    fn video(page: &Page) -> Option<(Rect, Option<u32>)> {
        page.layout(800.0, &ApproxMeasurer)
            .items
            .iter()
            .find_map(|i| match i {
                DisplayItem::Video { rect, poster, .. } => {
                    Some((*rect, poster.as_ref().map(|p| p.0.width)))
                }
                _ => None,
            })
    }

    fn page(tag: &str) -> Page {
        let mut p = Page::new(&format!("<body style='margin:0'>{tag}</body>"));
        p.set_base_url("https://example.org/");
        p
    }

    #[test]
    fn box_size_comes_from_css_then_video_then_default() {
        let mut p = page("<video><p>Your browser is too old</p></video>");
        assert_eq!(video(&p), Some((rect(0.0, 0.0, 300.0, 150.0), None)));
        let node = p.document().find_element("video").unwrap();
        assert!(p.set_video_size(node, Some((640, 360))));
        assert!(!p.set_video_size(node, Some((640, 360))), "same size");
        assert_eq!(video(&p).unwrap().0, rect(0.0, 0.0, 640.0, 360.0));
        assert!(
            !p.layout(800.0, &ApproxMeasurer)
                .items
                .iter()
                .any(|i| matches!(i, DisplayItem::Text { .. })),
            "fallback content is not shown"
        );

        let p = page("<video width=200 height=50></video>");
        assert_eq!(video(&p).unwrap().0, rect(0.0, 0.0, 200.0, 50.0));
        let mut p = page("<video style='display:block;width:320px'></video>");
        let node = p.document().find_element("video").unwrap();
        p.set_video_size(node, Some((1600, 900)));
        assert_eq!(video(&p).unwrap().0, rect(0.0, 0.0, 320.0, 180.0));
    }

    #[test]
    fn poster_is_requested_and_sizes_the_box() {
        let mut p = page("<video poster=p.png></video>");
        let key = ImageKey::plain("https://example.org/p.png");
        assert_eq!(p.take_image_requests(), std::slice::from_ref(&key));
        let img = DecodedImage {
            width: 40,
            height: 20,
            pixels: vec![0; 40 * 20 * 4],
            density: 1,
        };
        assert!(p.set_image(&key, Some(Arc::new(img)), false));
        assert_eq!(video(&p), Some((rect(0.0, 0.0, 40.0, 20.0), Some(40))));
    }

    #[test]
    fn audio_with_controls_has_room_for_them() {
        let p = page("<audio controls src=a.mp3 poster=p.png>No sound here</audio>");
        assert_eq!(video(&p), Some((rect(0.0, 0.0, 300.0, 40.0), None)));
    }

    #[test]
    fn audio_without_controls_takes_no_space() {
        let p = page("<audio src=a.mp3></audio><video></video>");
        assert_eq!(video(&p).unwrap().0, rect(0.0, 0.0, 300.0, 150.0));
    }

    #[test]
    fn clicks_find_the_video() {
        let p = page("<video></video>");
        let list = p.layout(800.0, &ApproxMeasurer);
        assert_eq!(
            p.element_at(&list, 10.0, 10.0, &View::default()),
            p.document().find_element("video")
        );
    }

    #[test]
    fn frames_keep_their_proportions() {
        let area = rect(10.0, 20.0, 400.0, 200.0);
        assert_eq!(
            contain(&area, 100.0, 100.0),
            rect(110.0, 20.0, 200.0, 200.0)
        );
        assert_eq!(contain(&area, 800.0, 200.0), rect(10.0, 70.0, 400.0, 100.0));
        assert_eq!(contain(&area, 0.0, 0.0), area);
    }
}
