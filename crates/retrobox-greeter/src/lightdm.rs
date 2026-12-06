//! LightDM greeter protocol, client side, in plain Rust (no liblightdm, no glib).
//!
//! The daemon starts the greeter with two pipe fds in `LIGHTDM_TO_SERVER_FD` and
//! `LIGHTDM_FROM_SERVER_FD`. Messages are `u32 id, u32 payload length, payload`, all integers
//! big-endian, strings `u32 length + bytes`. The authoritative sources are lightdm's `src/greeter.c`
//! (daemon side) and `liblightdm-gobject/greeter.c` (the C client this replaces).
//!
//! Only what a no-password greeter needs: connect, authenticate one user, start the session.

use std::{
    collections::HashMap,
    fmt,
    fs::File,
    io::{self, Read, Write},
    os::fd::FromRawFd,
};

const API_VERSION: u32 = 1;
/// The daemon never sends anything near this; it only guards against a corrupt length.
const MAX_PAYLOAD: u32 = 64 * 1024;

// Greeter -> daemon.
const CONNECT: u32 = 0;
const AUTHENTICATE: u32 = 1;
const CONTINUE_AUTHENTICATION: u32 = 3;
const START_SESSION: u32 = 4;
const CANCEL_AUTHENTICATION: u32 = 5;
// Daemon -> greeter.
const CONNECTED: u32 = 0;
const PROMPT_AUTHENTICATION: u32 = 1;
const END_AUTHENTICATION: u32 = 2;
const SESSION_RESULT: u32 = 3;
const CONNECTED_V2: u32 = 7;
// PAM message styles (security/_pam_types.h).
const PAM_PROMPT_ECHO_OFF: u32 = 1;
const PAM_PROMPT_ECHO_ON: u32 = 2;
const PAM_ERROR_MSG: u32 = 3;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// The daemon closed the pipe.
    Closed,
    Protocol(String),
    /// PAM asked for a password: the PAM service is not the passwordless one.
    NeedsPassword,
    /// PAM refused the user (PAM result code).
    Denied(u32),
    SessionFailed,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Closed => write!(f, "the daemon closed the connection"),
            Error::Protocol(s) => write!(f, "protocol error: {s}"),
            Error::NeedsPassword => write!(
                f,
                "PAM asked for a password: set pam-service=retrobox-greeter (see /usr/share/retrobox-greeter/examples)"
            ),
            Error::Denied(rc) => write!(f, "authentication refused (PAM result {rc})"),
            Error::SessionFailed => write!(f, "the daemon could not start the session"),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    /// The greeter can stay up and let the user try again (wrong session, PAM said no).
    /// Anything else means the daemon is gone or confused, and the greeter should exit.
    pub fn is_recoverable(&self) -> bool {
        matches!(self, Error::NeedsPassword | Error::Denied(_) | Error::SessionFailed)
    }

    /// A short line for the screen, in `lang` (`es` or English).
    /// `session` is what was asked for; `session_found` says whether its `.desktop` file exists.
    pub fn on_screen(&self, lang: &str, session: &str, session_found: bool) -> String {
        let es = lang == "es";
        match self {
            Error::SessionFailed if !session.is_empty() && !session_found => {
                if es {
                    format!("No existe la sesión «{session}». Inténtalo de nuevo")
                } else {
                    format!("Session \"{session}\" not found. Try again")
                }
            }
            Error::SessionFailed if !session.is_empty() => {
                if es {
                    format!("No se pudo iniciar la sesión «{session}». Inténtalo de nuevo")
                } else {
                    format!("Could not start session \"{session}\". Try again")
                }
            }
            Error::SessionFailed => {
                if es { "No se pudo iniciar la sesión. Inténtalo de nuevo".into() }
                else { "Could not start the session. Try again".into() }
            }
            Error::NeedsPassword => {
                if es { "PAM pide contraseña: falta pam-service=retrobox-greeter".into() }
                else { "PAM asks for a password: pam-service=retrobox-greeter is missing".into() }
            }
            Error::Denied(_) => {
                if es { "No se pudo entrar con esta cuenta. Inténtalo de nuevo".into() }
                else { "This account could not be logged in. Try again".into() }
            }
            _ => self.to_string(),
        }
    }
}

