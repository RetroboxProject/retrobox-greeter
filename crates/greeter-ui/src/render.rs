//! The screen itself: plain background, big clock, status line, "press A" hint.
//! Everything is laid out from the height (720 px = scale 1.0), so it looks the
//! same on the Switch's 1280x720 and on a 1080p monitor.

use crate::{
    config::Config,
    gesture::SwipeView,
    status::{hint_text, locked_text, Battery, Net, Status},
};
use fontdue::{Font, FontSettings, Metrics};
use std::{collections::HashMap, fs};
use tiny_skia::{FillRule, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

const REGULAR: &[&str] = &[
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
];
const BOLD: &[&str] = &[
    "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
    "/usr/share/fonts/dejavu/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
];

const LOW_BATTERY: [u8; 3] = [0xff, 0x4d, 0x4d];

/// What the screen says besides the clock: the greeter's state.
#[derive(Clone, Copy, Debug, Default)]
pub struct View<'a> {
    /// Brought up by a screen lock: a padlock and "Locked" above the clock.
    pub locked: bool,
    /// The last attempt to continue failed: shown in red above the hint.
    pub error: Option<&'a str>,
    /// Lock screen: presses of the unlock button so far, and how many are needed. Dots under the
    /// date once the first one is in; nothing before, so the screen does not say how to unlock.
    pub progress: (u32, u32),
    /// 0.0 = as drawn, 1.0 = black: the fade when it unlocks.
    pub fade: f32,
    /// Lock screen: a finger or the mouse is dragging. A circle with a padlock where it went down,
    /// a ring that fills with the distance, and the padlock open once letting go would unlock.
    pub swipe: Option<SwipeView>,
}

pub struct Renderer {
    regular: Font,
    bold: Font,
    cache: HashMap<(bool, char, u32), (Metrics, Vec<u8>)>,
}

fn load_font(path: &str) -> Result<Font, String> {
    let data = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    Font::from_bytes(data, FontSettings::default()).map_err(|e| format!("{path}: {e}"))
}

fn first_font(paths: &[&str]) -> Option<Font> {
    paths.iter().find_map(|p| load_font(p).ok())
}

impl Renderer {
    /// `font` (from the config) wins for both weights; otherwise DejaVu, Noto or Liberation.
    pub fn new(font: &str) -> Result<Self, String> {
        let (regular, bold) = if font.is_empty() {
            let r = first_font(REGULAR)
                .ok_or("no font found: install fonts-dejavu-core or set `font =` in greeter.ini")?;
            let b = first_font(BOLD).unwrap_or_else(|| first_font(REGULAR).unwrap());
            (r, b)
        } else {
            (load_font(font)?, load_font(font)?)
        };
        Ok(Self { regular, bold, cache: HashMap::new() })
    }

    pub fn render(&mut self, w: u32, h: u32, cfg: &Config, st: &Status, view: View, t: f32) -> Pixmap {
        let mut pix = Pixmap::new(w.max(1), h.max(1)).expect("size");
        self.render_into(&mut pix, cfg, st, view, t);
        pix
    }

