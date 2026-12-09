//! When to put the lock screen up and when to let the system sleep, with no D-Bus and no
//! processes in it (so it can be tested).
//!
//! The dance, per suspend:
//!   1. logind announces `PrepareForSleep(true)` but waits for our delay inhibitor to be released
//!      (at most `InhibitDelayMaxSec`).
//!   2. Unless one is already up, we start the lock screen in this session
//!      (`retrobox-greeter --session`) and wait until it says it is on screen. It is the same
//!      process the session runs in, so this takes a fraction of a second, not the seconds of a new
//!      X server on another VT.
//!   3. We release the inhibitor. The lock screen covers the second or two the kernel still takes
//!      to suspend, and it is what the resume shows.
//!   4. On `PrepareForSleep(false)` we take a new inhibitor for the next time.
//!
//! Before 2 (the lock screen is the slow part) the backend is told the suspend is coming, to turn
//! the screen and the sound off and hold the pads at once; after 4 it is told to put them back.

use std::time::Duration;

pub trait Backend {
    /// Holding it delays the suspend; dropping it lets the suspend go on.
    type Inhibitor;
    fn inhibit(&mut self) -> Result<Self::Inhibitor, String>;
    /// Is a lock screen up?
    fn locked(&mut self) -> bool;
    /// Starts the lock screen and waits for it to be on screen, at most `wait`. `Ok(false)`: it
    /// was started but did not say it was up in time.
    fn lock(&mut self, wait: Duration) -> Result<bool, String>;
    /// A suspend was announced, and the lock screen is not up yet: what has to happen at once, so
    /// that the seconds it takes are not seen or heard (the screen off, the sound off, the pads
    /// held). Must be quick: the suspend is waiting for the lock screen behind it.
    fn going_to_sleep(&mut self) {}
    /// The system is awake again, or the suspend never came: put back what `going_to_sleep` did.
    fn awake(&mut self) {}
}

pub struct Locker<B: Backend> {
    backend: B,
    /// Lock before a suspend.
    on_suspend: bool,
    inhibitor: Option<B::Inhibitor>,
    /// How long to wait for the lock screen before letting the suspend go anyway.
    patience: Duration,
}

impl<B: Backend> Locker<B> {
    pub fn new(backend: B, on_suspend: bool, patience: Duration) -> Self {
        Self { backend, on_suspend, inhibitor: None, patience }
    }

    /// Takes the first inhibitor (when locking on suspend is enabled).
    pub fn start(&mut self) {
        self.arm();
    }

    fn arm(&mut self) {
        if self.on_suspend && self.inhibitor.is_none() {
            match self.backend.inhibit() {
                Ok(i) => self.inhibitor = Some(i),
                Err(e) => eprintln!("retrobox-power-manager: cannot take the sleep inhibitor: {e}"),
            }
        }
    }

    /// `PrepareForSleep(going_to_sleep)`.
    pub fn prepare_for_sleep(&mut self, going_to_sleep: bool) {
        if !going_to_sleep {
            if self.on_suspend {
                self.backend.awake();
            }
            self.arm();
            return;
        }
        if self.on_suspend {
            // First of all, before the lock screen (which takes its time): dark, silent and deaf.
            self.backend.going_to_sleep();
            match self.lock_now() {
                Ok(true) => eprintln!("retrobox-power-manager: suspending: the lock screen is up"),
                Ok(false) => {}
                Err(e) => eprintln!("retrobox-power-manager: suspending without the lock screen: {e}"),
            }
        }
        // Whatever happened above, never hold the suspend back.
        self.inhibitor = None;
    }

    /// Puts the lock screen up now. `Ok(false)` when one already was.
    pub fn lock_now(&mut self) -> Result<bool, String> {
        if self.backend.locked() {
            return Ok(false);
        }
        if !self.backend.lock(self.patience)? {
            eprintln!("retrobox-power-manager: the lock screen did not say it was up in {:?}", self.patience);
        }
        Ok(true)
    }

    /// Locks before suspends (enabled, and logind is there to tell it).
    pub fn holds_suspend(&self) -> bool {
        self.on_suspend
    }

