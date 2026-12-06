//! The network and the battery, from sysfs and procfs: no daemons, no D-Bus,
//! cheap enough to read once a second.
//!
//! The same file is in retrobox-overlay (`src/system/status.rs`):
//! the overlay and the lock screen read and show both alike. Change both.

use std::fs;
use std::path::Path;

const NET_DIR: &str = "/sys/class/net";
const POWER_DIR: &str = "/sys/class/power_supply";
const WIRELESS: &str = "/proc/net/wireless";
/// The best link quality `/proc/net/wireless` reports.
const MAX_QUALITY: f32 = 70.0;

/// How the computer is connected; a cable wins over Wi-Fi.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Network {
    Wired,
    /// The signal, 0 to 1 (None: unknown).
    Wifi(Option<f32>),
    /// Network hardware, but no connection.
    Offline,
}

/// The computer's battery (all of them, as one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    /// On external power: charging, or full (or held back by a charge
    /// limit) with the charger in.
    pub charging: bool,
}

/// What the status line shows.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Status {
    /// None: no network hardware (nothing to show).
    pub network: Option<Network>,
    /// None: no battery (a desktop computer).
    pub battery: Option<Battery>,
}

impl Status {
    pub fn read() -> Self {
        Self {
            network: network(
                Path::new(NET_DIR),
                fs::read_to_string(WIRELESS).ok().as_deref(),
            ),
            battery: battery(Path::new(POWER_DIR)),
        }
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path)
        .map(|text| text.trim().to_owned())
        .unwrap_or_default()
}

fn number(path: &Path) -> Option<u64> {
    read(path).parse().ok()
}

/// The physical interfaces (with a device behind them, unlike `lo`,
/// bridges, VPNs or containers' links), and whether one is up with a link:
/// a cable first, else the Wi-Fi with its signal (`wireless`: the text of
/// `/proc/net/wireless`).
pub fn network(dir: &Path, wireless: Option<&str>) -> Option<Network> {
    let mut any = false;
    let mut wifi_up = None;
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let iface = entry.path();
        if !iface.join("device").exists() {
            continue;
        }
        any = true;
        // `unknown`: drivers that do not track it; then the carrier says
        let up = match read(&iface.join("operstate")).as_str() {
            "up" | "unknown" => read(&iface.join("carrier")) == "1",
            _ => false,
        };
        if !up {
            continue;
        }
        if !(iface.join("wireless").exists() || iface.join("phy80211").exists()) {
            return Some(Network::Wired);
        }
        let name = entry.file_name();
        let signal = wireless.and_then(|text| parse_wireless(text, &name.to_string_lossy()));
        wifi_up = Some(Network::Wifi(signal));
    }
    wifi_up.or(any.then_some(Network::Offline))
}

/// `wlan0: 0000   54.  -56.  -256 ...`: the link quality, 0 to 1.
fn parse_wireless(text: &str, iface: &str) -> Option<f32> {
    let line = text.lines().find(|line| {
        line.trim_start()
            .strip_prefix(iface)
            .is_some_and(|rest| rest.starts_with(':'))
    })?;
    let quality: f32 = line
        .split_whitespace()
        .nth(2)?
        .trim_end_matches('.')
        .parse()
        .ok()?;
    Some((quality / MAX_QUALITY).clamp(0.0, 1.0))
}

