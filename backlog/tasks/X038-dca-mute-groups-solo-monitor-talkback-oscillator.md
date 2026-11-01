---
id: X038
title: DCA, mute groups, solo/monitor, talkback, oscillator
stage: S3
status: done
owner: agent-X038
depends: [X036]
branch: task/X038
---

## Goal
8 DCAs, 6 mute groups, solo bus (PFL/AFL, dim, mono, solo delay, exclusive), control room / phones outs, talkback A/B routing, oscillator (sine/pink/white) to destinations.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Behaviour tests per feature

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X022): add default route cr -> "default" once CR/phones exist; extend x32-hostio router.rs tap->port map for CR/phones.
- 2026-11-01 coordinator (from X023, docs/research/routing.md): add monitor L/R and talkback injection as routing sources; single source of truth for effective mute (DCA/mute groups) shared with +M taps (routing table currently recomputes mute from store).
- 2026-11-01 coordinator (from X03A, engine.md contract): add DCA/mute-group composer in the param dispatcher like send groups.
- 2026-11-01 coordinator (from X031-X032): key solo routing: GateBlock::key_signal() exists.
- 2026-11-01 coordinator (from milestones): milestone checklist listens on local/15-16 because cr is silent until X038 lands.
- 2026-11-01 coordinator: (from X036) extend mix::MuteState (DCA faders + mute groups already there) — no second mute calc; (from X039) fill out::MON and misc::OSC meter cells; RTA monitor source currently reads main LR post until monitor bus exists; /config/mono/link not modelled.
- 2026-11-01 agent-X038: started in .claude/worktrees/x038. Plan: new graph nodes `gen` (L0: oscillator + talkback
  A/B, injected into bus / LR / M/C / matrix send sums as extra send inputs) and `monitor` (after the matrices:
  solo bus PFL/AFL/key + monitor source -> mono / dim / level / delay -> monitor L/R = `cr` and `phones`); the
  output router moves one level down and gains `Source::Monitor`. Control: `mix::monitor::MonitorLogic` inside
  `MixLogic` (new `MixField::Mon(..)` bindings: /-stat/solosw, /config/solo, /-stat/keysolo, /config/talk,
  /-stat/talk, /config/osc, /-stat/osc), DCA solo from `MuteState` DCA bits; exclusive solo / clearsolo /
  follow-sel in x32-proto `Service` (store-level, so X32-Edit sees the switches). Key solo: new
  `StripBlock::key_signal` + input-strip `tap::KEY` output.
