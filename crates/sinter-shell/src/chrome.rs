//! Browser chrome geometry and hit testing, Safari "Compact" layout.
//!
//! Units are DIPs (= CSS px). Reference: Safari 17+ compact tab layout —
//! window controls at the leading edge, sidebar button, back/forward, tabs
//! living in the toolbar where the active tab *is* the smart search field,
//! new-tab button at the trailing edge. Unlike in Safari, the other tabs stay visible
//! while the field has the focus.

/// Toolbar height (Safari's unified compact toolbar is 52pt).
pub const TOOLBAR_H: f32 = 52.0;
pub const SIDEBAR_W: f32 = 240.0;
/// Height of tabs and the search field.
pub const FIELD_H: f32 = 32.0;
pub const BUTTON: f32 = 28.0;
/// Window-control ("traffic light") diameter and center spacing.
pub const LIGHT_D: f32 = 12.0;
pub const LIGHT_GAP: f32 = 20.0;
/// Narrowest tab. When more are open than fit, those around the active one are shown.
const MIN_TAB_W: f32 = 36.0;
/// Narrowest tab with a close button; the middle mouse button closes any.
const CLOSABLE_TAB_W: f32 = 72.0;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct R {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl R {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        R { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

/// What a point in the window is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    None,
    /// Empty toolbar area: drags the window, double-click zooms.
    Caption,
    Close,
    Minimize,
    Zoom,
    Sidebar,
    Back,
    Forward,
    Field,
    Shield,
    Reload,
    Tab(usize),
    CloseTab(usize),
    NewTab,
    Settings,
    Content,
}

impl Hit {
    /// Whether this is a pressable control (hand cursor, hover fill).
    pub fn is_button(self) -> bool {
        !matches!(self, Hit::None | Hit::Caption | Hit::Field | Hit::Content)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabSlot {
    pub index: usize,
    pub rect: R,
    /// Empty if the tab has no close button: the only tab and very narrow ones.
    pub close: R,
    pub active: bool,
}

/// Geometry for one frame.
#[derive(Debug, Clone, PartialEq)]
pub struct Chrome {
    pub width: f32,
    pub lights: [R; 3],
    pub sidebar_button: R,
    pub back: R,
    pub forward: R,
    pub tabs: Vec<TabSlot>,
    pub new_tab: R,
    pub settings: R,
    pub sidebar: Option<R>,
    pub content: R,
}

fn button_at(x: f32) -> R {
    R::new(x, (TOOLBAR_H - BUTTON) / 2.0, BUTTON, BUTTON)
}

impl Chrome {
    pub fn compute(
        width: f32,
        height: f32,
        tabs: usize,
        active: usize,
        sidebar: bool,
        field_focused: bool,
    ) -> Self {
        let cy = TOOLBAR_H / 2.0;
        let light = |i: f32| {
            R::new(
                20.0 + i * LIGHT_GAP - LIGHT_D / 2.0,
                cy - LIGHT_D / 2.0,
                LIGHT_D,
                LIGHT_D,
            )
        };
        let lights = [light(0.0), light(1.0), light(2.0)];
        let sidebar_button = button_at(80.0);
        // With the sidebar open, navigation sits just past the sidebar edge (as in Safari).
        let nav_x = if sidebar {
            (SIDEBAR_W + 8.0).max(116.0)
        } else {
            116.0
        };
        let back = button_at(nav_x);
        let forward = button_at(nav_x + BUTTON + 4.0);
        let settings = button_at(width - 16.0 - BUTTON);
        let new_tab = button_at(settings.x - 4.0 - BUTTON);

        let region_x = forward.right() + 16.0;
        let region_w = (new_tab.x - 12.0 - region_x).max(0.0);
        let y = (TOOLBAR_H - FIELD_H) / 2.0;
        let mut slots = Vec::with_capacity(tabs);
        if tabs == 1 {
            // Field centered in the window (Safari keeps it optically centered), clamped to the region.
            let w = if field_focused {
                region_w * 0.8
            } else {
                region_w * 0.6
            }
            .clamp(280.0_f32.min(region_w), 680.0);
            let x = ((width - w) / 2.0).clamp(region_x, region_x + region_w - w);
            slots.push(TabSlot {
                index: active,
                rect: R::new(x, y, w, FIELD_H),
                close: R::default(),
                active: true,
            });
        } else if tabs > 1 {
            // The other tabs stay in place while the field has the focus: a new tab starts
            // focused, and they must remain visible and closable then.
            let gap = crate::tab_strip::GAP;
            let least_active = 200.0_f32.min(region_w);
            let room = ((region_w - least_active) / (MIN_TAB_W + gap)).max(0.0) as usize;
            let shown = (room + 1).min(tabs);
            let first = active.saturating_sub(shown / 2).min(tabs - shown);
            let gaps = gap * (shown - 1) as f32;
            // Never narrower than an equal share: with few tabs they split the space evenly.
            let equal = (region_w - gaps) / shown as f32;
            let active_w = (region_w * 0.42)
                .min(560.0)
                .min(region_w - gaps - MIN_TAB_W * (shown - 1) as f32)
                .max(least_active)
                .max(equal);
            let other_w = (region_w - active_w - gaps) / (shown - 1).max(1) as f32;
            let mut x = region_x;
            for i in first..first + shown {
                let active = i == active;
                let w = if active { active_w } else { other_w };
                slots.push(TabSlot {
                    index: i,
                    rect: R::new(x, y, w, FIELD_H),
                    // On a narrow tab the button would take the place of the tab itself.
                    close: if active || w >= CLOSABLE_TAB_W {
                        R::new(x + 6.0, y + (FIELD_H - 20.0) / 2.0, 20.0, 20.0)
                    } else {
                        R::default()
                    },
                    active,
                });
                x += w + gap;
            }
        }

        let (sidebar_r, content_x) = if sidebar {
            (
                Some(R::new(0.0, TOOLBAR_H, SIDEBAR_W, height - TOOLBAR_H)),
                SIDEBAR_W,
            )
        } else {
            (None, 0.0)
        };
        Chrome {
            width,
            lights,
            sidebar_button,
            back,
            forward,
            tabs: slots,
            new_tab,
            settings,
            sidebar: sidebar_r,
            content: R::new(
                content_x,
                TOOLBAR_H,
                (width - content_x).max(0.0),
                (height - TOOLBAR_H).max(0.0),
            ),
        }
    }

    /// The smart search field (the active tab).
    pub fn field(&self) -> R {
        self.tabs
            .iter()
            .find(|t| t.active)
            .map_or_else(R::default, |t| t.rect)
    }

    pub fn shield(&self) -> R {
        let f = self.field();
        let close = self
            .tabs
            .iter()
            .find(|t| t.active)
            .map_or(0.0, |t| t.close.w);
        R::new(f.x + 6.0 + close, f.y + 4.0, 24.0, FIELD_H - 8.0)
    }

    pub fn reload(&self) -> R {
        let f = self.field();
        R::new(f.right() - 30.0, f.y + 4.0, 24.0, FIELD_H - 8.0)
    }

    pub fn hit(&self, x: f32, y: f32) -> Hit {
        if y < TOOLBAR_H {
            for (r, h) in self
                .lights
                .iter()
                .zip([Hit::Close, Hit::Minimize, Hit::Zoom])
            {
                // Generous target (Safari's controls react on a 20pt square).
                let target = R::new(r.x - 4.0, r.y - 4.0, r.w + 8.0, r.h + 8.0);
                if target.contains(x, y) {
                    return h;
                }
            }
            for (r, h) in [
                (self.sidebar_button, Hit::Sidebar),
                (self.back, Hit::Back),
                (self.forward, Hit::Forward),
                (self.new_tab, Hit::NewTab),
                (self.settings, Hit::Settings),
            ] {
                if r.contains(x, y) {
                    return h;
                }
            }
            for t in &self.tabs {
                if !t.rect.contains(x, y) {
                    continue;
                }
                if t.close.contains(x, y) {
                    return Hit::CloseTab(t.index);
                }
                if t.active {
                    if self.reload().contains(x, y) {
                        return Hit::Reload;
                    }
                    if self.shield().contains(x, y) {
                        return Hit::Shield;
                    }
                    return Hit::Field;
                }
                return Hit::Tab(t.index);
            }
            return Hit::Caption;
        }
        if self.content.contains(x, y) {
            Hit::Content
        } else {
            Hit::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_tab_field_is_centered() {
        let c = Chrome::compute(1280.0, 800.0, 1, 0, false, false);
        let f = c.field();
        assert!(
            (f.center().0 - 640.0).abs() < 0.5,
            "center {}",
            f.center().0
        );
        assert_eq!(c.hit(f.x + 100.0, f.y + 10.0), Hit::Field);
        assert_eq!(c.hit(f.right() - 10.0, f.y + 10.0), Hit::Reload);
        assert_eq!(c.hit(f.x + 10.0, f.y + 10.0), Hit::Shield);
    }

    #[test]
    fn controls_and_caption() {
        let c = Chrome::compute(1280.0, 800.0, 1, 0, true, false);
        let (x, y) = c.lights[0].center();
        assert_eq!(c.hit(x, y), Hit::Close);
        assert_eq!(c.hit(c.lights[2].center().0, y), Hit::Zoom);
        assert_eq!(c.hit(c.back.center().0, y), Hit::Back);
        assert_eq!(c.hit(c.new_tab.center().0, y), Hit::NewTab);
        assert_eq!(c.hit(c.settings.center().0, y), Hit::Settings);
        assert!(c.settings.right() < c.width);
        assert_eq!(c.hit(400.0, 2.0), Hit::Caption);
        assert_eq!(c.hit(300.0, 400.0), Hit::Content);
        assert_eq!(c.hit(100.0, 400.0), Hit::None, "sidebar");
        assert!(c.back.x >= SIDEBAR_W, "navigation follows the sidebar edge");
    }

    #[test]
    fn multiple_tabs_and_focus_expansion() {
        let c = Chrome::compute(1280.0, 800.0, 3, 1, false, false);
        assert_eq!(c.tabs.len(), 3);
        assert!(c.tabs[1].rect.w > c.tabs[0].rect.w, "active tab is wider");
        for w in [700.0, 960.0, 1280.0, 1920.0] {
            let two = Chrome::compute(w, 800.0, 2, 1, false, false);
            assert!(
                two.tabs[1].rect.w >= two.tabs[0].rect.w - 0.01,
                "active never narrower at {w}"
            );
        }
        let t0 = c.tabs[0];
        assert_eq!(
            c.hit(t0.rect.center().0 + 8.0, t0.rect.center().1),
            Hit::Tab(0)
        );
        assert_eq!(
            c.hit(t0.close.center().0, t0.close.center().1),
            Hit::CloseTab(0)
        );
        // A new tab opens with the field focused; the others must not disappear.
        let focused = Chrome::compute(1280.0, 800.0, 3, 1, false, true);
        assert_eq!(focused.tabs, c.tabs);
        // The active tab can be closed too, and its other controls stay reachable.
        let active = c.tabs[1];
        assert_eq!(
            c.hit(active.close.center().0, active.close.center().1),
            Hit::CloseTab(1)
        );
        let (x, y) = c.shield().center();
        assert_eq!(c.hit(x, y), Hit::Shield);
        assert_eq!(c.hit(active.rect.center().0, y), Hit::Field);
    }

    #[test]
    fn many_tabs_stay_inside_the_toolbar() {
        for width in [480.0, 700.0, 1280.0, 1920.0] {
            for tabs in 2..60 {
                for active in [0, tabs / 2, tabs - 1] {
                    let c = Chrome::compute(width, 800.0, tabs, active, false, false);
                    let at = format!("{tabs} tabs, {active} active, {width} wide");
                    assert!(c.tabs.iter().any(|t| t.active && t.close.w > 0.0), "{at}");
                    assert!(c.tabs[0].rect.x >= c.forward.right(), "{at}");
                    let end = c.tabs.last().map_or(0.0, |t| t.rect.right());
                    assert!(end <= c.new_tab.x, "{at}: ends at {end}");
                    assert!(c.tabs.iter().all(|t| t.rect.w >= MIN_TAB_W - 0.01), "{at}");
                    for t in &c.tabs {
                        let (x, y) = (t.rect.right() - 3.0, t.rect.center().1);
                        let want = if t.active {
                            Hit::Reload
                        } else {
                            Hit::Tab(t.index)
                        };
                        assert_eq!(
                            c.hit(x - if t.active { 10.0 } else { 0.0 }, y),
                            want,
                            "{at}"
                        );
                    }
                }
            }
        }
    }
}
