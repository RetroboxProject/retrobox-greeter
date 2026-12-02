//! Turning the screen off and on: the backlight's `bl_power` when the user may write it (group
//! `video`, which nx-debian's udev rule grants), else the caller falls back to X's DPMS or, under
//! Wayland, to `wlopm` (wlr-output-power-management, which labwc speaks).

use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
};

pub const BACKLIGHT_DIR: &str = "/sys/class/backlight";

pub struct Backlight {
    dir: PathBuf,
    /// The `bl_power` files this turned off.
    dark: Vec<PathBuf>,
}

impl Backlight {
    /// `RETROBOX_BACKLIGHT_DIR` replaces the sysfs directory, for the tests.
    pub fn new() -> Self {
        let dir = std::env::var_os("RETROBOX_BACKLIGHT_DIR").map_or_else(|| PathBuf::from(BACKLIGHT_DIR), PathBuf::from);
        Self { dir, dark: Vec::new() }
    }

    fn powers(&self) -> Vec<PathBuf> {
        let mut lights: Vec<_> = fs::read_dir(&self.dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
        lights.sort();
        lights
            .into_iter()
            .map(|l| l.join("bl_power"))
            .filter(|p| OpenOptions::new().write(true).open(p).is_ok())
            .collect()
    }

    fn write(path: &PathBuf, value: &str) -> bool {
        OpenOptions::new().write(true).open(path).and_then(|mut f| writeln!(f, "{value}")).is_ok()
    }

    /// Darkens the screen. False when no backlight can be written: the caller does it another way.
    pub fn off(&mut self) -> bool {
        let done: Vec<_> = self.powers().into_iter().filter(|p| Self::write(p, "4")).collect();
        let ok = !done.is_empty();
        self.dark = done;
        ok
    }

    /// Lights every backlight that can be written, whether this darkened it or not: for the start,
    /// in case the greeter before this one died with the screen off.
    pub fn force_on(&mut self) {
        for p in self.powers() {
            Self::write(&p, "0");
        }
        self.dark.clear();
    }

    /// Lights what `off` darkened.
    pub fn on(&mut self) {
        for p in self.dark.drain(..) {
            Self::write(&p, "0");
        }
    }

    pub fn is_dark(&self) -> bool {
        !self.dark.is_empty()
    }
}

impl Default for Backlight {
    fn default() -> Self {
        Self::new()
    }
}

/// `wlopm --off '*'` / `--on '*'`: every output of a wlroots compositor (labwc) off or on. False
/// when `wlopm` is not installed or failed.
pub fn wlopm(on: bool) -> bool {
    std::process::Command::new("wlopm")
        .args([if on { "--on" } else { "--off" }, "*"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Never leave the console dark behind.
impl Drop for Backlight {
    fn drop(&mut self) {
        self.on();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(name: &str, lights: &[&str]) -> (PathBuf, Backlight) {
        let dir = std::env::temp_dir().join(format!("rg-bl-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for l in lights {
            fs::create_dir_all(dir.join(l)).unwrap();
            fs::write(dir.join(l).join("bl_power"), "0\n").unwrap();
        }
        (dir.clone(), Backlight { dir, dark: Vec::new() })
    }

    fn power(dir: &PathBuf, l: &str) -> String {
        fs::read_to_string(dir.join(l).join("bl_power")).unwrap().trim().to_string()
    }

    #[test]
    fn off_and_on_write_bl_power() {
        let (dir, mut s) = fake("a", &["backlight0", "backlight1"]);
        assert!(!s.is_dark());
        assert!(s.off());
        assert!(s.is_dark());
        assert_eq!((power(&dir, "backlight0"), power(&dir, "backlight1")), ("4".into(), "4".into()));
        s.on();
        assert!(!s.is_dark());
        assert_eq!((power(&dir, "backlight0"), power(&dir, "backlight1")), ("0".into(), "0".into()));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn no_backlight_means_the_caller_falls_back() {
        let (dir, mut s) = fake("b", &[]);
        assert!(!s.off());
        assert!(!s.is_dark());
        s.on(); // nothing to do, no panic
        let _ = fs::remove_dir_all(dir);
        let mut missing = Backlight { dir: PathBuf::from("/nonexistent/backlight"), dark: Vec::new() };
        assert!(!missing.off());
    }

    #[test]
    fn a_backlight_that_cannot_be_written_is_skipped() {
        let (dir, mut s) = fake("c", &["ok"]);
        fs::create_dir_all(dir.join("ro")).unwrap(); // no bl_power file at all: not writable
        assert!(s.off());
        assert_eq!(s.dark.len(), 1);
        s.on();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn force_on_lights_a_screen_an_earlier_run_left_dark() {
        let (dir, mut s) = fake("e", &["bl"]);
        fs::write(dir.join("bl/bl_power"), "4\n").unwrap();
        s.force_on();
        assert_eq!(power(&dir, "bl"), "0");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn dropping_it_lights_the_screen() {
        let (dir, mut s) = fake("d", &["bl"]);
        assert!(s.off());
        drop(s);
        assert_eq!(power(&dir, "bl"), "0");
        let _ = fs::remove_dir_all(dir);
    }
}
