//! retrobox-lock: lock the screen when the system suspends.
//!
//! Runs inside the user's session (started by the session, or by `/etc/xdg/autostart`). It holds a
//! logind *delay* inhibitor on sleep; when the system is about to suspend it asks LightDM to lock
//! the session, waits for retrobox-greeter to be on screen, and lets the suspend go on. After the
//! resume the greeter is what you see, and A takes you back to the session that was open.
//!
//! It also locks, in the same way: when logind is asked to (`loginctl lock-session`), and after
//! `idle_lock` seconds without input while nothing holds an `idle` inhibitor, which is
//! EmulationStation only: retrobox-core holds one for as long as a game runs.
//!
//! `retrobox-lock --now` locks right away (the same as `dm-tool lock`, but for this session).
//! `retrobox-lock --status` prints what the idle lock sees, once a second, and locks nothing.

mod idle;
mod logic;
mod sources;

use greeter_ui::Config;
use idle::{idle_inhibited, IdleWatch, Inhibitor, Sample};
use logic::{lock_target, Backend, Locker};
use sources::{shortest, PadIdle, XIdle};
use std::{
    os::unix::fs::MetadataExt,
    process::ExitCode,
    sync::{Arc, Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::{ObjectPath, OwnedFd, OwnedObjectPath},
};

const USAGE: &str = "usage: retrobox-lock [--now | --status] [--config FILE]\n  (no argument)  lock before suspends, when logind asks, and when idle\n  --now          lock this session now and exit\n  --status       print what the idle lock sees every second (locks nothing)";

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

    /// Is an `idle` inhibitor of this user held (retrobox-core's, while a game runs)?
    fn idle_inhibited(&self, uid: u32) -> Result<bool, String> {
        let list: Vec<Inhibitor> = self.manager()?.call("ListInhibitors", &()).map_err(|e| e.to_string())?;
        Ok(idle_inhibited(&list, uid, std::process::id()))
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
        let (path, iface) = lock_target_from_env()?;
        let p = Proxy::new(&self.conn, DM, path.as_str(), iface).map_err(|e| e.to_string())?;
        p.call::<_, _, ()>("Lock", &()).map_err(|e| format!("LightDM Lock: {e}"))
    }
}

/// Where to ask LightDM to lock, from the environment it gave the session.
fn lock_target_from_env() -> Result<(String, &'static str), String> {
    lock_target(std::env::var("XDG_SESSION_PATH").ok().as_deref(), std::env::var("XDG_SEAT_PATH").ok().as_deref())
}

fn main() -> ExitCode {
    let mut now = false;
    let mut status = false;
    let mut config = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--now" => now = true,
            "--status" => status = true,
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
    if !now && !status && !cfg.lock_on_suspend && cfg.idle_lock == 0 {
        eprintln!("retrobox-lock: lock_on_suspend = no and idle_lock = 0, nothing to do");
        return ExitCode::SUCCESS;
    }
    // Waiting for suspends from a place that cannot lock would only look as if it worked.
    if status {
        return watch_status(&cfg);
    }
    if let Err(e) = lock_target_from_env() {
        eprintln!("retrobox-lock: {e}");
        return ExitCode::from(1);
    }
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

    // Subscribe before taking the inhibitor, so no suspend slips between the two.
    let sleep = match dbus.manager().and_then(|m| m.receive_signal("PrepareForSleep").map_err(|e| e.to_string())) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("retrobox-lock: {e}");
            return ExitCode::from(1);
        }
    };
    let conn = dbus.conn.clone();
    let session = dbus.session.clone();
    let mut l = Locker::new(dbus, cfg.lock_on_suspend, PATIENCE, Duration::from_millis(100));
    l.start();
    let locker = Arc::new(Mutex::new(l));

    // Suspends: lock first, then let go of the system.
    if cfg.lock_on_suspend {
        let locker = locker.clone();
        spawn("sleep", move || {
            for msg in sleep {
                match msg.body().deserialize::<bool>() {
                    Ok(going) => grab(&locker).prepare_for_sleep(going),
                    Err(e) => eprintln!("retrobox-lock: odd PrepareForSleep: {e}"),
                }
            }
        });
    }

    // `loginctl lock-session` (and anything else that asks logind to lock this session).
    {
        let locker = locker.clone();
        let sig = Proxy::new(&conn, LOGIN1, session.clone().into_inner(), LOGIN1_SESSION)
            .and_then(|p| p.receive_signal("Lock"));
        match sig {
            Ok(sig) => spawn("lock-signal", move || {
                for _ in sig {
                    eprintln!("retrobox-lock: logind asked to lock the session");
                    log_lock(grab(&locker).lock_now());
                }
            }),
            Err(e) => eprintln!("retrobox-lock: not listening for logind's Lock: {e}"),
        }
    }

    // Idle.
    if cfg.idle_lock > 0 {
        let locker = locker.clone();
        let timeout = Duration::from_secs(u64::from(cfg.idle_lock));
        spawn("idle", move || idle_loop(&conn, &session, &locker, timeout));
    }

    eprintln!(
        "retrobox-lock: waiting (suspend lock: {}, idle lock: {})",
        if cfg.lock_on_suspend { "on".to_string() } else { "off".to_string() },
        if cfg.idle_lock > 0 { format!("{} s", cfg.idle_lock) } else { "off".to_string() }
    );
    loop {
        thread::park();
    }
}

