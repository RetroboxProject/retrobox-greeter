//! SIGTERM / SIGINT / SIGHUP as a flag the main loop looks at, so that the greeter, which LightDM
//! stops with SIGTERM once the session is up, leaves through its normal exit: the screen is lit
//! and the pads are let go, instead of the process just vanishing.

use nix::sys::signal::{sigaction, SaFlags, SigAction, SigHandler, SigSet, Signal};
use std::sync::atomic::{AtomicBool, Ordering};

static REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: i32) {
    REQUESTED.store(true, Ordering::SeqCst);
}

/// Starts watching for the signals. Safe to call more than once.
pub fn install() {
    let action = SigAction::new(SigHandler::Handler(on_signal), SaFlags::empty(), SigSet::empty());
    for sig in [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP] {
        // SAFETY: the handler only stores into an atomic, which is async-signal-safe.
        let _ = unsafe { sigaction(sig, &action) };
    }
}

/// Has one of them arrived?
pub fn requested() -> bool {
    REQUESTED.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nix::sys::signal::raise;

    #[test]
    fn a_signal_sets_the_flag_instead_of_killing_the_process() {
        install();
        assert!(!requested());
        raise(Signal::SIGTERM).unwrap();
        assert!(requested());
    }
}
