#!/usr/bin/env bash
# retrobox-power-manager end to end: its real D-Bus code against a fake logind (tests/fake) on a
# private system bus, a private session bus for org.freedesktop.ScreenSaver, Xvfb for X's idle
# time, a directory of fake bl_power files, and the real lock screen (retrobox-greeter --session),
# unlocked with xdotool. No root, no real session.
#   PM=path/to/retrobox-power-manager GREETER=path/to/retrobox-greeter bash tests/power-manager.sh
#   (needs dbus-daemon, python3-dbus, python3-gi, Xvfb and xdotool)
#   (RETROBOX_INPUT_DIR is an empty directory: no pads, and /dev/input permissions do not matter)
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PM="${PM:-${ROOT}/target/debug/retrobox-power-manager}"
GREETER="${GREETER:-${ROOT}/target/debug/retrobox-greeter}"
for t in dbus-daemon dbus-send python3 Xvfb xdotool; do
    command -v "${t}" > /dev/null 2>&1 || { echo "SKIP: ${t} not found"; exit 0; }
done
python3 -c 'import dbus, gi' 2> /dev/null || { echo "SKIP: python3-dbus / python3-gi not found"; exit 0; }
for b in "${PM}" "${GREETER}"; do [ -x "${b}" ] || { echo "SKIP: ${b} not built"; exit 0; }; done

tmp="$(mktemp -d)"
export FAKE_DIR="${tmp}"
passed=0
failed=0
DISP=":$((70 + RANDOM % 9))"
Xvfb "${DISP}" -screen 0 1280x720x24 > /dev/null 2>&1 &
XVFB=$!
# kill only real pids: `kill 0` would signal the whole process group, this script included
killp() { local p; for p in "$@"; do [ -n "${p}" ] && [ "${p}" != 0 ] && kill "${p}" 2> /dev/null; done; return 0; }
cleanup() {
    killp "${PP:-}" "${INH:-}" "${FP:-}" "${SYS_PID:-}" "${SES_PID:-}" "${XVFB}"
    pkill -f "${tmp}/greeter" 2> /dev/null
    pkill -f "retrobox-greeter --session --config ${tmp}" 2> /dev/null
    rm -rf "${tmp}"
}
trap cleanup EXIT
export DISPLAY="${DISP}"
unset WAYLAND_DISPLAY
mkdir -p "${tmp}/input" "${tmp}/run" "${tmp}/bl/panel"
export RETROBOX_INPUT_DIR="${tmp}/input" XDG_RUNTIME_DIR="${tmp}/run" RETROBOX_BACKLIGHT_DIR="${tmp}/bl"
echo 0 > "${tmp}/bl/panel/bl_power"
power() { tr -d '\n' < "${tmp}/bl/panel/bl_power"; }

bus() { # bus NAME: a private bus (a session one: the real system bus's own config would take its socket),
    # its address in ${tmp}/NAME.addr, its pid in ${tmp}/NAME.pid
    dbus-daemon --session --nofork --print-address=3 --print-pid=4 3> "${tmp}/$1.addr" 4> "${tmp}/$1.pid" 2> /dev/null &
    for _ in $(seq 1 50); do [ -s "${tmp}/$1.addr" ] && [ -s "${tmp}/$1.pid" ] && break; sleep 0.1; done
}
bus system
bus session
SYS_PID="$(cat "${tmp}/system.pid")"
SES_PID="$(cat "${tmp}/session.pid")"
export DBUS_SYSTEM_BUS_ADDRESS="$(head -1 "${tmp}/system.addr")"
export DBUS_SESSION_BUS_ADDRESS="$(head -1 "${tmp}/session.addr")"
[ -n "${DBUS_SYSTEM_BUS_ADDRESS}" ] && [ -n "${DBUS_SESSION_BUS_ADDRESS}" ] || { echo "FAIL: the private buses did not start"; exit 1; }
for _ in $(seq 1 50); do xdotool getdisplaygeometry > /dev/null 2>&1 && break; sleep 0.1; done

# The lock screen, through a wrapper that says when it is started.
cat > "${tmp}/greeter" << EOS
#!/bin/sh
echo LOCK >> "${tmp}/log"
exec "${GREETER}" "\$@"
EOS
chmod +x "${tmp}/greeter"
export RETROBOX_GREETER="${tmp}/greeter"