- 2026-11-01 agent-X038: done, `status: review` (branch task/X038, main merged at the X03B automixer: conflicts in
  topology.rs / strip.rs / mix/mod.rs / console_map.rs / Cargo.toml / engine.md resolved keeping both).
  **DCA / mute groups** (verified X036): 8 DCA faders (product of assigned DCAs on POST) and mutes, 6 mute groups,
  one `MuteState::muted` shared by the composer and the routing `+M` taps; X038 adds DCA *solo* from the same
  `MuteState::dca` bits (no second mute computation). Re-tested against `+M` taps with solo (below).
  **What**:
  - `mix/generator.rs` (new): `GenNode` (graph L0): oscillator sine (f1/f2, phase-continuous) / pink (Kellet) /
    white, noise at the sine's RMS [I]; talkback A/B from the INT/EXT mic; gains ramp per block, type / source
    switches crossfade. Outputs injected as the last send inputs of every bus (3), main LR (3 x L/R), M/C (3),
    matrix (osc) (`Topology::{bus,main,mc}_gen_send`, `mtx_osc_send`).
  - `mix/monitor.rs` (new): `MonitorNode` (L5, beside the output router: no extra barrier) = 436-input ramped sum
    (72 strips x PFL L/R, AFL L/R, KEY L/R + aux in 5-8) -> mono blend -> level x dim -> 500 ms delay (crossfaded)
    -> monitor L/R. `MonitorLogic` (inside `MixLogic`, new `MixField::Mon(MonField)`): solo switches 01-80
    (ch/aux/fxrtn chmode, bus/mtx/LR/MC busmode, DCA members dcamode), key solo, dimpfl, source (OFF, LR, LR+C,
    LRPFL, LRAFL, AUX56, AUX78) x sourcetrim when nothing is soloed, dim (also while a talkback with dim talks),
    mono, level, delay; oscillator level/on/freq/type/dest (0-15 bus, 16 L, 17 R, 18 L+R, 19 M/C, 20-25 mtx);
    talkback enable/source/level/dim/destmap (bus 1-16, LR, M/C) + `/-stat/talk/A|B`. Change-only emission
    from a fixed shadow; zero RT allocation.
  - `strip.rs`: `StripBlock::key_signal` (default None) + `StripChain::block`; input strips output `tap::KEY`
    (x32-blocks `GateBlock` implements it with its filtered key; silent while the gate is off).
  - `topology.rs`: `gen` + `monitor` nodes, `Source::Monitor`, `EXT_MONITOR` (output-patch Monitor L/R read one
    block late; bridge / meters / RTA read the node directly). Levels stay 6.
  - `console_map.rs`: binds `/-stat/solosw/01..80`, `/-stat/keysolo`, `/config/solo/*` (not exclusive /
    followsel / followsolo / masterctrl / mute), `/config/talk[/A|B]/*` (not latch), `/-stat/talk/A|B`,
    `/config/osc/*`, `/-stat/osc/on`.
  - routing `table.rs`: Monitor L/R output sources (74/75, `AUX/CR`, user-out 207/208) resolve to the monitor.
  - `meters.rs`: `out::MON` = monitor L/R, `misc::OSC` = oscillator. `rta.rs`: source 72 = monitor node.
  - x32-hostio `router.rs`: `cr` / `phones` -> monitor L/R (same signal [I]: phones knob is hardware).
  - x32-proto `service.rs`: exclusive solo (last wins), sel follows solo (`/-stat/selidx`), solo follows sel (while
    soloing), `/-action/clearsolo`; store-side so X32-Edit sees the switches.
  - x32-sim: no `hostio.toml` -> built-in `cr -> "default" 1/2` (`HostIoSetting::Builtin`, `--no-hostio` still off).
  - Docs: mix/monitor.rs + generator.rs module docs (all [I] choices), engine.md "Solo / monitor" section,
    signal-flow.md 11, routing.md, protocol.md, milestones/v0.2.md.
  **Tests**: `cargo test -p x32-engine --test monitor` (source modes + trim; PFL/AFL/two solos/bus/LR/DCA solo,
  dimpfl; DCA mute / mute group / mix-on vs `PRE+M` output and AFL solo (PFL keeps passing); dim / mono / level /
  10 ms delay = 480 samples; talkback A to bus 1+3+M/C with monitor dim, B to LR without dim, INT mic, disable;
  oscillator -20 dBFS peak, f1 1k00 = 1002.4 Hz / f2 100 Hz period, dest L+R / matrix 3, pink/white RMS, OSC
  meter, off; key solo; click-free solo / mode / mono / dim transitions (max step < 1.25x the signals' own);
  aux out = Monitor L/R incl. invert + MON meters), `--test alloc_monitor` (0 allocations, 3000 cycles of bursts
  over every monitor field + Rivers recall + reset), `mix::{monitor,generator}::tests`, topology / RTA unit
  tests updated, x32-proto `exclusive_solo_follow_and_clear`, x32-hostio `feeds_card_outs_into_a_bridge` (cr.L
  carries ch 31 PFL), x32-sim `initial_hostio_prefers_flag_then_state_dir` (built-in route).
  `make check` and `make check-full` pass; clippy clean for linux-gnu / windows-msvc too. Known flake seen once
  under load avg ~20: `milestone_v0_2` one block of zeros (X064's list), passes on rerun.
  Gotcha: a first version put the monitor one level *before* the output router (7 levels); under load the debug
  daemon test `audio::tests::driver_session_reconfigures_host_outputs_live` then failed ~50 % (main 0/6) - fixed
  by running the monitor beside the output router.
  **Bench** (`cargo bench -p x32-engine --bench monitor`, serial, M-series, loaded machine): monitor node 0.40 us
  (source) / 0.46 us (10 solos + mono + dim + 250 ms delay), generator 0.38 us (pink + talk A/B), solo toggle
  through the pipeline 0.36 us, oscillator dest change 0.35 us.
  **Human check** (no GUI driven by the agent): start the daemon without `hostio.toml` (or with
  `cr -> "<your headphones>" 1/2`), load Rivers.scn, play the DAW into card 1-32; in X32-Edit press SOLO on a
  channel: only that channel is heard on the headphones (PFL, Rivers chmode PFL); release: the monitor source
  (Rivers: LRPFL = main LR pre-fader) returns without a click. Then: MONITOR page DIM / MONO / level; solo a DCA
  (members heard); set Exclusive and press two solos (first one releases); TALK A with the talkback ext input fed
  (`Console::input_mut`, no physical mic yet) reaches bus 1-12 (Rivers destmap); oscillator on (Rivers: -26.5 dB
  pink to dest 18 = L+R) is audible in the main mix / on the monitor.
  **Proposed follow-ups**: (1) hardware check of the [I] choices (PFL mono at unity, dimpfl, `LR` vs `LRAFL`,
  AUX56 raw vs strip, key solo with gate off, noise levels, osc/talk sum vs replace, talkback compressor);
  (2) `/config/solo/{mute,masterctrl}` and talkback `latch` semantics; (3) solo of a stereo-linked pair / bus pair
  as stereo PFL; (4) a real talkback mic input on the host side (CoreAudio input -> `Phys::Talkback`);
  (5) DCA solo LED / `/-stat/solo` per DCA and `/-stat/solosw` echo of DCA-member solos (console UI state).
- 2026-11-01 agent-X038: merged main again (X037 bus/matrix partner sums, X057 midi). Conflicts: console_map.rs
  module table (kept X037's link/delay rows + the X038 monitor row), engine.md (X037 re-run table, then the X038
  section). Semantic fix: `MixLogic::flush` now runs the monitor composer inside X037's `out` wrapper, so the
  generator injection gains on linked bus / matrix pairs are mirrored to the partner's `PAIR_SEND` sum too (the
  partner sum reads the same inputs, generator inputs included). `make check` and `make check-full` pass. Status
  stays review.
- 2026-11-01 coordinator: merged after re-merge (make check passes). Human solo check -> HUMAN-ACTIONS #3 (v0.3 checklist).
