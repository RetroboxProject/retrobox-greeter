//! retrobox-power-manager: the screen and the lock screen of a Retrobox session.
//!
//! Runs inside the user's session (Openbox's session.d, `/etc/xdg/autostart`, or labwc's
//! autostart), under X11 or Wayland, with or without LightDM:
//!
//! - **Before a suspend** it puts the lock screen up and lets the suspend go on once it is on
//!   screen: it covers the second or two the kernel takes to suspend, and it is what the resume
//!   shows (`lock_on_suspend`). It holds a logind delay inhibitor for that. The lock screen
//!   (`lock_with`) is LightDM's greeter on its own VT in a session LightDM started, else
//!   `retrobox-greeter --session` drawn in the session itself. The lock screen takes its time, so
//!   the moment the suspend is announced the screen goes off, the sound goes off and the gamepads
//!   are held; the resume puts them back (the lock screen, which asks logind too, lights nothing
//!   and counts no press meanwhile).
//! - **After `screen_off` minutes without input** it turns the screen off (the backlight, X's
//!   DPMS or `wlopm`); the first input turns it on.
//! - **After `idle_lock` seconds without input** it locks.
//! - Neither counts while an `idle` inhibitor of the user is held in logind (retrobox-core holds
//!   one while a game runs) or through org.freedesktop.ScreenSaver, which it serves on the
//!   session bus when no desktop does (video players, browsers).
//! - `loginctl lock-session` locks and, with the in-session lock screen, `loginctl
//!   unlock-session` unlocks; it keeps logind's `LockedHint` (in-session lock screen) and
//!   `IdleHint` of the session up to date.
//!
//! Input is every device in /dev/input (keyboards, mice, touchscreens, gamepads; the user must be
//! in `input`), and X's idle time under X11.
//!
//! `retrobox-power-manager --now` locks right away. `--status` prints what it sees every second.

mod audio;
mod idle;
mod logic;
mod screen;
mod screensaver;
mod sources;

use greeter_ui::{activity::Activity, config::LockWith, pads::Pads, session_lock, Config};
use idle::{idle_inhibited, IdleWatch, Inhibitor, Sample, Screen, ScreenOffWatch};
use audio::Muter;
use logic::{Backend, Locker};
use screen::Blanker;
use screensaver::Shared;
use sources::{shortest, XIdle};
use std::{
    io::{BufRead, BufReader},
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, MutexGuard,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::{ObjectPath, OwnedFd, OwnedObjectPath},
};

const USAGE: &str = "usage: retrobox-power-manager [--now | --status] [--config FILE]\n  (no argument)  lock before suspends and when idle, turn the screen off when idle\n  --now          put the lock screen up now and exit\n  --status       print what it sees every second (changes nothing)";

const ME: &str = "retrobox-power-manager";
const LOGIN1: &str = "org.freedesktop.login1";
const LOGIN1_MANAGER: &str = "org.freedesktop.login1.Manager";
const LOGIN1_SESSION: &str = "org.freedesktop.login1.Session";
const DM: &str = "org.freedesktop.DisplayManager";
/// How long a suspend waits for the lock screen to be on screen: the in-session one is up in a
/// fraction of a second, LightDM's greeter takes seconds (an X server on another VT). The drop-in
/// the package installs (50-retrobox-power-manager.conf) gives logind's InhibitDelayMaxSec a little
/// more than the longer one.
const PATIENCE_SESSION: Duration = Duration::from_secs(2);
const PATIENCE_GREETER: Duration = Duration::from_secs(5);

/// Which lock screen, once `lock_with` is resolved against where it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Mode {
    /// LightDM's greeter: its `Lock` on this D-Bus object (a session's, else the seat's).
    Greeter { path: String, iface: &'static str },
    /// `retrobox-greeter --session`.
    Session,
}

