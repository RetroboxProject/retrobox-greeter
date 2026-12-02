//! How the lock screen is unlocked, with no X11 and no evdev in it (so it can be tested):
//! the same button pressed N times in a row, or one swipe of a finger or the mouse.

use std::time::{Duration, Instant};

/// Counts presses of the same button in a row. Another button, or too long a pause, starts again
/// from that press.
#[derive(Debug)]
pub struct PressCounter {
    needed: u32,
    window: Duration,
    last: Option<(u32, Instant)>,
    count: u32,
}

impl PressCounter {
    pub fn new(needed: u32, window: Duration) -> Self {
        Self { needed: needed.max(1), window, last: None, count: 0 }
    }

    /// A press of `button` (any id that tells buttons apart: a keycode, a gamepad button's code)
    /// at `now`. True when it was the last one needed.
    pub fn press(&mut self, button: u32, now: Instant) -> bool {
        let same = self.last.is_some_and(|(b, at)| b == button && now.saturating_duration_since(at) <= self.window);
        self.count = if same { self.count + 1 } else { 1 };
        self.last = Some((button, now));
        if self.count >= self.needed {
            self.reset();
            return true;
        }
        false
    }

    /// Presses so far in the current run, 0 once it has gone stale (for the dots on screen).
    pub fn progress(&self, now: Instant) -> u32 {
        match self.last {
            Some((_, at)) if now.saturating_duration_since(at) <= self.window => self.count,
            _ => 0,
        }
    }

    pub fn needed(&self) -> u32 {
        self.needed
    }

    pub fn reset(&mut self) {
        self.last = None;
        self.count = 0;
    }
}

/// One drag with the pointer held (a finger on the touchscreen is one, to X). It unlocks only when
/// it is let go at least `threshold` pixels from where it started, in any direction: going back
/// under the threshold before letting go locks it again, and nothing happens.
#[derive(Debug)]
pub struct Swipe {
    threshold: f32,
    from: Option<(i32, i32)>,
    at: (i32, i32),
}

/// What a drag in progress looks like, for the circle and padlock on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwipeView {
    /// Where the finger or the mouse went down.
    pub origin: (f32, f32),
    /// Where it is now.
    pub pos: (f32, f32),
    /// Distance gone over the threshold, 0.0..=1.0.
    pub progress: f32,
    /// Past the threshold: letting go here unlocks.
    pub armed: bool,
}

impl Swipe {
    pub fn new(threshold: f32) -> Self {
        Self { threshold: threshold.max(1.0), from: None, at: (0, 0) }
    }

    /// `percent` of the longer side of a `w` x `h` screen (its width, in landscape).
    pub fn for_screen(w: u32, h: u32, percent: u32) -> Self {
        Self::new(w.max(h) as f32 * percent as f32 / 100.0)
    }

    pub fn down(&mut self, x: i32, y: i32) {
        self.from = Some((x, y));
        self.at = (x, y);
    }

    /// The pointer moved with the button held.
    pub fn motion(&mut self, x: i32, y: i32) {
        if self.from.is_some() {
            self.at = (x, y);
        }
    }

    fn distance(&self) -> Option<f32> {
        let (x0, y0) = self.from?;
        let (dx, dy) = ((self.at.0 - x0) as f32, (self.at.1 - y0) as f32);
        Some((dx * dx + dy * dy).sqrt())
    }

    /// Button released: true when it was let go past the threshold (the swipe).
    pub fn up(&mut self) -> bool {
        let armed = self.distance().is_some_and(|d| d >= self.threshold);
        self.from = None;
        armed
    }

    /// The drag is dropped without unlocking (the screen went off, the daemon said no).
    pub fn cancel(&mut self) {
        self.from = None;
    }

    /// The drag in progress, if any.
    pub fn view(&self) -> Option<SwipeView> {
        let d = self.distance()?;
        let (x0, y0) = self.from?;
        Some(SwipeView {
            origin: (x0 as f32, y0 as f32),
            pos: (self.at.0 as f32, self.at.1 as f32),
            progress: (d / self.threshold).clamp(0.0, 1.0),
            armed: d >= self.threshold,
        })
    }

