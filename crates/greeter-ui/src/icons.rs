//! The network's icons: retrobox-overlay's (Remix Icon's Wi-Fi signal, Lucide's Ethernet port; see
//! assets/icons/NOTICE), built in and picked by the same rules, so both show the network alike.

use crate::status::Network;
use resvg::usvg;
use tiny_skia::{Pixmap, Transform};

/// The icons draw on a grid 24 high.
const GRID: f32 = 24.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetIcon {
    Wifi,
    WifiHigh,
    WifiLow,
    WifiZero,
    WifiOff,
    Ethernet,
}

macro_rules! icon {
    ($name:literal) => {
        include_str!(concat!("../../../assets/icons/", $name, ".svg"))
    };
}

impl NetIcon {
    /// A cable, or the Wi-Fi's signal (the overlay's thresholds).
    pub fn of(network: Network) -> Self {
        match network {
            Network::Wired => Self::Ethernet,
            Network::Wifi(None) => Self::Wifi,
            Network::Wifi(Some(signal)) if signal >= 0.66 => Self::Wifi,
            Network::Wifi(Some(signal)) if signal >= 0.4 => Self::WifiHigh,
            Network::Wifi(Some(signal)) if signal >= 0.15 => Self::WifiLow,
            Network::Wifi(Some(_)) => Self::WifiZero,
            Network::Offline => Self::WifiOff,
        }
    }

    const fn svg(self) -> &'static str {
        match self {
            Self::Wifi => icon!("signal-wifi-fill"),
            Self::WifiHigh => icon!("signal-wifi-high-line"),
            Self::WifiLow => icon!("signal-wifi-low-line"),
            Self::WifiZero => icon!("signal-wifi-line"),
            Self::WifiOff => icon!("signal-wifi-off-line"),
            Self::Ethernet => icon!("ethernet-port"),
        }
    }

    /// The icon `size` square, in `rgb`.
    pub fn render(self, size: u32, rgb: [u8; 3]) -> Option<Pixmap> {
        let fill = format!("fill=\"#{:02x}{:02x}{:02x}\"", rgb[0], rgb[1], rgb[2]);
        let svg = self.svg().replace("fill=\"currentColor\"", &fill);
        let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).ok()?;
        let mut pixmap = Pixmap::new(size.max(1), size.max(1))?;
        let scale = size as f32 / GRID;
        resvg::render(&tree, Transform::from_scale(scale, scale), &mut pixmap.as_mut());
        Some(pixmap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_renders_in_its_colour() {
        for icon in [NetIcon::Wifi, NetIcon::WifiHigh, NetIcon::WifiLow, NetIcon::WifiZero, NetIcon::WifiOff, NetIcon::Ethernet] {
            let pixmap = icon.render(48, [255, 0, 0]).unwrap();
            let drawn: Vec<_> = pixmap.pixels().iter().filter(|p| p.alpha() > 200).collect();
            assert!(!drawn.is_empty(), "{icon:?} is empty");
            assert!(drawn.iter().all(|p| p.red() > 200 && p.green() < 30), "{icon:?} is not red");
        }
    }

    #[test]
    fn picks_like_the_overlay() {
        assert_eq!(NetIcon::of(Network::Wired), NetIcon::Ethernet);
        assert_eq!(NetIcon::of(Network::Wifi(Some(0.5))), NetIcon::WifiHigh);
        assert_eq!(NetIcon::of(Network::Wifi(Some(0.05))), NetIcon::WifiZero);
        assert_eq!(NetIcon::of(Network::Offline), NetIcon::WifiOff);
    }
}