    #[cfg(test)]
    pub fn holds_inhibitor(&self) -> bool {
        self.inhibitor.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};

    #[derive(Default)]
    struct Log {
        events: Vec<&'static str>,
        locked: bool,
        fail_lock: bool,
        slow: bool,
        live_inhibitors: i32,
    }

    struct Fake(Rc<RefCell<Log>>);
    struct Guard(Rc<RefCell<Log>>);
    impl Drop for Guard {
        fn drop(&mut self) {
            let mut l = self.0.borrow_mut();
            l.live_inhibitors -= 1;
            l.events.push("release");
        }
    }
    impl Backend for Fake {
        type Inhibitor = Guard;
        fn inhibit(&mut self) -> Result<Guard, String> {
            let mut l = self.0.borrow_mut();
            l.live_inhibitors += 1;
            l.events.push("inhibit");
            Ok(Guard(self.0.clone()))
        }
        fn locked(&mut self) -> bool {
            self.0.borrow().locked
        }
        fn going_to_sleep(&mut self) {
            self.0.borrow_mut().events.push("going");
        }
        fn awake(&mut self) {
            self.0.borrow_mut().events.push("awake");
        }
        fn lock(&mut self, _: Duration) -> Result<bool, String> {
            let mut l = self.0.borrow_mut();
            l.events.push("lock");
            if l.fail_lock {
                return Err("no retrobox-greeter".into());
            }
            l.locked = true;
            Ok(!l.slow)
        }
    }

    fn locker(log: &Rc<RefCell<Log>>, on_suspend: bool) -> Locker<Fake> {
        Locker::new(Fake(log.clone()), on_suspend, Duration::from_millis(50))
    }

    #[test]
    fn locks_then_releases_and_rearms_after_the_resume() {
        let log = Rc::new(RefCell::new(Log::default()));
        let mut l = locker(&log, true);
        l.start();
        l.prepare_for_sleep(true);
        assert_eq!(log.borrow().events, ["inhibit", "going", "lock", "release"], "dark and silent before the lock screen");
        assert_eq!(log.borrow().live_inhibitors, 0);
        l.prepare_for_sleep(false);
        assert!(l.holds_inhibitor());
        assert_eq!(log.borrow().events.last(), Some(&"inhibit"));
        assert!(log.borrow().events.contains(&"awake"), "and back at the resume");
    }

    #[test]
    fn already_locked_just_lets_the_suspend_go() {
        let log = Rc::new(RefCell::new(Log { locked: true, ..Log::default() }));
        let mut l = locker(&log, true);
        l.start();
        l.prepare_for_sleep(true);
        assert_eq!(log.borrow().events, ["inhibit", "going", "release"], "already locked: still dark and silent at once");
    }

    #[test]
    fn a_failing_or_slow_lock_never_holds_the_suspend_back() {
        for (fail, slow) in [(true, false), (false, true)] {
            let log = Rc::new(RefCell::new(Log { fail_lock: fail, slow, ..Log::default() }));
            let mut l = locker(&log, true);
            l.start();
            l.prepare_for_sleep(true);
            assert_eq!(log.borrow().live_inhibitors, 0);
            assert!(!l.holds_inhibitor());
        }
    }

    #[test]
    fn lock_on_suspend_off_takes_no_inhibitor_and_does_not_lock() {
        let log = Rc::new(RefCell::new(Log::default()));
        let mut l = locker(&log, false);
        l.start();
        l.prepare_for_sleep(true);
        l.prepare_for_sleep(false);
        assert!(log.borrow().events.is_empty());
        // but locking by hand (idle, loginctl) still works
        assert_eq!(l.lock_now(), Ok(true));
    }

    #[test]
    fn lock_now_once() {
        let log = Rc::new(RefCell::new(Log::default()));
        let mut l = locker(&log, true);
        assert_eq!(l.lock_now(), Ok(true));
        assert_eq!(l.lock_now(), Ok(false));
        assert_eq!(log.borrow().events, ["lock"]);
    }
}
