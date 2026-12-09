//! The greeter's screen, whatever draws it (the X11 window, the Wayland layer surfaces): one place
//! for what the login and the lock screen do, so that both front ends, and both screens, follow
//! the same rules. It reads the gamepads (grabbed) and the status (clock, battery, network) by
//! itself; a front end hands it the keyboard, the pointer and the touchscreen, turns the screen
//! off and on as `step` says, draws `view`, and asks for the session when `step` says `done`.

use crate::{
    clock::{suspended_total, Clock},
    lock::{Effect, Input, LockUi},
    pads::Pads,
    render::{Info, View},
    status::Status,
    Config,
};
use std::time::{Duration, Instant};

/// After a refused try, presses only count as activity for this long: what was still being pressed
/// while the daemon answered is not a new try.
const RETRY_PAUSE: Duration = Duration::from_millis(700);

/// A suspend that logind says is under way, with no resume after this long (of CLOCK_MONOTONIC,
/// which stops while the machine sleeps, so only time awake counts), is taken for lost: the screen
/// is lit and the inputs count again. The longest a lost `PrepareForSleep(false)` can keep the
/// console dark and deaf.
const SLEEP_PATIENCE: Duration = Duration::from_secs(30);

/// What a front end has to do after a `step`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Step {
    /// Turn the screen on.
    pub wake: bool,
    /// Turn the screen off.
    pub blank: bool,
    /// A gamepad was used: X's own screen saver has to be told (gamepads are no input to it).
    pub pads_used: bool,
    /// The run of presses or the swipe is done and the fade is over: go on (log in, unlock).
    pub done: bool,
}

pub struct Driver {
    ui: LockUi,
    pads: Pads,
    clock: Clock,
    info: Info,
    last_status: Instant,
    /// The clocks' gap at the last look: a jump of it is a resume.
    slept: Duration,
    quiet_until: Option<Instant>,
    /// Since when a suspend is under way (see `set_sleeping`).
    sleeping_since: Option<Instant>,
    /// The patience ran out: this suspend is not waited for any more.
    gave_up: bool,
    locked: bool,
    error: Option<String>,
    start: Instant,
}

impl Driver {
    /// `locked`: the lock screen (a padlock and "Locked", no hint) rather than the login screen.
    /// `w` x `h`: the screen, if known yet (`set_size` later otherwise).
    pub fn new(cfg: &Config, locked: bool, error: Option<String>, (w, h): (u32, u32), now: Instant) -> Self {
        let mut driver = Self {
            ui: LockUi::new(cfg, w, h, now),
            // Grabbed at the login screen too: nothing else reads them yet.
            pads: Pads::new(true),
            clock: Clock::new(&cfg.clock_format, &cfg.date_format, &cfg.locale()),
            info: Info::default(),
            last_status: now,
            slept: suspended_total(),
            quiet_until: None,
            sleeping_since: None,
            gave_up: false,
            locked,
            error,
            start: now,
        };
        driver.refresh_status(now);
        driver
    }

    pub fn set_size(&mut self, w: u32, h: u32) {
        self.ui.set_size(w, h);
    }

    /// The screen is on: there is something to draw.
    pub fn awake(&self) -> bool {
        self.ui.awake()
    }

    /// A suspend is under way (logind's `PreparingForSleep`), as far as the front end last heard:
    /// the console is going dark (nx-debian's power button and retrobox-power-manager turn the
    /// screen off and the sound off at once, so that the seconds this lock screen takes to come up
    /// are not seen), and until it is asleep and awake again nothing pressed counts: a press on a
    /// dark screen is not a try to unlock, nor a way to light it. Call it every loop, whatever the
    /// answer is. Returns true when the front end has to light the screen: the suspend is over
    /// (the resume, or one that never came) or has been waited for long enough.
    pub fn set_sleeping(&mut self, sleeping: bool, now: Instant) -> bool {
        match (sleeping, self.sleeping_since) {
            (true, None) if !self.gave_up => {
                self.sleeping_since = Some(now);
                if !self.ui.fade.running() {
                    self.ui.drop_input(now);
                }
                false
            }
            (true, Some(since)) if now.saturating_duration_since(since) >= SLEEP_PATIENCE => {
                self.sleeping_since = None;
                self.gave_up = true;
                self.back(now)
            }
            (false, Some(_)) => {
                self.sleeping_since = None;
                self.back(now)
            }
            (false, None) => {
                self.gave_up = false;
                false
            }
            _ => false,
        }
    }