/// The session to start: the configured one, else the first Retrobox session that is installed
/// (retrobox-labwc, then retrobox-openbox); `None` when there is none.
pub fn pick_session(configured: &str, exists: impl Fn(&str) -> bool) -> Option<String> {
    if !configured.is_empty() {
        return Some(configured.into());
    }
    greeter_ui::config::SESSIONS.iter().find(|s| exists(s)).map(|s| (*s).into())
}

/// Whether LightDM would find `name` among its sessions (`xsessions` / `wayland-sessions`).
pub fn session_exists(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && ["/usr/share/xsessions", "/usr/share/wayland-sessions"]
            .iter()
            .any(|d| std::path::Path::new(d).join(format!("{name}.desktop")).exists())
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::UnexpectedEof || e.kind() == io::ErrorKind::BrokenPipe {
            Error::Closed
        } else {
            Error::Io(e)
        }
    }
}

/// One outgoing message.
struct Msg(Vec<u8>);

impl Msg {
    fn new(id: u32) -> Self {
        let mut m = Msg(Vec::with_capacity(64));
        m.int(id).int(0); // length patched in `send`
        m
    }
    fn int(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    fn str(&mut self, s: &str) -> &mut Self {
        self.int(s.len() as u32);
        self.0.extend_from_slice(s.as_bytes());
        self
    }
    fn send<W: Write>(&mut self, w: &mut W) -> Result<(), Error> {
        let payload = (self.0.len() - 8) as u32;
        self.0[4..8].copy_from_slice(&payload.to_be_bytes());
        w.write_all(&self.0)?;
        w.flush()?;
        Ok(())
    }
}

/// Reads fields out of one incoming payload, never past its end.
struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    fn done(&self) -> bool {
        self.pos >= self.buf.len()
    }
    fn int(&mut self) -> Result<u32, Error> {
        let b = self.buf.get(self.pos..self.pos + 4).ok_or_else(|| Error::Protocol("short integer".into()))?;
        self.pos += 4;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn string(&mut self) -> Result<String, Error> {
        let n = self.int()? as usize;
        let b = self
            .pos
            .checked_add(n)
            .and_then(|end| self.buf.get(self.pos..end))
            .ok_or_else(|| Error::Protocol("short string".into()))?;
        self.pos += n;
        Ok(String::from_utf8_lossy(b).into_owned())
    }
}

pub struct Daemon<R, W> {
    rx: R,
    tx: W,
    /// `autologin-user`, `select-user`, `default-session`, ... as sent by the daemon.
    pub hints: HashMap<String, String>,
    /// Sequence number of the last authentication; the daemon echoes it back, and a stale
    /// answer from an earlier attempt must not be mistaken for the current one.
    seq: u32,
}

/// `None` when not started by LightDM (no fds in the environment).
pub fn from_env() -> Option<Result<Daemon<File, File>, Error>> {
    let to_server = std::env::var("LIGHTDM_TO_SERVER_FD").ok();
    let from_server = std::env::var("LIGHTDM_FROM_SERVER_FD").ok();
    if to_server.is_none() && from_server.is_none() {
        return None;
    }
    let fd = |v: Option<String>, name: &str| -> Result<i32, Error> {
        v.as_deref()
            .and_then(|s| s.parse::<i32>().ok())
            .filter(|n| *n >= 0)
            .ok_or_else(|| Error::Protocol(format!("{name} is missing or not a file descriptor")))
    };
    Some((|| {
        let (to, from) = (fd(to_server, "LIGHTDM_TO_SERVER_FD")?, fd(from_server, "LIGHTDM_FROM_SERVER_FD")?);
        // SAFETY: the daemon opened these two fds for us and nothing else in the process uses them.
        let (tx, rx) = unsafe { (File::from_raw_fd(to), File::from_raw_fd(from)) };
        Ok(Daemon { rx, tx, hints: HashMap::new(), seq: 0 })
    })())
}

impl<R: Read, W: Write> Daemon<R, W> {
    #[cfg(test)]
    pub fn new(rx: R, tx: W) -> Self {
        Self { rx, tx, hints: HashMap::new(), seq: 0 }
    }

