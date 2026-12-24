//! The screen: the plain background or a wallpaper, and over it, white and with a soft shadow, what
//! retrobox-overlay shows where it shows it: the network and the battery at the top right (its status
//! line), and at the bottom, where its help is, how to go on, or the padlock. The greeter's own: the
//! big clock (time and date) at the top left; the run of presses; what went wrong.
//!
//! Sizes are the overlay's: millimetres, from the screen's density (`dpi` in `overlay.ini`). Only
//! the clock's follow the screen's height. Each element is drawn once with its shadow (a
//! `Sprite`) and only drawn again when it changes; a frame where nothing changed is not drawn at all.

use crate::{
    battery,
    config::{overlay_dpi, Config},
    font::{Font, Fonts},
    gesture::SwipeView,
    icons::NetIcon,
    shadow::{Rect, Sprite},
    status::Status,
    texts::{hint_text, locked_text},
    wallpaper::{self, Backdrop, Stills},
};
use std::{path::PathBuf, time::Duration, time::Instant};
use tiny_skia::{FillRule, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

const LOW: [u8; 3] = battery::LOW;

/// The clock, the greeter's own (the overlay's is a small one in its status line): the time's and
/// the date's size, their line height, and the space between the text and the screen's top and left
/// edges, relative to the screen's height.
const TIME_SIZE: f32 = 0.095;
const DATE_SIZE: f32 = 0.035;
const CLOCK_LINE: f32 = 1.25;
const CLOCK_MARGIN: f32 = 0.045;

// The rest has retrobox-overlay's sizes, weights and places (its src/ui/panel.rs, with the same
// names; change both), relative to its `unit`: the screen's height scaled to its density.
const REFERENCE_DPI: f32 = 158.0;
const REFERENCE_HEIGHT: f32 = 720.0;
const FONT_SIZE_SMALL: f32 = 0.0183;
const FONT_SIZE_MEDIUM: f32 = 0.0232;
const LINE_SPACING: f32 = 1.5;
/// The status line: bold small text, larger; its space to the screen's top and right edges; the
/// icons, from the height of the text's capitals; half the height of its digits.
const STATUS_SCALE: f32 = 1.25;
const SIDE_MARGIN: f32 = 0.0171;
const ICON_SCALE: f32 = 1.35;
const HALF_DIGIT: f32 = 0.355;
/// The help strip at the bottom of the screen: its height, its glyphs, and the space after one.
const HELP_HEIGHT: f32 = 0.0683;
const HELP_GLYPH: f32 = 0.0268;
const HELP_GAP: f32 = 0.0098;

/// What the screen says besides the clock: the greeter's state.
#[derive(Clone, Copy, Debug, Default)]
pub struct View<'a> {
    /// Brought up by a screen lock: a padlock and "Locked" at the bottom.
    pub locked: bool,
    /// The last attempt to continue failed: shown in red above the hint.
    pub error: Option<&'a str>,
    /// Lock screen: presses of the unlock button so far, and how many are needed. Dots once the
    /// first one is in; nothing before, so the screen does not say how to unlock.
    pub progress: (u32, u32),
    /// 0.0 = as drawn, 1.0 = black: the fade when it unlocks.
    pub fade: f32,
    /// A finger or the mouse is dragging. A circle with a padlock where it went down, a ring that
    /// fills with the distance, and the padlock open once letting go would unlock.
    pub swipe: Option<SwipeView>,
}

/// What the screen shows of the world: the clock's two lines, the network and the battery.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub time: String,
    pub date: String,
    pub status: Status,
}

/// What the still part of a frame (all but the pulsing hint and the swipe's circle) was drawn
/// from: the same again, and it is still right.
#[derive(Clone, PartialEq)]
struct BaseKey {
    info: Info,
    locked: bool,
    error: Option<String>,
    progress: (u32, u32),
    backdrop: u64,
}

/// What the moving part was drawn from.
#[derive(Clone, Copy, PartialEq)]
struct MovingKey {
    pulse: Option<u8>,
    swipe: Option<SwipeView>,
}