    pub fn threshold(&self) -> f32 {
        self.threshold
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn three_in_a_row_of_the_same_button_unlock() {
        let t0 = Instant::now();
        let mut c = PressCounter::new(3, Duration::from_secs(2));
        assert!(!c.press(7, at(t0, 0)));
        assert_eq!(c.progress(at(t0, 100)), 1);
        assert!(!c.press(7, at(t0, 400)));
        assert_eq!(c.progress(at(t0, 500)), 2);
        assert!(c.press(7, at(t0, 800)));
        // and it starts over
        assert_eq!(c.progress(at(t0, 900)), 0);
        assert!(!c.press(7, at(t0, 1000)));
    }

    #[test]
    fn another_button_in_between_starts_again_from_it() {
        let t0 = Instant::now();
        let mut c = PressCounter::new(3, Duration::from_secs(2));
        assert!(!c.press(1, at(t0, 0)));
        assert!(!c.press(1, at(t0, 200)));
        assert!(!c.press(2, at(t0, 400))); // not the same: 1 of 3 for button 2
        assert_eq!(c.progress(at(t0, 450)), 1);
        assert!(!c.press(1, at(t0, 600))); // and 1 of 3 for button 1 again
        assert!(!c.press(1, at(t0, 800)));
        assert!(c.press(1, at(t0, 1000)));
    }

    #[test]
    fn a_long_pause_starts_again() {
        let t0 = Instant::now();
        let mut c = PressCounter::new(3, Duration::from_secs(2));
        assert!(!c.press(5, at(t0, 0)));
        assert!(!c.press(5, at(t0, 500)));
        // 2.6 s after the last: too late, this is the first of a new run
        assert_eq!(c.progress(at(t0, 3100)), 0);
        assert!(!c.press(5, at(t0, 3100)));
        assert!(!c.press(5, at(t0, 3300)));
        assert!(c.press(5, at(t0, 3500)));
    }

    #[test]
    fn one_press_needed_unlocks_at_once_and_zero_means_one() {
        let t0 = Instant::now();
        assert!(PressCounter::new(1, Duration::from_secs(1)).press(1, t0));
        let mut z = PressCounter::new(0, Duration::from_secs(1));
        assert_eq!(z.needed(), 1);
        assert!(z.press(1, t0));
    }

    #[test]
    fn the_window_is_inclusive() {
        let t0 = Instant::now();
        let mut c = PressCounter::new(2, Duration::from_millis(500));
        assert!(!c.press(9, at(t0, 0)));
        assert!(c.press(9, at(t0, 500)));
    }

    #[test]
    fn the_threshold_is_a_share_of_the_longer_side() {
        assert!((Swipe::for_screen(1280, 720, 25).threshold() - 320.0).abs() < 0.01);
        assert!((Swipe::for_screen(720, 1280, 25).threshold() - 320.0).abs() < 0.01);
    }

    #[test]
    fn a_swipe_unlocks_only_when_let_go_past_the_threshold_in_any_direction() {
        let mut s = Swipe::new(100.0);
        for (x, y) in [(300, 100), (100, 300), (-100, 100), (171, 171)] {
            s.down(100, 100);
            s.motion(x, y);
            assert!(s.view().unwrap().armed, "{x},{y}");
            assert!(s.up(), "{x},{y}");
            assert_eq!(s.view(), None);
        }
    }

    #[test]
    fn going_back_under_the_threshold_locks_it_again() {
        let mut s = Swipe::new(100.0);
        s.down(0, 0);
        s.motion(60, 0);
        let v = s.view().unwrap();
        assert!(!v.armed && (v.progress - 0.6).abs() < 0.01);
        s.motion(150, 0);
        assert!(s.view().unwrap().armed);
        assert!((s.view().unwrap().progress - 1.0).abs() < f32::EPSILON, "clamped");
        s.motion(40, 0); // back
        assert!(!s.view().unwrap().armed);
        assert!(!s.up(), "let go under the threshold: nothing");
    }

    #[test]
    fn a_click_is_not_a_swipe_and_motion_without_a_press_is_nothing() {
        let mut s = Swipe::new(100.0);
        s.down(50, 50);
        s.motion(60, 55);
        assert!(!s.up());
        s.motion(500, 500);
        assert_eq!(s.view(), None);
        assert!(!s.up());
    }

    #[test]
    fn a_cancelled_drag_does_not_unlock() {
        let mut s = Swipe::new(100.0);
        s.down(0, 0);
        s.motion(0, 400);
        s.cancel();
        assert!(!s.up());
    }
}
