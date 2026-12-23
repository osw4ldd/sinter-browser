//! Media elements in the window: painting frames and controls, pointer and keyboard
//! input for them, and full screen.

use std::time::Instant;

use sinter_js::{MediaAction, MediaState};
use sinter_render::{ImageRef, NodeId};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetWindowPlacement, HWND_TOP, IsWindowVisible, SW_HIDE, SWP_FRAMECHANGED,
    SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SetWindowPlacement, WINDOWPLACEMENT,
    WS_OVERLAPPEDWINDOW,
};

use super::*;
use crate::media::Shown;
use crate::media_controls::{
    self, Content, LINGER, Layout, Part, SLIDER_INSET, format_time, remaining,
};

/// Wakes the window to hide controls the pointer no longer moves over.
pub(super) const CONTROLS_TIMER: usize = 5;

const ICON_PLAY: &str = "\u{F5B0}";
const ICON_PAUSE: &str = "\u{F8AE}";
const ICON_VOLUME: &str = "\u{E767}";
const ICON_MUTE: &str = "\u{E74F}";
const ICON_FULL_SCREEN: &str = "\u{E740}";
const ICON_LEAVE_FULL_SCREEN: &str = "\u{E73F}";

/// Widest bar in full screen.
const FULL_SCREEN_BAR: f32 = 720.0;
const VK_ESCAPE: u16 = 0x1B;

/// Controls of an element as they are painted now.
#[derive(Debug, Clone, Copy)]
pub(super) struct Controls {
    pub state: MediaState,
    pub content: Content,
    pub visible: bool,
    pub hover: Option<Part>,
    pub full_screen: bool,
}

/// What to paint for a media element.
#[derive(Default)]
pub(super) struct MediaView {
    pub shown: Option<Shown>,
    pub controls: Option<Controls>,
}

impl MediaView {
    /// The view of `node` on `page` as nobody touches it.
    pub fn untouched(
        page: &Page,
        node: NodeId,
        shown: Option<Shown>,
        sound: bool,
        state: Option<MediaState>,
    ) -> Self {
        let video = !page.is_audio(node);
        let wanted = page.document().attr(node, "controls").is_some();
        MediaView {
            shown,
            controls: state.filter(|_| wanted).map(|state| Controls {
                state,
                content: Content {
                    video,
                    sound,
                    long: state.duration.is_some_and(|d| d >= 3600.0),
                },
                visible: media_controls::visible(&state, video, None, false),
                hover: None,
                full_screen: false,
            }),
        }
    }
}

/// Pointer, keyboard and full-screen state of the shown page's media.
#[derive(Default)]
pub(super) struct MediaUi {
    /// Element under the pointer, when the pointer last moved there, and the part it is over.
    pointer: Option<(NodeId, Instant, Option<Part>)>,
    /// Last pointer position; Windows also reports moves that are none.
    at: (f32, f32),
    /// Slider being dragged, with the distance from window to element coordinates.
    drag: Option<(NodeId, Part, Layout, f32)>,
    /// Element the user touched last; it gets the keyboard.
    used: Option<NodeId>,
    full_screen: Option<FullScreen>,
}

struct FullScreen {
    page_id: u64,
    node: NodeId,
    /// Window style and place to go back to.
    style: isize,
    placement: WINDOWPLACEMENT,
}

/// A media element under the pointer.
struct Target {
    node: NodeId,
    /// Where it is, and the pointer, in its own coordinates.
    area: R,
    x: f32,
    y: f32,
}

fn layout(area: R, c: &Controls) -> Option<Layout> {
    let max = if c.full_screen {
        FULL_SCREEN_BAR
    } else {
        f32::MAX
    };
    Layout::new(area, &c.content, max)
}

/// Paints the poster or picture of a media element and its controls.
pub(super) fn paint(
    theme: &Theme,
    dark: bool,
    bitmaps: &BitmapCache,
    p: &Painter<'_>,
    area: R,
    poster: Option<&ImageRef>,
    view: &MediaView,
) -> Result<()> {
    // The poster stays until playback begins.
    let frame = view
        .shown
        .as_ref()
        .filter(|v| v.started || poster.is_none());
    let picture = match (frame, poster) {
        (Some(v), _) => Some((&v.image, v.size)),
        (None, Some(p)) => Some((p, p.0.natural_size())),
        (None, None) => None,
    };
    if let Some((image, (w, h))) = picture {
        let area = sinter_layout_rect(area);
        let r = sinter_render::video::contain(&area, w, h);
        p.image(bitmaps, image, R::new(r.x, r.y, r.width, r.height))?;
    }
    match &view.controls {
        Some(c) if c.visible => paint_controls(theme, dark, p, area, c),
        _ => Ok(()),
    }
}

