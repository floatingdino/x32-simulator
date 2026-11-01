# X32 engine: RT host, scheduler and graph skeleton (X021)

Status: implemented in `crates/x32-engine` (topology, strip, params, console) and `apps/x32-sim` (driver /
dummy-clock loops). Signal-flow facts come from `docs/research/signal-flow.md` (X004); the RT core is forked from
wing-simulator @ 957b406.

## Threads and clocking

```
 HAL driver IO thread (coreaudiod) --shm ring /x32sim.audio.v1 + os_sync wake--> x32-audio-rt (daemon)
   x32-audio-rt: heartbeat -> DaemonLink::wait -> for each complete 64-frame block: card in 1-32 ->
                 Console::cycle -> card out 1-32 -> commit     (time-constraint policy, work-interval member)
   Console::cycle = ParamQueue::apply -> Engine::process_cycle (driver thread + N workers) -> card out ->
                    FX 1-4 -> FX-return externals (next block) -> telemetry poll
 control thread: attach/retry (1 s), segment currency (1 s), rate change -> rebuild, status line
```

- `x32-sim` (no flags): driver mode. `x32-sim --dummy-clock [--seconds S]`: an internal `mach_absolute_time`
  timer clocks the engine at `block / rate` (no driver needed; tests, CI, perf).
- The daemon creates an audio work interval (`AudioWorkIntervalCreate`, forked `workgroup.rs`); the RT thread
  and every engine worker join it, and each driver burst is bracketed by `os_workgroup_interval_start/finish`.

## Scheduler (forked, unchanged)

Level-synchronous DAG execution: a node's level is 1 + the deepest of its inputs. Per level an epoch-tagged
`claim` counter (CAS) hands out nodes, a `done` counter forms the barrier; waiting threads spin
(`EngineConfig::spin`, 50 µs) then sleep on the counter (`os_sync_wait_on_address`); the driver never sleeps.
Claim order is re-sorted every 64 cycles longest-measured-first (LPT). No allocation, locks or rayon on the path.

## X32 graph (`topology.rs`)

| Level | Nodes | Inputs |
|---|---|---|
| 0 | 32 ch, 8 aux in, 8 FX return strips; FX 5-8 (insert-only, no inputs) | card in 1-32, aux sources, FX 1-4 out of the previous block |
| 1 | 16 mix busses | every tap of every input strip (336 send inputs, gain per input) |
| 2 | main LR (stereo), M/C | input strips L/R resp. POST, busses L/R resp. POST |
| 3 | 6 matrices; FX 1-4 | bus/main/M-C taps IN/LC..POST; bus 1-16 POST + M/C POST |
| 4 | output patch | card/aux in + every strip tap + FX outs -> card out 1-32, local 1-16, aux 1-6 |

(X023 adds an input router at level 0 and turns the output patch into the table-driven output router; the
levels above shift by one. See `docs/research/routing.md`.)

81 nodes, 48 externals. Decisions:

- **Sum and strip in one node.** Each bus/main/M-C/matrix is one `StripNode` (send sum -> chain -> fader/pan ->
  taps); separate sum and strip nodes would be 1:1 and only add barriers.
- **Taps** follow signal-flow.md 3.2: every strip outputs `IN/LC`, `<-EQ`, `EQ->`, `PRE`, `POST` (+ post-pan L/R on
  mono strips, used for LR and `GRP`). `<-EQ`/`EQ->` are captured immediately around the EQ slot, `IN/LC` after the
  input slot, whatever the slot order. `+M` output variants belong to the output patch (X023).
- **Sends** are gains on send-sum inputs, one input per (source, tap); a send's type is which input carries the
  gain. Zero gains are skipped, so the wide input lists cost only pointer storage.
- **Back edges** (FX return -> bus -> FX, bus as channel source) are cut with a one-block delay through
  externals copied after the cycle (`Engine::copy_to_external`), keeping all 48 input strips in level 0.
- **Inserts** run inline in the owning strip's Insert slot (X040 provides the rack handle).

## Extension points

- `strip::StripBlock` (`process` in place on 1-2 channels, `set_param`, `set_model`, `commit`, `telemetry`,
  `latency`, `reset`): implemented by X031 (Input slot), X032 (Gate), X033/X037 (Eq), X034/X037 (Dyn), X040 (Insert,
  FX effects). Blocks are created by a `topology::BlockFactory` at build time (no RT allocation).
- `StripChain::set_order`: X035's dyn/insert PRE/POST variants. Default order Input, Gate, EQ, Dyn, Insert.
- `strip::FaderPan` / `SendSum`: placeholder linear laws for X036 (taper, pan law, smoothing, LCR).
- Parameters: `Processor::set_param(&ParamMsg)` / `Processor::telemetry` (Wing signatures restored), block numbers
  in `strip::block` (0 = node mix params, 1 + slot = slot block), parameter numbers in `strip::param`.
  `params::ParamQueue` is the stand-in pipeline (lock-free MPMC queue, bounded drain, one `Commit` per touched
  node, telemetry ring) that X03A replaces with the store-driven pipeline.
- Routing (X023, `docs/research/routing.md`): `routing::InputRouter` (new level 0, ch/aux strips move to level 1)
  and `routing::OutputRouter` (replaces the placeholder `OutputPatch`) run tables handed over with `swap.rs`.

## Measurements (M-series Mac, release bench `cargo bench -p x32-engine --bench console`)

Period 1333 µs (48 kHz / 64). `placeholder`: all blocks Bypass, all bus/matrix/main sends on. `loaded`: synthetic
DSP (input strips 16 biquad stages, bus/main/matrix 16, FX 32 per side; 187.8 µs serial).

| Workers | placeholder hot p50 | placeholder paced p99 | loaded hot p50 | loaded paced p50 | loaded paced p99 |
|---|---|---|---|---|---|
| 0 | 11.0 µs | 23.9 µs | 189.6 µs | 191.8 µs | 213.3 µs |
| 3 | 14.6 µs | 15.6 µs | 59.0 µs | 62.5 µs | 69.2 µs |
| 7 | 18.9 µs | 28.3 µs | 37.1 µs | 49.0 µs | 81.5 µs (6.1 %) |

Skeleton overhead (summing every send, copying taps, scheduling) is ~1 % of the period. Deadline test
(`tests/deadline.rs`): 48 strips x 40 µs busy load (1.92 ms serial = 144 % of the period) with 7 workers runs at
hot p50 300 µs / p99 396 µs and paced p50 319 µs / max 350 µs, 0 of 750 paced cycles over the period.
`tests/alloc_console.rs`: zero allocations over 3000 console cycles with parameter bursts, telemetry and parked
workers. Dummy-clock daemon (debug build, 7 workers): 1445 cycles, avg 7 % of the period, 0 over, 0 late.

## Open points

- The ARCHITECTURE target (< 25 % of a cycle for the full scene with 8 FX) needs the real blocks (X060 perf suite).
- At 7 workers paced p99 is worse than at 3-5 for light graphs (wake-up fan-out); X060 should pick the worker
  count from the measured load (or cap at 4-5 for the placeholder-weight graph).
- Delay position in the channel chain and `GRP` send semantics are [I] in signal-flow.md; both fit the current
  slots/taps (X031 / X036 decide).
