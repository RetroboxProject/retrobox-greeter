//! `greeter.ini`: `/etc/retrobox/greeter.ini`, or the file given with `--config`.
//! Flat `key = value` lines; `[sections]`, `#` and `;` comments are ignored.

use std::{fs, path::Path};

pub const SYSTEM_CONFIG: &str = "/etc/retrobox/greeter.ini";
/// The session the Retrobox packages (retrobox-session-openbox) install.
pub const DEFAULT_SESSION: &str = "retrobox-openbox";

#[derive(Clone, Debug)]
pub struct Config {
    pub background: [u8; 3],
    pub foreground: [u8; 3],
    pub accent: [u8; 3],
    /// Font used for everything; empty = look in the usual system places.
    pub font: String,
    /// `strftime` format of the big clock.
    pub clock_format: String,
    /// `es`, `en`; empty = from `LC_ALL`/`LANG`.
    pub lang: String,
    /// Replaces the translated "Press A to continue" line.
    pub hint: String,
    /// Gamepad: confirm with the south button instead of the east one (A on a Nintendo layout).
    pub swap_ab: bool,
    /// LightDM: account to log in; empty = the daemon's `select-user`/`autologin-user` hint, else the first human account.
    pub user: String,
    /// LightDM: session to start. Defaults to `retrobox-openbox`; set it empty to use the daemon's
    /// default (`user-session`).
    pub session: String,
    /// Power manager: put the lock screen up when the system suspends (it is on screen at once and
    /// covers the seconds the suspend takes, and it is what the resume shows).
    pub lock_on_suspend: bool,
    /// Power manager: which lock screen. `Greeter`: LightDM's (this greeter on its own VT and X
    /// server, as at login; a session started by LightDM only). `Session`: `retrobox-greeter
    /// --session`, drawn in the session itself. `Auto`: the greeter in a LightDM session, else the
    /// in-session one.
    pub lock_with: LockWith,
    /// Power manager: the session's sound off while the lock screen is up (not the lock screen's
    /// own).
    pub lock_mutes: bool,
    /// Power manager: lock after this many seconds without input while nothing inhibits idling
    /// (EmulationStation: a running game holds an idle inhibitor). 0 = never.
    pub idle_lock: u32,
    /// Power manager: minutes without input after which the screen is turned off, while nothing
    /// inhibits idling (a game, a video). The first input turns it on again. 0 = never.
    pub screen_off: u32,
    /// Lock screen: how many presses in a row of the same button (pad or keyboard) unlock it.
    pub unlock_presses: u32,
    /// Lock screen: the most seconds between two of those presses.
    pub unlock_window: f32,
    /// Lock screen: a finger or mouse drag this long (percent of the screen's longer side), let go
    /// there, unlocks it.
    pub swipe_distance: u32,
    /// Lock screen: seconds after the last input before the greeter turns the screen off. 0 = never.
    pub lock_screen_off: u32,
    /// Milliseconds of the fade to black when it unlocks. 0 = none.
    pub fade_ms: u32,
    pub show_date: bool,
    pub show_battery: bool,
    pub show_network: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            background: [0x23, 0x27, 0x2e],
            foreground: [0xf2, 0xf4, 0xf7],
            accent: [0x00, 0xc3, 0xe3],
            font: String::new(),
            clock_format: "%H:%M".into(),
            lang: String::new(),
            hint: String::new(),
            swap_ab: false,
            user: String::new(),
            session: DEFAULT_SESSION.into(),
            lock_on_suspend: true,
            lock_with: LockWith::Auto,
            lock_mutes: true,
            idle_lock: 300,
            screen_off: 5,
            unlock_presses: 3,
            unlock_window: 2.0,
            swipe_distance: 25,
            lock_screen_off: 10,
            fade_ms: 250,
            show_date: true,
            show_battery: true,
            show_network: true,
        }
    }
}

impl Config {
    /// System file if it exists; unknown keys and bad values are skipped.
    pub fn load(path: Option<&Path>) -> Self {
        let mut c = Self::default();
        let path = path.unwrap_or_else(|| Path::new(SYSTEM_CONFIG));
        if let Ok(text) = fs::read_to_string(path) {
            c.apply(&text);
        }
        c
    }

