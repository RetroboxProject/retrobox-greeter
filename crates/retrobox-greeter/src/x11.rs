//! The X11 window. No window manager runs in a LightDM greeter, so the real
//! thing is an override-redirect window over the whole screen (`--fullscreen`);
//! without it, a normal window of the given size, to try it under Xephyr or a WM.

use crate::keys::{Keys, RawKey};
use greeter_ui::{
    backlight::Backlight,
    lock::{Effect, Fade, Input, LockUi},
    pads::{is_confirm, Pads},
    suspended_total, Config, Renderer, Status, View,
};
use std::{
    error::Error,
    time::{Duration, Instant},
};
use tiny_skia::Pixmap;
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::dpms::{ConnectionExt as _, DPMSMode},
    protocol::xproto::{
        AtomEnum, ConnectionExt, CreateGCAux, CreateWindowAux, EventMask, ImageFormat, ImageOrder,
        KeyButMask, PropMode, ScreenSaver, WindowClass,
    },
    protocol::Event,
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
    COPY_DEPTH_FROM_PARENT,
};

// evdev keycodes + 8, which is what every Xorg setup reports.
const KEY_ESC: u8 = 9;
const KEY_ENTER: u8 = 36;
const KEY_SPACE: u8 = 65;
const KEY_KP_ENTER: u8 = 104;

type Res<T> = Result<T, Box<dyn Error>>;

/// What happened when the user confirmed.
pub enum Confirm {
    /// Go ahead: `run` returns `Ok(true)`.
    Done,
    /// It did not work: stay on screen and show this, until the next try.
    Retry(String),
    /// Nothing can be done from here: `run` returns this as an error.
    Abort(String),
}

pub struct Opts {
    /// Override-redirect window over the whole screen.
    pub fullscreen: bool,
    /// Esc and the window's close button end the program. Off under LightDM: a greeter that
    /// exits only makes the daemon start another one.
    pub closable: bool,
    /// Draw it as a lock screen.
    pub locked: bool,
    /// Error to show from the start (`--error`, to see how it looks).
    pub error: Option<String>,
    /// The X server is the greeter's alone (LightDM's): X's own screen saver and DPMS timers are
    /// turned off on it (see `run`).
    pub own_server: bool,
    /// Locks the session it runs in (`--session`): the window takes the keyboard and the pointer
    /// and stays above everything, and `ready` is printed once the first frame is on screen.
    pub session: bool,
}

/// Ignore further confirms for this long after a failed try, so a held or mashed A does not
/// ask the daemon again and again.
const RETRY_PAUSE: Duration = Duration::from_millis(700);

/// Runs until `on_confirm` says `Done` (`Ok(true)`), or the window is closed (`Ok(false)`).
pub fn run(
    cfg: &Config,
    renderer: &mut Renderer,
    size: (u32, u32),
    opts: Opts,
    on_confirm: &mut dyn FnMut() -> Confirm,
) -> Res<bool> {
    let fullscreen = opts.fullscreen;
    let (conn, screen_num) = x11rb::connect(None)?;
    let setup = conn.setup();
    let screen = &setup.roots[screen_num];

    let fmt = setup
        .pixmap_formats
        .iter()
        .find(|f| f.depth == screen.root_depth)
        .ok_or("no pixmap format for the root depth")?;
    if fmt.bits_per_pixel != 32 || setup.image_byte_order != ImageOrder::LSB_FIRST {
        return Err("only 32 bpp little-endian TrueColor visuals are supported".into());
    }

    let (w, h) = if fullscreen {
        (u32::from(screen.width_in_pixels), u32::from(screen.height_in_pixels))
    } else {
        size
    };

    let win = conn.generate_id()?;
    let mut aux = CreateWindowAux::new()
        .background_pixel(screen.black_pixel)
        .event_mask(
            EventMask::EXPOSURE
                | EventMask::KEY_PRESS
                | EventMask::KEY_RELEASE
                | EventMask::BUTTON_PRESS
                | EventMask::BUTTON_RELEASE
                | EventMask::POINTER_MOTION
                | EventMask::STRUCTURE_NOTIFY
                | EventMask::VISIBILITY_CHANGE,
        );
    if fullscreen {
        aux = aux.override_redirect(1);
    }
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        win,
        screen.root,
        0,
        0,
        w as u16,
        h as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &aux,
    )?;
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, b"retrobox-greeter")?;

    let delete = conn.intern_atom(false, b"WM_DELETE_WINDOW")?.reply()?.atom;
    let protocols = conn.intern_atom(false, b"WM_PROTOCOLS")?.reply()?.atom;
    conn.change_property32(PropMode::REPLACE, win, protocols, AtomEnum::ATOM, &[delete])?;

    let gc = conn.generate_id()?;
    conn.create_gc(gc, win, &CreateGCAux::new())?;
    conn.map_window(win)?;
    if fullscreen {
        // No WM to give us the focus.
        conn.set_input_focus(x11rb::protocol::xproto::InputFocus::POINTER_ROOT, win, x11rb::CURRENT_TIME)?;
    }
    conn.flush()?;
    if opts.own_server {
        no_x_screen_saver(&conn);
    }

    let max_bytes = conn.maximum_request_bytes().saturating_sub(64);
    let pix = Pixmap::new(w, h).ok_or("bad size")?;
    let buf = vec![0u8; (w * h * 4) as usize];
    let win = Win { id: win, gc, depth: screen.root_depth, max_bytes, delete };

    // Whatever happens, the console is not left dark.
    let mut dark = Dark { screen: Backlight::new(), dpms: false };
    dark.screen.force_on(); // an earlier greeter may have died with it off
    greeter_ui::term::install();
    let result = event_loop(&conn, &win, cfg, renderer, opts, on_confirm, &mut dark, pix, buf);
    dark.wake(&conn);
    result
}