impl Mode {
    /// LightDM puts XDG_SESSION_PATH / XDG_SEAT_PATH in the environment of the sessions it starts,
    /// and only there.
    fn resolve(lock_with: LockWith) -> Self {
        let env = |k| std::env::var(k).ok().filter(|v: &String| !v.is_empty());
        let target = env("XDG_SESSION_PATH")
            .map(|p| (p, "org.freedesktop.DisplayManager.Session"))
            .or_else(|| env("XDG_SEAT_PATH").map(|p| (p, "org.freedesktop.DisplayManager.Seat")));
        match (lock_with, target) {
            (LockWith::Session, _) => Mode::Session,
            (_, Some((path, iface))) => Mode::Greeter { path, iface },
            (LockWith::Greeter, None) => {
                eprintln!("{ME}: lock_with = greeter, but this session was not started by LightDM (no XDG_SESSION_PATH): the lock screen is drawn in the session");
                Mode::Session
            }
            (LockWith::Auto, None) => Mode::Session,
        }
    }

    fn patience(&self) -> Duration {
        match self {
            Mode::Greeter { .. } => PATIENCE_GREETER,
            Mode::Session => PATIENCE_SESSION,
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Mode::Greeter { .. } => "LightDM's greeter",
            Mode::Session => "in the session",
        }
    }
}

/// Is the session locked? The in-session lock screen is up, or (greeter mode) LightDM's greeter
/// has the screen: our session is not the active one.
fn is_locked(mode: &Mode, logind: Option<&Logind>) -> bool {
    session_lock::is_locked() || (matches!(mode, Mode::Greeter { .. }) && !logind.is_none_or(Logind::active))
}

/// logind, on the system bus.
#[derive(Clone)]
struct Logind {
    conn: Connection,
    /// Our session, when logind knows it (it does not for a process started from cron, say).
    session: Option<OwnedObjectPath>,
}

impl Logind {
    fn connect() -> Result<Self, String> {
        let conn = Connection::system().map_err(|e| format!("system bus: {e}"))?;
        let manager = Proxy::new(&conn, LOGIN1, "/org/freedesktop/login1", LOGIN1_MANAGER).map_err(|e| e.to_string())?;
        // By PID rather than XDG_SESSION_ID: it is also right when started by hand from ssh/tty.
        let session = match manager.call::<_, _, OwnedObjectPath>("GetSessionByPID", &(std::process::id())) {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!("{ME}: logind does not know this process' session ({e}): no lock-session, no hints");
                None
            }
        };
        Ok(Self { conn, session })
    }

    fn manager(&self) -> Result<Proxy<'_>, String> {
        Proxy::new(&self.conn, LOGIN1, "/org/freedesktop/login1", LOGIN1_MANAGER).map_err(|e| e.to_string())
    }

    fn session(&self) -> Option<Proxy<'_>> {
        let path = self.session.as_ref()?;
        Proxy::new(&self.conn, LOGIN1, ObjectPath::from(path), LOGIN1_SESSION).ok()
    }

    /// Is an `idle` inhibitor of this user held (retrobox-core's, while a game runs)?
    fn idle_inhibited(&self, uid: u32) -> Result<bool, String> {
        let list: Vec<Inhibitor> = self.manager()?.call("ListInhibitors", &()).map_err(|e| e.to_string())?;
        Ok(idle_inhibited(&list, uid, std::process::id()))
    }

    /// Our session is the one on screen (not another VT, not LightDM's greeter). Unknown: yes.
    fn active(&self) -> bool {
        self.session().is_none_or(|p| p.get_property::<bool>("Active").unwrap_or(true))
    }

    fn hint(&self, method: &str, value: bool) {
        if let Some(p) = self.session() {
            if let Err(e) = p.call::<_, _, ()>(method, &(value)) {
                eprintln!("{ME}: {method}: {e}");
            }
        }
    }
}

