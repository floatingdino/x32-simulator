---
id: X037
title: Bus/main/matrix strip processing
stage: S3
status: done
owner: agent-X037
depends: [X036]
branch: task/X037
---

## Goal
Dynamics, 6-band EQ, insert, fader/mute on busses/main/matrices.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Tests per strip type

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X033): use EqKind::Bus / EqKind::MainMatrix (xover types on bands 1/6 silence 2/5) via the X035 adapter.
- 2026-11-01 coordinator (from X035, engine.md + assembly/): bus/main/M-C/mtx strips already have Dyn + 6-band EQ via assembly adapters; add linked detection for bus/mtx pairs, insert, full behaviour.
- 2026-11-01 coordinator: (from X036) outputs copied from local outs via routing blocks (AES50/card) not delayed; remove or keep unused ParamMapBuilder::send_group; ParamStore::new() starts all strips off -> use power_on() in tests.
- 2026-11-01 agent-X037: started in .claude/worktrees/x037 (branch task/X037). State found: bus/main/M-C/mtx strips already have Dyn + 6-band EQ (MainMatrix xover) + Insert slots via assembly adapters, order via StripChain::sync_order, LinkMirror already covers buslink/mtxlink, /mtx/NN/preamp = invert only (bound). Plan: linked bus/mtx shared detection (partner send sum mirrored by the mix composer), tests per strip type, Rivers bus/main recall, alloc + bench, output delay for mirrored outs if cheap.
- 2026-11-01 agent-X037: done, status review (branch task/X037, main merged in).
  - Linked bus / matrix pairs (`buslink`, `mtxlink`) share dynamics detection: bus/mtx nodes are built with
    `StripNode::with_partner_sum` (partner's send sum recomputed over the same inputs) and run `[own, partner]`
    through their chain; `MixLogic::flush` mirrors every bus/mtx send gain to the partner as
    `param::PAIR_SEND + n` (0x4000) and emits `param::LINK_PAIR` to bus/mtx nodes. Bus and matrix Dyn slots
    now have 2 channels of capacity. LinkMirror already mirrored buslink/mtxlink pairs (tested now).
  - Order/taps, insert hook (PRE/POST, stereo on main LR), MainMatrix crossovers, bus keys (keysrc 49-64)
    were already wired by X035's adapters + console_map; X037 verified them per strip type. `/mtx/NN/preamp`
    is polarity only (no trim on X32), already bound.
  - Output delay follows routed copies: `RoutingTable::delay` (per output, k+1 = carries /outputs/main/k+1,
    through OUT blocks and user patch); OutputRouter runs line k on the first such output and copies it to
    the others. `OutputRouter::with_delay(count, sr, block)` (signature changed, `first` removed).
  - Files: crates/x32-engine/src/{strip.rs, topology.rs, mix/compose.rs, mix/mod.rs, mix/tests.rs,
    params/console_map.rs (docs), routing/table.rs, routing/nodes.rs}, crates/x32-engine/tests/output_delay.rs,
    crates/x32-blocks/src/assembly/{mod.rs, slots.rs}, crates/x32-blocks/tests/{output_strips.rs,
    no_alloc_output_strips.rs}, crates/x32-blocks/benches/strip_assembly.rs, docs/research/engine.md.
  - Test: `cargo test -p x32-blocks --test output_strips --test no_alloc_output_strips`,
    `cargo test -p x32-engine --test output_delay`, `cargo test -p x32-engine --lib mix::tests`;
    bench `cargo bench -p x32-blocks --bench strip_assembly` (all pairs linked: serial 112.8 us = 8.5 %,
    5 workers paced p99 53.4 us = 4.0 %; numbers in engine.md). `make check` and `make check-full` pass.
  - Notes for X040: on a linked mono strip the InsertRack sees `[own, partner]`; channel 1 is the
    detection-only partner side (documented on `InsertRack`). For X038: compose.rs flush now wraps `out`.
  - Proposed follow-ups: hardware-verify linked bus/matrix detection and which tap a bus key uses [I];
    main LR insert with a mono FX half (stereo strip) semantics (X040); skip the partner chain's EQ when
    the Dyn slot is off or POST-EQ-independent (perf).
- 2026-11-01 agent-X037: merged main (X03B automix) into task/X037. Conflicts in crates/x32-engine/src/strip.rs
  (kept `with_partner_sum` + `with_automix`; `set_param` arms PAIR_SEND (0x4000..) then automix (12..=15) then
  SEND (16..): no number collisions, LINK_PAIR stays 3) and docs/research/engine.md (kept both the Output strips
  (X037) and Automix (X03B) sections). topology.rs auto-merged (partner sum + automix both attached). `make check`
  passes. Status stays review.
- 2026-11-01 coordinator: merged after re-merge (make check passes).