    /// `t`: seconds, only drives the hint's slow pulse.
    pub fn render_into(&mut self, pix: &mut Pixmap, cfg: &Config, st: &Status, view: View, t: f32) {
        let (w, h) = (pix.width() as f32, pix.height() as f32);
        let s = h / 720.0;
        let (fg, accent, bg) = (cfg.foreground, cfg.accent, cfg.background);
        pix.fill(tiny_skia::Color::from_rgba8(bg[0], bg[1], bg[2], 255));

        // Clock and date.
        let clock_px = 168.0 * s;
        let clock_base = h * 0.50;
        let cw = self.measure(&st.clock, clock_px, true);
        self.text(pix, &st.clock, clock_px, true, (w - cw) / 2.0, clock_base, fg, 1.0);
        if cfg.show_date {
            let px = 34.0 * s;
            let dw = self.measure(&st.date, px, false);
            self.text(pix, &st.date, px, false, (w - dw) / 2.0, clock_base + 64.0 * s, fg, 0.72);
        }

        if view.locked {
            let lang = cfg.language();
            self.locked_label(pix, locked_text(&lang), (w / 2.0, clock_base - 160.0 * s), s, cfg);
        }

        // Status line, top right, drawn right to left.
        let mut x = w - 36.0 * s;
        let cy = 46.0 * s;
        if cfg.show_battery {
            if let Some(b) = st.battery {
                x = self.battery(pix, b, x, cy, s, cfg);
                x -= 22.0 * s;
            }
        }
        if cfg.show_network {
            self.network(pix, st.net, x, cy, s, cfg);
        }

        let base = h - 72.0 * s;
        if view.locked {
            // No hint: unlocking is not suggested. Just the progress of a run of presses.
            let (done, needed) = view.progress;
            if done > 0 && needed > 1 {
                self.progress_dots(pix, done.min(needed), needed, (w / 2.0, clock_base + 128.0 * s), s, cfg);
            }
            if let Some(sw) = view.swipe {
                swipe_feedback(pix, sw, s, cfg);
            }
        } else {
            // "Press A" hint, bottom centre, pulsing slowly.
            let pulse = 0.5 + 0.5 * (t * std::f32::consts::TAU / 2.4).sin();
            let alpha = 0.62 + 0.38 * pulse;
            let lang = cfg.language();
            let hint = if cfg.hint.is_empty() { hint_text(&lang) } else { cfg.hint.as_str() };
            let px = 30.0 * s;
            let r = 23.0 * s;
            let gap = 18.0 * s;
            let tw = self.measure(hint, px, false);
            let total = 2.0 * r + gap + tw;
            let x0 = (w - total) / 2.0;
            let (bcx, bcy) = (x0 + r, base - 10.0 * s);
            if let Some(c) = PathBuilder::from_circle(bcx, bcy, r) {
                let stroke = Stroke { width: 2.6 * s, ..Stroke::default() };
                pix.stroke_path(&c, &paint(accent, alpha), &stroke, Transform::identity(), None);
            }
            let apx = 27.0 * s;
            let aw = self.measure("A", apx, true);
            self.text(pix, "A", apx, true, bcx - aw / 2.0, bcy + 0.36 * apx, accent, alpha);
            self.text(pix, hint, px, false, x0 + 2.0 * r + gap, base, fg, alpha);
        }

        // What went wrong, above the hint; shrunk rather than cut if it is long.
        if let Some(msg) = view.error.filter(|m| !m.is_empty()) {
            let mut px = 28.0 * s;
            let mut mw = self.measure(msg, px, false);
            let max = w * 0.92;
            if mw > max {
                px *= max / mw;
                mw = self.measure(msg, px, false);
            }
            self.text(pix, msg, px, false, (w - mw) / 2.0, base - 86.0 * s, LOW_BATTERY, 1.0);
        }

        fade_to_black(pix, view.fade);
    }

    /// `needed` dots centred on `centre`, the first `done` filled.
    fn progress_dots(&mut self, pix: &mut Pixmap, done: u32, needed: u32, centre: (f32, f32), s: f32, cfg: &Config) {
        let (r, gap) = (7.0 * s, 20.0 * s);
        let total = needed as f32 * 2.0 * r + (needed - 1) as f32 * gap;
        let x0 = centre.0 - total / 2.0 + r;
        for i in 0..needed {
            let Some(c) = PathBuilder::from_circle(x0 + i as f32 * (2.0 * r + gap), centre.1, r) else { continue };
            if i < done {
                pix.fill_path(&c, &paint(cfg.accent, 0.95), FillRule::Winding, Transform::identity(), None);
            } else {
                let stroke = Stroke { width: 2.0 * s, ..Stroke::default() };
                pix.stroke_path(&c, &paint(cfg.foreground, 0.4), &stroke, Transform::identity(), None);
            }
        }
    }

    /// A small padlock and `text`, centred on `centre.0`, text baseline at `centre.1`.
    fn locked_label(&mut self, pix: &mut Pixmap, text: &str, centre: (f32, f32), s: f32, cfg: &Config) {
        let (fg, accent) = (cfg.foreground, cfg.accent);
        let px = 30.0 * s;
        let tw = self.measure(text, px, false);
        let (iw, gap) = (22.0 * s, 14.0 * s);
        let x0 = centre.0 - (iw + gap + tw) / 2.0;
        let base = centre.1;
        padlock(pix, x0, base, iw, s, accent, 0.95, false);
        self.text(pix, text, px, false, x0 + iw + gap, base, fg, 0.85);
    }

