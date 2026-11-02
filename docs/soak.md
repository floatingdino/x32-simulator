# Soak test (X061)

A long-run test of the shipped **release daemon** (`x32-sim`) in driver mode with the timing and
client load of a live night: the real multitrack played through the simulated driver ring at real-time
pace, the X060 worst-case scene and the real show alternating, two X32-Edit clients editing, A/B
toggles, recordings and loudness polls. Sampled every 10 s for xruns, cycle-time tails, memory,
file descriptors, threads, OSC latency, meter freshness and the daemon's timing margin (drift /
growing latency). Same idea as wing-simulator T071 (`docs/soak.md` there), but the daemon runs as
its own process, exactly as installed.

## Run it

```sh
tools/soak/soak.sh 20                 # the 20-minute validation run (make soak)
tools/soak/soak.sh 480 --quiet        # the full 8 h (make soak MINUTES=480)
```

The script builds `x32-sim`, `x32-perf` and `x32-soak` (release), copies them into the run
directory (a rebuild cannot swap them out under a long run), writes the worst-case scene with
`x32-perf --write-scene`, and runs `nice -n 10 x32-soak`. Results:

| file | content |
|---|---|
| `docs/soak/<label>.csv` | one row per 10 s (columns below) |
| `docs/soak/<label>-summary.md` | the verdict table (also printed at the end) |
| `target/soak/<label>/` | `soak.log` (one line per sample), `daemon.log` / `daemon.err.log`, `worst.scn`, the binaries |

`<label>` is `SOAK_LABEL` (default `<date>-<minutes>min`). Exit status 0 = PASS, 1 = FAIL, 2 = setup
error. Ctrl-C (or SIGTERM) ends the run early and still writes the summary (marked interrupted).
The multitrack is `$X32_MULTITRACK`, else `fixtures/2025-10-13 (GRACE:ELLY)/` of the checkout or of
the main checkout (worktrees); without it the harness plays a synthetic program (tones and noise
on card in 1-32).

