# X32 engine: RT host, scheduler and graph skeleton (X021)

Status: implemented in `crates/x32-engine` (topology, strip, params, console) and `apps/x32-sim` (driver /
dummy-clock loops). Signal-flow facts come from `docs/research/signal-flow.md` (X004); the RT core is forked from
wing-simulator @ 957b406.

## Threads and clocking

```
 HAL driver IO thread (coreaudiod) --shm ring /x32sim.audio.v1 + os_sync wake--> x32-audio-rt (daemon)
   x32-audio-rt: heartbeat -> DaemonLink::wait -> for each complete 64-frame block: card in 1-32 ->
                 Console::cycle -> card out 1-32 -> commit     (time-constraint policy, work-interval member)
   Console::cycle = ParamPipeline::apply -> Engine::process_cycle (driver thread + N workers) -> card out ->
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

X060: the daemon runs the scheduler with the **adaptive worker count** (`Engine::set_adaptive_workers`): every 64
cycles the driver computes the level-schedule bound from the same node costs and lets only as many workers take
part as keep it within 1.25x of the all-workers bound or under 5 % of the period; the others park on their own
futex word. `--workers` is the pool size. The work-interval deadline is capped at 2.5 ms
(`x32_sim::workgroup::interval_deadline_ns`). Measurements and the xrun analysis: `docs/perf.md`.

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
- `StripChain::set_order` / `sync_order` (X035): after every commit the chain re-derives its order from the Dyn
  and Insert slots' `StripBlock::post_eq` (`x32_order`: Input, Gate, [Insert PRE], [Dyn PRE], EQ, [Dyn POST],
  [Insert POST]); a block moving across the EQ rescales the EQ's filter state by its `current_gain` (step-free).
  The real blocks are assembled by `x32_blocks::assembly::ConsoleBlocks` (slot adapters translate the
  `console_map::layout` numbering; see that module's docs).
- `strip::FaderPan` / `SendSum`: apply the gains of the X036 mix composer (`mix::MixLogic`, next sections),
  ramped across one block.
- Parameters: `Processor::set_param(&ParamMsg)` / `Processor::telemetry` (Wing signatures restored), block numbers
  in `strip::block` (0 = node mix params, 1 + slot = slot block), parameter numbers in `strip::param` and
  `params::console_map::layout`. The store-driven pipeline is X03A (next section).
- Routing (X023, `docs/research/routing.md`): `routing::InputRouter` (new level 0, ch/aux strips move to level 1)
  and `routing::OutputRouter` (replaces the placeholder `OutputPatch`) run tables handed over with `swap.rs`.

## Parameter pipeline (X03A)

Forked from wing-engine `params/{map,pipeline,telemetry}.rs` and `FaderGain` / `ModelSlot` from `params/strip.rs`
@ 957b406, ported onto x32-model (`ParamStore`, `RtConsumer`, `Change::def`). Module docs: `crates/x32-engine/src/
params/mod.rs`.

```
 X32-Edit OSC / scene recall --ParamStore::set*/apply_line--> one AtomicI32 step per param + coalescing queue
   (control threads)                                          (each ParamId queued at most once: cannot overflow)
 RT driver thread, before each cycle: ParamPipeline::apply
   pop <= budget changes (param id, active def index, raw step)
   node_map[ParamId] (dense, 16,846 x u32) -> binding (graph node, block, kind)
   raw step -> f32 through tables precomputed off-RT (tapers, exp, numeric enum tokens, dB->gain, pan /100, ...)
   kinds: plain -> Set{block,param,value}; FX type -> Model + full par set; FX par -> mirror + Set if def matches;
          mix field (X036) -> MixLogic::set (state + dirty strip); after the pops MixLogic::flush emits the
          changed FADER / MUTE / PAN_L / PAN_R / SEND+input gains of the dirty strips
   then <= direct_budget direct-lane messages (ParamSender: engine-internal, tests)
   one Commit per touched node
 after the cycle: publish_telemetry -> TelemetryRx (SPSC ring, drop + count when full)
