//! When the console has been idle long enough to lock or to turn the screen off, with no X11,
//! evdev or D-Bus in it.
//!
//! While a game runs, retrobox-core holds a logind `idle` inhibitor ("Playing <game>"), and
//! nothing is held in the menus. So "an idle inhibitor of ours is held" is exactly "leave the
//! screen alone": this covers games, and anything else that asks, through logind or through
//! org.freedesktop.ScreenSaver (a video in Kodi, mpv, a browser).

use std::time::{Duration, Instant};

/// One entry of logind's `ListInhibitors`: (what, who, why, mode, uid, pid).
pub type Inhibitor = (String, String, String, String, u32, u32);

/// Does anyone of this user hold a blocking `idle` inhibitor? Other users' (and root's services')
/// are not about this console's session; our own process never holds one.
pub fn idle_inhibited(list: &[Inhibitor], uid: u32, own_pid: u32) -> bool {
    list.iter().any(|(what, _, _, mode, u, pid)| {
        mode == "block" && *u == uid && *pid != own_pid && what.split(':').any(|w| w == "idle")
    })
}

/// What was seen at one look.
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    /// Time since the last input, from the X server and every input device (the shorter).
    pub idle: Duration,
    /// An `idle` inhibitor is held (logind's, or org.freedesktop.ScreenSaver's).
    pub inhibited: bool,
    /// Our session is the one on screen and it is not locked.
    pub on_screen: bool,
}

pub struct IdleWatch {
    timeout: Duration,
    /// Idleness counts from here at the earliest: the session coming back on screen (the pads were
    /// held by the lock screen and X saw nothing, so the old idle time means nothing) or the
    /// inhibitor being let go (a game was quit: the console is not idle from before it).
    floor: Instant,
    was_on_screen: bool,
    was_inhibited: bool,
}

impl IdleWatch {
    /// `timeout` zero: never locks.
    pub fn new(timeout: Duration, now: Instant) -> Self {
        Self { timeout, floor: now, was_on_screen: true, was_inhibited: false }
    }

    /// True: lock now.
    pub fn tick(&mut self, s: Sample, now: Instant) -> bool {
        if self.timeout.is_zero() {
            return false;
        }
        if s.on_screen && !self.was_on_screen {
            self.floor = now;
        }
        if !s.inhibited && self.was_inhibited {
            self.floor = now;
        }
        self.was_on_screen = s.on_screen;
        self.was_inhibited = s.inhibited;
        if !s.on_screen || s.inhibited {
            return false;
        }
        let idle = s.idle.min(now.saturating_duration_since(self.floor));
        if idle >= self.timeout {
            // Count again from here: if the lock does not take (the greeter is slow), try again
            // after another timeout rather than every second.
            self.floor = now;
            return true;
        }
        false
    }
}

/// What to do with the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Off,
    On,
}

/// The screen off after `timeout` without input, and on again at the first input. The same rules
/// as the idle lock for when it counts; and the lock screen, when it comes up, owns the screen:
/// it is lit for it, and it turns it off by itself (`lock_screen_off`).
pub struct ScreenOffWatch {
    timeout: Duration,
    floor: Instant,
    dark: bool,
    /// The idle time at the last look: smaller now means there was input.
    prev_idle: Duration,
    was_on_screen: bool,
    was_inhibited: bool,
}

impl ScreenOffWatch {
    /// `timeout` zero: never.
    pub fn new(timeout: Duration, now: Instant) -> Self {
        Self { timeout, floor: now, dark: false, prev_idle: Duration::ZERO, was_on_screen: true, was_inhibited: false }
    }

    pub fn dark(&self) -> bool {
        self.dark
    }

