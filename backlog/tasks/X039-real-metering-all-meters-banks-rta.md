---
id: X039
title: Real metering (all /meters banks + RTA)
stage: S3
status: done
owner: agent-X039
depends: [X013, X035]
branch: task/X039
---

## Goal
Lock-free publication of pre/post meters, GR, gate state, bus/matrix/main meters, RTA (/meters/15), FX meters.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] X32-Edit meters reflect audio (human check below; agents cannot drive the GUI)
- [x] No RT allocation (`crates/x32-engine/tests/alloc_console.rs`, now with a moving RTA source and FX sends)
- [x] RTA band accuracy (sine at band centres) and pink-noise flatness tests
- [x] Bank layout tests updated; loopback meter tests in dummy-clock mode; bench

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): fork wing-engine meters.rs (LevelBank) and the RTA ring.
- 2026-11-01 coordinator (from X035, engine.md + assembly/): gate-state telemetry not pushed (would overwrite gate GR cell): give gate state its own meter cell if a bank needs it.
- 2026-11-01 agent-X039: started (worktree .claude/worktrees/x039, branch task/X039).
- 2026-11-01 agent-X039: done, `status: review`. Design:
  - **RTA source encoding** (static RE of X32-Edit 4.4.1 arm64: `RtaModule::setrtasource` 0x100383054,
    `ChannelEq::setrtasource` 0x1004581e8, `Cfxgeq::setRtaSource` 0x1003a52b8): X32-Edit computes
    `/-stat/rtasource` = `s + 98 * post` itself and sends `/-action/setrtasrc <v>`. `s` 0..71 strips (selidx
    order), 72 monitor, 74 + 2k + side GEQ slot k, 90 + k stereo GEQ; `/-prefs/rta/source` 0 = selected, 1 =
    monitor (default), 2..73 = strip - 2, -1 = keep; options bit 5 = solo priority. Written up in protocol.md 7.3.
  - **Engine `crates/x32-engine/src/rta.rs`** (forked from wing-engine rta.rs @ 957b406): `RtaFeed` (selection
    request/latch + lock-free overwrite ring, owned by `LevelBank::rta()`), `RtaPorts` (selection -> port(s);
    strips PRE/POST = `<-EQ`/`EQ->` taps, monitor = main LR POST until X038, GEQ POST = FX output, GEQ PRE has no
    port: the X040 rack pushes it), captured in `PortMeters::capture` (RT: one latch + one block copy),
    `RtaAnalyser` (100 bands, 1/10 octave at `10 kHz * 2^((k-90)/10)` = DOC list 20 Hz..18.66 kHz; two cascaded
    RBJ band-passes per band, bandwidth form; PEAK/RMS; decay = 20 dB per `/-prefs/rta/decay` s [L]),
    `RtaControl` (store glue: `/-action/setrtasrc` -> `/-stat/rtasource`, prefs/selidx/solo changes re-derive it).
  - **Meter cells** (`meters.rs`): strip word `GATE_STATE` (closure 1 - gain; reader takes min with gate GR, so
    gate state no longer overwrites GR); outputs P16 1-16, AES L/R, USB rec L/R, monitor L/R (X038 port);
    misc talkback int/ext, oscillator; FX send L/R measured by `FxNode` (input peak, TAP_PEAK telemetry block 0/1,
    FX telemetry owner `FX_OWNER + slot`); FX-specific words: 4 (`/meters/10`) + 10 (`/meters/14`) per slot [L:
    32 / 80 split over 8 slots]; automix 8 cells (GR dB). `is_latest(cell)` tells readers get vs take.
  - **Interfaces for later tasks**: X040/X041: `StripBlock::fx_meters(&FxMeterWords)` (default no-op; called on
    FX nodes every telemetry poll) and `TelemetryWriter::fx_meter_words(slot)` for inserts; `FxMeterWords::{m10,
    m14, gr_db, send, ret}`; telemetry kinds `FX_METER10/14` (block = slot<<4 | word). X03B: `automix_cell(k)` /
    telemetry `AUTOMIX_GR_DB` (block = channel). X038: `out::MON`, `misc::OSC` cells, RTA source 72 port.
    Gate blocks may push `GATE_STATE` alongside GR.
  - **Proto** (`crates/x32-proto/src/meters.rs`): `BankMeters` reads all new cells (P16/AES/monitor in /4,
    /11, /12, /9 sends, /10, /14, /16 automix, gate state) and runs the RTA analyser on the meter thread only
    while `/meters/15` was requested in the last 2 s (`RTA_IDLE`); `BankMeters::with_store` (daemon,
    `apps/x32-sim/src/osc.rs`) drives selection/detector/decay from the store. `BankMeters` now implements
    `MeterSource` directly (was `FrameSource`).
  - Cost (bench `x32_console_48k_64`, M-class): `meter_capture` 1.37 us/cycle (more ports), `meter_capture_rta`
    1.47 us (= 0.11 % of the 1.333 ms period); analyser (non-RT) 8.4 us per 64 samples (~0.6 % of one core
    while the RTA is subscribed), 0.36 ms per 50 ms tick.
  - Files: crates/x32-engine/src/{rta.rs (new), meters.rs, console.rs, strip.rs (FxNode::new, send peak,
    StripBlock::fx_meters), topology.rs (FxNode::new), lib.rs, params/telemetry.rs}, crates/x32-engine/tests/
    {meters_rta.rs (new), alloc_console.rs}, crates/x32-engine/benches/console.rs, crates/x32-proto/src/meters.rs,
    apps/x32-sim/src/osc.rs, apps/x32-sim/tests/meters_loopback.rs, docs/research/protocol.md.
  - Tests: `rta::tests::*` (band layout = DOC list, sine at band centres 0 dB +-0.3 with neighbour rejection
    [sampled; all 100 bands `#[ignore]` slow], PEAK/RMS levels, pink noise flat +-1.5 dB 3 s [30 s +-1.0 dB from
    band 25 `#[ignore]`], decay, ring, encoding, port table, `RtaControl`), `meters::tests::*` (layout, telemetry
    folding, FX words), `tests/meters_rta.rs` (console RTA capture, FX sends/words, gate state, automix),
    `alloc_console` (zero alloc), proto `bank_meters_read_x039_cells`, `bank_meters_rta_from_feed`, loopback
    `rta_follows_setrtasrc` (x32-sim `--dummy-clock`, ephemeral port: `/-action/setrtasrc 0` -> `/meters/15`
    peaks in band 57 at -20 dB, `/-stat/rtasource` reads 0, /10 /11 /12 /14 sizes). After merging main
    (X055): fmt, clippy and `cargo test --workspace` pass, and the check-full set (`--release --include-ignored`)
    passes. Note: `x32-engine --test deadline` (hot p99) failed once while the machine was at load 12 with
    other builds running; it fails the same way on `main` under that load and passed on the rerun.
  - Human check (X32-Edit 4.4.1, ~3 min): `cargo run --release -p x32-sim -- --dummy-clock --seconds 600
    --no-hostio`, connect X32-Edit to 127.0.0.1, push ch 1 fader up. Open the RTA window (View -> RTA): set its
    source to Ch 01 (or "Selected Ch" with ch 1 selected): a single peak at ~1 kHz around -20 dB should show and
    fall off when the source is changed to a silent channel; switching PRE/POST keeps it (no EQ); the channel EQ
    page RTA overlay of ch 1 shows the same peak. Check the Monitor and Recorder windows open without errors
    (monitor reads silence until X038). Report whether the RTA's bar positions match 1 kHz and whether the
    decay setting looks right.
  - Gaps / proposed follow-ups: monitor bus, oscillator and talkback A/B routing (X038: write `out::MON`,
    `misc::OSC`, re-point RTA source 72); GEQ RTA pre-GEQ input (X040 rack pushes into `LevelBank::rta()` when
    `RtaFeed::active()` is its GEQ selection); real per-FX-type `/meters/10`/`14` word layouts (protocol.md 12.6,
    needs a console capture) and models implementing `fx_meters` (X041); X032 gate could also push `GATE_STATE`;
    RTA peak hold and exact X32 decay law unknown (live capture); `DYN_KEY_DB` still unused by any bank.
- 2026-11-01 coordinator: merged (make check passes).
