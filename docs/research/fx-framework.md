# X32 FX rack framework (X040) and how a family adds models

Status: implemented in `crates/x32-blocks/src/fx/` (framework) and `crates/x32-blocks/src/models/` (models, one
module per family). Forked from wing-simulator @ 957b406 (wing-blocks `model.rs`: trait, catalogue-wide stubs,
`max_latency`; wing-engine `fx.rs`: shared slot cells, lowest-id claim ownership, inline inserts; wing-engine
`params/strip.rs` `ModelSlot`: preallocated instances, fade-based type swaps). Facts: signal-flow.md 9,
models.md 6-9, `data/schema/x32.json`; engine contract: engine.md "Contract for DSP blocks".

## 1. Map

| What | Where |
|---|---|
| `FxModel` trait, `StubModel`, fades | `fx/mod.rs` |
| Typed per-type parameters from the schema: `TypeSpec`, `ParamSpec`, `ParamBank` | `fx/spec.rs` |
| `Dual` / `MidSide` wrappers, `HalfMap` / `Route` | `fx/wrap.rs` |
| Registry (`Registry`, `ModelEntry`, `Build`, `Topology`, `DUAL_TYPES`, `owner_task`, `max_latency`) | `fx/registry.rs` |
| The 8-slot rack: `FxRack`, `FxSlotBlock` (FX node effect), `FxInsert` (strip insert handle) | `fx/rack.rs` |
| Generic per-type harness + counting allocator | `fx/harness.rs` |
| Registered models (`MODELS`), one `pub mod` per family | `models/mod.rs` |
| Graphic EQ family GEQ, GEQ2, TEQ, TEQ2 (X040 reference, X041a) and the TruEQ solver thread | `models/geq/mod.rs`, `models/geq/truq.rs` |
| Console wiring: `ConsoleBlocks` owns an `FxRack`; `build_console_fx` | `assembly/mod.rs` |
| Tests | `tests/fx_rack.rs` (live path), `tests/fx_harness.rs`, `tests/fx_no_alloc.rs`, unit tests in each module |
| Benches | `benches/fx_rack.rs` (framework), `benches/fx_geq.rs` (graphic EQ family) |

## 2. The model contract (`FxModel`)

```rust
pub trait FxModel: Send {
    fn load_defaults(&mut self);                 // stage the type's defaults
    fn set_param(&mut self, pos: u16, value: f32); // stage; ignore unknown pos / non-finite
    fn param(&self, pos: u16) -> Option<f32>;    // exactly what was set (round trip)
    fn commit(&mut self);                        // apply staged values, smooth what is audible
    fn reset(&mut self);                         // clear signal state, settle smoothers
    fn process(&mut self, l: &mut [f32], r: &mut [f32]);   // stereo, in place, len <= max_block
    fn process_mono(&mut self, x: &mut [f32]) { .. }       // dual half / mono use (override it)
    fn latency(&self) -> usize { 0 }
    fn max_latency(&self) -> usize { self.latency() }      // the registry's bound
    fn gain_reduction_db(&self) -> f32 { 0.0 }
    fn meter_words(&self, out: &mut [f32]) -> usize { 0 }  // /meters/10 then /meters/14 words
    fn is_stub(&self) -> bool { false }
}
```

* Constructed off the RT thread by the registry builder `fn(fs, max_block) -> Box<dyn FxModel>`: allocate **every**
  buffer there, sized for the parameter extremes (a 3 s delay owns 3 s of line at `fs`). Every method above runs on
  RT threads: no allocation, locks, syscalls, logging.
* Positions are 0-based (`/fx/N/par/01` = 0). Values are engineering units as the pipeline delivers them
  (`x32_engine::params::values::eng_value`): floats in their unit, numeric-token enums as the number, other enums as
  the index, ON/OFF 0/1. `TypeSpec` lists them (section 3); never re-derive ranges by hand.
* `set_param` stages, `commit` applies once per cycle (several sets may precede one commit). Smooth audible changes
  inside the model (coefficient ramps, `x32_dsp::smooth`); the rack only fades on type switches and insert on/off.
