//! What the lock screen does with what it is given, with no X11, evdev or sysfs in it (so every
//! rule here is tested): wake the screen without counting that press, unlock on a run of the same
//! button or a swipe, turn the screen off after a while without input, fade out on unlock.

use crate::{
    config::Config,
    gesture::{PressCounter, Swipe, SwipeView},
};
use std::time::{Duration, Instant};

/// The keys that put a machine to sleep or turn it off, as evdev numbers (linux/input-event-codes.h):
/// KEY_POWER, KEY_SLEEP (the Switch's power button sends this one), KEY_WAKEUP and KEY_SUSPEND.
/// They are the console's own button, not a press of the lock screen's: a tap on it suspends (or
/// wakes) the console through logind or nx-debian's power-button, and counting it as one of the
/// presses made tap, resume, tap unlock the session.
const POWER_KEYS: [u32; 4] = [116, 142, 143, 205];

/// Is this evdev key code one of the console's power keys?
pub fn is_power_key(evdev_code: u32) -> bool {
    POWER_KEYS.contains(&evdev_code)
}

/// The same for an X11 keycode (evdev + 8, which is what every Xorg setup reports).
pub fn is_power_keycode(x11_code: u8) -> bool {
    x11_code >= 8 && is_power_key(u32::from(x11_code) - 8)
}

/// What the greeter was told by the keyboard, the pads or the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// A button went down: an id that tells buttons apart (key code, gamepad button code).
    Press(u32),
    /// Pointer (or a finger) went down / moved with it held / came up.
    PointerDown(i32, i32),
    PointerMove(i32, i32),
    PointerUp,
    /// The drag was taken away (a touch the compositor cancelled): dropped, it does not unlock.
    PointerCancel,
    /// Something that is use but not a press: a stick, the pointer moving with nothing held.
    Activity,
}

/// What the owner of the screen has to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Turn the screen on.
    Wake,
    /// Turn the screen off.
    Blank,
    /// Unlocked: the fade has started; ask for the session when it is `fade_done`.
    Unlock,
}

/// The fade to black. `fade_ms = 0` is no fade: done at once.
#[derive(Debug)]
pub struct Fade {
    started: Option<Instant>,
    duration: Duration,
}

impl Fade {
    pub fn new(ms: u32) -> Self {
        Self { started: None, duration: Duration::from_millis(u64::from(ms)) }
    }

    pub fn start(&mut self, now: Instant) {
        self.started.get_or_insert(now);
    }

    pub fn cancel(&mut self) {
        self.started = None;
    }

    pub fn running(&self) -> bool {
        self.started.is_some()
    }

    /// 0.0 not started or just started, 1.0 black.
    pub fn amount(&self, now: Instant) -> f32 {
        match self.started {
            None => 0.0,
            Some(_) if self.duration.is_zero() => 1.0,
            Some(t) => (now.saturating_duration_since(t).as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0),
        }
    }

    pub fn done(&self, now: Instant) -> bool {
        self.running() && self.amount(now) >= 1.0
    }
}

pub struct LockUi {
    counter: PressCounter,
    swipe: Swipe,
    /// `swipe_distance`, and the screen it was measured on.
    swipe_percent: u32,
    size: (u32, u32),
    awake: bool,
    last_input: Instant,
    screen_off_after: Option<Duration>,
    pub fade: Fade,
}

impl LockUi {
    /// `w` x `h`: the screen, for how far a swipe has to go.
    pub fn new(cfg: &Config, w: u32, h: u32, now: Instant) -> Self {
        Self {
            counter: PressCounter::new(cfg.unlock_presses, Duration::from_secs_f32(cfg.unlock_window)),
            swipe: Swipe::for_screen(w, h, cfg.swipe_distance),
            swipe_percent: cfg.swipe_distance,
            size: (w, h),
            awake: true,
            last_input: now,
            screen_off_after: (cfg.lock_screen_off > 0).then(|| Duration::from_secs(u64::from(cfg.lock_screen_off))),
            fade: Fade::new(cfg.fade_ms),
        }
    }

