//! The network and the battery, read as Retrostation does (its
//! `queryNetworkInformation` and `queryBatteryInformation`): NetworkManager
//! says what the machine is connected through, and sysfs the charge.
//!
//! The same file is in retrobox-overlay (`src/system/status.rs`):
//! the overlay and the lock screen read and show both alike. Change both.

use std::fs;
use std::path::Path;
use std::sync::{Mutex, Once, PoisonError, mpsc};
use std::thread;
use std::time::Duration;
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const NET_DIR: &str = "/sys/class/net";
const POWER_DIR: &str = "/sys/class/power_supply";
const ROUTES: &str = "/proc/net/route";

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const NM_ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";

/// How often the network is read.
const NETWORK_EVERY: Duration = Duration::from_secs(5);
/// How long the first reading may keep the first picture waiting (it takes
/// a few milliseconds).
const FIRST_READING: Duration = Duration::from_millis(150);

/// What the computer is connected through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Network {
    Wired,
    /// The signal, 0 to 100 (None: unknown).
    Wifi(Option<u8>),
}

/// The computer's battery (all of them, as one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    /// On external power, charging or not (full, held back by a limit).
    pub charging: bool,
}

/// What the status line shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Status {
    /// None: not connected (nothing to show).
    pub network: Option<Network>,
    /// None: no battery (a desktop computer).
    pub battery: Option<Battery>,
}

impl Status {
    pub fn read() -> Self {
        Self {
            network: last_network(),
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

/// The network as last read, by a thread of its own: NetworkManager may take
/// its time to answer.
fn last_network() -> Option<Network> {
    static LAST: Mutex<Option<Network>> = Mutex::new(None);
    static READER: Once = Once::new();
    READER.call_once(|| {
        let (read, first) = mpsc::channel();
        thread::spawn(move || {
            let bus = Connection::system().ok();
            loop {
                let network = bus.as_ref().and_then(network_manager).or_else(|| {
                    let routes = fs::read_to_string(ROUTES).unwrap_or_default();
                    default_route(&routes, Path::new(NET_DIR))
                });
                *LAST.lock().unwrap_or_else(PoisonError::into_inner) = network;
                let _ = read.send(());
                thread::sleep(NETWORK_EVERY);
            }
        });
        let _ = first.recv_timeout(FIRST_READING);
    });
    *LAST.lock().unwrap_or_else(PoisonError::into_inner)
}

/// NetworkManager's primary connection, the one everything goes out by, when
/// it is a cable or a Wi-Fi.
fn network_manager(bus: &Connection) -> Option<Network> {
    let kind: String = property(bus, NM_PATH, NM, "PrimaryConnectionType")?;
    match kind.as_str() {
        "802-3-ethernet" => Some(Network::Wired),
        "802-11-wireless" => Some(Network::Wifi(signal(bus))),
        _ => None,
    }
}

/// The signal of the primary connection's access point.
fn signal(bus: &Connection) -> Option<u8> {
    let connection: OwnedObjectPath = property(bus, NM_PATH, NM, "PrimaryConnection")?;
    let point: OwnedObjectPath = property(bus, &connection, NM_ACTIVE, "SpecificObject")?;
    property(bus, &point, NM_ACCESS_POINT, "Strength")
}

fn property<T: TryFrom<OwnedValue>>(
    bus: &Connection,
    path: &str,
    interface: &str,
    name: &str,
) -> Option<T> {
    let properties = Some("org.freedesktop.DBus.Properties");
    let reply = bus
        .call_method(Some(NM), path, properties, "Get", &(interface, name))
        .ok()?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    value.try_into().ok()
}

/// Without NetworkManager, or with a network that is not its own: what the
/// default route (in the text of `/proc/net/route`) goes out by.
fn default_route(routes: &str, dir: &Path) -> Option<Network> {
    let mut interfaces = routes
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            fields.next().zip(fields.next())
        })
        .filter(|&(_, destination)| destination == "00000000")
        .map(|(name, _)| dir.join(name))
        .peekable();
    interfaces.peek()?;
    // newer drivers have no `wireless`, only `phy80211`
    let wifi = |path: &Path| path.join("wireless").exists() || path.join("phy80211").exists();
    if interfaces.all(|path| wifi(&path)) {
        Some(Network::Wifi(None))
    } else {
        Some(Network::Wired)
    }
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
    let (mut charging, mut held) = (false, false);
    // whether a charger says if it is in, and whether one is
    let (mut charger, mut plugged) = (false, false);
    for supply in &entries {
        if read(&supply.join("scope")) == "Device" {
            continue;
        }
        match read(&supply.join("type")).as_str() {
            "Battery" => {}
            // the charger (a laptop's AC, the Switch's USB-C)
            "Mains" | "USB" => {
                charger = true;
                plugged |= read(&supply.join("online")) == "1";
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
            "Charging" => charging = true,
            "Full" | "Not charging" => held = true,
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
        // the charger knows better than the battery, which in some ASUS says that it is
        // discharging when it is full and plugged in
        charging: charging || plugged || (held && !charger),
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
    fn the_default_route_tells_a_cable_from_wifi() {
        let dir = scratch("net");
        fs::create_dir_all(dir.join("enp3s0")).unwrap();
        fs::create_dir_all(dir.join("wlan0/wireless")).unwrap();
        fs::create_dir_all(dir.join("wlp2s0/phy80211")).unwrap();
        let of = |routes: &str| {
            let head = "Iface\tDestination\tGateway\tFlags\n";
            default_route(&format!("{head}{routes}"), &dir)
        };
        assert_eq!(of(""), None);
        assert_eq!(
            of("enp3s0\t0001A8C0\t00000000\t0001\n"),
            None,
            "only its own network"
        );
        for name in ["wlan0", "wlp2s0"] {
            let route = format!("{name}\t00000000\t0101A8C0\t0003\n");
            assert_eq!(of(&route), Some(Network::Wifi(None)), "{name}");
        }
        assert_eq!(
            of("wlan0\t00000000\t0101A8C0\t0003\nenp3s0\t00000000\t0101A8C0\t0003\n"),
            Some(Network::Wired),
            "a cable wins"
        );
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
        // full and plugged in, and the battery says that it is discharging
        supply(&dir, "BAT0", &[("status", "Discharging")]);
        assert!(!battery(&dir).unwrap().charging);
        supply(&dir, "AC", &[("online", "1")]);
        assert!(battery(&dir).unwrap().charging);
        fs::remove_dir_all(dir).unwrap();
    }
}