* `reset` must leave the model bit-exact silent on silence and settle smoothers to their targets.
* No global mix/on wrapper exists on the X32: a type's own `Mix`, `On`, `Level` parameters are model parameters.
* Use `ParamBank` (64 staged values + dirty mask) unless the type needs something special: `set_param ->
  bank.set`, `param -> bank.param`, `commit` drains `bank.take_dirty()`.

## 3. Typed parameters (`TypeSpec`)

`TypeSpec::by_token("DLY")` / `by_number(t)` (61 types, built once from the schema): `params[pos]` with `name`,
`def` (kind, taper, steps), `default` (engineering) / `default_raw`, `range()`, `value(raw)`, `values(limit)`
(every step, or `limit` evenly spaced incl. both ends), `is_enum()`, `tokens()`. `allowed_in(slot)` /
`type_index(slot)` give the slot lists (FX 1-4: all 61; FX 5-8: the 34 insert types). Names repeat in dual types
(`GEQ2` has `20` twice): address by position, use `pos(name)` only for unique names.

## 4. Topologies and the wrappers

| Topology | Types | Built as | In the rack |
|---|---|---|---|
| stereo | everything not below, incl. `PIT2` (two voices from one stereo input) | `Build::Stereo(builder)` | one instance |
| dual | `SUB GEQ2 TEQ2 DES2 P1A2 PQ5S WAVD CMB2 FAC2 LEC2 ULC2 ENH2 EXC2 SON AMP2 DRV2` (`registry::DUAL_TYPES`) | `Build::Dual { half, map }` | two half instances, each runnable on a different strip |
| M/S | `FAC1M` | `Build::Stereo(|fs, b| Box::new(MidSide::new(spec, m, s, map)))` | one instance (stereo-coupled) |

* `HalfMap::Split(n)`: positions `0..n` -> half A `0..n`, `n..2n` -> half B `0..n` (GEQ2 `Split(32)`, SUB `Split(5)`,
  FAC2 `Split(7)`, ...). `HalfMap::Table(&[Route])` for interleaved layouts (`DES2`: `LowA HighA LowB HighB MaleA
  MaleB`) and shared switches (`Route::Both`, e.g. `FAC1M` `On`). The registry test checks the map covers every
  position.
