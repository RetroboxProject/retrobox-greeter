//! Whether the in-session lock screen is up, told by a lock file: `retrobox-greeter --session`
//! holds an exclusive `flock` on `$XDG_RUNTIME_DIR/retrobox/lockscreen.lock` for as long as it
//! runs, and the kernel lets it go when the process ends, however it ends (a stale file means
//! nothing). Anyone can ask with a non-blocking shared lock: the power manager, nx-debian's power
//! button and its sleep hook (`flock -n -s FILE true` fails while the lock screen is up).

use nix::{
    errno::Errno,
    fcntl::{flock, FlockArg},
};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::io::AsRawFd,
    path::PathBuf,
};

pub const FILE_NAME: &str = "lockscreen.lock";

/// `$XDG_RUNTIME_DIR/retrobox`, else `/tmp/retrobox-<uid>`.
pub fn dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map_or_else(|| PathBuf::from(format!("/tmp/retrobox-{}", nix::unistd::getuid())), |d| PathBuf::from(d).join("retrobox"))
}

pub fn path() -> PathBuf {
    dir().join(FILE_NAME)
}

/// The lock held by the lock screen. Dropping it (or the process ending) lets it go.
#[derive(Debug)]
pub struct Held {
    _file: File,
}

/// Takes the lock: `Ok(None)` when another lock screen already holds it.
pub fn hold() -> Result<Option<Held>, String> {
    let path = path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let mut file = OpenOptions::new().create(true).truncate(false).write(true).open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    match flock(file.as_raw_fd(), FlockArg::LockExclusiveNonblock) {
        Ok(()) => {
            // Who holds it, for `loginctl unlock-session` (the power manager stops it).
            let _ = file.set_len(0).and_then(|()| writeln!(file, "{}", std::process::id()));
            Ok(Some(Held { _file: file }))
        }
        Err(Errno::EWOULDBLOCK) => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Is a lock screen up in this session?
pub fn is_locked() -> bool {
    let Ok(file) = File::open(path()) else { return false };
    matches!(flock(file.as_raw_fd(), FlockArg::LockSharedNonblock), Err(Errno::EWOULDBLOCK))
}

/// The process of the lock screen that is up, if one is.
pub fn holder() -> Option<i32> {
    if !is_locked() {
        return None;
    }
    fs::read_to_string(path()).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_means_locked_and_only_once() {
        let dir = std::env::temp_dir().join(format!("rg-sl-{}", std::process::id()));
        std::env::set_var("XDG_RUNTIME_DIR", &dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(!is_locked());
        let h = hold().unwrap().expect("first");
        assert!(is_locked());
        assert_eq!(holder(), Some(std::process::id() as i32));
        assert!(hold().unwrap().is_none(), "a second lock screen does not take it");
        drop(h);
        // A process another test is starting at this very moment (a fork not yet exec'd) holds a
        // copy of the file for an instant, and the lock with it: wait for it to let go.
        let start = std::time::Instant::now();
        while is_locked() && start.elapsed() < std::time::Duration::from_secs(2) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!is_locked());
        assert_eq!(holder(), None);
        let _ = fs::remove_dir_all(dir);
    }
}
