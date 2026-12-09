//! retrobox-greeter: press A (or Start) to continue.
//!
//! `--png FILE` renders one frame and exits; `--demo` opens a window (Enter/Space,
//! or A/Start on a gamepad, confirm; Esc quits). Started by LightDM (its pipe fds are in the
//! environment) it runs fullscreen and, on confirm, logs the user in without a password.
//!
//! `--session` is the lock screen of the session it runs in, with no LightDM: a layer-shell
//! surface over everything under Wayland (`WAYLAND_DISPLAY`), an override-redirect window that
//! takes the keyboard and the pointer under X11. It prints `ready` once it is on screen and exits
//! with 0 when unlocked (or stopped). One at a time: with one already up it prints `ready` and
//! exits at once. retrobox-power-manager starts it.

mod keys;
mod lightdm;
mod outputs;
mod sleep;
mod wayland;
mod x11;

use greeter_ui::{clock::Clock, gesture::Swipe, Battery, Config, Info, Network, Renderer, Status, View};
use x11::{Confirm, Opts};
use std::{fs, path::PathBuf, process::ExitCode};

const USAGE: &str = "usage: retrobox-greeter (--session | --demo [--fullscreen] | --png FILE [--preview]) [--locked [--progress N] [--fade F] [--swipe X0,Y0,X1,Y1]] [--error TEXT] [--size WxH] [--config FILE]";

struct Args {
    png: Option<PathBuf>,
    demo: bool,
    /// Lock the session it runs in (no LightDM).
    session: bool,
    fullscreen: bool,
    preview: bool,
    /// Draw the lock-screen variant (LightDM says so itself with its `lock-screen` hint).
    locked: bool,
    /// Show this error line, to see how it looks.
    error: Option<String>,
    /// With `--png --locked`: presses already made (the dots), and how far the fade to black is.
    progress: u32,
    fade: f32,
    /// With `--png --locked`: a drag from (x0, y0) to (x1, y1), finger still down.
    swipe: Option<[i32; 4]>,
    size: (u32, u32),
    config: Option<PathBuf>,
}

fn parse(under_lightdm: bool) -> Result<Args, String> {
    let mut a = Args { png: None, demo: false, session: false, fullscreen: false, preview: false, locked: false, error: None, progress: 0, fade: 0.0, swipe: None, size: (1280, 720), config: None };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--png" => a.png = Some(it.next().ok_or("--png needs a file")?.into()),
            "--demo" => a.demo = true,
            "--session" => a.session = true,
            "--fullscreen" => a.fullscreen = true,
            "--preview" => a.preview = true,
            "--locked" => a.locked = true,
            "--error" => a.error = Some(it.next().ok_or("--error needs a text")?),
            "--progress" => a.progress = it.next().and_then(|v| v.parse().ok()).ok_or("--progress needs a number")?,
            "--fade" => a.fade = it.next().and_then(|v| v.parse().ok()).ok_or("--fade needs a number (0 to 1)")?,
            "--swipe" => {
                let v: Vec<i32> = it.next().unwrap_or_default().split(',').filter_map(|n| n.trim().parse().ok()).collect();
                a.swipe = Some(v.try_into().map_err(|_| "--swipe needs X0,Y0,X1,Y1")?);
            }
            "--config" => a.config = Some(it.next().ok_or("--config needs a file")?.into()),
            "--size" => {
                let v = it.next().ok_or("--size needs WxH")?;
                let (w, h) = v.split_once('x').ok_or("--size needs WxH")?;
                a.size = (
                    w.parse().map_err(|_| "bad width")?,
                    h.parse().map_err(|_| "bad height")?,
                );
            }
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if a.png.is_none() && !a.demo && !a.session && !under_lightdm {
        return Err(String::new());
    }
    Ok(a)
}

