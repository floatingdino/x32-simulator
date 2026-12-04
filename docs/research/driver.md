# X32 Simulator HAL driver (X020)

Forked from wing-simulator `driver/` @ 957b406 and its `docs/research/driver.md` (Wing tasks T006 spike,
T020 shm v2, T021 production build). The mechanism, sandbox analysis, timing contract, fallback and the
measurements behind the defaults are unchanged and are not repeated in full here: read
`/Users/sam/code/wing-simulator/docs/research/driver.md` sections 2, 4, 9.2 and 9.3 for the evidence.
This file records what the X32 fork is, what differs from Wing, and how to build, install and verify it.

Status (2026-11-01): builds, ctest and the Rust cross-checks pass. Not yet installed (needs sudo, human).

## 1. What was built

| Item | X32 Simulator | (Wing Simulator, for comparison) |
|---|---|---|
| Bundle | `driver/build/X32Simulator.driver` (universal arm64 + x86_64, ad-hoc signed) | `WingSimulator.driver` |
| Install path | `/Library/Audio/Plug-Ins/HAL/X32Simulator.driver` | `.../HAL/WingSimulator.driver` |
| Bundle id / os_log subsystem | `com.x32sim.driver` | `com.wingsimulator.driver` |
| Plug-in factory UUID | `61BD454A-4E34-4C41-934D-02AA555E1BB5` | `5C6B9E21-7A0F-4E7B-9A3D-57494E475349` |
| Entry point | `X32SimulatorEntryPoint` | `WingSimulatorEntryPoint` |
| Device name / UID / model UID | `X32 Simulator` / `X32Simulator_Device_UID` / `X32Simulator_Model_UID` | `Wing Simulator` / `WingSimulator_Device_UID` / ... |
| Output (DAW -> sim) | 1 stream x 32 ch, float32, names `Card In 1..32` (X32 "card in") | 48 ch, `USB In n` |
| Input (sim -> DAW) | 1 stream x 32 ch, float32, names `Card Out 1..32` (X32 "card out") | 48 ch, `USB Out n` |
| Rates | 48000 (default), 44100; 96000 rejected | same |
| IPC | POSIX shm `/x32sim.audio.v1` (4 KiB header + 2 x 32 x 8192 x 4 B = ~2 MiB) | `/wingsim.audio.v1`, ~3 MiB |
| shm magic | `0x53323358` (`'X32S'` little-endian), layout version 2 | `0x474E4957` (`'WING'`) |
| Config plist | `/Library/Preferences/Audio/com.x32sim.driver.plist`, key `InputDelayFrames` (0..2048, default 128) | `com.wingsimulator.driver.plist` |
| Test env vars | `X32SIM_CONFIG`, `X32SIM_SHM_NAME` | `WINGSIM_*` |
| Visibility (X070) | The device is published only while a daemon heartbeat is fresh and withdrawn 3 s after it stops (monitor thread in `Driver.cpp`, 250 ms poll; re-attaches to a recreated segment while hidden). Plist key `AlwaysVisible -bool true` keeps it always present; `driver/verify.sh` needs that for its loopback steps | same change made in wing-simulator separately |

Every identifier the HAL, launch services or the filesystem uses to tell plug-ins apart (bundle directory
name, bundle id, factory UUID, entry point symbol, device and model UID, device name, shm name, prefs
plist) is distinct, so both drivers can be installed in `/Library/Audio/Plug-Ins/HAL` and loaded at the
same time. Each runs in its own `Core Audio Driver (X.driver)` helper process, and their shm segments do
not interact.

Files (all under `driver/`):
- `CMakeLists.txt`, `Info.plist.in`, `build.sh`: libASPL v3.1.2 via FetchContent (pinned, same as Wing),
  bundle + host tools + ctest.
- `src/Driver.cpp` (device, streams, names, latency, rate handling), `src/ShmLink.{hpp,cpp}` (shm ring
  transport, loopback fallback, crossfades), `src/Config.{hpp,cpp}` (input delay plist).
- `include/x32_shm.h`: versioned C layout and atomic helpers. Rust mirror: `crates/x32-shm/src/layout.rs`.
- `tools/x32_shm_client.cpp` (C++ test daemon, gain), `tools/x32_shm_selftest.cpp` (drives ShmLink against
  a real client process), `tools/x32_driver_smoketest.cpp` (dlopens the bundle with a fake HAL host),
  `tools/x32_hal_probe.cpp` (post-install CoreAudio end-to-end probe).
- `install.sh`, `uninstall.sh` (root), `verify.sh` (post-install, no root).

The C++ sources are a mechanical rename of Wing's (`wing_` -> `x32_`, `WING_` -> `X32_`, `wingsim` ->
`x32sim`) plus the channel count, magic, channel names and factory UUID. All channel loops use
`X32_SHM_CHANNELS`, so nothing else depends on 32. `T0xx` IDs in source comments refer to Wing tasks.

## 2. IPC: POSIX shm (unchanged from Wing)