/// Where things go on a screen of a size.
struct Layout {
    /// The screen's size.
    w: f32,
    h: f32,
    /// The overlay's `unit`, and the scale of the greeter's own elements (the Switch's screen = 1).
    unit: f32,
    s: f32,
    /// The clock's left and top, its sizes and line heights.
    clock: (f32, f32),
    time: (f32, f32),
    date: (f32, f32),
    /// The status line: its right edge, its top, the text's size and line height, the icons' size.
    status: (f32, f32),
    status_text: (f32, f32),
    icon: f32,
    /// The bottom line's strip: its top and its height.
    strip: (f32, f32),
}

impl Layout {
    fn new(w: f32, h: f32, dpi: f32) -> Self {
        let unit = if dpi > 0.0 { dpi * REFERENCE_HEIGHT / REFERENCE_DPI } else { h };
        let px = unit * FONT_SIZE_SMALL * STATUS_SCALE;
        let line = px * LINE_SPACING;
        let margin = (unit * SIDE_MARGIN).round();
        // the empty space above the digits in their line is not part of the margin
        let lead = ((line - 2.0 * HALF_DIGIT * px) / 3.0).max(0.0);
        let strip = (unit * HELP_HEIGHT).round();
        Self {
            w,
            h,
            unit,
            s: unit / 1080.0,
            clock: (h * CLOCK_MARGIN, h * CLOCK_MARGIN),
            time: (h * TIME_SIZE, h * TIME_SIZE * CLOCK_LINE),
            date: (h * DATE_SIZE, h * DATE_SIZE * CLOCK_LINE),
            status: (w - margin, (margin - lead).floor()),
            status_text: (px, line),
            icon: (px * 0.7 * ICON_SCALE).round().max(1.0),
            strip: (h - strip, strip),
        }
    }

    /// The middle of the dots, over the bottom line.
    fn dots(&self) -> f32 {
        self.strip.0 - 12.0 * self.s
    }
}

/// A screen to draw on (a window, an output): its frame and what was drawn into it, kept for the
/// next frame.
pub struct Canvas {
    /// What is on screen.
    pix: Pixmap,
    /// Its still part (the background, the wallpaper, the still elements), what it was drawn from,
    /// and where the moving part went over it in `pix`: a moving part only needs that put back.
    base: Option<Pixmap>,
    base_key: Option<BaseKey>,
    moving: (Option<MovingKey>, Option<Rect>),
    layout: Option<Layout>,
    stills: Stills,
    clock: Option<((String, String, bool), Sprite)>,
    status: Option<(Status, Sprite)>,
    bottom: Option<((bool, String), Sprite)>,
    error: Option<(String, Sprite)>,
    dots: Option<((u32, u32), Sprite)>,
}

