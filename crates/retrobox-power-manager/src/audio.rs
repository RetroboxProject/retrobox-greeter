//! The session's sound off while the lock screen is up (`lock_mutes`), and back as it was when it
//! goes, through `pactl` (PulseAudio, or PipeWire's pulse server):
//!
//! - **LightDM's greeter** runs as another user, with an audio server of its own: every output of the
//!   session's server is suspended (`suspend-sink NAME 1`). That stops Retrobox's sound and closes the
//!   sound card, so the greeter can play its own sounds on it (a user in `audio` would otherwise keep
//!   it open). A stream playing into a suspended output waits, as in a suspend.
//! - **The in-session lock screen** plays through the same server as everything else: every stream
//!   is muted (`set-sink-input-mute N 1`) but its own (`retrobox-greeter`), so it can still be heard.
//!
//! While the outputs are suspended, `$XDG_RUNTIME_DIR/retrobox/sound-off` exists: nx-debian's sleep
//! hook then leaves them alone at a resume (it would wake them under the greeter), and they are woken
//! here at the unlock, with the same retries as the hook's (a sound card's driver may not be back at
//! once).
//!
//! The outputs come back **silently**: while LightDM's greeter is up they stay suspended through the
//! whole resume, and the sound card may well be at full volume when its driver is opened again
//! (its mixer is not what PulseAudio last set until PulseAudio sets it again), which was heard as a
//! burst at 100 % for an instant at the unlock. So each output is muted first, woken, given back
//! the volume it had when the sound was taken away, and only then unmuted (see `wake_quietly`).
//!
//! Only what it changed is put back. The streams it muted are written down in
//! `$XDG_RUNTIME_DIR/retrobox/muted-streams`: PulseAudio remembers a stream's mute for its
//! application (module-stream-restore), so a power manager that died with them muted would leave the
//! games muted for good. The next one unmutes them when it starts.

use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
};

/// The lock screen's binary: its streams stay audible.
const LOCK_SCREEN: &str = "retrobox-greeter";

/// How the sound is taken away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    SuspendOutputs,
    MuteStreams,
}

/// A stream of `pactl list sink-inputs`.
#[derive(Debug, PartialEq, Eq)]
pub struct Stream {
    pub index: u32,
    pub muted: bool,
    pub binary: String,
}

/// `LC_ALL=C pactl list sink-inputs`, read.
pub fn parse_streams(text: &str) -> Vec<Stream> {
    let mut out: Vec<Stream> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(n) = t.strip_prefix("Sink Input #") {
            if let Ok(index) = n.trim().parse() {
                out.push(Stream { index, muted: false, binary: String::new() });
            }
            continue;
        }
        let Some(s) = out.last_mut() else { continue };
        if let Some(v) = t.strip_prefix("Mute:") {
            s.muted = v.trim() == "yes";
        } else if let Some(v) = t.strip_prefix("application.process.binary = ") {
            s.binary = v.trim().trim_matches('"').to_string();
        }
    }
    out
}

/// An output as `pactl list sinks` shows it: its name, whether it is muted, and its volume per
/// channel in PulseAudio's own units (65536 is 100 %), which `set-sink-volume` takes back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SinkLevel {
    pub name: String,
    pub muted: bool,
    pub volume: Vec<u32>,
}

/// `LC_ALL=C pactl list sinks`, read for the level of every output.
pub fn parse_sink_levels(text: &str) -> Vec<SinkLevel> {
    let mut out: Vec<SinkLevel> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("Sink #") {
            out.push(SinkLevel { name: String::new(), muted: false, volume: Vec::new() });
            continue;
        }
        let Some(s) = out.last_mut() else { continue };
        if let Some(v) = t.strip_prefix("Name:") {
            s.name = v.trim().to_string();
        } else if let Some(v) = t.strip_prefix("Mute:") {
            s.muted = v.trim() == "yes";
        } else if let Some(v) = t.strip_prefix("Volume:") {
            // "front-left: 39321 /  60% / -13.31 dB,   front-right: 39321 /  60% / -13.31 dB"
            let parsed: Vec<Option<u32>> = v
                .split(',')
                .map(|ch| ch.split_once(':').and_then(|(_, rest)| rest.split_whitespace().next()).and_then(|n| n.parse().ok()))
                .collect();
            // Anything it cannot read whole is left alone: no volume is better than half of one.
            s.volume = if parsed.iter().all(Option::is_some) { parsed.into_iter().flatten().collect() } else { Vec::new() };
        }
    }
    out.retain(|s| !s.name.is_empty());
    out
}

/// `LC_ALL=C pactl list short sinks`: the outputs' names and whether each is suspended.
pub fn parse_sinks(text: &str) -> Vec<(String, bool)> {
    text.lines()
        .filter_map(|l| {
            let cols: Vec<&str> = l.split('\t').collect();
            let name = cols.get(1)?.to_string();
            Some((name, cols.last().is_some_and(|s| *s == "SUSPENDED")))
        })
        .collect()
}