    /// Returns the icon's left edge.
    fn battery(&mut self, pix: &mut Pixmap, b: Battery, right: f32, cy: f32, s: f32, cfg: &Config) -> f32 {
        let (fg, bg) = (cfg.foreground, cfg.background);
        let (bw, bh) = (36.0 * s, 19.0 * s);
        let nub_w = 3.5 * s;
        let x = right - nub_w - bw;
        let y = cy - bh / 2.0;
        let fill = if b.charging {
            cfg.accent
        } else if b.percent <= 15 {
            LOW_BATTERY
        } else {
            fg
        };
        if let Some(p) = rrect(x, y, bw, bh, 4.5 * s) {
            let stroke = Stroke { width: 2.0 * s, ..Stroke::default() };
            pix.stroke_path(&p, &paint(fg, 0.9), &stroke, Transform::identity(), None);
        }
        if let Some(p) = rrect(right - nub_w, cy - 4.5 * s, nub_w, 9.0 * s, 1.5 * s) {
            pix.fill_path(&p, &paint(fg, 0.9), FillRule::Winding, Transform::identity(), None);
        }
        let inner = bw - 7.0 * s;
        let fw = (inner * f32::from(b.percent) / 100.0).max(1.5 * s);
        if let Some(p) = rrect(x + 3.5 * s, y + 3.5 * s, fw, bh - 7.0 * s, 1.5 * s) {
            pix.fill_path(&p, &paint(fill, 1.0), FillRule::Winding, Transform::identity(), None);
        }
        if b.charging {
            let (bx, by, k) = (x + bw / 2.0 - 4.0 * s, y + 2.5 * s, bh - 5.0 * s);
            let pts = [(0.62, 0.0), (0.12, 0.58), (0.46, 0.58), (0.36, 1.0), (0.9, 0.38), (0.54, 0.38)];
            let mut pb = PathBuilder::new();
            for (i, (px, py)) in pts.iter().enumerate() {
                let (vx, vy) = (bx + px * k * 0.8, by + py * k);
                if i == 0 { pb.move_to(vx, vy) } else { pb.line_to(vx, vy) }
            }
            pb.close();
            if let Some(p) = pb.finish() {
                pix.fill_path(&p, &paint(bg, 0.92), FillRule::Winding, Transform::identity(), None);
            }
        }
        let label = format!("{}%", b.percent);
        let px = 24.0 * s;
        let tw = self.measure(&label, px, false);
        let tx = x - 10.0 * s - tw;
        self.text(pix, &label, px, false, tx, cy + 0.36 * px, fg, 0.92);
        tx
    }

    /// `right` is the icon's right edge.
    fn network(&mut self, pix: &mut Pixmap, net: Net, right: f32, cy: f32, s: f32, cfg: &Config) {
        let fg = cfg.foreground;
        match net {
            Net::Wired => {
                let (w, h) = (36.0 * s, 20.0 * s);
                if let Some(p) = rrect(right - w, cy - h / 2.0, w, h, 4.5 * s) {
                    let stroke = Stroke { width: 2.0 * s, ..Stroke::default() };
                    pix.stroke_path(&p, &paint(fg, 0.9), &stroke, Transform::identity(), None);
                }
                let px = 12.5 * s;
                let tw = self.measure("LAN", px, true);
                self.text(pix, "LAN", px, true, right - w / 2.0 - tw / 2.0, cy + 0.36 * px, fg, 0.9);
            }
            Net::Wifi | Net::Down => {
                let alpha = if net == Net::Wifi { 0.92 } else { 0.35 };
                let (bw, gap) = (5.0 * s, 3.0 * s);
                let heights = [7.0 * s, 12.0 * s, 17.0 * s, 22.0 * s];
                let total = 4.0 * bw + 3.0 * gap;
                let left = right - total;
                let base = cy + 11.0 * s;
                for (i, hh) in heights.iter().enumerate() {
                    let bx = left + i as f32 * (bw + gap);
                    if let Some(p) = rrect(bx, base - hh, bw, *hh, 1.4 * s) {
                        pix.fill_path(&p, &paint(fg, alpha), FillRule::Winding, Transform::identity(), None);
                    }
                }
                if net == Net::Down {
                    let mut pb = PathBuilder::new();
                    pb.move_to(left - 3.0 * s, base + 3.0 * s);
                    pb.line_to(right + 3.0 * s, base - 25.0 * s);
                    if let Some(p) = pb.finish() {
                        let stroke = Stroke { width: 2.4 * s, ..Stroke::default() };
                        pix.stroke_path(&p, &paint(fg, 0.7), &stroke, Transform::identity(), None);
                    }
                }
            }
        }
    }

