//! The battery's icon, Retrostation's (its `BatteryIcons` and
//! `BatteryIconComponent`): one for each step of the charge and one with a
//! bolt on the charger (assets/icons/battery-*.svg), red when little is left
//! and green when it is full and plugged in.
//!
//! The same file is in retrobox-overlay (`src/ui/battery.rs`):
//! the overlay and the lock screen show the battery alike. Change both.

use resvg::usvg;
use tiny_skia::{Color, Pixmap, Transform};

/// The icons' grid, 16 square: they fill it from side to side.
const GRID: f32 = 16.0;
/// The icon's width, relative to the size of the network's icon next to it:
/// wider, for both to look as large.
const WIDTH: f32 = 1.25;
/// The colour when little is left, and the darker one where the text is dark.
pub const LOW: [u8; 3] = [0xff, 0x5a, 0x5a];
const LOW_DARK: [u8; 3] = [0xc6, 0x28, 0x28];
/// The colours when it is full and plugged in, likewise.
const FULL: [u8; 3] = [0x5e, 0xdc, 0x7a];
const FULL_DARK: [u8; 3] = [0x1e, 0x8e, 0x3e];

macro_rules! icon {
    ($name:literal) => {
        include_str!(concat!("../../../assets/icons/battery-", $name, ".svg"))
    };
}

/// The icon's width for a height.
pub fn width(size: f32) -> f32 {
    (size * WIDTH).round()
}

/// The icon of a charge, or the charger's. Each step ends halfway between what
/// two icons draw: their bars fill 0, 20, 50, 70 and 100 %.
const fn svg(percent: u8, charging: bool) -> &'static str {
    match percent {
        _ if charging => icon!("charging"),
        0..=10 => icon!("empty"),
        11..=35 => icon!("25"),
        36..=60 => icon!("50"),
        61..=85 => icon!("75"),
        _ => icon!("full"),
    }
}

/// The colour of a charge, where the text next to it is in `text`.
fn tint(percent: u8, charging: bool, text: Color) -> Color {
    let dark = text.red() + text.green() + text.blue() < 1.5;
    let [r, g, b] = match (percent, charging) {
        (0..=20, false) => [LOW, LOW_DARK][usize::from(dark)],
        (100.., true) => [FULL, FULL_DARK][usize::from(dark)],
        _ => return text,
    };
    Color::from_rgba8(r, g, b, 0xff)
}

/// The icon `size` high, next to a text in `color`.
pub fn render(percent: u8, charging: bool, size: f32, color: Color) -> Option<Pixmap> {
    let color = tint(percent, charging, color);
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
        let icon = render(percent, charging, 48.0, Color::WHITE).unwrap();
        assert_eq!((icon.width(), icon.height()), (60, 48));
        (0..60)
            .filter(|&x| icon.pixel(x, 24).unwrap().alpha() > 200)
            .count()
    }

    #[test]
    fn the_icon_goes_by_steps() {
        let levels = [0, 25, 50, 75, 100].map(|percent| drawn(percent, false));
        assert!(levels.is_sorted_by(|a, b| a < b), "{levels:?}");
        for (step, (from, to)) in [(0, 10), (11, 35), (36, 60), (61, 85), (86, 100)]
            .into_iter()
            .enumerate()
        {
            assert_eq!(drawn(from, false), levels[step], "{from} %");
            assert_eq!(drawn(to, false), levels[step], "{to} %");
        }
        assert_eq!(drawn(10, true), drawn(90, true), "one icon on the charger");
    }

    #[test]
    fn red_when_low_and_green_when_full_on_the_charger() {
        let of = |percent, charging, text| {
            let color = tint(percent, charging, text).to_color_u8();
            [color.red(), color.green(), color.blue()]
        };
        let (white, black) = ([0xff; 3], [0; 3]);
        assert_eq!(of(20, false, Color::WHITE), LOW);
        assert_eq!(of(20, false, Color::BLACK), LOW_DARK);
        assert_eq!(of(21, false, Color::WHITE), white);
        assert_eq!(of(20, true, Color::WHITE), white);
        assert_eq!(of(100, true, Color::WHITE), FULL);
        assert_eq!(of(100, true, Color::BLACK), FULL_DARK);
        assert_eq!(of(99, true, Color::BLACK), black);
        assert_eq!(of(100, false, Color::WHITE), white);
    }
}
