//! Drawing, status and configuration of the Retrobox greeter / lock screen.
//! No windowing and no LightDM in here: the front ends (X11, and a Wayland layer-shell surface for
//! the in-session lock) only hand over a size and put the pixels on screen.
//!
//! Without the `screen` feature (the power manager) it is only the configuration, the input
//! activity, the backlight, the lock file and the status: nothing that draws.

pub mod activity;
pub mod backlight;
pub mod config;
pub mod gesture;
pub mod lock;
pub mod pads;
pub mod session_lock;
pub mod status;
pub mod term;

#[cfg(feature = "screen")]
pub mod battery;
#[cfg(feature = "screen")]
pub mod clock;
#[cfg(feature = "screen")]
pub mod driver;
#[cfg(feature = "screen")]
mod font;
#[cfg(feature = "screen")]
pub mod icons;
#[cfg(feature = "screen")]
pub mod render;
#[cfg(feature = "screen")]
mod shadow;
#[cfg(feature = "screen")]
pub mod texts;
#[cfg(feature = "screen")]
pub mod wallpaper;

pub use config::Config;
#[cfg(feature = "screen")]
pub use render::{Canvas, Info, Renderer, View};
#[cfg(feature = "screen")]
pub use shadow::Rect;
pub use status::{Battery, Network, Status};