fn sinter_layout_rect(r: R) -> sinter_render::Rect {
    sinter_render::Rect {
        x: r.x,
        y: r.y,
        width: r.w,
        height: r.h,
    }
}

fn paint_controls(t: &Theme, dark: bool, p: &Painter<'_>, area: R, c: &Controls) -> Result<()> {
    let Some(l) = layout(area, c) else {
        return Ok(());
    };
    // System colors in the page's scheme: the two palettes are each other's
    // foreground and background.
    let (label, base) = if dark == t.dark {
        (t.foreground, t.background)
    } else {
        (t.background, t.foreground)
    };
    let material = mix(base, label, 0.08);
    let s = &c.state;
    p.fill(
        l.bar,
        8.0,
        if c.content.video {
            alpha(material, 0.88)
        } else {
            material
        },
    );
    p.stroke_rect(l.bar, 8.0, alpha(label, if dark { 0.14 } else { 0.1 }));

    let (secondary, track) = (alpha(label, 0.6), alpha(label, 0.24));
    let icon =
        |glyph: &str, r: R, color| p.text(glyph, r, ICON_FONT, ui_font(16.0, 400), color, true);
    let slider = |r: R, at: f64, knob: bool| {
        let (x, w) = (r.x + SLIDER_INSET, r.w - 2.0 * SLIDER_INSET);
        let cy = r.y + r.h / 2.0;
        let filled = w * at.clamp(0.0, 1.0) as f32;
        p.fill(R::new(x, cy - 2.0, w, 4.0), 2.0, track);
        p.fill(R::new(x, cy - 2.0, filled, 4.0), 2.0, label);
        if knob {
            p.circle(x + filled, cy, 6.0, label);
        }
    };
    let gain = if s.muted { 0.0 } else { s.volume };
    for (part, r) in l.parts() {
        let button = matches!(part, Part::Play | Part::Mute | Part::FullScreen);
        if button && c.hover == Some(part) {
            p.fill(r, 4.0, alpha(label, 0.1));
        }
        match part {
            Part::Play => {
                let glyph = if s.paused { ICON_PLAY } else { ICON_PAUSE };
                icon(glyph, r, if s.failed { track } else { label })?;
            }
            Part::Elapsed => {
                let text = format_time(s.time, c.content.long);
                p.text(&text, r, UI_FONT, ui_font(12.0, 400), secondary, true)?;
            }
            Part::Remaining => {
                let text = match s.duration {
                    Some(d) => format!("-{}", format_time(remaining(s.time, d), c.content.long)),
                    None => "--:--".to_owned(),
                };
                p.text(&text, r, UI_FONT, ui_font(12.0, 400), secondary, true)?;
            }
            Part::Scrubber => {
                let at = s.duration.filter(|d| *d > 0.0).map(|d| s.time / d);
                slider(r, at.unwrap_or(0.0), at.is_some());
            }
            Part::Mute => icon(if gain == 0.0 { ICON_MUTE } else { ICON_VOLUME }, r, label)?,
            Part::Volume => slider(r, gain, true),
            Part::FullScreen => {
                let glyph = if c.full_screen {
                    ICON_LEAVE_FULL_SCREEN
                } else {
                    ICON_FULL_SCREEN
                };
                icon(glyph, r, label)?;
            }
            Part::Bar => {}
        }
    }
    Ok(())
}