# A pactl: one output (its state in ${tmp}/sink-state) and two streams, a game's and the lock
# screen's; every change is logged as "pactl ...".
mkdir -p "${tmp}/bin"
cat > "${tmp}/bin/pactl" << EOS
#!/bin/sh
st="${tmp}/sink-state"
[ -s "\${st}" ] || echo RUNNING > "\${st}"
case "\$*" in
"list short sinks") printf '0\tspeaker\tmodule-alsa-card.c\ts16le 2ch 48000Hz\t%s\n' "\$(cat "\${st}")" ;;
"list sink-inputs") printf 'Sink Input #7\n\tMute: no\n\tProperties:\n\t\tapplication.process.binary = "retroarch"\n\nSink Input #8\n\tMute: no\n\tProperties:\n\t\tapplication.process.binary = "retrobox-greeter"\n' ;;
"suspend-sink speaker 1") echo SUSPENDED > "\${st}"; echo "pactl \$*" >> "${tmp}/log" ;;
"suspend-sink speaker 0") echo IDLE > "\${st}"; echo "pactl \$*" >> "${tmp}/log" ;;
*) echo "pactl \$*" >> "${tmp}/log" ;;
esac
EOS
chmod +x "${tmp}/bin/pactl"
export PATH="${tmp}/bin:${PATH}"
log() { cat "${tmp}/log" 2> /dev/null; }
count() { log | grep -c "^$1" || true; }
ctl() { dbus-send --system --dest=org.freedesktop.login1 --type=method_call /org/test/Control "org.test.Control.$1" "${@:2}" > /dev/null; }
ok() { passed=$((passed + 1)); echo "ok   $1"; }
bad() { failed=$((failed + 1)); echo "FAIL $1"; sed 's/^/     log| /' "${tmp}/log" 2> /dev/null | tail -8; sed 's/^/     err| /' "${tmp}/err" 2> /dev/null | tail -6; }
check() { local n="$1"; shift; if "$@"; then ok "$n"; else bad "$n"; fi; }
locks() { [ "$(count LOCK)" -eq "$1" ]; }
locked() { [ -n "$(pgrep -f "${GREETER} --session")" ]; }
# unlock: three Returns to the lock screen
unlock() { for _ in 1 2 3; do xdotool key Return; sleep 0.25; done; sleep 0.8; }
gone() { for _ in $(seq 1 30); do locked || return 0; sleep 0.1; done; return 1; }

# begin "ini lines" [inhibitors json] [extra env]: fresh fake logind and power manager
begin() {
    killp "${PP:-}" "${FP:-}"; wait "${PP:-}" "${FP:-}" 2> /dev/null
    pkill -f "${GREETER} --session" 2> /dev/null; sleep 0.2
    rm -f "${tmp}/log" "${tmp}/ready" "${tmp}/inhibitors.json" "${tmp}/err"
    printf '%b\n' "$1" > "${tmp}/pm.ini"
    printf 'lock_screen_off = 0\nfade_ms = 0\nshow_battery = no\nshow_network = no\n' >> "${tmp}/pm.ini"
    [ -n "${2:-}" ] && echo "$2" > "${tmp}/inhibitors.json"
    echo 0 > "${tmp}/bl/panel/bl_power"
    python3 "${ROOT}/tests/fake/fake-logind.py" 2> "${tmp}/fake.err" &
    FP=$!
    for _ in $(seq 1 50); do [ -e "${tmp}/ready" ] && break; sleep 0.1; done
    xdotool mousemove 10 10 # input right now: X idle starts from zero
    env ${3:-} "${PM}" --config "${tmp}/pm.ini" 2> "${tmp}/err" &
    PP=$!
    sleep 0.8
}
me="$(id -u)"

# --- suspend
begin "lock_on_suspend = yes\nidle_lock = 0\nscreen_off = 0"
check "starts, takes the sleep inhibitor" test "$(count 'inhibit:sleep:delay')" -eq 1
start_ns="$(date +%s%N)"
ctl PrepareForSleep boolean:true
for _ in $(seq 1 40); do [ "$(count inhibitor-released)" -ge 1 ] && break; sleep 0.05; done
ms=$((($(date +%s%N) - start_ns) / 1000000))
check "a suspend puts the lock screen up" locks 1
check "...and lets the suspend go once it is up (${ms} ms)" test "$(count inhibitor-released)" -eq 1
check "...which is on screen and holds the lock file" locked
check "...and logind is told (LockedHint)" bash -c 'sleep 1.2; grep -q "^locked-hint:True" "$1"' _ "${tmp}/log"
ctl PrepareForSleep boolean:false
sleep 0.5
check "after the resume it takes the inhibitor again" test "$(count 'inhibit:sleep:delay')" -eq 2
ctl PrepareForSleep boolean:true
sleep 0.6
check "a second suspend while locked does not start a second lock screen" locks 1
ctl PrepareForSleep boolean:false
unlock
check "three Returns unlock" gone
check "...and logind is told" bash -c 'sleep 1.2; grep -q "^locked-hint:False" "$1"' _ "${tmp}/log"

# --- logind
begin "lock_on_suspend = yes\nidle_lock = 0\nscreen_off = 0"
ctl LogindLock
sleep 0.8
check "loginctl lock-session locks" locks 1
check "...and says why" grep -q 'logind asked to lock' "${tmp}/err"
ctl LogindUnlock
check "loginctl unlock-session unlocks" gone

