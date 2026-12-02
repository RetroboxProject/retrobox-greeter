//! The screen off and on for the idle timeout: the backlight's `bl_power` when the user may write
//! it (group `video`), else X's DPMS under X11, else `wlopm` under Wayland.

use greeter_ui::backlight::{wlopm, Backlight};
use x11rb::{
    connection::RequestConnection,
    protocol::dpms::{ConnectionExt as _, DPMSMode},
    rust_connection::RustConnection,
};

enum How {
    Backlight,
    Dpms,
    Wlopm,
}

pub struct Blanker {
    light: Backlight,
    x: Option<RustConnection>,
    wayland: bool,
    dark: Option<How>,
}

impl Blanker {
    pub fn new() -> Self {
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|d| !d.is_empty());
        let x = if wayland { None } else { x11rb::connect(None).ok().map(|(c, _)| c) };
        Self { light: Backlight::new(), x, wayland, dark: None }
    }

    pub fn off(&mut self) -> bool {
        if self.dark.is_some() {
            return true;
        }
        self.dark = if self.light.off() {
            Some(How::Backlight)
        } else if self.x.as_ref().is_some_and(|c| dpms(c, DPMSMode::OFF)) {
            Some(How::Dpms)
        } else if self.wayland && wlopm(false) {
            Some(How::Wlopm)
        } else {
            None
        };
        self.dark.is_some()
    }

    pub fn on(&mut self) {
        match self.dark.take() {
            Some(How::Backlight) => self.light.on(),
            Some(How::Dpms) => {
                if let Some(c) = &self.x {
                    dpms(c, DPMSMode::ON);
                }
            }
            Some(How::Wlopm) => {
                wlopm(true);
            }
            None => {}
        }
    }
}

impl Drop for Blanker {
    fn drop(&mut self) {
        self.on();
    }
}

fn dpms(conn: &RustConnection, level: DPMSMode) -> bool {
    let go = || -> Result<(), Box<dyn std::error::Error>> {
        if conn.extension_information(x11rb::protocol::dpms::X11_EXTENSION_NAME)?.is_none() {
            return Err("no DPMS".into());
        }
        conn.dpms_enable()?.check()?;
        conn.dpms_force_level(level)?.check()?;
        Ok(())
    };
    go().is_ok()
}
