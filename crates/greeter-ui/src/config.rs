//! `greeter.ini`: `/etc/retrobox/greeter.ini`, or the file given with `--config`, then the
//! `*.ini` files of the folder next to it with `.d` added (`/etc/retrobox/greeter.ini.d/`), in
//! name order: the last one to set a key wins, so a package can say who logs in and with which
//! session without touching the administrator's file.
//! Flat `key = value` lines; `[sections]`, `#` and `;` comments are ignored.

use std::{
    fs,
    path::{Path, PathBuf},
};

pub const SYSTEM_CONFIG: &str = "/etc/retrobox/greeter.ini";
/// The sessions the Retrobox packages install, in the order the greeter tries them when `session`
/// is not set: retrobox-labwc, else retrobox-openbox.
pub const SESSIONS: [&str; 2] = ["retrobox-labwc", "retrobox-openbox"];

#[derive(Clone, Debug)]
pub struct Config {
    pub background: [u8; 3],
    pub foreground: [u8; 3],
    pub accent: [u8; 3],
    /// Font used for everything; empty = Nunito (retrobox-core's), else Noto Sans, else DejaVu
    /// or Liberation.
    pub font: String,
    /// `strftime` format of the big clock's time; empty = the overlay's (`%H:%M:%S`).
    pub clock_format: String,
    /// `strftime` format of the date under it; empty = the language's (the overlay's).
    pub date_format: String,
    /// A picture's file name in the wallpaper folders, `carousel` or `carousel-kenburns`; none (or
    /// a name that is not there) = the plain `background`.
    pub wallpaper: Wallpaper,
    /// Carousel: seconds each picture stays.
    pub wallpaper_interval: u32,
    /// LightDM's greeter: the output it shows on (the others are turned off): its RandR name
    /// (`HDMI-1`, `DSI-1`...), or `auto`, the only one or the leftmost.
    pub display: String,
    /// LightDM's greeter: that output's mode, `WIDTHxHEIGHT[@RATE]`, or `auto`, the largest.
    pub resolution: Resolution,
    /// `es`, `en`; empty = from `LC_ALL`/`LANG`.
    pub lang: String,
    /// Login screen: replaces the translated "Press the same button three times" line.
    pub hint: String,
    /// LightDM: account to log in; empty = the daemon's `select-user`/`autologin-user` hint, else the first human account.
    pub user: String,
    /// LightDM: session to start. Empty (the default) = the first of `SESSIONS` that is installed.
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
    /// The greeter (login or lock screen) suspends the system when it turns the screen off.
    pub suspend_on_screen_off: bool,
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
            foreground: [0xff, 0xff, 0xff],
            accent: [0x00, 0xc3, 0xe3],
            font: String::new(),
            clock_format: String::new(),
            date_format: String::new(),
            wallpaper: Wallpaper::None,
            wallpaper_interval: 30,
            display: AUTO.into(),
            resolution: Resolution::Auto,
            lang: String::new(),
            hint: String::new(),
            user: String::new(),
            session: String::new(),
            lock_on_suspend: true,
            lock_with: LockWith::Auto,
            lock_mutes: true,
            idle_lock: 300,
            screen_off: 5,
            unlock_presses: 3,
            unlock_window: 2.0,
            swipe_distance: 25,
            lock_screen_off: 60,
            suspend_on_screen_off: true,
            fade_ms: 250,
            show_date: true,
            show_battery: true,
            show_network: true,
        }
    }
}

impl Config {
    /// System file if it exists, then its drop-ins (`<file>.d/*.ini`, in name order); unknown keys
    /// and bad values are skipped.
    pub fn load(path: Option<&Path>) -> Self {
        let mut c = Self::default();
        let path = path.unwrap_or_else(|| Path::new(SYSTEM_CONFIG));
        if let Ok(text) = fs::read_to_string(path) {
            c.apply(&text);
        }
        let mut dir = path.as_os_str().to_owned();
        dir.push(".d");
        let mut dropins: Vec<_> = fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "ini"))
            .collect();
        dropins.sort();
        for dropin in dropins {
            if let Ok(text) = fs::read_to_string(&dropin) {
                c.apply(&text);
            }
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
                "clock_format" => self.clock_format = v.into(),
                "date_format" => self.date_format = v.into(),
                "wallpaper" => self.wallpaper = Wallpaper::parse(v),
                "wallpaper_interval" => set_num(&mut self.wallpaper_interval, v, 3, 86_400),
                "display" => self.display = if v.is_empty() { AUTO.into() } else { v.into() },
                "resolution" => match Resolution::parse(v) {
                    Some(r) => self.resolution = r,
                    None => eprintln!("retrobox-greeter: resolution = {v}: auto or WIDTHxHEIGHT[@RATE]"),
                },
                "lang" => self.lang = v.into(),
                "hint" => self.hint = v.into(),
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
                "suspend_on_screen_off" => set_bool(&mut self.suspend_on_screen_off, v),
                "fade_ms" => set_num(&mut self.fade_ms, v, 0, 2_000),
                "show_date" => set_bool(&mut self.show_date, v),
                "show_battery" => set_bool(&mut self.show_battery, v),
                "show_network" => set_bool(&mut self.show_network, v),
                _ => {}
            }
        }
    }

    /// The configured language, else the environment's (`es_ES.UTF-8`), as it is written.
    pub fn locale(&self) -> String {
        if self.lang.is_empty() {
            ["LC_ALL", "LC_MESSAGES", "LANG"]
                .iter()
                .filter_map(|k| std::env::var(k).ok())
                .find(|v| !v.is_empty() && v != "C" && v != "POSIX")
                .unwrap_or_default()
        } else {
            self.lang.clone()
        }
    }

    /// Two-letter language: the configured one, else the environment's, else `en`.
    pub fn language(&self) -> String {
        let code: String = self.locale().chars().take(2).collect::<String>().to_lowercase();
        if code.len() == 2 { code } else { "en".into() }
    }
}