    fn glyph(&mut self, bold: bool, ch: char, px: f32) -> &(Metrics, Vec<u8>) {
        let key = (bold, ch, px.round() as u32);
        let font = if bold { &self.bold } else { &self.regular };
        self.cache.entry(key).or_insert_with(|| font.rasterize(ch, px))
    }

    pub fn measure(&mut self, text: &str, px: f32, bold: bool) -> f32 {
        text.chars().map(|c| self.glyph(bold, c, px).0.advance_width).sum()
    }

    /// Draws `text` with its baseline at `y`; returns the width drawn.
    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, pix: &mut Pixmap, text: &str, px: f32, bold: bool, x: f32, y: f32, rgb: [u8; 3], alpha: f32) -> f32 {
        let (w, h) = (pix.width() as i32, pix.height() as i32);
        let mut pen = x;
        for ch in text.chars() {
            let (m, bitmap) = self.glyph(bold, ch, px);
            let gx = (pen + m.xmin as f32).round() as i32;
            let gy = y.round() as i32 - m.ymin - m.height as i32;
            let data = pix.data_mut();
            for row in 0..m.height {
                let py = gy + row as i32;
                if py < 0 || py >= h {
                    continue;
                }
                for col in 0..m.width {
                    let cov = bitmap[row * m.width + col];
                    let pxl = gx + col as i32;
                    if cov == 0 || pxl < 0 || pxl >= w {
                        continue;
                    }
                    let a = f32::from(cov) / 255.0 * alpha;
                    let i = (py as usize * w as usize + pxl as usize) * 4;
                    for c in 0..3 {
                        data[i + c] = (f32::from(data[i + c]) * (1.0 - a) + f32::from(rgb[c]) * a) as u8;
                    }
                }
            }
            pen += m.advance_width;
        }
        pen - x
    }
}

/// Darkens every pixel towards black: `amount` 0.0 leaves the frame as it is, 1.0 makes it black.
/// (The background is opaque, so scaling the colour channels is the whole job.)
pub fn fade_to_black(pix: &mut Pixmap, amount: f32) {
    let amount = amount.clamp(0.0, 1.0);
    if amount <= 0.0 {
        return;
    }
    let keep = ((1.0 - amount) * 256.0) as u32;
    for px in pix.data_mut().chunks_exact_mut(4) {
        for c in &mut px[..3] {
            *c = ((u32::from(*c) * keep) >> 8) as u8;
        }
    }
}

/// A padlock `iw` wide, its body's bottom-left corner at (`x0`, `base`). `open`: the shackle is
/// lifted and its right leg out of the body.
#[allow(clippy::too_many_arguments)]
fn padlock(pix: &mut Pixmap, x0: f32, base: f32, iw: f32, s: f32, rgb: [u8; 3], alpha: f32, open: bool) {
    let k = iw / (22.0 * s); // drawn for 22 px at scale 1
    let (bh, sh) = (17.0 * s * k, 11.0 * s * k);
    let by = base - bh;
    if let Some(p) = rrect(x0, by, iw, bh, 3.5 * s * k) {
        pix.fill_path(&p, &paint(rgb, alpha), FillRule::Winding, Transform::identity(), None);
    }
    let lift = if open { sh * 0.7 } else { 0.0 };
    let (l, r) = (x0 + 4.5 * s * k, x0 + iw - 4.5 * s * k);
    let top = by - lift;
    let mut pb = PathBuilder::new();
    pb.move_to(l, by + 1.0 * s * k);
    pb.line_to(l, top - sh * 0.45);
    pb.cubic_to(l, top - sh * 1.55, r, top - sh * 1.55, r, top - sh * 0.45);
    pb.line_to(r, if open { top - sh * 0.05 } else { by + 1.0 * s * k });
    if let Some(p) = pb.finish() {
        let stroke = Stroke { width: 2.6 * s * k, line_cap: tiny_skia::LineCap::Round, ..Stroke::default() };
        pix.stroke_path(&p, &paint(rgb, alpha), &stroke, Transform::identity(), None);
    }
}

