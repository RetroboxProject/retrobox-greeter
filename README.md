# retrobox-greeter

A press-A-to-continue greeter / lock screen for LightDM in the style of the Switch's lock screen
and of [retrobox-overlay](https://github.com/RetroboxProject/retrobox-overlay): a plain background,
the time, the battery and the network, and a "Press A to continue" line. No password.

**Status:** the screen, an X11 window and gamepad input (A / Start, through evdev) exist, and the
`.deb` packages are built by CI. LightDM's protocol (authenticate without a prompt, start the
session) is still to do, so installing the package does not make LightDM use it yet.

## Layout

- `crates/greeter-ui`: drawing (tiny-skia + fontdue), sysfs status, `greeter.ini`. No windowing.
- `crates/retrobox-greeter`: the binary: the X11 window (`x11.rs`) and gamepads (`input.rs`); LightDM comes next.

## Trying it (no LightDM, no Switch needed)

```
cargo run -- --png /tmp/greeter.png --preview     # one frame, fixed battery and Wi-Fi icons
cargo run -- --demo                               # a window; Enter/Space = A, Esc = quit
cargo run -- --demo --fullscreen                  # override-redirect over the whole screen (what the greeter does)
cargo run -- --demo --size 1280x720 --config data/greeter.ini
```

Under Wayland (labwc) `--demo` runs through XWayland. For `--fullscreen`, use Xephyr so it
covers only the nested server: `Xephyr :2 -screen 1280x720 & DISPLAY=:2 cargo run -- --demo --fullscreen`.

Gamepad: A is the east button (`BTN_EAST`, Nintendo layout) and Start always confirms; `swap_ab = yes`
in `greeter.ini` uses the south button instead. The greeter reads `/dev/input/event*` itself, so the
user it runs as (`lightdm`) must be in the `input` group; without access it still works from the
keyboard. It prints `input: gamepad found: ...` to stderr, which is the quickest way to check it.

Exit status: 0 = confirmed (prints `unlock`), 10 = closed, 1 = error, 2 = usage.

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