`x32-soak` options (defaults): `--minutes 20`, `--warmup-secs` (extra, excluded from the verdict;
default a tenth of the run, 120..900 s: 2 min for 20 min, 15 min from 2.5 h),
`--interval-secs 10`, `--scene-a PATH` (default: the worst-case scene generated in-process),
`--scene-b fixtures/rivers-reaper.scn`, `--scene-every-min 5`, `--ab-every-secs 45`,
`--fx-every-secs 20`, `--record-every-min 10`, `--record-secs 120`, `--loudness-every-secs 5`,
`--edit-rate 25` (OSC sets per second per client), `--buffer 512` (HAL IO buffer, REAPER's),
`--buffer-alt 64` and `--io-restart-every-min 4` (driver IO restarts alternating the two buffer
sizes; 0 = none), `--bridge-ppm 40` and `--bridge-buffer 256` (the simulated host devices' clock
error and callback size), `--no-bridge` (no host outputs), `--block 64`, `--workers N`, `--no-rt`, `--multitrack RPP|DIR|none`, `--start S` (multitrack
offset), `--daemon PATH`, `--out DIR`, `--csv PATH`, `--summary PATH`, `--title TEXT`,
`--keep-state`, `--quiet`, `--max-rss-growth-pct 5`.

**Safety.** Nothing of the user's is touched: a private shm segment `/x32soak.<pid>` (never
`/x32sim.audio.v1`, so the installed driver, REAPER and the user's daemon are unaffected), the daemon
gets `--state-dir $TMPDIR/x32soak.<pid>` (deleted at the end), `--fresh`, `--hostio
<run>/hostio.toml --hostio-sim ppm=40,buffer=256` (X067: every host output is a *simulated*
device, a thread in the daemon that pulls the bridge like a CoreAudio IO proc and discards the
audio; no audio device is opened, nothing plays on speakers; `--no-bridge` passes `--no-hostio`),
`--no-midi`, `--osc-port 0 --osc-bind 127.0.0.1`
(never port 10023). Recordings go to the temp state dir and are deleted after every take. The daemon
gets a dead-man `--seconds` (run length + 5 min) so it ends even if the harness is killed. The
daemon's and the HAL thread's time-constraint policy is on unless `--no-rt` (`nice` does not lower it).

## What runs

* **Driver** (`x32_shm::sim::DriverSim`, the Rust port of the HAL plug-in's ring logic, on a
  time-constraint thread): one IO cycle per 512-frame buffer on absolute deadlines, in the driver's
  order: ReadInput of `[now - 512, now)` (the DAW's recording of the card outs), WriteMix of
  `[now + 512, ...)` (the DAW's 32 playback tracks). A feeder thread streams the multitrack (31
  tracks of the GRACE:ELLY session via its REAPER project, 92 min, looped) 8 s ahead through a
  bounded queue. Every 4 min the driver restarts its IO with the other buffer size (512 <-> 64,
  as a DAW buffer-size change does: StopIO, 400 ms pause, new epoch with the sample time back at
  0, StartIO), which exercises the daemon's epoch handling, its RT policy update and the host
  bridges' stop / re-prime / new target. Since X069 `DriverSim` models the driver's input
  selection exactly (`ShmLink.cpp`: the daemon is relied on only from the first write position the
  driver observes in an epoch, falls back to loopback on a late block, comes back after 1024 good
  frames, 128-frame crossfades; frames below the DAW's first write of an epoch zero-filled;
  checked sample by sample against the C++ code by `crates/x32-shm/tests/driversim_equiv.rs`), so
  the harness hears what the DAW would.
* **Daemon**: `x32-sim --shm /x32soak.<pid> --no-hostio --no-midi --fresh --scene <worst.scn>
  --osc-port 0 ...`: driver mode, RT policy, audio work interval, adaptive workers, virtual
  soundcheck (card in N -> its channel), meters, RTA, loudness, recorder, A/B, autosave: the
  production configuration, with the host output bridge (X066) on simulated devices:
  `cr -> "soak-sim-cr" 1/2` and `card/31-32 -> "soak-sim-card" 1/2`, each device 256 frames per
  callback at 48 kHz with its clock 40 ppm fast (so the drift compensation has work to do).

  `--hostio-sim ppm=P,buffer=N,rate=HZ` is a hidden daemon option for this test (not in the
  daemon's usage or the user docs): it replaces the CoreAudio side of every bridge with that
  simulated device (time-constraint thread, callbacks on absolute host-time deadlines at
  `rate * (1 + P)` frames per second, the callback's time stamp = the cycle's own time).
* **Scenes**: A = the X060 worst case (`x32-perf --write-scene`: every block on, all sends, all 8
  FX on their heaviest types, main LR insert), B = `fixtures/rivers-reaper.scn` (the real show),
  alternating every 5 min with `scene-load` (preceded by `ab off`, followed by `ab capture a`,
  `ab capture b`).
* **Two X32-Edit clients** (OSC, `/xremote` and `/batchsubscribe meters/0` renewed every 5 s):
  A sets channel faders, sends and EQ gains (25/s) and every 10 s switches an FX slot to a random
  type, then back to the heavy type; B sets bus faders, channel EQ frequencies, bus EQ gains and FX
  parameters (25/s) and receives the change fan-out and the meters. A third socket (no
  `/xremote`) queries `/main/st/mix/fader` once a second for the round trip.
* **Events** (control socket): `ab toggle` every 45 s; `record start mainlr bus/01-02 card/1-2 f32`
  for 2 min every 10 min; `loudness status` every 5 s.

## Measurements and verdict

Every 10 s (`soak.csv`): daemon RSS and physical footprint, open file descriptors, threads, CPU
(`proc_pidinfo` / `proc_pid_rusage`); engine cycles, cycle p50 / p99 / max and cycles over the
period in the interval (from the daemon's cumulative cycle-time histogram: control command `cycles`,
8 buckets per octave, so percentiles are bucket upper edges, at most ~12 % high); active workers;
driver underruns and daemon overruns (cumulative) with their attribution; HAL cycles whose input
was not the daemon's output alone (driver loopback or crossfade, X069; before X069: cycles with the
daemon heartbeat lost); the HAL thread's latest wake-up; the daemon's smallest output margin over the HAL read
beyond one IO buffer (frames; 128 = the driver's input delay while the daemon keeps up, the same
at every buffer size; X061's CSVs hold the margin including the buffer, 640 at 512); the IO buffer
and IO restarts; per sample the host bridges (how many Running, underruns / resyncs / clock
skews, mean drift estimate, largest correction, largest latency); OSC sets, fan-out, query round trip and lost probes; `/meters/0` packets, longest gap and
share of changed packets; event counters; recorder dropped frames and loudness analyser laps;
integrated loudness; control errors.

FAIL if any of (after the warm-up):

| check | criterion |
|---|---|
| xruns (engine) | any driver underrun or daemon overrun not preceded by a late harness HAL wake-up (over a quarter buffer in the last 3 cycles), or any HAL cycle whose input was not the daemon's output alone (the driver in loopback or crossfading: heartbeat lost, a late block, a reconnect before the driver's recovery; X069) |
| daemon | it exits early or does not quit cleanly |
| memory | runs measured under 1 h: RSS growth >= 5 % (median of the last vs the first 5 min window); from 1 h: the least-squares RSS trend over the second half of the run grows by >= 2.5 % over that half (the 5 % limit pro rata), so start-up settling cannot fail it, a steady leak does; runs under 10 min: not evaluated |
| file descriptors / threads | the floor (minimum over the window) of the last window above the first one |
| latency / drift | the daemon's output margin over the HAL read changes by more than one IO buffer between the first and the last window |
| cycle time | p99 over the run above 50 % of the period |
| host bridge | (with the bridge) a sample outside the 3 s after an IO restart without both bridges `Running`; any bridge underrun or clock skew; the drift estimate (median, last window) more than 20 ppm from the device's (`1 / (1 + 40 ppm) - 1` = -40 ppm: a fast device needs fewer engine frames per device frame); bridge latency spread over the run above 5 ms. Resyncs are reported |
| OSC latency | query round trip p99 above 50 ms, or more than 0.1 % of probes lost |
| meter freshness | a gap between `/meters/0` packets above 1 s |
| load applied | any control command failing |

## Results

Machine: Apple M4 Max, macOS 26, in normal use (the user's own `x32-sim` daemon and REAPER running on
the real driver, other agents building). `nice -n 10`, RT policy on.

### 20-minute validation run (2026-11-01 22:45-23:06): **PASS**

Raw data: `docs/soak/2026-11-01-20min.csv` (121 measured rows), `docs/soak/2026-11-01-20min-summary.md`.

| metric | result |
|---|---|
| engine cycles | 900,072 of 1333 µs: p50 66 / p99 98 (7.4 %) / p99.9 106 / max 213 µs (16 %); 0 over the period |
| xruns | 0 driver underruns, 0 daemon overruns, 0 loopback cycles after the warm-up |
| memory | RSS 67.0 -> 64.4 MB (median first / last 5 min, -3.9 %), max 72.2 MB; footprint 56.8 -> 45.4 MB |
| fds / threads | floor 6 -> 6 (max 11 while recording) / 21 -> 21 (max 22) |
| margin (drift / latency) | 640 frames throughout (output always 640 frames ahead of the HAL read) |
| OSC | 1,203 probes: p50 0.12 / p99 0.23 / max 2.25 ms, 0 lost |
| meters | 24,233 `/meters/0` packets, longest gap 214 ms, 100 % changing |
| load | 60,506 OSC sets (95,440 change notifications), 4 scene loads, 27 A/B toggles, 121 FX type switches, 2 recordings (0 frames dropped), 242 loudness polls, 0 control errors |

The two xruns in every run's first seconds came from the attach: `DaemonLink::attach` published a
heartbeat, then the daemon built its console (~21 ms, two HAL cycles) and the driver, seeing it
alive but without output of the current epoch, counted an underrun per cycle. They were inside the
warm-up and not counted; X067 fixed them (quiet attach, heartbeat only once the RT loop adopted the
epoch): runs now show 0 from the first sample. Worst-case scene
cycles p50 ~74-82 µs, Rivers ~45 µs (adaptive workers drop to 1), in line with docs/perf.md.

### 20-minute run with the host bridge and IO restarts (X067, 2026-11-02): **PASS**

`SOAK_LABEL=2026-11-02-20min-bridge tools/soak/soak.sh 20`. Raw data:
`docs/soak/2026-11-02-20min-bridge.csv`, `docs/soak/2026-11-02-20min-bridge-summary.md`. As above plus
the bridge (`cr`, card out 31/32 on two simulated devices, 256 frames, +40 ppm) and a driver IO
restart every 4 min alternating 512 / 64 frames; 120 s warm-up.

| metric | result |
|---|---|
| engine cycles | 898,509 of 1333 µs: p50 74 / p99 98 (7.4 %) / p99.9 106 / max 213 µs; 0 over the period |
| xruns | 0 driver underruns, 0 daemon overruns, 0 loopback cycles, **from the first sample** (start-up underruns fixed) and across 5 IO restarts |
| host bridge | both bridges Running in all 116 settled samples; 0 underruns, 0 clock skews, 0 resyncs; drift estimate -40.1 ppm (device +40 ppm, expected -40.0); largest correction 50.3 ppm; latency 16.9-17.1 ms at both driver buffer sizes |
| memory | RSS 60.5 -> 58.2 MB (-3.9 %), max 65.8 MB |
| fds / threads | floor 6 -> 6 (max 11) / 23 -> 23 (max 26; the 2 simulated device threads) |
| margin | 128 frames beyond one IO buffer throughout, at 512 and at 64 |
| OSC / meters | 1,203 probes p99 0.33 ms, 0 lost; meter gap max 119 ms |
| load | 60,500 OSC sets, 4 scene loads, 27 A/B toggles, 121 FX switches, 2 recordings, 0 control errors |

### 20-minute run after the epoch-join fix (X068, 2026-11-02): **PASS**

`SOAK_LABEL=2026-11-02-20min-x068 tools/soak/soak.sh 20 --quiet` (setup as the X067 run above; the
daemon now joins every epoch at the driver's read position). Raw data: `docs/soak/2026-11-02-20min-x068.csv`,
`docs/soak/2026-11-02-20min-x068-summary.md`: 0 driver underruns, 0 daemon overruns, 0 loopback cycles
across 5 IO restarts; cycles p99 98 / max 197 µs; bridges 0 underruns / skews / resyncs, drift estimate
-39.9 ppm (device +40 ppm), latency 16.8-17.2 ms; RSS 63.5 -> 63.5 MB; margin 128 frames throughout;
OSC p99 0.69 ms, 0 lost.

### 20-minute run with the faithful driver model (X069, 2026-11-02): **PASS**

`SOAK_LABEL=2026-11-02-20min-x069 tools/soak/soak.sh 20 --quiet` (setup as the X067 run). `DriverSim` now
models the driver's input selection exactly, and the loopback count includes every HAL cycle whose input
was not the daemon's output alone. A first run with the X068 daemon **failed**: every IO restart cost a
driver fallback to loopback (the harness's first IO cycle came before the daemon had adopted the new epoch,
and the driver only relies on a daemon from the first write position it observes), with an underrun at
each restart to 64 frames (3 underruns, 62 loopback / crossfade cycles in 20 min). The daemon now publishes
the next epoch ahead when the IO stops (`DaemonLink::next_block`), and the rerun gives: 0 driver underruns,
0 daemon overruns, 0 loopback / crossfade cycles across 5 IO restarts (3 at the initial join in the
warm-up: the driver's recovery hysteresis); cycles p99 98 / max 164 µs; bridges 0 underruns / skews /
resyncs, drift estimate -39.9 ppm, latency 16.9-17.1 ms; margin 128 frames throughout; OSC p99 0.31 ms,
0 lost. Raw data: `docs/soak/2026-11-02-20min-x069.csv`, `docs/soak/2026-11-02-20min-x069-summary.md`.

### Full 8 h run (2026-11-01 23:07 - 2026-11-02 07:08): **PASS**

`SOAK_LABEL=2026-11-01-8h tools/soak/soak.sh 480 --quiet`. Raw data: `docs/soak/2026-11-01-8h.csv`
(2,881 measured rows), `docs/soak/2026-11-01-8h-summary.md`. Same setup as above, the multitrack
looped about 5 times.

| metric | result |
|---|---|
| engine cycles | 21,600,000 of 1333 µs: p50 74 / p99 98 (7.4 %) / p99.9 106 / max 229 µs (17.2 %); worst 10 s p99 115 µs; 0 over the period |
| xruns | **0** driver underruns, 0 daemon overruns, 0 loopback cycles in 8 h |
| memory | RSS 59.0 -> 61.7 MB (median first / last 5 min, +4.45 %, limit 5 %), max 61.7 MB; footprint 48.9 -> 49.1 MB. The RSS settles in the first 2 h and is then flat (half-hour means 61.1-61.7 MB from 1.5 h to 8 h, max 61.69 MB): warm-up of allocator / page-touched buffers, not a leak (no trend over the last 6 h) |
| fds / threads | floor 6 -> 6 (max 11 while recording) / 21 -> 21 (max 22) |
| margin (drift / latency) | 640 frames in every one of the 2,881 samples: no drift, no growing latency |
| OSC | 28,630 probes: p50 0.13 / p99 0.23 / max 6.87 ms, 0 lost |
| meters | 577,372 `/meters/0` packets, longest gap 346 ms, 99 % changing |
| load | 1.44 M OSC sets (2.25 M change notifications), 96 scene loads, 640 A/B toggles, 2,880 FX type switches, 48 recordings (0 frames dropped), 5,762 loudness polls (analyser never lapped), 0 control errors; daemon quit cleanly (exit 0) |
| harness | HAL thread latest wake-up 161 µs late (of a 10.7 ms period); program feed never starved |

Note: this run's memory verdict compared the first and last 5 minutes after a 60 s warm-up, while
the daemon's RSS was still settling (+4.5 % here, flat afterwards). Since X067 runs from 1 h are
judged on the trend of the second half instead (this run: +0.08 MB/h over the last 4 h = +0.52 %,
limit 2.5 %) and the default warm-up is longer (15 min for 8 h).

### 8 h run with host bridge + IO restarts (2026-11-02, X068): **PASS**

`SOAK_LABEL=2026-11-02-8h-x068 tools/soak/soak.sh 480`: 21.6 M cycles, 0 engine xruns (from the first sample), p99 90 µs
(6.8 %), max 213 µs; RSS tail trend +1.37 % (limit 2.5 %); fds/threads flat; margin 128 frames throughout; 2 bridges on
simulated devices Running in all 2761 settled samples, 0 underruns/skews/resyncs, drift -39.8 ppm (expected -40),
latency 16.8–17.2 ms across 120 IO restarts; OSC p99 0.32 ms, 0 lost. Data: `docs/soak/2026-11-02-8h-x068.{csv,-summary.md}`.
