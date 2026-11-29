//! retrobox-greeter: press A (or Start) to continue.
//!
//! For now only the screen exists: `--png FILE` renders one frame and exits,
//! `--demo` opens a window (Enter/Space = A, Esc = quit). LightDM and the
//! controller input come next.

mod x11;

use greeter_ui::{Battery, Config, Net, Renderer, Status};
use std::{path::PathBuf, process::ExitCode};

const USAGE: &str = "usage: retrobox-greeter (--demo [--fullscreen] | --png FILE [--preview]) [--size WxH] [--config FILE]";

struct Args {
    png: Option<PathBuf>,
    demo: bool,
    fullscreen: bool,
    preview: bool,
    size: (u32, u32),
    config: Option<PathBuf>,
}

fn parse() -> Result<Args, String> {
    let mut a = Args { png: None, demo: false, fullscreen: false, preview: false, size: (1280, 720), config: None };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--png" => a.png = Some(it.next().ok_or("--png needs a file")?.into()),
            "--demo" => a.demo = true,
            "--fullscreen" => a.fullscreen = true,
            "--preview" => a.preview = true,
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
    if a.png.is_none() && !a.demo {
        return Err(String::new());
    }
    Ok(a)
}

fn main() -> ExitCode {
    let args = match parse() {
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
        let pix = renderer.render(args.size.0, args.size.1, &cfg, &st, 0.6);
        if let Err(e) = pix.save_png(path) {
            eprintln!("retrobox-greeter: {}: {e}", path.display());
            return ExitCode::from(1);
        }
        return ExitCode::SUCCESS;
    }

    match x11::run(&cfg, &mut renderer, args.size, args.fullscreen) {
        Ok(true) => {
            println!("unlock");
            ExitCode::SUCCESS
        }
        Ok(false) => ExitCode::from(10),
        Err(e) => {
            eprintln!("retrobox-greeter: {e}");
            ExitCode::from(1)
        }
    }
}
