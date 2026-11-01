# Performance (X060)

Real-time budget: 48 kHz / 64-sample blocks = **1333 µs per cycle** (32 samples: 667 µs). Target
(docs/ARCHITECTURE.md): the full scene, all 32 channels + 8 FX, **under 25 % of the cycle at 48 kHz / 64**.

**Result: met with a wide margin.** The worst-case scene (every block of every strip on, every send on, all
8 FX slots on their heaviest types, FX 5-8 inserted, the main LR insert on the critical path) runs at
**paced p99 6.0-6.3 % of the cycle** with the daemon's policy (adaptive workers, here 4 of 7) and
**17.6 % fully serial** (one thread). At 32-sample blocks: p99 7.0 % (4 workers). Real multitrack audio
(32 tracks of the GRACE:ELLY session) changes nothing material (serial 244 µs vs 209 µs on noise; paced p99
6.3 %).

Two causes of the xruns the user's daemon logged under machine load were found and fixed (section
"Xruns under contention"): the work-interval deadline (at host buffers of 512 frames and more the OS ran the
audio threads ~7x slower) and too many workers per cycle under real-time competition.

Machine: Apple M4 Max (12 P + 4 E cores), macOS 26. Measured while other agents were building: the 1-min load
average is printed with every row (4-14 here; the strict gate `make perf` result below records its own).
Single rows vary by about ±10 %; the conclusions hold across every repetition.

## Tools

| what | how |
|---|---|
| CLI | `cargo build --release -p x32-render && target/release/x32-perf [--scene worst,worst-linked,rivers,rivers-reaper,power-on] [--block 64,32] [--workers 0,3,5,7,a7] [--hot N] [--paced N] [--burst 0,512] [--deadline 1.0,daemon] [--profile] [--survey] [--multitrack [RPP\|DIR]] [--stress N] [--stress-rt N,PCT] [--write-scene PATH]` |
| code | `apps/x32-render/src/perf.rs` (scenes, rig, regimes, survey, profile), `apps/x32-render/src/bin/x32-perf.rs` |
| gate | `apps/x32-render/tests/perf.rs`: `worst_case_scene_runs` (functional, `make check`), `perf_worst_case_scene_48k_64_*` (paced p99 < 25 %, `make perf`) |
| daemon | `x32-perf --write-scene worst.scn`, then `x32-sim --dummy-clock --scene worst.scn --fresh --osc-port 0 --no-hostio --no-midi --state-dir DIR` |