    /// Is it going to sleep (see `set_sleeping`)? The screen is not to be lit for anything, and
    /// the front end draws as usual: the first frame has to be there when the console wakes up.
    pub fn sleeping(&self) -> bool {
        self.sleeping_since.is_some()
    }

    /// The console is up again, or the suspend is given up on: a fresh run of presses, and what
    /// the pads said meanwhile is not part of it.
    fn back(&mut self, now: Instant) -> bool {
        self.ui.resumed(now);
        let _ = self.pads.poll();
        true
    }

    /// What came from the front end since the last step, with the gamepads, the clocks (a resume)
    /// and the timers (the screen off, the fade).
    pub fn step(&mut self, inputs: impl IntoIterator<Item = Input>, now: Instant) -> Step {
        let mut out = Step::default();
        let mut inputs: Vec<Input> = inputs.into_iter().collect();
        let polled = self.pads.poll();
        if self.sleeping() {
            // Going to sleep: the pads were read (their events are not left to pile up) and that is
            // all. The clocks are left alone, so that the resume is seen as one once it comes.
            return out;
        }
        out.pads_used = polled.active || !polled.presses.is_empty();
        // The pad's button codes are offset so they cannot be taken for a keyboard's.
        inputs.extend(polled.presses.iter().map(|&c| Input::Press(0x1_0000 + u32::from(c))));
        if polled.active && polled.presses.is_empty() {
            inputs.push(Input::Activity);
        }

        let was_awake = self.ui.awake();
        let quiet = self.quiet_until.is_some_and(|t| now < t);
        for inp in inputs {
            let inp = if quiet && matches!(inp, Input::Press(_)) { Input::Activity } else { inp };
            out.wake |= self.ui.input(inp, now) == Some(Effect::Wake);
        }
        // A jump of the clocks ahead of CLOCK_MONOTONIC is a resume. `slept` follows them down as
        // well as up, so a step of the real-time clock backwards does not hide the next resume.
        let gap = suspended_total();
        if gap > self.slept + Duration::from_secs(1) {
            self.ui.resumed(now);
            out.wake = true;
        }
        self.slept = gap;
        out.blank = self.ui.tick(now) == Some(Effect::Blank);
        out.done = self.ui.fade.done(now);

        // The status once a second, and at once when the screen comes back on (what it showed is
        // stale); not while it is off.
        if self.ui.awake() && (!was_awake || now.saturating_duration_since(self.last_status) >= Duration::from_secs(1)) {
            self.refresh_status(now);
        }
        out
    }

    /// The daemon did not let it in: back to the screen as it was, with the reason on it.
    pub fn refused(&mut self, msg: String, now: Instant) {
        self.error = Some(msg);
        self.quiet_until = Some(now + RETRY_PAUSE);
        self.ui.refused(now);
        // Whatever was pressed while the daemon was busy is not a new try.
        let _ = self.pads.poll();
        self.refresh_status(now);
    }

    fn refresh_status(&mut self, now: Instant) {
        let (time, date) = self.clock.now();
        self.info = Info { time, date, status: Status::read() };
        self.last_status = now;
    }

    /// The clock, the network and the battery, as last read.
    pub fn info(&self) -> &Info {
        &self.info
    }

    /// Seconds since it started, for what pulses on screen.
    pub fn seconds(&self, now: Instant) -> f32 {
        now.saturating_duration_since(self.start).as_secs_f32()
    }

