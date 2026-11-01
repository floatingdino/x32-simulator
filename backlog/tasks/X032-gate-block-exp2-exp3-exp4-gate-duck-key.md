---
id: X032
title: Gate block (EXP2/EXP3/EXP4/GATE/DUCK + key)
stage: S3
status: done
owner: agent-X031-X032
depends: [X030, X004, X007]
branch: task/X031-X032
---

## Goal
X32 gate with all modes, range, attack/hold/release, key filter, key source (any channel/bus).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Static curves + time constants match spec
- [ ] Key source routing test

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): Wing gate.rs GATE/DUCK is the xseries algorithm (X32 lineage): adapt, don't rewrite.
- 2026-11-01 coordinator (from X007, docs/research/reference-curves.md §4): gate laws recovered exactly (EXPn/GATE/DUCK, range max 60 dB); key filter LC6/HC6 1st order, LC12/HC12 BW, '1.0..10.0' = 0 dB-peak BP with that Q; oracles gate-static.json, keyfilter.json.
- 2026-11-01 agent-X031-X032: started (worktree .claude/worktrees/x031-x032, branch task/X031-X032; X031+X032 on one branch). Plan: crates/x32-blocks input.rs, lowcut.rs, gate.rs, key.rs (key bank + key filter, shared with X034).
- 2026-11-01 agent-X031-X032: done, status review (branch task/X031-X032, shared with X031).
  Files: crates/x32-blocks/src/gate.rs (GateBlock = Slot::Gate, forked from Wing gate.rs xseries: EXP2/3/4, GATE,
  DUCK; thr, range 3-60, attack, hold, release, on with 5 ms cross-fade, key filter, keysrc; telemetry
  GAIN_REDUCTION_DB), src/key.rs (KeyBank/KeyOut/KeyIn side-chain bank, adapted from Wing mix/keys.rs: one block
  late, parity double-buffered AtomicU32, demand-driven; keysrc 1..64 = ch1-32, aux1-8 (USB = aux 7/8),
  fxrtn 1L-4R, bus1-16 = engine input-strip order then busses; KeyFilter/KeyFilterType LC6/LC12/HC6/HC12/BP Q1-10,
  bilinear prewarped), tests/key_routing.rs, tests/oracle_input_gate.rs, tests/no_alloc_input_gate.rs,
  benches/input_gate.rs. Param numbers `gate::param` (ON 0, MODE 1, THR 2, RANGE 3, ATTACK 4, HOLD 5, RELEASE 6,
  KEYSRC 7, FILTER_ON 8, FILTER_TYPE 9, FILTER_F 10); `gate::map_param(schema, ParamId)` maps /ch/xx/gate and
  /ch/xx/gate/filter. Constructor `GateBlock::new(fs, max_block, Option<KeyBank>)`.
  Static law exact: all 175 gate-static.json curves through the set_param path (values via schema steps), block
  output vs out_db max 2.6e-5 dB (criterion 0.01). Key filter: 99 keyfilter.json curves at 96 kHz 5.3e-5 dB;
  48 kHz exact vs the bilinear-warped prototype (6e-10 dB) and vs the oracle 0.069 dB for f <= 1.3 kHz, fr <= 2 kHz.
  NOTE: bilinear at 48 kHz differs from the 96 kHz display above ~2-3 kHz (up to 0.64 dB at 5.7 kHz in an HC12
  stopband, 0.43 dB for LC12 at 5 kHz at -20 dB); detector-only, but the console's discretisation is unknown
  (X007 §4) - hardware check; x32_dsp::design::lowpass_matched is the alternative if it turns out analog-matched.
  Time constants (tested): attack 10-90 % = attack (+-2 samples), hold exact (+-0.2 ms incl. 40 Hz detector fall),
  GATE release = linear ramp of the linear gain 1->0 in `release` (midpoint 0.5), EXPn release one-pole 10-90 % =
  release (within 0.5 ms), DUCK attack/release one-poles. These are Wing xseries ballistics [I]: X32-Edit has no
  time constants.
  Key routing (tests/key_routing.rs, real Console with 3 workers, my blocks via BlockFactory closure): ch2 DUCK
  keyed by In01 (one block late, then -20 dB), ch3 GATE keyed by Bus01 (ch4 -> bus1 send) opens only from the bus
  key, ch5/ch6 keying each other (cycle) work, keysrc 0 releases the bank. Zero-alloc incl. key re-routing every 64
  cycles in the parallel console. Bench (64 smp): EXP2/EXP4/GATE/DUCK 341-345 ns, GATE + external key + BP10
  filter 435 ns. `make check-full` passes.
  Decisions [I]: key tap = what the source's Input slot outputs (input strips IN/LC incl. delay, busses the send sum
  pre-processing); bus key post-fader is plausible -> hardware check. DUCK engages at key >= thr (X007 law).
  Proposed follow-ups: (1) X034 can reuse `key::{KeyBank, KeyIn, KeyFilter}` for dyn keysrc/filter (same enum and
  bank); (2) key solo/listen: `GateBlock::key_signal()` exists, monitor task to route it; (3) hardware: gate time
  constants, key tap point, key filter discretisation; (4) stereo-linked channel pairs (/config/chlink) need a
  shared detector (X035/X036).
- 2026-11-01 coordinator: merged (additive lib.rs/Cargo.toml union; make check passes).
