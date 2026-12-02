//! org.freedesktop.ScreenSaver on the session bus: what video players and browsers call to keep the
//! screen on (`Inhibit` / `UnInhibit`, `SimulateUserActivity`), and to lock (`Lock`,
//! `SetActive(true)`). Only when no one else owns the name: a desktop session has its own.
//!
//! An inhibitor whose client leaves the bus without `UnInhibit` (it crashed) is dropped then.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};
use zbus::{
    blocking::{fdo::DBusProxy, Connection},
    fdo::{RequestNameFlags, RequestNameReply},
    interface,
    message::Header,
};

pub const NAME: &str = "org.freedesktop.ScreenSaver";

/// Shared with the idle loop.
#[derive(Default)]
pub struct Shared {
    /// cookie -> (the client's unique bus name, application, reason)
    inhibitors: Mutex<HashMap<u32, (String, String, String)>>,
    /// `SimulateUserActivity` was called since the idle loop last looked.
    activity: AtomicBool,
    /// When the lock screen came up (for `GetActiveTime`), set by the idle loop.
    pub locked_since: Mutex<Option<Instant>>,
}

impl Shared {
    pub fn inhibited(&self) -> bool {
        !self.inhibitors.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// True once per `SimulateUserActivity`.
    pub fn take_activity(&self) -> bool {
        self.activity.swap(false, Ordering::SeqCst)
    }

    fn drop_owner(&self, owner: &str) {
        let mut map = self.inhibitors.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, (o, app, _)| {
            let gone = o == owner;
            if gone {
                eprintln!("retrobox-power-manager: {app} left the bus: its screen inhibitor is gone");
            }
            !gone
        });
    }
}

type Callback = Box<dyn Fn() -> bool + Send + Sync>;

struct ScreenSaver {
    shared: Arc<Shared>,
    next: u32,
    lock: Callback,
    locked: Callback,
}

#[interface(name = "org.freedesktop.ScreenSaver")]
impl ScreenSaver {
    fn inhibit(&mut self, #[zbus(header)] hdr: Header<'_>, application_name: &str, reason_for_inhibit: &str) -> u32 {
        self.next = self.next.wrapping_add(1).max(1);
        let owner = hdr.sender().map(ToString::to_string).unwrap_or_default();
        eprintln!("retrobox-power-manager: {application_name} keeps the screen on ({reason_for_inhibit})");
        self.shared
            .inhibitors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(self.next, (owner, application_name.into(), reason_for_inhibit.into()));
        self.next
    }

    fn un_inhibit(&mut self, cookie: u32) {
        if let Some((_, app, _)) = self.shared.inhibitors.lock().unwrap_or_else(|e| e.into_inner()).remove(&cookie) {
            eprintln!("retrobox-power-manager: {app} lets the screen go off again");
        }
    }

    fn simulate_user_activity(&self) {
        self.shared.activity.store(true, Ordering::SeqCst);
    }

    fn lock(&self) {
        (self.lock)();
    }

    fn get_active(&self) -> bool {
        (self.locked)()
    }

    fn set_active(&self, e: bool) -> bool {
        e && (self.lock)()
    }

    fn get_active_time(&self) -> u32 {
        self.shared
            .locked_since
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map_or(0, |t| t.elapsed().as_secs() as u32)
    }
}

/// Serves the interface on the session bus, in the background. None when there is no session bus
/// or the name has an owner already.
pub fn serve(
    shared: Arc<Shared>,
    lock: impl Fn() -> bool + Send + Sync + 'static,
    locked: impl Fn() -> bool + Send + Sync + 'static,
) -> Option<Connection> {
    let conn = match Connection::session() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("retrobox-power-manager: no session bus ({e}): no org.freedesktop.ScreenSaver");
            return None;
        }
    };
    let (lock, locked) = (Arc::new(lock), Arc::new(locked));
    for path in ["/org/freedesktop/ScreenSaver", "/ScreenSaver"] {
        let (l, k) = (lock.clone(), locked.clone());
        let iface = ScreenSaver { shared: shared.clone(), next: 0, lock: Box::new(move || l()), locked: Box::new(move || k()) };
        if let Err(e) = conn.object_server().at(path, iface) {
            eprintln!("retrobox-power-manager: {path}: {e}");
            return None;
        }
    }
    match conn.request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into()) {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {}
        Ok(_) => {
            eprintln!("retrobox-power-manager: {NAME} has an owner already (a desktop's): not serving it");
            return None;
        }
        Err(e) => {
            eprintln!("retrobox-power-manager: {NAME}: {e}");
            return None;
        }
    }
    // Clients that leave the bus take their inhibitors with them.
    let watch = conn.clone();
    let _ = std::thread::Builder::new().name("screensaver-owners".into()).spawn(move || {
        let Ok(proxy) = DBusProxy::new(&watch) else { return };
        let Ok(changes) = proxy.receive_name_owner_changed() else { return };
        for sig in changes {
            if let Ok(args) = sig.args() {
                if args.new_owner().is_none() {
                    shared.drop_owner(args.name().as_str());
                }
            }
        }
    });
    Some(conn)
}