/// The gamepads held (EVIOCGRAB) from the start of a suspend to the resume, so that what is pressed
/// while the console goes dark does nothing in the session behind: the lock screen takes them
/// itself once it is up, and takes them from here when this lets go. Dropping it lets go. It lets
/// go by itself after `MAX_BLOCK` of time awake too: a resume that is never told of must not leave
/// the console deaf.
struct InputBlock {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

const MAX_BLOCK: Duration = Duration::from_secs(30);

impl InputBlock {
    fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = thread::Builder::new()
            .name("input-block".into())
            .spawn(move || {
                let mut pads = Pads::new(true);
                let start = Instant::now();
                while !flag.load(Ordering::SeqCst) && start.elapsed() < MAX_BLOCK {
                    let _ = pads.poll(); // finds them, takes them, and reads what comes (nobody is told)
                    thread::sleep(Duration::from_millis(50));
                }
            })
            .ok();
        Self { stop, thread }
    }
}

impl Drop for InputBlock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Puts the lock screen up: `retrobox-greeter --session`, or LightDM's greeter.
struct Spawner {
    logind: Option<Logind>,
    mode: Mode,
    greeter: PathBuf,
    config: Option<PathBuf>,
    /// The session's sound, off as the lock screen comes up (the daemon's; not `--now`'s).
    muter: Option<Arc<Mutex<Muter>>>,
    /// The screen, turned off at once when a suspend is announced (the daemon's; not `--now`'s).
    blank: Option<Blanker>,
    /// The pads held while the console goes to sleep.
    block: Option<InputBlock>,
}

impl Spawner {
    fn new(logind: Option<Logind>, mode: Mode, config: Option<PathBuf>) -> Self {
        Self { logind, mode, greeter: greeter_path(), config, muter: None, blank: None, block: None }
    }

    /// LightDM's `Lock`, then wait until our session stops being the active one: the greeter is up.
    fn lock_greeter(&self, path: &str, iface: &str, wait: Duration) -> Result<bool, String> {
        let logind = self.logind.as_ref().ok_or("no logind: cannot tell when the greeter is up")?;
        let dm = Proxy::new(&logind.conn, DM, path, iface).map_err(|e| e.to_string())?;
        dm.call::<_, _, ()>("Lock", &()).map_err(|e| format!("LightDM Lock: {e}"))?;
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            if !logind.active() {
                return Ok(true);
            }
            thread::sleep(Duration::from_millis(50));
        }
        Ok(false)
    }
}

/// `RETROBOX_GREETER`, else next to this program, else from the PATH.
fn greeter_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RETROBOX_GREETER") {
        return p.into();
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("retrobox-greeter")))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("retrobox-greeter"))
}

impl Backend for Spawner {
    type Inhibitor = OwnedFd;

    fn inhibit(&mut self) -> Result<OwnedFd, String> {
        let logind = self.logind.as_ref().ok_or("no logind")?;
        logind
            .manager()?
            .call("Inhibit", &("sleep", "Retrobox", "Put the lock screen up before suspending", "delay"))
            .map_err(|e| e.to_string())
    }

    fn locked(&mut self) -> bool {
        is_locked(&self.mode, self.logind.as_ref())
    }

    fn going_to_sleep(&mut self) {
        // The lock screen takes its time (seconds with LightDM's greeter): meanwhile the screen is
        // dark, the sound is off and the pads do nothing, as soon as the suspend is announced.
        // The quickest first: the screen is a write to sysfs.
        if let Some(b) = self.blank.as_mut() {
            b.off();
        }
        if self.block.is_none() && self.muter.is_some() {
            self.block = Some(InputBlock::start());
        }
        if let Some(m) = &self.muter {
            m.lock().unwrap_or_else(|e| e.into_inner()).mute();
        }
    }

    fn awake(&mut self) {
        self.block = None;
        if let Some(b) = self.blank.as_mut() {
            b.on();
        }
    }

