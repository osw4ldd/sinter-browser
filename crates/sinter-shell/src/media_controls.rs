//! Media controls: which parts there are, where they go, what they do and when they
//! show. Painting and input live in the shell.
//!
//! Laid out on an 8 pt grid: a 40 pt bar with 32 pt targets, floating 8 pt from the
//! edges of a video and filling an audio element.

use std::time::Duration;

use sinter_js::{MediaAction, MediaState};

use crate::chrome::R;

/// Height of the bar.
const BAR: f32 = 40.0;
/// Side of a button, and height of every part.
const TARGET: f32 = 32.0;
/// Space around the bar of a video.
const MARGIN: f32 = 8.0;
/// Space around the parts in the bar.
const PADDING: f32 = 4.0;
/// Narrowest useful slider.
const SLIDER: f32 = 64.0;
/// Distance of a slider's ends from its part's edges, so that the knob fits.
pub const SLIDER_INSET: f32 = 8.0;
/// Time the bar stays after the pointer last moved over a playing video.
pub const LINGER: Duration = Duration::from_secs(3);
/// Seconds an arrow key moves the position.
const KEY_STEP: f64 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Play,
    Elapsed,
    Scrubber,
    Remaining,
    Mute,
    Volume,
    FullScreen,
    /// The bar between the other parts.
    Bar,
}

/// What an element needs controls for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Content {
    pub video: bool,
    pub sound: bool,
    /// Times show hours.
    pub long: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub bar: R,
    parts: Vec<(Part, R)>,
}

impl Layout {
    /// Lays out the controls of an element that covers `area`. `None` if it is too small.
    pub fn new(area: R, content: &Content, max_width: f32) -> Option<Self> {
        let margin = if content.video { MARGIN } else { 0.0 };
        let w = (area.w - 2.0 * margin).min(max_width);
        if w < TARGET + 2.0 * PADDING || area.h < BAR + 2.0 * margin {
            return None;
        }
        let y = if content.video {
            area.bottom() - margin - BAR
        } else {
            area.y + (area.h - BAR) / 2.0
        };
        let bar = R::new(area.x + (area.w - w) / 2.0, y, w, BAR);

        // The most useful parts get their space first.
        let mut free = w - 2.0 * PADDING - TARGET;
        let mut fits = |wanted: bool, width: f32, spare: f32| {
            let fits = wanted && free >= width + spare;
            if fits {
                free -= width;
            }
            fits
        };
        let time = if content.long { 64.0 } else { 48.0 };
        let full_screen = fits(content.video, TARGET, 0.0);
        let scrubber = fits(true, SLIDER, 0.0);
        let mute = fits(content.sound, TARGET, 0.0);
        let elapsed = fits(scrubber, time, 0.0);
        let remaining = fits(elapsed, time, 0.0);
        let volume = fits(mute && remaining, SLIDER, SLIDER);

        let mut parts = Vec::new();
        let mut x = bar.x + PADDING;
        let mut place = |part: Part, there: bool, width: f32| {
            if there {
                parts.push((part, R::new(x, bar.y + PADDING, width, TARGET)));
                x += width;
            }
        };
        place(Part::Play, true, TARGET);
        place(Part::Elapsed, elapsed, time);
        place(Part::Scrubber, scrubber, SLIDER + free);
        place(Part::Remaining, remaining, time);
        if !scrubber {
            // Buttons stay at the right edge.
            place(Part::Bar, free > 0.0, free);
        }
        place(Part::Mute, mute, TARGET);
        place(Part::Volume, volume, SLIDER);
        place(Part::FullScreen, full_screen, TARGET);
        parts.retain(|(p, _)| *p != Part::Bar);
        Some(Layout { bar, parts })
    }

    /// The parts from left to right.
    pub fn parts(&self) -> impl Iterator<Item = (Part, R)> + '_ {
        self.parts.iter().copied()
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Part> {
        let part = self.parts().find(|(_, r)| r.contains(x, y)).map(|p| p.0);
        part.or_else(|| self.bar.contains(x, y).then_some(Part::Bar))
    }

