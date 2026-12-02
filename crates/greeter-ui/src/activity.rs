//! When anyone last used the machine, from every input device in `/dev/input` (keyboards, mice,
//! touchscreens and gamepads alike). It is how the power manager judges idleness under Wayland,
//! where no protocol of labwc's tells a client that, and it sees the gamepads, which neither X nor
//! a compositor counts as input. Read-only: nothing is grabbed, and every reader gets the events.
//!
//! Needs read access to the event nodes (group `input`). Without it nothing is seen, and
//! `can_read` says so.

use crate::pads::abs_active;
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

struct Node {
    path: PathBuf,
    dev: Device,
    /// A touchscreen or a tablet: any absolute motion is someone touching it. Otherwise absolute
    /// axes are a pad's sticks, which drift, so only a push past half their travel counts.
    touch: bool,
    /// (min, max) per absolute axis code, for the sticks.
    ranges: Vec<(u16, i32, i32)>,
}

pub struct Activity {
    nodes: Vec<Node>,
    seen: HashSet<PathBuf>,
    last_scan: Option<Instant>,
    last: Instant,
    count: usize,
    readable: usize,
}

/// Where the event nodes are (`RETROBOX_INPUT_DIR` for the tests, as for the pads).
fn input_dir() -> PathBuf {
    std::env::var_os("RETROBOX_INPUT_DIR").map_or_else(|| PathBuf::from("/dev/input"), PathBuf::from)
}

impl Activity {
    pub fn new(now: Instant) -> Self {
        Self { nodes: Vec::new(), seen: HashSet::new(), last_scan: None, last: now, count: 0, readable: 0 }
    }

    /// False when there are input nodes and none can be opened (the user is not in `input`).
    pub fn can_read(&self) -> bool {
        self.count == 0 || self.readable > 0
    }

    /// Devices being watched.
    pub fn devices(&self) -> usize {
        self.nodes.len()
    }

    /// Reads what came in and says whether anything did.
    pub fn poll(&mut self, now: Instant) -> bool {
        if self.last_scan.is_none_or(|t| now.saturating_duration_since(t) >= RESCAN) {
            self.scan();
            self.last_scan = Some(now);
        }
        let mut any = false;
        let mut gone = Vec::new();
        for (i, n) in self.nodes.iter_mut().enumerate() {
            match n.dev.fetch_events() {
                Ok(events) => {
                    for ev in events {
                        let used = match ev.kind() {
                            InputEventKind::Key(_) | InputEventKind::RelAxis(_) => true,
                            InputEventKind::AbsAxis(_) if n.touch => true,
                            InputEventKind::AbsAxis(a) => n
                                .ranges
                                .iter()
                                .find(|(c, _, _)| *c == a.0)
                                .is_some_and(|&(c, lo, hi)| abs_active(c, ev.value(), lo, hi)),
                            _ => false,
                        };
                        any |= used;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(_) => gone.push(i),
            }
        }
        for i in gone.into_iter().rev() {
            let n = self.nodes.remove(i);
            self.seen.remove(&n.path);
        }
        if any {
            self.last = now;
        }
        any
    }

    /// Time since the last input; None when the devices cannot be read.
    pub fn idle(&mut self, now: Instant) -> Option<Duration> {
        self.poll(now);
        self.can_read().then(|| now.saturating_duration_since(self.last))
    }

    /// Counts as input from now (an unlock, a resume, a game that ended).
    pub fn touch(&mut self, now: Instant) {
        self.last = now;
    }

    fn scan(&mut self) {
        let Ok(rd) = fs::read_dir(input_dir()) else { return };
        let mut present = HashSet::new();
        let (mut count, mut readable) = (0, 0);
        for e in rd.flatten() {
            let path = e.path();
            if !path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("event")) {
                continue;
            }
            count += 1;
            present.insert(path.clone());
            if self.seen.contains(&path) {
                readable += 1;
                continue;
            }
            match Device::open(&path) {
                Ok(dev) => {
                    readable += 1;
                    self.seen.insert(path.clone());
                    if fcntl(dev.as_raw_fd(), FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).is_err() {
                        continue;
                    }
                    let touch = dev.supported_keys().is_some_and(|k| k.contains(Key::BTN_TOUCH) || k.contains(Key::BTN_TOOL_PEN));
                    let mut ranges = Vec::new();
                    if let (Some(have), Ok(state)) = (dev.supported_absolute_axes(), dev.get_abs_state()) {
                        for a in have.iter() {
                            let info = state[a.0 as usize];
                            ranges.push((a.0, info.minimum, info.maximum));
                        }
                    }
                    self.nodes.push(Node { path, dev, touch, ranges });
                }
                Err(e) if e.kind() == ErrorKind::PermissionDenied => {}
                Err(_) => {
                    self.seen.insert(path);
                }
            }
        }
        self.count = count;
        self.readable = readable;
        self.seen.retain(|p| present.contains(p));
        self.nodes.retain(|n| present.contains(&n.path));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_nodes_is_readable_and_idle_grows() {
        let dir = std::env::temp_dir().join(format!("rg-act-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("RETROBOX_INPUT_DIR", &dir);
        let t0 = Instant::now();
        let mut a = Activity::new(t0);
        assert_eq!(a.idle(t0 + Duration::from_secs(3)), Some(Duration::from_secs(3)));
        a.touch(t0 + Duration::from_secs(5));
        assert_eq!(a.idle(t0 + Duration::from_secs(6)), Some(Duration::from_secs(1)));
        assert_eq!(a.devices(), 0);
        let _ = fs::remove_dir_all(dir);
    }
}
