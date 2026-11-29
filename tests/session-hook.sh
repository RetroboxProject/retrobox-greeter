#!/usr/bin/env bash
# The session hook that starts retrobox-lock, with a stub retrobox-lock. No root, no LightDM.
#   not a LightDM session (no XDG_*_PATH)  -> nothing starts
#   LightDM not set to use retrobox-greeter -> nothing starts (another greeter would ask for a password)
#   a LightDM session using it             -> started once, with its output in lock.log
#   started again while it runs            -> no second one
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
HOOK="${HOOK_UNDER_TEST:-${ROOT}/data/session.d/70-retrobox-lock}"

tmp="$(mktemp -d)"
trap 'kill $(jobs -p) 2> /dev/null || true; pkill -f "${tmp}/bin/retrobox-lock" 2> /dev/null || true; rm -rf "${tmp}"' EXIT
mkdir -p "${tmp}/bin" "${tmp}/run" "${tmp}/state" "${tmp}/home"
fail() { echo "FAIL $1" >&2; exit 1; }
started() { if [ -s "${tmp}/started" ]; then wc -l < "${tmp}/started"; else echo 0; fi; }

cat > "${tmp}/bin/retrobox-lock" << EOS
#!/bin/sh
echo started >> "${tmp}/started"
echo "retrobox-lock: waiting for suspends"
sleep 5
EOS
chmod +x "${tmp}/bin/retrobox-lock"

printf '[Seat:*]\ngreeter-session=retrobox-greeter\npam-service=retrobox-greeter\n' > "${tmp}/on.conf"
printf '[Seat:*]\n#greeter-session=retrobox-greeter\ngreeter-session=lightdm-gtk-greeter\n' > "${tmp}/off.conf"

run_hook() {
    env -i PATH="${tmp}/bin:/usr/bin:/bin" HOME="${tmp}/home" XDG_RUNTIME_DIR="${tmp}/run" \
        XDG_STATE_HOME="${tmp}/state" RETROBOX_LIGHTDM_CONF="${LDM_CONF:-${tmp}/on.conf}" "$@" sh "${HOOK}"
}

# 1. not a LightDM session
run_hook > "${tmp}/out" 2>&1
sleep 0.5
[ "$(started)" = 0 ] || fail "started outside a LightDM session"
grep -q 'not a LightDM session' "${tmp}/out" || fail "no explanation outside a LightDM session"

# 1b. a LightDM session, but LightDM does not use retrobox-greeter (a commented line does not count)
LDM_CONF="${tmp}/off.conf" run_hook XDG_SESSION_PATH=/org/freedesktop/DisplayManager/Session0 > "${tmp}/out" 2>&1
sleep 0.5
[ "$(started)" = 0 ] || fail "started with another greeter in use"
grep -q 'does not use retrobox-greeter' "${tmp}/out" || fail "no explanation with another greeter in use"
LDM_CONF="${tmp}/missing.conf" run_hook XDG_SESSION_PATH=/org/freedesktop/DisplayManager/Session0 > /dev/null 2>&1
sleep 0.3
[ "$(started)" = 0 ] || fail "started with no LightDM configuration at all"

# 2. a LightDM session using it: once, and its output goes to the log
run_hook XDG_SESSION_PATH=/org/freedesktop/DisplayManager/Session0
for _ in $(seq 1 30); do [ "$(started)" -ge 1 ] && break; sleep 0.1; done
[ "$(started)" = 1 ] || fail "expected one retrobox-lock, got $(started)"
grep -q 'waiting for suspends' "${tmp}/state/retrobox/logs/lock.log" || fail "output not in lock.log"

# 3. again while it runs: no second one (needs flock; skipped without it)
if command -v flock > /dev/null 2>&1; then
    run_hook XDG_SEAT_PATH=/org/freedesktop/DisplayManager/Seat0
    sleep 1
    [ "$(started)" = 1 ] || fail "a second retrobox-lock was started ($(started))"
fi

# 4. no retrobox-lock installed: nothing, no error
rm "${tmp}/bin/retrobox-lock"
run_hook XDG_SESSION_PATH=/org/freedesktop/DisplayManager/Session0 || fail "failed without retrobox-lock"
echo "session hook: ok"