struct Win {
    id: u32,
    gc: u32,
    depth: u8,
    max_bytes: usize,
    delete: u32,
}

/// The screen turned off by the greeter: by the backlight if it can, else by DPMS.
struct Dark {
    screen: Backlight,
    dpms: bool,
}

impl Dark {
    fn blank(&mut self, conn: &RustConnection) {
        if !self.screen.off() {
            self.dpms = set_dpms(conn, true);
        }
    }

    fn wake(&mut self, conn: &RustConnection) {
        self.screen.on();
        if self.dpms {
            set_dpms(conn, false);
            self.dpms = false;
        }
    }
}

/// LightDM's X server is the greeter's alone: X's own screen saver (blanking after 10 minutes without
/// X input, by default) and DPMS timers are turned off on it. A gamepad is no input to X, so neither
/// would ever end: on the Switch the screen stayed black for good at the lock screen, with A doing
/// nothing that could be seen. The greeter turns the screen off itself (`lock_screen_off`).
fn no_x_screen_saver(conn: &RustConnection) {
    use x11rb::protocol::xproto::{Blanking, Exposures};
    let _ = conn.set_screen_saver(0, 0, Blanking::DEFAULT, Exposures::DEFAULT).map(|c| c.check());
    if conn.extension_information(x11rb::protocol::dpms::X11_EXTENSION_NAME).ok().flatten().is_some() {
        let _ = conn.dpms_set_timeouts(0, 0, 0).map(|c| c.check());
    }
    let _ = conn.flush();
}

/// Takes the keyboard and the pointer for the lock window. True when both are ours.
fn grab_input(conn: &RustConnection, win: u32) -> bool {
    use x11rb::protocol::xproto::{GrabMode, GrabStatus};
    let kb = conn
        .grab_keyboard(false, win, x11rb::CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)
        .ok()
        .and_then(|c| c.reply().ok())
        .is_some_and(|r| r.status == GrabStatus::SUCCESS);
    let mask = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION;
    let ptr = conn
        .grab_pointer(false, win, mask, GrabMode::ASYNC, GrabMode::ASYNC, win, x11rb::NONE, x11rb::CURRENT_TIME)
        .ok()
        .and_then(|c| c.reply().ok())
        .is_some_and(|r| r.status == GrabStatus::SUCCESS);
    if !(kb && ptr) {
        eprintln!("retrobox-greeter: the keyboard or the pointer is held by someone else: trying again");
    }
    kb && ptr
}