    fn lock(&mut self, wait: Duration) -> Result<bool, String> {
        // At once, not at the next look of the idle loop: a suspend follows within a second.
        if let Some(m) = &self.muter {
            m.lock().unwrap_or_else(|e| e.into_inner()).mute();
        }
        if let Mode::Greeter { path, iface } = &self.mode {
            return self.lock_greeter(path, iface, wait);
        }
        let mut cmd = Command::new(&self.greeter);
        cmd.arg("--session").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        if let Some(c) = &self.config {
            cmd.arg("--config").arg(c);
        }
        // Its own process group: a Ctrl+C meant for `--now` in a terminal does not unlock.
        cmd.process_group(0);
        let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", self.greeter.display()))?;
        let out = child.stdout.take().ok_or("no stdout")?;
        let (tx, rx) = mpsc::channel();
        // Reads what it says, and reaps it when it ends.
        let _ = thread::Builder::new().name("lock-screen".into()).spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
            let _ = child.wait();
        });
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(line) if line == "ready" => return Ok(true),
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => return Ok(false),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err("the lock screen ended at once (see its messages above)".into()),
            }
        }
    }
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
                Some(f) => config = Some(PathBuf::from(f)),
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
    if status {
        return watch_status(&cfg);
    }
    if now {
        let mode = Mode::resolve(cfg.lock_with);
        let logind = if matches!(mode, Mode::Greeter { .. }) { Logind::connect().ok() } else { None };
        let patience = mode.patience();
        let mut l = Locker::new(Spawner::new(logind, mode, config), false, patience);
        return match l.lock_now() {
            Ok(_) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{ME}: {e}");
                ExitCode::from(1)
            }
        };
    }
    if !cfg.lock_on_suspend && cfg.idle_lock == 0 && cfg.screen_off == 0 && std::env::var_os("RETROBOX_SCREEN_OFF_SECONDS").is_none() {
        eprintln!("{ME}: lock_on_suspend = no, idle_lock = 0 and screen_off = 0: nothing to do");
        return ExitCode::SUCCESS;
    }
    run(&cfg, config.as_deref())
}

fn run(cfg: &Config, config: Option<&Path>) -> ExitCode {
    let logind = match Logind::connect() {
        Ok(l) => Some(l),
        Err(e) => {
            eprintln!("{ME}: {e}: no lock before suspends, and games' idle inhibitors are not seen");
            None
        }
    };

    // Subscribe before taking the inhibitor, so no suspend slips between the two.
    let sleep = if cfg.lock_on_suspend {
        logind.as_ref().and_then(|l| l.manager().ok()?.receive_signal("PrepareForSleep").ok())
    } else {
        None
    };
    let mut mode = Mode::resolve(cfg.lock_with);
    if matches!(mode, Mode::Greeter { .. }) && logind.is_none() {
        eprintln!("{ME}: without logind the greeter cannot be watched: the lock screen is drawn in the session");
        mode = Mode::Session;
    }
    let patience = mode.patience();
    let how = match mode {
        Mode::Greeter { .. } => audio::How::SuspendOutputs,
        Mode::Session => audio::How::MuteStreams,
    };
    let muter = Arc::new(Mutex::new(Muter::new(how, cfg.lock_mutes)));
    let mut spawner = Spawner::new(logind.clone(), mode.clone(), config.map(Path::to_path_buf));
    spawner.muter = Some(muter.clone());
    spawner.blank = Some(Blanker::new());
    let mut l = Locker::new(spawner, sleep.is_some(), patience);
    l.start();
    let locker = Arc::new(Mutex::new(l));

    if let Some(sleep) = sleep {
        let locker = locker.clone();
        spawn("sleep", move || {
            for msg in sleep {
                match msg.body().deserialize::<bool>() {
                    Ok(going) => grab(&locker).prepare_for_sleep(going),
                    Err(e) => eprintln!("{ME}: odd PrepareForSleep: {e}"),
                }
            }
        });
    }

    // `loginctl lock-session` / `unlock-session`.
    if let Some(session) = logind.as_ref().and_then(Logind::session) {
        if let Ok(sig) = session.receive_signal("Lock") {
            let locker = locker.clone();
            spawn("lock-signal", move || {
                for _ in sig {
                    eprintln!("{ME}: logind asked to lock the session");
                    log_lock(grab(&locker).lock_now());
                }
            });
        }
        if let (Ok(sig), Mode::Session) = (session.receive_signal("Unlock"), &mode) {
            let _ = thread::Builder::new().name("unlock-signal".into()).spawn(move || {
                for _ in sig {
                    eprintln!("{ME}: logind asked to unlock the session");
                    unlock();
                }
            });
        }
    }

    // org.freedesktop.ScreenSaver, for video players and browsers.
    let shared = Arc::new(Shared::default());
    let _screensaver = {
        let locker = locker.clone();
        let (m, l) = (mode.clone(), logind.clone());
        screensaver::serve(
            shared.clone(),
            move || {
                log_lock(grab(&locker).lock_now());
                true
            },
            move || is_locked(&m, l.as_ref()),
        )
    };

    eprintln!(
        "{ME}: waiting (lock screen: {}, lock on suspend: {}, idle lock: {}, screen off: {})",
        mode.name(),
        if grab(&locker).holds_suspend() { "on" } else { "off" },
        if cfg.idle_lock > 0 { format!("{} s", cfg.idle_lock) } else { "off".into() },
        if cfg.screen_off > 0 { format!("{} min", cfg.screen_off) } else { "off".into() },
    );
    idle_loop(cfg, &mode, logind.as_ref(), &locker, &shared, &muter);
    ExitCode::SUCCESS
}