impl App {
    /// What to paint for `node` of the shown page.
    pub(super) fn media_view(&self, node: NodeId) -> MediaView {
        let tab = self.browser.tab();
        let Some(page) = &tab.page else {
            return MediaView::default();
        };
        let mut view = MediaView::untouched(
            page,
            node,
            self.players.shown(tab.page_id, node),
            self.players.has_sound(tab.page_id, node),
            tab.realm.as_ref().map(|r| r.media_state(node)),
        );
        let full = self.full_screen_node() == Some(node);
        if full && view.controls.is_none() {
            // Full screen always has controls: there must be a way out.
            let state = tab.realm.as_ref().map(|r| r.media_state(node));
            view.controls = state.map(|state| Controls {
                state,
                content: Content {
                    video: true,
                    sound: self.players.has_sound(tab.page_id, node),
                    long: state.duration.is_some_and(|d| d >= 3600.0),
                },
                visible: false,
                hover: None,
                full_screen: true,
            });
        }
        if let Some(c) = &mut view.controls {
            let pointer = self.media.pointer.filter(|p| p.0 == node);
            let dragging = self.media.drag.as_ref().is_some_and(|d| d.0 == node);
            c.visible = media_controls::visible(
                &c.state,
                c.content.video,
                pointer.map(|p| p.1.elapsed()),
                dragging,
            );
            c.hover = pointer.and_then(|p| p.2);
            c.full_screen = full;
        }
        view
    }

    fn full_screen_node(&self) -> Option<NodeId> {
        self.media.full_screen.as_ref().map(|f| f.node)
    }

    pub(super) fn is_full_screen(&self) -> bool {
        self.media.full_screen.is_some()
    }

    /// Paints the element that has the whole window.
    pub(super) fn paint_full_screen(&self, p: &Painter<'_>) -> Result<()> {
        let Some(node) = self.full_screen_node() else {
            return Ok(());
        };
        let (w, h) = self.client_size();
        let area = R::new(0.0, 0.0, w, h);
        let black = D2D1_COLOR_F {
            a: 1.0,
            ..D2D1_COLOR_F::default()
        };
        p.fill(area, 0.0, black);
        let view = self.media_view(node);
        paint(
            &self.theme,
            self.theme.dark,
            &self.bitmaps,
            p,
            area,
            None,
            &view,
        )
    }

    /// The media element under window point (`x`, `y`), if nothing covers it.
    fn media_target(&self, x: f32, y: f32) -> Option<Target> {
        if let Some(node) = self.full_screen_node() {
            let (w, h) = self.client_size();
            let area = R::new(0.0, 0.0, w, h);
            return Some(Target { node, area, x, y });
        }
        let chrome = self.chrome();
        if chrome.hit(x, y) != Hit::Content {
            return None;
        }
        let (_, list) = self.cache.as_ref()?;
        let (px, py) = self.page_point(&chrome, x, y);
        let view = self.view(&chrome);
        let (node, area, x, y) =
            list.hittable(px, py, &view)
                .into_iter()
                .rev()
                .find_map(|(x, y, item)| match item {
                    DisplayItem::Video { rect: r, node, .. } => {
                        let area = R::new(r.x, r.y, r.width, r.height);
                        area.contains(x, y).then_some((*node, area, x, y))
                    }
                    _ => None,
                })?;
        // Pages lay their own controls over the picture.
        let top = self
            .browser
            .tab()
            .page
            .as_ref()?
            .element_at(list, px, py, &view);
        (top == Some(node)).then_some(Target { node, area, x, y })
    }

    /// The part of the shown controls under the pointer.
    fn part_at(&self, t: &Target) -> Option<(Part, Layout, Controls)> {
        let c = self.media_view(t.node).controls.filter(|c| c.visible)?;
        let l = layout(t.area, &c)?;
        Some((l.hit(t.x, t.y)?, l, c))
    }

    /// The button went down. Returns whether controls took it.
    pub(super) fn media_down(&mut self, x: f32, y: f32) -> bool {
        self.media_move(x, y, false);
        let Some(t) = self.media_target(x, y) else {
            self.media.used = None;
            return false;
        };
        let has_controls = self.media_view(t.node).controls.is_some();
        self.media.used = has_controls.then_some(t.node);
        let Some((part, l, c)) = self.part_at(&t) else {
            if self.is_full_screen() {
                self.media_do(t.node, MediaAction::TogglePlay);
                return true;
            }
            return false;
        };
        self.blur_field();
        self.form_focus = None;
        if part == Part::FullScreen {
            self.toggle_full_screen(t.node);
        } else if let Some(action) = l.action(part, t.x, &c.state) {
            if part.is_slider() {
                self.media.drag = Some((t.node, part, l, t.x - x / self.media_scale()));
                // SAFETY: `hwnd` is live and belongs to this thread.
                unsafe { SetCapture(self.hwnd) };
            }
            self.media_do(t.node, action);
        }
        true
    }

