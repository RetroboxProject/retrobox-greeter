//! Gamepads, read straight from `/dev/input/event*` through evdev: the greeter runs as `lightdm`
//! before any user service exists, and `retrobox-lock` needs to know when a pad was last used
//! (to the X server a pad is not input at all).
//!
//! Needs read access to the event nodes (group `input`). Without it nothing is seen.
//!
//! `grab = true` takes each pad exclusively (EVIOCGRAB) for as long as the `Pads` lives: what is
//! pressed on the lock screen then never reaches the session's programs, which read the pads
//! themselves and do not care which VT is on screen (EmulationStation, emulators,
//! retrobox-inputd). The grab ends by itself when the greeter exits.

use evdev::{AbsoluteAxisType, Device, InputEventKind, Key};
use nix::fcntl::{fcntl, FcntlArg, OFlag};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::ErrorKind,
    os::unix::io::AsRawFd,
    path::PathBuf,
    time::{Duration, Instant},
};

const RESCAN: Duration = Duration::from_secs(2);
/// How often a pad that someone else holds (retrobox-power-manager grabs them while a suspend is
/// under way) is tried again.
const GRAB_RETRY: Duration = Duration::from_millis(200);
/// `BTN_*` codes start here; below are keyboard keys.
const BTN_MISC: u16 = 0x100;

/// What happened on the pads since the last `poll`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Polled {
    /// Codes of the buttons that went down (a held button and key repeat are not new presses).
    pub presses: Vec<u16>,
    /// Any button, the d-pad or a stick pushed past half its travel: someone is using a pad.
    pub active: bool,
}

struct Pad {
    path: PathBuf,
    dev: Device,
    /// (min, max) of the axes that count as activity.
    axes: HashMap<u16, (i32, i32)>,
    /// Taken exclusively (only asked for with `grab`).
    grabbed: bool,
}

pub struct Pads {
    grab: bool,
    pads: Vec<Pad>,
    /// Nodes already examined (gamepad or not), so they are not reopened every scan.
    seen: HashSet<PathBuf>,
    last_scan: Option<Instant>,
    last_grab: Option<Instant>,
    /// Event nodes there were, and how many of them could be opened.
    nodes: usize,
    readable: usize,
}

/// Is this axis value someone using the pad? The d-pad as a hat: any push. A stick: past half of
/// its travel from the middle (a worn stick drifts and would never let the console go idle).
pub fn abs_active(code: u16, value: i32, min: i32, max: i32) -> bool {
    const HAT0X: u16 = 0x10;
    const HAT0Y: u16 = 0x11;
    match code {
        HAT0X | HAT0Y => value != 0,
        0x00 | 0x01 | 0x03 | 0x04 => {
            let (mid, half) = ((i64::from(min) + i64::from(max)) / 2, (i64::from(max) - i64::from(min)) / 2);
            half > 0 && (i64::from(value) - mid).abs() * 2 > half
        }
        _ => false,
    }
}

const AXES: [AbsoluteAxisType; 6] = [
    AbsoluteAxisType::ABS_X,
    AbsoluteAxisType::ABS_Y,
    AbsoluteAxisType::ABS_RX,
    AbsoluteAxisType::ABS_RY,
    AbsoluteAxisType::ABS_HAT0X,
    AbsoluteAxisType::ABS_HAT0Y,
];

fn set_nonblocking(dev: &Device) -> bool {
    fcntl(dev.as_raw_fd(), FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).is_ok()
}

/// Where the event nodes are. `RETROBOX_INPUT_DIR` points the scan elsewhere (the tests use an
/// empty directory, so they do not depend on who may read the real `/dev/input`).
fn input_dir() -> PathBuf {
    std::env::var_os("RETROBOX_INPUT_DIR").map_or_else(|| PathBuf::from("/dev/input"), PathBuf::from)
}

impl Pads {
    pub fn new(grab: bool) -> Self {
        Self { grab, pads: Vec::new(), seen: HashSet::new(), last_scan: None, last_grab: None, nodes: 0, readable: 0 }
    }

    /// False when there are input nodes and none can be opened (the user is not in `input`):
    /// then no pad is ever seen, which a caller that judges idleness by them must know.
    pub fn can_read(&self) -> bool {
        self.nodes == 0 || self.readable > 0
    }

    pub fn count(&self) -> usize {
        self.pads.len()
    }

