#!/bin/bash
# Post-install verification of the X32 Simulator HAL driver against the REAL
# installed driver in coreaudiod. No root needed; run by a human after
#   (quit REAPER)  driver/build.sh && sudo driver/install.sh
# as:
#   driver/verify.sh
#
# Checks (each prints PASS/FAIL lines; exit status = number of failed steps):
#   1. installed bundle == driver/build bundle; driver log shows the shm attach
#   2. device: 32x32, names Card In/Out n, rates, latency == configured input delay
#   3. loopback (no daemon): gain +1, strict (no glitches/xruns)
#   4. sample rates 44.1k / 48k, rate change reaches the shm header (daemon sees it)
#   5. Rust gain_client (--rt) attached: gain -1 end to end, strict
#   6. wake latency from inside the coreaudiod sandbox (wake_latency --attach
#      observer while the probe runs IO): wakes delivered, p99 <= 1 ms
#   7. no xruns for VERIFY_SECONDS (default 60) s at IO buffers 64/128/256 with
#      the daemon path active (HAL overloads, timestamp gaps, glitch frames,
#      driver-side from_daemon underruns all 0)
#   8. robustness: daemon stalled (SIGSTOP/SIGCONT) and killed (SIGKILL) during
#      IO -> no clicks; loopback after the crash; a restarted daemon is picked up
#
# The device is only published while a daemon is alive (Driver.cpp), so the
# loopback steps 3, 4 and 8 need the AlwaysVisible driver setting:
#   sudo defaults write /Library/Preferences/Audio/com.x32sim.driver AlwaysVisible -bool true
#   sudo launchctl kickstart -k system/com.apple.audio.coreaudiod
# Without it (the default) they are skipped and the run checks instead that the
# device is hidden without a daemon, appears when one attaches and is withdrawn
# after it exits (steps V1-V3). Run both ways for full coverage.
#
# Environment: VERIFY_SECONDS (xrun run length, default 60),
#              VERIFY_BUFFERS (default "64 128 256").
# The terminal app needs Microphone permission (x32_hal_probe captures input).
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/.." && pwd)"
build="$here/build"
probe="$build/x32_hal_probe"
installed="/Library/Audio/Plug-Ins/HAL/X32Simulator.driver"
shm="/x32sim.audio.v1"
seconds="${VERIFY_SECONDS:-60}"
buffers="${VERIFY_BUFFERS:-64 128 256}"
logdir="$(mktemp -d "${TMPDIR:-/tmp}/x32sim-verify.XXXXXX")"
gc="$root/target/release/examples/gain_client"
wl="$root/target/release/examples/wake_latency"
gc_pid=""
failed=()

step() { printf '\n== %s\n' "$*"; }
result() { # status, name
    if [ "$1" -eq 0 ]; then echo "-- ok: $2"; else echo "-- FAILED: $2"; failed+=("$2"); fi
}
cleanup() {
    if [ -n "$gc_pid" ]; then kill -CONT "$gc_pid" 2>/dev/null; kill "$gc_pid" 2>/dev/null; wait "$gc_pid" 2>/dev/null; fi
}
trap cleanup EXIT

# Daemon heartbeat age in ms from `gain_client --status`, or "never".
daemon_age() {
    "$gc" --status --name "$shm" 2>/dev/null |
        awk '/^daemon /{ if ($0 ~ /never/) print "never"; else { sub(/.*heartbeat /,""); print $1 } }'
}
daemon_alive() { # heartbeat younger than 100 ms
    local a; a="$(daemon_age)"
    [ -n "$a" ] && [ "$a" != "never" ] && awk -v a="$a" 'BEGIN{ exit !(a < 100) }'
}
start_daemon() {
    # --rt: time-constraint thread, as the real daemon will run (T022). A
    # normal-priority client needs a much larger InputDelayFrames (driver.md 9.2).
    "$gc" --name "$shm" --rt >>"$logdir/gain_client.log" 2>&1 &
    gc_pid=$!
    for _ in $(seq 1 50); do daemon_alive && return 0; sleep 0.1; done
    return 1
}

# ---- 0. prerequisites ----
step "0. prerequisites"
if pgrep -xq REAPER; then
    echo "REAPER is running: quit it first (it holds the device and may force its buffer size)"
    exit 1
fi
if [ ! -x "$probe" ]; then echo "not built: run driver/build.sh first"; exit 1; fi
if [ ! -d "$installed" ]; then echo "driver not installed: sudo driver/install.sh"; exit 1; fi
(cd "$root" && cargo build --release -p x32-shm --examples) || { echo "cargo build failed"; exit 1; }
if daemon_alive; then
    echo "a daemon is already attached to $shm (x32-sim / gain_client / x32_shm_client): stop it first"
    exit 1
fi
default_delay="$(awk '/#define X32_SHM_DEFAULT_INPUT_DELAY_FRAMES/{ sub(/u$/,"",$3); print $3 }' "$here/include/x32_shm.h")"
delay="$(defaults read /Library/Preferences/Audio/com.x32sim.driver InputDelayFrames 2>/dev/null || echo "$default_delay")"
echo "expected input delay: $delay frames (default $default_delay)"
always="$(defaults read /Library/Preferences/Audio/com.x32sim.driver AlwaysVisible 2>/dev/null || echo 0)"
case "$always" in 1|true|YES) always=1 ;; *) always=0 ;; esac
if [ "$always" = 1 ]; then
    echo "AlwaysVisible is set: running the loopback steps, skipping the visibility steps"
else
    echo "AlwaysVisible is not set (default): running the visibility steps, skipping loopback steps 3, 4, 8"
