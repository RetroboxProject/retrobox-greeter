//! The battery's icon: one for each quarter of its level, red when low, and
//! one with a bolt on the charger (assets/icons/battery-*.svg).
//!
//! The same file is in retrobox-overlay (`src/ui/battery.rs`):
//! the overlay and the lock screen show the battery alike. Change both.

use resvg::usvg;
use tiny_skia::{Color, Pixmap, Transform};

/// The icons' grid, 16 square: they fill it from side to side.
const GRID: f32 = 16.0;
/// The icon's width, relative to the size of the network's icon next to it:
/// wider, for both to look as large.
const WIDTH: f32 = 1.2;
/// The colour when low.
pub const LOW: [u8; 3] = [0xff, 0x4d, 0x4d];

macro_rules! icon {
    ($name:literal) => {
        include_str!(concat!("../../../assets/icons/battery-", $name, ".svg"))
    };
}

/// The icon's width for a height.
pub fn width(size: f32) -> f32 {
    (size * WIDTH).round()
}

/// The icon of the nearest quarter, or the charger's.
const fn svg(percent: u8, charging: bool) -> &'static str {
    match percent {
        _ if charging => icon!("charging"),
        0..=12 => icon!("empty"),
        13..=37 => icon!("25"),
        38..=62 => icon!("50"),
        63..=87 => icon!("75"),
        _ => icon!("full"),
    }
}

/// The icon `size` high, in `color`, or in red when `percent` is low and not
/// `charging`.
pub fn render(percent: u8, charging: bool, size: f32, color: Color) -> Option<Pixmap> {
    let color = if percent <= 15 && !charging {
        Color::from_rgba8(LOW[0], LOW[1], LOW[2], 0xff)
    } else {
        color
    };
    let rgb = color.to_color_u8();
    let fill = format!(
        "fill=\"#{:02x}{:02x}{:02x}\" fill-opacity=\"{:.3}\"",
        rgb.red(),
        rgb.green(),
        rgb.blue(),
        color.alpha()
    );
    let svg = svg(percent, charging).replace("fill=\"currentColor\"", &fill);
    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).ok()?;
    let mut pixmap = Pixmap::new(width(size).max(1.0) as u32, size.round().max(1.0) as u32)?;
    let scale = pixmap.width() as f32 / GRID;
    let top = (pixmap.height() as f32 - GRID * scale) / 2.0;
    let at = Transform::from_row(scale, 0.0, 0.0, scale, 0.0, top);
    resvg::render(&tree, at, &mut pixmap.as_mut());
    Some(pixmap)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many pixels of the icon's middle row are drawn.
    fn drawn(percent: u8, charging: bool) -> usize {
        let icon = render(percent, charging, 50.0, Color::WHITE).unwrap();
        assert_eq!((icon.width(), icon.height()), (60, 50));
        (0..60)
            .filter(|&x| icon.pixel(x, 25).unwrap().alpha() > 200)
            .count()
    }

    #[test]
    fn the_level_goes_by_quarters() {
        let levels = [0, 25, 50, 75, 100].map(|percent| drawn(percent, false));
        assert!(levels.is_sorted_by(|a, b| a < b), "{levels:?}");
        for (percent, quarter) in [
            (12, 0),
            (13, 1),
            (37, 1),
            (38, 2),
            (62, 2),
            (63, 3),
            (87, 3),
            (88, 4),
        ] {
            assert_eq!(drawn(percent, false), levels[quarter], "{percent} %");
        }
    }

    #[test]
    fn low_is_red_but_on_the_charger() {
        let green = |percent, charging| {
            let icon = render(percent, charging, 50.0, Color::WHITE).unwrap();
            // the body's left side
            icon.pixel(1, 25).unwrap().green()
        };
        assert!(green(15, false) < 120, "low is red");
        assert!(green(16, false) > 200 && green(15, true) > 200);
        assert_eq!(drawn(10, true), drawn(90, true), "one icon on the charger");
    }
}
