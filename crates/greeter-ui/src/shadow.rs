//! Drop shadows, for the white text and icons to stand out on light wallpapers: not offset, only
//! blurred. Each element is drawn once into its own small layer (a `Sprite`) with its shadow already
//! under it, and that layer is what every frame puts on screen: the blur is paid when the element
//! changes (the clock once a second), not per frame.

use tiny_skia::{Pixmap, PixmapPaint, Transform};

/// The blur's radius, relative to the screen's height (3 box blurs of it: about a Gaussian).
const RADIUS: f32 = 0.005;
/// How dark the shadow is under a fully opaque pixel.
const STRENGTH: f32 = 0.8;

/// An element, with its shadow, and where its top left goes on screen.
pub struct Sprite {
    pixmap: Pixmap,
    at: (i32, i32),
}

impl Sprite {
    /// Draws the element: `draw` gets a transparent layer covering `area` (x, y, width, height of
    /// the screen) and some room around it, and the offset to add to screen coordinates.
    pub fn new(area: (f32, f32, f32, f32), screen_height: u32, draw: impl FnOnce(&mut Pixmap, (f32, f32))) -> Option<Self> {
        let radius = (screen_height as f32 * RADIUS).round().max(1.0) as usize;
        let margin = (radius * 3) as i32;
        let (x, y) = (area.0.floor() as i32 - margin, area.1.floor() as i32 - margin);
        let width = (area.0 + area.2).ceil() as i32 + margin - x;
        let height = (area.1 + area.3).ceil() as i32 + margin - y;
        let mut pixmap = Pixmap::new(width.max(1) as u32, height.max(1) as u32)?;
        draw(&mut pixmap, (-x as f32, -y as f32));
        add_shadow(&mut pixmap, radius);
        Some(Self { pixmap, at: (x, y) })
    }

    /// Where it goes on screen: x, y, width, height.
    pub fn bounds(&self) -> Rect {
        Rect { x: self.at.0, y: self.at.1, w: self.pixmap.width() as i32, h: self.pixmap.height() as i32 }
    }

    /// Onto the frame, at `opacity`.
    pub fn draw(&self, frame: &mut Pixmap, opacity: f32) {
        if opacity <= 0.0 {
            return;
        }
        let paint = PixmapPaint { opacity: opacity.min(1.0), ..PixmapPaint::default() };
        frame.draw_pixmap(self.at.0, self.at.1, self.pixmap.as_ref(), &paint, Transform::identity(), None);
    }
}

/// A rectangle of the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    /// The smallest one around both.
    pub fn union(self, o: Self) -> Self {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Self { x, y, w: (self.x + self.w).max(o.x + o.w) - x, h: (self.y + self.h).max(o.y + o.h) - y }
    }

    /// What of it is inside a screen `w` x `h` (None: nothing).
    pub fn clip(self, w: u32, h: u32) -> Option<Self> {
        let (x0, y0) = (self.x.max(0), self.y.max(0));
        let (x1, y1) = ((self.x + self.w).min(w as i32), (self.y + self.h).min(h as i32));
        (x1 > x0 && y1 > y0).then_some(Self { x: x0, y: y0, w: x1 - x0, h: y1 - y0 })
    }
}

/// Puts a blurred black copy of the layer's opacity under it.
fn add_shadow(pixmap: &mut Pixmap, radius: usize) {
    let (w, h) = (pixmap.width() as usize, pixmap.height() as usize);
    let mut alpha: Vec<u8> = pixmap.data().chunks_exact(4).map(|p| p[3]).collect();
    let mut scratch = vec![0u8; w.max(h)];
    for _ in 0..3 {
        for row in alpha.chunks_exact_mut(w) {
            box_blur(row, 1, radius, &mut scratch);
        }
        for col in 0..w {
            box_blur(&mut alpha[col..], w, radius, &mut scratch);
        }
    }
    let strength = (STRENGTH * 256.0) as u32;
    for (px, &shadow) in pixmap.data_mut().chunks_exact_mut(4).zip(&alpha) {
        // the element over its shadow; the shadow is black, so only the opacity grows
        let shadow = (u32::from(shadow) * strength) >> 8;
        px[3] = (u32::from(px[3]) + ((shadow * (255 - u32::from(px[3])) + 127) / 255)) as u8;
    }
}

/// A box blur of `radius` along every `stride`-th byte of `line` (a row, or a column).
fn box_blur(line: &mut [u8], stride: usize, radius: usize, scratch: &mut [u8]) {
    let n = line.len().div_ceil(stride);
    if n == 0 {
        return;
    }
    for i in 0..n {
        scratch[i] = line[i * stride];
    }
    let window = (2 * radius + 1) as u32;
    let at = |i: isize| -> u32 { if i < 0 || i as usize >= n { 0 } else { u32::from(scratch[i as usize]) } };
    let mut sum: u32 = (-(radius as isize)..=radius as isize).map(at).sum();
    for i in 0..n {
        line[i * stride] = ((sum + window / 2) / window) as u8;
        sum += at(i as isize + radius as isize + 1);
        sum -= at(i as isize - radius as isize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::{Color, Paint, Rect};

    #[test]
    fn a_shadow_spreads_around_the_element_and_leaves_it_as_it_was() {
        let sprite = Sprite::new((100.0, 100.0, 20.0, 20.0), 720, |pix, (dx, dy)| {
            let mut paint = Paint::default();
            paint.set_color(Color::WHITE);
            pix.fill_rect(Rect::from_xywh(100.0 + dx, 100.0 + dy, 20.0, 20.0).unwrap(), &paint, Transform::identity(), None);
        })
        .unwrap();
        let (x0, y0) = sprite.at;
        let px = |x: i32, y: i32| sprite.pixmap.pixel((x - x0) as u32, (y - y0) as u32).unwrap();
        assert_eq!((px(110, 110).red(), px(110, 110).alpha()), (255, 255), "the element");
        let edge = px(121, 110);
        assert!(edge.alpha() > 20 && edge.red() == 0, "a dark halo next to it: {edge:?}");
        assert_eq!(px(x0, y0).alpha(), 0, "and nothing far from it");
    }

    #[test]
    fn box_blur_keeps_the_sum() {
        let mut line = [0, 0, 0, 90, 0, 0, 0];
        let mut scratch = [0; 7];
        box_blur(&mut line, 1, 1, &mut scratch);
        assert_eq!(line, [0, 0, 30, 30, 30, 0, 0]);
    }
}