    /// CSS pixels of the element per window DIP, inverted.
    fn media_scale(&self) -> f32 {
        if self.is_full_screen() {
            1.0
        } else {
            self.browser.zoom()
        }
    }

    /// The pointer moved; `down` is the state of the button. Returns whether a
    /// slider follows it.
    pub(super) fn media_move(&mut self, x: f32, y: f32, down: bool) -> bool {
        if let Some((node, part, l, dx)) = self.media.drag.clone() {
            if !down {
                self.media_up();
                return false;
            }
            let at = x / self.media_scale() + dx;
            let state = self.media_view(node).controls.map(|c| c.state);
            if let Some(action) = state.and_then(|s| l.action(part, at, &s)) {
                self.media_do(node, action);
            }
            return true;
        }
        if self.media.at == (x, y) {
            return false;
        }
        self.media.at = (x, y);
        let target = self.media_target(x, y);
        let before = self.media.pointer.take();
        if let Some(t) = &target {
            self.media.pointer = Some((t.node, Instant::now(), None));
            let part = self.part_at(t).map(|p| p.0);
            self.media.pointer = Some((t.node, Instant::now(), part));
            // SAFETY: `hwnd` is live; re-arming replaces the previous interval.
            unsafe {
                SetTimer(
                    Some(self.hwnd),
                    CONTROLS_TIMER,
                    LINGER.as_millis() as u32 + 50,
                    None,
                )
            };
        }
        let same = matches!((&before, &self.media.pointer), (Some(a), Some(b))
            if a.0 == b.0 && a.2 == b.2 && a.1.elapsed() < LINGER);
        if !same && (before.is_some() || target.is_some()) {
            self.invalidate();
        }
        false
    }

    pub(super) fn media_up(&mut self) {
        if self.media.drag.take().is_some() {
            // SAFETY: releases the capture taken when the drag began.
            let _ = unsafe { ReleaseCapture() };
            self.invalidate();
        }
    }

    pub(super) fn media_leave(&mut self) {
        if self.media.pointer.take().is_some() {
            self.invalidate();
        }
    }

    pub(super) fn media_timer(&mut self) {
        // SAFETY: `hwnd` is live; killing a missing timer is harmless.
        let _ = unsafe { KillTimer(Some(self.hwnd), CONTROLS_TIMER) };
        if let Some(node) = self.full_screen_node()
            && self.media_view(node).controls.is_none_or(|c| !c.visible)
        {
            // SAFETY: hides the pointer until it moves again.
            unsafe { SetCursor(None) };
        }
        self.invalidate();
    }

    /// Clicking the picture of a video with controls plays or pauses it.
    pub(super) fn media_click(&mut self, node: NodeId) -> bool {
        let used = self.media.used == Some(node);
        if used {
            self.media_do(node, MediaAction::TogglePlay);
        }
        used
    }

    /// Keys for the element used last. Returns whether the key was taken.
    pub(super) fn media_key(&mut self, vk: u16) -> bool {
        if self.is_full_screen() && vk == VK_ESCAPE {
            self.leave_full_screen();
            return true;
        }
        if self.field_focused || self.form_focus.is_some() || self.find_mode {
            return false;
        }
        let Some(node) = self.full_screen_node().or(self.media.used) else {
            return false;
        };
        let Some(c) = self.media_view(node).controls else {
            return false;
        };
        match media_controls::key_action(vk, &c.state) {
            Some(action) => {
                self.media_do(node, action);
                true
            }
            None => false,
        }
    }

    fn media_do(&mut self, node: NodeId, action: MediaAction) {
        let i = self.browser.active;
        self.browser.tabs[i].media_action(node, action);
        let fx = self.browser.tabs[i].js_effects();
        self.apply_js(i, fx);
        self.invalidate();
    }

    /// Forgets elements of pages that are gone or no longer shown.
    pub(super) fn sync_media_ui(&mut self) {
        let tab = self.browser.tab();
        let there = |node: NodeId| {
            tab.page
                .as_ref()
                .is_some_and(|p| p.document().is_connected(node))
        };
        let stale = |f: &FullScreen| f.page_id != tab.page_id || !there(f.node);
        if self.media.full_screen.as_ref().is_some_and(stale) {
            self.leave_full_screen();
        }
    }