# --- idle lock
begin "lock_on_suspend = no\nidle_lock = 3\nscreen_off = 0"
check "lock_on_suspend = no takes no inhibitor" test "$(count 'inhibit:sleep')" -eq 0
sleep 3.6
check "idle for idle_lock seconds: locks" locks 1
unlock
check "...unlocked" gone
sleep 1.5
check "after the unlock it does not lock at once" locks 1
sleep 3.0
check "...but idle_lock seconds after it" locks 2
unlock

begin "lock_on_suspend = no\nidle_lock = 3\nscreen_off = 0"
for _ in 1 2 3 4 5; do xdotool mousemove_relative 3 3; sleep 1; done
check "input every second: never locks" locks 0

begin "lock_on_suspend = no\nidle_lock = 3\nscreen_off = 0" "[[\"idle:sleep\",\"Retrobox\",\"Playing\",\"block\",${me},999999]]"
sleep 4.5
check "an idle inhibitor of this user (a game): never locks" locks 0
echo '[]' > "${tmp}/inhibitors.json"
sleep 1.5
check "the game quits: not at once" locks 0
sleep 2.5
check "...but idle_lock seconds after" locks 1
unlock

begin "lock_on_suspend = no\nidle_lock = 3\nscreen_off = 0"
ctl SetActive boolean:false
sleep 4.2
check "a session that is not on screen is not locked" locks 0

# --- screen off
begin "lock_on_suspend = no\nidle_lock = 0\nscreen_off = 1" "" RETROBOX_SCREEN_OFF_SECONDS=2
sleep 2.8
check "idle for screen_off: the screen goes off" test "$(power)" = 4
check "...IdleHint" grep -q '^idle-hint:True' "${tmp}/log"
check "...and it does not lock" locks 0
xdotool mousemove_relative 5 5
sleep 0.5
check "the first input turns it on" test "$(power)" = 0
check "...IdleHint off" grep -q '^idle-hint:False' "${tmp}/log"

# org.freedesktop.ScreenSaver: an inhibitor held by a client keeps it on, until the client leaves
cat > "${tmp}/inhibit.py" << 'EOS'
import dbus, time
bus = dbus.SessionBus()
ss = dbus.Interface(bus.get_object("org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver"), "org.freedesktop.ScreenSaver")
print(ss.Inhibit("mpv", "Playing a video"), flush=True)
time.sleep(60)
EOS
begin "lock_on_suspend = no\nidle_lock = 0\nscreen_off = 1" "" RETROBOX_SCREEN_OFF_SECONDS=2
python3 "${tmp}/inhibit.py" > "${tmp}/cookie" 2> "${tmp}/inhibit.err" &
INH=$!
sleep 3.5
check "a ScreenSaver.Inhibit keeps the screen on" test "$(power)" = 0
check "...and says who" grep -q 'mpv keeps the screen on' "${tmp}/err"
kill "${INH}"; INH=""
sleep 3.0
check "the client gone, the screen goes off" test "$(power)" = 4
xdotool mousemove_relative 5 5; sleep 0.4

# --- LightDM's greeter as the lock screen (a session LightDM started: XDG_SESSION_PATH)
LDM="XDG_SESSION_PATH=/org/freedesktop/DisplayManager/Session0"
begin "lock_on_suspend = yes\nidle_lock = 0\nscreen_off = 0" "" "${LDM}"
check "in a LightDM session it says it locks with the greeter" grep -q "lock screen: LightDM's greeter" "${tmp}/err"
start_ns="$(date +%s%N)"
ctl PrepareForSleep boolean:true
for _ in $(seq 1 80); do [ "$(count inhibitor-released)" -ge 1 ] && break; sleep 0.05; done
ms=$((($(date +%s%N) - start_ns) / 1000000))
check "a suspend asks LightDM to lock" test "$(count DMLOCK)" -eq 1
check "...and lets the suspend go only once the greeter is up (${ms} ms)" \
    bash -c 'grep -n "" "$1" | grep -E "greeter-up|inhibitor-released" | head -1 | grep -q greeter-up' _ "${tmp}/log"
check "...without the in-session lock screen" locks 0
ctl PrepareForSleep boolean:false
sleep 0.4
ctl PrepareForSleep boolean:true
sleep 0.6
check "a second suspend with the greeter up asks for nothing" test "$(count DMLOCK)" -eq 1
ctl PrepareForSleep boolean:false
ctl SetActive boolean:true # A at the greeter: back to the session

