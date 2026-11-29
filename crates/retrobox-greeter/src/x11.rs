//! The X11 window. No window manager runs in a LightDM greeter, so the real
//! thing is an override-redirect window over the whole screen (`--fullscreen`);
//! without it, a normal window of the given size, to try it under Xephyr or a WM.

use crate::input::Pads;
use greeter_ui::{Config, Renderer, Status};
use std::{
    error::Error,
    time::{Duration, Instant},
};
use tiny_skia::Pixmap;
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::xproto::{
        AtomEnum, ConnectionExt, CreateGCAux, CreateWindowAux, EventMask, ImageFormat,
        ImageOrder, PropMode, WindowClass,
    },
    protocol::Event,
    wrapper::ConnectionExt as _,
    COPY_DEPTH_FROM_PARENT,
};

// evdev keycodes + 8, which is what every Xorg setup reports.
const KEY_ESC: u8 = 9;
const KEY_ENTER: u8 = 36;
const KEY_SPACE: u8 = 65;
const KEY_KP_ENTER: u8 = 104;

type Res<T> = Result<T, Box<dyn Error>>;

/// `Ok(true)` = confirmed (A / Enter), `Ok(false)` = closed.
pub fn run(cfg: &Config, renderer: &mut Renderer, size: (u32, u32), fullscreen: bool) -> Res<bool> {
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
        .event_mask(EventMask::EXPOSURE | EventMask::KEY_PRESS | EventMask::STRUCTURE_NOTIFY);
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

    let max_bytes = conn.maximum_request_bytes().saturating_sub(64);
    let mut pix = Pixmap::new(w, h).ok_or("bad size")?;
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let start = Instant::now();
    let mut pads = Pads::new(cfg.swap_ab);
    let mut status = Status::read(&cfg.clock_format, &cfg.language());
    let mut last_status = Instant::now();
    let (mut cur_w, mut cur_h) = (w, h);

    loop {
        // Events first.
        while let Some(ev) = conn.poll_for_event()? {
            match ev {
                Event::KeyPress(k) => match k.detail {
                    KEY_ENTER | KEY_KP_ENTER | KEY_SPACE => return Ok(true),
                    KEY_ESC => return Ok(false),
                    _ => {}
                },
                Event::ClientMessage(m) if m.data.as_data32()[0] == delete => return Ok(false),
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

        if pads.poll() {
            return Ok(true);
        }

        // Status (clock, battery, network) once a second.
        if last_status.elapsed() >= Duration::from_secs(1) {
            status = Status::read(&cfg.clock_format, &cfg.language());
            last_status = Instant::now();
        }

        let t = start.elapsed().as_secs_f32();
        renderer.render_into(&mut pix, cfg, &status, t);
        // tiny-skia is RGBA, the server wants BGRX.
        for (d, s) in buf.chunks_exact_mut(4).zip(pix.data().chunks_exact(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 0;
        }
        put(&conn, win, gc, screen.root_depth, cur_w, cur_h, &buf, max_bytes)?;
        conn.flush()?;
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
