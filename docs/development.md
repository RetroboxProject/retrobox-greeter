# How it works, and building it

## Building it

```bash
cargo build --release
cargo test
packaging/deb/build-deb.sh --version 0.3      # the package, in dist/
```

Each push to `main` publishes a pre-release, and the workflow *build* run by hand with a version, a release.

## Trying it

It needs neither LightDM nor a console:

```bash
cargo run -p retrobox-greeter -- --demo                              # in a window. Esc closes it
cargo run -p retrobox-greeter -- --png /tmp/login.png --preview      # one picture
cargo run -p retrobox-greeter -- --png /tmp/lock.png --preview --locked
cargo run -p retrobox-greeter -- --session                           # lock this session: Enter three times
cargo run -p retrobox-power-manager -- --status                      # what it sees, each second
```

## Its parts

| | |
|---|---|
| `crates/greeter-ui` | The drawing, the settings, the rules to unlock and the controllers. It has no windows |
| `crates/retrobox-greeter` | The window in X11, the one in Wayland, and how to talk to LightDM |
| `crates/retrobox-power-manager` | When to lock and to turn the screen off |
| `data/` | The settings, and what starts the power manager in each session |

[`component.ini`](../component.ini) is how Retrobox finds it
([the format](https://github.com/RetroboxProject/retrobox-core/blob/main/components/README.md)). The network and battery
(`status.rs`, `battery.rs`) are the same files as in
[retrobox-overlay](https://github.com/RetroboxProject/retrobox-overlay): change both.

## Why it is made this way

- **Sleeping.** The power manager asks logind to wait. When the computer is about to sleep it turns the screen and the sound off
  at once, takes the controllers so that nothing reaches the game, and shows the lock screen, which is what is there on waking
  up. logind only waits so long, so the package makes it 6 seconds (`/etc/systemd/logind.conf.d/`); it takes less.
- **The sound** is off while it is locked, and comes back as it was. It writes down what it turned off
  (`$XDG_RUNTIME_DIR/retrobox`), so that nothing is left without sound if it is closed.
- **Controllers.** The desktop does not count them as somebody being there, so the power manager reads them itself. And while it is
  locked they are taken (`EVIOCGRAB`): without it, the buttons would reach the game behind.
- **The power button** does not count as a button: waking the console up would unlock it.
- **What stops it** is any program that asks for it, through logind or `org.freedesktop.ScreenSaver`: Retrobox while there is a
  game, browsers and video players.
- **In Wayland** it is a normal surface over the rest (`wlr-layer-shell`), not `ext-session-lock`: that one leaves the session
  locked for ever if the lock screen fails, and with no password there is nothing to protect.

To know from a script whether it is locked, this fails while it is:

```bash
flock -n -s "$XDG_RUNTIME_DIR/retrobox/lockscreen.lock" true
```
