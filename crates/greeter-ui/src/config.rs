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
    /// `retrobox-lock`: lock the screen (back to this greeter) when the system suspends.
    pub lock_on_suspend: bool,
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
        c.apply("session =\nlock_on_suspend = no");
        assert_eq!(c.session, "");
        assert!(!c.lock_on_suspend);
    }
}
