//! LightDM's greeter on one output, at one mode (`display` and `resolution` in greeter.ini), set
//! with RandR on the greeter's own X server: the chosen output at the top left of the screen, the
//! others turned off. Nothing is changed when it is already so (the Switch's single panel).
//!
//! Only on the X server that is the greeter's alone: a lock screen drawn in a running session
//! leaves the session's outputs as they are.

use greeter_ui::config::{Resolution, AUTO};
use std::error::Error;
use x11rb::{
    connection::{Connection as _, RequestConnection as _},
    protocol::randr::{self, ConnectionExt as _, ModeFlag, Rotation, SetConfig},
    rust_connection::RustConnection,
};

type Res<T> = Result<T, Box<dyn Error>>;

/// A connected output.
#[derive(Debug)]
pub struct Out {
    pub name: String,
    /// Its left edge when it is on.
    pub x: Option<i16>,
    pub modes: Vec<Mode>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mode {
    pub id: u32,
    pub w: u16,
    pub h: u16,
    /// Refresh rate, Hz.
    pub rate: f32,
}

/// `display`: its name (any case), or `auto`: the only one, else the leftmost of those that are on,
/// else the first. An unknown name is said, and taken as `auto`.
pub fn pick_output(outs: &[Out], wanted: &str) -> Option<usize> {
    if !wanted.eq_ignore_ascii_case(AUTO) {
        if let Some(i) = outs.iter().position(|o| o.name.eq_ignore_ascii_case(wanted)) {
            return Some(i);
        }
        let names: Vec<_> = outs.iter().map(|o| o.name.as_str()).collect();
        eprintln!("retrobox-greeter: display = {wanted}: not connected ({}): auto", names.join(", "));
    }
    (0..outs.len()).min_by_key(|&i| (outs[i].x.is_none(), outs[i].x.unwrap_or(0), i))
}

/// `resolution`: that size (as the screen shows it: `swapped` when the output is turned a quarter),
/// at that rate or the highest; or `auto`: the largest, at its highest rate. A size the output does
/// not have is said, and taken as `auto`.
pub fn pick_mode(modes: &[Mode], wanted: Resolution, swapped: bool) -> Option<Mode> {
    let size = |m: &Mode| if swapped { (m.h, m.w) } else { (m.w, m.h) };
    let best = |list: &mut dyn Iterator<Item = &Mode>| list.copied().max_by(|a, b| a.rate.total_cmp(&b.rate));
    if let Resolution::Size(w, h, rate) = wanted {
        let mut same = modes.iter().filter(|m| size(m) == (w as u16, h as u16)).peekable();
        if same.peek().is_some() {
            return match rate {
                Some(r) => same.copied().min_by(|a, b| (a.rate - r).abs().total_cmp(&(b.rate - r).abs())),
                None => best(&mut same),
            };
        }
        eprintln!("retrobox-greeter: resolution = {w}x{h}: not a mode of the display: auto");
    }
    let largest = modes.iter().map(|m| u32::from(m.w) * u32::from(m.h)).max()?;
    best(&mut modes.iter().filter(|m| u32::from(m.w) * u32::from(m.h) == largest))
}

fn rate(m: &randr::ModeInfo) -> f32 {
    let mut lines = f32::from(m.vtotal);
    if m.mode_flags.contains(ModeFlag::DOUBLE_SCAN) {
        lines *= 2.0;
    }
    if m.mode_flags.contains(ModeFlag::INTERLACE) {
        lines /= 2.0;
    }
    let dots = f32::from(m.htotal) * lines;
    if dots > 0.0 { m.dot_clock as f32 / dots } else { 0.0 }
}

/// Puts the greeter's output and mode up; the area to cover (x, y, width, height), or None to
/// cover the whole screen as it is (no RandR 1.2, or nothing connected).
pub fn apply(conn: &RustConnection, root: u32, display: &str, resolution: Resolution) -> Res<Option<(i16, i16, u16, u16)>> {
    if conn.extension_information(randr::X11_EXTENSION_NAME)?.is_none() {
        return Ok(None);
    }
    let version = conn.randr_query_version(1, 3)?.reply()?;
    if (version.major_version, version.minor_version) < (1, 2) {
        return Ok(None);
    }
    let res = conn.randr_get_screen_resources_current(root)?.reply()?;
    let stamp = res.config_timestamp;
    let crtcs: Vec<_> = res.crtcs.iter().map(|&c| Ok((c, conn.randr_get_crtc_info(c, stamp)?.reply()?))).collect::<Res<_>>()?;
    let mut outs = Vec::new();
    let mut infos = Vec::new();
    for &id in &res.outputs {
        let info = conn.randr_get_output_info(id, stamp)?.reply()?;
        if info.connection != randr::Connection::CONNECTED || info.modes.is_empty() {
            continue;
        }
        let crtc = crtcs.iter().find(|(c, i)| *c == info.crtc && i.mode != 0);
        let modes = info
            .modes
            .iter()
            .filter_map(|id| res.modes.iter().find(|m| m.id == *id))
            .map(|m| Mode { id: m.id, w: m.width, h: m.height, rate: rate(m) })
            .collect();
        outs.push(Out { name: String::from_utf8_lossy(&info.name).into_owned(), x: crtc.map(|(_, i)| i.x), modes });
        infos.push((id, info));
    }
    let Some(i) = pick_output(&outs, display) else { return Ok(None) };
    let (output, info) = &infos[i];
    // keep how it is turned (the Switch's panel is mounted sideways and turned by its X setup)
    let current = crtcs.iter().find(|(c, ci)| *c == info.crtc && ci.mode != 0);
    let rotation = current.map_or(Rotation::ROTATE0, |(_, ci)| ci.rotation);
    let swapped = rotation.intersects(Rotation::ROTATE90 | Rotation::ROTATE270);
    let Some(mode) = pick_mode(&outs[i].modes, resolution, swapped) else { return Ok(None) };
    let (w, h) = if swapped { (mode.h, mode.w) } else { (mode.w, mode.h) };
    eprintln!("retrobox-greeter: on {} at {w}x{h} ({:.2} Hz)", outs[i].name, mode.rate);

    let others_off = crtcs.iter().all(|(c, ci)| ci.mode == 0 || *c == info.crtc);
    let in_place = current.is_some_and(|(_, ci)| ci.mode == mode.id && ci.x == 0 && ci.y == 0);
    let screen = conn.setup().roots.iter().find(|s| s.root == root);
    let sized = screen.is_some_and(|s| (s.width_in_pixels, s.height_in_pixels) == (w, h));
    if others_off && in_place && sized {
        return Ok(Some((0, 0, w, h)));
    }
    // everything off, the screen to the mode's size, the output on at its top left
    let crtc = current.map(|(c, _)| *c).or_else(|| {
        info.crtcs.iter().copied().find(|c| crtcs.iter().any(|(id, ci)| id == c && ci.outputs.is_empty())).or(info.crtcs.first().copied())
    });
    let Some(crtc) = crtc else { return Ok(None) };
    for (c, ci) in &crtcs {
        if ci.mode != 0 {
            conn.randr_set_crtc_config(*c, res.timestamp, stamp, 0, 0, 0, Rotation::ROTATE0, &[])?.reply()?;
        }
    }
    // the screen's physical size, the output's (96 dpi when it does not say)
    let (mm_w, mm_h) = if swapped { (info.mm_height, info.mm_width) } else { (info.mm_width, info.mm_height) };
    let at_96 = |px: u16| (f32::from(px) * 25.4 / 96.0) as u32;
    let (mm_w, mm_h) = if mm_w > 0 && mm_h > 0 { (mm_w, mm_h) } else { (at_96(w), at_96(h)) };
    conn.randr_set_screen_size(root, w, h, mm_w, mm_h)?.check()?;
    let set = conn.randr_set_crtc_config(crtc, res.timestamp, stamp, 0, 0, mode.id, rotation, &[*output])?.reply()?;
    if set.status != SetConfig::SUCCESS {
        return Err(format!("RandR: cannot set {}x{} on {}: {:?}", mode.w, mode.h, outs[i].name, set.status).into());
    }
    Ok(Some((0, 0, w, h)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(id: u32, w: u16, h: u16, rate: f32) -> Mode {
        Mode { id, w, h, rate }
    }

    fn outs() -> Vec<Out> {
        vec![
            Out { name: "HDMI-1".into(), x: Some(1920), modes: vec![mode(1, 1920, 1080, 60.0), mode(2, 1280, 720, 60.0)] },
            Out { name: "eDP-1".into(), x: Some(0), modes: vec![mode(3, 1920, 1080, 144.0)] },
            Out { name: "DP-2".into(), x: None, modes: vec![mode(4, 2560, 1440, 60.0)] },
        ]
    }

    #[test]
    fn outputs_by_name_or_the_leftmost() {
        let outs = outs();
        assert_eq!(pick_output(&outs, "auto"), Some(1), "the leftmost of those on");
        assert_eq!(pick_output(&outs, "hdmi-1"), Some(0));
        assert_eq!(pick_output(&outs, "DP-2"), Some(2));
        assert_eq!(pick_output(&outs, "VGA-1"), Some(1), "unknown: auto");
        assert_eq!(pick_output(&outs[2..], "auto"), Some(0), "the only one, even off");
        assert_eq!(pick_output(&[], "auto"), None);
    }

    #[test]
    fn modes_by_size_and_rate_or_the_largest() {
        let modes = [mode(1, 1920, 1080, 60.0), mode(2, 1920, 1080, 50.0), mode(3, 1280, 720, 60.0), mode(4, 1920, 1080, 59.94), mode(5, 1024, 768, 75.0)];
        assert_eq!(pick_mode(&modes, Resolution::Auto, false).map(|m| m.id), Some(1));
        assert_eq!(pick_mode(&modes, Resolution::Size(1920, 1080, Some(59.9)), false).map(|m| m.id), Some(4));
        assert_eq!(pick_mode(&modes, Resolution::Size(1280, 720, None), false).map(|m| m.id), Some(3));
        assert_eq!(pick_mode(&modes, Resolution::Size(720, 1280, None), true).map(|m| m.id), Some(3), "turned a quarter");
        assert_eq!(pick_mode(&modes, Resolution::Size(800, 600, None), false).map(|m| m.id), Some(1), "unknown: auto");
    }
}
