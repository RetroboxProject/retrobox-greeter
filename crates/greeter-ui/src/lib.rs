//! Drawing, status and configuration of the Retrobox greeter / lock screen.
//! No windowing and no LightDM in here: the front ends (X11, and a Wayland layer-shell surface for
//! the in-session lock) only hand over a size and put the pixels on screen.

pub mod activity;
pub mod backlight;
pub mod config;
pub mod driver;
pub mod gesture;
pub mod lock;
pub mod pads;
pub mod render;
pub mod session_lock;
pub mod status;
pub mod term;

pub use config::Config;
pub use render::{Renderer, View};
pub use status::{suspended_total, Battery, Net, Status};
