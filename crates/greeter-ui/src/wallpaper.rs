//! Wallpapers: one picked by its file name, or a carousel of all of them (`wallpaper =` in
//! greeter.ini), from the system's, the machine's and the user's folders. Pictures are decoded and
//! scaled on a thread of their own, so the screen is never held up by a large one: it shows the
//! plain background until the first is ready, and fades into it.
//!
//! In a carousel each picture stays `wallpaper_interval` seconds and fades into the next (`FADE`);
//! with Ken Burns, each one also pans and zooms slowly, along a path picked at random.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
    thread,
    time::{Duration, Instant, SystemTime},
};
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

pub use crate::config::Wallpaper as Choice;

/// Where the pictures are, the later folders winning for a file name: the packages', the
/// machine's, then the user's (`~` is the greeter's home, or the user's it logs in).
pub const SYSTEM_DIRS: [&str; 2] = ["/usr/share/retrobox/greeter/wallpapers", "/usr/local/share/retrobox/greeter/wallpapers"];
pub const USER_DIR: &str = ".local/share/retrobox/wallpapers";
const EXTENSIONS: [&str; 5] = ["jpg", "jpeg", "png", "webp", "bmp"];

/// The fade from one picture to the next (and from the plain background to the first).
pub const FADE: Duration = Duration::from_millis(800);
/// Ken Burns: the zoom at one end of a picture's path is at most this, at the other about 1.
const ZOOM: (f32, f32) = (1.12, 1.2);