```

`Console::attach_store(&store)` binds `console_map::bind_console(&topology)`, takes the RT consumer and pushes the whole
store (`sync_all`). Without a store the console runs on the direct lane only (as X021).

### Contract for DSP blocks (X031-X037, X040)

- `StripBlock::set_param(param, value)` / `set_model(model)` / `commit()` run on the RT driver thread between
  cycles (never concurrently with `process`): no allocation, locks, syscalls or logging.
- `value` is the engineering value: floats in dB / Hz / ms / % / Q exactly as X32-Edit's `Cparam::getFloat`, ints as
  numbers, enums whose tokens are all numbers as that number (dyn ratio 1.1..100, low-cut slope 12/18/24, knee), other
  enums as their index, 0/1 for ON/OFF. The store already clamped/quantised it.
- Parameter numbers per slot: `params::console_map::layout::{input, gate, dynamics, eq, insert}` (field name ->
  number; a strip type without a field never receives it). FX effects (block `FX_EFFECT`): `Model { model: FX type
  number }` (index into `Schema::fx_types`, independent of the slot 1-4 / 5-8 enum lists), then `Set { param:
  TARGET_BASE + k }` for every used `/fx/N/par/k+1` of that type in the same cycle; positions beyond the type's
  parameter count are never sent.
- Several `Set`s may arrive per cycle, then exactly one `commit()` per touched node: accumulate in `set_param`,
  recompute coefficients once in `commit`, smooth what is audible (x32-dsp `smooth`, `params::strip::FaderGain`).
- FX hosts: `params::strip::ModelSlot` (an `StripBlock`) preallocates one `RtModel` per FX type and crossfades type
  changes over 5 ms (reverse-on-reselect, deferral during a fade); wrapper params 0/1/2 = on / mix % / gain dB.
- Telemetry: push `(block, kind, value)` from `StripBlock::telemetry`, kinds `GAIN_REDUCTION_DB`, `GATE_STATE` (gate
  gain 0..1), `DYN_KEY_DB`, `TAP_PEAK`; polled every `telemetry_every` cycles (16 = 47 Hz) for every strip and FX node.

### Smoothing

The strip skeleton ramps the fader/mute gain, the pan gains and every send-sum gain linearly across the block after a
change (`SendSum::run_ramped`, `StripNode`; `params::strip::BlockGain` is the same law as a helper). A recall therefore
never produces a step: Rivers' worst per-sample move on any monitored output is 1/13 of its total change (chained
gain stages ramping in the same block), against the whole change for a hard switch (`tests/recall.rs`). X036 kept the
ramps and composes the real laws (section "Mix").

### Scene recall and bounded work

Default budget = half the store's parameter count (8,423 changes per cycle), so any recall, even one changing every
parameter, lands within two cycles; Rivers.scn (5,851 changes after the line codec) lands in one. FX type switches
are ordered by the def mirror (module docs). Measurements (`cargo bench -p x32-engine --bench params`, M-series,
placeholder graph, apply only):

| Work per cycle | Time | % of 1333 us |
|---|---|---|
| idle (nothing queued) | 4 ns | 0 |
| 10 fader changes | 0.12 us | 0.01 |
| 100 mixed changes | 0.79 us | 0.06 |
| 512 send levels | 4.4 us | 0.33 |
| FX type switch (Model + par set) | 0.51 us | 0.04 |
| Rivers.scn recall (5,851 changes, 1 cycle) | 50 us | 3.8 |
| back to defaults after Rivers (5,905 changes) | 58 us | 4.3 |

Worst case (every parameter changed) is two cycles of ~8.4k changes, ~85 us each. `tests/alloc_params.rs`: zero
allocations over 3000 console cycles with store bursts (faders, sends with tap changes, block params, FX type
switches), a Rivers recall and a reset, with telemetry.

### Off-RT change consumers

The RT pipeline owns the store's single RT consumer. Control-side consumers (X025: `RoutingControl::refresh` when
`RoutingControl::affects(id)`) register a store hook via `params::watch::ChangeWatch::hook(pred)` (lock-free generation
bump on the setting thread) and poll `ChangeWatch::take()` from their own loop. `ChangeWatch::hook_then(pred, wake)` also wakes the consumer (X025's routing thread: `routing.md`).

### Not bound yet (popped and ignored)

`/config/solo/{exclusive,followsel,followsolo}` (store-side in x32-proto, X038), `/config/tape/autoplay` (no USB
file player), talkback `latch`, `automix` (X03B), routing (`/config/routing`, `/outputs` src/pos,
channel `source`: X023 `RoutingControl`), aux/fx links and the other `linkcfg` fields (parameter mirroring is the
control-side `x32_blocks::assembly::link::LinkMirror`).

## Mix (X036)

`crates/x32-engine/src/mix/` (module docs carry the full rule table). The generic X03A send groups are no longer used
by `console_map`; every mix parameter is a `Kind::Mix` binding into one RT composer:

```
 store change --Kind::Mix--> MixLogic::set(field, decoded value): raw mix state + dirty strip(s)
 end of ParamPipeline::apply's pops: MixLogic::flush -> per dirty strip, fixed-order gain slots, only changed ones:
   strip node  FADER = fader x DCA faders, MUTE = effective mute, PAN_L / PAN_R = pan legs (LR / LCR / balance)
   bus nodes   SEND + bus_send(strip, tap)      (16 sends x 7 taps per input strip)
   main / M-C  SEND + main_send_*, mc_send_*    (st; mono x mlevel x LCR centre)
   matrices    SEND + mtx_send_{bus,main,mc}    (6 sends x 5 taps; main LR 2 channels)
