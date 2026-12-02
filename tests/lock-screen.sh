#!/usr/bin/env bash
# The lock screen in a real X window (Xvfb), driven with xdotool: the run of presses, the swipe,
# the screen going off and being woken, the fade. No LightDM, no root, no real backlight (a
# directory of fake bl_power files).
#   GREETER=path/to/retrobox-greeter bash tests/lock-screen.sh      (needs xvfb and xdotool)
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
GREETER="${GREETER:-${ROOT}/target/debug/retrobox-greeter}"
for t in Xvfb xdotool "${GREETER}"; do
    command -v "${t}" > /dev/null 2>&1 || [ -x "${t}" ] || { echo "SKIP: ${t} not found"; exit 0; }
done

tmp="$(mktemp -d)"
DISP=":$((90 + RANDOM % 9))"
passed=0
failed=0
Xvfb "${DISP}" -screen 0 1280x720x24 > /dev/null 2>&1 &
XVFB=$!
# kill only real pids: `kill 0` would signal the whole process group, this script included
killp() { local p; for p in "$@"; do [ -n "${p}" ] && [ "${p}" != 0 ] && kill "${p}" 2> /dev/null; done; return 0; }
cleanup() { killp "${GP:-}" "${XVFB}"; rm -rf "${tmp}"; }
trap cleanup EXIT
export DISPLAY="${DISP}"
for _ in $(seq 1 50); do xdotool getdisplaygeometry > /dev/null 2>&1 && break; sleep 0.1; done

mkdir -p "${tmp}/bl/panel" "${tmp}/run"
export XDG_RUNTIME_DIR="${tmp}/run"
lockfile="${tmp}/run/retrobox/lockscreen.lock"
# held: the lock screen's lock file is held (nx-debian's sleep hook asks the same way)
held() { [ -e "${lockfile}" ] && ! flock -n -s "${lockfile}" true; }
power() { tr -d '\n' < "${tmp}/bl/panel/bl_power"; }

cat > "${tmp}/greeter.ini" << EOS
unlock_presses = 3
unlock_window = 1.5
fade_ms = 200
lock_screen_off = 3
swipe_distance = 25
show_battery = no
show_network = no
EOS

# start [--locked] ...: a greeter in the background, up and listening
start() {
    cp "${tmp}/greeter.ini" "${tmp}/run.ini"
    [ -n "${EXTRA:-}" ] && printf '%s\n' "${EXTRA}" >> "${tmp}/run.ini"
    echo 0 > "${tmp}/bl/panel/bl_power"
    [ "${PRESET_DARK:-}" = 1 ] && echo 4 > "${tmp}/bl/panel/bl_power"
    RETROBOX_BACKLIGHT_DIR="${tmp}/bl" "${GREETER}" --demo --fullscreen --config "${tmp}/run.ini" "$@" \
        > "${tmp}/out" 2> "${tmp}/err" &
    GP=$!
    for _ in $(seq 1 60); do xdotool search --name retrobox-greeter > /dev/null 2>&1 && break; sleep 0.1; done
    sleep 0.4
    xdotool mousemove 640 360
    sleep 0.2
}
alive() { kill -0 "${GP}" 2> /dev/null; }
# exited <seconds>: it ended on its own within that time
exited() {
    for _ in $(seq 1 $(($1 * 10))); do alive || return 0; sleep 0.1; done
    return 1
}
stop() { kill "${GP}" 2> /dev/null; wait "${GP}" 2> /dev/null; }
key() { xdotool key --clearmodifiers "$@"; }
ok() { passed=$((passed + 1)); echo "ok   $1"; }
bad() { failed=$((failed + 1)); echo "FAIL $1"; [ -s "${tmp}/err" ] && sed 's/^/     | /' "${tmp}/err" | head -5; }
check() { # check "name" command...
    local name="$1"; shift
    if "$@"; then ok "${name}"; else bad "${name}"; fi
}
not() { ! "$@"; }

