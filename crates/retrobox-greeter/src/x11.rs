//! The X11 window. No window manager runs in a LightDM greeter, so the real
//! thing is an override-redirect window over the whole screen (`--fullscreen`);
//! without it, a normal window of the given size, to try it under Xephyr or a WM.

use crate::keys::{Keys, RawKey};
use greeter_ui::{backlight::Backlight, driver::Driver, lock::Input, Canvas, Config, Rect, Renderer};
use std::{
    error::Error,
    time::{Duration, Instant},
};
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

    // LightDM's X server is the greeter's: its output and mode are the config's (`display`,
    // `resolution`). Anywhere else, the screen as it is.
    let whole = (0, 0, screen.width_in_pixels, screen.height_in_pixels);
    let area = if !fullscreen {
        (0, 0, size.0 as u16, size.1 as u16)
    } else if opts.own_server {
        crate::outputs::apply(&conn, screen.root, &cfg.display, cfg.resolution)
            .unwrap_or_else(|e| {
                eprintln!("retrobox-greeter: RandR: {e}");
                None
            })
            .unwrap_or(whole)
    } else {
        whole
    };
    let (w, h) = (u32::from(area.2), u32::from(area.3));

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
        area.0,
        area.1,
        area.2,
        area.3,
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
    let canvas = Canvas::new(w, h).ok_or("bad size")?;
    let buf = vec![0u8; (w * h * 4) as usize];
    let win = Win { id: win, gc, depth: screen.root_depth, max_bytes, delete };

    // Whatever happens, the console is not left dark.
    let mut dark = Dark { screen: Backlight::new(), dpms: false };
    // An earlier greeter may have died with it off. Not while a suspend is under way: the console
    // was darkened on purpose (nx-debian's power button, retrobox-power-manager), so that these
    // seconds are not seen, and the resume lights it.
    if !crate::sleep::preparing() {
        dark.screen.force_on();
    }
    greeter_ui::term::install();
    let result = event_loop(&conn, &win, cfg, renderer, opts, on_confirm, &mut dark, canvas, buf);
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

    /// Lit whoever darkened it: the suspend that darkened the console is over.
    fn light(&mut self, conn: &RustConnection) {
        self.wake(conn);
        self.screen.force_on();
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
    mut canvas: Canvas,
    mut buf: Vec<u8>,
) -> Res<bool> {
    let start = Instant::now();
    let mut keys = Keys::default();
    let (mut cur_w, mut cur_h) = canvas.size();
    // The login and the lock screen's rules, the pads and the status: shared with Wayland's.
    let mut driver = Driver::new(cfg, opts.locked, opts.error, (cur_w, cur_h), start);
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
                Event::Expose(_) => canvas.invalidate(),
                Event::ClientMessage(m) if opts.closable && m.data.as_data32()[0] == win.delete => return Ok(false),
                Event::ConfigureNotify(c) => {
                    let (nw, nh) = (u32::from(c.width), u32::from(c.height));
                    if (nw, nh) != (cur_w, cur_h) && nw > 0 && nh > 0 {
                        canvas = Canvas::new(nw, nh).ok_or("bad size")?;
                        buf = vec![0u8; (nw * nh * 4) as usize];
                        (cur_w, cur_h) = (nw, nh);
                        driver.set_size(nw, nh);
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

        // Keyboard: new presses only, never a held key's repeat. The console's power button is not
        // one (a tap suspends it, and the press that wakes it comes in too): three taps would unlock.
        raw_keys.retain(|k| !greeter_ui::lock::is_power_keycode(k.code));
        for code in keys.presses(&raw_keys) {
            if code == KEY_ESC && opts.closable {
                return Ok(false);
            }
            inputs.push(Input::Press(u32::from(code)));
        }

        // A suspend under way: nothing is lit, nothing pressed counts (see `Driver::set_sleeping`).
        if driver.set_sleeping(crate::sleep::preparing(), now) {
            dark.light(conn);
        }
        let step = driver.step(inputs, now);
        if step.pads_used && last_x_reset.elapsed() >= Duration::from_secs(1) {
            // To X they are no input: its screen saver would black the screen out under a player
            // and, once on, stay on whatever the pad did. Each use counts as input to X.
            let _ = conn.force_screen_saver(ScreenSaver::RESET);
            last_x_reset = Instant::now();
        }
        if step.wake {
            dark.wake(conn);
        }
        if step.blank {
            dark.blank(conn);
            if cfg.suspend_on_screen_off {
                crate::sleep::suspend();
            }
        }
        if step.done {
            match on_confirm() {
                Confirm::Done => return Ok(true),
                Confirm::Abort(msg) => return Err(msg.into()),
                Confirm::Retry(msg) => driver.refused(msg, Instant::now()),
            }
        }

        // Screen off: nothing to draw, and no need to wake up 30 times a second.
        if !driver.awake() {
            std::thread::sleep(Duration::from_millis(60));
            continue;
        }

        // Nothing changed (the lock screen between two seconds): nothing to send.
        // Only what changed is sent (the pulsing hint: a strip of the screen).
        if let Some(r) = renderer.draw(&mut canvas, cfg, driver.info(), driver.view(now), driver.seconds(now), now) {
            canvas.write_bgra(r, 0, &mut buf, true);
            put(conn, win, r, &buf)?;
            conn.flush()?;
        }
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

/// PutImage of `r` (its rows packed in `buf`), in strips that fit the server's maximum request
/// size.
fn put(conn: &impl Connection, win: &Win, r: Rect, buf: &[u8]) -> Res<()> {
    let row = r.w as usize * 4;
    let rows_per = (win.max_bytes / row).clamp(1, r.h as usize);
    let mut y = 0usize;
    while y < r.h as usize {
        let n = rows_per.min(r.h as usize - y);
        conn.put_image(
            ImageFormat::Z_PIXMAP,
            win.id,
            win.gc,
            r.w as u16,
            n as u16,
            r.x as i16,
            (r.y as usize + y) as i16,
            0,
            win.depth,
            &buf[y * row..(y + n) * row],
        )?;
        y += n;
    }
    Ok(())
}
