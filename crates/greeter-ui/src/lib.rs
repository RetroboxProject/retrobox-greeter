//! Drawing, status and configuration of the Retrobox greeter / lock screen.
//! No windowing and no LightDM in here: the front ends (X11 today, maybe an
//! ext-session-lock one later) only hand over a size and put the pixels on screen.

pub mod config;
pub mod render;
pub mod status;

pub use config::Config;
pub use render::{Renderer, View};
pub use status::{Battery, Net, Status};