/// The circle under a drag: a disc where it went down, a ring that fills with the distance and a
/// padlock that opens past the threshold; a faint line and a dot follow the finger or the mouse.
fn swipe_feedback(pix: &mut Pixmap, sw: SwipeView, s: f32, cfg: &Config) {
    let (fg, accent, bg) = (cfg.foreground, cfg.accent, cfg.background);
    let r = 46.0 * s;
    let (cx, cy) = sw.origin;
    let (px, py) = sw.pos;
    let stroke = |w: f32| Stroke { width: w, line_cap: tiny_skia::LineCap::Round, ..Stroke::default() };

    // From the circle's edge to the finger.
    let (dx, dy) = (px - cx, py - cy);
    let d = (dx * dx + dy * dy).sqrt();
    if d > r {
        let mut pb = PathBuilder::new();
        pb.move_to(cx + dx / d * r, cy + dy / d * r);
        pb.line_to(px, py);
        if let Some(p) = pb.finish() {
            pix.stroke_path(&p, &paint(if sw.armed { accent } else { fg }, 0.3), &stroke(2.0 * s), Transform::identity(), None);
        }
        if let Some(c) = PathBuilder::from_circle(px, py, 7.0 * s) {
            pix.fill_path(&c, &paint(if sw.armed { accent } else { fg }, 0.6), FillRule::Winding, Transform::identity(), None);
        }
    }

    // The disc: background-ish while it would not unlock, the accent once it would.
    if let Some(c) = PathBuilder::from_circle(cx, cy, r) {
        let (rgb, a) = if sw.armed { (accent, 0.95) } else { (fg, 0.10) };
        pix.fill_path(&c, &paint(rgb, a), FillRule::Winding, Transform::identity(), None);
        pix.stroke_path(&c, &paint(fg, if sw.armed { 0.0 } else { 0.25 }), &stroke(2.0 * s), Transform::identity(), None);
    }
    // The ring: clockwise from the top, as far as the drag has gone.
    if !sw.armed && sw.progress > 0.01 {
        if let Some(p) = arc(cx, cy, r + 7.0 * s, sw.progress) {
            pix.stroke_path(&p, &paint(accent, 0.95), &stroke(4.0 * s), Transform::identity(), None);
        }
    }
    // The padlock, centred.
    let iw = 30.0 * s;
    let lock_rgb = if sw.armed { bg } else { fg };
    padlock(pix, cx - iw / 2.0, cy + 15.0 * s, iw, s, lock_rgb, 0.95, sw.armed);
}

/// An arc of a circle, from 12 o'clock clockwise, `amount` of the full turn.
fn arc(cx: f32, cy: f32, r: f32, amount: f32) -> Option<Path> {
    let steps = ((amount * 72.0).ceil() as usize).max(2);
    let mut pb = PathBuilder::new();
    for i in 0..=steps {
        let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * amount * i as f32 / steps as f32;
        let (x, y) = (cx + r * a.cos(), cy + r * a.sin());
        if i == 0 { pb.move_to(x, y) } else { pb.line_to(x, y) }
    }
    pb.finish()
}

fn paint(rgb: [u8; 3], alpha: f32) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(rgb[0], rgb[1], rgb[2], (alpha.clamp(0.0, 1.0) * 255.0) as u8);
    p.anti_alias = true;
    p
}

fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let k = r * 0.5523;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

#[cfg(test)]
mod fade_tests {
    use super::*;

    fn grey(v: u8) -> Pixmap {
        let mut p = Pixmap::new(2, 2).unwrap();
        p.fill(tiny_skia::Color::from_rgba8(v, v, v, 255));
        p
    }

    #[test]
    fn fade_is_identity_at_zero_black_at_one_and_in_between_otherwise() {
        let mut p = grey(200);
        fade_to_black(&mut p, 0.0);
        assert_eq!(&p.data()[..4], &[200, 200, 200, 255]);
        let mut p = grey(200);
        fade_to_black(&mut p, 0.5);
        let v = p.data()[0];
        assert!((95..=105).contains(&v), "{v}");
        assert_eq!(p.data()[3], 255, "alpha stays opaque");
        let mut p = grey(200);
        fade_to_black(&mut p, 1.0);
        assert_eq!(&p.data()[..4], &[0, 0, 0, 255]);
        let mut p = grey(200);
        fade_to_black(&mut p, 7.0); // clamped
        assert_eq!(p.data()[0], 0);
    }
}