    pub fn view(&self, now: Instant) -> View<'_> {
        View {
            locked: self.locked,
            error: self.error.as_deref(),
            progress: self.ui.progress(now),
            fade: self.ui.fade.amount(now),
            swipe: self.ui.swipe(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        let mut c = Config::default();
        c.unlock_presses = 3;
        c.fade_ms = 0;
        c.lock_screen_off = 0;
        c
    }

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn the_login_screen_has_the_lock_screens_rules() {
        let c = cfg();
        let t0 = Instant::now();
        let mut d = Driver::new(&c, false, None, (1280, 720), t0);
        assert!(!d.step([Input::Press(36)], at(t0, 100)).done, "one press is not enough");
        assert!(!d.step([Input::Press(36)], at(t0, 300)).done);
        assert!(d.step([Input::Press(36)], at(t0, 500)).done, "three of the same button");
        let mut d = Driver::new(&c, false, None, (1280, 720), t0);
        d.step([Input::PointerDown(100, 500), Input::PointerMove(600, 500)], at(t0, 100));
        assert!(d.step([Input::PointerUp], at(t0, 200)).done, "or a swipe, let go past the threshold");
        assert!(!d.view(at(t0, 200)).locked);
    }

    #[test]
    fn a_refusal_shows_why_and_ignores_the_presses_still_coming() {
        let c = cfg();
        let t0 = Instant::now();
        let mut d = Driver::new(&c, true, None, (1280, 720), t0);
        d.refused("Session not found".into(), at(t0, 0));
        assert_eq!(d.view(at(t0, 0)).error, Some("Session not found"));
        for ms in [100, 200, 300] {
            assert!(!d.step([Input::Press(36)], at(t0, ms)).done, "within the pause");
        }
        for ms in [800, 900] {
            d.step([Input::Press(36)], at(t0, ms));
        }
        assert!(d.step([Input::Press(36)], at(t0, 1000)).done, "after it, a new run counts");
    }

    #[test]
    fn nothing_pressed_while_the_console_goes_to_sleep_counts() {
        let c = cfg();
        let t0 = Instant::now();
        let mut d = Driver::new(&c, true, None, (1280, 720), t0);
        d.step([Input::Press(36)], at(t0, 50));
        assert!(!d.set_sleeping(true, at(t0, 100)), "nothing to light yet");
        assert!(d.sleeping());
        for ms in [200, 300, 400, 500] {
            let s = d.step([Input::Press(36)], at(t0, ms));
            assert!(!s.done && !s.wake && !s.blank, "dark and deaf");
        }
        // the resume: the screen has to be lit, and a fresh run of presses is needed
        assert!(d.set_sleeping(false, at(t0, 5_000)));
        assert!(!d.sleeping());
        for ms in [5_100, 5_200] {
            assert!(!d.step([Input::Press(36)], at(t0, ms)).done, "the four before it did not count");
        }
        assert!(d.step([Input::Press(36)], at(t0, 5_300)).done, "three after it unlock");
    }

    #[test]
    fn a_half_run_of_presses_before_the_suspend_is_forgotten() {
        let c = cfg();
        let t0 = Instant::now();
        let mut d = Driver::new(&c, true, None, (1280, 720), t0);
        d.step([Input::Press(36), Input::Press(36)], at(t0, 100));
        d.set_sleeping(true, at(t0, 150));
        assert!(d.set_sleeping(false, at(t0, 200)));
        assert!(!d.step([Input::Press(36)], at(t0, 1_000)).done, "the two before the suspend do not count");
    }

    #[test]
    fn a_suspend_that_never_comes_is_given_up_on() {
        let c = cfg();
        let t0 = Instant::now();
        let mut d = Driver::new(&c, true, None, (1280, 720), t0);
        assert!(!d.set_sleeping(true, at(t0, 0)));
        assert!(!d.set_sleeping(true, at(t0, 29_000)), "still waiting");
        assert!(d.sleeping());
        assert!(d.set_sleeping(true, at(t0, 30_000)), "light the screen: it is not coming");
        assert!(!d.sleeping());
        assert!(!d.set_sleeping(true, at(t0, 31_000)), "and it is not waited for again");
        assert!(!d.sleeping());
        assert!(!d.set_sleeping(false, at(t0, 40_000)), "logind finally says it is over: nothing new to do");
        assert!(!d.set_sleeping(true, at(t0, 50_000)), "a later suspend is waited for again");
        assert!(d.sleeping());
    }

    #[test]
    fn a_size_known_later_is_used_for_the_swipe() {
        let c = cfg();
        let t0 = Instant::now();
        let mut d = Driver::new(&c, true, None, (0, 0), t0); // Wayland: not configured yet
        d.set_size(1280, 720); // 25 % of 1280 = 320 px
        d.step([Input::PointerDown(0, 0), Input::PointerMove(200, 0)], at(t0, 100));
        assert!(!d.step([Input::PointerUp], at(t0, 200)).done, "200 px is short of 320");
    }
}
