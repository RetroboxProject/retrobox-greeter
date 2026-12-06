#!/usr/bin/env bash
# Builds dist/retrobox-greeter-<version>-<arch>.tar.gz, the component tarball that retrobox-core
# installs in its components/ folder (bin/retrobox --install-component), from
# target/release/retrobox-greeter and target/release/retrobox-power-manager:
# greeter/ with component.ini, bin/ (the lock screen and the power manager), session.d/ (the step
# that starts the power manager in Retrobox's console sessions) and share/greeter.ini (an example).
# The LightDM greeter, its PAM file and logind's drop-in need root and a fixed place: they only
# come with the package.
#   packaging/build-tarball.sh --version 0.1.0 [--arch arm64] [--bin PATH] [--pm-bin PATH] [--out DIR]
# Run `cargo build --release --locked` first, on the architecture you are packaging for.
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=""
case "$(uname -m)" in
    x86_64 | amd64) ARCH=amd64 ;;
    aarch64 | arm64) ARCH=arm64 ;;
    *) ARCH="$(uname -m)" ;;
esac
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
for bin in "$BIN" "$PM_BIN"; do
    [ -x "$bin" ] || { echo "$bin not found: run cargo build --release first" >&2; exit 1; }
done

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
ROOT="$STAGE/greeter"

install -Dm755 "$BIN"    "$ROOT/bin/retrobox-greeter"
install -Dm755 "$PM_BIN" "$ROOT/bin/retrobox-power-manager"
strip --strip-unneeded "$ROOT/bin/retrobox-greeter" "$ROOT/bin/retrobox-power-manager"
install -Dm755 data/session.d/70-retrobox-power-manager "$ROOT/session.d/70-retrobox-power-manager"
install -Dm644 data/greeter.ini "$ROOT/share/greeter.ini"
install -Dm644 README.md "$ROOT/README.md"
install -Dm644 LICENSE "$ROOT/LICENSE"
install -Dm644 -t "$ROOT/share/icons-licenses" assets/icons/NOTICE assets/icons/LICENSE-remixicon assets/icons/LICENSE-lucide
sed -e "s/@VERSION@/${VERSION}/" -e "s/@ARCH@/${ARCH}/" component.ini > "$ROOT/component.ini"
chmod 644 "$ROOT/component.ini"
printf '%s\n' "$VERSION" > "$ROOT/VERSION"

mkdir -p "$OUT"
FILE="$OUT/retrobox-greeter-${VERSION}-${ARCH}.tar.gz"
tar -C "$STAGE" --owner=0 --group=0 --numeric-owner --sort=name -czf "$FILE" greeter
echo "$FILE"