# --- the run of presses
start --locked
check "LightDM's lock screen holds the lock file once it is on screen" held
key Return; sleep 0.2; key Return; sleep 0.2; key Return
check "three presses of the same key unlock (and say so)" exited 3
check "...printing unlock" grep -q '^unlock$' "${tmp}/out"
wait "${GP}" 2> /dev/null; check "...and exit with 0" test $? -eq 0
check "...letting the lock file go" not held

start
check "the login screen does not take it" not held
stop

# --- X's own screen saver: a gamepad is no input to X, so on the greeter's own server it is off
xs_timeout() { xset q | awk '/timeout:/ {print $2; exit}'; }
if command -v xset > /dev/null 2>&1; then
    xset s 600
    start --locked
    check "a greeter on someone else's X server leaves its screen saver alone" test "$(xs_timeout)" = 600
    stop
    RETROBOX_GREETER_OWN_SERVER=1 start --locked
    check "on its own (LightDM's) X server it turns X's screen saver off" test "$(xs_timeout)" = 0
    stop
    xset s 600
fi

EXTRA="lock_screen_off = 0" start --locked
key Return; sleep 0.2; key Return; sleep 0.6
check "two presses are not enough" alive
sleep 1.6
key Return; sleep 0.2; key Return
check "...and a pause longer than the window starts again" alive
sleep 0.2; key Return
check "...from where it stands, three more do" exited 3

start --locked
key Return; sleep 0.2; key space; sleep 0.2; key Return; sleep 0.2; key space; sleep 0.2; key Return
sleep 1.0
check "different keys in between do not add up" alive
stop

start --locked
xdotool keydown Return; sleep 1.2; xdotool keyup Return    # held: X repeats it many times
sleep 0.1
check "a key held down is one press, not its repeats" alive
key Return; sleep 0.8
check "...and with one more tap there are only two" alive
key Return
check "...the third tap unlocks" exited 3

# --- the swipe
start --locked
xdotool mousemove 640 500 mousedown 1 mousemove 650 470 mouseup 1
sleep 1.0
check "a short drag does not unlock" alive
xdotool mousemove 640 500 click 1; sleep 0.8
check "a click does not unlock" alive
xdotool mousemove 300 500 mousedown 1 mousemove 400 500 mousemove 700 500
sleep 0.6
check "past a quarter of the screen's width, still held: not yet" alive
xdotool mouseup 1
check "...let go there: unlocks" exited 3
stop

start --locked
xdotool mousemove 300 500 mousedown 1 mousemove 500 500 mousemove 750 500 mousemove 450 500 mouseup 1
sleep 1.0
check "past it and back under it before letting go: still locked" alive
stop

# --- the screen off and back on
start --locked
sleep 4.2
check "the greeter turns the screen off after lock_screen_off seconds" test "$(power)" = 4
key Return
sleep 0.4
check "the first press only wakes the screen" test "$(power)" = 0
check "...and the greeter is still there" alive
sleep 0.2; key Return; sleep 0.2; key Return
sleep 0.8
check "...it did not count as one of the three" alive
key Return
check "...three more do" exited 3
check "the screen is on when it unlocks" test "$(power)" = 0

start --locked
sleep 1.5; key Return; sleep 1.5; key Return; sleep 1.5; key Return; sleep 1.0
check "input keeps the screen on" test "$(power)" = 0
stop

start --locked
sleep 4.2
check "(dark again)" test "$(power)" = 4
kill -TERM "${GP}"
check "SIGTERM while the screen is off ends it" exited 3
check "...and lights the screen" test "$(power)" = 0

PRESET_DARK=1 start --locked
check "a screen an earlier greeter left dark is lit at the start" test "$(power)" = 0
stop

# --- the login screen follows the lock screen's rules (only what is drawn differs)
start
key Return
sleep 0.6
check "login: one Enter is not enough" alive
key Return; sleep 0.2; key Return
check "login: the same key three times logs in" exited 3
check "...printing unlock" grep -q '^unlock$' "${tmp}/out"

start
xdotool mousemove 300 500 mousedown 1 mousemove 500 500 mousemove 750 500 mouseup 1
check "login: so does a swipe let go past the threshold" exited 3
check "...without the lock file (no lock screen is up)" not held

echo
echo "${passed} passed, ${failed} failed"
[ "${failed}" -eq 0 ]