    pub fn apply(&mut self, text: &str) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with(['#', ';', '[']) {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim().trim_matches('"'));
            match k {
                "background" => set_color(&mut self.background, v),
                "foreground" => set_color(&mut self.foreground, v),
                "accent" => set_color(&mut self.accent, v),
                "font" => self.font = v.into(),
                "clock_format" if !v.is_empty() => self.clock_format = v.into(),
                "lang" => self.lang = v.into(),
                "hint" => self.hint = v.into(),
                "swap_ab" => set_bool(&mut self.swap_ab, v),
                "user" => self.user = v.into(),
                "session" => self.session = v.into(),
                "lock_on_suspend" => set_bool(&mut self.lock_on_suspend, v),
                "lock_mutes" => set_bool(&mut self.lock_mutes, v),
                "lock_with" => match v.to_ascii_lowercase().as_str() {
                    "auto" => self.lock_with = LockWith::Auto,
                    "greeter" | "lightdm" => self.lock_with = LockWith::Greeter,
                    "session" => self.lock_with = LockWith::Session,
                    _ => eprintln!("retrobox-greeter: lock_with = {v}: auto, greeter or session"),
                },
                "idle_lock" => set_num(&mut self.idle_lock, v, 0, 86_400),
                "screen_off" => set_num(&mut self.screen_off, v, 0, 1_440),
                "unlock_presses" => set_num(&mut self.unlock_presses, v, 1, 10),
                "unlock_window" => set_num(&mut self.unlock_window, v, 0.3, 10.0),
                "swipe_distance" => set_num(&mut self.swipe_distance, v, 5, 90),
                "lock_screen_off" => set_num(&mut self.lock_screen_off, v, 0, 86_400),
                "fade_ms" => set_num(&mut self.fade_ms, v, 0, 2_000),
                "show_date" => set_bool(&mut self.show_date, v),
                "show_battery" => set_bool(&mut self.show_battery, v),
                "show_network" => set_bool(&mut self.show_network, v),
                _ => {}
            }
        }
    }

    /// Two-letter language: the configured one, else the environment's, else `en`.
    pub fn language(&self) -> String {
        let raw = if self.lang.is_empty() {
            ["LC_ALL", "LC_MESSAGES", "LANG"]
                .iter()
                .filter_map(|k| std::env::var(k).ok())
                .find(|v| !v.is_empty() && v != "C" && v != "POSIX")
                .unwrap_or_default()
        } else {
            self.lang.clone()
        };
        let code: String = raw.chars().take(2).collect::<String>().to_lowercase();
        if code.len() == 2 { code } else { "en".into() }
    }
}

/// A number in `lo..=hi`; text that is not one, or is out of range, leaves the value as it was.
fn set_num<T: std::str::FromStr + PartialOrd + Copy>(out: &mut T, v: &str, lo: T, hi: T) {
    if let Ok(n) = v.parse::<T>() {
        if n >= lo && n <= hi {
            *out = n;
        }
    }
}

/// Which lock screen the power manager puts up (`lock_with`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockWith {
    Auto,
    Greeter,
    Session,
}

fn set_bool(out: &mut bool, v: &str) {
    match v.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => *out = true,
        "0" | "false" | "no" | "off" => *out = false,
        _ => {}
    }
}

fn set_color(out: &mut [u8; 3], v: &str) {
    let v = v.trim_start_matches('#');
    if v.len() == 6 {
        if let Ok(n) = u32::from_str_radix(v, 16) {
            *out = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_keys_and_ignores_junk() {
        let mut c = Config::default();
        c.apply("[greeter]\n# x\nbackground = #102030\nshow_date=off\nnope\nuser = pi\nsession=retrobox\nclock_format = %H:%M:%S\nswap_ab = yes\nforeground=zzz");
        assert_eq!(c.background, [0x10, 0x20, 0x30]);
        assert!(!c.show_date);
        assert!(c.swap_ab);
        assert_eq!((c.user.as_str(), c.session.as_str()), ("pi", "retrobox"));
        assert_eq!(c.clock_format, "%H:%M:%S");
        assert_eq!(c.foreground, Config::default().foreground);
    }

    #[test]
    fn session_defaults_to_retrobox_openbox_and_can_be_emptied() {
        let mut c = Config::default();
        assert_eq!(c.session, "retrobox-openbox");
        assert!(c.lock_on_suspend);
        assert_eq!(c.lock_with, LockWith::Auto);
        c.apply("lock_with = LightDM");
        assert_eq!(c.lock_with, LockWith::Greeter);
        c.apply("lock_with = session\nlock_with = nonsense");
        assert_eq!(c.lock_with, LockWith::Session);
        c.apply("session =\nlock_on_suspend = no");
        assert_eq!(c.session, "");
        assert!(!c.lock_on_suspend);
    }

    #[test]
    fn lock_settings_parse_and_ignore_bad_values() {
        let mut c = Config::default();
        assert_eq!((c.idle_lock, c.unlock_presses, c.lock_screen_off, c.fade_ms), (300, 3, 10, 250));
        assert_eq!(c.screen_off, 5);
        c.apply("screen_off = 15\nscreen_off = 99999");
        assert_eq!(c.screen_off, 15);
        c.apply("idle_lock = 120\nunlock_presses = 5\nunlock_window = 1.5\nswipe_distance = 40\nlock_screen_off = 0\nfade_ms = 400");
        assert_eq!((c.idle_lock, c.unlock_presses, c.swipe_distance, c.lock_screen_off, c.fade_ms), (120, 5, 40, 0, 400));
        assert!((c.unlock_window - 1.5).abs() < f32::EPSILON);
        // out of range, or not numbers: kept as they were
        c.apply("unlock_presses = 0\nunlock_presses = 99\nunlock_window = fast\nswipe_distance = 1\nidle_lock = -5");
        assert_eq!((c.unlock_presses, c.swipe_distance, c.idle_lock), (5, 40, 120));
        assert!((c.unlock_window - 1.5).abs() < f32::EPSILON);
    }
}