    pub fn awake(&self) -> bool {
        self.awake
    }

    /// The screen changed size (or it is known only now, as under Wayland): a swipe is measured
    /// against the new one. A drag in progress is dropped.
    pub fn set_size(&mut self, w: u32, h: u32) {
        if (w, h) != self.size && w > 0 && h > 0 {
            self.size = (w, h);
            self.swipe = Swipe::for_screen(w, h, self.swipe_percent);
        }
    }

    /// The drag in progress, for the circle and the padlock.
    pub fn swipe(&self) -> Option<SwipeView> {
        if self.awake && !self.fade.running() { self.swipe.view() } else { None }
    }

    /// (presses so far, presses needed) for the dots.
    pub fn progress(&self, now: Instant) -> (u32, u32) {
        (self.counter.progress(now), self.counter.needed())
    }

    fn wake(&mut self, now: Instant) -> Effect {
        self.awake = true;
        self.last_input = now;
        self.counter.reset();
        self.swipe.cancel();
        Effect::Wake
    }

    pub fn input(&mut self, ev: Input, now: Instant) -> Option<Effect> {
        if self.fade.running() {
            return None; // already unlocking
        }
        if !self.awake {
            // The first input only turns the screen on: it is not one of the presses.
            return Some(self.wake(now));
        }
        self.last_input = now;
        let unlocked = match ev {
            Input::Press(id) => self.counter.press(id, now),
            Input::PointerDown(x, y) => {
                self.swipe.down(x, y);
                false
            }
            Input::PointerMove(x, y) => {
                self.swipe.motion(x, y);
                false
            }
            Input::PointerUp => self.swipe.up(),
            Input::PointerCancel => {
                self.swipe.cancel();
                false
            }
            Input::Activity => false,
        };
        if unlocked {
            self.fade.start(now);
            return Some(Effect::Unlock);
        }
        None
    }

    /// Call every frame: turns the screen off after `lock_screen_off` seconds without input.
    pub fn tick(&mut self, now: Instant) -> Option<Effect> {
        let after = self.screen_off_after?;
        if self.awake && !self.fade.running() && now.saturating_duration_since(self.last_input) >= after {
            self.awake = false;
            self.swipe.cancel();
            return Some(Effect::Blank);
        }
        None
    }

    /// The machine woke up from a suspend: the screen is on again (nxd-backlight lights it), so
    /// it counts as awake, with a fresh run of presses and a fresh timer.
    pub fn resumed(&mut self, now: Instant) -> Effect {
        self.fade.cancel();
        self.wake(now)
    }

    /// A half run of presses or a drag in progress is dropped (a suspend is starting: whatever was
    /// pressed before it is not part of what is pressed after the resume).
    pub fn drop_input(&mut self, now: Instant) {
        self.counter.reset();
        self.swipe.cancel();
        self.last_input = now;
    }

    /// The daemon did not let it in: back to the lock screen as it was.
    pub fn refused(&mut self, now: Instant) {
        self.fade.cancel();
        self.counter.reset();
        self.swipe.cancel();
        self.last_input = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        let mut c = Config::default();
        c.unlock_presses = 3;
        c.unlock_window = 2.0;
        c.lock_screen_off = 10;
        c.fade_ms = 250;
        c.swipe_distance = 25;
        c
    }

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn three_presses_of_the_same_button_unlock_and_start_the_fade() {
        let t0 = Instant::now();
        let mut ui = LockUi::new(&cfg(), 1280, 720, t0);
        assert_eq!(ui.input(Input::Press(5), at(t0, 100)), None);
        assert_eq!(ui.progress(at(t0, 150)), (1, 3));
        assert_eq!(ui.input(Input::Press(5), at(t0, 300)), None);
        assert_eq!(ui.input(Input::Press(5), at(t0, 500)), Some(Effect::Unlock));
        assert!(ui.fade.running());
        assert!(!ui.fade.done(at(t0, 600)));
        assert!(ui.fade.done(at(t0, 800))); // 250 ms later
    }

