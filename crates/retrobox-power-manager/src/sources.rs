//! What idleness is judged by: every input device in /dev/input (`greeter_ui::activity`: the
//! gamepads, which neither X nor a compositor counts, and under Wayland the keyboard, the mouse and
//! the touchscreen too), and the X server's idle time when there is one.

use std::time::Duration;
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

    /// Counts as input to X: its own screen saver and DPMS timers start again, and a screen saver
    /// that is on goes off. For gamepads, which X does not see.
    pub fn reset(&self) {
        use x11rb::{connection::Connection as _, protocol::xproto::{ConnectionExt as _, ScreenSaver}};
        let _ = self.conn.force_screen_saver(ScreenSaver::RESET);
        let _ = self.conn.flush();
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