    /// What pressing `part` at `x`, or dragging it there, does. Full screen is the
    /// window's business.
    pub fn action(&self, part: Part, x: f32, state: &MediaState) -> Option<MediaAction> {
        let along = || {
            let (_, r) = self.parts().find(|p| p.0 == part)?;
            let at = (x - r.x - SLIDER_INSET) / (r.w - 2.0 * SLIDER_INSET);
            Some(f64::from(at.clamp(0.0, 1.0)))
        };
        match part {
            Part::Play => Some(MediaAction::TogglePlay),
            Part::Mute => Some(MediaAction::ToggleMute),
            Part::Scrubber => Some(MediaAction::Seek(along()? * state.duration?)),
            Part::Volume => Some(MediaAction::Volume(along()?)),
            Part::Elapsed | Part::Remaining | Part::FullScreen | Part::Bar => None,
        }
    }
}

impl Part {
    /// Follows the pointer while the button is down.
    pub fn is_slider(self) -> bool {
        matches!(self, Part::Scrubber | Part::Volume)
    }
}

/// What a key (a Windows virtual key code) does to the element used last.
pub fn key_action(key: u16, state: &MediaState) -> Option<MediaAction> {
    const M: u16 = b'M' as u16;
    match key {
        0x20 => Some(MediaAction::TogglePlay),
        0x25 => Some(MediaAction::Seek(state.time - KEY_STEP)),
        0x27 => Some(MediaAction::Seek(state.time + KEY_STEP)),
        0x26 => Some(MediaAction::Volume(state.volume + 0.1)),
        0x28 => Some(MediaAction::Volume(state.volume - 0.1)),
        M => Some(MediaAction::ToggleMute),
        _ => None,
    }
}

