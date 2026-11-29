//! retrobox-greeter: press A (or Start) to continue.
//!
//! `--png FILE` renders one frame and exits; `--demo` opens a window (Enter/Space,
//! or A/Start on a gamepad, confirm; Esc quits). Started by LightDM (its pipe fds are in the
//! environment) it runs fullscreen and, on confirm, logs the user in without a password.

mod input;
mod lightdm;
mod x11;

use greeter_ui::{Battery, Config, Net, Renderer, Status, View};
use x11::{Confirm, Opts};
use std::{fs, path::PathBuf, process::ExitCode};

const USAGE: &str = "usage: retrobox-greeter (--demo [--fullscreen] | --png FILE [--preview]) [--locked] [--error TEXT] [--size WxH] [--config FILE]";

struct Args {
    png: Option<PathBuf>,
    demo: bool,
    fullscreen: bool,
    preview: bool,
    /// Draw the lock-screen variant (LightDM says so itself with its `lock-screen` hint).
    locked: bool,
    /// Show this error line, to see how it looks.
    error: Option<String>,
    size: (u32, u32),
    config: Option<PathBuf>,
}

fn parse(under_lightdm: bool) -> Result<Args, String> {
    let mut a = Args { png: None, demo: false, fullscreen: false, preview: false, locked: false, error: None, size: (1280, 720), config: None };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--png" => a.png = Some(it.next().ok_or("--png needs a file")?.into()),
            "--demo" => a.demo = true,
            "--fullscreen" => a.fullscreen = true,
            "--preview" => a.preview = true,
            "--locked" => a.locked = true,
            "--error" => a.error = Some(it.next().ok_or("--error needs a text")?),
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
    if a.png.is_none() && !a.demo && !under_lightdm {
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
    let mut renderer = match Renderer::new(&cfg.font) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("retrobox-greeter: {e}");
            return ExitCode::from(1);
        }
    };

    if let Some(path) = &args.png {
        let mut st = Status::read(&cfg.clock_format, &cfg.language());
        if args.preview {
            // Fixed icons for design work on a machine without battery or Wi-Fi.
            st.battery = Some(Battery { percent: 87, charging: false });
            st.net = Net::Wifi;
        }
        let view = View { locked: args.locked, error: args.error.as_deref() };
        let pix = renderer.render(args.size.0, args.size.1, &cfg, &st, view, 0.6);
        if let Err(e) = pix.save_png(path) {
            eprintln!("retrobox-greeter: {}: {e}", path.display());
            return ExitCode::from(1);
        }
        return ExitCode::SUCCESS;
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
    };

    // A / Start / Enter. Under LightDM a failure keeps the greeter on screen with a message
    // instead of exiting: an exiting greeter leaves the daemon restarting it or giving up.
    let mut on_confirm = || -> Confirm {
        let Some(d) = daemon.as_mut() else {
            println!("unlock");
            return Confirm::Done;
        };
        let passwd = fs::read_to_string("/etc/passwd").unwrap_or_default();
        let Some(user) = lightdm::pick_user(&cfg.user, &d.hints, &passwd) else {
            let msg = if lang == "es" { "No hay cuenta: pon `user =` en greeter.ini" } else { "No account to log in: set `user =` in greeter.ini" };
            eprintln!("retrobox-greeter: no user to log in: set `user =` in greeter.ini");
            return Confirm::Retry(msg.into());
        };
        eprintln!("lightdm: {} {user}", if locked { "unlocking" } else { "logging in" });
        match d.login(&user, &cfg.session) {
            Ok(()) => Confirm::Done,
            Err(e) if e.is_recoverable() => {
                eprintln!("retrobox-greeter: lightdm: {e}");
                Confirm::Retry(e.on_screen(&lang, &cfg.session, lightdm::session_exists(&cfg.session)))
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