The plug-in runs in the sandboxed `Core Audio Driver` helper under the coreaudiod sandbox profile, which
allows `ipc-posix-shm` unconditionally and denies named semaphores and file writes outside
`/Library/Preferences/Audio`. See Wing driver.md section 2. pshm quirks that carry over: names <= 31 chars
(`/x32sim.audio.v1` is 16), mode set at `shm_open` (0666, `fchmod` is EINVAL), `ftruncate` works once (a
wrong-size/version/delay segment is unlinked and recreated), segments persist until reboot.

## 3. Layout (v2, `x32_shm.h`)

Identical to Wing v2 except `X32_SHM_CHANNELS = 32` and the magic. Header 4096 bytes split into 128-byte
writer-owned lines; two planar float32 rings `[32][8192]` indexed by absolute device sample time.
`crates/x32-shm/tests/layout.rs` compiles the header as C11 and C++17 and compares every offset, size and
constant with the Rust mirror; `crates/x32-shm/tests/cpp_selftest.rs` compiles `x32_shm_selftest` +
`ShmLink.cpp` and runs it against the Rust `gain_client` daemon. Both run in `make check` (macOS; the C++
selftest is skipped on CI unless `X32_RT_TESTS=1`).

## 4. Timing, fallback, wake-up (unchanged from Wing)

- input(T) = source(T - D), D = input delay (default 128 frames). Reported as input stream latency D,
  output 0, device latency and safety offsets 0, so a DAW compensates exactly D.
- No live daemon (heartbeat > 100 ms), wrong epoch or late data: crossfade to loopback and back; stale ring
  data is never played. Record-only clients clock the daemon from `input_time`.
- Daemon wake-up through `os_sync_wait_on_address` on `cycle_seq` (macOS 14.4+), polling fallback.

## 5. Build and test results (2026-11-01, macOS 26.6, Xcode clang)

```
driver/build.sh --test
-- built driver/build/X32Simulator.driver  (valid on disk; satisfies its Designated Requirement; x86_64 arm64)
1/3 shm_selftest ............ Passed  (9.5 s)
2/3 driver_smoketest ........ Passed  (32 ch out / 32 ch in; names Card In/Out 1..32; 44.1k/48k; rate
                                        change epochs; loopback; fake daemon stall/crash; two clients)
3/3 driver_smoketest_delay .. Passed
cargo test -p x32-shm         c_header_matches_rust_layout ok; cpp_selftest ALL PASSED (0 failures)
```

## 6. Install (human, needs sudo)

```bash
# quit REAPER (and anything else using audio devices) first: coreaudiod restarts
cd /Users/sam/code/x32-simulator        # or the task worktree before merge
driver/build.sh && sudo driver/install.sh
driver/verify.sh
```

`install.sh` copies the bundle to `/Library/Audio/Plug-Ins/HAL/X32Simulator.driver`, sets root:wheel and
restarts coreaudiod. It does not touch `WingSimulator.driver`. Remove with `sudo driver/uninstall.sh`.

Optional input delay override:
```bash
sudo defaults write /Library/Preferences/Audio/com.x32sim.driver InputDelayFrames -int 256
sudo launchctl kickstart -k system/com.apple.audio.coreaudiod
```

## 7. Post-install verification (no sudo): `driver/verify.sh`

Builds `cargo build --release -p x32-shm --examples` and checks against the installed driver: (1) installed
bundle == build bundle and the log shows `shm /x32sim.audio.v1 attached`; (2) `x32_hal_probe --info`:
32x32, names, latency D; (3) loopback gain +1 strict; (4) 44.1k/48k reach the shm header; (5) Rust
`gain_client --rt`: gain -1 end to end; (6) os_sync wake latency from inside the sandbox, p99 <= 1 ms;
(7) no xruns for 60 s at buffers 64/128/256; (8) daemon SIGSTOP/SIGKILL/restart without clicks. Exit
status = number of failed steps. The terminal needs Microphone permission (the probe captures input).

Coexistence check (X020 acceptance): with both drivers installed,
```bash
system_profiler SPAudioDataType | grep -E "Wing Simulator|X32 Simulator"   # both listed
driver/build/x32_hal_probe --info                                         # X32: 32x32
/Users/sam/code/wing-simulator/driver/build/wing_hal_probe --info         # Wing: 48x48
```

## 8. REAPER mapping

With REAPER's device set to "X32 Simulator": hardware output n (track n playback) -> driver output n
"Card In n" -> X32 card input n (route to channel n for virtual soundcheck); X32 card output n -> driver
input n "Card Out n" -> REAPER hardware input n (record). As with Wing, a master hardware out on 1/2
collides with Card In 1/2. Card in/out routing state belongs to the daemon's scene (X32 routing tasks).

## 9. Known limitations / follow-ups

- Install and the hardware-level checks (verify.sh, both devices visible together) are pending the human
  install.
- Real X32 cards: X-USB is 32x32 at 44.1/48k, which this matches; X-LIVE/DN32-* variants are also 32x32.
  The X32 additionally has AES50/Ultranet I/O, which is out of scope for the host device.
- shm mode 0666 (any local user can read/inject audio), carried over from Wing.
