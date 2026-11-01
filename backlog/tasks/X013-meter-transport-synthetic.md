---
id: X013
title: Meter transport (synthetic)
stage: S1
status: done
owner: agent-X013
depends: [X012]
branch: task/X013
---

## Goal
/meters/0..16 blobs at the right rates/layouts with synthetic values, wired so the engine can later publish real values lock-free.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] X32-Edit meters move with synthetic data (human step below; not verifiable by agents: no GUI)
- [x] Blob layout unit tests per meter bank

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X002): meter banks used by X32-Edit: 0-6, 9-12, 14-16 (layouts in protocol.md §meters; 15/16 are 16-bit packed; 9/10/14 depend on FX type).
- 2026-11-01 coordinator (from X012): implement x32-proto MeterSource and pass via ServiceConfig.meters (ZeroMeters is the stub).
- 2026-11-01 agent-X013: started (worktree .claude/worktrees/x013, branch task/X013).
- 2026-11-01 agent-X013: done, `status: review`. Design:
  - RT side (`crates/x32-engine/src/meters.rs`, forked from wing-engine meters.rs @ 957b406): `LevelBank` = one
    `AtomicU32` (f32 bits) per cell; levels folded with `fetch_max` (peak since last read), GR cells store the latest
    dB. Cell layout is X32-shaped: 72 strips in `/meters/6` order (ch, aux, fxrtn, bus, mtx, LR, M/C) x {IN, PRE L/R,
    POST L/R, gate GR, dyn GR}, input sources (card in 1-32, aux in 1-8), outputs (local 1-16, aux 1-6, card 1-32),
    FX 1-8 send/return L/R. `PortMeters::for_console` peak-meters the strip taps / externals / output patch / FX
    outputs after every cycle (`Console::set_meters`, `Console::end_cycle`); GR comes from `Processor::telemetry`
    (`GAIN_REDUCTION_DB` from block `slot(Gate|Dyn)`), folded on the RT thread by `TelemetryWriter::push` into the
    strip's cells (`ParamQueue::set_meters`, node -> meter strip map). No alloc/locks: covered by
    `tests/alloc_console.rs` (now with metering on). Bench `x32_console_48k_64/meter_capture`: ~1.5 us per cycle
    (0.1 % of the 1.333 ms period). Peak only, no RMS: X32 meter words are single linear levels.
  - Network side (`crates/x32-proto/src/meters.rs`; x32-proto now depends on x32-engine): `MeterFrame` (all meter
    values in protocol units) + `encode(frame, N, args)` for every `/meters/0..16` (word order in the module doc;
    15/16 packed LE int16; GR as gain 1.0 = none). Sources: `BankMeters` (reads the bank at most every 10 ms,
    peak-hold + 20 dB/s decay, GR -> gain), `SyntheticMeters` (moving values in every slot incl. gate open/close,
    GR, RTA, automix, FX-specific words), `ZeroMeters`. Any `FrameSource` is a `MeterSource`.
  - Daemon: `x32-sim` creates one `LevelBank`, every console (driver sessions and dummy clock) publishes into it
    (`AudioOptions::meters`), the OSC server reads it via `BankMeters`; `--synthetic-meters` switches to
    `SyntheticMeters`. Start-up prints `osc meters: engine levels | synthetic test values`.
  - Choices (also noted in protocol.md 7.3): input strips meter pre-fader (PRE tap), bus/mtx/LR/M/C post-fader;
    `/meters/13` = `/meters/0` input part; `/meters/5` bank b = 0 (X32-Edit's `3 0`) is silent; `/meters/7`/`8` =
    bus/matrix send sums (tap IN).
  - Files: crates/x32-engine/src/{meters.rs (new), console.rs, lib.rs, params/mod.rs, params/telemetry.rs},
    crates/x32-engine/tests/alloc_console.rs, crates/x32-engine/benches/console.rs, crates/x32-proto/{Cargo.toml,
    src/meters.rs, src/lib.rs}, apps/x32-sim/src/{main.rs, osc.rs, audio.rs}, apps/x32-sim/tests/meters_loopback.rs
    (new), docs/research/protocol.md.
  - Tests: `x32-proto` meters: `every_bank_fills_exactly_its_words` (all 17 banks, sizes = x32edit_client.py's
    `4 + 4*METER_WORDS[n]`, every word written, nothing past the end), `float_bank_layouts`, `int16_banks`,
    `bank_meters_read_levels_gr_and_decay`, `synthetic_meters_move`; engine: `meters::tests::*`,
    `console::tests::meters_follow_taps_and_gr_telemetry`, `alloc_console` (zero alloc with metering);
    `apps/x32-sim/tests/meters_loopback.rs`: x32-sim `--dummy-clock` on an ephemeral port, `/batchsubscribe` of
    meters 0/2/4/6/16 -> ch 1-2 = 0.1 (the dummy tone), LR = 0.2, rest silent, gains unity; and
    `--synthetic-meters` blobs non-zero and moving. `make check` passes.
  - Remaining for X039 (real meters): RTA `/meters/15` (FFT of the RTA source, 100 bands) and GEQ-as-RTA; FX
    meters: FX send levels (`fx_word::SEND_*`, FxNode input; not a port today), FX GR and the FX-type-specific
    `/meters/10` and `/14` words (need per-model meter words from X040 models); `/meters/16` automix; monitor /
    talkback / osc (`/meters/11`), recorder (`/12`), P16 / AES / monitor outputs in `/meters/4` (not modelled in the
    graph yet: X023). Gate/dyn GR flow automatically once X032/X034 blocks push `GAIN_REDUCTION_DB` telemetry.
  - Human step: `cargo run --release -p x32-sim -- --dummy-clock --synthetic-meters` (or with the driver), connect
    X32-Edit 4.4.1 (Setup -> Connection -> X32-SIM), check the channel strip meters, main LR, the Meter window pages
    1-4, the selected-channel meter (gate/dyn GR), the RTA window and the Monitor/Recorder windows all move. Then
    without `--synthetic-meters` in `--dummy-clock` mode: only ch 1-2 and main LR should show about -20 dBFS.
  - Proposed follow-ups: report the meter mode in status.json `osc` block; confirm pre/post-fader choices and the
    `/meters/5` b = 0 meaning against a real console capture.
- 2026-11-01 agent-X013: merged main (X03A parameter pipeline, X031/X032 blocks, X023 routing) into task/X013.
  Conflicts in console.rs / params/mod.rs resolved: the stand-in `ParamQueue` is gone, so the meter hook moved to
  `ParamPipeline::set_meters` (params/pipeline.rs; same node -> meter-strip map, `TelemetryWriter.meter` folds
  records on the RT thread in `publish_telemetry`). `Console::set_meters` calls it; meter capture runs in
  `end_cycle` before the bus-feedback copy. `GrTarget::record` now also folds the new `GATE_STATE` kind (gate gain,
  1 = open) into `GATE_GR` as `-20 log10(gain)` dB, so a gate reporting either GR or state drives `/meters/1`,
  `/6` and `/16` gate slots; `DYN_KEY_DB` is not in any X32 meter bank and is ignored (X039 if a key meter is
  needed). The engine meters test now meters the second cycle (X03A fader block ramps). New test
  `crates/x32-blocks/tests/gate_meters.rs`: a real X032 `GateBlock` (GATE, thr -20, range 40) on ch 1 fed -40 dBFS
  reports 40 dB gate GR in the `LevelBank` and ch 1 POST reads -80 dBFS while ch 2 (gate off) reads -40.
  Note: x32-sim still builds placeholder consoles without `attach_store`/real blocks (outside X013); once the
  daemon uses the X031-X034 blocks, their GR shows up in the meters without further wiring. `make check` passes.
- 2026-11-01 coordinator: merged after re-merge (make check passes). Remainder in X039; human X32-Edit meter check in HUMAN-ACTIONS #8.
