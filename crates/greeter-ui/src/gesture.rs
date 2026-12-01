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

/// One drag with the pointer held (a finger on the touchscreen is one, to X): unlocks as soon as
/// it has gone `threshold` pixels from where it started, in any direction.
#[derive(Debug)]
pub struct Swipe {
    threshold: f32,
    from: Option<(i32, i32)>,
}

impl Swipe {
    pub fn new(threshold: f32) -> Self {
        Self { threshold, from: None }
    }

    /// `percent` of the shorter side of a `w` x `h` screen.
    pub fn for_screen(w: u32, h: u32, percent: u32) -> Self {
        Self::new(w.min(h) as f32 * percent as f32 / 100.0)
    }

    pub fn down(&mut self, x: i32, y: i32) {
        self.from = Some((x, y));
    }

    /// The pointer moved with the button held. True when this is the swipe.
    pub fn motion(&mut self, x: i32, y: i32) -> bool {
        let Some((x0, y0)) = self.from else { return false };
        let (dx, dy) = ((x - x0) as f32, (y - y0) as f32);
        if (dx * dx + dy * dy).sqrt() >= self.threshold {
            self.from = None;
            return true;
        }
        false
    }

    /// Button released (or the drag was cancelled): a plain click is not a swipe.
    pub fn up(&mut self) {
        self.from = None;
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
    fn a_swipe_needs_the_distance_in_any_direction() {
        let mut s = Swipe::for_screen(1280, 720, 25); // 180 px
        assert!((s.threshold() - 180.0).abs() < 0.01);
        s.down(600, 600);
        assert!(!s.motion(610, 500)); // 100 px up
        assert!(s.motion(600, 410)); // 190 px up
        // consumed: more motion without a new press does nothing
        assert!(!s.motion(600, 100));

        s.down(100, 100);
        assert!(s.motion(300, 100)); // sideways works too
        s.down(100, 100);
        assert!(s.motion(100, 300)); // and down
    }

    #[test]
    fn a_click_is_not_a_swipe() {
        let mut s = Swipe::new(100.0);
        s.down(50, 50);
        assert!(!s.motion(60, 55)); // a tap's wobble
        s.up();
        assert!(!s.motion(500, 500)); // motion with no press is nothing
    }

    #[test]
    fn a_short_drag_then_release_then_motion_does_not_count() {
        let mut s = Swipe::new(100.0);
        s.down(0, 0);
        assert!(!s.motion(50, 0));
        s.up();
        s.down(0, 0); // a new drag measures from its own start
        assert!(!s.motion(60, 0));
    }
}