/// A watcher that ends is the end of the program: the bus went away, and a lock that silently
/// stopped working is worse than one that is restarted with the session.
fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    let n = name.to_string();
    let _ = thread::Builder::new().name(name.into()).spawn(move || {
        f();
        eprintln!("retrobox-lock: the {n} watcher ended (the system bus closed)");
        std::process::exit(1);
    });
}

fn grab(locker: &Arc<Mutex<Locker<Dbus>>>) -> MutexGuard<'_, Locker<Dbus>> {
    locker.lock().unwrap_or_else(|e| e.into_inner())
}

fn log_lock(r: Result<bool, String>) {
    if let Err(e) = r {
        eprintln!("retrobox-lock: cannot lock: {e}");
    }
}

fn own_uid() -> u32 {
    std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(u32::MAX)
}

/// Is our session the one on screen? Unknown counts as "no": better not to lock than to lock blind.
fn on_screen(conn: &Connection, session: &OwnedObjectPath) -> bool {
    Proxy::new(conn, LOGIN1, ObjectPath::from(session), LOGIN1_SESSION)
        .and_then(|p| p.get_property::<bool>("Active"))
        .unwrap_or(false)
}

fn idle_loop(conn: &Connection, session: &OwnedObjectPath, locker: &Arc<Mutex<Locker<Dbus>>>, timeout: Duration) {
    let start = Instant::now();
    let uid = own_uid();
    let x = XIdle::connect();
    if x.is_none() {
        eprintln!("retrobox-lock: no X display (or no MIT-SCREEN-SAVER): the keyboard and the mouse are not watched");
    }
    let mut pads = PadIdle::new(start);
    let mut watch = IdleWatch::new(timeout, start);
    let inhibitors = Dbus { conn: conn.clone(), session: session.clone() };
    let mut warned = false;
    loop {
        thread::sleep(Duration::from_secs(1));
        let now = Instant::now();
        let pad_idle = pads.idle(now);
        if pad_idle.is_none() && !warned {
            eprintln!("retrobox-lock: cannot read /dev/input (is the user in the `input` group?): the pads are not seen, so the idle lock is off");
            warned = true;
        }
        // The pads must be readable: else a game of menus played with one would be taken for idleness.
        let Some(idle) = pad_idle.and_then(|p| shortest(x.as_ref().and_then(XIdle::idle), Some(p))) else {
            continue;
        };
        let inhibited = inhibitors.idle_inhibited(uid).unwrap_or_else(|e| {
            eprintln!("retrobox-lock: cannot list the inhibitors ({e}): not locking");
            true
        });
        let sample = Sample { idle, inhibited, on_screen: on_screen(conn, session) };
        if watch.tick(sample, now) {
            eprintln!("retrobox-lock: idle for {} s: locking", idle.as_secs());
            log_lock(grab(locker).lock_now());
        }
    }
}

/// `--status`: what the idle lock sees, every second. It locks nothing and needs no LightDM.
fn watch_status(cfg: &Config) -> ExitCode {
    let start = Instant::now();
    let uid = own_uid();
    let x = XIdle::connect();
    let mut pads = PadIdle::new(start);
    let dbus = Dbus::connect().ok();
    println!("idle_lock = {} s{}", cfg.idle_lock, if cfg.idle_lock == 0 { " (off)" } else { "" });
    loop {
        let now = Instant::now();
        let secs = |d: Option<Duration>| d.map_or("?".to_string(), |d| format!("{:.1}s", d.as_secs_f32()));
        let pad_idle = pads.idle(now);
        let inhibited = dbus.as_ref().map(|d| d.idle_inhibited(uid));
        let on_screen = dbus.as_ref().map(|d| on_screen(&d.conn, &d.session));
        let shown = |r: Option<Result<bool, String>>| match r {
            Some(Ok(b)) => b.to_string(),
            Some(Err(e)) => format!("? ({e})"),
            None => "? (no system bus)".to_string(),
        };
        println!(
            "x={} pads={} ({} found{}) idle_inhibitor={} on_screen={}",
            secs(x.as_ref().and_then(XIdle::idle)),
            secs(pad_idle),
            pads.count(),
            if pad_idle.is_none() { ", /dev/input NOT readable" } else { "" },
            shown(inhibited),
            on_screen.map_or("? (no system bus)".to_string(), |b| b.to_string()),
        );
        thread::sleep(Duration::from_secs(1));
    }
}

fn usage(why: &str) -> ExitCode {
    eprintln!("retrobox-lock: {why}\n{USAGE}");
    ExitCode::from(2)
}