/// Stops the lock screen that is up (`loginctl unlock-session`): it exits as unlocked.
fn unlock() {
    if let Some(pid) = session_lock::holder() {
        let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGTERM);
    }
}

/// A watcher that ends is the end of the program: the bus went away, and a lock that silently
/// stopped working is worse than one that is restarted with the session.
fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    let n = name.to_string();
    let _ = thread::Builder::new().name(name.into()).spawn(move || {
        f();
        eprintln!("{ME}: the {n} watcher ended (the system bus closed)");
        std::process::exit(1);
    });
}

fn grab(locker: &Arc<Mutex<Locker<Spawner>>>) -> MutexGuard<'_, Locker<Spawner>> {
    locker.lock().unwrap_or_else(|e| e.into_inner())
}

fn log_lock(r: Result<bool, String>) {
    if let Err(e) = r {
        eprintln!("{ME}: cannot lock: {e}");
    }
}

fn own_uid() -> u32 {
    std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(u32::MAX)
}

fn idle_loop(cfg: &Config, mode: &Mode, logind: Option<&Logind>, locker: &Arc<Mutex<Locker<Spawner>>>, shared: &Shared, muter: &Mutex<Muter>) {
    let start = Instant::now();
    let uid = own_uid();
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|d| !d.is_empty());
    let x = if wayland { None } else { XIdle::connect() };
    let mut input = Activity::new(start);
    let mut lock_watch = IdleWatch::new(Duration::from_secs(u64::from(cfg.idle_lock)), start);
    // RETROBOX_SCREEN_OFF_SECONDS: the same in seconds, for the tests.
    let screen_off = std::env::var("RETROBOX_SCREEN_OFF_SECONDS").ok().and_then(|v| v.parse().ok()).unwrap_or(u64::from(cfg.screen_off) * 60);
    let mut screen_watch = ScreenOffWatch::new(Duration::from_secs(screen_off), start);
    let mut blanker = Blanker::new();
    let mut was_locked = false;
    let mut warned = false;
    loop {
        thread::sleep(if screen_watch.dark() { Duration::from_millis(150) } else { Duration::from_secs(1) });
        let now = Instant::now();

        // The session's sound: off while any lock screen is up (a stream started meanwhile too).
        muter.lock().unwrap_or_else(|e| e.into_inner()).follow(is_locked(mode, logind));
        // LockedHint is ours to keep only for our own lock screen: LightDM's greeter has its session.
        let locked = session_lock::is_locked();
        if locked != was_locked {
            if let Some(l) = logind {
                l.hint("SetLockedHint", locked);
            }
            *shared.locked_since.lock().unwrap_or_else(|e| e.into_inner()) = locked.then_some(now);
            if !locked {
                // Unlocked: the idle time starts here (the lock screen had the pads to itself).
                input.touch(now);
            }
            was_locked = locked;
        }
        if shared.take_activity() {
            input.touch(now);
        }

        let devices = input.idle(now);
        if devices.is_none() && !warned {
            eprintln!("{ME}: cannot read /dev/input (is the user in the `input` group?): the gamepads are not seen, so the screen is never turned off and the idle lock is off");
            warned = true;
        }
        // Someone is using the gamepads (or anything X does not see): X's own screen saver and DPMS
        // timers must not black the screen out under them, so it counts as input to X too.
        if let (Some(d), Some(x)) = (devices, x.as_ref()) {
            if d < Duration::from_secs(2) && x.idle().is_some_and(|xi| xi > Duration::from_secs(5)) {
                x.reset();
            }
        }
        // The pads must be readable: else someone playing with one would be taken for idleness.
        let Some(idle) = devices.and_then(|d| shortest(x.as_ref().and_then(XIdle::idle), Some(d))) else {
            continue;
        };
        let inhibited = shared.inhibited()
            || logind.map_or(Ok(false), |l| l.idle_inhibited(uid)).unwrap_or_else(|e| {
                eprintln!("{ME}: cannot list the inhibitors ({e}): leaving the screen alone");
                true
            });
        let on_screen = !is_locked(mode, logind) && logind.is_none_or(Logind::active);
        let sample = Sample { idle, inhibited, on_screen };

        match screen_watch.tick(sample, now) {
            Some(Screen::Off) => {
                eprintln!("{ME}: idle for {} s: the screen goes off", idle.as_secs());
                if !blanker.off() {
                    eprintln!("{ME}: no way to turn the screen off (no writable backlight, no DPMS, no wlopm)");
                }
                if let Some(l) = logind {
                    l.hint("SetIdleHint", true);
                }
            }
            Some(Screen::On) => {
                blanker.on();
                if let Some(l) = logind {
                    l.hint("SetIdleHint", false);
                }
            }
            None => {}
        }
        if lock_watch.tick(sample, now) {
            eprintln!("{ME}: idle for {} s: locking", idle.as_secs());
            log_lock(grab(locker).lock_now());
        }
    }
}

