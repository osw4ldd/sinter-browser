//! Movement of the tabs in the toolbar when one opens, closes or changes its size
//! (platform independent, unit tested).
//!
//! [`Chrome`](crate::chrome::Chrome) says where the tabs belong, and that is where the pointer
//! finds them at once. The strip only decides where they are painted on the way there: a new
//! tab grows out of its neighbor's side while the others make room, and a closed one shrinks
//! away between them.

use std::time::{Duration, Instant};

use crate::chrome::R;

/// Duration of one movement.
pub const DURATION: Duration = Duration::from_millis(200);
/// Longest time one frame advances: when a page load holds up the window, the movement goes on
/// from where it was instead of jumping to the end.
const MAX_STEP: Duration = Duration::from_millis(32);
/// Space between tabs.
pub const GAP: f32 = 6.0;

/// A tab and where it belongs.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub id: u64,
    pub title: String,
    pub active: bool,
    pub rect: R,
}

/// A tab as painted now.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    pub place: Place,
    pub rect: R,
    /// Below 1 while the tab appears or vanishes.
    pub opacity: f32,
    /// Closed (or scrolled out of the toolbar), only painted until it is gone.
    pub leaving: bool,
    from: R,
    entering: bool,
}

#[derive(Debug, Default)]
pub struct TabStrip {
    tabs: Vec<Shown>,
    /// Window width and content start the places were made for.
    frame: (f32, f32),
    /// 0 to 1; `None` at rest.
    progress: Option<f32>,
    last: Option<Instant>,
}

fn mix(a: R, b: R, t: f32) -> R {
    let f = |a: f32, b: f32| a + (b - a) * t;
    R::new(f(a.x, b.x), f(a.y, b.y), f(a.w, b.w), f(a.h, b.h))
}

/// A tab without width next to the end or the start of its neighbor.
fn seam(before: Option<R>, after: Option<R>, own: R) -> R {
    let x = match (before, after) {
        (Some(b), _) => b.right() + GAP,
        (None, Some(a)) => a.x - GAP,
        (None, None) => own.center().0,
    };
    R::new(x, own.y, 0.0, own.h)
}

impl TabStrip {
    pub fn tabs(&self) -> &[Shown] {
        &self.tabs
    }

    pub fn is_moving(&self) -> bool {
        self.progress.is_some()
    }

    /// Advances to `now` and takes the new `places`. Tabs move there if `animate`, except when
    /// the toolbar itself changed (`frame`).
    pub fn update(&mut self, places: Vec<Place>, frame: (f32, f32), animate: bool, now: Instant) {
        let step = self.last.map_or(Duration::ZERO, |l| {
            now.saturating_duration_since(l).min(MAX_STEP)
        });
        self.last = Some(now);
        self.advance(step.as_secs_f32() / DURATION.as_secs_f32());

        let staying = self.tabs.iter().filter(|t| !t.leaving);
        let same = staying.clone().count() == places.len()
            && staying
                .zip(&places)
                .all(|(t, p)| (t.place.id, t.place.rect) == (p.id, p.rect));
        if same && self.frame == frame {
            let staying = self.tabs.iter_mut().filter(|t| !t.leaving);
            staying.zip(places).for_each(|(t, p)| t.place = p);
            return;
        }
        let animate = animate && !self.tabs.is_empty() && self.frame == frame;
        self.frame = frame;
        if animate {
            self.retarget(places);
        } else {
            self.progress = None;
            self.tabs = places
                .into_iter()
                .map(|place| Shown {
                    rect: place.rect,
                    from: place.rect,
                    place,
                    opacity: 1.0,
                    leaving: false,
                    entering: false,
                })
                .collect();
        }
    }

    fn advance(&mut self, by: f32) {
        let Some(progress) = self.progress else {
            return;
        };
        let progress = progress + by;
        self.progress = (progress < 1.0).then_some(progress);
        if self.progress.is_none() {
            self.tabs.retain(|t| !t.leaving);
        }
        // Ease-out cubic: fast start, gentle stop.
        let eased = 1.0 - (1.0 - progress.min(1.0)).powi(3);
        for t in &mut self.tabs {
            t.rect = mix(t.from, t.place.rect, eased);
            t.opacity = match (t.entering, t.leaving) {
                (_, true) => 1.0 - eased,
                (true, _) => eased,
                _ => 1.0,
            };
        }
    }

