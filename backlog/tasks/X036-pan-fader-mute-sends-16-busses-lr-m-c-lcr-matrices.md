---
id: X036
title: Pan, fader, mute, sends, 16 busses, LR, M/C (LCR), matrices
stage: S3
status: done
owner: agent-X036
depends: [X035]
branch: task/X036
---

## Goal
Fader taper, pan law, 16 sends with taps (IN/PreEQ/PostEQ/PRE/POST/GRP), bus linking, LR + mono/centre incl. LCR mode, 6 matrices with sends from busses/LR/MC.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Mix-sum tests for Rivers.scn send layout
- [x] Pan law test

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X021, see docs/research/engine.md): replace placeholder linear fader/pan/send laws in strip.rs.
- 2026-11-01 coordinator (from X023, docs/research/routing.md): effective mute (mute groups, DCA) must be shared with routing +M taps; add /outputs/main/NN/delay.
- 2026-11-01 coordinator (from X03A, engine.md contract): bind send pan/panFollow, bus linking, LCR mono mode, real main LR -> mono/matrix law (stand-in L+R*0.5).
- 2026-11-01 coordinator (from X035, engine.md + assembly/): strips are built by x32_blocks::assembly::build_console; linked pairs get partner input + LinkMirror store hook; mirror headamp gain for linked pairs; ParamMapBuilder::bind_fanout available.
- 2026-11-01 agent-X036: started in worktree .claude/worktrees/x036. Plan: new `x32-engine::mix` module (laws, shared
  effective mute, RT composer `MixLogic` fed by a new `Kind::Mix` binding) replacing the X03A send groups for
  mix params; output delay in the OutputRouter.
- 2026-11-01 agent-X036: done, `status: review` (branch task/X036, main merged at ab8b61c, no conflicts).
  What: new `crates/x32-engine/src/mix/` module:
  - `law.rs`: fader/level taper (x32-model 4-segment law -> `10^(dB/20)`), `PAN_LAW` = constant power -3 dB (single
    constant; evidence: Rivers stores every linked pair at -100/+100 which this law turns into a unity stereo pair,
    -3 dB centre is the commonly reported X32 behaviour, WING default; [I], hardware check: -20 dBFS tone on ch 1
    centre must read -23 dBFS on L and R), `MAIN_BALANCE_LAW` (main LR pan), `lcr_gains` (constant power L-C-R),
    `STEREO_TO_MONO` 0.5 (main LR -> mono matrix), `GRP_USES_LEVEL` false (GRP = unity post-fader; post-pan L/R into
    a linked pair), `SENDS_FOLLOW_MUTE` true (mute kills pre-fader sends too; only outputs have PRE vs PRE+M).
  - `mute.rs`: `MuteState::muted` = THE effective mute (mix/on, mute groups, DCA mute) + `dca_gain`; used by the
    composer (POST, LR/M-C assigns, all sends) and by `RoutingControl::config` (+M taps).
  - `compose.rs`: `MixLogic`, RT composer fed by a new `Kind::Mix` binding (`ParamMapBuilder::enable_mix/bind_mix`);
    `ParamPipeline::apply` flushes dirty strips after the store pops (only changed gains are sent, fixed shadow
    slots, no alloc). Strip params: FADER (fader x DCA), MUTE (effective), new `param::PAN_L/PAN_R` legs.
    Covers 16 sends x taps IN/LC..POST/GRP, buslink pairs (odd send level+pan, panFollow = strip pan, even ignored),
    LR + M/C (LR+M and LCR, mlevel), 6 matrices from bus / main LR / M/C incl. mtxlink pairs.
  - `console_map`: all mix fields now bound (fader/on/pan/st/mono/mlevel, grp dca/mute, sends incl. pan/type/
    panFollow, /config/mute, /dca/N on+fader, /config/buslink, /config/mtxlink, /config/mono/mode) and
    `/outputs/main/NN/delay/{on,time}` -> `OutputRouter` delay lines (500 ms, one-block crossfade on change).
  Linked-pair note (X035): each side of a linked pair stays a mono strip with its own pan (LinkMirror never mirrors
  pan), so no stereo strip type is needed; only sends *into* linked bus/matrix pairs change.
  Files: crates/x32-engine/src/mix/{mod,law,mute,compose,tests}.rs, src/strip.rs (FaderPan legs, PAN_L/R),
  src/params/{map,pipeline,console_map,mod,tests}.rs, src/routing/{model,nodes}.rs, src/topology.rs, src/lib.rs,
  tests/{mix,alloc_mix,recall}.rs, tests/common/{mod,mixref}.rs, benches/params.rs,
  apps/x32-sim/tests/meters_loopback.rs (main LR now 0.2/sqrt2: -3 dB pan law), docs/research/{engine,routing,
  signal-flow}.md.
  Tests: `cargo test -p x32-engine --test mix` (Rivers composer output == independent reference for all strips in
  4 states incl. LCR, composer MUTE == routing +M mute for all 72 strips; Rivers bus/main/matrix sums of known DC;
  hand-computed OH L/R -> bus 1/2 and kick -3 dB into the linked pair; pan law + LCR audio; linked bus pan +
  panFollow; mute / PRE+M / POST / send agreement through mix/on, mute group, DCA; local output delay),
  `mix::tests` (taper, laws, composer per feature), `tests/alloc_mix.rs` (0 allocs, 3000 cycles of mix bursts +
  Rivers recall + reset), `tests/recall.rs` updated to the reference model (still glitch-free).
  Bench (`cargo bench -p x32-engine --bench params -- mix_`): 32 pans 7.4 us, buslink toggle 9.9 us, DCA mute
  toggle (all 72 strips) 11.8 us; Rivers recall 47 us in one cycle (3.5 % of the period).
  Results: `make check` and `make check-full` pass (check-full runs under heavy machine load, load avg ~20, twice hit
  timing flakes unrelated to the mix: `tests/deadline.rs` hot p99 21 ms preemption and `milestone_v0_2` one
  block of zeros; both pass on rerun, third full run clean).
  Proposed follow-ups: (1) hardware verification of PAN_LAW, LCR law, GRP level, SENDS_FOLLOW_MUTE, STEREO_TO_MONO
  (tools/verify-hardware); (2) `/config/mono/link` (M/C follows main LR) not modelled; (3) outputs that mirror local
  outs via OUT1-8-style routing blocks (AES50/card) are not delayed; (4) X038: DCA faders and mute groups are already
  composed here (`mix::MuteState`), X038 should extend `mix::MuteState` (solo, mute-safe) rather than add a
  second computation; (5) the generic X03A send groups (`ParamMapBuilder::send_group`) are now unused by
  console_map (remove or keep for other callers); (6) note for test authors: `ParamStore::new()` has every strip
  OFF and every DCA muted, use `x32_model::power_on()` for audible defaults.
- 2026-11-01 coordinator: merged (make check passes).