/// `--status`: what it sees, every second. It changes nothing.
fn watch_status(cfg: &Config) -> ExitCode {
    let start = Instant::now();
    let uid = own_uid();
    let x = XIdle::connect();
    let mut input = Activity::new(start);
    let logind = Logind::connect().ok();
    let mode = Mode::resolve(cfg.lock_with);
    println!(
        "idle_lock = {} s, screen_off = {} min, lock_on_suspend = {}, lock screen: {} ({})",
        cfg.idle_lock,
        cfg.screen_off,
        cfg.lock_on_suspend,
        mode.name(),
        match &mode {
            Mode::Greeter { path, .. } => path.clone(),
            Mode::Session => greeter_path().display().to_string(),
        }
    );
    loop {
        let now = Instant::now();
        let secs = |d: Option<Duration>| d.map_or("?".to_string(), |d| format!("{:.1}s", d.as_secs_f32()));
        let devices = input.idle(now);
        let inhibited = logind.as_ref().map_or("? (no system bus)".to_string(), |l| match l.idle_inhibited(uid) {
            Ok(b) => b.to_string(),
            Err(e) => format!("? ({e})"),
        });
        println!(
            "x={} input={} ({} devices{}) idle_inhibitor={} active={} locked={}",
            secs(x.as_ref().and_then(XIdle::idle)),
            secs(devices),
            input.devices(),
            if devices.is_none() { ", /dev/input NOT readable" } else { "" },
            inhibited,
            logind.as_ref().is_none_or(Logind::active),
            is_locked(&mode, logind.as_ref()),
        );
        thread::sleep(Duration::from_secs(1));
    }
}

fn usage(why: &str) -> ExitCode {
    eprintln!("{ME}: {why}\n{USAGE}");
    ExitCode::from(2)
}
