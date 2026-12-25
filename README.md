# retrobox-greeter

A no-password greeter, lock screen and power manager in the style of the Switch's lock screen
and of [retrobox-overlay](https://github.com/RetroboxProject/retrobox-overlay): a plain background
or wallpapers, the time, the battery and the network, laid out as the overlay lays them out. No
password. Three programs:

- **`retrobox-greeter`** as LightDM's greeter: the same button three times (or a swipe) logs in, and with LightDM's
  `lock-screen` hint it is the lock screen of the sessions LightDM started (X11 or Wayland), on its own VT.
- **`retrobox-greeter --session`**: the lock screen of a running session, drawn in the session itself
  (a layer-shell surface under Wayland, an override-redirect window that takes the keyboard and the
  pointer under X11), so it is on screen in a fraction of a second. No LightDM needed.
- **`retrobox-power-manager`**: turns the screen off when idle, and puts one of the two lock screens up
  before a suspend and when idle.

**Status:** all three work and are tested in CI (the lock screen under Xvfb, the power manager against a
fake logind with the real lock screen); the Wayland lock screen is tried by hand under labwc. The LightDM
protocol is tested against a fake daemon, not yet against a real LightDM.

## Layout

- `crates/greeter-ui`: drawing (tiny-skia + fontdue: `render.rs`, `wallpaper.rs`, `shadow.rs`, `font.rs`,
  `clock.rs`, `icons.rs`, `battery.rs`), the battery and network status (`status.rs`), `greeter.ini`, the lock
  screen's rules (`lock.rs`, `gesture.rs`), gamepads, input activity, the backlight and the lock file. No
  windowing. The drawing is behind the `screen` feature (on by default; the power manager leaves it out).
- `crates/retrobox-greeter`: the X11 window (`x11.rs`), the outputs of LightDM's X server (`outputs.rs`), the
  Wayland layer surface (`wayland.rs`) and the LightDM protocol (`lightdm.rs`).
- `assets/icons`: the network and battery icons (the overlay's, see `assets/icons/NOTICE`).
- `crates/retrobox-power-manager`: logind, idleness, the screen off, org.freedesktop.ScreenSaver.
- `data/session.d`: the session step that starts the power manager; `data/releases.d`: the repository for
  `retrobox-update`; `component.ini`: the component's manifest.

## Trying it (no LightDM, no Switch needed)

```
cargo run -p retrobox-greeter -- --png /tmp/greeter.png --preview     # one frame, fixed battery and Wi-Fi icons
cargo run -p retrobox-greeter -- --png /tmp/l.png --preview --locked --error "Session not found"   # the lock screen, with an error
cargo run -p retrobox-greeter -- --demo                               # a window; Enter/Space = A, Esc = quit
cargo run -p retrobox-greeter -- --demo --fullscreen                  # override-redirect over the whole screen (what the greeter does)
cargo run -p retrobox-greeter -- --demo --size 1280x720 --config data/greeter.ini
cargo run -p retrobox-greeter -- --session                            # lock this session (X11 or Wayland): three Enters unlock
cargo run -p retrobox-power-manager -- --status                       # what the power manager sees, every second
```

Under Wayland (labwc) `--demo` runs through XWayland. For `--fullscreen`, use Xephyr so it
covers only the nested server: `Xephyr :2 -screen 1280x720 & DISPLAY=:2 cargo run -p retrobox-greeter -- --demo --fullscreen`.

Gamepad: any button counts, as on the keyboard (`swap_ab` is gone: no button is special). The greeter reads `/dev/input/event*` itself, so the
user it runs as (`lightdm`) must be in the `input` group; without access it still works from the
keyboard. It prints `input: gamepad found: ...` to stderr, which is the quickest way to check it.

Exit status: 0 = confirmed (prints `unlock`), 10 = closed, 1 = error, 2 = usage.

## LightDM

The protocol is spoken directly (no liblightdm, no glib): two pipe fds in `LIGHTDM_TO_SERVER_FD` /
`LIGHTDM_FROM_SERVER_FD`, big-endian `u32` ids, lengths and string lengths. On A / Start the greeter sends
`authenticate <user>` and `start_session <session>`. Started by LightDM it runs fullscreen; outside it,
`--demo` is unchanged.

- **Who:** the account LightDM names (`select-user` / `autologin-user`), else the lowest-uid normal account.
  **Session:** `retrobox-labwc` if it is installed, else `retrobox-openbox`; with neither, the greeter says so on
  screen and logs nobody in. Neither is written by the packages: to choose by hand (several accounts, another
  session), set `user =` and/or `session =` in `/etc/retrobox/greeter.ini`, or in a drop-in of
  `/etc/retrobox/greeter.ini.d/*.ini` (read after it, in name order, the last one wins).
- **No password:** the package installs `/etc/pam.d/retrobox-greeter` (`pam_permit`, but only for uid >= 1000
  with a real shell, since the greeter runs as `lightdm` and names the account itself). If PAM still asks for
  a password the greeter cancels and exits with `PAM asked for a password`.
- **Switching on:** installing the greeter alone does not change LightDM. Retrobox's session packages
  (retrobox-system-settings' `retrobox-session-labwc` and `retrobox-session-openbox`, which depend on this
  package) write `/etc/lightdm/lightdm.conf.d/60-retrobox-session.conf`: this greeter, its PAM service and
  LightDM's **autologin**, so the machine boots straight into the session, and the greeter is the lock screen and
  what comes after a session ends. On any other machine, copy
  `/usr/share/retrobox-greeter/examples/50-retrobox-greeter.conf` to `/etc/lightdm/lightdm.conf.d/`, and delete
  it to go back. Try it first with `lightdm --test-mode --debug`.
- The greeter is not resettable, so on a lock LightDM starts a fresh one.

## The power manager (`retrobox-power-manager`)

It runs in the user's session, under X11 or Wayland, with or without LightDM. Retrobox's console
sessions (retrobox-system-settings' labwc and Openbox sessions, 0.2 or later) start it through the
component's session step, `session.d/70-retrobox-power-manager` (installed in
`/usr/share/retrobox/components/greeter/session.d/`; a step of the same name in
`/etc/retrobox/session.d/` replaces it, a link to `/dev/null` there turns it off); desktop sessions
start it through `/etc/xdg/autostart/retrobox-power-manager.desktop`, which runs the same step. One runs at a time; its log is
`~/.local/state/retrobox/logs/power-manager.log`.

- **Which lock screen** (`lock_with`): `greeter` is LightDM's (this greeter with the `lock-screen` hint,
  on its own VT and X server: the session behind is left alone, which also hides whatever the session's
  compositor does across a suspend), only in a session LightDM started, X11 or Wayland (LightDM runs
  Wayland sessions too; its greeter stays on X). `session` is `retrobox-greeter --session`, drawn in the
  session itself: on screen in a fraction of a second, and the only one without LightDM. `auto`, the
  default, takes the greeter when LightDM started the session (`XDG_SESSION_PATH` is set), else the
  in-session one.
- **Before a suspend** (`lock_on_suspend`): it holds a logind *delay* inhibitor on sleep. When the system
  is about to suspend it puts the lock screen up and lets the suspend go on as soon as it is on screen: the
  in-session one says so (it waits 2 s at most), LightDM's greeter is up once our session stops being the
  active one (5 s at most). The lock screen is what the resume shows.
  The lock screen takes its time, so that time is not seen: the moment the suspend is announced the
  screen goes off (the backlight, as for the idle screen off), the sound goes off (see below) and the
  gamepads are held (EVIOCGRAB) so that nothing pressed reaches the session behind. The lock screen,
  which asks logind whether a suspend is under way, then neither lights the screen nor counts a thing
  pressed until the resume; the resume lights the screen, with the lock screen already drawn. A suspend
  that never comes is given up on after 30 s (the screen is lit and the pads are let go). logind only waits `InhibitDelayMaxSec` for it: the package
  installs `/etc/systemd/logind.conf.d/50-retrobox-power-manager.conf` (6 s; the last drop-in wins, so it
  overrides nx-debian's 250 ms), which applies after a reboot. A suspend never waits longer than the lock
  screen takes.
- **Sound while locked** (`lock_mutes`, default on): the session's sound is off for as long as a lock screen is
  up, and comes back at the unlock, through `pactl` (PulseAudio or PipeWire's pulse server). With LightDM's
  greeter every output of the session's server is suspended, which also closes the sound card, so the greeter
  (another user, another audio server) can play sounds of its own on it; meanwhile
  `$XDG_RUNTIME_DIR/retrobox/sound-off` tells nx-debian's sleep hook to leave them alone at a resume, and they
  are woken at the unlock, muted first, given back the volume they had and unmuted a moment later, so that
  a card that comes back at full volume is not heard. With the in-session lock screen every stream is muted but its own; the ones it
  muted are written down in `$XDG_RUNTIME_DIR/retrobox/muted-streams` (PulseAudio remembers a stream's mute for
  its application), and a power manager that starts unmutes what an earlier one left muted.
- **Screen off** (`screen_off`, minutes, default 5, `0` = never): the backlight's `bl_power` when the user may
  write it (group `video`), else X's DPMS, else `wlopm` under Wayland. The first input turns it on. logind's
  `IdleHint` follows it.
- **Idle lock** (`idle_lock`, seconds, default 300, `0` = never).
- **What counts as input:** every device in `/dev/input` (keyboards, mice, touchscreens and gamepads; the
  user must be in `input`, which Retrobox sees to), and X's idle time under X11. Without access to
  `/dev/input` the screen off and the idle lock turn themselves off: a game played with a pad would look idle.
- **What stops both:** an `idle` inhibitor of the user in logind (retrobox-core holds one while a game runs),
  or one taken through **org.freedesktop.ScreenSaver** (`Inhibit`), which it serves on the session bus when no
  desktop does: video players and browsers use it. An inhibitor whose client leaves the bus is dropped.
- **logind:** `loginctl lock-session` locks, `loginctl unlock-session` unlocks the in-session lock screen,
  and the session's
  `LockedHint` follows the lock screen.
- `retrobox-power-manager --now` puts the lock screen up at once; `--status` prints what it sees every second
  (input, inhibitors, lock), and changes nothing.

## The screen

At the top right, retrobox-overlay's status line, with its sizes, its bold text and its place: the network icon
(Ethernet, Wi-Fi by signal, or none without a connection) and the battery with its percentage (its icon by
steps, red at 20 % or less, green when it is full and plugged in, one of its own on the charger). They are read
as Retrostation reads its own: from NetworkManager (else the default route) and sysfs. At the bottom, as high as the overlay's help and with its text, how to go on or the padlock.
The big clock, at the top left, is the greeter's own.
Sizes are the overlay's, in millimetres: `dpi` in the `[display]` section of its `overlay.ini`
(`/etc/retrobox`, then `~/.config/retrobox` where it can be read) sizes both; only the clock follows the
screen's height. The sizes in `crates/greeter-ui/src/render.rs` are those of the overlay's `src/ui/panel.rs`, and
`src/system/status.rs` and `src/ui/battery.rs` of the overlay are the
same files as `crates/greeter-ui/src/status.rs` and `battery.rs` here: change both. Text and icons are white
(`foreground`) with a soft shadow, so they read on light wallpapers; the font is Nunito (from retrobox-core; Noto Sans without it).

**Wallpapers** (`wallpaper =`): from `/usr/share/retrobox/greeter/wallpapers`,
`/usr/local/share/retrobox/greeter/wallpapers` and `~/.local/share/retrobox/wallpapers` (the greeter's
`$HOME`, and under LightDM also the home of the user it logs in), jpg, png, webp or bmp; a later folder wins
on the same name. A file name shows that one; `carousel` all of them in a shuffled order,
`wallpaper_interval` seconds each with a 0.8 s fade between them; `carousel-kenburns` the same, each one
slowly moving and zooming at random. Pictures are decoded in a thread and scaled down once to what the
screen needs. Without the key, or with a file that is not there, the plain `background`. Ken Burns redraws the
whole screen every frame (some 7 ms a frame at 1080p on a slow x86 core); the rest only redraws what changed
(the login's hint, a swipe), or nothing between two seconds.

**Display and resolution** (`display =`, `resolution =`): only on LightDM's own X server, which is the
greeter's alone. `auto` (or no key) takes the only output, or the leftmost one, at its highest resolution;
the other outputs are turned off. LightDM may hand that X server on to the session, which then starts with it.
A session's lock screen (`--session`) and Wayland use the outputs as they are.

## The login and the lock screen

They follow the same rules (`greeter_ui::driver`, shared by the X11 window and the Wayland surfaces): the
run of presses or the swipe, the screen off, the fade, the grabbed pads, X's screen saver. Only what is drawn
differs: the login screen says how to go on ("Press the same button three times", from `unlock_presses`;
`hint` replaces it), the lock screen shows a padlock and "Locked" and does not say.

LightDM's lock screen (the greeter with the `lock-screen` hint) and the in-session one look and work the same. Both
hold the lock file below while they are up; LightDM's takes it once its first frame is on screen.

`retrobox-greeter --session`, started by the power manager. It holds `$XDG_RUNTIME_DIR/retrobox/lockscreen.lock`
(an exclusive `flock`, with its pid in it) while it is up: one at a time, and anyone can ask whether the
session is locked with `flock -n -s FILE true`, which fails while it is. It prints `ready` once it is on screen
and exits with 0 when unlocked or stopped (SIGTERM). Under Wayland it is a layer-shell surface on the overlay
layer of every output, with the keyboard to itself; a layer surface rather than ext-session-lock, because with
no password a lock screen that crashes must take the lock with it.

What both do:

- **Unlock:** the same button, three times in a row (a gamepad's or the keyboard's: Switch-style), each
  within `unlock_window` seconds of the last; another button, or too long a pause, starts the count again;
  a key held down is one press. Dots show the count once the first press is in.
- **Or a swipe** of a finger or the mouse: a circle with a padlock appears where it went down and a ring fills
  as it goes; past `swipe_distance` percent of the screen's longer side the padlock opens, and letting go there
  unlocks. Coming back under it closes the padlock again, and letting go then does nothing.
  `--png [--locked] --swipe X0,Y0,X1,Y1` draws it.
- **Fade:** it fades to black (`fade_ms`) before handing the screen back.
- **Power button:** the console's own keys (KEY_POWER, KEY_SLEEP, which the Switch's button sends, KEY_WAKEUP and
  KEY_SUSPEND) are not presses and do not wake the screen: a tap on it suspends the console (nx-debian's
  power-button, or logind), and counting the tap, the press that wakes it and the next tap would unlock.
- **Screen off:** `lock_screen_off` seconds (60 by default) after the last input it turns the screen off (and suspends the system, unless `suspend_on_screen_off = no`) (the backlight, else
  X's DPMS or `wlopm`). The first input after that only turns it on. A resume turns it on too. It never leaves
  it dark: it lights it when it exits, when it is stopped and when it starts.
- **X's own screen saver:** a gamepad is no input to X, so X's screen saver and DPMS timers (blanking after
  10 minutes, by default) would black the screen out under a player and never end with the pad. On LightDM's X
  server, which is the greeter's alone, it turns them off (it has `lock_screen_off`); on any X server, each use
  of a pad counts as input to X. retrobox-power-manager does the same for the session's X server: while the pads
  are in use, X's idle time starts again.
- **Pads are grabbed while it is up** (EVIOCGRAB): what is pressed on the lock screen does not reach
  EmulationStation, the game or retrobox-inputd, which read the pads themselves. A pad that someone else
  holds (the power manager does, while a suspend is under way) is tried again every 200 ms.

## Packages and releases

`packaging/deb/build-deb.sh --version X` builds `dist/retrobox-greeter_X_<arch>.deb` from
`target/release/retrobox-greeter` (run `cargo build --release --locked` first), and
`packaging/build-tarball.sh --version X` the component tarball `dist/retrobox-greeter-X-<arch>.tar.gz`.

It is a Retrobox **component** ([`component.ini`](component.ini), format in retrobox-core's
`components/README.md`): it provides the `lock-screen` and `power-manager` capabilities and the
session step above. The package installs the manifest and the step in
`/usr/share/retrobox/components/greeter/` and adds this repository to `retrobox-update`'s lists
(`/usr/share/retrobox/releases.d/60-retrobox-greeter.list`). The tarball is that folder with the two
programs in `bin/`, for a checkout of retrobox-core (`bin/retrobox --install-component
retrobox-greeter-X-<arch>.tar.gz`): the lock screen and the power manager then run from there. The
LightDM greeter, its PAM file and logind's drop-in need root and a fixed place, so they only come
with the package.

The `build` workflow builds `amd64` and `arm64` natively in a Debian 12 container, installs each
package in Debian 12, Debian 13 and Ubuntu 24.04 containers and renders a frame there, then publishes:

- **Push to `main`:** the continuous pre-release, always the tag `continuous` (deleted and made again
  on each push, so there is one and `/releases/latest` never offers it), with version
  `<last release>.<UTC timestamp>` (`0.0.0` if there is no release yet). It is above the last release
  and below the next one, so it installs over the release and over the previous build;
  `retrobox-update --allow-prereleases` takes it.
- **Run by hand with a version** (Actions → build → Run workflow, e.g. `v0.2.2`; optionally marked as
  pre-release): a release of that tag with version `0.2.2`, which is made on the commit the run was
  started from.
- **Pull requests, and a run by hand with no version:** build and smoke test only.

Every release carries a `SHA256SUMS` over its files. The publishing scripts are in `.github/scripts`,
the same ones as in retrobox-core and retrobox-overlay (keep the copies equal).

```
sudo apt install ./retrobox-greeter_<version>_arm64.deb    # or _amd64.deb
```

## Requirements

Nunito, which retrobox-core installs in `/usr/share/retrobox/fonts`; without it, Noto Sans (`fonts-noto-core`, a dependency of the .deb; on other systems DejaVu or Liberation work too, or `font =` in `greeter.ini`), and an X server or a Wayland
compositor with layer-shell (labwc). `wlopm`, optional, turns the screen off under Wayland when no backlight
can be written.

## License

GPL-3.0-only. The network icons are Remix Icon's (Apache-2.0) and Lucide's (ISC), the battery's EmulationStation's (MIT): `assets/icons/NOTICE`.
