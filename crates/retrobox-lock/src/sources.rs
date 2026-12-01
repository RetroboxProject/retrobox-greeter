//! What idleness is judged by: the X server's idle time (keyboard, mouse, touch) and the
//! gamepads, which X knows nothing about (EmulationStation reads them itself).

use greeter_ui::pads::Pads;
use std::time::{Duration, Instant};
use x11rb::{connection::Connection, protocol::screensaver::ConnectionExt as _, rust_connection::RustConnection};

/// Time since the last input the X server saw.
pub struct XIdle {
    conn: RustConnection,
    root: u32,
}

impl XIdle {
    /// None without a display (or without the MIT-SCREEN-SAVER extension).
    pub fn connect() -> Option<Self> {
        let (conn, n) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots[n].root;
        let me = Self { conn, root };
        me.idle()?; // is the extension there?
        Some(me)
    }

    pub fn idle(&self) -> Option<Duration> {
        let r = self.conn.screensaver_query_info(self.root).ok()?.reply().ok()?;
        Some(Duration::from_millis(u64::from(r.ms_since_user_input)))
    }
}

/// When a pad was last used (a button, the d-pad, a stick pushed hard).
pub struct PadIdle {
    pads: Pads,
    last: Instant,
}

impl PadIdle {
    pub fn new(now: Instant) -> Self {
        Self { pads: Pads::new(false), last: now }
    }

    /// None when the event nodes cannot be read (the user is not in `input`): then pads would
    /// never count, and the console would lock under someone playing with one.
    pub fn idle(&mut self, now: Instant) -> Option<Duration> {
        if self.pads.poll().active {
            self.last = now;
        }
        self.pads.can_read().then(|| now.saturating_duration_since(self.last))
    }

    pub fn count(&self) -> usize {
        self.pads.count()
    }
}

/// The shorter of what is known; None if nothing is.
pub fn shortest(a: Option<Duration>, b: Option<Duration>) -> Option<Duration> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortest_of_what_is_known() {
        let (s5, s9) = (Some(Duration::from_secs(5)), Some(Duration::from_secs(9)));
        assert_eq!(shortest(s5, s9), s5);
        assert_eq!(shortest(s9, s5), s5);
        assert_eq!(shortest(s9, None), s9);
        assert_eq!(shortest(None, None), None);
    }
}