    /// Finds pads plugged in meanwhile, and reports what happened on all of them.
    pub fn poll(&mut self) -> Polled {
        if self.last_scan.map_or(true, |t| t.elapsed() >= RESCAN) {
            self.scan();
            self.last_scan = Some(Instant::now());
        }

        // A pad someone else held when it was found (retrobox-power-manager does, from the start of
        // a suspend to the resume) is taken as soon as it is let go: until then what is pressed on
        // it reaches the session behind the lock screen.
        if self.grab && self.pads.iter().any(|p| !p.grabbed) && self.last_grab.is_none_or(|t| t.elapsed() >= GRAB_RETRY) {
            self.last_grab = Some(Instant::now());
            for pad in self.pads.iter_mut().filter(|p| !p.grabbed) {
                if pad.dev.grab().is_ok() {
                    pad.grabbed = true;
                    eprintln!("input: grabbed {} (someone else had it)", pad.path.display());
                }
            }
        }

        let mut out = Polled::default();
        let mut gone = Vec::new();
        for (i, pad) in self.pads.iter_mut().enumerate() {
            match pad.dev.fetch_events() {
                Ok(events) => {
                    for ev in events {
                        match ev.kind() {
                            InputEventKind::Key(k) if k.code() >= BTN_MISC => {
                                out.active = true;
                                if ev.value() == 1 {
                                    out.presses.push(k.code());
                                }
                            }
                            InputEventKind::AbsAxis(a) => {
                                if let Some(&(min, max)) = pad.axes.get(&a.0) {
                                    if abs_active(a.0, ev.value(), min, max) {
                                        out.active = true;
                                    }
                                }
                            }
                            _ => {}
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
        out
    }

    fn scan(&mut self) {
        let Ok(rd) = fs::read_dir(input_dir()) else { return };
        let mut present = HashSet::new();
        let (mut nodes, mut readable) = (0, 0);
        for e in rd.flatten() {
            let path = e.path();
            let is_event = path.file_name().and_then(|n| n.to_str()).map_or(false, |n| n.starts_with("event"));
            if !is_event {
                continue;
            }
            nodes += 1;
            present.insert(path.clone());
            if self.seen.contains(&path) {
                readable += 1;
                continue;
            }
            match Device::open(&path) {
                Ok(mut dev) => {
                    readable += 1;
                    self.seen.insert(path.clone());
                    let is_pad = dev
                        .supported_keys()
                        .map_or(false, |k| k.contains(Key::BTN_EAST) || k.contains(Key::BTN_SOUTH));
                    if is_pad && set_nonblocking(&dev) {
                        let mut axes = HashMap::new();
                        if let (Some(have), Ok(state)) = (dev.supported_absolute_axes(), dev.get_abs_state()) {
                            for a in AXES {
                                if have.contains(a) {
                                    let info = state[a.0 as usize];
                                    axes.insert(a.0, (info.minimum, info.maximum));
                                }
                            }
                        }
                        let grabbed = if self.grab {
                            match dev.grab() {
                                Ok(()) => true,
                                Err(e) => {
                                    eprintln!("input: cannot grab {} (will try again): {e}", path.display());
                                    false
                                }
                            }
                        } else {
                            false
                        };
                        eprintln!("input: gamepad found: {} ({}){}", dev.name().unwrap_or("?"), path.display(), if grabbed { " (grabbed)" } else { "" });
                        self.pads.push(Pad { path, dev, axes, grabbed });
                    }
                }
                // The node can show up before udev gives it its permissions: try again next scan.
                Err(e) if e.kind() == ErrorKind::PermissionDenied => {}
                Err(_) => {
                    self.seen.insert(path);
                }
            }
        }
        self.nodes = nodes;
        self.readable = readable;
        self.seen.retain(|p| present.contains(p));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dpad_hat_counts_on_any_push() {
        assert!(abs_active(0x10, -1, -1, 1));
        assert!(abs_active(0x11, 1, -1, 1));
        assert!(!abs_active(0x10, 0, -1, 1));
    }

    #[test]
    fn a_stick_counts_past_half_its_travel_not_for_drift() {
        // a typical 16-bit stick
        assert!(!abs_active(0x00, 1200, -32768, 32767)); // drift
        assert!(!abs_active(0x01, -9000, -32768, 32767)); // a nudge
        assert!(abs_active(0x00, 20000, -32768, 32767));
        assert!(abs_active(0x04, -30000, -32768, 32767));
        // an unsigned 0..255 stick: middle is 127
        assert!(!abs_active(0x00, 140, 0, 255));
        assert!(abs_active(0x00, 250, 0, 255));
        assert!(abs_active(0x01, 5, 0, 255));
    }

    #[test]
    fn other_axes_and_empty_ranges_never_count() {
        assert!(!abs_active(0x02, 255, 0, 255)); // a trigger
        assert!(!abs_active(0x00, 5, 0, 0)); // no travel known
    }

    #[test]
    fn nothing_to_read_is_not_a_permissions_problem() {
        assert!(Pads::new(false).can_read()); // no scan yet: no nodes known
        let mut p = Pads::new(false);
        p.nodes = 12;
        p.readable = 0;
        assert!(!p.can_read());
        p.readable = 1;
        assert!(p.can_read());
    }
}
