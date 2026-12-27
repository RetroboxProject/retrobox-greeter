# With LightDM

In a Retrobox console this is already done, by the
[packages of the sessions](https://github.com/RetroboxProject/retrobox-console-settings/blob/main/docs/sessions.md). In
another computer, installing this package does not change the login. To try it, and to use it:

```bash
sudo cp /usr/share/retrobox-greeter/examples/50-retrobox-greeter.conf /etc/lightdm/lightdm.conf.d/
lightdm --test-mode --debug      # in a window (it needs Xephyr)
```

It is used from the next start. To go back, remove that file.

## Who it logs in

The account that LightDM says, else the first normal one of the system, in the session `retrobox-labwc` or, without it,
`retrobox-openbox`. For another one:

```ini
# /etc/retrobox/greeter.ini
[greeter]
user = neon
session = plasma
```

There is no password because the package has its own PAM service, `/etc/pam.d/retrobox-greeter`, that lets in any normal
account, and no other.

## Which lock screen

The power manager can use two. They look and work the same:

- **The one of LightDM** is in another screen of the system, so the session behind it is left alone.
- **The one of the session** is drawn over it. It takes less time to show, and does not need LightDM.

`lock_with` in `greeter.ini` chooses. By default it is the one of LightDM in the sessions that LightDM started.

## The screen

With several, it takes the only one that is connected or the one on the left, at its highest resolution. `display` and
`resolution` change it, but only in the login: a session has its own.
