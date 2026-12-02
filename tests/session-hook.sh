#!/usr/bin/env bash
# The session hook that starts retrobox-power-manager, with a stub. No root, no session.
#   started once, with its output in power-manager.log
#   started again while it runs -> no second one
#   not installed               -> nothing, no error
#   in a component's tarball    -> the one next to it (../bin), not on the PATH
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
HOOK="${HOOK_UNDER_TEST:-${ROOT}/data/session.d/70-retrobox-power-manager}"

tmp="$(mktemp -d)"
trap 'kill $(jobs -p) 2> /dev/null || true; pkill -f "${tmp}/bin/retrobox-power-manager" 2> /dev/null || true; rm -rf "${tmp}"' EXIT
mkdir -p "${tmp}/bin" "${tmp}/run" "${tmp}/state" "${tmp}/home"
fail() { echo "FAIL $1" >&2; exit 1; }
started() { if [ -s "${tmp}/started" ]; then wc -l < "${tmp}/started"; else echo 0; fi; }

cat > "${tmp}/bin/retrobox-power-manager" << EOS
#!/bin/sh
echo started >> "${tmp}/started"
echo "retrobox-power-manager: waiting"
sleep 5
EOS
chmod +x "${tmp}/bin/retrobox-power-manager"

run_hook() {
    env -i PATH="${tmp}/bin:/usr/bin:/bin" HOME="${tmp}/home" XDG_RUNTIME_DIR="${tmp}/run" \
        XDG_STATE_HOME="${tmp}/state" "$@" sh "${HOOK}"
}

# 1. once, and its output goes to the log
run_hook
for _ in $(seq 1 30); do [ "$(started)" -ge 1 ] && break; sleep 0.1; done
[ "$(started)" = 1 ] || fail "expected one retrobox-power-manager, got $(started)"
sleep 0.3
grep -q 'waiting' "${tmp}/state/retrobox/logs/power-manager.log" || fail "output not in power-manager.log"

# 2. again while it runs: no second one (needs flock; skipped without it)
if command -v flock > /dev/null 2>&1; then
    run_hook
    sleep 1
    [ "$(started)" = 1 ] || fail "a second retrobox-power-manager was started ($(started))"
fi

# 3. not installed: nothing, no error
rm "${tmp}/bin/retrobox-power-manager"
run_hook || fail "failed without retrobox-power-manager"
# 4. the component's tarball: the one in ../bin, which is not on the PATH
mkdir -p "${tmp}/greeter/session.d" "${tmp}/greeter/bin"
cp "${HOOK}" "${tmp}/greeter/session.d/70-retrobox-power-manager"
cat > "${tmp}/greeter/bin/retrobox-power-manager" << EOS
#!/bin/sh
echo tarball >> "${tmp}/started"
EOS
chmod +x "${tmp}/greeter/bin/retrobox-power-manager"
HOOK="${tmp}/greeter/session.d/70-retrobox-power-manager"
# (another runtime directory: the first one's lock is still held)
mkdir -p "${tmp}/run2"
env -i PATH="/usr/bin:/bin" HOME="${tmp}/home" XDG_RUNTIME_DIR="${tmp}/run2" \
    XDG_STATE_HOME="${tmp}/state" sh "${HOOK}"
for _ in $(seq 1 30); do grep -q tarball "${tmp}/started" && break; sleep 0.1; done
grep -q tarball "${tmp}/started" || fail "the tarball's retrobox-power-manager was not started"
echo "session hook: ok"