impl Canvas {
    pub fn new(w: u32, h: u32) -> Option<Self> {
        Some(Self {
            pix: Pixmap::new(w.max(1), h.max(1))?,
            base: None,
            base_key: None,
            moving: (None, None),
            layout: None,
            stills: Stills::default(),
            clock: None,
            status: None,
            bottom: None,
            error: None,
            dots: None,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.pix.width(), self.pix.height())
    }

    pub fn pixmap(&self) -> &Pixmap {
        &self.pix
    }

    /// Draw all of the next frame even if nothing changed (the window was covered, the buffer is
    /// new).
    pub fn invalidate(&mut self) {
        self.base_key = None;
    }

    /// `r` of the frame as the screen wants it (B, G, R, then `alpha`), into `out`: either at the
    /// same place of a buffer the size of the screen, or `packed`, row after row of `r` alone.
    pub fn write_bgra(&self, r: Rect, alpha: u8, out: &mut [u8], packed: bool) {
        let Some(r) = r.clip(self.pix.width(), self.pix.height()) else { return };
        let stride = self.pix.width() as usize * 4;
        let (x0, len) = (r.x as usize * 4, r.w as usize * 4);
        for (i, y) in (r.y as usize..(r.y + r.h) as usize).enumerate() {
            let from = &self.pix.data()[y * stride + x0..][..len];
            let at = if packed { i * len } else { y * stride + x0 };
            for (d, s) in out[at..at + len].chunks_exact_mut(4).zip(from.chunks_exact(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = alpha;
            }
        }
    }

    fn full(&self) -> Rect {
        Rect { x: 0, y: 0, w: self.pix.width() as i32, h: self.pix.height() as i32 }
    }
}

/// Keeps `slot`'s sprite while its key is the same; makes it again otherwise.
fn cached<K: PartialEq>(slot: &mut Option<(K, Sprite)>, key: K, make: impl FnOnce() -> Option<Sprite>) -> Option<&Sprite> {
    if slot.as_ref().is_none_or(|(k, _)| *k != key) {
        *slot = make().map(|sprite| (key, sprite));
    }
    slot.as_ref().map(|(_, sprite)| sprite)
}

pub struct Renderer {
    fonts: Fonts,
    dpi: f32,
    backdrop: Backdrop,
}

impl Renderer {
    /// `homes`: whose `~/.local/share/retrobox/wallpapers` and `overlay.ini` count (the greeter's,
    /// the user's).
    pub fn new(cfg: &Config, homes: &[PathBuf]) -> Result<Self, String> {
        let dirs = wallpaper::dirs(homes);
        let backdrop = Backdrop::new(&cfg.wallpaper, &dirs, Duration::from_secs(cfg.wallpaper_interval.into()));
        Ok(Self { fonts: Fonts::new(&cfg.font)?, dpi: overlay_dpi(homes), backdrop })
    }

    /// Waits for the wallpaper (for a single frame: `--png`).
    pub fn settle(&mut self, size: (u32, u32)) {
        self.backdrop.settle(size);
    }

    /// One frame, as a new image (`--png`).
    pub fn render(&mut self, w: u32, h: u32, cfg: &Config, info: &Info, view: View, t: f32) -> Option<Pixmap> {
        let mut canvas = Canvas::new(w, h)?;
        self.draw(&mut canvas, cfg, info, view, t, Instant::now());
        Some(canvas.pix)
    }

    /// Draws the frame for `now` into `canvas`, and says what of it changed (None: nothing, the
    /// frame is still right). `t`: seconds, for the hint's slow pulse.
    pub fn draw(&mut self, canvas: &mut Canvas, cfg: &Config, info: &Info, view: View, t: f32, now: Instant) -> Option<Rect> {
        self.backdrop.tick(canvas.size(), now);
        let (w, h) = (canvas.pix.width() as f32, canvas.pix.height() as f32);
        let layout = canvas.layout.get_or_insert_with(|| Layout::new(w, h, self.dpi));
        let base_key = BaseKey {
            info: info.clone(),
            locked: view.locked,
            error: view.error.map(str::to_owned),
            progress: view.progress,
            backdrop: self.backdrop.generation(),
        };
        let moving_key = MovingKey { pulse: (!view.locked).then(|| (pulse(t) * 64.0) as u8), swipe: view.swipe };
        // the whole screen changes by itself: a wallpaper moving or fading, the fade to black
        let animated = self.backdrop.animating(now) || view.fade > 0.0;

        if !animated && canvas.base.is_some() && canvas.base_key.as_ref() == Some(&base_key) {
            if canvas.moving.0 == Some(moving_key) {
                return None;
            }
            // only the moving part: put back what it covered, and draw it again
            let old = canvas.moving.1.take();
            if let (Some(r), Some(base)) = (old, &canvas.base) {
                copy_rect(base, &mut canvas.pix, r);
            }
            let new = self.draw_moving(canvas, cfg, view, moving_key);
            canvas.moving = (Some(moving_key), new);
            let size = canvas.size();
            return match (old, new) {
                (Some(a), Some(b)) => a.union(b).clip(size.0, size.1),
                (a, b) => a.or(b).and_then(|r| r.clip(size.0, size.1)),
            };
        }

        // all of it: the still part (kept apart while it stays still), then the moving one
        let size = (canvas.pix.width(), canvas.pix.height());
        let mut still = if animated { None } else { canvas.base.take().filter(|b| (b.width(), b.height()) == size) };
        {
            let target = match still.as_mut() {
                Some(base) => base,
                None if animated => &mut canvas.pix,
                None => {
                    still = Pixmap::new(canvas.pix.width(), canvas.pix.height());
                    still.as_mut().unwrap_or(&mut canvas.pix)
                }
            };
            wallpaper::draw(&self.backdrop, &mut canvas.stills, target, cfg.background, now);
            Self::draw_still(&mut self.fonts, layout, (&mut canvas.clock, &mut canvas.status, &mut canvas.bottom, &mut canvas.error, &mut canvas.dots), target, cfg, info, view);
        }
        if let Some(base) = &still {
            canvas.pix.data_mut().copy_from_slice(base.data());
        }
        canvas.base = still;
        canvas.base_key = (!animated).then_some(base_key);
        let moved = self.draw_moving(canvas, cfg, view, moving_key);
        canvas.moving = (Some(moving_key), moved);
        fade_to_black(&mut canvas.pix, view.fade);
        Some(canvas.full())
    }

    /// The elements that stay as they are between two changes: the clock, the status line, the
    /// lock screen's padlock, the dots, the error.
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn draw_still(
        fonts: &mut Fonts,
        layout: &Layout,
        (clock_slot, status_slot, bottom_slot, error_slot, dots_slot): (
            &mut Option<((String, String, bool), Sprite)>,
            &mut Option<(Status, Sprite)>,
            &mut Option<((bool, String), Sprite)>,
            &mut Option<(String, Sprite)>,
            &mut Option<((u32, u32), Sprite)>,
        ),
        target: &mut Pixmap,
        cfg: &Config,
        info: &Info,
        view: View,
    ) {
        let fg = cfg.foreground;
        let clock_key = (info.time.clone(), info.date.clone(), cfg.show_date);
        if let Some(sprite) = cached(clock_slot, clock_key, || clock(&mut fonts.regular, layout, info, cfg.show_date, fg)) {
            sprite.draw(target, 1.0);
        }
        let mut shown = info.status;
        shown.battery = shown.battery.filter(|_| cfg.show_battery);
        shown.network = shown.network.filter(|_| cfg.show_network);
        if let Some(sprite) = cached(status_slot, shown, || status(&mut fonts.bold, layout, shown, fg)) {
            sprite.draw(target, 1.0);
        }
        if view.locked {
            let text = locked_text(&cfg.language()).to_owned();
            if let Some(sprite) = cached(bottom_slot, (true, text.clone()), || bottom_line(&mut fonts.regular, layout, true, &text, cfg)) {
                sprite.draw(target, 1.0);
            }
        }
        // the run of presses: the same at the login and the lock screen
        let (done, needed) = view.progress;
        if done > 0 && needed > 1 {
            let at = (layout.w / 2.0, layout.dots());
            if let Some(sprite) = cached(dots_slot, (done.min(needed), needed), || dots(layout, done.min(needed), needed, at, cfg)) {
                sprite.draw(target, 1.0);
            }
        }
        if let Some(msg) = view.error.filter(|m| !m.is_empty()) {
            if let Some(sprite) = cached(error_slot, msg.to_owned(), || error(&mut fonts.regular, layout, msg)) {
                sprite.draw(target, 1.0);
            }
        }
    }

    /// The elements that move by themselves: the login screen's hint, pulsing slowly, and the
    /// circle of a swipe. Where they went.
    fn draw_moving(&mut self, canvas: &mut Canvas, cfg: &Config, view: View, key: MovingKey) -> Option<Rect> {
        let layout = canvas.layout.as_ref()?;
        let mut area: Option<Rect> = None;
        if let Some(pulse) = key.pulse {
            let lang = cfg.language();
            let text = if cfg.hint.is_empty() { hint_text(&lang, cfg.unlock_presses) } else { cfg.hint.clone() };
            let font = &mut self.fonts.regular;
            if let Some(sprite) = cached(&mut canvas.bottom, (false, text.clone()), || bottom_line(font, layout, false, &text, cfg)) {
                sprite.draw(&mut canvas.pix, 0.62 + 0.38 * f32::from(pulse) / 64.0);
                area = Some(sprite.bounds());
            }
        }
        if let Some(sprite) = view.swipe.and_then(|sw| swipe(layout, sw, cfg)) {
            sprite.draw(&mut canvas.pix, 1.0);
            area = Some(area.map_or(sprite.bounds(), |a| a.union(sprite.bounds())));
        }
        area
    }
}

/// `r` of `from` into `to` (the same size).
fn copy_rect(from: &Pixmap, to: &mut Pixmap, r: Rect) {
    let Some(r) = r.clip(to.width(), to.height()) else { return };
    let stride = to.width() as usize * 4;
    let (x0, x1) = (r.x as usize * 4, (r.x + r.w) as usize * 4);
    for y in r.y as usize..(r.y + r.h) as usize {
        let row = y * stride;
        to.data_mut()[row + x0..row + x1].copy_from_slice(&from.data()[row + x0..row + x1]);
    }
}

/// The hint's slow pulse, 0 to 1.
fn pulse(t: f32) -> f32 {
    0.5 + 0.5 * (t * std::f32::consts::TAU / 2.4).sin()
}

/// The time and, under it, the date, at the top left: the overlay's clock.
fn clock(font: &mut Font, l: &Layout, info: &Info, show_date: bool, fg: [u8; 3]) -> Option<Sprite> {
    let ((x, top), (time_px, time_lh), (date_px, date_lh)) = (l.clock, l.time, l.date);
    let width = font.measure(&info.time, time_px).max(if show_date { font.measure(&info.date, date_px) } else { 0.0 });
    let height = time_lh + if show_date { date_lh * 1.5 } else { 0.0 };
    let time_base = top + font.baseline(time_px, time_lh);
    // the date's line in a box half a line taller, centred in it (as the overlay's)
    let date_base = top + time_lh + date_lh * 0.25 + font.baseline(date_px, date_lh);
    Sprite::new((x, top, width, height), l.h as u32, |pix, (dx, dy)| {
        font.draw(pix, &info.time, time_px, x + dx, time_base + dy, fg, 1.0);
        if show_date {
            font.draw(pix, &info.date, date_px, x + dx, date_base + dy, fg, 1.0);
        }
    })
}

/// The overlay's status line at the top right, in bold, right to left: the battery's percentage,
/// the battery, the network.
fn status(font: &mut Font, l: &Layout, st: Status, fg: [u8; 3]) -> Option<Sprite> {
    if st.battery.is_none() && st.network.is_none() {
        return None;
    }
    let ((right, top), (px, lh), icon) = (l.status, l.status_text, l.icon);
    // whole pixels, as the overlay's text goes
    let base = (top + font.baseline(px, lh)).floor();
    // the icons centred on the digits' ink, not on the line
    let icon_top = (base - font.digits_middle(px) - icon / 2.0).round();
    let gap = icon * 0.6;
    let percent = st.battery.map(|b| format!("{}%", b.percent));
    let percent_w = percent.as_deref().map_or(0.0, |p| font.measure(p, px) + 1.0);
    let battery_w = if st.battery.is_some() { battery::width(icon) } else { 0.0 };
    let mut width = 0.0;
    if st.battery.is_some() {
        width += percent_w + icon * 0.25 + battery_w;
    }
    if st.network.is_some() {
        width += if st.battery.is_some() { gap } else { 0.0 } + icon;
    }
    let left = right - width;
    Sprite::new((left, top.min(icon_top), width, lh.max(icon)), l.h as u32, |pix, (dx, dy)| {
        let mut x = right + dx;
        let color = tiny_skia::Color::from_rgba8(fg[0], fg[1], fg[2], 255);
        if let (Some(b), Some(p)) = (st.battery, percent.as_deref()) {
            x -= percent_w;
            font.draw(pix, p, px, x + 1.0, base + dy, fg, 1.0);
            x -= icon * 0.25 + battery_w;
            if let Some(image) = battery::render(b.percent, b.charging, icon, color) {
                blit(pix, &image, (x, icon_top + dy));
            }
            x -= gap;
        }
        if let Some(net) = st.network {
            x -= icon;
            if let Some(image) = NetIcon::of(net).render(icon as u32, fg) {
                blit(pix, &image, (x, icon_top + dy));
            }
        }
    })
}

fn blit(pix: &mut Pixmap, image: &Pixmap, (x, y): (f32, f32)) {
    pix.draw_pixmap(x.round() as i32, y.round() as i32, image.as_ref(), &tiny_skia::PixmapPaint::default(), Transform::identity(), None);
}

/// The bottom line, like a prompt of the overlay's help strip but centred: the login screen's hint,
/// or the lock screen's padlock and "Locked".
fn bottom_line(font: &mut Font, l: &Layout, locked: bool, text: &str, cfg: &Config) -> Option<Sprite> {
    let ((top, height), px) = (l.strip, l.unit * FONT_SIZE_SMALL);
    let base = top + font.baseline(px, height);
    let tw = font.measure(text, px);
    let glyph = (l.unit * HELP_GLYPH).round();
    // the padlock, as high as a glyph: its shackle is about half its width over its body
    let (iw, gap) = if locked { (glyph * 0.68, (l.unit * HELP_GAP).round()) } else { (0.0, 0.0) };
    let width = iw + gap + tw;
    let x0 = (l.w - width) / 2.0;
    let fg = cfg.foreground;
    Sprite::new((x0, top + (height - glyph) / 2.0, width, glyph), l.h as u32, |pix, (dx, dy)| {
        if locked {
            padlock(pix, x0 + dx, top + (height + glyph) / 2.0 + dy, iw, l.s, fg, 1.0, false);
        }
        font.draw(pix, text, px, x0 + iw + gap + dx, base + dy, fg, 1.0);
    })
}

/// What went wrong, over the dots, as large as the overlay's entries; shrunk rather than cut if it
/// is long.
fn error(font: &mut Font, l: &Layout, msg: &str) -> Option<Sprite> {
    let w = l.w;
    let mut px = l.unit * FONT_SIZE_MEDIUM;
    let mut mw = font.measure(msg, px);
    if mw > w * 0.92 {
        px *= w * 0.92 / mw;
        mw = font.measure(msg, px);
    }
    let (x, base) = ((w - mw) / 2.0, l.dots() - 40.0 * l.s);
    Sprite::new((x, base - px, mw, px * 1.3), l.h as u32, |pix, (dx, dy)| {
        font.draw(pix, msg, px, x + dx, base + dy, LOW, 1.0);
    })
}

/// `needed` dots centred on `centre`, the first `done` filled.
fn dots(l: &Layout, done: u32, needed: u32, centre: (f32, f32), cfg: &Config) -> Option<Sprite> {
    let s = l.s;
    let (r, gap) = (7.0 * s, 20.0 * s);
    let total = needed as f32 * 2.0 * r + (needed - 1) as f32 * gap;
    let x0 = centre.0 - total / 2.0;
    Sprite::new((x0 - 2.0 * s, centre.1 - r - 2.0 * s, total + 4.0 * s, 2.0 * r + 4.0 * s), l.h as u32, |pix, (dx, dy)| {
        for i in 0..needed {
            let cx = x0 + r + i as f32 * (2.0 * r + gap) + dx;
            let Some(c) = PathBuilder::from_circle(cx, centre.1 + dy, r) else { continue };
            if i < done {
                pix.fill_path(&c, &paint(cfg.accent, 1.0), FillRule::Winding, Transform::identity(), None);
            } else {
                let stroke = Stroke { width: 2.0 * s, ..Stroke::default() };
                pix.stroke_path(&c, &paint(cfg.foreground, 0.7), &stroke, Transform::identity(), None);
            }
        }
    })
}

/// Darkens every pixel towards black: `amount` 0.0 leaves the frame as it is, 1.0 makes it black.
/// (The frame is opaque, so scaling the colour channels is the whole job.)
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
fn swipe(l: &Layout, sw: SwipeView, cfg: &Config) -> Option<Sprite> {
    let s = l.s;
    let r = 46.0 * s;
    let room = r + 12.0 * s;
    let (left, right) = ((sw.origin.0 - room).min(sw.pos.0 - room), (sw.origin.0 + room).max(sw.pos.0 + room));
    let (top, bottom) = ((sw.origin.1 - room).min(sw.pos.1 - room), (sw.origin.1 + room).max(sw.pos.1 + room));
    Sprite::new((left, top, right - left, bottom - top), l.h as u32, |pix, (dx, dy)| {
        let moved = SwipeView { origin: (sw.origin.0 + dx, sw.origin.1 + dy), pos: (sw.pos.0 + dx, sw.pos.1 + dy), ..sw };
        swipe_feedback(pix, moved, s, cfg);
    })
}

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
            pix.stroke_path(&p, &paint(if sw.armed { accent } else { fg }, 0.45), &stroke(2.0 * s), Transform::identity(), None);
        }
        if let Some(c) = PathBuilder::from_circle(px, py, 7.0 * s) {
            pix.fill_path(&c, &paint(if sw.armed { accent } else { fg }, 0.7), FillRule::Winding, Transform::identity(), None);
        }
    }

    // The disc: faint while it would not unlock, the accent once it would.
    if let Some(c) = PathBuilder::from_circle(cx, cy, r) {
        let (rgb, a) = if sw.armed { (accent, 0.95) } else { (fg, 0.15) };
        pix.fill_path(&c, &paint(rgb, a), FillRule::Winding, Transform::identity(), None);
        if !sw.armed {
            pix.stroke_path(&c, &paint(fg, 0.4), &stroke(2.0 * s), Transform::identity(), None);
        }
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
mod tests {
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

    #[test]
    fn an_unchanged_frame_is_not_drawn_again() {
        let cfg = Config::default();
        let Ok(mut r) = Renderer::new(&cfg, &[]) else { return }; // no font on this machine
        let mut canvas = Canvas::new(1280, 720).unwrap();
        let info = Info { time: "12:00:00".into(), date: "Today".into(), status: Status::default() };
        let view = View { locked: true, ..View::default() };
        let now = Instant::now();
        let full = Some(Rect { x: 0, y: 0, w: 1280, h: 720 });
        assert_eq!(r.draw(&mut canvas, &cfg, &info, view, 0.0, now), full);
        assert_eq!(r.draw(&mut canvas, &cfg, &info, view, 0.5, now), None, "the lock screen does not pulse");
        let later = Info { time: "12:00:01".into(), ..info.clone() };
        assert_eq!(r.draw(&mut canvas, &cfg, &later, view, 1.0, now), full);
        canvas.invalidate();
        assert_eq!(r.draw(&mut canvas, &cfg, &later, view, 1.0, now), full);
        // the login screen: only its hint pulses, and only it is drawn again
        let login = View { locked: false, ..View::default() };
        assert_eq!(r.draw(&mut canvas, &cfg, &later, login, 0.0, now), full);
        let hint = r.draw(&mut canvas, &cfg, &later, login, 0.6, now).expect("the hint pulsed");
        assert!(hint.y > 360 && hint.w < 1280, "{hint:?}");
        let before = canvas.pixmap().clone();
        let mut whole = Canvas::new(1280, 720).unwrap();
        r.draw(&mut whole, &cfg, &later, login, 0.6, now);
        assert!(before.data() == whole.pixmap().data(), "drawing a part gives the same frame as drawing all");
    }
}
