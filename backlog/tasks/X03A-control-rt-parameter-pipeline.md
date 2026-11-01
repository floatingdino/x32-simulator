---
id: X03A
title: Control->RT parameter pipeline
stage: S3
status: done
owner: agent-X03A
depends: [X010, X021]
branch: task/X03A
---

## Goal
Model changes -> param ids -> lock-free queue -> RT blocks with smoothing; scene recall bulk updates.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Scene recall of Rivers.scn applies within 2 blocks without glitches

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): fork wing-engine params/pipeline.rs and params/strip.rs (ModelSlot, FaderGain) rather than rewrite; set_param/telemetry restored in X021.
- 2026-11-01 coordinator (from X021, see docs/research/engine.md): replace stand-in params::ParamQueue; keep Processor::set_param/telemetry hooks (x32-engine params/).
- 2026-11-01 coordinator (from X010): port wing-engine param pipeline onto x32-model store RtConsumer / Change::def; /fx/N/type change reloads par/01..64 defaults (store notifies all 64).
- 2026-11-01 agent-X03A: started (worktree .claude/worktrees/x03a, branch task/X03A). Plan: fork wing-engine params/{map,pipeline,strip}.rs onto x32-model (ParamStore/RtConsumer/Change::def), off-RT value tables, send/assign composer, X32 console bindings, block-ramped strip gains, Console::attach_store, Rivers recall + zero-alloc tests, params bench, engine.md contract.
- 2026-11-01 agent-X03A: pipeline core committed (params/{map,values,pipeline,console_map,strip,tests}.rs; strip.rs block-ramped gains; Console::attach_store). Next: Rivers recall test, zero-alloc test, bench, docs.
- 2026-11-01 agent-X03A: DONE -> review. Merged main (X023 routing, X011) into task/X03A; conflicts in console.rs/lib.rs/Cargo.toml/engine.md resolved (pipeline + routing coexist).
  Files: crates/x32-engine/src/params/{mod,map,values,pipeline,console_map,strip,watch,tests,telemetry}.rs (stand-in ParamQueue removed; direct lane kept as ParamSender);
  strip.rs (SendSum::run_ramped, StripNode block-ramped fader/pan gains; tests adjusted for the 1-block ramp); console.rs (ParamPipeline, attach_store, params(), param_stats(), last_apply(), ConsoleConfig::store_budget);
  tests/recall.rs, tests/alloc_params.rs, benches/params.rs; Cargo.toml (x32-dsp dep, params bench); docs/research/engine.md (pipeline contract for X031-X040, smoothing, measurements, not-yet-bound list).
  Design: store change (ParamId, def, raw step) -> dense node_map -> binding; values decoded via tables precomputed off-RT (Conv: Eng/DbToGain/Invert/Affine; numeric enums such as ratio decode to their number);
  FX type = Model(FX type number) + full par set, def mirror orders type vs pars; send groups compose on/level/type (+LR st, mono/mlevel, bus/main/M-C -> matrix) into SEND gains; budget default = half the store => any recall within 2 cycles.
  Results: Rivers.scn recall = 5,851 changes applied in 1 cycle (50 us = 3.8 % of 1333 us); every bound value equals the store after 2 applies; audio worst per-sample move 1/13 of the total change (chained ramps), input strips at final gain from block 2;
  zero allocations over 3000 cycles with store bursts + recall + reset; bench idle 4 ns, 10 faders 0.12 us, 100 mixed 0.79 us, 512 sends 4.4 us, FX type switch 0.51 us. make check passes.
  How to test: cargo test -p x32-engine --test recall -- --nocapture; --test alloc_params; cargo bench -p x32-engine --bench params.
  Gotcha: tests/deadline.rs failed once under heavy machine load (other agents), passed on rerun (timing test, not X03A).
  Proposed follow-ups: (1) daemon (apps/x32-sim) attach a store/OSC server to the Console (X012/X025); (2) X038 DCA/mute-group composer in the dispatcher (like send groups); (3) X036 send pan/panFollow, bus linking, LCR, main->matrix law; (4) X035 map dyn/pos + insert/pos to StripChain::set_order; (5) X025 routing refresh via params::watch::ChangeWatch + RoutingControl::affects.
- 2026-11-01 coordinator: merged (make check passes). Unbound params distributed to owning tasks.
