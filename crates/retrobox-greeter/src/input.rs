//! Gamepads: A or Start confirms. Reads `/dev/input/event*` directly through
//! evdev, because the greeter runs as `lightdm` before any user service exists.
//!
//! Needs read access to the event nodes (group `input`). Without it the greeter
//! still works from the keyboard.

use evdev::{Device, InputEventKind, Key};
use nix::fcntl::{fcntl, FcntlArg, OFlag};
use std::{
    collections::HashSet,
    fs,
    io::ErrorKind,
    os::unix::io::AsRawFd,
    path::PathBuf,
    time::{Duration, Instant},
};

const RESCAN: Duration = Duration::from_secs(2);

struct Pad {
    path: PathBuf,
    dev: Device,
}

pub struct Pads {
    swap_ab: bool,
    pads: Vec<Pad>,
    /// Nodes already examined (gamepad or not), so they are not reopened every scan.
    seen: HashSet<PathBuf>,
    last_scan: Option<Instant>,
}

/// A on a Nintendo layout is the east button (`BTN_EAST`); `swap_ab` takes the south
/// one instead (Xbox-style pads). Start always confirms.
pub fn is_confirm(key: Key, swap_ab: bool) -> bool {
    key == Key::BTN_START || key == if swap_ab { Key::BTN_SOUTH } else { Key::BTN_EAST }
}

fn set_nonblocking(dev: &Device) -> bool {
    fcntl(dev.as_raw_fd(), FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).is_ok()
}

impl Pads {
    pub fn new(swap_ab: bool) -> Self {
        Self { swap_ab, pads: Vec::new(), seen: HashSet::new(), last_scan: None }
    }

    /// True if a confirm button went down since the last call (held buttons and
    /// key repeat do not count). Also finds pads that were plugged in meanwhile.
    pub fn poll(&mut self) -> bool {
        if self.last_scan.map_or(true, |t| t.elapsed() >= RESCAN) {
            self.scan();
            self.last_scan = Some(Instant::now());
        }

        let swap = self.swap_ab;
        let mut confirmed = false;
        let mut gone = Vec::new();
        for (i, pad) in self.pads.iter_mut().enumerate() {
            match pad.dev.fetch_events() {
                Ok(events) => {
                    for ev in events {
                        if let InputEventKind::Key(k) = ev.kind() {
                            if ev.value() == 1 && is_confirm(k, swap) {
                                confirmed = true;
                            }
                        }
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(_) => gone.push(i), // unplugged
            }
        }
        for i in gone.into_iter().rev() {
            let pad = self.pads.remove(i);
            eprintln!("input: gamepad removed ({})", pad.path.display());
            self.seen.remove(&pad.path);
        }
        confirmed
    }

    fn scan(&mut self) {
        let Ok(rd) = fs::read_dir("/dev/input") else { return };
        let mut present = HashSet::new();
        for e in rd.flatten() {
            let path = e.path();
            let is_event = path
                .file_name()
                .and_then(|n| n.to_str())
                .map_or(false, |n| n.starts_with("event"));
            if !is_event {
                continue;
            }
            present.insert(path.clone());
            if self.seen.contains(&path) {
                continue;
            }
            match Device::open(&path) {
                Ok(dev) => {
                    self.seen.insert(path.clone());
                    let is_pad = dev.supported_keys().map_or(false, |k| {
                        k.contains(Key::BTN_EAST) || k.contains(Key::BTN_SOUTH)
                    });
                    if is_pad && set_nonblocking(&dev) {
                        eprintln!(
                            "input: gamepad found: {} ({})",
                            dev.name().unwrap_or("?"),
                            path.display()
                        );
                        self.pads.push(Pad { path, dev });
                    }
                }
                // The node can show up before udev gives it its permissions: try again next scan.
                Err(e) if e.kind() == ErrorKind::PermissionDenied => {}
                Err(_) => {
                    self.seen.insert(path);
                }
            }
        }
        self.seen.retain(|p| present.contains(p));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nintendo_layout() {
        assert!(is_confirm(Key::BTN_EAST, false));
        assert!(!is_confirm(Key::BTN_SOUTH, false));
        assert!(is_confirm(Key::BTN_START, false));
    }

    #[test]
    fn swapped_layout() {
        assert!(is_confirm(Key::BTN_SOUTH, true));
        assert!(!is_confirm(Key::BTN_EAST, true));
        assert!(is_confirm(Key::BTN_START, true));
        assert!(!is_confirm(Key::BTN_NORTH, true));
    }
}
