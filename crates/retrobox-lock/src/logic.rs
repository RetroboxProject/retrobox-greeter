//! When to lock and when to let the system sleep, with no D-Bus in it (so it can be tested).
//!
//! The dance, per suspend:
//!   1. logind announces `PrepareForSleep(true)` but waits for our delay inhibitor to be released
//!      (at most `InhibitDelayMaxSec`, 5 s by default).
//!   2. If our session is the one on screen we ask LightDM to lock it. LightDM starts a greeter
//!      (hint `lock-screen`) on its own VT and switches to it.
//!   3. We wait until our session is no longer active, i.e. the greeter is up, and only then
//!      release the inhibitor. The system suspends with the greeter on screen.
//!   4. On `PrepareForSleep(false)` we take a new inhibitor for the next time.

use std::time::{Duration, Instant};

/// Why retrobox-lock cannot lock from where it was started.
pub const NOT_LIGHTDM: &str = "XDG_SESSION_PATH / XDG_SEAT_PATH are not set, so this is not a LightDM session: \
retrobox-lock has to run inside it (retrobox-openbox-session starts it through \
/etc/retrobox/session.d/70-retrobox-lock), not from ssh or a tty";

/// The D-Bus object that locks: LightDM's own for this session (it gives the greeter `select-user`, so
/// the right account is the one logged back in), else the seat's. LightDM puts both paths in the
/// environment of the sessions it starts, and nowhere else.
pub fn lock_target(session: Option<&str>, seat: Option<&str>) -> Result<(String, &'static str), String> {
    match (session.filter(|p| !p.is_empty()), seat.filter(|p| !p.is_empty())) {
        (Some(p), _) => Ok((p.into(), "org.freedesktop.DisplayManager.Session")),
        (_, Some(p)) => Ok((p.into(), "org.freedesktop.DisplayManager.Seat")),
        _ => Err(NOT_LIGHTDM.into()),
    }
}

pub trait Backend {
    /// Holding it delays the suspend; dropping it lets the suspend go on.
    type Inhibitor;
    fn inhibit(&mut self) -> Result<Self::Inhibitor, String>;
    /// Is our session the one being shown (not the greeter, not another VT)?
    fn session_active(&mut self) -> Result<bool, String>;
    /// Ask LightDM to lock our session and show the greeter.
    fn lock(&mut self) -> Result<(), String>;
}

pub struct Locker<B: Backend> {
    backend: B,
    enabled: bool,
    inhibitor: Option<B::Inhibitor>,
    /// How long to wait for the greeter before letting the suspend go anyway.
    patience: Duration,
    poll: Duration,
}

impl<B: Backend> Locker<B> {
    pub fn new(backend: B, enabled: bool, patience: Duration, poll: Duration) -> Self {
        Self { backend, enabled, inhibitor: None, patience, poll }
    }

    /// Takes the first inhibitor (when locking on suspend is enabled).
    pub fn start(&mut self) {
        self.arm();
    }

    fn arm(&mut self) {
        if self.enabled && self.inhibitor.is_none() {
            match self.backend.inhibit() {
                Ok(i) => self.inhibitor = Some(i),
                Err(e) => eprintln!("retrobox-lock: cannot take the sleep inhibitor: {e}"),
            }
        }
    }

    /// `PrepareForSleep(going_to_sleep)`.
    pub fn prepare_for_sleep(&mut self, going_to_sleep: bool) {
        if !going_to_sleep {
            self.arm();
            return;
        }
        if self.enabled {
            self.lock_and_wait();
        }
        // Whatever happened above, never hold the suspend back.
        self.inhibitor = None;
    }

    /// Locks now (the `--now` command); does not touch the inhibitor.
    pub fn lock_now(&mut self) -> Result<bool, String> {
        if !self.backend.session_active()? {
            return Ok(false); // already locked, or not on screen
        }
        self.backend.lock()?;
        Ok(true)
    }

    fn lock_and_wait(&mut self) {
        match self.lock_now() {
            Ok(true) => {}
            Ok(false) => return,
            Err(e) => {
                eprintln!("retrobox-lock: cannot lock: {e}");
                return;
            }
        }
        let start = Instant::now();
        while start.elapsed() < self.patience {
            match self.backend.session_active() {
                Ok(false) => return,
                Ok(true) => std::thread::sleep(self.poll),
                Err(_) => return,
            }
        }
        eprintln!("retrobox-lock: the greeter was not up in {:?}; suspending anyway", self.patience);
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
        /// `session_active` answers, in order; the last one repeats.
        active: Vec<bool>,
        fail_lock: bool,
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
        fn session_active(&mut self) -> Result<bool, String> {
            let mut l = self.0.borrow_mut();
            let v = if l.active.len() > 1 { l.active.remove(0) } else { l.active[0] };
            Ok(v)
        }
        fn lock(&mut self) -> Result<(), String> {
            let mut l = self.0.borrow_mut();
            l.events.push("lock");
            if l.fail_lock { Err("no lightdm".into()) } else { Ok(()) }
        }
    }

