//! What the status line shows, read from sysfs (no daemons, no D-Bus).

use chrono::{Datelike, Local};
use nix::time::{clock_gettime, ClockId};
use nix::sys::time::TimeValLike;
use std::{fs, path::Path, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Net {
    Down,
    Wifi,
    Wired,
}

#[derive(Clone, Debug)]
pub struct Status {
    pub clock: String,
    pub date: String,
    pub battery: Option<Battery>,
    pub net: Net,
}

impl Status {
    pub fn read(clock_format: &str, lang: &str) -> Self {
        let now = Local::now();
        Self {
            clock: now.format(clock_format).to_string(),
            date: date_text(lang, now.weekday().num_days_from_monday(), now.day(), now.month()),
            battery: battery(Path::new("/sys/class/power_supply")),
            net: net(Path::new("/sys/class/net")),
        }
    }
}

/// How far CLOCK_BOOTTIME and CLOCK_REALTIME are ahead of CLOCK_MONOTONIC (which stops while the
/// machine sleeps), added: it grows with every suspend in which either of them goes on. Both,
/// because the Switch's L4T kernel does not move CLOCK_BOOTTIME on a suspend (nx-debian's
/// power-button found that out); the real-time clock is set from the RTC at the resume.
/// Only its jumps mean anything: a step of the clock is a false alarm at worst.
pub fn suspended_total() -> Duration {
    let nanos = |c| clock_gettime(c).map(|t| t.num_nanoseconds()).unwrap_or(0);
    let mono = nanos(ClockId::CLOCK_MONOTONIC);
    let gap = (nanos(ClockId::CLOCK_BOOTTIME) - mono) + (nanos(ClockId::CLOCK_REALTIME) - mono);
    Duration::from_nanos(gap.max(0) as u64)
}

fn read_trim(p: &Path) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

/// The machine's own battery. A controller's (`scope = Device`) is left out.
pub fn battery(root: &Path) -> Option<Battery> {
    let mut dirs: Vec<_> = fs::read_dir(root).ok()?.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for d in dirs {
        if read_trim(&d.join("type")).as_deref() != Some("Battery") {
            continue;
        }
        if read_trim(&d.join("scope")).as_deref() == Some("Device") {
            continue;
        }
        let Some(percent) = read_trim(&d.join("capacity")).and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let charging = matches!(
            read_trim(&d.join("status")).as_deref(),
            Some("Charging") | Some("Full")
        );
        return Some(Battery { percent: percent.min(100) as u8, charging });
    }
    None
}

/// First interface (but `lo`) with link: wireless if it has a `wireless` directory.
pub fn net(root: &Path) -> Net {
    let Ok(rd) = fs::read_dir(root) else { return Net::Down };
    let mut best = Net::Down;
    for e in rd.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name == "lo" {
            continue;
        }
        let p = e.path();
        let up = read_trim(&p.join("operstate")).as_deref() == Some("up")
            || (read_trim(&p.join("operstate")).as_deref() == Some("unknown")
                && read_trim(&p.join("carrier")).as_deref() == Some("1"));
        if !up {
            continue;
        }
        if p.join("wireless").exists() || p.join("phy80211").exists() {
            return Net::Wifi;
        }
        best = Net::Wired;
    }
    best
}

const DAYS_ES: [&str; 7] = ["lunes", "martes", "miércoles", "jueves", "viernes", "sábado", "domingo"];
const DAYS_EN: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const MONTHS_ES: [&str; 12] = [
    "enero", "febrero", "marzo", "abril", "mayo", "junio", "julio", "agosto", "septiembre",
    "octubre", "noviembre", "diciembre",
];
const MONTHS_EN: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September",
    "October", "November", "December",
];

/// `domingo, 29 de noviembre` / `Sunday, November 29`.
pub fn date_text(lang: &str, weekday_mon0: u32, day: u32, month: u32) -> String {
    let (w, m) = (weekday_mon0 as usize % 7, (month as usize + 11) % 12);
    match lang {
        "es" => format!("{}, {} de {}", DAYS_ES[w], day, MONTHS_ES[m]),
        _ => format!("{}, {} {}", DAYS_EN[w], MONTHS_EN[m], day),
    }
}

/// Shown above the clock when LightDM brought the greeter up as a lock screen.
pub fn locked_text(lang: &str) -> &'static str {
    match lang {
        "es" => "Pantalla bloqueada",
        _ => "Locked",
    }
}

/// The login screen's line: how to go on (`presses` of one button, as at the lock screen).
pub fn hint_text(lang: &str, presses: u32) -> String {
    let es = lang == "es";
    match presses {
        0 | 1 => if es { "Pulsa un botón para continuar" } else { "Press a button to continue" }.into(),
        3 if es => "Pulsa el mismo botón tres veces".into(),
        3 => "Press the same button three times".into(),
        n if es => format!("Pulsa el mismo botón {n} veces"),
        n => format!("Press the same button {n} times"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suspended_total_does_not_jump_without_a_suspend() {
        // three clocks read one after another differ by nanoseconds, not by a resume's seconds
        let a = suspended_total();
        let b = suspended_total();
        let d = if b > a { b - a } else { a - b };
        assert!(d < Duration::from_millis(100), "{d:?}");
        assert!(a > Duration::ZERO, "the real-time clock is ahead of the monotonic one");
    }

    #[test]
    fn the_hint_says_how_many_presses() {
        assert_eq!(hint_text("es", 3), "Pulsa el mismo botón tres veces");
        assert_eq!(hint_text("en", 2), "Press the same button 2 times");
        assert_eq!(hint_text("en", 1), "Press a button to continue");
    }

    #[test]
    fn dates() {
        assert_eq!(date_text("es", 6, 29, 11), "domingo, 29 de noviembre");
        assert_eq!(date_text("en", 6, 29, 11), "Sunday, November 29");
        assert_eq!(date_text("es", 0, 1, 1), "lunes, 1 de enero");
    }

    fn mk(root: &Path, name: &str, files: &[(&str, &str)]) {
        let d = root.join(name);
        fs::create_dir_all(&d).unwrap();
        for (k, v) in files {
            fs::write(d.join(k), v).unwrap();
        }
    }

    #[test]
    fn battery_skips_controllers() {
        let t = std::env::temp_dir().join(format!("gui-bat-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        mk(&t, "hid-pad", &[("type", "Battery\n"), ("scope", "Device\n"), ("capacity", "10\n")]);
        mk(&t, "BAT0", &[("type", "Battery\n"), ("capacity", "87\n"), ("status", "Charging\n")]);
        assert_eq!(battery(&t), Some(Battery { percent: 87, charging: true }));
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn net_kinds() {
        let t = std::env::temp_dir().join(format!("gui-net-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        mk(&t, "lo", &[("operstate", "unknown\n"), ("carrier", "1\n")]);
        mk(&t, "eth0", &[("operstate", "down\n")]);
        assert_eq!(net(&t), Net::Down);
        mk(&t, "wlan0", &[("operstate", "up\n")]);
        fs::create_dir_all(t.join("wlan0/wireless")).unwrap();
        assert_eq!(net(&t), Net::Wifi);
        let _ = fs::remove_dir_all(&t);
    }
}
