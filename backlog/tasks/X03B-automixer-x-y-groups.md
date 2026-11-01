---
id: X03B
title: Automixer (X/Y groups)
stage: S3
status: done
owner: agent-X03B
depends: [X036]
branch: task/X03B
---

## Goal
X32 gain-sharing automixer on channels 1-8 groups X/Y with weights (/config/amixenable, /ch/NN/automix).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Gain-sharing behaviour tests (one talker ~0 dB / others attenuated, two equal -3 dB, weights, groups
  independent, disable = unity, silent group shares equally, muted member, smooth ramps)
- [x] Bound in console_map (`/ch/01..08/automix`, `/config/amixenable`), meter (`/meters/16` cells), zero RT alloc,
  bench

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X03A, engine.md contract): automix params arrive but are unbound.
- 2026-11-01 coordinator: (from X039) automix meters: automix_cell(k) or AUTOMIX_GR_DB telemetry.
- 2026-11-01 agent-X03B: start (worktree .claude/worktrees/x03b, branch task/X03B).
- 2026-11-01 agent-X03B: done, status review. Research: fw 3.0 added "Dugan-style gain sharing on two
  independent groups" for ch 1-8 (release announcement via Gotham Sound / techietalk.co.uk); X32-Edit schema
  confirms only ch 1-8 offer X/Y, weight -12..+12 dB, `/config/amixenable X Y` default ON ON. Exact tap point and
  time constants are undocumented -> [I]: detect on PRE (pre-fader, as a Dugan in the insert), gain on the
  post-fader path (POST, pan taps -> LR, M/C, post-fader sends; PRE sends untouched), per signal-flow.md 3.1.
  Law `g_i = sqrt(Pw_i / sum_j Pw_j)`, `Pw = P * 10^(w/10) + 1e-10` (NOM = 1; silent group shares equally;
  gain sharing has no gating, so "last mic hold" is the noise-floor share + 100 ms release). Detector: per-sample
  5 ms mean-square average, instant rise, 100 ms release (forked constants from wing-engine fx.rs automix).
  Effectively muted member leaves the group sum but tracks its own share (`MUTE_LEAVES_GROUP` [I]).
  Cross-channel: each channel publishes its weighted power into a cycle-parity slot and reads the others'
  previous-block slot -> deterministic regardless of worker schedule, no new graph node.
  Files: crates/x32-engine/src/mix/automix.rs (new: law, AutomixShared, unit tests), mix/mod.rs (pub mod + doc),
  strip.rs (param::AUTOMIX_GROUP=12 / AUTOMIX_WEIGHT=13 / AUTOMIX_ENABLE=14, StripNode::with_automix, hook after
  the post-fader loop of mono strips, telemetry AUTOMIX_GR_DB), topology.rs (one AutomixShared per graph, ch 1-8
  get an Automix; strip_node takes `amix`), params/console_map.rs (bindings + table), tests/automix.rs (console:
  params -> audio -> meter cells), tests/alloc_automix.rs (zero alloc, 3000 cycles), tests/meters_rta.rs (stub
  automix push removed: real automixers now own cells 0-7), benches/automix.rs + Cargo.toml [[bench]],
  docs/research/{engine,signal-flow}.md.
  Bench: 0.68 us per 64-sample block for all 8 channels (M-series, 0.05 % of the period).
  Test: `make check` (passes), `cargo test -p x32-engine automix`, `make check-full`.
  Hardware check (human, X32 fw 4): see signal-flow.md open question 7 (equal pink noise on ch 1/2 in X -> -3 dB
  each on a POST send, 0 dB on a PRE send; weight +6 -> -1.0 / -7.0 dB; mute ch 2 -> ch 1 back to 0 dB).
  Proposed follow-ups: verify tap point / time constants / mute behaviour on hardware; linked ch pairs currently
  automix each side on its own detector (could share the pair's max).
- 2026-11-01 agent-X03B: `make check` and `make check-full` pass (merged main: up to date at 6b0bfcf). Note:
  `x32-sim --test milestone_v0_2` (real-time driver passthrough) fails intermittently under machine load
  (load avg ~20 from parallel agents' builds), on main's code too (checked by reverting crates/apps): timing,
  not X03B.
- 2026-11-01 coordinator: merged (make check passes).
