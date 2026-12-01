//! Keyboard presses from X's key events, without the autorepeat: a key held down is one press,
//! not one every 40 ms (three of those would unlock the lock screen).
//!
//! X repeats a held key in one of two ways. By default it sends a release and a press with the
//! same timestamp for each repeat; with DetectableAutoRepeat, only presses. Both are handled.

use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawKey {
    pub press: bool,
    pub code: u8,
    pub time: u32,
}

/// Takes out the release+press pairs that are a repeat (same key, same time, one after the other).
pub fn drop_autorepeat(keys: &[RawKey]) -> Vec<RawKey> {
    let mut out = Vec::with_capacity(keys.len());
    let mut i = 0;
    while i < keys.len() {
        let k = keys[i];
        if !k.press {
            if let Some(next) = keys.get(i + 1) {
                if next.press && next.code == k.code && next.time == k.time {
                    i += 2; // a repeat: the key never went up
                    continue;
                }
            }
        }
        out.push(k);
        i += 1;
    }
    out
}

/// Which keys are down, to tell a new press from a repeated one.
#[derive(Default)]
pub struct Keys {
    down: HashSet<u8>,
}

impl Keys {
    /// The codes that were newly pressed in `keys` (in order).
    pub fn presses(&mut self, keys: &[RawKey]) -> Vec<u8> {
        let mut out = Vec::new();
        for k in drop_autorepeat(keys) {
            if k.press {
                if self.down.insert(k.code) {
                    out.push(k.code);
                }
            } else {
                self.down.remove(&k.code);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(code: u8, time: u32) -> RawKey {
        RawKey { press: true, code, time }
    }
    fn r(code: u8, time: u32) -> RawKey {
        RawKey { press: false, code, time }
    }

    #[test]
    fn taps_are_presses() {
        let mut k = Keys::default();
        assert_eq!(k.presses(&[p(36, 100), r(36, 150), p(36, 400), r(36, 450)]), vec![36, 36]);
    }

    #[test]
    fn x_repeat_pairs_are_dropped() {
        let mut k = Keys::default();
        // press, then three repeats (release+press, same time each), then the real release
        let held = [p(36, 100), r(36, 700), p(36, 700), r(36, 740), p(36, 740), r(36, 780), p(36, 780), r(36, 900)];
        assert_eq!(k.presses(&held), vec![36]);
    }

    #[test]
    fn detectable_repeat_is_presses_only() {
        let mut k = Keys::default();
        assert_eq!(k.presses(&[p(65, 100), p(65, 700), p(65, 740), p(65, 780)]), vec![65]);
        assert_eq!(k.presses(&[r(65, 900), p(65, 1000)]), vec![65], "after the release it is a new press");
    }

    #[test]
    fn a_real_quick_retap_is_not_taken_for_a_repeat() {
        // release and press of the same key but not at the same time: two taps
        let mut k = Keys::default();
        assert_eq!(k.presses(&[p(36, 100), r(36, 130), p(36, 190)]), vec![36, 36]);
    }

    #[test]
    fn other_keys_in_between_do_not_hide_a_repeat_or_a_tap() {
        let mut k = Keys::default();
        assert_eq!(k.presses(&[p(36, 100), p(38, 120), r(38, 160)]), vec![36, 38]);
        // 36 is still down: its repeat does not count
        assert_eq!(k.presses(&[r(36, 700), p(36, 700)]), Vec::<u8>::new());
    }

    #[test]
    fn a_held_key_across_calls_counts_once() {
        let mut k = Keys::default();
        assert_eq!(k.presses(&[p(9, 10)]), vec![9]);
        assert_eq!(k.presses(&[p(9, 50)]), Vec::<u8>::new());
        assert_eq!(k.presses(&[r(9, 90)]), Vec::<u8>::new());
        assert_eq!(k.presses(&[p(9, 200)]), vec![9]);
    }
}