fn main() -> ExitCode {
    let under_lightdm = std::env::var_os("LIGHTDM_TO_SERVER_FD").is_some();
    let args = match parse(under_lightdm) {
        Ok(a) => a,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("retrobox-greeter: {e}");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let cfg = Config::load(args.config.as_deref());
    let mut renderer = match Renderer::new(&cfg, &wallpaper_homes(&cfg, under_lightdm)) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("retrobox-greeter: {e}");
            return ExitCode::from(1);
        }
    };

    if let Some(path) = &args.png {
        let (time, date) = Clock::new(&cfg.clock_format, &cfg.date_format, &cfg.locale()).now();
        let mut info = Info { time, date, status: Status::read() };
        if args.preview {
            // Fixed icons for design work on a machine without battery or Wi-Fi.
            info.status.battery = Some(Battery { percent: 87, charging: false });
            info.status.network = Some(Network::Wifi(Some(0.5)));
        }
        renderer.settle(args.size);
        let swipe = args.swipe.and_then(|[x0, y0, x1, y1]| {
            let mut g = Swipe::for_screen(args.size.0, args.size.1, cfg.swipe_distance);
            g.down(x0, y0);
            g.motion(x1, y1);
            g.view()
        });
        let view = View { locked: args.locked, error: args.error.as_deref(), progress: (args.progress, cfg.unlock_presses), fade: args.fade, swipe };
        let Some(pix) = renderer.render(args.size.0, args.size.1, &cfg, &info, view, 0.6) else {
            eprintln!("retrobox-greeter: bad size");
            return ExitCode::from(2);
        };
        if let Err(e) = pix.save_png(path) {
            eprintln!("retrobox-greeter: {}: {e}", path.display());
            return ExitCode::from(1);
        }
        return ExitCode::SUCCESS;
    }

    if args.session {
        return lock_session(&cfg, &mut renderer, args.size);
    }

    // Talk to the daemon first: a broken setup should fail before the screen goes up.
    let mut daemon = match lightdm::from_env() {
        None => None,
        Some(d) => match d.and_then(|mut d| d.connect().map(|()| d)) {
            Ok(d) => Some(d),
            Err(e) => {
                eprintln!("retrobox-greeter: lightdm: {e}");
                return ExitCode::from(1);
            }
        },
    };

    let lang = cfg.language();
    let locked = args.locked || daemon.as_ref().is_some_and(|d| d.hints.get("lock-screen").is_some_and(|v| v == "true"));
    let opts = Opts {
        fullscreen: args.fullscreen || daemon.is_some(),
        closable: daemon.is_none(),
        locked,
        error: args.error.clone(),
        // RETROBOX_GREETER_OWN_SERVER: the same without LightDM, for the tests.
        own_server: daemon.is_some() || std::env::var_os("RETROBOX_GREETER_OWN_SERVER").is_some(),
        session: false,
    };

    // A / Start / Enter. Under LightDM a failure keeps the greeter on screen with a message
    // instead of exiting: an exiting greeter leaves the daemon restarting it or giving up.
    let mut on_confirm = || -> Confirm {
        let Some(d) = daemon.as_mut() else {
            crate::x11::say("unlock");
            return Confirm::Done;
        };
        let passwd = fs::read_to_string("/etc/passwd").unwrap_or_default();
        let Some(user) = lightdm::pick_user(&cfg.user, &d.hints, &passwd) else {
            let msg = if lang == "es" { "No hay cuenta: pon `user =` en greeter.ini" } else { "No account to log in: set `user =` in greeter.ini" };
            eprintln!("retrobox-greeter: no user to log in: set `user =` in greeter.ini");
            return Confirm::Retry(msg.into());
        };
        let Some(session) = lightdm::pick_session(&cfg.session, lightdm::session_exists) else {
            let msg = if lang == "es" { "No hay sesión de Retrobox: instala retrobox-session-labwc o retrobox-session-openbox" } else { "No Retrobox session: install retrobox-session-labwc or retrobox-session-openbox" };
            eprintln!("retrobox-greeter: no session to start (neither retrobox-labwc nor retrobox-openbox is installed)");
            return Confirm::Retry(msg.into());
        };
        eprintln!("lightdm: {} {user}, session {session}", if locked { "unlocking" } else { "logging in" });
        match d.login(&user, &session) {
            Ok(()) => Confirm::Done,
            Err(e) if e.is_recoverable() => {
                eprintln!("retrobox-greeter: lightdm: {e}");
                Confirm::Retry(e.on_screen(&lang, &session, lightdm::session_exists(&session)))
            }
            Err(e) => Confirm::Abort(format!("lightdm: {e}")),
        }
    };

    match x11::run(&cfg, &mut renderer, args.size, opts, &mut on_confirm) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(10),
        Err(e) => {
            eprintln!("retrobox-greeter: {e}");
            ExitCode::from(1)
        }
    }
}

/// Whose `~/.local/share/retrobox/wallpapers` count: the greeter's own home (the user's, for the
/// in-session lock screen), and under LightDM (whose greeter runs as `lightdm`) the home of the
/// account it logs in, when the greeter may read it.
fn wallpaper_homes(cfg: &Config, under_lightdm: bool) -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from).into_iter().collect();
    if under_lightdm {
        let passwd = fs::read_to_string("/etc/passwd").unwrap_or_default();
        let user = lightdm::pick_user(&cfg.user, &Default::default(), &passwd);
        let home = user.and_then(|u| passwd.lines().map(|l| l.split(':').collect::<Vec<_>>()).find(|f| f.len() > 5 && f[0] == u).map(|f| PathBuf::from(f[5])));
        homes.extend(home.filter(|h| !homes.contains(h)));
    }
    homes
}

/// `--session`: the lock screen of this session, one at a time.
fn lock_session(cfg: &Config, renderer: &mut Renderer, size: (u32, u32)) -> ExitCode {
    let _held = match greeter_ui::session_lock::hold() {
        Ok(Some(h)) => h,
        Ok(None) => {
            eprintln!("retrobox-greeter: the session is already locked");
            x11::say_ready();
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("retrobox-greeter: {e}");
            return ExitCode::from(1);
        }
    };
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|d| !d.is_empty());
    let result = if wayland {
        wayland::run(cfg, renderer)
    } else {
        let opts = Opts { fullscreen: true, closable: false, locked: true, error: None, own_server: false, session: true };
        x11::run(cfg, renderer, size, opts, &mut || {
            crate::x11::say("unlock");
            Confirm::Done
        })
    };
    match result {
        // Unlocked, or stopped (`loginctl unlock-session` through the power manager): open either way.
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("retrobox-greeter: {e}");
            ExitCode::from(1)
        }
    }
}
