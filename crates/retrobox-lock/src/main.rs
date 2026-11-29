//! retrobox-lock: lock the screen when the system suspends.
//!
//! Runs inside the user's session (started by the session, or by `/etc/xdg/autostart`). It holds a
//! logind *delay* inhibitor on sleep; when the system is about to suspend it asks LightDM to lock
//! the session, waits for retrobox-greeter to be on screen, and lets the suspend go on. After the
//! resume the greeter is what you see, and A takes you back to the session that was open.
//!
//! `retrobox-lock --now` locks right away (the same as `dm-tool lock`, but for this session).

mod logic;

use greeter_ui::Config;
use logic::{Backend, Locker};
use std::{process::ExitCode, time::Duration};
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::{ObjectPath, OwnedFd, OwnedObjectPath},
};

const USAGE: &str = "usage: retrobox-lock [--now] [--config FILE]\n  (no argument)  wait for suspends and lock before them\n  --now          lock this session now and exit";

const LOGIN1: &str = "org.freedesktop.login1";
const LOGIN1_MANAGER: &str = "org.freedesktop.login1.Manager";
const LOGIN1_SESSION: &str = "org.freedesktop.login1.Session";
const DM: &str = "org.freedesktop.DisplayManager";
/// logind's default `InhibitDelayMaxSec`: it suspends after this whatever we do.
const PATIENCE: Duration = Duration::from_secs(5);

struct Dbus {
    conn: Connection,
    /// logind's object for our session.
    session: OwnedObjectPath,
}

impl Dbus {
    fn connect() -> Result<Self, String> {
        let conn = Connection::system().map_err(|e| format!("system bus: {e}"))?;
        let manager = Proxy::new(&conn, LOGIN1, "/org/freedesktop/login1", LOGIN1_MANAGER).map_err(|e| e.to_string())?;
        // By PID rather than XDG_SESSION_ID: it is also right when started by hand from ssh/tty.
        let session: OwnedObjectPath = manager
            .call("GetSessionByPID", &(std::process::id()))
            .map_err(|e| format!("logind does not know this process' session: {e}"))?;
        Ok(Self { conn, session })
    }

    fn manager(&self) -> Result<Proxy<'_>, String> {
        Proxy::new(&self.conn, LOGIN1, "/org/freedesktop/login1", LOGIN1_MANAGER).map_err(|e| e.to_string())
    }
}

impl Backend for Dbus {
    type Inhibitor = OwnedFd;

    fn inhibit(&mut self) -> Result<OwnedFd, String> {
        self.manager()?
            .call("Inhibit", &("sleep", "Retrobox", "Lock the screen before suspending", "delay"))
            .map_err(|e| e.to_string())
    }

    fn session_active(&mut self) -> Result<bool, String> {
        let p = Proxy::new(&self.conn, LOGIN1, ObjectPath::from(&self.session), LOGIN1_SESSION).map_err(|e| e.to_string())?;
        p.get_property::<bool>("Active").map_err(|e| e.to_string())
    }

    fn lock(&mut self) -> Result<(), String> {
        // LightDM puts these in the session's environment. The session one locks *this* session,
        // so the greeter gets `select-user`; the seat one is the fallback.
        let (path, iface) = match (std::env::var("XDG_SESSION_PATH"), std::env::var("XDG_SEAT_PATH")) {
            (Ok(p), _) if !p.is_empty() => (p, "org.freedesktop.DisplayManager.Session"),
            (_, Ok(p)) if !p.is_empty() => (p, "org.freedesktop.DisplayManager.Seat"),
            _ => return Err("XDG_SESSION_PATH / XDG_SEAT_PATH are not set: not a LightDM session".into()),
        };
        let p = Proxy::new(&self.conn, DM, path.as_str(), iface).map_err(|e| e.to_string())?;
        p.call::<_, _, ()>("Lock", &()).map_err(|e| format!("LightDM Lock: {e}"))
    }
}

fn main() -> ExitCode {
    let mut now = false;
    let mut config = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--now" => now = true,
            "--config" => match args.next() {
                Some(f) => config = Some(std::path::PathBuf::from(f)),
                None => return usage("--config needs a file"),
            },
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            other => return usage(&format!("unknown argument: {other}")),
        }
    }

    let cfg = Config::load(config.as_deref());
    let dbus = match Dbus::connect() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("retrobox-lock: {e}");
            return ExitCode::from(1);
        }
    };

    if now {
        // `--now` is explicit: it locks whatever `lock_on_suspend` says.
        let mut l = Locker::new(dbus, true, PATIENCE, Duration::from_millis(100));
        return match l.lock_now() {
            Ok(_) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("retrobox-lock: {e}");
                ExitCode::from(1)
            }
        };
    }

    if !cfg.lock_on_suspend {
        eprintln!("retrobox-lock: lock_on_suspend = no, nothing to do");
        return ExitCode::SUCCESS;
    }

    // Subscribe before taking the inhibitor, so no suspend slips between the two.
    let sleep = match dbus.manager().and_then(|m| m.receive_signal("PrepareForSleep").map_err(|e| e.to_string())) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("retrobox-lock: {e}");
            return ExitCode::from(1);
        }
    };
    let mut locker = Locker::new(dbus, true, PATIENCE, Duration::from_millis(100));
    locker.start();
    eprintln!("retrobox-lock: waiting for suspends");
    for msg in sleep {
        match msg.body().deserialize::<bool>() {
            Ok(going) => locker.prepare_for_sleep(going),
            Err(e) => eprintln!("retrobox-lock: odd PrepareForSleep: {e}"),
        }
    }
    eprintln!("retrobox-lock: the system bus closed");
    ExitCode::from(1)
}

fn usage(why: &str) -> ExitCode {
    eprintln!("retrobox-lock: {why}\n{USAGE}");
    ExitCode::from(2)
}
