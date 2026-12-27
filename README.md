# retrobox-greeter

The login and the lock screen of a [Retrobox](https://github.com/RetroboxProject/retrobox-core) console: press the same
button three times, as in a Nintendo Switch. There is no password, as a controller has no letters.

![The login, with the time, the network and the battery](docs/screenshots/login.webp)

It is two programs:

- **`retrobox-greeter`** is the screen. It works as a greeter of LightDM and on its own, over a session that is
  already open, in X11 and in Wayland.
- **`retrobox-power-manager`** decides when: it turns the screen off when nobody is there, and locks before the computer
  sleeps. Never during a game or a video.

> [!WARNING]
> It is not a protection. Anybody with the controller gets in.

## Install

[retrobox-console-settings](https://github.com/RetroboxProject/retrobox-console-settings), which turns a computer into a
console, brings it and sets it up. To use it in another computer with Debian or Ubuntu, download its package from the
[last release](https://github.com/RetroboxProject/retrobox-greeter/releases/latest):

```bash
sudo apt install ./retrobox-greeter_*.deb
```

In a desktop, this is enough for the lock screen. For it to be the login too, see
[With LightDM](docs/lightdm.md).

## Using it

- **Unlock** with the same button three times in a row, of the controller or the keyboard, or dragging a finger or the
  mouse until the padlock opens.
- **Lock** now: `retrobox-power-manager --now`, or `loginctl lock-session`.

After a minute, the lock screen turns the screen off and makes the computer sleep. The first button only turns it on.

## Settings

They are in `/etc/retrobox/greeter.ini`, or in files of `/etc/retrobox/greeter.ini.d/`, which are read after it. The file has
[all of them, explained](data/greeter.ini). The most useful:

| | |
|---|---|
| `wallpaper` | A picture, or `carousel` for all of them. They go in `/usr/local/share/retrobox/greeter/wallpapers` or `~/.local/share/retrobox/wallpapers` |
| `background`, `accent` | The colours |
| `screen_off` | Minutes until the screen goes off |
| `idle_lock` | Seconds until it locks |
| `suspend_on_screen_off` | Whether it makes the computer sleep |
| `unlock_presses` | How many times |

## If something fails

- **It does not see the controller.** The user of the session, and `lightdm`, have to be in the `input` group. Without it, the
  screen does not go off by itself either: a game with a controller would look like nobody is there.
- `retrobox-power-manager --status` says each second what it sees. Its log is
  `~/.local/state/retrobox/logs/power-manager.log`.

## Documentation

- [With LightDM](docs/lightdm.md)
- [How it works, and building it](docs/development.md)

## License

GPL-3.0-only, see [LICENSE](LICENSE). The icons are of Remix Icon, Lucide and EmulationStation
([which is which](assets/icons/NOTICE)).