/// The screen's pixels per inch, retrobox-overlay's: `dpi` in the `[display]` section of its
/// `overlay.ini`, from `/etc/retrobox` and then from the `~/.config/retrobox` of each of `homes`
/// (those that can be read), so one setting sizes both. By default the overlay's, the Switch's;
/// 0: sizes follow the screen's height.
pub fn overlay_dpi(homes: &[PathBuf]) -> f32 {
    let system = PathBuf::from("/etc/retrobox");
    std::iter::once(system)
        .chain(homes.iter().map(|home| home.join(".config/retrobox")))
        .filter_map(|dir| dpi_of(&fs::read_to_string(dir.join("overlay.ini")).ok()?))
        .last()
        .unwrap_or(237.0)
}

/// `dpi` in the `[display]` section of an `overlay.ini`, within the overlay's limits.
fn dpi_of(ini: &str) -> Option<f32> {
    let mut section = "";
    let mut dpi = None;
    for line in ini.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim();
        } else if let Some((key, value)) = line.split_once('=').filter(|_| section == "display") {
            if key.trim() == "dpi" {
                dpi = value.trim().parse::<f32>().ok().or(dpi);
            }
        }
    }
    dpi.map(|n| if n > 0.0 { n.clamp(72.0, 600.0) } else { 0.0 })
}

/// A number in `lo..=hi`; text that is not one, or is out of range, leaves the value as it was.
fn set_num<T: std::str::FromStr + PartialOrd + Copy>(out: &mut T, v: &str, lo: T, hi: T) {
    if let Ok(n) = v.parse::<T>() {
        if n >= lo && n <= hi {
            *out = n;
        }
    }
}

/// What `wallpaper =` asks for.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Wallpaper {
    /// No key, or a name that is not a picture: the plain background.
    #[default]
    None,
    /// One picture, by its file name.
    File(String),
    /// All of them in turn (`carousel`), panning and zooming (`carousel-kenburns`).
    Carousel { kenburns: bool },
}

impl Wallpaper {
    pub fn parse(v: &str) -> Self {
        match v.to_ascii_lowercase().as_str() {
            "" => Self::None,
            "carousel" => Self::Carousel { kenburns: false },
            "carousel-kenburns" => Self::Carousel { kenburns: true },
            _ => Self::File(v.to_owned()),
        }
    }
}

/// `display` and `resolution` when nothing is asked for.
pub const AUTO: &str = "auto";

/// The mode LightDM's greeter sets on its output (`resolution`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Resolution {
    /// The output's largest mode (the highest rate among those).
    Auto,
    /// This size, at this rate (Hz) if given, else the highest the output has at that size.
    Size(u32, u32, Option<f32>),
}

impl Resolution {
    pub fn parse(v: &str) -> Option<Self> {
        let v = v.trim().to_ascii_lowercase();
        if v.is_empty() || v == AUTO {
            return Some(Self::Auto);
        }
        let (size, rate) = match v.split_once('@') {
            Some((size, rate)) => (size, Some(rate.trim_end_matches("hz").parse::<f32>().ok().filter(|r| *r > 0.0)?)),
            None => (v.as_str(), None),
        };
        let (w, h) = size.split_once('x')?;
        let (w, h) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
        (w > 0 && h > 0).then_some(Self::Size(w, h, rate))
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
        c.apply("[greeter]\n# x\nbackground = #102030\nshow_date=off\nnope\nuser = pi\nsession=retrobox\nclock_format = %H:%M\nswap_ab = yes\nforeground=zzz"); // swap_ab: gone, ignored like any unknown key
        assert_eq!(c.background, [0x10, 0x20, 0x30]);
        assert!(!c.show_date);
        assert_eq!((c.user.as_str(), c.session.as_str()), ("pi", "retrobox"));
        assert_eq!(c.clock_format, "%H:%M");
        assert_eq!(c.foreground, Config::default().foreground);
    }

