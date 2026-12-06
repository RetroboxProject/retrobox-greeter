//! The battery's icon, drawn rather than taken from an icon set: its level
//! fills it continuously, red when low, and a bolt crosses it on the charger.
//!
//! The same file is in retrobox-overlay (`src/ui/battery.rs`):
//! the overlay and the lock screen show the battery alike. Change both.

use tiny_skia::{BlendMode, Color, FillRule, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

/// The icons' grid: 24 high, as Remix Icon's (the network's icon next to it).
const GRID: f32 = 24.0;
/// The battery's width on that grid: wider than high, nub included.
const WIDTH: f32 = 29.5;
/// The level's colour when low.
pub const LOW: [u8; 3] = [0xff, 0x4d, 0x4d];

/// The icon's width for a height.
pub fn width(size: f32) -> f32 {
    (size * WIDTH / GRID).round()
}

/// The icon `size` high: the outline and the nub in `color`, the level in
/// `color` (in red when `percent` is low and not `charging`), and a bolt
/// over it, with a gap around it, while `charging`.
pub fn render(percent: u8, charging: bool, size: f32, color: Color) -> Option<Pixmap> {
    let mut pixmap = Pixmap::new(width(size).max(1.0) as u32, size.round().max(1.0) as u32)?;
    let unit = size / GRID;
    let grid = Transform::from_scale(unit, unit);
    let paint = |color: Color| {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        paint
    };
    let solid = paint(color);

    // the body, outlined (its outer edge 0.5 to 26.5 by 5.5 to 18.5), and the nub
    if let Some(body) = rounded(1.5, 6.5, 24.0, 11.0, 2.5) {
        let stroke = Stroke {
            width: 2.0,
            ..Stroke::default()
        };
        pixmap.stroke_path(&body, &solid, &stroke, grid, None);
    }
    if let Some(nub) = rounded(26.0, 9.5, 3.0, 5.0, 1.0) {
        pixmap.fill_path(&nub, &solid, FillRule::Winding, grid, None);
    }
    // the level, 19 long when full
    let level = 19.0 * f32::from(percent.min(100)) / 100.0;
    let low = !charging && percent <= 15;
    if let Some(bar) = rounded(4.0, 9.0, level.max(1.0), 6.0, 1.0) {
        let fill = if low {
            paint(Color::from_rgba8(LOW[0], LOW[1], LOW[2], 0xff))
        } else {
            solid.clone()
        };
        pixmap.fill_path(&bar, &fill, FillRule::Winding, grid, None);
    }
    if let Some(bolt) = charging.then(bolt).flatten() {
        // the gap first: what is under the bolt's edge is cleared
        let mut clear = paint(Color::BLACK);
        clear.blend_mode = BlendMode::Clear;
        let edge = Stroke {
            width: 3.0,
            line_join: tiny_skia::LineJoin::Round,
            ..Stroke::default()
        };
        pixmap.stroke_path(&bolt, &clear, &edge, grid, None);
        pixmap.fill_path(&bolt, &solid, FillRule::Winding, grid, None);
    }
    Some(pixmap)
}

/// The bolt, over the body's middle and past its edges.
fn bolt() -> Option<Path> {
    const POINTS: [(f32, f32); 6] = [
        (0.62, 0.0),
        (0.12, 0.58),
        (0.46, 0.58),
        (0.36, 1.0),
        (0.9, 0.38),
        (0.54, 0.38),
    ];
    let (left, top, width, height) = (9.0, 4.5, 9.0, 15.0);
    let mut path = PathBuilder::new();
    for (i, (x, y)) in POINTS.iter().enumerate() {
        let (x, y) = (left + x * width, top + y * height);
        if i == 0 {
            path.move_to(x, y);
        } else {
            path.line_to(x, y);
        }
    }
    path.close();
    path.finish()
}

fn rounded(x: f32, y: f32, width: f32, height: f32, radius: f32) -> Option<Path> {
    let radius = radius.min(width / 2.0).min(height / 2.0);
    let rect = tiny_skia::Rect::from_xywh(x, y, width, height)?;
    let mut path = PathBuilder::new();
    if radius <= 0.0 {
        path.push_rect(rect);
        return path.finish();
    }
    let k = radius * 0.552_3;
    let (right, bottom) = (x + width, y + height);
    path.move_to(x + radius, y);
    path.line_to(right - radius, y);
    path.cubic_to(
        right - radius + k,
        y,
        right,
        y + radius - k,
        right,
        y + radius,
    );
    path.line_to(right, bottom - radius);
    path.cubic_to(
        right,
        bottom - radius + k,
        right - radius + k,
        bottom,
        right - radius,
        bottom,
    );
    path.line_to(x + radius, bottom);
    path.cubic_to(
        x + radius - k,
        bottom,
        x,
        bottom - radius + k,
        x,
        bottom - radius,
    );
    path.line_to(x, y + radius);
    path.cubic_to(x, y + radius - k, x + radius - k, y, x + radius, y);
    path.close();
    path.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(pixmap: &Pixmap, x: u32, y: u32) -> u8 {
        pixmap
            .pixel(x, y)
            .map_or(0, tiny_skia::PremultipliedColorU8::alpha)
    }

    #[test]
    fn the_level_fills_and_turns_red_when_low() {
        let white = Color::WHITE;
        let full = render(100, false, 48.0, white).unwrap();
        assert_eq!((full.width(), full.height()), (59, 48));
        // the middle of the level's far end: filled when full, empty at 30 %
        let end = (2.0 * 22.0) as u32;
        assert!(alpha(&full, end, 24) > 200);
        assert_eq!(alpha(&render(30, false, 48.0, white).unwrap(), end, 24), 0);
        let low = render(10, false, 48.0, white).unwrap();
        let start = low.pixel(9, 24).unwrap();
        assert!(start.red() > 200 && start.green() < 120, "low is red");
        let charging = render(10, true, 48.0, white).unwrap();
        assert!(
            charging.pixel(9, 24).unwrap().green() > 200,
            "not red on the charger"
        );
    }

    #[test]
    fn the_bolt_has_a_gap_around_it() {
        let pixmap = render(100, true, 48.0, Color::WHITE).unwrap();
        // the bolt's middle is drawn, and beside it, inside the level, a gap
        let drawn = (0..pixmap.width())
            .filter(|&x| alpha(&pixmap, x, 24) > 200)
            .count();
        let empty = (8..44).filter(|&x| alpha(&pixmap, x, 24) == 0).count();
        assert!(drawn > 20 && empty > 0, "{drawn} {empty}");
    }
}