    fn locker(log: &Rc<RefCell<Log>>, enabled: bool, patience_ms: u64) -> Locker<Fake> {
        Locker::new(Fake(log.clone()), enabled, Duration::from_millis(patience_ms), Duration::from_millis(1))
    }

    #[test]
    fn lock_target_prefers_the_session_then_the_seat() {
        let sess = "/org/freedesktop/DisplayManager/Session3";
        let seat = "/org/freedesktop/DisplayManager/Seat0";
        assert_eq!(lock_target(Some(sess), Some(seat)).unwrap(), (sess.to_string(), "org.freedesktop.DisplayManager.Session"));
        assert_eq!(lock_target(None, Some(seat)).unwrap(), (seat.to_string(), "org.freedesktop.DisplayManager.Seat"));
        // an exported but empty variable counts as unset
        assert_eq!(lock_target(Some(""), Some(seat)).unwrap().1, "org.freedesktop.DisplayManager.Seat");
    }

    #[test]
    fn lock_target_outside_lightdm_says_where_to_run_it() {
        for (a, b) in [(None, None), (Some(""), Some(""))] {
            let e = lock_target(a, b).unwrap_err();
            assert!(e.contains("not a LightDM session") && e.contains("70-retrobox-lock"), "{e}");
        }
    }

    #[test]
    fn locks_waits_for_the_greeter_then_releases() {
        let log = Rc::new(RefCell::new(Log { active: vec![true, true, true, false], ..Log::default() }));
        let mut l = locker(&log, true, 1000);
        l.start();
        l.prepare_for_sleep(true);
        assert_eq!(log.borrow().events, ["inhibit", "lock", "release"]);
        assert_eq!(log.borrow().live_inhibitors, 0);
        // Back from the suspend: armed again for the next one.
        l.prepare_for_sleep(false);
        assert!(l.holds_inhibitor());
        assert_eq!(log.borrow().events, ["inhibit", "lock", "release", "inhibit"]);
    }

    #[test]
    fn already_locked_just_lets_the_suspend_go() {
        let log = Rc::new(RefCell::new(Log { active: vec![false], ..Log::default() }));
        let mut l = locker(&log, true, 1000);
        l.start();
        l.prepare_for_sleep(true);
        assert_eq!(log.borrow().events, ["inhibit", "release"]);
    }

    #[test]
    fn a_failing_lock_never_holds_the_suspend_back() {
        let log = Rc::new(RefCell::new(Log { active: vec![true], fail_lock: true, ..Log::default() }));
        let mut l = locker(&log, true, 1000);
        l.start();
        l.prepare_for_sleep(true);
        assert_eq!(log.borrow().live_inhibitors, 0);
        assert!(!l.holds_inhibitor());
    }

    #[test]
    fn gives_up_waiting_for_a_greeter_that_never_comes() {
        let log = Rc::new(RefCell::new(Log { active: vec![true], ..Log::default() }));
        let mut l = locker(&log, true, 30);
        l.start();
        l.prepare_for_sleep(true);
        assert_eq!(log.borrow().live_inhibitors, 0);
        assert_eq!(log.borrow().events, ["inhibit", "lock", "release"]);
    }

    #[test]
    fn disabled_does_nothing() {
        let log = Rc::new(RefCell::new(Log { active: vec![true], ..Log::default() }));
        let mut l = locker(&log, false, 1000);
        l.start();
        l.prepare_for_sleep(true);
        l.prepare_for_sleep(false);
        assert!(log.borrow().events.is_empty());
    }

    #[test]
    fn lock_now_skips_a_session_that_is_not_on_screen() {
        let log = Rc::new(RefCell::new(Log { active: vec![false], ..Log::default() }));
        let mut l = locker(&log, true, 10);
        assert_eq!(l.lock_now(), Ok(false));
        log.borrow_mut().active = vec![true];
        assert_eq!(l.lock_now(), Ok(true));
        assert_eq!(log.borrow().events, ["lock"]);
    }
}
