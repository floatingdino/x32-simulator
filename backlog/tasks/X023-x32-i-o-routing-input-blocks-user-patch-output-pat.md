---
id: X023
title: X32 I/O routing (input blocks, user patch, output patch)
stage: S2
status: done
owner: agent-X023
depends: [X010, X021]
branch: task/X023
---

## Goal
Implement /config/routing (IN/AES50A/B/CARD/OUT/PLAY blocks, REC/PLAY switch), /config/userrout in/out, channel source selection, output tap points (/outputs/main, /outputs/aux, /outputs/p16, /outputs/aes, /outputs/rec), virtual sources: card in 1-32 = DAW tracks; local/AES50 inputs = silence or test signals.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Rivers.scn routing resolves to the expected per-channel sources (table test)
- [x] Output tap points tested

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X021, see docs/research/engine.md): use crates/x32-engine/src/swap.rs for routing tables; add +M (mute-following) output tap variants; break 'bus as channel source' back edge one block late like FX returns.
- 2026-11-01 agent-X023: started in .claude/worktrees/x023. Plan: new `x32-engine/src/routing/` (addr: X32 enums
  -> signals; table: decoded `RoutingConfig` -> resolved `RoutingTable`; model: read config from `ParamStore`;
  nodes: `InputRouter` (L0, all externals -> 32 ch + 8 aux strip inputs) and `OutputRouter` (replaces the
  placeholder `OutputPatch`)), tables handed over with `swap.rs`. Externals gain local/AES50 A/B/talkback
  (silence, test-signal hook) and bus feedback (bus POST, one block late). +M = gain baked into the table from the
  effective strip mute (mix/on, mute groups, DCA mute) at resolve time.
- 2026-11-01 agent-X023: done, `status: review`, committed on task/X023.
  Files: `crates/x32-engine/src/routing/{mod,addr,table,model,nodes}.rs` (new), `topology.rs` (externals for local /
  AES50 A/B / talkback / bus feedback, `OUT_P16/AES50A/AES50B/AES/REC`, `Source::Input`, `build_routed`, input router
  L0 -> strips L1, output router replaces `OutputPatch`), `console.rs` (owns the `RoutingSender`:
  `take_routing()`, `input_mut(Phys)` test-signal hook, bus POST -> feedback externals in `end_cycle`; test adapted),
  `lib.rs` (module + docs), `Cargo.toml` (x32-engine -> x32-model), tests `tests/routing.rs`,
  `tests/alloc_routing.rs`, docs `docs/research/routing.md` (rules + Rivers expected table), `engine.md` note.
  Test: `make check` (passes); `cargo test -p x32-engine --test routing --test alloc_routing`; Linux clippy clean.
  Results: Rivers REC -> ch 1-32 = AES50-B 1-32 (ch 24 = B28), PLAY -> card 1-32 (ch 24 = card 28), aux 1-6 jacks,
  aux 7/8 USB; card out = AES50-B 1-32; P16 PRE+M audible only for ch 23/24 (others muted / in muted DCAs). Output
  taps IN/LC..POST, +M (mix/on, mute group, DCA), invert, user-out, talkback, bus/FX sources one block late all
  tested through the running console. 0 allocations / 0 frees in `Console::cycle` across >500 table swaps.
  Gotchas: Rivers is saved in REC mode, so the DAW (card) does not reach its channels until `/config/routing PLAY`
  (faithful to the console). `+M` mute state is baked into the table at refresh time (control side recomputes
  mix/on, mute groups, DCA mutes); the strip's own engine MUTE param only affects POST. `/dca/N on=OFF` is read as
  DCA muted [I]. The two routers adopt a new table independently (a publish mid-cycle can apply input and output
  halves one block apart). Nothing calls `RoutingControl::refresh` in the daemon yet (no store there).
  Proposed follow-ups:
  1. Daemon wiring (X03A/X012/X022): own a `RoutingControl` from `Console::take_routing()`, call `refresh(&store)`
     after scene loads / when `affects(id)` for a change (or every ~10 ms).
  2. Output delay `/outputs/main/NN/delay` (0.3..500 ms per local out) in the output router (preallocated lines).
  3. Monitor L/R and talkback injection (X038) as output-router sources; single source of effective mute shared
     with X036/X038.
  4. Verify on hardware [I]: userrout/in|out value layout (incl. out 209), `AUX/TB` ch 7/8, aux block partial
     replacement, DCA/mute-group effect on `+M` taps, `/dca/N on` polarity.
  5. Optional convenience for DAW use: a scene option / recording-kit preset that sets PLAY (or patches AES50 inputs
     to card) so Rivers-style REC scenes hear the DAW.
  6. Re-run `cargo bench -p x32-engine --bench console` (one more level) and update engine.md figures (X060).
- 2026-11-01 coordinator: merged. Follow-ups -> X025 (virtual soundcheck + daemon routing refresh), X038, X063, HUMAN #7.