    /// Starts moving from what is painted now to `places`.
    fn retarget(&mut self, places: Vec<Place>) {
        let old = std::mem::take(&mut self.tabs);
        let shown = |id: u64| old.iter().find(|t| t.place.id == id);
        let target = |id: u64| places.iter().find(|p| p.id == id).map(|p| p.rect);
        // Closed tabs shrink to where their neighbors will meet.
        let mut tabs: Vec<Shown> = Vec::with_capacity(old.len() + places.len());
        for (i, t) in old.iter().enumerate() {
            if target(t.place.id).is_some() {
                continue;
            }
            let before = old[..i].iter().rev().find_map(|o| target(o.place.id));
            let after = old[i + 1..].iter().find_map(|o| target(o.place.id));
            tabs.push(Shown {
                place: Place {
                    rect: seam(before, after, t.rect),
                    ..t.place.clone()
                },
                from: t.rect,
                leaving: true,
                entering: false,
                ..t.clone()
            });
        }
        for (i, place) in places.iter().enumerate() {
            let before = places[..i].iter().rev().find_map(|p| shown(p.id));
            let after = places[i + 1..].iter().find_map(|p| shown(p.id));
            let from = shown(place.id).map(|t| t.rect);
            let start = from
                .unwrap_or_else(|| seam(before.map(|t| t.rect), after.map(|t| t.rect), place.rect));
            tabs.push(Shown {
                rect: start,
                from: start,
                opacity: if from.is_some() { 1.0 } else { 0.0 },
                leaving: false,
                entering: from.is_none(),
                place: place.clone(),
            });
        }
        self.tabs = tabs;
        self.progress = Some(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::Chrome;

    /// The strip of a window with these tabs, the last one active.
    fn places(ids: &[u64]) -> Vec<Place> {
        let chrome = Chrome::compute(1280.0, 800.0, ids.len(), ids.len() - 1, false, false);
        let place = |s: &crate::chrome::TabSlot| Place {
            id: ids[s.index],
            title: String::new(),
            active: s.active,
            rect: s.rect,
        };
        chrome.tabs.iter().map(place).collect()
    }

    struct Run {
        strip: TabStrip,
        now: Instant,
    }

    impl Run {
        fn new(ids: &[u64]) -> Self {
            let mut run = Run {
                strip: TabStrip::default(),
                now: Instant::now(),
            };
            run.frame(ids, 0);
            assert!(!run.strip.is_moving(), "the first tabs are just there");
            run
        }

        fn frame(&mut self, ids: &[u64], ms: u64) {
            self.now += Duration::from_millis(ms);
            self.strip
                .update(places(ids), (1280.0, 0.0), true, self.now);
        }

        fn rects(&self) -> Vec<R> {
            self.strip.tabs().iter().map(|t| t.rect).collect()
        }

        /// Runs to the end; the tabs must never jump, overlap or leave the toolbar.
        fn finish(&mut self, ids: &[u64]) {
            let mut frames = 0;
            while self.strip.is_moving() {
                let before = self.rects();
                self.frame(ids, 16);
                frames += 1;
                let mut staying: Vec<R> = Vec::new();
                for t in self.strip.tabs().iter().filter(|t| !t.leaving) {
                    assert!(staying.last().is_none_or(|l| l.right() <= t.rect.x + 0.01));
                    staying.push(t.rect);
                }
                if before.len() == self.strip.tabs().len() {
                    for (a, b) in before.iter().zip(self.rects()) {
                        assert!((a.x - b.x).abs() < 200.0 && (a.w - b.w).abs() < 200.0);
                    }
                }
            }
            assert!((10..=14).contains(&frames), "{frames} frames");
            let end: Vec<R> = places(ids).iter().map(|p| p.rect).collect();
            assert_eq!(self.rects(), end);
            assert!(self.strip.tabs().iter().all(|t| t.opacity == 1.0));
        }
    }

    #[test]
    fn opening_and_closing_move_smoothly() {
        let mut run = Run::new(&[1]);
        let alone = run.rects()[0];
        run.frame(&[1, 2], 16);
        assert_eq!(run.rects()[0], alone, "starts where it was");
        assert_eq!(run.rects()[1].w, 0.0);
        run.finish(&[1, 2]);
        run.frame(&[1, 2, 3], 16);
        run.finish(&[1, 2, 3]);
        // The middle tab closes: it is painted until it is gone.
        run.frame(&[1, 3], 16);
        assert_eq!(run.strip.tabs().iter().filter(|t| t.leaving).count(), 1);
        run.finish(&[1, 3]);
        run.frame(&[3], 16);
        run.finish(&[3]);
    }

    #[test]
    fn changes_on_the_way_start_from_what_is_painted() {
        let mut run = Run::new(&[1, 2]);
        run.frame(&[1, 2, 3], 16);
        run.frame(&[1, 2, 3], 16);
        run.frame(&[1, 2, 3], 16);
        let now = run.rects();
        run.now -= Duration::from_millis(16);
        run.frame(&[1, 2], 16);
        let closing = run.strip.tabs().iter().find(|t| t.leaving).unwrap();
        assert_eq!(closing.rect, now[2]);
        run.finish(&[1, 2]);
    }

    #[test]
    fn a_held_up_frame_does_not_skip_the_movement() {
        let mut run = Run::new(&[1]);
        run.frame(&[1, 2], 16);
        run.frame(&[1, 2], 5000);
        assert!(run.strip.is_moving());
    }

    #[test]
    fn a_changed_toolbar_or_reduced_motion_moves_at_once() {
        let mut run = Run::new(&[1, 2]);
        run.strip
            .update(places(&[1, 2, 3]), (1000.0, 0.0), true, run.now);
        assert!(!run.strip.is_moving());
        run.strip
            .update(places(&[1]), (1000.0, 0.0), false, run.now);
        assert!(!run.strip.is_moving());
        assert_eq!(run.rects(), [places(&[1])[0].rect]);
    }
}