    #[test]
    fn different_buttons_do_not_add_up() {
        let t0 = Instant::now();
        let mut ui = LockUi::new(&cfg(), 1280, 720, t0);
        for (i, b) in [1u32, 2, 3, 1, 2, 3].iter().enumerate() {
            assert_eq!(ui.input(Input::Press(*b), at(t0, 100 * i as u64)), None);
        }
        assert!(!ui.fade.running());
    }

    #[test]
    fn a_swipe_unlocks_when_let_go_past_the_threshold_but_a_tap_does_not() {
        let t0 = Instant::now();
        let mut ui = LockUi::new(&cfg(), 1280, 720, t0); // 25 % of 1280 = 320 px
        assert_eq!(ui.input(Input::PointerDown(100, 600), at(t0, 10)), None);
        assert_eq!(ui.input(Input::PointerMove(104, 598), at(t0, 20)), None);
        assert_eq!(ui.input(Input::PointerUp, at(t0, 30)), None); // a tap
        assert_eq!(ui.swipe(), None);
        assert_eq!(ui.input(Input::PointerDown(100, 600), at(t0, 500)), None);
        assert_eq!(ui.input(Input::PointerMove(500, 600), at(t0, 600)), None, "past it, but still held");
        assert!(ui.swipe().unwrap().armed);
        assert_eq!(ui.input(Input::PointerUp, at(t0, 700)), Some(Effect::Unlock));
    }

    #[test]
    fn a_swipe_taken_back_before_letting_go_does_not_unlock() {
        let t0 = Instant::now();
        let mut ui = LockUi::new(&cfg(), 1280, 720, t0);
        ui.input(Input::PointerDown(100, 100), at(t0, 0));
        ui.input(Input::PointerMove(600, 100), at(t0, 100));
        assert!(ui.swipe().unwrap().armed);
        ui.input(Input::PointerMove(200, 100), at(t0, 200));
        assert!(!ui.swipe().unwrap().armed);
        assert_eq!(ui.input(Input::PointerUp, at(t0, 300)), None);
        assert!(!ui.fade.running());
    }

    #[test]
    fn the_first_input_after_the_screen_went_off_only_wakes_it() {
        let t0 = Instant::now();
        let mut ui = LockUi::new(&cfg(), 1280, 720, t0);
        assert_eq!(ui.tick(at(t0, 9_999)), None);
        assert_eq!(ui.tick(at(t0, 10_000)), Some(Effect::Blank));
        assert!(!ui.awake());
        assert_eq!(ui.tick(at(t0, 11_000)), None, "off once");
        // a press while dark: wakes, and does not count
        assert_eq!(ui.input(Input::Press(5), at(t0, 12_000)), Some(Effect::Wake));
        assert!(ui.awake());
        assert_eq!(ui.progress(at(t0, 12_100)), (0, 3));
        // now it takes three more
        assert_eq!(ui.input(Input::Press(5), at(t0, 12_200)), None);
        assert_eq!(ui.input(Input::Press(5), at(t0, 12_300)), None);
        assert_eq!(ui.input(Input::Press(5), at(t0, 12_400)), Some(Effect::Unlock));
    }

    #[test]
    fn a_swipe_that_starts_dark_does_not_unlock() {
        let t0 = Instant::now();
        let mut ui = LockUi::new(&cfg(), 1280, 720, t0);
        ui.tick(at(t0, 10_000));
        assert_eq!(ui.input(Input::PointerDown(0, 0), at(t0, 11_000)), Some(Effect::Wake));
        assert_eq!(ui.input(Input::PointerMove(0, 700), at(t0, 11_100)), None, "the press that woke it is not part of the drag");
        assert_eq!(ui.input(Input::PointerUp, at(t0, 11_200)), None);
    }

