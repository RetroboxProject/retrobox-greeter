#!/usr/bin/env bash
# Builds dist/retrobox-greeter_<version>_<arch>.deb from target/release/retrobox-greeter and
# target/release/retrobox-power-manager.
#   packaging/deb/build-deb.sh --version 0.1.0 [--arch arm64] [--bin PATH] [--pm-bin PATH] [--out DIR]
# Run `cargo build --release --locked` first, on the architecture you are packaging for.
set -euo pipefail
cd "$(dirname "$0")/../.."

VERSION=""
ARCH="$(dpkg --print-architecture)"
BIN="target/release/retrobox-greeter"
PM_BIN="target/release/retrobox-power-manager"
OUT="dist"
while [ $# -gt 0 ]; do
    case "$1" in
        --version) VERSION="${2:?}"; shift 2 ;;
        --arch)    ARCH="${2:?}";    shift 2 ;;
        --bin)     BIN="${2:?}";     shift 2 ;;
        --pm-bin)  PM_BIN="${2:?}";  shift 2 ;;
        --out)     OUT="${2:?}";     shift 2 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done
[ -n "$VERSION" ] || { echo "--version is required" >&2; exit 2; }
[ -x "$BIN" ] || { echo "$BIN not found: run cargo build --release first" >&2; exit 1; }

[ -x "$PM_BIN" ] || { echo "$PM_BIN not found: run cargo build --release first" >&2; exit 1; }

# Lowest glibc the binaries need, so the package does not claim more (or less) than it uses.
GLIBC_MIN="$(objdump -T "$BIN" "$PM_BIN" | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -1)"
GLIBC_MIN="${GLIBC_MIN:-2.34}"

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
chmod 755 "$STAGE"

install -Dm755 "$BIN"             "$STAGE/usr/bin/retrobox-greeter"
strip --strip-unneeded            "$STAGE/usr/bin/retrobox-greeter"
install -Dm755 "$PM_BIN"          "$STAGE/usr/bin/retrobox-power-manager"
strip --strip-unneeded            "$STAGE/usr/bin/retrobox-power-manager"
install -Dm644 data/xdg-autostart/retrobox-power-manager.desktop "$STAGE/etc/xdg/autostart/retrobox-power-manager.desktop"
# the component: its manifest (for retrobox-core), its session step (for retrobox-system-settings'
# sessions) and its repository (for retrobox-update)
COMPONENT="$STAGE/usr/share/retrobox/components/greeter"
install -d "$COMPONENT"
sed -e "s/@VERSION@/${VERSION}/" -e "s/@ARCH@/${ARCH}/" component.ini > "$COMPONENT/component.ini"
chmod 644 "$COMPONENT/component.ini"
install -Dm755 data/session.d/70-retrobox-power-manager "$COMPONENT/session.d/70-retrobox-power-manager"
install -Dm644 data/releases.d/60-retrobox-greeter.list "$STAGE/usr/share/retrobox/releases.d/60-retrobox-greeter.list"
install -Dm644 data/systemd/retrobox-power-manager-logind.conf "$STAGE/etc/systemd/logind.conf.d/50-retrobox-power-manager.conf"
install -Dm644 data/greeter.ini   "$STAGE/etc/retrobox/greeter.ini"
# drop-ins of greeter.ini (name order, the last one wins), for choosing the account or the session by hand
install -d "$STAGE/etc/retrobox/greeter.ini.d"
install -Dm644 data/pam/retrobox-greeter "$STAGE/etc/pam.d/retrobox-greeter"
install -Dm644 data/xgreeters/retrobox-greeter.desktop "$STAGE/usr/share/xgreeters/retrobox-greeter.desktop"
install -Dm644 data/lightdm.conf.d/50-retrobox-greeter.conf \
    "$STAGE/usr/share/retrobox-greeter/examples/50-retrobox-greeter.conf"
install -Dm644 packaging/deb/copyright "$STAGE/usr/share/doc/retrobox-greeter/copyright"
install -d "$STAGE/usr/share/retrobox/greeter/wallpapers"

mkdir -p "$STAGE/DEBIAN"
# retrobox-lock's files, which retrobox-power-manager replaced, are taken away on upgrade (unless
# they were changed by hand): dpkg-maintscript-helper needs the first version without them, and
# any version built from here on is one.
for script in preinst postinst postrm; do
    sed "s/@PRIOR@/${VERSION}~/" "packaging/deb/${script}" > "$STAGE/DEBIAN/${script}"
    chmod 755 "$STAGE/DEBIAN/${script}"
done
printf '%s\n' /etc/retrobox/greeter.ini /etc/pam.d/retrobox-greeter /etc/xdg/autostart/retrobox-power-manager.desktop \
    /etc/systemd/logind.conf.d/50-retrobox-power-manager.conf > "$STAGE/DEBIAN/conffiles"
cat > "$STAGE/DEBIAN/control" <<CONTROL
Package: retrobox-greeter
Version: $VERSION
Architecture: $ARCH
Section: x11
Priority: optional
Maintainer: Manu Romero <manu4.2012@gmail.com>
Homepage: https://github.com/RetroboxProject/retrobox-greeter
Installed-Size: $(du -sk "$STAGE" | cut -f1)
Depends: libc6 (>= $GLIBC_MIN), libgcc-s1, fonts-noto-core | fonts-dejavu-core | fonts-liberation, lightdm
Recommends: systemd
Suggests: wlopm
Breaks: retrobox-session-openbox (<< 0.2~), retrobox-session-labwc (<< 0.2~)
Description: Switch-style greeter, lock screen and power manager
 A plain screen with the time, battery and network status, confirmed with a
 gamepad, the keyboard or a swipe, with no password: the same button three
 times, as on the Switch. As a LightDM greeter it logs in, and it is the
 lock screen of the sessions LightDM starts. Installing it does not switch
 LightDM over: Retrobox's session packages (retrobox-session-labwc and
 retrobox-session-openbox) do, with no autologin; by hand, see
 /usr/share/retrobox-greeter/examples. It logs in retrobox-labwc, else
 retrobox-openbox.
 .
 retrobox-power-manager runs in the session (X11 or Wayland, with or without
 LightDM): it turns the screen off after a while without input, and puts the
 lock screen up in the session itself before a suspend (it covers the seconds
 the suspend takes, and the resume shows it) and when idle. Games and video
 players keep it from doing either, through logind or
 org.freedesktop.ScreenSaver. Retrobox's console sessions start it through
 the component's session step
 (/usr/share/retrobox/components/greeter/session.d), and a desktop session
 does through /etc/xdg/autostart.
CONTROL

mkdir -p "$OUT"
FILE="$OUT/retrobox-greeter_${VERSION}_${ARCH}.deb"
dpkg-deb --root-owner-group --build "$STAGE" "$FILE" >/dev/null
echo "$FILE"
