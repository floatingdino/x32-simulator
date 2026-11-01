---
id: X035
title: Channel strip assembly + processing order
stage: S3
status: done
owner: agent-X035
depends: [X031, X032, X033, X034]
branch: task/X035
---

## Goal
Strip with insert pre/post, dyn pos, stereo link behaviour (chlink), aux-in and FX-return strip variants.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Order/tap tests
- [x] Linked pair behaviour test

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): fork ModelSlot/FaderGain from wing-engine params/strip.rs; routing/feedback.rs for key-source loop checks.
- 2026-11-01 coordinator (X004): channel delay position, pre-send tap vs POST insert, pan/LCR laws, GRP send level, oscillator injection are open questions in docs/research/signal-flow.md; VEQ/shelf/cut curve shapes unmeasured -> use X007 curves.
- 2026-11-01 coordinator (from X021, see docs/research/engine.md): implement StripBlock (crates/x32-engine/src/strip.rs; slots Input/Gate/Dyn/Eq/Insert, reorderable); fork wing-engine probe.rs.
- 2026-11-01 coordinator (from X034): dedupe key filter (dynamics.rs local copy vs X031-X032 key.rs); feed external keys via DynBlock::process_keyed; order Dyn slot by position(); set link on linked pairs.
- 2026-11-01 coordinator (from X03A, engine.md contract): map dyn/insert position to StripChain::set_order; ModelSlot/FaderGain/BlockGain available in params/strip.rs.
- 2026-11-01 coordinator (from X031-X032): build InputBlock/GateBlock/DynBlock (+EQ) in the BlockFactory; replace dynamics.rs local key filter with key.rs KeyFilter/KeyBank; linked pairs need a shared gate+dyn detector; control layer sends headamp gain to every strip fed by that headamp (0 dB for card/DAW sources) via input::map_param.
- 2026-11-01 coordinator (from X033): x32_blocks::eq::Eq has no StripBlock impl: add thin adapter (set_param/process 1:1; params 0=on, 1+4*band+{type,f,g,q}); EQ defaults should come from power-on store (X016), not block defaults.
- 2026-11-01 agent-X035: started (worktree .claude/worktrees/x035, branch task/X035); merged main (X013 meters) early.
- 2026-11-01 agent-X035: done -> review. Summary:
  - **Factory** `crates/x32-blocks/src/assembly/mod.rs` (`ConsoleBlocks`, `build_console`): ch 1-32 Input (trim,
    polarity, delay, low cut; key publish) + Gate (key bank) + Dyn (2-ch capacity, key bank) + EQ 4-band + Insert;
    aux in: Input (trim/pol) + EQ4; FX return: Input (key publish only) + EQ4; bus: Input (key publish) + Dyn (key
    bank) + EQ6 + Insert; main LR (stereo) / M/C / mtx: Dyn + EQ6 with crossovers + Insert (mtx Input = polarity).
  - **Adapters** `assembly/slots.rs`: `InputSlot`, `DynSlot`, `EqSlot`, `InsertSlot` translate the
    `console_map::layout` numbers (what the store pipeline sends) to the blocks' own numbers. Real mismatches fixed:
    input layout numbers were off by one (block 0 = headamp), `hpslope` arrives as 12/18/24 (block wants index), dyn
    `ratio` arrives as the ratio value (block wants the RATIOS index), dyn filter params off by one, EQ band base 8 vs
    1. Gate numbering already matched (GateBlock used directly). DynSlot reads `keysrc` from the KeyBank and calls
    `DynBlock::process_keyed`; publishes GR + DYN_KEY_DB telemetry. `InsertRack` trait = X040's routing hook.
  - **Key filter dedupe**: dynamics.rs re-exports `key::KeyFilterType`, `key_filter_coeffs` = `KeyFilterType::coeffs`
    (its per-sample stereo `KeyFilter` wrapper stays, on the shared designs).
  - **Order** (strip.rs): `StripBlock::{post_eq, current_gain, scale_state}` defaults, `x32_order()`,
    `StripChain::sync_order()` called by `StripNode` after every Commit: Input, Gate, [Insert PRE], [Dyn PRE], EQ,
    [Dyn POST], [Insert POST]. Glitch-free: when a block crosses the EQ the EQ's filter state is scaled by its
    current gain (`Eq::scale_state`, exact for a constant gain since the EQ is linear).
  - **Linked pairs**: every ch node gets its odd/even partner's routed source as a gain-0 2nd input
    (topology.rs); `param::LINK_PAIR` / `LINK_DYN` (bound by fan-out from `/config/chlink/<pair>` and
    `/config/linkcfg/dyn`, new `ParamMapBuilder::bind_fanout` + pipeline `Kind::Fanout`) make the node run its chain
    on `[own, partner]` so gate/dyn detect on max(L,R) and apply one gain (identical on both sides). Cost: a linked
    channel runs the partner side too. Parameter mirroring as the console does: `assembly/link.rs` `LinkMirror`
    (store hook, setting thread; linkcfg categories hadly/eq/dyn/fdrmute for ch, everything-but-config/invert/pan/
    insert-sel for aux/fx/bus/mtx; linking copies odd -> even; mirrored sets use ORIGIN_LOCAL).
  - **Headamp gain**: bound `/headamp/NNN/gain` -> `InputRouter` (routing/nodes.rs), applied to the source external
    (local/AES50 = headamp 0..127) with a one-block ramp, so every strip fed by it gets it and card/USB/FX/bus (and
    virtual soundcheck) get 0 dB. Chosen over pushing HEADAMP_GAIN per strip from the control side: no daemon
    wiring, follows routing changes in the same cycle. `InputBlock`'s HEADAMP_GAIN stays 0 dB.
  - **Telemetry**: gate GR + dyn GR reach `Console::set_meters` (verified in tests); no GATE_STATE pushed (GR
    already drives GATE_GR, a second kind would overwrite it).
  - Shared files touched (small): x32-engine strip.rs, topology.rs, graph.rs (`GraphBuilder::block_size`),
    routing/nodes.rs, params/{map,pipeline,console_map}.rs; x32-blocks dynamics.rs, eq.rs (`scale_state`), lib.rs,
    Cargo.toml (bench); docs/research/engine.md.
  - Tests: `crates/x32-blocks/tests/strip_assembly.rs` (DC taps IN/LC, <-EQ, EQ->, PRE, POST for dyn POST and PRE
    against `static_gain_db`; low cut before IN/LC; gate before <-EQ; insert PRE/POST with a test `InsertRack`;
    dyn pos switch step-free on a compressed boosted 60 Hz tone; linked pair (store-driven: unlinked vs linked GR,
    gate opened by partner, GR meters equal, mirrored edit, linkcfg dyn OFF); headamp follows routing; Rivers.scn
    recall end to end with RoutingControl: ch1 headamp+trim at IN/LC, low cut kills DC, EQ at 1 kHz = reference Eq,
    dyn = static law + makeup, ch3 EXP2 gate ~-24 dB, linked ch7/8 identical GR, GR meters),
    `tests/no_alloc_assembly.rs` (0 allocations in 2000 store-driven cycles incl. Rivers recall, link toggles,
    dyn/insert pos flips, keysrc + headamp changes, telemetry/meters), unit tests in slots.rs / link.rs.
    `make check` and `make check-full` pass (after merging main e22b814).
  - **Perf** (`cargo bench -p x32-blocks --bench strip_assembly`, M-series, Rivers + every block active on 32 ch +
    comp/EQ6 on all busses/mtx/main/MC, FX bypass): unlinked serial 98.8 us (7.4 % of 1333 us); 3 workers hot p50
    30.4 us, paced p50 40.5 / p99 57.3 us (4.3 %); 5 workers paced p99 47.4 us (3.6 %); 7 workers hot p50 26.4 us.
    16 pairs linked: serial 106.5 us (8.0 %), 3 workers paced p99 62.4 us (4.7 %), 5 workers 51.0 us (3.8 %).
  - [I] decisions: PRE insert before PRE dyn (open Q4); <-EQ includes dyn PRE (Q3); low cut mirrored under `hadly`;
    linked detection uses this strip's blocks on the partner signal (exact when linkcfg eq/dyn/hadly are ON).
  - Proposed follow-ups: (1) daemon (apps/x32-sim console_host.rs/audio.rs) still builds `Console::placeholder`:
    switch to `x32_blocks::assembly::ConsoleBlocks` and install `LinkMirror` before the store is shared;
    (2) mirror headamp gain of linked pairs (`hadly`) via the routed headamp; (3) bus/mtx linked detection (X037)
    needs the partner's send sum; (4) wing probe.rs fork (debug slot capture) not done; (5) hardware checks (X062):
    insert vs dyn PRE order, <-EQ with dyn PRE, which fields the X32 links outside linkcfg.

- 2026-11-01 coordinator: merged (make check passes). Daemon switch to ConsoleBlocks handed to the milestones agent (X024).