```

- **Laws** (`mix::law`, one constant each for hardware verification): fader / level taper = x32-model's 4-segment
  law -> `10^(dB/20)`; `PAN_LAW` constant power -3 dB (mono strips into LR, send pans into linked pairs);
  `MAIN_BALANCE_LAW` balance (main LR pan, main -> linked matrices); `lcr_gains` constant power between neighbours
  L-C-R; `STEREO_TO_MONO` 0.5 (main LR -> mono matrix); `GRP_USES_LEVEL` false; `SENDS_FOLLOW_MUTE` true.
  Evidence and the hardware check: `mix/law.rs` docs (Rivers stores every linked pair at -100 / +100, which this law
  turns into a unity stereo pair).
- **Linking**: each side of a linked channel / aux / FX return / bus pair stays a mono strip with its own (opposite)
  pan (LinkMirror never mirrors pan); `buslink` / `mtxlink` change only the sends *into* the pair (odd send's
  `on`/`level`/`type`/`pan`, even send ignored; `panFollow` = the source strip's pan). `GRP` into a linked pair =
  post-pan L / R taps at unity, into a mono bus = `POST` at unity.
- **Effective mute** (`mix::mute::MuteState::muted`): `mix/on` OFF | active mute group member | muted DCA member.
  The composer applies it to `POST`, the LR / M/C assigns and every send; `RoutingControl::config` builds the same
  `MuteState` from the store for the `+M` output taps, so both always agree (`tests/mix.rs`
  `rivers_composer_matches_reference_and_routing_mutes`, all 72 strips). DCA faders (product of assigned DCAs) are
  applied too. X038's DCA solo reads the same `MuteState` DCA bits (no second computation).
- **LCR** (`/config/mono/mode` LCR): a strip assigned to LR *and* M/C pans L-C-R, the centre leg x `mlevel`;
  with only one assign the plain LR law / plain `mlevel` apply [I].
- **M/C depends on main LR** (`/config/mono/link`, X065): M/C `FADER` x main LR fader (x DCAs), main LR's mute
  mutes M/C (`MuteState::mc_link`, also in the routing's `+M` taps). **Use Master Fader**
  (`/config/solo/masterctrl`): while a solo is active main LR holds the fader / mute latched at solo start and the
  live main fader / mute scale the monitor level; `/config/solo/mute` mutes the monitor (`mix::monitor` docs).
  **USB recorder trim** (`/config/tape/gainL|gainR`): `OutputRouter::REC_GAIN + 0/1` on the `/outputs/rec` L/R.
- **Output delay**: `/outputs/main/NN/delay/{on,time}` -> `OutputRouter` (`DELAY_ON/DELAY_MS + k`), a 500 ms delay
  line per local XLR out after tap and gain; a time change crossfades old -> new read position over one block.
  X037: the delay follows the output signal (`RoutingTable::delay`): the local XLR out it is patched to and
  every AES50 / card / user-patch copy (`OUT1-8`-style blocks) carry the delayed signal (first one runs the
  line, the others copy it); a local XLR out carrying something else is undelayed.
- **Cost** (`cargo bench -p x32-engine --bench params`, M-series): 32 channel pans 7.4 us, bus-link toggle (48 x 16
  sends re-derived) 9.9 us, DCA mute toggle (all 72 strips) 11.8 us, Rivers.scn recall 47 us in one cycle (3.5 %,
  was 50 us with the send groups). Zero allocations: `tests/alloc_mix.rs` (bursts over every mix field, Rivers
  recall, reset; 3000 cycles).
- **Tests**: `mix::tests` (laws, taper, composer per feature), `tests/mix.rs` against an independent reference of
  the rules (`tests/common/mixref.rs`): Rivers composer output, Rivers bus / main / matrix sums of known DC
  inputs, hand-computed overhead / kick values, pan law + LCR audio, linked bus pan, mute / `+M` / send agreement,
  output delay.

X035 added: `/headamp/NNN/gain` -> the input router (gain on the source external, ramped), `/config/chlink/<pair>` ->
`param::LINK_PAIR` of both channels and `/config/linkcfg/dyn` -> `param::LINK_DYN` of all 32 (fan-out bindings,
`ParamMapBuilder::bind_fanout`). A linked channel runs its chain on `[own, partner source]` (every channel node has its
partner's source as a gain-0 second input) so gate/dyn detect on both sides.

### Output strips (X037)

Bus 1-16, main LR, M/C and matrix 1-6 run the real Dyn + 6-band EQ + Insert slots in the X32 order
(`[Insert PRE] -> [Dyn PRE] -> EQ -> [Dyn POST] -> [Insert POST] -> mute / fader`, chosen from `dyn/pos` and
`insert/pos`), main / M/C / matrix EQs with the crossover types on band 1 / 6 (band 2 / 5 silenced), bus
dynamics keyed by any input strip or bus (`keysrc` 1-64, one block late). Linked bus / matrix pairs
(`buslink`, `mtxlink`) detect their dynamics on both sides: every bus (matrix) node reads the same inputs, so
it recomputes its partner's send sum from the composer-mirrored gains (`param::PAIR_SEND + n`, flag
`param::LINK_PAIR`) and runs `[own, partner]` through its chain (`StripNode::with_partner_sum`); parameters
are mirrored by `LinkMirror`. Matrix "input trim" does not exist on the X32 (`/mtx/NN/preamp` = polarity
only). Tests: `x32-blocks/tests/output_strips.rs`, `no_alloc_output_strips.rs`, `mix::tests`
`bus_and_matrix_partner_sums_and_link_flags`, `tests/output_delay.rs`.

### Automix (X03B)

`mix::automix` (module docs: evidence, law, tap point). Channels 1-8 each own an `Automix` (attached by `topology` with
`StripNode::with_automix`, one shared `AutomixShared` per graph). `/ch/01..08/automix/{group,weight}` -> plain
`param::AUTOMIX_GROUP / AUTOMIX_WEIGHT`, `/config/amixenable/{X,Y}` -> fan-out `param::AUTOMIX_ENABLE + 0/1` to the 8
channels. Per block the member detects its `PRE` signal, publishes its weighted power into the parity slot
`cycle & 1` and shares against the other members' previous-block slot (schedule-independent, no barrier), then
multiplies the ramped gain into `POST` and the pan taps. Telemetry `AUTOMIX_GR_DB` (block = channel) ->
`meters::automix_cell` -> `/meters/16`. Cost 0.68 us per block for all 8 (`cargo bench -p x32-engine --bench automix`).
Tests: `mix::automix::tests` (law), `tests/automix.rs` (console + meters), `tests/alloc_automix.rs` (zero alloc).

### X035 full-scene measurement (`cargo bench -p x32-blocks --bench strip_assembly`)

Real blocks, Rivers.scn + every block active (32 ch: low cut, delay, gate, comp, 4 EQ bands; 16 bus / 6 mtx / main /
M-C: comp + 6 EQ bands), FX Bypass, M-series, % of the 1333 us period:

| scene | serial | 3 workers hot p50 / paced p99 | 5 workers hot p50 / paced p99 | 7 workers hot p50 / paced p99 |
|---|---|---|---|---|
| unlinked | 98.8 us (7.4 %) | 30.4 us / 57.3 us (4.3 %) | 29.6 us / 47.4 us (3.6 %) | 26.4 us / 62.5 us (4.7 %) |
| 16 pairs linked | 106.5 us (8.0 %) | 40.2 us / 62.4 us (4.7 %) | 38.5 us / 51.0 us (3.8 %) | 28.3 us / 59.2 us (4.4 %) |

X037 re-run (same scene; "linked" now also links all 8 bus pairs and 3 matrix pairs, each side recomputing its
partner's send sum and running a stereo chain):

| scene | serial | 3 workers hot p50 / paced p99 | 5 workers hot p50 / paced p99 | 7 workers hot p50 / paced p99 |
|---|---|---|---|---|
| unlinked | 92.0 us (6.9 %) | 35.3 us / 57.5 us (4.3 %) | 28.5 us / 47.0 us (3.5 %) | 25.2 us / 59.1 us (4.4 %) |
| all pairs linked | 112.8 us (8.5 %) | 42.0 us / 63.8 us (4.8 %) | 33.3 us / 53.4 us (4.0 %) | 28.6 us / 57.4 us (4.3 %) |

## Solo / monitor / talkback / oscillator (X038)

`crates/x32-engine/src/mix/{monitor,generator}.rs` (module docs carry the rule table). Two graph nodes:

```
 L0  gen: oscillator (sine f1/f2, pink, white) + talkback A / B (mic INT/EXT)   -> 3 outputs
     injected as the LAST send inputs of every bus (3), main LR (3 x L/R), M/C (3), matrix (osc only)
 L5  monitor (beside the output router): 72 strips x {PFL L/R, AFL L/R, KEY L/R} + aux in 5-8 = 436 inputs
     sum (ramped gains) -> mono blend -> level x dim (ramped) -> delay (500 ms, crossfaded) -> monitor L/R