    #[test]
    fn choices() {
        assert_eq!(Wallpaper::parse(""), Wallpaper::None);
        assert_eq!(Wallpaper::parse("Carousel"), Wallpaper::Carousel { kenburns: false });
        assert_eq!(Wallpaper::parse("carousel-kenburns"), Wallpaper::Carousel { kenburns: true });
        assert_eq!(Wallpaper::parse("Beach.JPG"), Wallpaper::File("Beach.JPG".into()));
    }

    #[test]
    fn wallpaper_display_and_resolution() {
        let mut c = Config::default();
        assert_eq!((c.wallpaper.clone(), c.display.as_str(), c.resolution), (Wallpaper::None, "auto", Resolution::Auto));
        c.apply("wallpaper = carousel-kenburns\nwallpaper_interval = 12\ndisplay = HDMI-1\nresolution = 1280x720@59.94");
        assert_eq!(c.wallpaper, Wallpaper::Carousel { kenburns: true });
        assert_eq!(c.wallpaper_interval, 12);
        assert_eq!((c.display.as_str(), c.resolution), ("HDMI-1", Resolution::Size(1280, 720, Some(59.94))));
        c.apply("wallpaper = beach.jpg\nwallpaper_interval = 1\ndisplay =\nresolution = huge\nresolution = 1920X1080");
        assert_eq!(c.wallpaper, Wallpaper::File("beach.jpg".into()));
        assert_eq!(c.wallpaper_interval, 12, "too short: kept");
        assert_eq!((c.display.as_str(), c.resolution), ("auto", Resolution::Size(1920, 1080, None)));
        c.apply("resolution = auto\nwallpaper =");
        assert_eq!((c.resolution, c.wallpaper.clone()), (Resolution::Auto, Wallpaper::None));
    }

    #[test]
    fn the_dpi_is_the_overlays() {
        assert_eq!(dpi_of("[overlay]\ndpi = 90\n; dpi = 91\n[display]\n; dpi = 92\ndpi = 160\n[osk]\ndpi=93"), Some(160.0));
        assert_eq!(dpi_of("[display]\ndpi = 0"), Some(0.0));
        assert_eq!(dpi_of("[display]\ndpi = 9000"), Some(600.0));
        assert_eq!(dpi_of("[display]\ndpi = nope"), None);
        assert_eq!(dpi_of("dpi = 100"), None);
    }

    #[test]
    fn session_is_automatic_unless_set() {
        let mut c = Config::default();
        assert_eq!(c.session, "");
        assert!(c.lock_on_suspend);
        assert_eq!(c.lock_with, LockWith::Auto);
        c.apply("lock_with = LightDM");
        assert_eq!(c.lock_with, LockWith::Greeter);
        c.apply("lock_with = session\nlock_with = nonsense");
        assert_eq!(c.lock_with, LockWith::Session);
        c.apply("session = retrobox-openbox\nlock_on_suspend = no");
        assert_eq!(c.session, "retrobox-openbox");
        assert!(!c.lock_on_suspend);
    }

    #[test]
    fn drop_ins_come_after_the_file_in_name_order() {
        let dir = std::env::temp_dir().join(format!("retrobox-greeter-config-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("greeter.ini.d")).unwrap();
        fs::write(dir.join("greeter.ini"), "user = pi\nsession = retrobox-openbox\nshow_date = no\n").unwrap();
        fs::write(dir.join("greeter.ini.d/60-session.ini"), "user = neon\nsession = retrobox-labwc\n").unwrap();
        fs::write(dir.join("greeter.ini.d/70-machine.ini"), "user = ana\n").unwrap();
        fs::write(dir.join("greeter.ini.d/50-ignored.conf"), "user = nobody\n").unwrap();
        let c = Config::load(Some(&dir.join("greeter.ini")));
        assert_eq!((c.user.as_str(), c.session.as_str(), c.show_date), ("ana", "retrobox-labwc", false));
        // no file and no folder: the defaults
        let c = Config::load(Some(&dir.join("missing.ini")));
        assert_eq!((c.user.as_str(), c.session.as_str()), ("", ""));
        // a folder without its file still counts
        fs::create_dir_all(dir.join("only.ini.d")).unwrap();
        fs::write(dir.join("only.ini.d/60-session.ini"), "session = retrobox-labwc\n").unwrap();
        assert_eq!(Config::load(Some(&dir.join("only.ini"))).session, "retrobox-labwc");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn lock_settings_parse_and_ignore_bad_values() {
        let mut c = Config::default();
        assert_eq!((c.idle_lock, c.unlock_presses, c.lock_screen_off, c.fade_ms), (300, 3, 60, 250));
        assert!(c.suspend_on_screen_off);
        c.apply("suspend_on_screen_off = no");
        assert!(!c.suspend_on_screen_off);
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
