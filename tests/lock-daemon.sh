#!/usr/bin/env bash
# retrobox-lock end to end: its real D-Bus code against a fake logind and LightDM (tests/fake)
# on a private bus, with Xvfb for the X idle time. No root, no real session.
#   RETROBOX_LOCK=path/to/retrobox-lock bash tests/lock-daemon.sh
#   (needs dbus-daemon, python3-dbus, python3-gi, Xvfb and xdotool)
#   (RETROBOX_INPUT_DIR is set to an empty directory: no pads, and /dev/input permissions do not matter)
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LOCK="${RETROBOX_LOCK:-${ROOT}/target/debug/retrobox-lock}"
for t in dbus-daemon python3 Xvfb xdotool; do
    command -v "${t}" > /dev/null 2>&1 || { echo "SKIP: ${t} not found"; exit 0; }
done
python3 -c 'import dbus, gi' 2> /dev/null || { echo "SKIP: python3-dbus / python3-gi not found"; exit 0; }
[ -x "${LOCK}" ] || { echo "SKIP: ${LOCK} not built"; exit 0; }

tmp="$(mktemp -d)"
export FAKE_DIR="${tmp}"
passed=0
failed=0
DISP=":$((70 + RANDOM % 9))"
Xvfb "${DISP}" -screen 0 640x480x24 > /dev/null 2>&1 &
XVFB=$!
# kill only real pids: `kill 0` would signal the whole process group, this script included
killp() { local p; for p in "$@"; do [ -n "${p}" ] && [ "${p}" != 0 ] && kill "${p}" 2> /dev/null; done; return 0; }
cleanup() { killp "${LP:-}" "${FP:-}" "${DBUS_PID:-}" "${XVFB}"; rm -rf "${tmp}"; }
trap cleanup EXIT
export DISPLAY="${DISP}"
# No pads here: an empty input directory, so the idle lock does not depend on whether the user
# running the test may read the real /dev/input (a CI runner may not: then it turns itself off).
mkdir "${tmp}/input"
export RETROBOX_INPUT_DIR="${tmp}/input"

dbus-daemon --session --nofork --print-address=3 3> "${tmp}/addr" 2> /dev/null &
DBUS_PID=$!
for _ in $(seq 1 50); do [ -s "${tmp}/addr" ] && break; sleep 0.1; done
ADDR="$(head -1 "${tmp}/addr")"
[ -n "${ADDR}" ] || { echo "FAIL: the private bus did not start"; exit 1; }
export DBUS_SYSTEM_BUS_ADDRESS="${ADDR}"
export XDG_SESSION_PATH=/org/freedesktop/DisplayManager/Session0
export XDG_SEAT_PATH=/org/freedesktop/DisplayManager/Seat0
for _ in $(seq 1 50); do xdotool getdisplaygeometry > /dev/null 2>&1 && break; sleep 0.1; done

cat > "${tmp}/greeter.ini" << EOS
lock_on_suspend = yes
idle_lock = 3
EOS

log() { cat "${tmp}/log" 2> /dev/null; }
count() { log | grep -c "^$1" || true; }
ctl() { dbus-send --system --dest=org.freedesktop.login1 --type=method_call /org/test/Control "org.test.Control.$1" "${@:2}" > /dev/null; }
ok() { passed=$((passed + 1)); echo "ok   $1"; }
bad() { failed=$((failed + 1)); echo "FAIL $1"; sed 's/^/     log| /' "${tmp}/log" 2> /dev/null | tail -6; sed 's/^/     err| /' "${tmp}/err" 2> /dev/null | tail -4; }
check() { local n="$1"; shift; if "$@"; then ok "$n"; else bad "$n"; fi; }
locked_times() { [ "$(count LOCK)" -eq "$1" ]; }

# fresh fake + daemon for each scenario
begin() {
    killp "${LP:-}" "${FP:-}"; wait "${LP:-}" "${FP:-}" 2> /dev/null
    rm -f "${tmp}/log" "${tmp}/ready" "${tmp}/inhibitors.json" "${tmp}/err"
    [ -n "${1:-}" ] && echo "$1" > "${tmp}/inhibitors.json"
    python3 "${ROOT}/tests/fake/fake-logind.py" 2> "${tmp}/fake.err" &
    FP=$!
    for _ in $(seq 1 50); do [ -e "${tmp}/ready" ] && break; sleep 0.1; done
    xdotool mousemove 10 10      # input right now: X idle starts from zero
    "${LOCK}" --config "${tmp}/greeter.ini" 2> "${tmp}/err" &
    LP=$!
    sleep 0.7
}
me="$(id -u)"

begin
check "starts, takes the sleep inhibitor" test "$(count 'inhibit:sleep:delay')" -eq 1
check "...and says what it watches" grep -q 'idle lock: 3 s' "${tmp}/err"
# without this the "never locks" checks below could pass for the wrong reason
sleep 1.5
check "...and the idle lock is on (the pads can be read)" bash -c '! grep -q "cannot read /dev/input" "$1"' _ "${tmp}/err"

# --- idle
sleep 3.7
check "idle for idle_lock seconds: locks" locked_times 1
check "...and says so" grep -q 'idle for' "${tmp}/err"
sleep 3.0
check "locked once: no more calls while it stays locked" locked_times 1

# coming back: the idle time starts from the unlock, not from before it
ctl SetActive boolean:true
sleep 1.8
check "after the unlock it does not lock at once" locked_times 1
sleep 3.2
check "...but idle_lock seconds after it" locked_times 2

# --- input keeps it awake
begin
for _ in 1 2 3 4 5 6; do xdotool mousemove_relative 3 3; sleep 1; done
check "input every second: never locks" locked_times 0

# --- a game running (an idle inhibitor of this user, held by another process)
begin "[[\"idle:sleep\",\"Retrobox\",\"Playing\",\"block\",${me},999999]]"
sleep 5.5
check "an idle inhibitor of this user (a game): never locks" locked_times 0
echo '[]' > "${tmp}/inhibitors.json"
sleep 1.8
check "the game quits: not at once" locked_times 0
sleep 3.0
check "...but idle_lock seconds after" locked_times 1

begin "[[\"idle:sleep\",\"x\",\"y\",\"block\",$((me + 1)),999999],[\"sleep\",\"x\",\"y\",\"block\",${me},999998],[\"idle\",\"x\",\"y\",\"delay\",${me},999997]]"
sleep 4.8
check "other users', sleep-only and delay inhibitors do not stop it" locked_times 1

# --- logind: loginctl lock-session
begin
ctl LogindLock
sleep 0.8
check "logind's Lock signal locks the session at once" locked_times 1
check "...and says why" grep -q 'logind asked to lock' "${tmp}/err"

# --- suspend
begin
ctl PrepareForSleep boolean:true
sleep 1.2
check "a suspend locks first" locked_times 1
check "...and lets the suspend go once the greeter is up" test "$(count inhibitor-released)" -eq 1
ctl PrepareForSleep boolean:false
sleep 0.5
check "after the resume it takes the inhibitor again" test "$(count 'inhibit:sleep:delay')" -eq 2

# --- not our session on screen
begin
ctl SetActive boolean:false
sleep 5.2
check "a session that is not on screen is not locked again" locked_times 0

echo
echo "${passed} passed, ${failed} failed"
[ "${failed}" -eq 0 ]
