---
id: X040
title: FX rack framework (8 slots, send/insert, stereo/dual)
stage: S4
status: done
owner: agent-X040
depends: [X036, X03A]
branch: task/X040
---

## Goal
/fx/N/type, source, par/01..64; slots 1-4 send/return to FX returns, 5-8 insert; insert assignment on ch/bus/main; dual-mono FX; type switching without RT alloc; latency reporting.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Slot routing tests
- [x] Type switch is glitch-free and alloc-free

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): add generic Dual (two mono A/B) and M/S model wrappers (14 X32 types need them); FX 5-8 offer only insert types (verify list vs X32-Edit); tests derive slot latency from the registry max_latency, never hard-code.
- 2026-11-01 coordinator: (from X039) implement StripBlock::fx_meters / TelemetryWriter::fx_meter_words(slot) (FX_METER10/FX_METER14: 4 words/slot on /meters/10, 10 on /14 — guessed); push pre-GEQ RTA signal for GEQ RTA sources 74+2k+side / 90+k.
- 2026-11-01 agent-X040: started in worktree .claude/worktrees/x040 (branch task/X040). Plan: x32-blocks `fx/` (FxModel trait, TypeSpec decoding, Dual/M-S wrappers, registry with max_latency, FxRack with per-half insert ownership, send/return FX node effects, L0 service for type switches and split-stereo inserts, meters/RTA), `models/` family table + GEQ/GEQ2 reference, generic harness, docs/research/fx-framework.md.
- 2026-11-01 agent-X040: done, `status: review`. Design and family checklist: docs/research/fx-framework.md.
  - Files: `crates/x32-blocks/src/fx/{mod,spec,wrap,registry,rack,harness}.rs` (FxModel trait + StubModel, TypeSpec /
    ParamBank typed decoding from the schema, Dual / MidSide + HalfMap, registry with max_latency and DUAL_TYPES,
    8-slot FxRack: FxSlotBlock for FX nodes, FxInsert for Insert slots, per-half ownership, paths Half / Stereo /
    Deferred, level-0 service in the FX 5-8 nodes, fade-based alloc-free type switch, GR telemetry, meter words,
    GEQ RTA push), `models/{mod,geq}.rs` (family table, GEQ + GEQ2 reference), `assembly/{mod,slots}.rs`
    (ConsoleBlocks owns the rack, `build_console_fx`; InsertRack gained `configure` / `process_insert` /
    `latency`), `crates/x32-engine/src/rta.rs` (GEQ RTA sources have no port: the rack is their only producer),
    `apps/x32-sim/src/audio.rs` (daemon attaches the meter bank to the rack), tests `fx_rack.rs`, `fx_harness.rs`,
    `fx_no_alloc.rs`, benches `fx_rack.rs`, `fx_geq.rs` (+ `[[bench]]` blocks).
  - Decisions [I]: inserts win over a send source (FX node silent); stereo type on one mono strip = other input
    silent; stereo type on two different strips (e.g. Rivers LIM on linked bus 13/14) runs deferred, one block late on
    both sides (reported in insert latency); main LR selecting FXnL or FXnR uses both halves (L->L, R->R; a dual type
    = A on L, B on R); linked mono strips' `[own, partner]` audio: only channel 0 is processed (X037 note);
    AUX1-6 inserts pass dry; insert off feeds silence and fades to dry; type switch = fade out (5 ms) -> swap at the
    next level-0 service -> fade in (no two models at once). FX 5-8 nodes must stay at level 0 (asserted in tests).
  - How to test: `cargo test -p x32-blocks --test fx_rack --test fx_harness --test fx_no_alloc`, `cargo test -p
    x32-blocks --lib fx`; `cargo bench -p x32-blocks --bench fx_rack --bench fx_geq`.
  - Results: `make check-full` passes (after merging main incl. X037/X03B/X057). Bench (M-series): GEQ 31 bands
    stereo 9.2 us/block, rack overhead 170-240 ns per path, type switch 1.3 us, console cycle with 8 GEQ slots in use
    53 us serial. Harness mutation check: with the fade shortened to 1 sample the click check fails.
  - Proposed follow-ups: per-slot arena if per-type instance memory grows with reverbs/delays (fx-framework.md 6);
    hardware check of split-stereo insert latency and per-type meter word layouts (X062); X038 may want FX 5-8
    outputs for soloing an inserted FX (currently silent).
- 2026-11-01 agent-X040: merged main (X038 monitor/solo/talkback/oscillator). Conflict only in the `rta.rs` module
  doc: kept X038's monitor-node source 72 and X040's rack-fed GEQ sources (both in code already). `make check`
  passes. X038's note (FX 5-8 outputs for soloing an inserted FX): X038 has no FX-slot solo source yet; feeding one
  needs a monitor/solo input per FX slot plus the rack copying insert output into the FX 5-8 node outputs (one block
  late for slots 1-4). Left as a proposed follow-up. Status stays review.
- 2026-11-01 coordinator: merged (make check passes).