    pub fn tick(&mut self, s: Sample, now: Instant) -> Option<Screen> {
        let input = s.idle < self.prev_idle;
        self.prev_idle = s.idle;
        if (s.on_screen && !self.was_on_screen) || (!s.inhibited && self.was_inhibited) {
            self.floor = now;
        }
        self.was_on_screen = s.on_screen;
        self.was_inhibited = s.inhibited;
        if self.dark {
            if input || !s.on_screen || s.inhibited {
                self.dark = false;
                self.floor = now;
                return Some(Screen::On);
            }
            return None;
        }
        if self.timeout.is_zero() || !s.on_screen || s.inhibited {
            return None;
        }
        if s.idle.min(now.saturating_duration_since(self.floor)) >= self.timeout {
            self.dark = true;
            return Some(Screen::Off);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(idle_s: u64, inhibited: bool, on_screen: bool) -> Sample {
        Sample { idle: Duration::from_secs(idle_s), inhibited, on_screen }
    }
    fn at(t0: Instant, secs: u64) -> Instant {
        t0 + Duration::from_secs(secs)
    }
    fn inh(what: &str, mode: &str, uid: u32, pid: u32) -> Inhibitor {
        (what.into(), "Retrobox".into(), "Playing".into(), mode.into(), uid, pid)
    }

    #[test]
    fn locks_after_the_timeout_without_input() {
        let t0 = Instant::now();
        let mut w = IdleWatch::new(Duration::from_secs(300), t0);
        // the process has been up for ages and X says 299 s: not yet
        assert!(!w.tick(s(299, false, true), at(t0, 1000)));
        assert!(w.tick(s(300, false, true), at(t0, 1001)));
    }

    #[test]
    fn input_resets_it() {
        let t0 = Instant::now();
        let mut w = IdleWatch::new(Duration::from_secs(60), t0);
        assert!(!w.tick(s(50, false, true), at(t0, 500)));
        assert!(!w.tick(s(1, false, true), at(t0, 501))); // someone pressed something
        assert!(!w.tick(s(30, false, true), at(t0, 530)));
    }

    #[test]
    fn never_while_a_game_holds_an_idle_inhibitor() {
        let t0 = Instant::now();
        let mut w = IdleWatch::new(Duration::from_secs(60), t0);
        assert!(!w.tick(s(10_000, true, true), at(t0, 1000)));
        assert!(!w.tick(s(10_001, true, true), at(t0, 1001)));
    }

    #[test]
    fn quitting_a_game_does_not_lock_at_once_but_a_timeout_later() {
        let t0 = Instant::now();
        let mut w = IdleWatch::new(Duration::from_secs(60), t0);
        assert!(!w.tick(s(10_000, true, true), at(t0, 1000)));
        // the game ends (the pad still counted as input just before, but suppose it was an hour)
        assert!(!w.tick(s(10_002, false, true), at(t0, 1002)), "the idle time from before does not count");
        assert!(!w.tick(s(10_050, false, true), at(t0, 1050)));
        assert!(w.tick(s(10_062, false, true), at(t0, 1062)));
    }

    #[test]
    fn coming_back_from_the_lock_screen_starts_from_zero() {
        let t0 = Instant::now();
        let mut w = IdleWatch::new(Duration::from_secs(60), t0);
        assert!(w.tick(s(60, false, true), at(t0, 100))); // locks
        assert!(!w.tick(s(500, false, false), at(t0, 200))); // locked: nothing
        // unlocked: X's counter still says 500 s because the lock screen took the input
        assert!(!w.tick(s(530, false, true), at(t0, 230)));
        assert!(!w.tick(s(550, false, true), at(t0, 250)));
        assert!(w.tick(s(590, false, true), at(t0, 290))); // 60 s after it came back
    }

    #[test]
    fn a_lock_that_did_not_take_is_tried_again_a_timeout_later() {
        let t0 = Instant::now();
        let mut w = IdleWatch::new(Duration::from_secs(60), t0);
        assert!(w.tick(s(60, false, true), at(t0, 100)));
        assert!(!w.tick(s(61, false, true), at(t0, 101)), "not every second");
        assert!(!w.tick(s(100, false, true), at(t0, 140)));
        assert!(w.tick(s(120, false, true), at(t0, 160)));
    }

    #[test]
    fn zero_never_locks() {
        let t0 = Instant::now();
        let mut w = IdleWatch::new(Duration::ZERO, t0);
        assert!(!w.tick(s(1_000_000, false, true), at(t0, 1_000_000)));
    }

    #[test]
    fn the_screen_goes_off_after_the_timeout_and_on_at_the_first_input() {
        let t0 = Instant::now();
        let mut w = ScreenOffWatch::new(Duration::from_secs(300), t0);
        assert_eq!(w.tick(s(299, false, true), at(t0, 1000)), None);
        assert_eq!(w.tick(s(300, false, true), at(t0, 1001)), Some(Screen::Off));
        assert!(w.dark());
        assert_eq!(w.tick(s(301, false, true), at(t0, 1002)), None, "off once");
        assert_eq!(w.tick(s(302, false, true), at(t0, 1003)), None);
        assert_eq!(w.tick(s(0, false, true), at(t0, 1004)), Some(Screen::On), "input");
        assert_eq!(w.tick(s(299, false, true), at(t0, 1303)), None);
        assert_eq!(w.tick(s(300, false, true), at(t0, 1304)), Some(Screen::Off));
    }

    #[test]
    fn the_screen_stays_on_in_a_game_and_for_the_lock_screen() {
        let t0 = Instant::now();
        let mut w = ScreenOffWatch::new(Duration::from_secs(60), t0);
        assert_eq!(w.tick(s(10_000, true, true), at(t0, 1000)), None, "a game");
        assert_eq!(w.tick(s(10_001, false, true), at(t0, 1001)), None, "the game ends: from now");
        assert_eq!(w.tick(s(10_061, false, true), at(t0, 1061)), Some(Screen::Off));
        // the lock screen comes up (a suspend): it gets the screen lit, and it is its own from then
        assert_eq!(w.tick(s(10_062, false, false), at(t0, 1062)), Some(Screen::On));
        assert_eq!(w.tick(s(20_000, false, false), at(t0, 9000)), None);
        // unlocked: from zero again
        assert_eq!(w.tick(s(20_010, false, true), at(t0, 9010)), None);
        assert_eq!(w.tick(s(20_071, false, true), at(t0, 9071)), Some(Screen::Off));
        // a video starts while it is dark (SimulateUserActivity-less players): lit again
        assert_eq!(w.tick(s(20_072, true, true), at(t0, 9072)), Some(Screen::On));
    }

    #[test]
    fn zero_never_turns_it_off() {
        let t0 = Instant::now();
        let mut w = ScreenOffWatch::new(Duration::ZERO, t0);
        assert_eq!(w.tick(s(1_000_000, false, true), at(t0, 1_000_000)), None);
    }

    #[test]
    fn only_our_users_blocking_idle_inhibitors_count() {
        let me = (1000, 4242);
        let list = |v: Vec<Inhibitor>| idle_inhibited(&v, me.0, me.1);
        assert!(list(vec![inh("idle:sleep", "block", 1000, 777)])); // core, playing
        assert!(list(vec![inh("sleep:idle", "block", 1000, 777)]));
        assert!(list(vec![inh("idle", "block", 1000, 777)]));
        assert!(!list(vec![inh("sleep", "block", 1000, 777)]), "sleep only is not idle");
        assert!(!list(vec![inh("idle", "delay", 1000, 777)]), "delay is not blocking");
        assert!(!list(vec![inh("idle", "block", 0, 777)]), "another user's");
        assert!(!list(vec![inh("idle", "block", 1000, 4242)]), "our own process");
        assert!(!list(vec![inh("handle-power-key:sleep", "block", 1000, 777)]));
        assert!(!list(vec![]));
        assert!(list(vec![inh("sleep", "delay", 1000, 1), inh("idle:sleep", "block", 1000, 2)]));
    }
}