```

- **Composer**: `MonitorLogic` lives inside `MixLogic` (`MixField::Mon(MonField)` bindings for `/-stat/solosw/01..80`,
  `/-stat/keysolo`, `/config/solo/*`, `/config/talk[/A|B]/*`, `/-stat/talk/A|B`, `/config/osc/*`, `/-stat/osc/on`)
  and emits, change-only from a fixed shadow, the 436 monitor gains, monitor level / dim / mono / delay, the
  generator gains and every injection send gain (destinations). DCA solo uses `MuteState::dca`.
- **Taps**: input strips gained a `tap::KEY` output (`StripBlock::key_signal`, the gate's filtered key) for key
  solo; AFL = post-fader post-pan (`L` / `R`), PFL = `PRE` (mono to both sides).
- **No extra level**: the monitor runs beside the output router (both read level 4); the output patch's Monitor
  L/R read it one block late through two externals (`EXT_MONITOR`), the host bridge / meters / RTA directly.
  (A first version put it one level before the output router: the extra barrier made a loaded debug daemon test
  miss deadlines.)
- **Switch bookkeeping** (exclusive solo, sel follows solo / solo follows sel, `/-action/clearsolo`) is store-side
  in `x32_proto::Service` so X32-Edit sees the switches.
- **Cost** (`cargo bench -p x32-engine --bench monitor`, serial, M-series): monitor node 0.40 us (source only) /
  0.46 us (10 solos, mono, dim, 250 ms delay); generator 0.38 us (pink + talk A/B); one solo toggle through the
  pipeline 0.36 us; an oscillator destination change 0.35 us. Zero allocations: `tests/alloc_monitor.rs`.
- **Tests**: `mix::monitor::tests`, `mix::generator::tests`, `tests/monitor.rs` (source, PFL/AFL/bus/LR/DCA solo,
  dimpfl, mute / `+M` agreement, dim / mono / level / delay, talkback destinations + dim, oscillator level /
  frequency / type / destination + meter, key solo, click-free transitions, output patch + MON meters),
  x32-proto `exclusive_solo_follow_and_clear`, x32-hostio `feeds_card_outs_into_a_bridge` (`cr` audio).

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

- Done in X060 (`docs/perf.md`): the worst-case full scene with 8 FX runs at paced p99 6 % of the 48 kHz / 64
  cycle (17.6 % serial); the worker count follows the measured load (adaptive, above).
- Delay position in the channel chain is [I] in signal-flow.md (X031 decided). `GRP` send semantics: X036 chose
  unity post-fader (post-pan into linked pairs), `mix::law::GRP_USES_LEVEL` [I].
