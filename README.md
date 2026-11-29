# retrobox-greeter

A press-A-to-continue greeter / lock screen for LightDM in the style of the Switch's lock screen
and of [retrobox-overlay](https://github.com/RetroboxProject/retrobox-overlay): a plain background,
the time, the battery and the network, and a "Press A to continue" line. No password.

**Status:** the screen and an X11 window exist. LightDM's protocol (authenticate without a prompt,
start the session) and the controller input (evdev) are still to do.

## Layout

- `crates/greeter-ui`: drawing (tiny-skia + fontdue), sysfs status, `greeter.ini`. No windowing.
- `crates/retrobox-greeter`: the binary; today the X11 window (`x11.rs`), later LightDM and input.

## Trying it (no LightDM, no Switch needed)

```
cargo run -- --png /tmp/greeter.png --preview     # one frame, fixed battery and Wi-Fi icons
cargo run -- --demo                               # a window; Enter/Space = A, Esc = quit
cargo run -- --demo --fullscreen                  # override-redirect over the whole screen (what the greeter does)
cargo run -- --demo --size 1280x720 --config data/greeter.ini
```

Under Wayland (labwc) `--demo` runs through XWayland. For `--fullscreen`, use Xephyr so it
covers only the nested server: `Xephyr :2 -screen 1280x720 & DISPLAY=:2 cargo run -- --demo --fullscreen`.

Exit status: 0 = confirmed (prints `unlock`), 10 = closed, 1 = error, 2 = usage.

## Requirements

A font (`fonts-dejavu-core`, Noto or Liberation, or `font =` in `greeter.ini`) and an X server.

## License

GPL-3.0-only.
