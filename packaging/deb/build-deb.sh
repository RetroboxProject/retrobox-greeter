#!/usr/bin/env bash
# Builds dist/retrobox-greeter_<version>_<arch>.deb from target/release/retrobox-greeter.
#   packaging/deb/build-deb.sh --version 0.1.0 [--arch arm64] [--bin PATH] [--lock-bin PATH] [--out DIR]
# Run `cargo build --release --locked` first, on the architecture you are packaging for.
set -euo pipefail
cd "$(dirname "$0")/../.."

VERSION=""
ARCH="$(dpkg --print-architecture)"
BIN="target/release/retrobox-greeter"
LOCK_BIN="target/release/retrobox-lock"
OUT="dist"
while [ $# -gt 0 ]; do
    case "$1" in
        --version) VERSION="${2:?}"; shift 2 ;;
        --arch)    ARCH="${2:?}";    shift 2 ;;
        --bin)     BIN="${2:?}";     shift 2 ;;
        --lock-bin) LOCK_BIN="${2:?}"; shift 2 ;;
        --out)     OUT="${2:?}";     shift 2 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done
[ -n "$VERSION" ] || { echo "--version is required" >&2; exit 2; }
[ -x "$BIN" ] || { echo "$BIN not found: run cargo build --release first" >&2; exit 1; }

[ -x "$LOCK_BIN" ] || { echo "$LOCK_BIN not found: run cargo build --release first" >&2; exit 1; }

# Lowest glibc the binaries need, so the package does not claim more (or less) than it uses.
GLIBC_MIN="$(objdump -T "$BIN" "$LOCK_BIN" | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -1)"
GLIBC_MIN="${GLIBC_MIN:-2.34}"

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
chmod 755 "$STAGE"

install -Dm755 "$BIN"             "$STAGE/usr/bin/retrobox-greeter"
strip --strip-unneeded            "$STAGE/usr/bin/retrobox-greeter"
install -Dm755 "$LOCK_BIN"        "$STAGE/usr/bin/retrobox-lock"
strip --strip-unneeded            "$STAGE/usr/bin/retrobox-lock"
install -Dm644 data/xdg-autostart/retrobox-lock.desktop "$STAGE/etc/xdg/autostart/retrobox-lock.desktop"
install -Dm755 data/session.d/70-retrobox-lock "$STAGE/etc/retrobox/session.d/70-retrobox-lock"
install -Dm644 data/systemd/retrobox-lock-logind.conf "$STAGE/etc/systemd/logind.conf.d/50-retrobox-lock.conf"
install -Dm644 data/greeter.ini   "$STAGE/etc/retrobox/greeter.ini"
install -Dm644 data/pam/retrobox-greeter "$STAGE/etc/pam.d/retrobox-greeter"
install -Dm644 data/xgreeters/retrobox-greeter.desktop "$STAGE/usr/share/xgreeters/retrobox-greeter.desktop"
install -Dm644 data/lightdm.conf.d/50-retrobox-greeter.conf \
    "$STAGE/usr/share/retrobox-greeter/examples/50-retrobox-greeter.conf"
install -Dm644 packaging/deb/copyright "$STAGE/usr/share/doc/retrobox-greeter/copyright"

mkdir -p "$STAGE/DEBIAN"
install -m755 packaging/deb/postinst "$STAGE/DEBIAN/postinst"
printf '%s\n' /etc/retrobox/greeter.ini /etc/pam.d/retrobox-greeter /etc/xdg/autostart/retrobox-lock.desktop \
    /etc/retrobox/session.d/70-retrobox-lock /etc/systemd/logind.conf.d/50-retrobox-lock.conf > "$STAGE/DEBIAN/conffiles"
cat > "$STAGE/DEBIAN/control" <<CONTROL
Package: retrobox-greeter
Version: $VERSION
Architecture: $ARCH
Section: x11
Priority: optional
Maintainer: Manu Romero <manu4.2012@gmail.com>
Homepage: https://github.com/RetroboxProject/retrobox-greeter
Installed-Size: $(du -sk "$STAGE" | cut -f1)
Depends: libc6 (>= $GLIBC_MIN), libgcc-s1, fonts-dejavu-core | fonts-noto-core | fonts-liberation
Recommends: lightdm, systemd
Description: Switch-style press-A-to-continue greeter for LightDM
 A plain lock screen with the time, battery and network status and a
 "Press A to continue" line, confirmed with a gamepad (A or Start) or the
 keyboard. It does not ask for a password. Installing it does not switch
 LightDM over: see /usr/share/retrobox-greeter/examples.
 .
 Also installs retrobox-lock, which locks the screen before a suspend: after
 the resume the greeter is shown, and A returns to the session that was already
 open. retrobox-openbox-session starts it (/etc/retrobox/session.d/70-retrobox-lock),
 and a desktop session does through /etc/xdg/autostart.
CONTROL

mkdir -p "$OUT"
FILE="$OUT/retrobox-greeter_${VERSION}_${ARCH}.deb"
dpkg-deb --root-owner-group --build "$STAGE" "$FILE" >/dev/null
echo "$FILE"