export FAKE_GREETER_MS=9000 # for the fake LightDM: its greeter never comes up in time
begin "lock_on_suspend = yes\nidle_lock = 0\nscreen_off = 0" "" "${LDM}"
unset FAKE_GREETER_MS
start_ns="$(date +%s%N)"
ctl PrepareForSleep boolean:true
for _ in $(seq 1 160); do [ "$(count inhibitor-released)" -ge 1 ] && break; sleep 0.05; done
ms=$((($(date +%s%N) - start_ns) / 1000000))
check "a greeter that never comes up holds the suspend 5 s at most (${ms} ms)" test "${ms}" -ge 4500 -a "${ms}" -lt 6500 -a "$(count inhibitor-released)" -eq 1

begin "lock_on_suspend = no\nidle_lock = 3\nscreen_off = 0" "" "${LDM}"
sleep 3.8
check "the idle lock uses the greeter too" test "$(count DMLOCK)" -eq 1
sleep 3.5
check "...once" test "$(count DMLOCK)" -eq 1
ctl SetActive boolean:true

begin "lock_on_suspend = yes\nlock_with = session\nidle_lock = 0\nscreen_off = 0" "" "${LDM}"
ctl PrepareForSleep boolean:true
sleep 1.2
check "lock_with = session in a LightDM session: the in-session lock screen" bash -c '[ "$(grep -c "^LOCK" "$1")" -eq 1 ] && ! grep -q DMLOCK "$1"' _ "${tmp}/log"
ctl PrepareForSleep boolean:false
unlock

# --- the session's sound while locked
LDM="XDG_SESSION_PATH=/org/freedesktop/DisplayManager/Session0"
begin "lock_on_suspend = yes\nidle_lock = 0\nscreen_off = 0" "" "${LDM}"
ctl PrepareForSleep boolean:true
sleep 1.5
check "LightDM's greeter up: the session's outputs are suspended (the card is free for the greeter)" \
    bash -c 'grep -qx "pactl suspend-sink speaker 1" "$1" && [ -e "$2" ]' _ "${tmp}/log" "${tmp}/run/retrobox/sound-off"
check "...not its streams muted" bash -c '! grep -q "set-sink-input-mute" "$1"' _ "${tmp}/log"
ctl PrepareForSleep boolean:false
echo RUNNING > "${tmp}/sink-state" # nx-debian's hook would wake it at the resume: it must not stay so
sleep 1.5
check "...and again, if something wakes one while locked" test "$(grep -c "^pactl suspend-sink speaker 1" "${tmp}/log")" -ge 2
ctl SetActive boolean:true
sleep 1.5
check "unlocked: woken, and the marker for the sleep hook is gone" \
    bash -c 'grep -qx "pactl suspend-sink speaker 0" "$1" && [ ! -e "$2" ]' _ "${tmp}/log" "${tmp}/run/retrobox/sound-off"

begin "lock_on_suspend = yes\nlock_with = session\nidle_lock = 0\nscreen_off = 0"
ctl PrepareForSleep boolean:true
sleep 1.2
check "the in-session lock screen: every stream muted but the lock screen's own" \
    bash -c 'grep -qx "pactl set-sink-input-mute 7 1" "$1" && ! grep -q "set-sink-input-mute 8" "$1" && ! grep -q "suspend-sink" "$1"' _ "${tmp}/log"
check "...and written down, for a power manager that dies" grep -qx 7 "${tmp}/run/retrobox/muted-streams"
ctl PrepareForSleep boolean:false
unlock
sleep 1.2
check "unlocked: the stream unmuted" bash -c 'grep -qx "pactl set-sink-input-mute 7 0" "$1" && [ ! -e "$2" ]' _ "${tmp}/log" "${tmp}/run/retrobox/muted-streams"
echo 7 > "${tmp}/run/retrobox/muted-streams"
begin "lock_on_suspend = yes\nlock_with = session\nidle_lock = 0\nscreen_off = 0"
check "a power manager that died with a stream muted: the next one unmutes it" grep -qx "pactl set-sink-input-mute 7 0" "${tmp}/log"

begin "lock_on_suspend = yes\nlock_mutes = no\nidle_lock = 0\nscreen_off = 0" "" "${LDM}"
ctl PrepareForSleep boolean:true
sleep 1.5
check "lock_mutes = no: the sound is left alone" bash -c '! grep -q "^pactl" "$1"' _ "${tmp}/log"
ctl PrepareForSleep boolean:false
ctl SetActive boolean:true

# --- --now
begin "lock_on_suspend = no\nidle_lock = 0\nscreen_off = 0"
"${PM}" --now --config "${tmp}/pm.ini" 2>> "${tmp}/err"
check "--now puts the lock screen up and returns" locked
"${PM}" --now --config "${tmp}/pm.ini" 2>> "${tmp}/err"
check "...and a second --now does not add one" locks 1
unlock
check "...unlocked (its output gone with --now is no problem)" gone

echo
echo "${passed} passed, ${failed} failed"
[ "${failed}" -eq 0 ]