`--workers a7` = a pool of 7 with the adaptive count (the daemon's policy); `--multitrack` preloads 10 s of the
real session (`$X32_MULTITRACK`, else `fixtures/2025-10-13 (GRACE:ELLY)/`, read only) from `--start` (600 s) onto
card in 1-32. Nothing opens an audio device.

### Scenes

* **worst**: power-on state plus [`worst_case_lines`](../apps/x32-render/src/perf.rs) (1,605 lines; `--write-scene`):
  * 32 ch: low cut 80 Hz, delay 2.5 ms, gate EXP3 + key filter, compressor RMS + key filter, 4 EQ bands with gain,
    mix on with LR + M/C assign, all 16 sends on at -20 dB;
  * 8 aux in and 8 FX returns: 4 EQ bands, mix on, all sends on (FX returns not into bus 13-16: no loops);
  * 16 bus, 6 matrices, main LR, M/C: compressor + 6 EQ bands; bus / main sends into all 6 matrices;
  * FX 1-4 send effects fed from bus 13-16, FX 5-8 inserts: FX5 on ch 1 / 2, FX6 on ch 3 / 4, FX7 on bus 1 / 2,
    FX8 on main LR (both halves: the heaviest node at the deepest level);
  * types: the heaviest the survey finds per slot group, distinct: **ENH2, ENH, EXC, EXC2** (FX 1-4), **ULC2, AMP2,
    AMP, DRV** (FX 5-8). Default parameters.
* **worst-linked**: the same with every channel / aux / FX-return / bus / matrix pair stereo-linked (each side
  then detects on both: stereo chains, partner send sums).
* **rivers**, **rivers-reaper**: `fixtures/Rivers.scn` (a real show: HALL, PLAT, FAC2, DES2, LEC2 x3, LIM) and its
  REAPER variant. **power-on**: nothing recalled.
* Input: noise -18 dBFS RMS on card in 1-32 and the aux jacks, or the multitrack. Virtual soundcheck routing
  (card in -> ch 1-32), as the daemon.

### Regimes

* **serial**: 0 workers, the driver thread alone (`--workers 0`).
* **hot**: cycles back to back, no RT policy (scaling; its tails are not meaningful).
* **paced** (production): a time-constraint thread joined to an audio work interval (`x32_sim::workgroup`, as
  the daemon) runs one cycle per period and sleeps in between; workers RT, parking between cycles. This is the
  dummy-clock daemon.
* **paced burst N**: per period of N frames a burst of N / block cycles back to back, then sleep: the driver
  mode with a host IO buffer of N frames (e.g. REAPER at 512). "burst total" = the whole burst vs its period.

## Final run on an idle machine (2026-11-01 22:19-22:21, load avg 1.5-2.7)

`x32-perf --scene worst,worst-linked --block 64,32 --workers 0,4,7,a7 --hot 0 --paced 4000 --burst 0,512`
(paced: one cycle per period; burst 512: driver mode with a 512-frame host buffer, daemon deadline). Cycle p99 /
max as % of the period; 0 cycles over the period and 0 late wake-ups in every row.

| scene, block | 0 workers (serial) | 4 workers | 7 workers | **adaptive (7 -> 4, the daemon)** | adaptive, burst 512: cycle p99 / burst p99 |
|---|---|---|---|---|---|
| worst, 64 | 16.7 % / 17.8 % | 6.0 % / 6.2 % | 8.9 % / 11.6 % | **5.9 % / 6.1 %** (79.2 µs) | 6.4 % / 5.7 % |
| worst-linked, 64 | 18.4 % / 19.5 % | 6.2 % / 6.4 % | 8.9 % / 12.0 % | **6.3 % / 6.6 %** (83.7 µs) | 6.8 % / 6.0 % |
| worst, 32 | 18.1 % / 19.2 % | 7.1 % / 7.5 % | 13.3 % / 14.8 % | **7.1 % / 7.3 %** (47.2 µs) | 7.6 % / 6.0 % |
| worst-linked, 32 | 20.9 % / 23.2 % | 7.6 % / 8.0 % | 13.5 % / 14.1 % | **7.6 % / 7.8 %** (50.6 µs) | 8.2 % / 6.5 % |

`make perf` (all `perf_*` gates incl. `perf_worst_case_scene_48k_64_*`, `X32_PERF=1` strict FX budgets, release):
**pass**, 954 tests, 0 failed, 1 min 46 s, load avg 3.8 -> 2.1.

The tables below were taken earlier under background load (4-14) while developing; they agree with this run.

## Results (48 kHz)

### Serial work and the level schedule (64 samples, `--profile`, min of 5 rounds per node)

| scene | serial work | longest nodes | bound 3 / 5 / 8 threads |
|---|---|---|---|
| worst | **209 µs (15.7 %)** | fx2 19.0, fx1 18.8 (ENH/ENH2 sends), fx3 12.9, fx4 11.9, main 10.3 (with the FX8 DRV insert), fx7 9.2 (AMP on bus 1/2, deferred) | 82 / 62 / 54 µs |
| worst-linked | 225 µs (16.9 %) | same | 87 / 66 / 56 µs |
| worst, multitrack | 244 µs (18.3 %) | fx2 24.9, fx1 22.5 | 96 / 76 / 66 µs |
| rivers | 84 µs (6.3 %) | fx2 6.0 (PLAT), fx1 4.4, ch25-28 ~4 (LEC2 inserts) | 32 / 24 / 20 µs |
| rivers-reaper, multitrack | 69 µs (5.2 %) | fx1 6.1, fx2 6.0, fx8 3.7 (LIM) | 27 / 21 / 18 µs |

Per level (worst): L0 14 nodes 13 µs (FX 5-8 service, deferred FX7) - L1 40 input strips 85 µs - L2 16 busses
26 µs - L3 main + M/C 12 µs (main 10.3 µs with its insert) - L4 6 matrices + FX 1-4 71 µs - L5 output router +
monitor 2 µs. Six levels (X023). For comparison X035 measured the same strips with FX bypassed at 92-99 µs: the
8 heaviest FX add ~110 µs.

### Worker count, 64 samples (worst; µs; mean / p99 / max, % of 1333 µs)

| workers | hot p50 | paced mean / p99 / max | paced p99 % | worst-linked paced p99 % |
|---|---|---|---|---|
| 0 | 218.9 | 221.7 / 235.2 / 251.8 | 17.6 % | 19.0 % |
| 1 | 119.6 | 125.3 / 134.1 / 145.5 | 10.1 % | 10.7 % |
| 2 | 90.2 | 95.6 / 103.5 / 130.6 | 7.8 % | 8.0 % |
| 3 | 80.5 | 79.5 / 86.0 / 92.3 | 6.5 % | 6.6 % |
| **4** | 72.0 | 74.7 / 79.6 / 84.9 | **6.0 %** | **6.3 %** |
| 5 | 69.1 | 72.4 / 77.4 / 110.8 | 5.8 % | 6.1 % |
| 6 | 66.5 | 82.0 / 114.9 / 152.8 | 8.6 % | 8.2 % |
| 7 | 63.5 | 86.6 / 119.8 / 152.4 | 9.0 % | 7.9 % |
| 9 | 62.1 | 77.7 / 117.0 / 156.6 | 8.8 % | 8.6 % |
| 11 | 131.3 | 105.0 / 133.8 / 163.8 | 10.0 % | 9.4 % |
| adaptive (7 -> 4) | | 76.6 / 81.5 / 115.0 | 6.1 % | |

Hot keeps improving to 7-9 workers, paced does not: beyond 5 workers every cycle wakes more parked threads and
waits at 6 barriers for the slowest of them (the X021/X035 observation, now on the real scene). 11 workers spill
onto the E-cores. All 0 cycles over the period, 0 late wake-ups.

### 32 samples (period 667 µs), worst

| workers | 0 | 2 | 4 | 5 | 7 | 9 | adaptive (7 -> 4) |
|---|---|---|---|---|---|---|---|
| paced p99 µs (%) | 126.0 (18.9 %) | 58.5 (8.8 %) | 47.6 (7.1 %) | 46.0 (6.9 %) | 51.5 (7.7 %) | 50.0 (7.5 %) | 46.8 (7.0 %) |
| worst-linked | 140.4 (21.1 %) | 64.6 (9.7 %) | 50.7 (7.6 %) | 49.0 (7.3 %) | 52.6 (7.9 %) | 53.5 (8.0 %) | 50.4 (7.6 %) |

### Real multitrack (rivers-reaper and worst on the GRACE:ELLY session, 64 samples)

| scene | workers | paced p99 | burst 512: cycle p99 / burst p99 |
|---|---|---|---|
| rivers-reaper | 0 | 93.9 µs (7.0 %) | 8.7 % / 6.9 % |
| rivers-reaper | 4 | 37.7 µs (2.8 %) | 3.8 % / 2.5 % |
| rivers-reaper | 7 | 64.3 µs (4.8 %) | 5.1 % / 3.3 % |
| rivers-reaper | adaptive (7 -> 1) | 81.8 µs (6.1 %) | 6.6 % / 4.1 % |
| worst | 4 | 88.5 µs (6.6 %) | 7.8 % / 6.4 % |
| worst | 7 | 89.8 µs (6.7 %) | 7.8 % / 6.4 % |
| worst | adaptive (7 -> 4) | 84.0 µs (6.3 %) | 7.4 % / 6.2 % |

### Release daemon, dummy clock (worst.scn, RT policy, work interval, adaptive workers)

`x32-sim --dummy-clock --seconds 30 --scene worst.scn ...` at load avg ~10: 22,436 cycles, **avg 73.3 µs (5.5 %),
max 138 µs (10.4 %), 0 over period, 0 late starts**. The real driver could not be measured: the user's own daemon
held `/x32sim.audio.v1` with REAPER playing (read-only `--ctl status` of that daemon, an older build on Rivers.scn:
load 9.5 %, avg cycle 126 µs, 20 xruns in 1.5 h; its numbers match the slow regime below).

## Xruns under contention

The user's daemon (driver mode, 7 workers, Rivers.scn) logged 16-20 xruns at an average load of 8.6-9.5 % while
the machine ran at load ~19, and an average cycle of 126 µs where the bench measures 35-55 µs. Investigated with
`--burst` (the driver's pattern), `--stress N` (N spinning threads at normal priority) and `--stress-rt N,PCT`
(N time-constraint threads busy PCT % of a 2.9 ms period: other audio processes, e.g. the WING simulator's
workers or a DAW).

### 1. The work-interval deadline (fixed)

The daemon brackets each driver burst with `os_workgroup_interval_start(start, start + buffer period)`. The
performance controller sizes core type and clock to that deadline: with a long buffer it runs the RT thread and
the workers slowly.

| Rivers, 7 workers, burst (host buffer) | deadline | cycle mean / p99 | burst p99 (% of buffer) |
|---|---|---|---|
| 128 (2.7 ms) | full buffer | 35.7 / 63.8 µs | 5.7 % |
| 256 (5.3 ms) | full buffer | 34.4 / 67.2 µs | 4.2 % |
| 512 (10.7 ms) | 0.25 (2.7 ms) | 33.5 / 70.0 µs | 3.4 % |
| 512 (10.7 ms) | 0.5 (5.3 ms) | 33.6 / 69.2 µs | 3.3 % |
| 512 (10.7 ms) | 0.75 (8 ms) | **199.7 / 299.8 µs** | 21.3 % |
| 512 (10.7 ms) | full buffer (before) | **222.8 / 297.8 µs** | 21.2 % |
| 1024 (21.3 ms) | 0.25 (5.3 ms) | 31.2 / 67.3 µs | 3.5 % |
| 1024 (21.3 ms) | 0.4 (8.5 ms) | 44.6 / 156.6 µs | 12.1 % |
| 1024 (21.3 ms) | full buffer (before) | **249.6 / 323.3 µs** | 21.0 % |
| 512, no work interval | - | 33.7 / 70.1 µs | 2.9 % |

The threshold is absolute (deadlines up to ~5 ms keep full speed, 8 ms and more do not). With the full-buffer
deadline the work is stretched to ~20 % of the buffer, so the next disturbance (another RT process, a burst of
interrupts) pushes it past the driver's deadline. Worst scene, burst 512, full-buffer deadline: cycle p99 35 %
(max 59 %); under RT competition 44 % p99 and a cycle over the period. **Fix**: the daemon announces
`min(buffer period, 2.5 ms)` (`x32_sim::workgroup::interval_deadline_ns`, `MAX_DEADLINE_NS`); missing a
deadline only makes the controller boost harder. Dummy-clock mode (one block per period, 1.33 ms) was never
affected.

### 2. Workers under real-time competition (fixed: adaptive worker count)

Spinning threads at normal priority do not hurt (RT threads preempt them; paced p99 even improves, the cores
stay at full clock). Other *real-time* threads do: a worker preempted while it holds a node stalls the driver at
the level barrier. Burst 512, daemon deadline, 16 spinners + 12 RT threads at 50 % (load 10-27):

| scene | workers | cycle p99 / max | burst p99 |
|---|---|---|---|
| worst | 2 | 8.7 % / 10.0 % | 8.0 % |
| worst | 4 | 7.1 % / 8.3 % | 6.4 % |
| worst | 7 | 19.5-23.4 % / 33.7-34.6 % | 12.2-12.8 % |
| worst | adaptive (7 -> 4) | 14.0 % / 16.0 % | 7.7 % |
| rivers | 7 | 16.8 % / 23.3 % | 9.4 % |
| rivers | adaptive (7 -> 1) | 6.4 % / 7.1 % | 6.4 % |

**Fix**: `Engine::set_adaptive_workers` (x32-engine `sched.rs`, on in the daemon): every 64 cycles the driver
computes the level-schedule bound from the measured node costs (the LPT costs) for every thread count and lets
only as many workers take part as keep the bound within 1.25x of the all-workers bound, or under 5 % of the
period (light scenes run on few threads; power-on on the driver alone). The rest park on their own futex word
(no wake-ups per cycle). More workers are enabled at once, fewer after 8 consecutive estimates (~0.7 s). The
`--workers` option is now the pool size. Picks: worst 4 of 7 (and 5 of 11), Rivers 1, power-on 0. Outputs are
identical whatever the count (`adaptive_workers_keep_outputs_bit_exact`).

### 3. Checked, not changed

* **Time-constraint parameters**: computation = half the period, constraint = the period, for the RT thread
  (driver buffer) and the workers (engine block), as CoreAudio's own IO threads. A worker's spin (50 µs per
  wait) plus its work stays far below its computation, also inside a 512-frame burst; no change measured.
* **Workgroup joining**: the RT thread and every worker join the interval (`policy 1, workgroup true` in the
  status line); without the workgroup the burst results equal the capped-deadline ones, so joining is kept for
  core placement.
* **Spin-then-park**: the driver never sleeps (spins then yields at barriers); workers spin 50 µs then park.
  Under timeshare load this is neutral; the adaptive count removes the wake-ups that hurt.
* **Priority inversion**: no locks on the audio path (lock-free claims and counters); the only inversion is a
  preempted worker holding a node, addressed by (2).
* Host output bridge underruns in the same status (`bridges[].underruns`, state `Priming`) are the host-output
  resampler of X022, not engine xruns.

## FX survey (µs per stereo 64-sample block at defaults, noise; `--survey`)

| type | µs | | type | µs | | type | µs |
|---|---|---|---|---|---|---|---|
| ENH2 (dual) | 20.7 | | ULC | 6.2 | | FAC1M | 3.8 |
| ENH | 20.7 | | FL/R | 6.1 | | LIM | 3.6 |
| EXC | 15.5 | | MODD | 6.0 | | RVRS | 3.3 |
| EXC2 (dual) | 12.5 | | RPLT | 5.9 | | LEC | 3.1 |
| ULC2 (dual) | 10.6 | | LEC2 (dual) | 5.8 | | D/FL | 2.2 |
| AMP2 (dual) | 9.7 | | HALL | 5.8 | | FAC | 2.0 |
| AMP | 9.1 | | PLAT | 5.7 | | FLNG | 1.9 |
| DRV | 8.5 | | CR/R | 5.6 | | GATE | 1.9 |
| DRV2 (dual) | 7.7 | | CMB2 (dual) | 5.3 | | D/CR | 1.8 |
| VRM | 6.3 | | CMB, D/RV, ROOM, CHAM, VREV, AMBI | 4.1-4.7 | | FAC2 (dual) | 3.8 |

Everything else is under 1.7 µs (delays 0.4-0.5 µs, GEQ/TEQ 0.06 µs at flat settings, DES/IMG/PQ5S ~0.01 µs).
Worst possible 8-slot load is therefore ~110 µs per cycle serial (8.3 %).

## Memory

The delay family (`DLY`, `3TAP`, `4TAP`) moved its lines into the FX slot arena (X060, `models/delay.rs`): 3.5 MB
per slot shared with the reverbs / combos instead of 3 x 4.2 MB per FX 1-4 slot (~46 MB of address space less).

## Recommendations

* **Block size**: 64 (default). The worst case leaves > 90 % of the cycle free; 32 samples is also safe
  (worst p99 7 %) and halves the engine latency if wanted (`--block 32`). 128+ only adds latency.
* **Workers**: keep the pool at the default (cores - 1, at most 7) with the adaptive count (daemon default). A
  fixed count, if ever needed: 4 (best paced p99 for the worst case, 5-6 % at 64). Never more than 9 (E-core
  spill).
* **Host IO buffer** (REAPER): any size; since the deadline cap a 512-1024 frame buffer runs at full speed.
  Keep the daemon and other RT audio processes (a second simulator, the DAW) from competing for the same P-cores
  where possible; the adaptive count keeps the exposure low.
* **Scenes**: no restriction from CPU: every FX type in every slot, every insert, every link.

## Follow-ups

* Run the daemon integration tests (`apps/x32-sim/tests/milestone_*`, `meters_loopback`) against the release
  daemon in `make check-full` (X064's proposal): the debug `--no-rt` daemon is what starves under load, not the
  engine.
* Real-driver soak with the fixed daemon (needs the user's daemon stopped): `x32-sim --scene worst.scn`, REAPER at
  512, 10 min, then `--ctl status` `xruns` (expected 0; before: 16-20 per 1.5 h).
* ENH / EXC (15-21 µs) are the heaviest FX (per-sample transcendental functions); a fast-math variant would need
  a fidelity re-check (X062).