pub struct Muter {
    how: How,
    enabled: bool,
    /// Streams muted by us.
    streams: Vec<u32>,
    /// The outputs' volume and mute as they were when their sound was taken away.
    levels: Vec<SinkLevel>,
    active: bool,
    /// Since when the sound is off, and whether a lock screen has been seen up since: the sound is
    /// taken away just before the lock screen starts, so "not locked" means "unlocked" only after
    /// that (or once the lock screen is clearly not coming).
    since: Option<std::time::Instant>,
    seen_locked: bool,
}

/// How long the sound stays off for a lock screen that never comes up.
const NO_SHOW: std::time::Duration = std::time::Duration::from_secs(8);

fn record_path() -> PathBuf {
    greeter_ui::session_lock::dir().join("muted-streams")
}

/// Exists while the outputs are suspended by us (nx-debian's sleep hook looks).
fn marker_path() -> PathBuf {
    greeter_ui::session_lock::dir().join("sound-off")
}

fn pactl(args: &[&str]) -> Option<String> {
    let out = Command::new("pactl").args(args).env("LC_ALL", "C").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

impl Muter {
    pub fn new(how: How, enabled: bool) -> Self {
        let me = Self { how, enabled, streams: Vec::new(), levels: Vec::new(), active: false, since: None, seen_locked: false };
        // Left muted by a power manager that died: put back.
        if let Ok(text) = fs::read_to_string(record_path()) {
            for idx in text.split_whitespace() {
                let _ = pactl(&["set-sink-input-mute", idx, "0"]);
            }
            let _ = fs::remove_file(record_path());
        }
        if marker_path().exists() {
            wake_outputs();
            let _ = fs::remove_file(marker_path());
        }
        me
    }

    /// The idle loop's look, every second: off while a lock screen is up (a stream that started
    /// meanwhile too), back once it is gone.
    pub fn follow(&mut self, locked: bool) {
        if locked {
            self.mute();
            self.seen_locked = true;
        } else if self.active && (self.seen_locked || self.since.is_none_or(|t| t.elapsed() >= NO_SHOW)) {
            self.restore();
        }
    }

    /// Takes the sound away (again: a stream that started meanwhile is taken too).
    pub fn mute(&mut self) {
        if !self.enabled {
            return;
        }
        let first = !self.active;
        self.active = true;
        if first {
            self.since = Some(std::time::Instant::now());
            self.seen_locked = false;
        }
        match self.how {
            How::SuspendOutputs => {
                if first {
                    let _ = fs::create_dir_all(greeter_ui::session_lock::dir());
                    let _ = fs::write(marker_path(), "");
                    // What they are now, to give it back at the unlock.
                    self.levels = pactl(&["list", "sinks"]).map(|t| parse_sink_levels(&t)).unwrap_or_default();
                }
                let Some(text) = pactl(&["list", "short", "sinks"]) else { return };
                // Every output that is not suspended: one woken meanwhile (a stream started) too.
                for (name, suspended) in parse_sinks(&text) {
                    if !suspended {
                        let _ = pactl(&["suspend-sink", &name, "1"]);
                    }
                }
            }
            How::MuteStreams => {
                let Some(text) = pactl(&["list", "sink-inputs"]) else { return };
                let before = self.streams.len();
                for s in parse_streams(&text) {
                    if !s.muted && s.binary != LOCK_SCREEN && !self.streams.contains(&s.index) && pactl(&["set-sink-input-mute", &s.index.to_string(), "1"]).is_some() {
                        self.streams.push(s.index);
                    }
                }
                if self.streams.len() != before {
                    let list: Vec<String> = self.streams.iter().map(ToString::to_string).collect();
                    let _ = fs::create_dir_all(greeter_ui::session_lock::dir());
                    let _ = fs::write(record_path(), list.join(" "));
                }
            }
        }
        if first {
            eprintln!(
                "retrobox-power-manager: locked: the session's sound is off ({})",
                match self.how {
                    How::SuspendOutputs => "outputs suspended",
                    How::MuteStreams => "streams muted",
                }
            );
        }
    }

    /// Puts back what `mute` changed.
    pub fn restore(&mut self) {
        if !self.active {
            return;
        }
        if self.how == How::SuspendOutputs {
            wake_quietly(&std::mem::take(&mut self.levels));
            let _ = fs::remove_file(marker_path());
        }
        for idx in self.streams.drain(..) {
            let _ = pactl(&["set-sink-input-mute", &idx.to_string(), "0"]);
        }
        let _ = fs::remove_file(record_path());
        self.active = false;
        eprintln!("retrobox-power-manager: unlocked: the session's sound is back");
    }
}

/// How long the outputs are left muted once they are awake, for the card to take the volume.
const SETTLE: std::time::Duration = std::time::Duration::from_millis(250);

/// The outputs woken without a burst: muted first (whatever the card plays when its driver comes
/// back is not heard), woken, given back their volume (which makes PulseAudio write it to the
/// card's mixer again), and unmuted as they were after a moment.
fn wake_quietly(levels: &[SinkLevel]) {
    let flag = |m: bool| if m { "1" } else { "0" };
    for l in levels {
        let _ = pactl(&["set-sink-mute", &l.name, "1"]);
    }
    wake_outputs();
    for l in levels.iter().filter(|l| !l.volume.is_empty()) {
        let mut args = vec!["set-sink-volume".to_string(), l.name.clone()];
        args.extend(l.volume.iter().map(ToString::to_string));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let _ = pactl(&args);
    }
    if !levels.is_empty() {
        std::thread::sleep(SETTLE);
    }
    for l in levels {
        let _ = pactl(&["set-sink-mute", &l.name, flag(l.muted)]);
    }
}

/// Every output woken; one that stays suspended (its reopening failed: right after a resume the
/// sound card's driver may not be back) is suspended and woken again, for a few seconds at most.
fn wake_outputs() {
    let Some(text) = pactl(&["list", "short", "sinks"]) else { return };
    for (name, _) in parse_sinks(&text) {
        let _ = pactl(&["suspend-sink", &name, "0"]);
    }
    for _ in 0..6 {
        let Some(text) = pactl(&["list", "short", "sinks"]) else { return };
        let stuck: Vec<String> = parse_sinks(&text).into_iter().filter(|(_, s)| *s).map(|(n, _)| n).collect();
        if stuck.is_empty() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        for name in &stuck {
            let _ = pactl(&["suspend-sink", name, "1"]);
            let _ = pactl(&["suspend-sink", name, "0"]);
        }
    }
}

impl Drop for Muter {
    fn drop(&mut self) {
        self.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_are_read_with_their_mute_and_binary() {
        let text = "Sink Input #12\n\tDriver: protocol-native.c\n\tMute: no\n\tProperties:\n\t\tapplication.name = \"RetroArch\"\n\t\tapplication.process.binary = \"retroarch\"\n\nSink Input #13\n\tMute: yes\n\tProperties:\n\t\tapplication.process.binary = \"retrobox-greeter\"\n";
        assert_eq!(
            parse_streams(text),
            vec![
                Stream { index: 12, muted: false, binary: "retroarch".into() },
                Stream { index: 13, muted: true, binary: "retrobox-greeter".into() },
            ]
        );
        assert!(parse_streams("").is_empty());
    }

    #[test]
    fn the_sound_comes_back_only_once_the_lock_screen_was_seen_up() {
        std::env::set_var("PATH", "/nonexistent"); // no pactl: only the bookkeeping is tested
        let mut m = Muter::new(How::MuteStreams, true);
        m.mute(); // just before the lock screen starts
        m.follow(false); // not up yet: the sound stays off
        assert!(m.active);
        m.follow(true);
        m.follow(false); // it was up and it is gone: unlocked
        assert!(!m.active);
        m.mute();
        m.since = Some(std::time::Instant::now() - NO_SHOW);
        m.follow(false); // it never came up
        assert!(!m.active);
        let mut off = Muter::new(How::SuspendOutputs, false);
        off.follow(true);
        assert!(!off.active, "lock_mutes = no");
    }

    #[test]
    fn the_level_of_every_output_is_read_to_be_given_back() {
        let text = "Sink #0\n\tState: SUSPENDED\n\tName: alsa_output.speaker\n\tDescription: Speaker\n\tMute: no\n\tVolume: front-left: 39321 /  60% / -13.31 dB,   front-right: 39000 /  60% / -13.31 dB\n\t        balance 0.00\n\tBase Volume: 65536 / 100% / 0.00 dB\n\tProperties:\n\t\talsa.name = \"x\"\n\nSink #1\n\tName: auto_null\n\tMute: yes\n\tVolume: mono: 65536 / 100% / 0.00 dB\n\nSink #2\n\tName: odd\n\tMute: no\n\tVolume: 0: 100% 1: 100%\n";
        assert_eq!(
            parse_sink_levels(text),
            vec![
                SinkLevel { name: "alsa_output.speaker".into(), muted: false, volume: vec![39321, 39000] },
                SinkLevel { name: "auto_null".into(), muted: true, volume: vec![65536] },
                SinkLevel { name: "odd".into(), muted: false, volume: vec![] }, // an old pactl: left as it is
            ]
        );
        assert!(parse_sink_levels("").is_empty());
    }

    #[test]
    fn sinks_are_read_with_their_state() {
        let text = "0\talsa_output.speaker\tmodule-alsa-card.c\ts16le 2ch 48000Hz\tRUNNING\n1\tauto_null\tmodule-null-sink.c\ts16le 2ch 44100Hz\tSUSPENDED\n";
        assert_eq!(parse_sinks(text), vec![("alsa_output.speaker".into(), false), ("auto_null".into(), true)]);
    }
}