    #[test]
    fn any_input_postpones_the_screen_off() {
        let t0 = Instant::now();
        let mut ui = LockUi::new(&cfg(), 1280, 720, t0);
        ui.input(Input::Activity, at(t0, 8_000)); // a stick, a mouse moving
        assert_eq!(ui.tick(at(t0, 17_000)), None);
        assert_eq!(ui.tick(at(t0, 18_000)), Some(Effect::Blank));
    }

    #[test]
    fn zero_means_the_screen_stays_on() {
        let t0 = Instant::now();
        let mut c = cfg();
        c.lock_screen_off = 0;
        let mut ui = LockUi::new(&c, 1280, 720, t0);
        assert_eq!(ui.tick(at(t0, 3_600_000)), None);
        assert!(ui.awake());
    }

    #[test]
    fn a_resume_lights_it_and_starts_again() {
        let t0 = Instant::now();
        let mut ui = LockUi::new(&cfg(), 1280, 720, t0);
        ui.input(Input::Press(5), at(t0, 100));
        ui.tick(at(t0, 20_000)); // dark
        assert_eq!(ui.resumed(at(t0, 30_000)), Effect::Wake);
        assert!(ui.awake());
        assert_eq!(ui.progress(at(t0, 30_000)), (0, 3));
        assert_eq!(ui.tick(at(t0, 39_000)), None, "a fresh timer from the resume");
        assert_eq!(ui.tick(at(t0, 40_000)), Some(Effect::Blank));
    }

    #[test]
    fn nothing_is_taken_once_it_is_unlocking_and_a_refusal_goes_back() {
        let t0 = Instant::now();
        let mut ui = LockUi::new(&cfg(), 1280, 720, t0);
        for i in 0..3u64 {
            ui.input(Input::Press(1), at(t0, i * 100));
        }
        assert!(ui.fade.running());
        assert_eq!(ui.input(Input::Press(1), at(t0, 400)), None);
        assert_eq!(ui.tick(at(t0, 60_000)), None, "no screen off in the middle of it");
        ui.refused(at(t0, 500));
        assert!(!ui.fade.running());
        assert_eq!(ui.progress(at(t0, 500)), (0, 3));
        assert_eq!(ui.input(Input::Press(1), at(t0, 600)), None, "starts from one again");
    }

    #[test]
    fn the_consoles_power_keys_are_not_presses() {
        // KEY_SLEEP is what the Switch's button sends; X11 keycodes are evdev + 8
        assert!(is_power_key(142) && is_power_key(116) && is_power_key(143) && is_power_key(205));
        assert!(is_power_keycode(150) && is_power_keycode(124));
        assert!(!is_power_key(28), "Enter");
        assert!(!is_power_keycode(36), "Enter, in X's numbering");
        assert!(!is_power_keycode(3), "below the evdev offset: no underflow");
    }

    #[test]
    fn dropping_the_input_forgets_a_half_run_of_presses() {
        let t0 = Instant::now();
        let mut ui = LockUi::new(&cfg(), 1280, 720, t0);
        ui.input(Input::Press(5), at(t0, 100));
        ui.input(Input::Press(5), at(t0, 200));
        ui.drop_input(at(t0, 300));
        assert_eq!(ui.progress(at(t0, 300)), (0, 3));
        assert_eq!(ui.input(Input::Press(5), at(t0, 400)), None, "starts again from one");
        assert_eq!(ui.input(Input::Press(5), at(t0, 500)), None);
        assert_eq!(ui.input(Input::Press(5), at(t0, 600)), Some(Effect::Unlock));
    }

    #[test]
    fn fade_without_duration_is_done_the_moment_it_starts() {
        let t0 = Instant::now();
        let mut f = Fade::new(0);
        assert!(!f.done(t0));
        f.start(t0);
        assert!(f.done(t0));
        assert_eq!(f.amount(t0), 1.0);
        let mut g = Fade::new(200);
        assert_eq!(g.amount(t0), 0.0);
        g.start(t0);
        assert!((g.amount(at(t0, 100)) - 0.5).abs() < 0.01);
        g.start(at(t0, 150)); // starting again does not restart it
        assert!(g.done(at(t0, 200)));
    }
}