fi
device_present() { "$probe" --info >/dev/null 2>&1; }
wait_device() { # present|absent, tries (0.25 s each)
    for _ in $(seq 1 "$2"); do
        if device_present; then [ "$1" = present ] && return 0; else [ "$1" = absent ] && return 0; fi
        sleep 0.25
    done
    return 1
}
echo "logs: $logdir"

# ---- 1. installed build ----
step "1. installed bundle and driver log"
cmp -s "$build/X32Simulator.driver/Contents/MacOS/X32Simulator" "$installed/Contents/MacOS/X32Simulator"
result $? "installed driver binary == driver/build (else reinstall)"
log show --last 30m --style compact --predicate 'subsystem == "com.x32sim.driver"' 2>/dev/null |
    grep 'X32 Simulator' | tail -8 | tee "$logdir/driver_log_start.txt"
grep -q "shm $shm attached" "$logdir/driver_log_start.txt" ||
    echo "(note: no 'shm attached' line in the last 30 min of the driver log; check: log show --last 1h --predicate 'subsystem == \"com.x32sim.driver\"')"

# ---- V1/V2. visibility ----
if [ "$always" = 0 ]; then
    step "V1. no daemon: device hidden"
    wait_device absent 24
    result $? "'X32 Simulator' is not in the device list"
    step "V2. daemon attached: device published"
    start_daemon
    result $? "gain_client attached (heartbeat fresh)"
    wait_device present 12
    result $? "'X32 Simulator' appears within 3 s"
fi

# ---- 2. device properties ----
step "2. device properties"
"$probe" --info --expect-latency "$delay"
result $? "32x32, names, latency (input $delay, output 0)"
"$gc" --status --name "$shm" | tee "$logdir/status_start.txt"
grep -q "^segment        v2, 32 ch, ring 8192 frames, input delay $delay frames" "$logdir/status_start.txt"
result $? "shm segment v2 with input delay $delay"

if [ "$always" = 1 ]; then
# ---- 3. loopback ----
step "3. loopback (no daemon)"
"$probe" --seconds 3 --expect-gain 1 --strict --shm "$shm"
result $? "loopback gain +1, strict"

# ---- 4. sample rates ----
step "4. sample rates"
for r in 44100 48000; do
    "$probe" --rate "$r" --seconds 2 --expect-gain 1 --strict
    rc=$?
    "$gc" --status --name "$shm" | grep -q "rate $r," || rc=1
    result $rc "rate $r: device + shm header (daemon notification)"
done
fi

# ---- 5. daemon path ----
step "5. gain_client (Rust daemon side) attached: gain -1"
if [ -z "$gc_pid" ]; then
    start_daemon
    result $? "gain_client attached (heartbeat fresh)"
fi
"$probe" --seconds 5 --expect-gain -1 --strict --shm "$shm"
result $? "gain -1 end to end, strict"

# ---- 6. wake latency under the real sandbox ----
step "6. wake latency (driver in coreaudiod -> observer)"
"$probe" --seconds 13 --expect-gain -1 --shm "$shm" >"$logdir/probe_wake.txt" 2>&1 &
probe_pid=$!
sleep 1.5
"$wl" --attach "$shm" --seconds 10 --max-p99-us 1000
rc=$?
wait "$probe_pid" || rc=1
tail -4 "$logdir/probe_wake.txt"
result $rc "os_sync wakes delivered from the driver host, p99 <= 1 ms"

# ---- 7. xruns ----
for b in $buffers; do
    step "7. ${seconds} s at IO buffer $b frames (daemon path)"
    "$probe" --buffer "$b" --seconds "$seconds" --expect-gain -1 --strict --shm "$shm"
    result $? "no xruns/glitches/underruns at buffer $b"
done

if [ "$always" = 0 ]; then
# ---- V3. withdrawn after the daemon exits ----
step "V3. daemon exits: device withdrawn"
cleanup; gc_pid=""
wait_device absent 32
result $? "'X32 Simulator' disappears within 8 s"
else
# ---- 8. robustness ----
step "8. daemon stall + crash during IO: no clicks"
"$probe" --seconds 9 --transition --shm "$shm" >"$logdir/probe_transition.txt" 2>&1 &
probe_pid=$!
sleep 2.5; kill -STOP "$gc_pid"   # stall: crossfade to loopback
sleep 2;   kill -CONT "$gc_pid"   # resume: crossfade back
sleep 2;   kill -KILL "$gc_pid"   # crash: heartbeat goes stale -> loopback
wait "$gc_pid" 2>/dev/null; gc_pid=""
wait "$probe_pid"; rc=$?
cat "$logdir/probe_transition.txt" | grep -E 'xruns|continuity|shm|PASS|FAIL'
result $rc "stall/resume/crash transitions are click-free"
"$probe" --seconds 2 --expect-gain 1 --strict
result $? "loopback after daemon crash"
start_daemon
result $? "restarted gain_client attached"
"$probe" --seconds 3 --expect-gain -1 --strict --shm "$shm"
result $? "restarted daemon picked up (gain -1)"
cleanup; gc_pid=""
fi

# ---- summary ----
step "driver log (StopIO totals, min daemon slack per IO session)"
log show --last 15m --style compact --predicate 'subsystem == "com.x32sim.driver"' 2>/dev/null |
    grep -E 'StopIO|StartIO|re-attached|config' | tail -12
step "summary"
if [ ${#failed[@]} -eq 0 ]; then
    echo "ALL PASSED"
else
    echo "FAILED (${#failed[@]}):"
    printf '  - %s\n' "${failed[@]}"
fi
exit ${#failed[@]}