/// To the top of the stack, above whatever came up meanwhile.
fn raise(conn: &RustConnection, win: u32) {
    use x11rb::protocol::xproto::{ConfigureWindowAux, StackMode};
    let _ = conn.configure_window(win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
    let _ = conn.flush();
}

/// `ready` on stdout: the lock screen is on screen (the power manager lets the suspend go on).
pub fn say_ready() {
    say("ready");
}

/// A line on stdout. No one may be reading any more (`retrobox-power-manager --now` exits once the
/// lock screen is up): that is not an error, and above all not a panic.
pub fn say(line: &str) {
    use std::io::Write;
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// X's DPMS. The Switch's X driver ignores it, which is why the backlight comes first.
fn set_dpms(conn: &RustConnection, off: bool) -> bool {
    let level = if off { DPMSMode::OFF } else { DPMSMode::ON };
    let go = || -> Result<(), Box<dyn Error>> {
        conn.dpms_enable()?.check()?;
        conn.dpms_force_level(level)?.check()?;
        Ok(())
    };
    go().is_ok()
}

#[allow(clippy::too_many_arguments)]
fn event_loop(
    conn: &RustConnection,
    win: &Win,
    cfg: &Config,
    renderer: &mut Renderer,
    opts: Opts,
    on_confirm: &mut dyn FnMut() -> Confirm,
    dark: &mut Dark,
    mut pix: Pixmap,
    mut buf: Vec<u8>,
) -> Res<bool> {
    let mut error = opts.error;
    let mut quiet_until: Option<Instant> = None;
    let start = Instant::now();
    let mut pads = Pads::new(opts.locked);
    let mut keys = Keys::default();
    let mut status = Status::read(&cfg.clock_format, &cfg.language());
    let mut last_status = Instant::now();
    let (mut cur_w, mut cur_h) = (pix.width(), pix.height());
    // The lock screen's rules, and the fade of the login one (the lock screen's is inside it).
    let mut lock = opts.locked.then(|| LockUi::new(cfg, cur_w, cur_h, start));
    let mut login_fade = Fade::new(cfg.fade_ms);
    let mut slept = suspended_total();
    // In-session lock: the rest of the session stays behind and nothing of it may be reached.
    // Whether the keyboard and the pointer are ours yet (a window manager's menu
    // may hold them for a moment), whether `ready` was said, when the window was last raised.
    let mut grabbed = !opts.session || grab_input(conn, win.id);
    let mut ready = !opts.session;
    let mut last_raise = Instant::now();
    let mut last_x_reset = Instant::now() - Duration::from_secs(2);
    // LightDM's lock screen holds the lock file too, once it is on screen: nx-debian's sleep hook
    // leaves the backlight on while it is up, so that it is what the suspend shows. (The in-session
    // one took it before it started, in main: there it also means "one at a time".)
    let mut _shown_hold: Option<greeter_ui::session_lock::Held> = None;
    let mut tried_hold = !opts.locked || opts.session;

    loop {
        if greeter_ui::term::requested() {
            return Ok(false); // stopped by LightDM or by hand: leave by the normal way out
        }
        let now = Instant::now();
        let mut raw_keys: Vec<RawKey> = Vec::new();
        let mut inputs: Vec<Input> = Vec::new();

        while let Some(ev) = conn.poll_for_event()? {
            match ev {
                Event::KeyPress(k) => raw_keys.push(RawKey { press: true, code: k.detail, time: k.time }),
                Event::KeyRelease(k) => raw_keys.push(RawKey { press: false, code: k.detail, time: k.time }),
                Event::ButtonPress(b) if b.detail == 1 => inputs.push(Input::PointerDown(i32::from(b.event_x), i32::from(b.event_y))),
                Event::ButtonPress(_) => inputs.push(Input::Activity), // wheel, other buttons
                Event::ButtonRelease(b) if b.detail == 1 => inputs.push(Input::PointerUp),
                Event::MotionNotify(m) => inputs.push(if m.state.contains(KeyButMask::BUTTON1) {
                    Input::PointerMove(i32::from(m.event_x), i32::from(m.event_y))
                } else {
                    Input::Activity
                }),
                Event::VisibilityNotify(_) if opts.session => raise(conn, win.id),
                Event::ClientMessage(m) if opts.closable && m.data.as_data32()[0] == win.delete => return Ok(false),
                Event::ConfigureNotify(c) => {
                    let (nw, nh) = (u32::from(c.width), u32::from(c.height));
                    if (nw, nh) != (cur_w, cur_h) && nw > 0 && nh > 0 {
                        pix = Pixmap::new(nw, nh).ok_or("bad size")?;
                        buf = vec![0u8; (nw * nh * 4) as usize];
                        (cur_w, cur_h) = (nw, nh);
                    }
                }
                _ => {}
            }
        }

        if opts.session {
            if !grabbed {
                grabbed = grab_input(conn, win.id);
            }
            // Something else override-redirect (a notification, the overlay) may have come up.
            if last_raise.elapsed() >= Duration::from_secs(1) {
                raise(conn, win.id);
                last_raise = Instant::now();
            }
        }

        // Keyboard: new presses only, never a held key's repeat.
        let mut login_confirm = false;
        for code in keys.presses(&raw_keys) {
            if code == KEY_ESC && opts.closable {
                return Ok(false);
            }
            if lock.is_some() {
                inputs.push(Input::Press(u32::from(code)));
            } else if matches!(code, KEY_ENTER | KEY_KP_ENTER | KEY_SPACE) {
                login_confirm = true;
            }
        }

        // Pads, which are not input to X at all.
        let polled = pads.poll();
        if (polled.active || !polled.presses.is_empty()) && last_x_reset.elapsed() >= Duration::from_secs(1) {
            // To X they are no input: its screen saver would black the screen out under a player
            // and, once on, stay on whatever the pad did. Each use counts as input to X.
            let _ = conn.force_screen_saver(ScreenSaver::RESET);
            last_x_reset = Instant::now();
        }
        if lock.is_some() {
            // The pad's button codes are offset so they cannot be taken for a keyboard's.
            inputs.extend(polled.presses.iter().map(|&c| Input::Press(0x1_0000 + u32::from(c))));
            if polled.active && polled.presses.is_empty() {
                inputs.push(Input::Activity);
            }
        } else if polled.presses.iter().any(|&c| is_confirm(c, cfg.swap_ab)) {
            login_confirm = true;
        }

        // The state of the lock screen: wake, blank, resume, unlock.
        let confirm_now;
        if let Some(ui) = lock.as_mut() {
            for inp in inputs {
                if ui.input(inp, now) == Some(Effect::Wake) {
                    dark.wake(conn);
                }
            }
            // A jump of the clocks ahead of CLOCK_MONOTONIC is a resume. `slept` follows them down as
            // well as up, so a step of the real-time clock backwards does not hide the next resume.
            let gap = suspended_total();
            let resumed = gap > slept + Duration::from_secs(1);
            slept = gap;
            if resumed {
                ui.resumed(now);
                dark.wake(conn);
            }
            if ui.tick(now) == Some(Effect::Blank) {
                dark.blank(conn);
            }
            confirm_now = ui.fade.done(now);
        } else {
            if login_confirm && !login_fade.running() && quiet_until.map_or(true, |t| now >= t) {
                login_fade.start(now);
            }
            confirm_now = login_fade.done(now);
        }

        if confirm_now {
            match on_confirm() {
                Confirm::Done => return Ok(true),
                Confirm::Abort(msg) => return Err(msg.into()),
                Confirm::Retry(msg) => {
                    error = Some(msg);
                    quiet_until = Some(Instant::now() + RETRY_PAUSE);
                    login_fade.cancel();
                    if let Some(ui) = lock.as_mut() {
                        ui.refused(Instant::now());
                    }
                    // Whatever was pressed while the daemon was busy is not a new try.
                    let _ = pads.poll();
                    status = Status::read(&cfg.clock_format, &cfg.language());
                    last_status = Instant::now();
                }
            }
        }

        // Screen off: nothing to draw, and no need to wake up 30 times a second.
        if lock.as_ref().is_some_and(|ui| !ui.awake()) {
            std::thread::sleep(Duration::from_millis(60));
            continue;
        }

        // Status (clock, battery, network) once a second.
        if last_status.elapsed() >= Duration::from_secs(1) {
            status = Status::read(&cfg.clock_format, &cfg.language());
            last_status = Instant::now();
        }

        let t = start.elapsed().as_secs_f32();
        let (progress, fade, swipe) = match lock.as_ref() {
            Some(ui) => (ui.progress(now), ui.fade.amount(now), ui.swipe()),
            None => ((0, 0), login_fade.amount(now), None),
        };
        let view = View { locked: opts.locked, error: error.as_deref(), progress, fade, swipe };
        renderer.render_into(&mut pix, cfg, &status, view, t);
        // tiny-skia is RGBA, the server wants BGRX.
        for (d, s) in buf.chunks_exact_mut(4).zip(pix.data().chunks_exact(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 0;
        }
        put(conn, win.id, win.gc, win.depth, cur_w, cur_h, &buf, win.max_bytes)?;
        conn.flush()?;
        if !tried_hold {
            tried_hold = true;
            _shown_hold = greeter_ui::session_lock::hold().unwrap_or_else(|e| {
                eprintln!("retrobox-greeter: {e}");
                None
            });
        }
        if !ready {
            // A round trip: the server has drawn what was sent before it answers.
            conn.get_input_focus()?.reply()?;
            say_ready();
            ready = true;
        }
        std::thread::sleep(Duration::from_millis(33));
    }
}

/// PutImage in strips that fit the server's maximum request size.
#[allow(clippy::too_many_arguments)]
fn put(
    conn: &impl Connection,
    win: u32,
    gc: u32,
    depth: u8,
    w: u32,
    h: u32,
    buf: &[u8],
    max_bytes: usize,
) -> Res<()> {
    let row = (w * 4) as usize;
    let rows_per = (max_bytes / row).clamp(1, h as usize);
    let mut y = 0usize;
    while y < h as usize {
        let n = rows_per.min(h as usize - y);
        conn.put_image(
            ImageFormat::Z_PIXMAP,
            win,
            gc,
            w as u16,
            n as u16,
            0,
            y as i16,
            0,
            depth,
            &buf[y * row..(y + n) * row],
        )?;
        y += n;
    }
    Ok(())
}