    /// Another page is shown: element ids mean something else now.
    pub(super) fn reset_media_ui(&mut self) {
        self.media_up();
        self.media.pointer = None;
        self.media.used = None;
        self.sync_media_ui();
    }

    fn toggle_full_screen(&mut self, node: NodeId) {
        if self.is_full_screen() {
            self.leave_full_screen();
            return;
        }
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `hwnd` is live and the structures are initialized with their size.
        let style = unsafe {
            let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
            if GetWindowPlacement(self.hwnd, &mut placement).is_err()
                || !GetMonitorInfoW(monitor, &mut info).as_bool()
            {
                return;
            }
            GetWindowLongPtrW(self.hwnd, GWL_STYLE)
        };
        self.media.full_screen = Some(FullScreen {
            page_id: self.browser.tab().page_id,
            node,
            style,
            placement,
        });
        self.media.pointer = None;
        let r = info.rcMonitor;
        // SAFETY: plain calls on a live window; its messages find `self` consistent.
        unsafe {
            let bare = style & !(WS_OVERLAPPEDWINDOW.0 as isize);
            SetWindowLongPtrW(self.hwnd, GWL_STYLE, bare);
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOP),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOOWNERZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE,
            );
        }
        self.invalidate();
    }

    pub(super) fn leave_full_screen(&mut self) {
        let Some(mut f) = self.media.full_screen.take() else {
            return;
        };
        self.media.pointer = None;
        // SAFETY: restores the style and place read from this window before.
        unsafe {
            if !IsWindowVisible(self.hwnd).as_bool() {
                // Setting the placement would show the window.
                f.placement.showCmd = SW_HIDE.0 as u32;
            }
            SetWindowLongPtrW(self.hwnd, GWL_STYLE, f.style);
            let _ = SetWindowPlacement(self.hwnd, &f.placement);
            let _ = SetWindowPos(
                self.hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE
                    | SWP_NOSIZE
                    | SWP_NOZORDER
                    | SWP_NOOWNERZORDER
                    | SWP_FRAMECHANGED
                    | SWP_NOACTIVATE,
            );
        }
        self.cache = None;
        self.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use windows::Win32::UI::WindowsAndMessaging::{
        DestroyWindow, GetWindowRect, PM_REMOVE, PeekMessageW, SendMessageW, WS_MAXIMIZE,
    };

    use super::*;

    /// The real window, never shown and silent, driven by the messages Windows sends.
    struct Window {
        app: Box<App>,
        hwnd: HWND,
        node: NodeId,
    }

    impl Window {
        fn send(&self, msg: u32, wparam: usize, x: f32, y: f32) {
            let s = self.app.scale();
            let at = ((y * s) as isize) << 16 | (x * s) as isize;
            // SAFETY: the window belongs to this thread and `app` outlives it.
            unsafe { SendMessageW(self.hwnd, msg, Some(WPARAM(wparam)), Some(LPARAM(at))) };
        }

        fn click(&self, (x, y): (f32, f32)) {
            self.send(WM_MOUSEMOVE, 0, x, y);
            self.send(WM_LBUTTONDOWN, 1, x, y);
            self.send(WM_LBUTTONUP, 0, x, y);
        }

        fn state(&self) -> MediaState {
            let realm = self.app.browser.tab().realm.as_ref();
            realm.expect("a realm").media_state(self.node)
        }

        /// Handles messages and paints until `done`.
        fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
            let end = Instant::now() + Duration::from_secs(20);
            while !done(self) {
                assert!(Instant::now() < end, "never: {what}");
                self.pump();
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        fn pump(&mut self) {
            let mut msg = MSG::default();
            // SAFETY: handles this thread's messages; `app` outlives the window.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                assert!(!IsWindowVisible(self.hwnd).as_bool(), "stays hidden");
            }
            self.app.paint().unwrap();
        }

        /// Window position of the middle of a part, as laid out now.
        fn part(&self, part: Part) -> (f32, f32) {
            let (w, h) = self.app.client_size();
            let c = self.app.chrome().content;
            let area = if self.app.is_full_screen() {
                R::new(0.0, 0.0, w, h)
            } else {
                R::new(c.x, c.y, 640.0, 360.0)
            };
            let l = layout(area, &self.app.media_view(self.node).controls.unwrap()).unwrap();
            let r = l.parts().find(|p| p.0 == part).unwrap().1;
            r.center()
        }

        fn rect(&self) -> RECT {
            let mut r = RECT::default();
            // SAFETY: a query on a live window.
            unsafe { GetWindowRect(self.hwnd, &mut r) }.unwrap();
            r
        }
    }

    #[test]
    fn controls_in_a_hidden_window() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../sinter-media/testdata/");
        let url =
            sinter_net::Url::from_file_path(std::path::Path::new(dir).canonicalize().unwrap())
                .unwrap()
                .to_string();
        let (browser, load) = Browser::new(format!("{url}/controls.html"));
        let mut app = create(
            browser,
            Settings::default(),
            None,
            String::new(),
            Default::default(),
        )
        .unwrap();
        app.players = media::Players::default();
        app.start_load(load);
        let hwnd = app.hwnd;
        let node = sinter_dom::Document::parse_html("").create_element("video");
        let mut w = Window { app, hwnd, node };
        w.until("page loaded", |w| w.app.browser.tab().realm.is_some());
        let page = w.app.browser.tab().page.as_ref().unwrap();
        w.node = page.document().find_element("video").unwrap();
        w.until("video loaded", |w| w.state().duration.is_some());
        w.pump();

        // Play, then pause by clicking the picture.
        assert!(w.state().paused);
        w.click(w.part(Part::Play));
        assert!(!w.state().paused);
        w.until("playing", |w| w.state().time > 0.3);
        let c = w.app.chrome().content;
        w.click((c.x + 320.0, c.y + 100.0));
        assert!(w.state().paused);

        // Press the middle of the scrubber and drag to the left end.
        let (x, y) = w.part(Part::Scrubber);
        w.send(WM_LBUTTONDOWN, 1, x, y);
        assert!((w.state().time - 1.0).abs() < 0.05, "{}", w.state().time);
        w.send(WM_MOUSEMOVE, 1, x - 60.0, y + 90.0);
        let dragged = w.state().time;
        assert!((0.1..0.9).contains(&dragged), "{dragged}");
        w.send(WM_MOUSEMOVE, 1, 0.0, y);
        assert_eq!(w.state().time, 0.0);
        w.send(WM_LBUTTONUP, 0, 0.0, y);
        w.send(WM_MOUSEMOVE, 0, x, y);
        assert_eq!(w.state().time, 0.0, "released");

        w.click(w.part(Part::Mute));
        assert!(w.state().muted);
        w.click(w.part(Part::Volume));
        assert!(!w.state().muted && (w.state().volume - 0.5).abs() < 0.02);

        // The keyboard goes to the element used last.
        w.send(WM_KEYDOWN, 0x27, 0.0, 0.0);
        assert_eq!(w.state().time, 2.0, "limited to the end");

        // Full screen covers the monitor; Escape brings the window back as it was.
        let before = w.rect();
        // SAFETY: a query on a live window.
        let style = || unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
        let style_before = style();
        assert_eq!(style_before & WS_MAXIMIZE.0 as isize, 0);
        w.click(w.part(Part::FullScreen));
        assert!(w.app.is_full_screen());
        w.pump();
        assert_ne!(w.rect(), before);
        assert_eq!(style() & WS_OVERLAPPEDWINDOW.0 as isize, 0);
        w.click(w.part(Part::Mute));
        assert!(w.state().muted, "controls work there");
        w.send(WM_KEYDOWN, usize::from(VK_ESCAPE), 0.0, 0.0);
        assert!(!w.app.is_full_screen());
        w.pump();
        assert_eq!(w.rect(), before);
        assert_eq!(style(), style_before);

        // Leaving the page leaves full screen.
        w.click(w.part(Part::FullScreen));
        w.app.new_tab();
        assert!(!w.app.is_full_screen());
        assert_eq!(w.rect(), before);

        // SAFETY: the window belongs to this thread; `app` is dropped after it.
        unsafe { DestroyWindow(hwnd) }.unwrap();
    }
}
