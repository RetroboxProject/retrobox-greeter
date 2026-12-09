//! Whether logind says a suspend is under way: its `PreparingForSleep` property, kept up to date
//! from the `PrepareForSleep` signal. The lock screen asks every loop (a flag in memory), and
//! `Driver::set_sleeping` does what that means: nothing is lit, and nothing pressed counts, from the
//! moment the console starts to go to sleep until it is awake again.
//!
//! The system bus is open to every user for this (the greeter of LightDM runs as `lightdm`). Where
//! there is no bus, or no logind, it is never true and the lock screen is as it was.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, OnceLock,
};
use zbus::blocking::{Connection, Proxy};

const LOGIN1: &str = "org.freedesktop.login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";

static PREPARING: OnceLock<Arc<AtomicBool>> = OnceLock::new();

/// Is a suspend under way? The first call connects to logind (and reads where it stands); the
/// answers after it cost an atomic load.
pub fn preparing() -> bool {
    PREPARING.get_or_init(start).load(Ordering::SeqCst)
}

fn start() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    if let Err(e) = watch(&flag) {
        eprintln!("retrobox-greeter: logind: {e}: a suspend is not told apart from other times");
    }
    flag
}

fn watch(flag: &Arc<AtomicBool>) -> Result<(), String> {
    let conn = Connection::system().map_err(|e| format!("system bus: {e}"))?;
    let manager = Proxy::new(&conn, LOGIN1, "/org/freedesktop/login1", MANAGER).map_err(|e| e.to_string())?;
    // Subscribed before the property is read, so that no signal slips between the two.
    let signals = manager.receive_signal("PrepareForSleep").map_err(|e| e.to_string())?;
    if let Ok(now) = manager.get_property::<bool>("PreparingForSleep") {
        flag.store(now, Ordering::SeqCst);
    }
    let flag = Arc::clone(flag);
    std::thread::Builder::new()
        .name("sleep-watch".into())
        .spawn(move || {
            let _conn = conn; // the signals only come while the connection lives
            for msg in signals {
                if let Ok(going) = msg.body().deserialize::<bool>() {
                    flag.store(going, Ordering::SeqCst);
                }
            }
            // The bus went away: not a suspend to wait for.
            flag.store(false, Ordering::SeqCst);
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Suspends the system (`systemctl suspend`, or `loginctl suspend`), without waiting for it: what
/// the greeter does when its screen goes off (`suspend_on_screen_off`). logind lets the active
/// session of the console do it, LightDM's greeter included.
pub fn suspend() {
    use std::process::{Command, Stdio};
    for (bin, arg) in [("systemctl", "suspend"), ("loginctl", "suspend")] {
        let spawned = Command::new(bin).arg(arg).stdin(Stdio::null()).stdout(Stdio::null()).spawn();
        if let Ok(mut child) = spawned {
            eprintln!("retrobox-greeter: screen off: {bin} {arg}");
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return;
        }
    }
    eprintln!("retrobox-greeter: screen off: neither systemctl nor loginctl found, not suspending");
}