    fn read_msg(&mut self) -> Result<(u32, Vec<u8>), Error> {
        let mut head = [0u8; 8];
        self.rx.read_exact(&mut head)?;
        let id = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
        let len = u32::from_be_bytes([head[4], head[5], head[6], head[7]]);
        if len > MAX_PAYLOAD {
            return Err(Error::Protocol(format!("message of {len} bytes")));
        }
        let mut payload = vec![0u8; len as usize];
        self.rx.read_exact(&mut payload)?;
        Ok((id, payload))
    }

    /// Handshake; fills `hints`. Not resettable: on a lock the daemon starts a fresh greeter.
    pub fn connect(&mut self) -> Result<(), Error> {
        let mut m = Msg::new(CONNECT);
        m.str(concat!("retrobox-greeter ", env!("CARGO_PKG_VERSION"))).int(0).int(API_VERSION);
        m.send(&mut self.tx)?;
        loop {
            let (id, p) = self.read_msg()?;
            let mut c = Cursor::new(&p);
            match id {
                CONNECTED_V2 => {
                    let _api = c.int()?;
                    let _version = c.string()?;
                    for _ in 0..c.int()? {
                        let (k, v) = (c.string()?, c.string()?);
                        self.hints.insert(k, v);
                    }
                    return Ok(());
                }
                CONNECTED => {
                    // API 0: version, then pairs until the end.
                    let _version = c.string()?;
                    while !c.done() {
                        let (k, v) = (c.string()?, c.string()?);
                        self.hints.insert(k, v);
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
    }

    /// Authenticates `user` (no prompt expected) and asks for `session` (empty = the default one).
    /// On success the daemon starts the session (or, on a lock screen, goes back to the one that
    /// is already open) and stops this process, so this may not return.
    ///
    /// After an error that `is_recoverable` it can simply be called again: the daemon drops the
    /// previous authentication when a new one starts.
    pub fn login(&mut self, user: &str, session: &str) -> Result<(), Error> {
        self.seq += 1;
        let seq = self.seq;
        Msg::new(AUTHENTICATE).int(seq).str(user).send(&mut self.tx)?;
        loop {
            let (id, p) = self.read_msg()?;
            let mut c = Cursor::new(&p);
            match id {
                PROMPT_AUTHENTICATION => {
                    if c.int()? != seq {
                        continue;
                    }
                    let _user = c.string()?;
                    let mut secrets = 0;
                    for _ in 0..c.int()? {
                        let style = c.int()?;
                        let text = c.string()?;
                        match style {
                            PAM_PROMPT_ECHO_OFF | PAM_PROMPT_ECHO_ON => secrets += 1,
                            PAM_ERROR_MSG => eprintln!("pam: error: {text}"),
                            _ => eprintln!("pam: {text}"),
                        }
                    }
                    if secrets > 0 {
                        Msg::new(CANCEL_AUTHENTICATION).send(&mut self.tx)?;
                        return Err(Error::NeedsPassword);
                    }
                    // Only messages: PAM still waits for an (empty) answer.
                    Msg::new(CONTINUE_AUTHENTICATION).int(0).send(&mut self.tx)?;
                }
                END_AUTHENTICATION => {
                    if c.int()? != seq {
                        continue;
                    }
                    let _user = c.string()?;
                    match c.int()? {
                        0 => break,
                        rc => return Err(Error::Denied(rc)),
                    }
                }
                _ => {} // idle, reset, ...
            }
        }
        Msg::new(START_SESSION).str(session).send(&mut self.tx)?;
        loop {
            match self.read_msg() {
                Ok((SESSION_RESULT, p)) => {
                    return if Cursor::new(&p).int()? == 0 { Ok(()) } else { Err(Error::SessionFailed) };
                }
                Ok(_) => {}
                // The daemon stops the greeter as the session comes up.
                Err(Error::Closed) => return Ok(()),
                Err(e) => return Err(e),
            }
        }
    }
}

/// Who to log in: `user =` in `greeter.ini`, else the daemon's `select-user` or `autologin-user`
/// hint, else the lowest-uid human account in `passwd` (the usual one-user console).
pub fn pick_user(configured: &str, hints: &HashMap<String, String>, passwd: &str) -> Option<String> {
    if !configured.is_empty() {
        return Some(configured.into());
    }
    for key in ["select-user", "autologin-user"] {
        if let Some(u) = hints.get(key).filter(|u| !u.is_empty()) {
            return Some(u.clone());
        }
    }
    passwd
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            let uid: u32 = f.get(2)?.parse().ok()?;
            let shell = f.get(6)?;
            let human = (1000..60000).contains(&uid) && !shell.ends_with("nologin") && !shell.ends_with("/false");
            human.then(|| (uid, f[0].to_string()))
        })
        .min()
        .map(|(_, name)| name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::net::UnixStream, thread};

    fn be(v: u32) -> Vec<u8> {
        v.to_be_bytes().to_vec()
    }
    fn s(v: &str) -> Vec<u8> {
        [be(v.len() as u32), v.as_bytes().to_vec()].concat()
    }
    /// A framed message, built by hand from the layout in lightdm's `src/greeter.c`.
    fn frame(id: u32, parts: &[Vec<u8>]) -> Vec<u8> {
        let payload = parts.concat();
        [be(id), be(payload.len() as u32), payload].concat()
    }
    fn expect(sock: &mut UnixStream, want: &[u8]) {
        let mut got = vec![0u8; want.len()];
        sock.read_exact(&mut got).unwrap();
        assert_eq!(got, want);
    }

    fn pair() -> (Daemon<UnixStream, UnixStream>, UnixStream) {
        let (a, b) = UnixStream::pair().unwrap();
        (Daemon::new(a.try_clone().unwrap(), a), b)
    }

    #[test]
    fn wire_layout_is_big_endian_and_length_prefixed() {
        let mut out = Vec::new();
        Msg::new(AUTHENTICATE).int(1).str("ab").send(&mut out).unwrap();
        assert_eq!(out, [0, 0, 0, 1, 0, 0, 0, 10, 0, 0, 0, 1, 0, 0, 0, 2, b'a', b'b']);
    }

    #[test]
    fn connect_reads_v2_hints() {
        let (mut d, mut srv) = pair();
        let t = thread::spawn(move || {
            let v = concat!("retrobox-greeter ", env!("CARGO_PKG_VERSION"));
            expect(&mut srv, &frame(0, &[s(v), be(0), be(1)]));
            let hints = [be(2), s("autologin-user"), s("pi"), s("default-session"), s("retrobox")];
            srv.write_all(&frame(7, &[be(1), s("1.33.1"), hints.concat()])).unwrap();
        });
        d.connect().unwrap();
        t.join().unwrap();
        assert_eq!(d.hints["autologin-user"], "pi");
        assert_eq!(d.hints["default-session"], "retrobox");
    }

    #[test]
    fn connect_reads_v0_hints() {
        let (mut d, mut srv) = pair();
        let t = thread::spawn(move || {
            let mut sink = [0u8; 4096];
            let _ = srv.read(&mut sink).unwrap();
            srv.write_all(&frame(0, &[s("1.0"), s("select-user"), s("ana")])).unwrap();
        });
        d.connect().unwrap();
        t.join().unwrap();
        assert_eq!(d.hints["select-user"], "ana");
    }

    #[test]
    fn login_without_prompt_starts_the_session() {
        let (mut d, mut srv) = pair();
        let t = thread::spawn(move || {
            expect(&mut srv, &frame(1, &[be(1), s("pi")]));
            // A stale message from another sequence number and an idle notice are ignored.
            srv.write_all(&frame(2, &[be(9), s("pi"), be(1)])).unwrap();
            srv.write_all(&frame(5, &[])).unwrap();
            srv.write_all(&frame(2, &[be(1), s("pi"), be(0)])).unwrap();
            expect(&mut srv, &frame(4, &[s("")]));
            srv.write_all(&frame(3, &[be(0)])).unwrap();
        });
        d.login("pi", "").unwrap();
        t.join().unwrap();
    }

    #[test]
    fn login_survives_the_daemon_killing_us_after_start_session() {
        let (mut d, mut srv) = pair();
        let t = thread::spawn(move || {
            expect(&mut srv, &frame(1, &[be(1), s("pi")]));
            srv.write_all(&frame(2, &[be(1), s("pi"), be(0)])).unwrap();
            expect(&mut srv, &frame(4, &[s("retrobox")]));
            // dropped: pipe closes
        });
        d.login("pi", "retrobox").unwrap();
        t.join().unwrap();
    }

    #[test]
    fn info_only_prompt_gets_an_empty_answer() {
        let (mut d, mut srv) = pair();
        let t = thread::spawn(move || {
            expect(&mut srv, &frame(1, &[be(1), s("pi")]));
            srv.write_all(&frame(1, &[be(1), s("pi"), be(1), be(4), s("welcome")])).unwrap();
            expect(&mut srv, &frame(3, &[be(0)]));
            srv.write_all(&frame(2, &[be(1), s("pi"), be(0)])).unwrap();
            expect(&mut srv, &frame(4, &[s("")]));
        });
        d.login("pi", "").unwrap();
        t.join().unwrap();
    }

    #[test]
    fn password_prompt_is_cancelled_and_reported() {
        let (mut d, mut srv) = pair();
        let t = thread::spawn(move || {
            expect(&mut srv, &frame(1, &[be(1), s("pi")]));
            srv.write_all(&frame(1, &[be(1), s("pi"), be(1), be(1), s("Password: ")])).unwrap();
            expect(&mut srv, &frame(5, &[]));
        });
        assert!(matches!(d.login("pi", ""), Err(Error::NeedsPassword)));
        t.join().unwrap();
    }

    #[test]
    fn refused_user_and_failed_session_are_errors() {
        let (mut d, mut srv) = pair();
        let t = thread::spawn(move || {
            let mut sink = [0u8; 64];
            let _ = srv.read(&mut sink).unwrap();
            srv.write_all(&frame(2, &[be(1), s("root"), be(7)])).unwrap();
        });
        assert!(matches!(d.login("root", ""), Err(Error::Denied(7))));
        t.join().unwrap();

        let (mut d, mut srv) = pair();
        let t = thread::spawn(move || {
            let mut sink = [0u8; 64];
            let _ = srv.read(&mut sink).unwrap();
            srv.write_all(&frame(2, &[be(1), s("pi"), be(0)])).unwrap();
            let _ = srv.read(&mut sink).unwrap();
            srv.write_all(&frame(3, &[be(1)])).unwrap();
        });
        assert!(matches!(d.login("pi", ""), Err(Error::SessionFailed)));
        t.join().unwrap();
    }

    #[test]
    fn can_try_again_after_the_session_failed() {
        let (mut d, mut srv) = pair();
        let t = thread::spawn(move || {
            // First try: authenticated, but the session does not exist.
            expect(&mut srv, &frame(1, &[be(1), s("pi")]));
            srv.write_all(&frame(2, &[be(1), s("pi"), be(0)])).unwrap();
            expect(&mut srv, &frame(4, &[s("nope")]));
            srv.write_all(&frame(3, &[be(1)])).unwrap();
            // Second try: a new sequence number, and a late answer to the first one is ignored.
            expect(&mut srv, &frame(1, &[be(2), s("pi")]));
            srv.write_all(&frame(2, &[be(1), s("pi"), be(7)])).unwrap();
            srv.write_all(&frame(2, &[be(2), s("pi"), be(0)])).unwrap();
            expect(&mut srv, &frame(4, &[s("retrobox-openbox")]));
            srv.write_all(&frame(3, &[be(0)])).unwrap();
        });
        let e = d.login("pi", "nope").unwrap_err();
        assert!(matches!(e, Error::SessionFailed) && e.is_recoverable());
        d.login("pi", "retrobox-openbox").unwrap();
        t.join().unwrap();
    }

    #[test]
    fn only_a_dead_daemon_is_fatal() {
        assert!(Error::SessionFailed.is_recoverable());
        assert!(Error::NeedsPassword.is_recoverable());
        assert!(Error::Denied(7).is_recoverable());
        assert!(!Error::Closed.is_recoverable());
        assert!(!Error::Protocol("x".into()).is_recoverable());
    }

    #[test]
    fn on_screen_messages_name_the_session() {
        let missing = Error::SessionFailed.on_screen("es", "retrobox-openbox", false);
        assert!(missing.contains("retrobox-openbox") && missing.contains("No existe"));
        let broken = Error::SessionFailed.on_screen("en", "retrobox-openbox", true);
        assert!(broken.contains("Could not start") && broken.contains("retrobox-openbox"));
        assert!(!session_exists(""));
        assert!(!session_exists("../x"));
    }

    #[test]
    fn corrupt_input_is_an_error_not_a_panic() {
        let (mut d, mut srv) = pair();
        srv.write_all(&frame(2, &[be(1), be(500)])).unwrap(); // string longer than the payload
        assert!(matches!(d.login("pi", ""), Err(Error::Protocol(_))));
        let (mut d, mut srv) = pair();
        srv.write_all(&[0, 0, 0, 2, 0xff, 0xff, 0xff, 0xff]).unwrap(); // absurd length
        assert!(matches!(d.login("pi", ""), Err(Error::Protocol(_))));
    }

    #[test]
    fn picks_the_session_labwc_then_openbox_then_none() {
        let only = |name: &'static str| move |s: &str| s == name;
        assert_eq!(pick_session("", |_| true).as_deref(), Some("retrobox-labwc"));
        assert_eq!(pick_session("", only("retrobox-openbox")).as_deref(), Some("retrobox-openbox"));
        assert_eq!(pick_session("", |_| false), None);
        assert_eq!(pick_session("mine", |_| false).as_deref(), Some("mine"));
    }

    #[test]
    fn picks_user_in_order() {
        let passwd = "root:x:0:0::/root:/bin/bash\nnobody:x:65534:65534::/:/usr/sbin/nologin\n\
                      svc:x:1001:1001::/h:/usr/sbin/nologin\nzed:x:1002:1002::/h:/bin/bash\nana:x:1000:1000::/h:/bin/bash\n";
        let mut hints = HashMap::new();
        assert_eq!(pick_user("", &hints, passwd).as_deref(), Some("ana"));
        hints.insert("autologin-user".into(), "zed".into());
        assert_eq!(pick_user("", &hints, passwd).as_deref(), Some("zed"));
        hints.insert("select-user".into(), "bob".into());
        assert_eq!(pick_user("", &hints, passwd).as_deref(), Some("bob"));
        assert_eq!(pick_user("pi", &hints, passwd).as_deref(), Some("pi"));
        assert_eq!(pick_user("", &HashMap::new(), "root:x:0:0::/root:/bin/bash\n"), None);
    }
}