/// The computer's own batteries as one (a controller's, scope `Device`, is
/// not one of them): their charge added up when they say it in energy or
/// in charge, else the mean of their percentages.
pub fn battery(dir: &Path) -> Option<Battery> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    let (mut now, mut full, mut amounts) = (0_u64, 0_u64, true);
    let (mut percents, mut count) = (0_u32, 0_u32);
    let (mut charging, mut discharging, mut held, mut known) = (false, false, false, false);
    // whether a charger says if it is in, and whether one is
    let (mut charger, mut mains) = (false, false);
    for supply in &entries {
        if read(&supply.join("scope")) == "Device" {
            continue;
        }
        match read(&supply.join("type")).as_str() {
            "Battery" => {}
            // the charger (a laptop's AC, the Switch's USB-C)
            "Mains" | "USB" => {
                charger = true;
                mains |= read(&supply.join("online")) == "1";
                // some chargers (the Switch's bq24190) say it while their battery's gauge does not
                charging |= read(&supply.join("status")) == "Charging";
                continue;
            }
            _ => continue,
        }
        let Some(percent) = number(&supply.join("capacity")) else {
            continue;
        };
        percents += percent.min(100) as u32;
        count += 1;
        let amount = |kind: &str| {
            number(&supply.join(format!("{kind}_now")))
                .zip(number(&supply.join(format!("{kind}_full"))))
                .filter(|&(_, full)| full > 0)
        };
        match amount("energy").or_else(|| amount("charge")) {
            Some((n, f)) if amounts => (now, full) = (now + n.min(f), full + f),
            _ => amounts = false,
        }
        match read(&supply.join("status")).as_str() {
            "Charging" => (charging, known) = (true, true),
            "Discharging" => (discharging, known) = (true, true),
            "Full" | "Not charging" => (held, known) = (true, true),
            _ => {}
        }
    }
    if count == 0 {
        return None;
    }
    let percent = if amounts && count > 1 {
        ((now * 100 + full / 2) / full) as u32
    } else {
        (percents + count / 2) / count
    };
    Some(Battery {
        percent: percent.min(100) as u8,
        // a gauge that says nothing about the flow (status "Unknown"): the charger being in does
        charging: charging || (held && !discharging && (mains || !charger)) || (!known && mains),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rbx-status-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn supply(root: &Path, name: &str, files: &[(&str, &str)]) {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        for (file, text) in files {
            fs::write(dir.join(file), format!("{text}\n")).unwrap();
        }
    }

    #[test]
    fn wireless_quality() {
        let text = "Inter-| sta-|   Quality        |   Discarded packets\n \
                    face | tus | link level noise |  nwid  crypt   frag\n \
                    wlp2s0: 0000   56.  -54.  -256        0      0      0\n";
        assert_eq!(parse_wireless(text, "wlp2s0"), Some(0.8));
        assert_eq!(parse_wireless(text, "wlp2"), None);
        assert_eq!(parse_wireless(text, "wlan0"), None);
    }

    #[test]
    fn cable_wins() {
        let dir = scratch("net");
        let iface = |name: &str, state: &str, carrier: bool, wireless: bool| {
            let path = dir.join(name);
            fs::create_dir_all(path.join("device")).unwrap();
            if wireless {
                fs::create_dir_all(path.join("wireless")).unwrap();
            }
            fs::write(path.join("operstate"), format!("{state}\n")).unwrap();
            fs::write(path.join("carrier"), if carrier { "1\n" } else { "0\n" }).unwrap();
        };
        fs::create_dir_all(dir.join("lo")).unwrap();
        assert_eq!(network(&dir, None), None, "no hardware: nothing to show");
        iface("wlan0", "up", true, true);
        let wireless = "wlan0: 0000   35.  -60.  -256  0 0 0\n";
        assert_eq!(
            network(&dir, Some(wireless)),
            Some(Network::Wifi(Some(0.5)))
        );
        iface("enp3s0", "unknown", true, false);
        assert_eq!(
            network(&dir, None),
            Some(Network::Wired),
            "unknown + carrier is up"
        );
        iface("enp3s0", "down", false, false);
        iface("wlan0", "dormant", true, true);
        assert_eq!(network(&dir, None), Some(Network::Offline));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn controllers_are_left_out_and_batteries_add_up() {
        let dir = scratch("bat");
        supply(
            &dir,
            "hid-pad",
            &[("type", "Battery"), ("scope", "Device"), ("capacity", "10")],
        );
        assert_eq!(battery(&dir), None);
        supply(
            &dir,
            "BAT0",
            &[
                ("type", "Battery"),
                ("capacity", "90"),
                ("status", "Discharging"),
                ("energy_now", "45000000"),
                ("energy_full", "50000000"),
            ],
        );
        assert_eq!(
            battery(&dir),
            Some(Battery {
                percent: 90,
                charging: false
            })
        );
        supply(
            &dir,
            "BAT1",
            &[
                ("type", "Battery"),
                ("capacity", "10"),
                ("status", "Discharging"),
                ("energy_now", "1500000"),
                ("energy_full", "15000000"),
            ],
        );
        // 46.5 of 65 Wh, not the mean of 90 and 10
        assert_eq!(battery(&dir).map(|b| b.percent), Some(72));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_gauge_that_does_not_say_leaves_it_to_the_charger() {
        // the Switch: a fuel gauge with status Unknown, and bq24190 for the charger
        let dir = scratch("gauge");
        supply(
            &dir,
            "max170xx_battery",
            &[
                ("type", "Battery"),
                ("scope", "System"),
                ("capacity", "82"),
                ("status", "Unknown"),
            ],
        );
        supply(
            &dir,
            "bq24190-charger",
            &[
                ("type", "USB"),
                ("scope", "System"),
                ("status", "Discharging"),
                ("online", "0"),
            ],
        );
        assert_eq!(
            battery(&dir),
            Some(Battery {
                percent: 82,
                charging: false
            })
        );
        supply(
            &dir,
            "bq24190-charger",
            &[
                ("type", "USB"),
                ("scope", "System"),
                ("status", "Charging"),
                ("online", "1"),
            ],
        );
        assert_eq!(
            battery(&dir),
            Some(Battery {
                percent: 82,
                charging: true
            })
        );
        // plugged in, the charger not saying more
        supply(
            &dir,
            "bq24190-charger",
            &[("type", "USB"), ("scope", "System"), ("online", "1")],
        );
        assert_eq!(
            battery(&dir),
            Some(Battery {
                percent: 82,
                charging: true
            })
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn charging_full_and_held_back() {
        let dir = scratch("chg");
        supply(
            &dir,
            "BAT0",
            &[
                ("type", "Battery"),
                ("capacity", "8"),
                ("status", "Charging"),
            ],
        );
        assert_eq!(
            battery(&dir),
            Some(Battery {
                percent: 8,
                charging: true
            })
        );
        supply(
            &dir,
            "BAT0",
            &[
                ("type", "Battery"),
                ("capacity", "8"),
                ("status", "Discharging"),
            ],
        );
        assert_eq!(
            battery(&dir),
            Some(Battery {
                percent: 8,
                charging: false
            })
        );
        // a charge limit: "Not charging", the charger in
        supply(
            &dir,
            "BAT0",
            &[
                ("type", "Battery"),
                ("capacity", "80"),
                ("status", "Not charging"),
            ],
        );
        supply(&dir, "AC", &[("type", "Mains"), ("online", "1")]);
        assert!(battery(&dir).unwrap().charging);
        supply(&dir, "AC", &[("type", "Mains"), ("online", "0")]);
        assert!(!battery(&dir).unwrap().charging, "the charger out");
        fs::remove_dir_all(dir).unwrap();
    }
}