/// `m:ss`, or `h:mm:ss` when `long`.
pub fn format_time(seconds: f64, long: bool) -> String {
    let s = seconds.max(0.0) as u64;
    if long {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Time left, in whole seconds that change together with the elapsed ones.
pub fn remaining(time: f64, duration: f64) -> f64 {
    (duration.round() - time.floor()).max(0.0)
}

/// Whether the bar shows. `moved` is the time since the pointer last moved over the
/// element, `None` when it is elsewhere.
pub fn visible(state: &MediaState, video: bool, moved: Option<Duration>, dragging: bool) -> bool {
    !video || state.paused || dragging || moved.is_some_and(|t| t < LINGER)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATE: MediaState = MediaState {
        paused: false,
        time: 20.0,
        duration: Some(100.0),
        volume: 0.5,
        muted: false,
        failed: false,
    };

    fn layout(w: f32, h: f32) -> Option<Layout> {
        Layout::new(
            R::new(10.0, 20.0, w, h),
            &Content {
                video: true,
                sound: true,
                long: false,
            },
            f32::MAX,
        )
    }

    #[test]
    fn parts_stay_in_the_bar_and_apart() {
        for w in [56.0, 100.0, 160.0, 240.0, 320.0, 480.0, 1280.0] {
            let l = layout(w, 200.0).unwrap();
            assert_eq!((l.bar.y, l.bar.h), (172.0, 40.0));
            assert_eq!((l.bar.x, l.bar.w), (18.0, w - 16.0));
            let mut end = l.bar.x;
            for (part, r) in l.parts() {
                assert!(
                    r.x >= end && r.right() <= l.bar.right(),
                    "{w}: {part:?} {r:?}"
                );
                assert!(r.w >= 32.0 && r.h == 32.0, "{w}: {part:?} {r:?}");
                end = r.right();
            }
            assert_eq!(l.parts().next().unwrap().0, Part::Play);
        }
        assert!(layout(40.0, 200.0).is_none() && layout(320.0, 40.0).is_none());
    }

    #[test]
    fn wide_bars_have_more_parts() {
        let parts = |w| {
            layout(w, 200.0)
                .unwrap()
                .parts()
                .map(|p| p.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(parts(56.0), [Part::Play]);
        use Part::*;
        assert_eq!(
            parts(480.0),
            [Play, Elapsed, Scrubber, Remaining, Mute, Volume, FullScreen]
        );
        assert!(!parts(320.0).contains(&Volume) && parts(320.0).contains(&Mute));
        // Audio fills its element and has no full screen; silent video no volume.
        let area = R::new(0.0, 0.0, 300.0, 40.0);
        let audio = Layout::new(
            area,
            &Content {
                video: false,
                sound: true,
                long: false,
            },
            f32::MAX,
        )
        .unwrap();
        assert_eq!((audio.bar.x, audio.bar.y, audio.bar.w), (0.0, 0.0, 300.0));
        assert!(audio.parts().all(|p| p.0 != FullScreen));
        let silent = Content {
            video: true,
            sound: false,
            long: false,
        };
        let silent = Layout::new(R::new(0.0, 0.0, 600.0, 300.0), &silent, f32::MAX).unwrap();
        assert!(silent.parts().all(|p| p.0 != Mute && p.0 != Volume));
        // In full screen the bar is centred and not wider than it needs to be.
        let full = Content {
            video: true,
            sound: true,
            long: true,
        };
        let full = Layout::new(R::new(0.0, 0.0, 1920.0, 1080.0), &full, 720.0).unwrap();
        assert_eq!((full.bar.x, full.bar.w), (600.0, 720.0));
    }

    #[test]
    fn hits() {
        let l = layout(480.0, 200.0).unwrap();
        let at = |p: Part| l.parts().find(|x| x.0 == p).unwrap().1;
        for (part, r) in l.parts() {
            assert_eq!(l.hit(r.x + r.w / 2.0, r.y + r.h / 2.0), Some(part));
        }
        assert_eq!(
            l.hit(l.bar.x + 1.0, l.bar.y + 1.0),
            Some(Part::Bar),
            "between parts"
        );
        assert_eq!(l.hit(100.0, 60.0), None, "the picture");

        let s = at(Part::Scrubber);
        assert_eq!(
            l.action(Part::Scrubber, s.x - 50.0, &STATE),
            Some(MediaAction::Seek(0.0))
        );
        assert_eq!(
            l.action(Part::Scrubber, s.right() + 9.0, &STATE),
            Some(MediaAction::Seek(100.0))
        );
        assert_eq!(
            l.action(Part::Scrubber, s.x + s.w / 2.0, &STATE),
            Some(MediaAction::Seek(50.0))
        );
        let v = at(Part::Volume);
        assert_eq!(
            l.action(Part::Volume, v.x + v.w / 2.0, &STATE),
            Some(MediaAction::Volume(0.5))
        );
        assert_eq!(
            l.action(Part::Play, 0.0, &STATE),
            Some(MediaAction::TogglePlay)
        );
        assert_eq!(
            l.action(Part::Mute, 0.0, &STATE),
            Some(MediaAction::ToggleMute)
        );
        assert_eq!(l.action(Part::Bar, 0.0, &STATE), None);
        let live = MediaState {
            duration: None,
            ..STATE
        };
        assert_eq!(l.action(Part::Scrubber, s.x, &live), None);
    }

    #[test]
    fn times() {
        assert_eq!(format_time(0.0, false), "0:00");
        assert_eq!(format_time(65.9, false), "1:05");
        assert_eq!(format_time(65.0, true), "0:01:05");
        assert_eq!(format_time(3725.0, true), "1:02:05");
        assert_eq!(format_time(-3.0, false), "0:00");
        assert_eq!(format_time(f64::NAN, false), "0:00");
    }

    #[test]
    fn elapsed_and_remaining_add_up() {
        assert_eq!(remaining(0.0, 1.07), 1.0);
        assert_eq!(remaining(0.99, 10.4), 10.0);
        assert_eq!(remaining(1.0, 10.4), 9.0);
        assert_eq!(remaining(10.4, 10.4), 0.0);
        assert_eq!(remaining(3.0, 2.6), 0.0);
    }

    #[test]
    fn keys() {
        assert_eq!(key_action(0x20, &STATE), Some(MediaAction::TogglePlay));
        assert_eq!(key_action(0x25, &STATE), Some(MediaAction::Seek(15.0)));
        assert_eq!(key_action(0x27, &STATE), Some(MediaAction::Seek(25.0)));
        assert_eq!(key_action(0x26, &STATE), Some(MediaAction::Volume(0.6)));
        assert_eq!(key_action(0x28, &STATE), Some(MediaAction::Volume(0.4)));
        assert_eq!(
            key_action(u16::from(b'M'), &STATE),
            Some(MediaAction::ToggleMute)
        );
        assert_eq!(key_action(u16::from(b'Q'), &STATE), None);
    }

    #[test]
    fn bar_hides_while_a_video_plays_untouched() {
        let ms = |n| Some(std::time::Duration::from_millis(n));
        assert!(visible(&STATE, true, ms(100), false));
        assert!(!visible(&STATE, true, ms(3100), false), "pointer rests");
        assert!(!visible(&STATE, true, None, false), "pointer elsewhere");
        assert!(visible(&STATE, true, None, true), "dragging");
        assert!(visible(&STATE, false, None, false), "audio always shows it");
        assert!(visible(
            &MediaState {
                paused: true,
                ..STATE
            },
            true,
            None,
            false
        ));
    }
}
