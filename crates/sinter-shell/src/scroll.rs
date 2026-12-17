//! Animated scrolling and page zoom levels (platform independent, unit tested).
//!
//! Scroll positions are in CSS pixels of the page. Mouse wheel notches and
//! keyboard scrolling animate to a target with an ease-out curve; a new request
//! during an animation re-targets from the current position, so fast wheel spins
//! accumulate instead of stuttering. With "reduce motion" the caller jumps.

use std::time::{Duration, Instant};

/// Duration of one scroll animation.
pub const SCROLL_DURATION: Duration = Duration::from_millis(160);

/// An in-flight scroll animation from `from` to `to`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SmoothScroll {
    from: f32,
    to: f32,
    start: Instant,
    duration: Duration,
}

impl SmoothScroll {
    /// Starts an animation at `now` from `from` to `to`.
    #[must_use]
    pub fn new(from: f32, to: f32, now: Instant) -> Self {
        Self {
            from,
            to,
            start: now,
            duration: SCROLL_DURATION,
        }
    }

    /// Final position of the animation.
    #[must_use]
    pub fn target(&self) -> f32 {
        self.to
    }

    /// Position at `now` and whether the animation has finished.
    #[must_use]
    pub fn sample(&self, now: Instant) -> (f32, bool) {
        let t =
            now.saturating_duration_since(self.start).as_secs_f32() / self.duration.as_secs_f32();
        if t >= 1.0 {
            return (self.to, true);
        }
        // Ease-out cubic: fast start, gentle stop.
        let e = 1.0 - (1.0 - t).powi(3);
        (self.from + (self.to - self.from) * e, false)
    }

    /// Re-targets by `delta` from the current position, clamped to `[0, max]`.
    #[must_use]
    pub fn retarget(&self, delta: f32, max: f32, now: Instant) -> Self {
        let (cur, _) = self.sample(now);
        Self::new(cur, (self.to + delta).clamp(0.0, max), now)
    }
}

/// Page zoom presets, as fractions of 100 %.
pub const ZOOM_LEVELS: [f32; 12] = [
    0.5, 0.63, 0.75, 0.85, 1.0, 1.15, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0,
];
/// Smallest continuous (pinch) zoom.
pub const ZOOM_MIN: f32 = 0.5;
/// Largest continuous (pinch) zoom.
pub const ZOOM_MAX: f32 = 3.0;

/// Next preset above (`up`) or below the current zoom.
#[must_use]
pub fn zoom_step(current: f32, up: bool) -> f32 {
    let eps = 0.005;
    if up {
        ZOOM_LEVELS
            .iter()
            .copied()
            .find(|&z| z > current + eps)
            .unwrap_or(ZOOM_MAX)
    } else {
        ZOOM_LEVELS
            .iter()
            .rev()
            .copied()
            .find(|&z| z < current - eps)
            .unwrap_or(ZOOM_MIN)
    }
}

/// Continuous zoom for a precision-touchpad pinch (reported as Ctrl + a
/// fractional wheel delta, 120 units per notch).
#[must_use]
pub fn zoom_pinch(current: f32, wheel_delta: f32) -> f32 {
    (current * (wheel_delta / 600.0).exp()).clamp(ZOOM_MIN, ZOOM_MAX)
}

/// Scroll position that keeps the page point under `anchor` (a distance from
/// the top of the viewport in DIPs) fixed when zoom changes.
#[must_use]
pub fn anchored_scroll(scroll: f32, anchor: f32, old_zoom: f32, new_zoom: f32) -> f32 {
    let point = scroll + anchor / old_zoom;
    (point - anchor / new_zoom).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animation_eases_and_finishes() {
        let t0 = Instant::now();
        let s = SmoothScroll::new(0.0, 100.0, t0);
        assert_eq!(s.sample(t0), (0.0, false));
        let (mid, done) = s.sample(t0 + SCROLL_DURATION / 2);
        assert!(
            !done && mid > 50.0 && mid < 100.0,
            "ease-out is past half way: {mid}"
        );
        assert_eq!(s.sample(t0 + SCROLL_DURATION), (100.0, true));
    }

    #[test]
    fn retarget_accumulates_and_clamps() {
        let t0 = Instant::now();
        let s = SmoothScroll::new(0.0, 100.0, t0);
        let r = s.retarget(100.0, 1000.0, t0 + SCROLL_DURATION / 2);
        assert_eq!(r.target(), 200.0);
        assert!(
            r.sample(t0 + SCROLL_DURATION / 2).0 > 50.0,
            "continues from the current position"
        );
        assert_eq!(s.retarget(5000.0, 300.0, t0).target(), 300.0);
        assert_eq!(s.retarget(-5000.0, 300.0, t0).target(), 0.0);
    }

    #[test]
    fn zoom_steps_through_presets() {
        assert_eq!(zoom_step(1.0, true), 1.15);
        assert_eq!(zoom_step(1.0, false), 0.85);
        assert_eq!(
            zoom_step(1.07, true),
            1.15,
            "from a pinch value to the next preset"
        );
        assert_eq!(zoom_step(1.07, false), 1.0);
        assert_eq!(zoom_step(3.0, true), 3.0);
        assert_eq!(zoom_step(0.5, false), 0.5);
    }

    #[test]
    fn pinch_is_continuous_and_bounded() {
        assert!(zoom_pinch(1.0, 30.0) > 1.0 && zoom_pinch(1.0, 30.0) < 1.1);
        assert!(zoom_pinch(1.0, -30.0) < 1.0);
        assert_eq!(zoom_pinch(2.9, 6000.0), ZOOM_MAX);
        assert_eq!(zoom_pinch(0.6, -6000.0), ZOOM_MIN);
    }

    #[test]
    fn zoom_keeps_the_anchor_point() {
        // At 100 % the point 200 px below the viewport top is page y = 500.
        let s = anchored_scroll(300.0, 200.0, 1.0, 2.0);
        assert_eq!(s + 200.0 / 2.0, 500.0);
        assert_eq!(anchored_scroll(0.0, 0.0, 1.0, 2.0), 0.0);
    }
}
