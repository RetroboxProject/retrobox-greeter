# retrobox-greeter

A press-A-to-continue greeter / lock screen for LightDM in the style of the Switch's lock screen
and of [retrobox-overlay](https://github.com/RetroboxProject/retrobox-overlay): a plain background,
the time, the battery and the network, and a "Press A to continue" line. No password.

**Status:** the screen, an X11 window, gamepad input (A / Start, through evdev) and LightDM's greeter
protocol exist, and the `.deb` packages are built by CI. The protocol side is tested against a fake
daemon, not yet against a real LightDM.

## Layout

- `crates/greeter-ui`: drawing (tiny-skia + fontdue), sysfs status, `greeter.ini`. No windowing.
- `crates/retrobox-greeter`: the binary: the X11 window (`x11.rs`), gamepads (`input.rs`) and the LightDM protocol (`lightdm.rs`).

## Trying it (no LightDM, no Switch needed)

```
cargo run -p retrobox-greeter -- --png /tmp/greeter.png --preview     # one frame, fixed battery and Wi-Fi icons
cargo run -p retrobox-greeter -- --png /tmp/l.png --preview --locked --error "Session not found"   # the lock screen, with an error
cargo run -p retrobox-greeter -- --demo                               # a window; Enter/Space = A, Esc = quit
cargo run -p retrobox-greeter -- --demo --fullscreen                  # override-redirect over the whole screen (what the greeter does)
cargo run -p retrobox-greeter -- --demo --size 1280x720 --config data/greeter.ini
```

Under Wayland (labwc) `--demo` runs through XWayland. For `--fullscreen`, use Xephyr so it
covers only the nested server: `Xephyr :2 -screen 1280x720 & DISPLAY=:2 cargo run -p retrobox-greeter -- --demo --fullscreen`.

Gamepad: A is the east button (`BTN_EAST`, Nintendo layout) and Start always confirms; `swap_ab = yes`
in `greeter.ini` uses the south button instead. The greeter reads `/dev/input/event*` itself, so the
user it runs as (`lightdm`) must be in the `input` group; without access it still works from the
keyboard. It prints `input: gamepad found: ...` to stderr, which is the quickest way to check it.

Exit status: 0 = confirmed (prints `unlock`), 10 = closed, 1 = error, 2 = usage.

## LightDM

The protocol is spoken directly (no liblightdm, no glib): two pipe fds in `LIGHTDM_TO_SERVER_FD` /
`LIGHTDM_FROM_SERVER_FD`, big-endian `u32` ids, lengths and string lengths. On A / Start the greeter sends
`authenticate <user>` and `start_session <session>`. Started by LightDM it runs fullscreen; outside it,
`--demo` is unchanged.

- **Who:** `user =` in `greeter.ini`, else the daemon's `select-user` / `autologin-user` hint, else the
  lowest-uid normal account. `session =` picks the session, empty = LightDM's `user-session`.
- **No password:** the package installs `/etc/pam.d/retrobox-greeter` (`pam_permit`, but only for uid >= 1000
  with a real shell, since the greeter runs as `lightdm` and names the account itself). If PAM still asks for
  a password the greeter cancels and exits with `PAM asked for a password`.
- **Switching on:** installing does not change LightDM. Copy
  `/usr/share/retrobox-greeter/examples/50-retrobox-greeter.conf` to `/etc/lightdm/lightdm.conf.d/`
  (`greeter-session=retrobox-greeter`, `pam-service=retrobox-greeter`), and delete it to go back. Try it first with
  `lightdm --test-mode --debug`.
- The greeter is not resettable, so on a lock LightDM starts a fresh one.

## Locking before a suspend (`retrobox-lock`)

`retrobox-lock` holds a logind *delay* inhibitor on sleep. When the system is about to suspend it asks
LightDM to lock the session, waits for the greeter to be on screen and lets the suspend go on; after the
resume the greeter is what you see, and A takes you back to the session that was open.

- **It must run inside the LightDM session.** LightDM puts `XDG_SESSION_PATH` and `XDG_SEAT_PATH` in the
  environment of the sessions it starts, and `retrobox-lock` needs them. From ssh or a tty it says so and
  exits. `retrobox-openbox-session` starts it through `/etc/retrobox/session.d/70-retrobox-lock`, and only
  when LightDM is set to use this greeter (`greeter-session=retrobox-greeter`): locking into any other
  greeter would leave the console asking for a password. (The session does not read `/etc/xdg/autostart`;
  desktop sessions such as XFCE do, with `/etc/xdg/autostart/retrobox-lock.desktop`.)
- **logind must wait long enough.** A delay inhibitor only holds the suspend for `InhibitDelayMaxSec`
  (5 s by default; some images set much less, nx-debian's 250 ms among them), and the greeter needs
  seconds to come up. The package installs `/etc/systemd/logind.conf.d/50-retrobox-lock.conf` (6 s; the
  last drop-in wins, so it overrides an earlier one) and it applies after a reboot. Check with
  `busctl get-property org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager InhibitDelayMaxUSec`
  (`uint64 6000000`).
- **Trying it from ssh:** take the variables from the session's own environment, e.g.
  `eval "$(tr '\0' '\n' < /proc/$(pgrep -u "$USER" -x openbox)/environ | grep '^XDG_\(SESSION\|SEAT\)_PATH=' | sed 's/^/export /')"`,
  then `retrobox-lock --now` locks at once, and `systemctl suspend` goes through the whole sequence.
- **Idle lock:** after `idle_lock` seconds (default 300, `0` = off) without input it locks. Input is the X
  server's idle time (keyboard, mouse, touch) and the gamepads, which X knows nothing about. It only counts
  while nothing holds a blocking `idle` inhibitor of the user: retrobox-core holds one for as long as a game
  runs and nothing in the menus, so this is EmulationStation only (a video in Kodi holds one as well).
  After an unlock, or after a game quits, the count starts from zero. If `/dev/input` cannot be read
  (the user is not in `input`) the idle lock turns itself off, because pads would never count.
  `retrobox-lock --status` prints what it sees every second (and locks nothing), to check it on the console.
- **logind's `lock-session`** (`loginctl lock-session`) locks too.
- `lock_on_suspend = no` turns the lock before a suspend off.

## The lock screen

Reached by `retrobox-lock` (below); it is the same greeter, started by LightDM with the `lock-screen`
hint. It shows the time and the status, and **does not say how to unlock**:

- **Unlock:** the same button, three times in a row (a gamepad's or the keyboard's: Switch-style), each
  within `unlock_window` seconds of the last; another button, or too long a pause, starts the count again;
  a key held down is one press. Or one swipe of a finger or the mouse: a circle with a padlock appears where it went down and a ring fills
  as it goes; past `swipe_distance` percent of the screen's longer side the padlock opens, and letting go there
  unlocks. Coming back under it closes the padlock again, and letting go then does nothing. `--png --locked --swipe X0,Y0,X1,Y1`
  draws it. Dots show the
  count once the first press is in. `unlock_presses`, `unlock_window`, `swipe_distance` in `greeter.ini`.
- **Fade:** it fades to black (`fade_ms`) before handing over to the session.
- **Screen off:** `lock_screen_off` seconds after the last input the greeter turns the screen off, by the
  backlight's `bl_power` (the package puts `lightdm` in `video`; X's DPMS is the fallback, which the Switch's
  X driver ignores). The first input after that only turns it on. A resume turns it on too.
  The greeter never leaves it dark: it lights it when it exits, when it is stopped (SIGTERM) and when it starts.
- **Pads are grabbed while it is up** (EVIOCGRAB, the package puts `lightdm` in `input`): what is pressed on
  the lock screen does not reach EmulationStation, the game or retrobox-inputd, which read the pads
  themselves and do not care which VT is on screen. Keyboard, mouse and touch need no grab: Xorg lets go of
  them when the VT changes.
- The **login** screen (no `lock-screen` hint) is unchanged: "Press A to continue", one press.

## Packages and releases

`packaging/deb/build-deb.sh --version X` builds `dist/retrobox-greeter_X_<arch>.deb` from
`target/release/retrobox-greeter` (run `cargo build --release --locked` first).

The `build` workflow builds `amd64` and `arm64` natively in a Debian 12 container, installs each
package in Debian 12, Debian 13 and Ubuntu 24.04 containers and renders a frame there, then publishes:

- **Push to `main`:** a pre-release `prerelease-<UTC timestamp>` with version `<last v* tag>+git<timestamp>`
  (`0.0.0` if there is no tag yet). Only the newest 10 are kept (`KEEP_PRERELEASES`).
- **Tag `vX.Y.Z`:** a release with version `X.Y.Z`.
- **Pull requests:** build and smoke test only.

```
sudo apt install ./retrobox-greeter_<version>_arm64.deb    # or _amd64.deb
```

## Requirements

A font (`fonts-dejavu-core`, Noto or Liberation, or `font =` in `greeter.ini`) and an X server.

## License

GPL-3.0-only.