/// The folders, the lowest priority first: the system's, then `homes`' (each `~/.local/share/...`).
pub fn dirs(homes: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = SYSTEM_DIRS.iter().map(PathBuf::from).collect();
    for home in homes {
        let dir = home.join(USER_DIR);
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

fn is_picture(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
        && path.is_file()
}

/// The pictures `choice` means, sorted by name: none, the one, or every one (a name in a later
/// folder hides the same name in an earlier one).
pub fn pictures(choice: &Choice, dirs: &[PathBuf]) -> Vec<PathBuf> {
    match choice {
        Choice::None => Vec::new(),
        Choice::File(name) => {
            let plain = !name.contains('/') && name != "." && name != "..";
            dirs.iter().rev().map(|d| d.join(name)).find(|p| plain && is_picture(p)).into_iter().collect()
        }
        Choice::Carousel { .. } => {
            let mut all = BTreeMap::new();
            for dir in dirs {
                for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                    let path = entry.path();
                    if is_picture(&path) {
                        all.insert(entry.file_name(), path);
                    }
                }
            }
            all.into_values().collect()
        }
    }
}

/// A decoded picture, scaled down to what the screen needs.
struct Picture {
    pixmap: Pixmap,
    opaque: bool,
}

/// Where a picture's path in a carousel goes: zoom and centre (0..1 of the room to move) at
/// its start and at its end.
#[derive(Clone, Copy, Debug)]
struct Motion {
    zoom: (f32, f32),
    from: (f32, f32),
    to: (f32, f32),
}

impl Motion {
    const STILL: Self = Self { zoom: (1.0, 1.0), from: (0.5, 0.5), to: (0.5, 0.5) };

    fn random(rng: &mut Rng) -> Self {
        let near = 1.0 + rng.unit() * 0.04;
        let far = ZOOM.0 + rng.unit() * (ZOOM.1 - ZOOM.0);
        let zoom = if rng.unit() < 0.5 { (near, far) } else { (far, near) };
        let mut point = || (0.15 + rng.unit() * 0.7, 0.15 + rng.unit() * 0.7);
        Self { zoom, from: point(), to: point() }
    }

    /// The picture onto a screen `size`, `t` (0..1) of the way along: covering it, centred on the
    /// path's point.
    fn transform(&self, image: (f32, f32), size: (f32, f32), t: f32) -> Transform {
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        let cover = (size.0 / image.0).max(size.1 / image.1);
        let scale = cover * lerp(self.zoom.0, self.zoom.1);
        let (fx, fy) = (lerp(self.from.0, self.to.0), lerp(self.from.1, self.to.1));
        // the room to move: what is left over on each side, split by the point
        let (spare_x, spare_y) = (image.0 * scale - size.0, image.1 * scale - size.1);
        Transform::from_row(scale, 0.0, 0.0, scale, -spare_x * fx, -spare_y * fy)
    }
}

/// A picture on screen: since when (its fade in starts there), and its path.
#[derive(Clone)]
struct Shot {
    id: u64,
    picture: Arc<Picture>,
    since: Instant,
    motion: Motion,
}

/// Asks the thread for a picture, and what came back.
struct Loader {
    ask: mpsc::Sender<(usize, PathBuf, (u32, u32))>,
    got: mpsc::Receiver<(usize, Option<Picture>)>,
    waiting: bool,
}

impl Loader {
    fn spawn() -> Option<Self> {
        let (ask, todo) = mpsc::channel::<(usize, PathBuf, (u32, u32))>();
        let (done, got) = mpsc::channel();
        thread::Builder::new()
            .name("wallpapers".into())
            .spawn(move || {
                for (index, path, room) in todo {
                    let picture = decode(&path, room).map_err(|e| eprintln!("retrobox-greeter: {}: {e}", path.display())).ok();
                    if done.send((index, picture)).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self { ask, got, waiting: false })
    }
}

/// Decodes a picture (turned as its EXIF says) and scales it down so that it still covers `room`.
fn decode(path: &Path, room: (u32, u32)) -> Result<Picture, String> {
    use image::{imageops::FilterType, ImageDecoder, ImageReader};
    let mut decoder = ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .into_decoder()
        .map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().ok();
    let mut image = image::DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    if let Some(o) = orientation {
        image.apply_orientation(o);
    }
    let (w, h) = (image.width() as f32, image.height() as f32);
    let cover = (room.0 as f32 / w).max(room.1 as f32 / h);
    if cover < 1.0 {
        let (nw, nh) = ((w * cover).ceil().max(1.0) as u32, (h * cover).ceil().max(1.0) as u32);
        image = image.resize_exact(nw, nh, FilterType::Triangle);
    }
    let opaque = !image.color().has_alpha();
    let rgba = image.into_rgba8();
    let (w, h) = rgba.dimensions();
    let mut data = rgba.into_raw();
    if !opaque {
        for px in data.chunks_exact_mut(4) {
            let a = u32::from(px[3]);
            for c in &mut px[..3] {
                *c = ((u32::from(*c) * a + 127) / 255) as u8;
            }
        }
    }
    let pixmap = Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(w, h).ok_or("empty picture")?).ok_or("bad picture size")?;
    Ok(Picture { pixmap, opaque })
}

/// The wallpapers of a screen: which picture is up, which comes next, and how they are drawn.
pub struct Backdrop {
    files: Vec<PathBuf>,
    kenburns: bool,
    carousel: bool,
    interval: Duration,
    /// The order the carousel goes through, shuffled at every round.
    order: Vec<usize>,
    next: usize,
    loader: Option<Loader>,
    /// What the loader brought, waiting for its turn.
    ready: Option<Arc<Picture>>,
    current: Option<Shot>,
    previous: Option<Shot>,
    /// The screen size the pictures are scaled for.
    room: (u32, u32),
    rng: Rng,
    ids: u64,
}

impl Backdrop {
    pub fn new(choice: &Choice, dirs: &[PathBuf], interval: Duration) -> Self {
        let files = pictures(choice, dirs);
        let carousel = matches!(choice, Choice::Carousel { .. }) && files.len() > 1;
        // Ken Burns only goes with a carousel (of more than one picture)
        let kenburns = carousel && matches!(choice, Choice::Carousel { kenburns: true });
        if *choice != Choice::None && files.is_empty() {
            eprintln!("retrobox-greeter: wallpaper: no picture for {choice:?} in {dirs:?}");
        }
        let mut rng = Rng::new();
        let mut order: Vec<usize> = (0..files.len()).collect();
        rng.shuffle(&mut order);
        Self {
            files,
            kenburns,
            carousel,
            interval,
            order,
            next: 0,
            loader: None,
            ready: None,
            current: None,
            previous: None,
            room: (0, 0),
            rng,
            ids: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// What changes on screen by itself: a fade, or the Ken Burns' motion.
    pub fn animating(&self, now: Instant) -> bool {
        self.current.as_ref().is_some_and(|s| self.kenburns || now < s.since + FADE)
    }

    /// Changes when the picture on screen does (a still screen can be left as it is meanwhile).
    pub fn generation(&self) -> u64 {
        self.ids
    }

    /// Once per frame, before drawing a screen `size`: asks for the next picture, takes what the
    /// loader finished, and puts it up when its turn comes.
    pub fn tick(&mut self, size: (u32, u32), now: Instant) {
        if self.files.is_empty() || size.0 == 0 || size.1 == 0 {
            return;
        }
        // room for the zoom, for the largest screen asked about
        let zoom = if self.kenburns { ZOOM.1 } else { 1.0 };
        let room = ((size.0 as f32 * zoom).ceil() as u32, (size.1 as f32 * zoom).ceil() as u32);
        self.room = (self.room.0.max(room.0), self.room.1.max(room.1));
        if self.loader.is_none() {
            self.loader = Loader::spawn();
            if self.loader.is_none() {
                self.files.clear();
                return;
            }
        }
        self.receive();
        self.ask();
        let due = self.current.as_ref().is_none_or(|s| self.carousel && now >= s.since + self.interval);
        if due {
            if let Some(picture) = self.ready.take() {
                self.ids += 1;
                let motion = if self.kenburns { Motion::random(&mut self.rng) } else { Motion::STILL };
                self.previous = self.current.take();
                self.current = Some(Shot { id: self.ids, picture, since: now, motion });
                self.ask();
            }
        }
        if self.previous.as_ref().is_some_and(|_| self.current.as_ref().is_some_and(|c| now >= c.since + FADE)) {
            self.previous = None;
        }
    }

    /// Blocks until the first picture is up (or none can be): for a single frame (`--png`).
    pub fn settle(&mut self, size: (u32, u32)) {
        let start = Instant::now();
        while !self.files.is_empty() && self.current.is_none() && start.elapsed() < Duration::from_secs(10) {
            self.tick(size, Instant::now());
            thread::sleep(Duration::from_millis(5));
        }
        if let Some(shot) = self.current.as_mut() {
            shot.since -= FADE;
        }
    }

    fn receive(&mut self) {
        let Some(loader) = self.loader.as_mut() else { return };
        while let Ok((index, picture)) = loader.got.try_recv() {
            loader.waiting = false;
            match picture {
                Some(p) => self.ready = Some(Arc::new(p)),
                // unreadable: out of the carousel
                None => {
                    self.files.remove(index);
                    self.order = (0..self.files.len()).collect();
                    self.rng.shuffle(&mut self.order);
                    self.next = 0;
                    self.carousel &= self.files.len() > 1;
                    self.kenburns &= self.carousel;
                }
            }
        }
    }

    /// The next picture, while none is on its way or waiting (one ahead is enough).
    fn ask(&mut self) {
        let Some(loader) = self.loader.as_mut() else { return };
        if loader.waiting || self.ready.is_some() || self.files.is_empty() {
            return;
        }
        // a single picture: once
        if !self.carousel && self.current.is_some() {
            return;
        }
        if self.next >= self.order.len() {
            let last = self.order.last().copied();
            self.rng.shuffle(&mut self.order);
            // the same one twice in a row only if there is just one
            if self.order.len() > 1 && self.order.first().copied() == last {
                self.order.swap(0, 1);
            }
            self.next = 0;
        }
        let index = self.order[self.next];
        self.next += 1;
        loader.waiting = loader.ask.send((index, self.files[index].clone(), self.room)).is_ok();
    }

    /// The pictures to draw, bottom first, with their opacity and where along its path each is.
    fn layers(&self, now: Instant) -> Vec<(&Shot, f32, f32)> {
        let span = (self.interval + FADE).as_secs_f32();
        let along = |shot: &Shot| now.saturating_duration_since(shot.since).as_secs_f32();
        let mut layers = Vec::with_capacity(2);
        if let Some(shot) = &self.previous {
            layers.push((shot, 1.0, (along(shot) / span).min(1.0)));
        }
        if let Some(shot) = &self.current {
            let shown = along(shot);
            layers.push((shot, (shown / FADE.as_secs_f32()).min(1.0), (shown / span).min(1.0)));
        }
        layers
    }
}

/// A screen's copy of the still pictures, scaled to it once: drawn by copying.
#[derive(Default)]
pub struct Stills {
    scaled: Vec<(u64, Pixmap)>,
}

impl Stills {
    fn get(&mut self, shot: &Shot, size: (u32, u32)) -> Option<&Pixmap> {
        if !self.scaled.iter().any(|(id, p)| *id == shot.id && (p.width(), p.height()) == size) {
            let mut pixmap = Pixmap::new(size.0, size.1)?;
            let image = &shot.picture.pixmap;
            let transform = Motion::STILL.transform((image.width() as f32, image.height() as f32), (size.0 as f32, size.1 as f32), 0.0);
            let paint = PixmapPaint { quality: FilterQuality::Bicubic, ..PixmapPaint::default() };
            pixmap.draw_pixmap(0, 0, image.as_ref(), &paint, transform, None);
            // the one on screen and the one fading out are all that is needed
            self.scaled.retain(|(id, _)| *id + 1 >= shot.id);
            self.scaled.push((shot.id, pixmap));
        }
        self.scaled.iter().find(|(id, _)| *id == shot.id).map(|(_, p)| p)
    }
}

/// Fills the frame with the plain `background` and the wallpapers over it: from the topmost one
/// that hides all below it (most of the time, the only one).
pub fn draw(backdrop: &Backdrop, stills: &mut Stills, frame: &mut Pixmap, background: [u8; 3], now: Instant) {
    let size = (frame.width(), frame.height());
    let screen = (size.0 as f32, size.1 as f32);
    let layers = backdrop.layers(now);
    let hides = |&(shot, opacity, _): &(&Shot, f32, f32)| opacity >= 1.0 && shot.picture.opaque;
    let from = layers.iter().rposition(hides);
    if from.is_none() {
        frame.fill(tiny_skia::Color::from_rgba8(background[0], background[1], background[2], 255));
    }
    for &(shot, opacity, along) in &layers[from.unwrap_or(0)..] {
        let image = &shot.picture.pixmap;
        if backdrop.kenburns {
            let t = shot.motion.transform((image.width() as f32, image.height() as f32), screen, along);
            let opacity = if shot.picture.opaque { opacity } else { opacity.min(0.999) };
            scale_onto(frame, image, (t.sx, t.tx, t.ty), opacity);
        } else if let Some(still) = stills.get(shot, size) {
            if opacity >= 1.0 && shot.picture.opaque {
                frame.data_mut().copy_from_slice(still.data());
            } else {
                let paint = PixmapPaint { opacity, ..PixmapPaint::default() };
                frame.draw_pixmap(0, 0, still.as_ref(), &paint, Transform::identity(), None);
            }
        }
    }
}

/// Where each output pixel's sample falls along one axis, in pixels (`stride` a step): the first
/// source pixel, the step to the next one (none past the edge), and the next one's weight (0..=256).
fn taps(out: u32, scale: f32, offset: f32, len: u32, stride: usize) -> Vec<(usize, usize, u32)> {
    let last = len.saturating_sub(1);
    (0..out)
        .map(|i| {
            let at = ((i as f32 + 0.5 - offset) / scale - 0.5).clamp(0.0, last as f32);
            let first = (at.floor() as u32).min(last);
            let step = if first < last { stride } else { 0 };
            (first as usize * stride, step, ((at - first as f32) * 256.0) as u32)
        })
        .collect()
}

/// The picture scaled by `scale` and moved by (`tx`, `ty`) onto the frame, at `opacity` (at 1, it
/// is taken as opaque and replaces what was there): bilinear,
/// in fixed point, as a picture's motion is no more than that (tiny-skia's general pipeline is
/// several times slower for it, and Ken Burns draws a whole screen every frame).
fn scale_onto(frame: &mut Pixmap, image: &Pixmap, (scale, tx, ty): (f32, f32, f32), opacity: f32) {
    debug_assert!(scale > 0.0);
    let (fw, iw) = (frame.width() as usize, image.width() as usize);
    let cols = taps(frame.width(), scale, tx, image.width(), 1);
    let rows = taps(frame.height(), scale, ty, image.height(), iw);
    // the source columns the frame takes: only they are blended between two rows
    let first = cols.first().map_or(0, |c| c.0);
    let span = cols.last().map_or(0, |c| c.0 + c.1 + 1) - first;
    let mut between = vec![0u64; span];
    let pixels = image.data();
    let alpha = if opacity >= 1.0 { 256 } else { (opacity.max(0.0) * 255.0) as u64 };
    let dst = frame.data_mut();
    for (y, &(top, next_row, wy)) in rows.iter().enumerate() {
        // down: the two source rows, blended into one
        let upper = &pixels[(top + first) * 4..(top + first + span) * 4];
        let lower = &pixels[(top + next_row + first) * 4..(top + next_row + first + span) * 4];
        for ((b, u), l) in between.iter_mut().zip(upper.chunks_exact(4)).zip(lower.chunks_exact(4)) {
            *b = lerp(spread4(u), spread4(l), wy);
        }
        // across: that row, sampled for each pixel of the frame
        let out = &mut dst[y * fw * 4..(y + 1) * fw * 4];
        for (px, &(left, step, wx)) in out.chunks_exact_mut(4).zip(&cols) {
            let at = left - first;
            let mut value = lerp(between[at], between[at + step], wx);
            if alpha < 256 {
                // premultiplied: what shows through is what the sample leaves uncovered
                value = ((value * alpha) >> 8) & LANES;
                value = saturate(value + div255(spread4(px) * (255 - (value >> 48))));
            }
            px.copy_from_slice(&gather(value).to_le_bytes());
        }
    }
}

fn spread4(p: &[u8]) -> u64 {
    u64::from(p[0]) | u64::from(p[1]) << 16 | u64::from(p[2]) << 32 | u64::from(p[3]) << 48
}

/// The four channels of a pixel, one in each 16-bit lane of a u64: the arithmetic below works on
/// all four at once.
const LANES: u64 = 0x00ff_00ff_00ff_00ff;
const ONES: u64 = 0x0001_0001_0001_0001;

fn gather(v: u64) -> u32 {
    (v & 0xff | (v >> 8) & 0xff00 | (v >> 16) & 0xff_0000 | (v >> 24) & 0xff00_0000) as u32
}

/// From `p` to `q` by `w` of 256 (in 128ths: 255 x 128 still fits in a lane).
fn lerp(p: u64, q: u64, w: u32) -> u64 {
    let w = u64::from(w >> 1);
    ((p * (128 - w) + q * w) >> 7) & LANES
}

/// Each lane divided by 255, rounded (each lane up to 255 x 255).
fn div255(v: u64) -> u64 {
    let t = v + ONES * 128;
    ((t + ((t >> 8) & LANES)) >> 8) & LANES
}

/// Each lane held to 255 (each lane up to 510).
fn saturate(v: u64) -> u64 {
    let over = (v >> 8) & LANES;
    (v | (over * 0xff)) & LANES
}

/// xorshift64*: enough to pick paths and shuffle, without a crate.
struct Rng(u64);

impl Rng {
    fn new() -> Self {
        let t = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64);
        Self((t ^ (u64::from(std::process::id()) << 32)) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// 0..1.
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, (self.next() % (i as u64 + 1)) as usize);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str, files: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rbx-wall-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for f in files {
            fs::write(dir.join(f), b"x").unwrap();
        }
        dir
    }

    #[test]
    fn later_folders_win_and_only_pictures_count() {
        let a = folder("a", &["one.jpg", "two.PNG", "notes.txt"]);
        let b = folder("b", &["two.PNG", "three.webp", "four.bmp"]);
        let dirs = [a.clone(), b.clone()];
        let all = pictures(&Choice::Carousel { kenburns: false }, &dirs);
        assert_eq!(all.len(), 4, "{all:?}");
        assert!(all.contains(&b.join("two.PNG")) && !all.contains(&a.join("two.PNG")));
        assert_eq!(pictures(&Choice::File("two.PNG".into()), &dirs), vec![b.join("two.PNG")]);
        assert!(pictures(&Choice::File("notes.txt".into()), &dirs).is_empty(), "not a picture");
        assert!(pictures(&Choice::File("../a/one.jpg".into()), &dirs).is_empty(), "a name, not a path");
        assert!(pictures(&Choice::File("nope.jpg".into()), &dirs).is_empty());
        let _ = (fs::remove_dir_all(a), fs::remove_dir_all(b));
    }

    #[test]
    fn the_motion_always_covers_the_screen() {
        let mut rng = Rng::new();
        let (image, screen) = ((2400.0, 1600.0), (1280.0, 720.0));
        for _ in 0..200 {
            let m = Motion::random(&mut rng);
            for t in [0.0, 0.3, 1.0] {
                let tr = m.transform(image, screen, t);
                let (x0, y0) = (tr.tx, tr.ty);
                let (x1, y1) = (x0 + image.0 * tr.sx, y0 + image.1 * tr.sy);
                assert!(x0 <= 0.01 && y0 <= 0.01 && x1 >= screen.0 - 0.01 && y1 >= screen.1 - 0.01, "{m:?} at {t}");
            }
        }
    }

    #[test]
    fn the_scaler_matches_the_picture() {
        // a 2x2 picture, 4 times larger: corners keep their colours, the middle is between
        let mut image = Pixmap::new(2, 2).unwrap();
        image.data_mut().copy_from_slice(&[0, 0, 0, 255, 200, 0, 0, 255, 0, 200, 0, 255, 200, 200, 0, 255]);
        let mut frame = Pixmap::new(8, 8).unwrap();
        scale_onto(&mut frame, &image, (4.0, 0.0, 0.0), 1.0);
        let px = |frame: &Pixmap, x: u32, y: u32| frame.pixel(x, y).unwrap();
        assert_eq!((px(&frame, 0, 0).red(), px(&frame, 0, 0).alpha()), (0, 255));
        assert_eq!((px(&frame, 7, 7).red(), px(&frame, 7, 7).green()), (200, 200));
        assert!((120..=130).contains(&px(&frame, 4, 0).red()), "{:?}", px(&frame, 4, 0));
        // at half opacity over white
        frame.fill(tiny_skia::Color::WHITE);
        scale_onto(&mut frame, &image, (4.0, 0.0, 0.0), 0.5);
        assert!((125..=130).contains(&px(&frame, 0, 0).red()), "{:?}", px(&frame, 0, 0));
    }

    #[test]
    fn decodes_and_scales_down_to_cover() {
        let dir = folder("dec", &[]);
        let path = dir.join("p.png");
        image::RgbImage::from_pixel(400, 100, image::Rgb([10, 20, 30])).save(&path).unwrap();
        let p = decode(&path, (100, 100)).unwrap();
        assert_eq!((p.pixmap.width(), p.pixmap.height()), (400, 100), "never scaled up");
        let p = decode(&path, (40, 5)).unwrap();
        assert_eq!((p.pixmap.width(), p.pixmap.height()), (40, 10), "the width covers 40 (and then the height 5)");
        assert!(p.opaque);
        let _ = fs::remove_dir_all(dir);
    }
}