* A half's own positions are the stereo sibling's (GEQ2 half = GEQ's 32 positions), so the half builder is usually the
  stereo model built for one channel (`Geq::new("GEQ2", fs, 1)`), with `process_mono` overridden.
* `Dual` is the same pair as one stereo model (harness, offline renders); the rack instead holds the halves in
  separate cells. `dual_meter_words` splits each bank between the halves (`/meters/10` 0-1 A, 2-3 B; `/14` 0-4 A,
  5-9 B) [L: per-type meter layouts are an open question, protocol.md 12.6].
* `MidSide`: `M = (L+R)/2`, `S = (L-R)/2`, A on M, B on S, `L = M+S`, `R = M-S` (identity when both pass).

## 5. Registry, stubs, latency

* `models/mod.rs` holds `pub static MODELS: &[ModelEntry]`. Each family adds **one `pub mod <family>;` line and one
  registration line per model** (and its own `[[bench]]` block in `crates/x32-blocks/Cargo.toml`) so parallel merges
  stay additive (backlog/README.md; `tools/merge-union.py` resolves them).
* Every type without an entry is a `StubModel`: stores its parameters (scenes, round trip, harness), passes audio.
  `owner_task(token)` names the family task.
* **Latency rule**: tests never hard-code an FX latency. `Registry::max_latency(t, fs, block)` is the bound of a
  type, `Registry::slot_max_latency(slot, ..)` of a slot, `FxRack::max_latency(k)` the bound of the instances a rack
  slot holds, `FxRack::slot_latency(k)` / `strip_latency(strip)` what runs now (a deferred insert adds one block).
  X32 does not report FX latency and strips are not latency-aligned (signal-flow.md 9 [I]).

## 6. The rack

### Slots, sources, returns

8 true-stereo slots. `/fx/N/type` -> `Model { model: type number }` on FX node N (block `FX_EFFECT`) ->
`FxRack::select`; `/fx/N/par/NN` -> `set_target`; `Commit` -> `commit`. FX 1-4 nodes (level 4) read
`/fx/N/source/{l,r}` (`MIX1-16`, `M/C`; `INS` = silence; bound by X03A) and run the slot (`SlotMode::Send`); their
outputs reach `fxrtn` 1L..4R one block later (engine.md). FX 5-8 nodes (level 0, no inputs) output silence and
*service* the rack (below). A type the slot does not offer is rejected (`FxRack::rejected`); the store already maps
each slot's enum list (`/fx/5 HALL` is not a valid line).

### Inserts and ownership

`/{ch,bus,main/st,main/m,mtx}/NN/insert {on, pos, sel}`: the Insert slot (X035 `InsertSlot`) calls
`InsertRack::configure(on, sel)` after each commit (driver thread) and `process_insert(on, sel, ..)` every block.
`FxInsert` claims the selected half (`sel` 1 = FX1L .. 16 = FX8R; the main LR claims both halves of the slot,
L -> L, R -> R [I]); `AUX1-6` pass dry (no external loop modelled [I]). A half's owner is its claiming insert with
the lowest id (ch 1-32, bus 1-16, LR, M/C, mtx 1-6), independent of load order; other claimants pass dry
(`FxRack::owner` answers `/-insert`). Any claim makes the slot an insert (`SlotMode::Insert`, FX node silent):
inserts win over a send source [I]. Insert on/off fades dry <-> wet over `XFADE_S` (5 ms); an off insert feeds the
slot silence [I].

| type | owners | path (`rack::Path`) | added latency |
|---|---|---|---|
| dual | any | `Half`: each half's instance inline in its owner | model |
| stereo / M-S | the main LR (both halves) | `Stereo`: inline | model |
| stereo / M-S | one mono strip, one half | `Stereo`: inline, other input silent, other output dropped [I] | model |
| stereo / M-S | two different strips | `Deferred`: owners feed / read buffers, the model runs once per cycle at level 0 | model + 1 block, both sides |

The deferred path exists because strips are mono nodes running in parallel: two strips of one level cannot see each
other's insert signal in the same block, while a stereo-coupled model (LIM, FAC, reverbs) needs both. Both sides are
delayed equally (a linked pair stays aligned). `Rivers.scn` uses it: LIM on bus 13/14 (FX8L/R); its dual types
(FAC2, DES2, LEC2 on channel / matrix pairs) run inline.

### Phases (why no locks)

Wing's `SlotCell` discipline, per half: driver thread between cycles = parameters, claims, telemetry; level 0 = the
service (FX node `4 + k` services slots `k` and `4 + k`: completes a pending type switch, re-plans owners / paths,
runs deferred models); levels 1-4 = each half cell only by its planned owner, the stereo cell only by its planned
stereo owner or (send mode) the FX node. The plan changes only at level 0; level barriers order everything. **The
FX 5-8 nodes must stay at level 0** (topology test and `tests/fx_rack.rs` assert it).

### Type switches

Preallocation: each slot builds one instance per type it offers (two halves for dual types) at construction
(`FxRack::new`; `FxRack::with_filter` for light test racks); nothing is allocated afterwards (`tests/fx_no_alloc.rs`:
3000 console cycles with type, parameter, claim and RTA-source bursts). `select(t)` stages `t`'s defaults and routes
the following parameters to it immediately; the running type fades out (inserts to dry, sends to silence), the
service swaps `t` in (state cleared) and it fades in. Re-selecting the running type reverses the fade; a third type
waits for the fade; a stuck fade completes after 64 blocks. Two models never run at once, so the switch costs no
extra CPU; the price is ~10 ms of dry (inserts) or silence (sends) instead of a crossfade between models [choice:
switching is rare; X32 itself mutes the slot on a type change, unverified].

Memory: one instance per (slot, offered type). Stubs are ~300 bytes; real models carry their worst-case buffers in
every slot that offers them (delays/reverbs only in FX 1-4). **Per-slot arena (X041b, `fx/pool.rs`)**: models with
large buffers report `FxModel::arena_len()` and keep them in an `ArenaStorage`; `FxRack::with_filter` creates one
`SlotArena` per slot sized for the largest stereo instance and `attach_arena`s it to every stereo instance that
asks (dual halves and `Dual` / `MidSide` parts never: they run concurrently). Sound because a slot runs one type
at a time and swaps after a complete fade-out (one arena suffices, no second one for the fade); `ArenaStorage::claim`
tells a model the arena changed hands, and it clears its state (the reverbs `reset`). Adopting it: `arena_len ->
store.len()`, `attach_arena -> store.attach(a)`, `if store.claim() { reset }` then `store.slice()` in `process`.
The six reverbs need 0.26-0.92 MB each at 48 kHz: 0.92 MB per FX 1-4 slot instead of 4.06 MB. X041d's delays
(`DLY`, `3TAP`, `4TAP`) keep their lines in the arena too since X060 (3.5 MB each at 48 kHz; before,
the three types carried 12.6 MB of their own per FX 1-4 slot).

### Meters, gain reduction, RTA

The FX node's telemetry (driver thread, every `telemetry_every` cycles) pushes the running model's GR
(`GAIN_REDUCTION_DB`, block `FX_EFFECT`, max of both sides) and writes the slot's meter words: the model's
`meter_words`, else the GR per side as gains in `/meters/10` words 0/1 (1.0 = none); for inserts also the send /
return peaks the owners measured (`/meters/9`). With `FxRack::attach_meters(bank)` (the daemon does it,
`build_console_fx`) the rack is the only producer of the GEQ RTA sources (`74 + 2k + side` = half, `90 + k` = stereo;
PRE = model input, POST = output), from whichever path runs the slot; `x32_engine::rta::RtaPorts` maps them to no
port. A stereo selection of a dual type whose halves run on two strips is not fed (each half runs on its own thread).

## 7. Adding a model: the family checklist

1. Read the type's row in models.md 7-8 and `TypeSpec::by_token(..)` for positions, ranges and defaults; take the
   Wing starting point from wing-reuse.md 5 (fork, note `Forked from wing-simulator <crate> @ 957b406`).
2. Create `crates/x32-blocks/src/models/<family>.rs` (`//!` doc: parameters, DSP, [I]/[H] assumptions, owner task).
   Implement `FxModel`; allocate in the constructor only; override `process_mono` for halves; implement `latency` /
   `max_latency` honestly (look-ahead, linear phase), `gain_reduction_db` and `meter_words` where meaningful.
3. Export `pub const <TOKEN>: ModelEntry` per type: `Build::Stereo(builder)` or `Build::Dual { half, map }` (M/S:
   `Build::Stereo` building a `MidSide`). The topology must match `registry::DUAL_TYPES` (registry test).
4. Add `pub mod <family>;` and one line per entry to `MODELS` in `models/mod.rs`; add `[[bench]] name =
   "fx_<family>"` to `crates/x32-blocks/Cargo.toml` and `benches/fx_<family>.rs` (one block per type at 48 kHz/64).
5. Add `tests/fx_<family>.rs` with the counting allocator and one `check_type` per type (section 8), plus the
   type-specific acceptance tests of models.md 9 (reference curves from reference-curves.md where available).
6. `make check`, then `make check-full` (`tests/fx_harness.rs` stops treating the type as a stub by itself).

## 8. The generic harness (`fx::harness`)

```rust
use x32_blocks::fx::harness::{check_type, CountingAlloc, TypeCase};
#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

#[test]
fn dly_generic() {
    // DLY: Mix (pos 0) at 0 % is bit-exact dry
    check_type(&TypeCase::new("DLY").neutral(&[(0, 0.0)]).budget(20.0));
}
```

`check_type` runs, for the registered implementation of the type (dual types through `Dual`):

| check | function | pass condition |
|---|---|---|
| (a) parameter round trip | `param_round_trip` | defaults read back; every value of every position (up to 64 evenly spaced steps incl. ends) reads back exactly after `set_param` + `commit`; the position after the last is `None` |
| (b) silence / NaN safety | `silence_and_fuzz` | 200 blocks of silence: `|y| < 1e-5`, no subnormals; 600 blocks of full-scale noise with a random parameter change per block: finite, `|y| < 1e3`; then silence again: finite, no subnormals |
| (c) bit-exact dry | `dry_at_neutral` | with `TypeCase::neutral` settings (on top of the defaults) and after `reset`, output == input bit-for-bit (skipped when `neutral` is `None`: pure wet types) |
| (d) A/B independence (dual) | `dual_independence` | B's input or extreme B parameters never change A's output, and vice versa (bit-exact) |
| (e) zero RT allocation | `no_alloc` | 0 allocations over defaults / params / commit / process / process_mono / reset / meters, and in a rack type switch to and from the type with an insert running |
| CPU budget | `cpu_us_per_block` | µs per stereo 64-sample block at the defaults on noise <= `TypeCase::budget` (default `BUDGET_US` = 30 µs, ~2 % of the 1333 µs period; x4 in debug builds) |
| (f) click-free type switch | `click_free_switch` | inserted in a light rack, switch another type -> this type (every parameter at `busy_value`, 3/4 of its range) -> back on a 100 Hz sine at -12 dBFS: no step in the switch window exceeds the steady signals' largest step + the slope of a 2.5 ms crossfade between them + -60 dBFS (`click_excess`) |

Each check has a `*_model(spec, make)` variant taking a builder closure (test a model before registering it);
`harness::tests` proves every check fails a deliberately broken model (quantising round trip, DC, gain, crosstalk)
and that `click_excess` flags a hard switch but not a linear fade; with the rack fade shortened to one sample the GEQ
case fails (mutation check during X040). `drive` / `light_rack` / `switch_partner` are exported for family-specific
rack tests.

## 9. Measurements (M-series, `cargo bench -p x32-blocks --bench fx_rack --bench fx_geq`)

| bench | time per 64-sample block |
|---|---|
| GEQ, 31 bands active, stereo | 9.2 µs (0.69 % of the period) |
| GEQ, all flat (skip path) | 43 ns |
| GEQ2 half, 31 bands, mono | 5.7 µs |
| TEQ, 31 bands, stereo / TEQ2 half, mono (X041a) | 9.3 µs / 5.7 µs |
| TEQ commit (closed form + post, control thread) | 0.7 µs |
| TruEQ solve, solver thread: musical curve / alternating +-15 dB worst case | 22 µs / 0.95 ms |
| rack send path (GEQ, level only) | 194 ns |
| inline insert, stereo type on a mono strip | 240 ns |
| dual halves on two strips (both) | 172 ns |
| deferred stereo over two strips (service + both owners) | 233 ns |
| service of 8 idle slots | 13 ns |
| type switch (select + 64 positions + commit, driver thread) | 1.3 µs |
| console cycle, serial, power-on scene + 8 GEQ/GEQ2 slots in use (send, dual, deferred, main LR) | 53 µs (4 %) |

## 10. Decisions and open points

* [I] inserts win over a send source; a stereo type on one mono strip gets silence on the other input; the main LR
  inserts both halves of the selected slot; an off insert feeds silence; AUX inserts pass dry.
* [I] split stereo inserts run one block late (section 6). Hardware check: insert a stereo LIM on a linked bus pair
  and compare the pair's latency with a dual type (`tools/verify-hardware`, X062).
* [L] meter word layouts per type (protocol.md 12.6); the default writes GR gains to `/meters/10` words 0/1.
* GEQ / GEQ2: constant-Q 1/3-octave bands (WING `hqpeq` divides the `4.32*10^(|g|/40)` argument by `10^(|g|/40)`;
  the X040 model had passed it undivided). TEQ / TEQ2: WING TRU bells (Q 2.069) with internal gains solved off-RT
  on a shared solver thread (`models/geq/truq.rs`). Both [H] for X32 (X041a Log: hardware items).
* Follow-ups: delays (and later pitch / combos) onto the per-slot arena (section 6); X038 (monitor) may want the FX 5-8 outputs for
  solo of an inserted FX (currently silent).
