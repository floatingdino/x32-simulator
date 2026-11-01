---
id: X034
title: Dynamics block (COMP/EXP, RMS/PEAK, LIN/LOG, key)
stage: S3
status: done
owner: agent-X034
depends: [X030, X004, X007]
branch: task/X034
---

## Goal
Compressor/expander with ratio list, knee 0–5, attack/hold/release, auto time, mix, makeup, key filter, key source, pre/post EQ position.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] GR curves + time constants tests
- [x] bench

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): Wing dynamics.rs COMP/EXP is xseries: adapt.
- 2026-11-01 coordinator (from X007, docs/research/reference-curves.md §4): static law = Wing xseries COMP/EXP incl. thr/6 vs in/6.0206 constants and quadratic knee; env/det don't change static curve; oracle dyn-static.json.
- 2026-11-01 agent-X034: started in worktree .claude/worktrees/x034. Plan: `crates/x32-blocks/src/dynamics.rs`
  (fork of wing-blocks dynamics.rs @ 957b406, X32 12-value ratio list, X32-Edit static law exactly as
  `x32proto.dyn_out`), key filter local to the module (X031-X032 branch has no key filter yet: dedupe follow-up),
  oracle tests vs data/reference-curves/dyn-static.json + keyfilter.json, bench, counting-allocator test.
  x32-blocks must not depend on x32-engine (engine will depend on blocks, as in Wing): the block mirrors the
  `StripBlock` surface (set_param/commit/telemetry value/latency/reset) for X035's thin adapter.
- 2026-11-01 agent-X034: **done, status review** (branch task/X034, not merged).
  Files: `crates/x32-blocks/src/dynamics.rs` (new: `Dynamics`, `DynParams`, `param` ids in `.scn` field order,
  `static_out_db`/`static_gain_db`, `KeyFilter`/`key_filter_coeffs`, `DynBlock` = engine `StripBlock` for the
  Dyn slot with `GAIN_REDUCTION_DB` telemetry), `src/lib.rs` (+`pub mod dynamics`), `Cargo.toml` (+x32-dsp,
  +x32-engine (same line as X031-X032), dev serde_json/criterion, `[[bench]] dynamics`),
  `tests/dynamics_oracle.rs`, `tests/dynamics_no_alloc.rs`, `benches/dynamics.rs`.
  Behaviour: static law = X32-Edit `setDynDiag` exactly (thr/6 vs in/6.0206, quadratic knee 1.2K bits, no WING
  thr truncation); X32 12-value ratio list; EXP numerical floor 144 dB; PEAK = instant-attack peak follower
  (release tau 4.55 ms), RMS = one-pole mean square (COMP 20 ms / EXP 2 ms); LOG one-pole / LIN 100.18 dB per
  att/rel time; hold 0.02..2000 ms; AUTO = WING dual-release mapping; make-up on the wet path; mix; `on` is a
  5 ms crossfade, fully-off = untouched audio and GR 0; stereo link = max of channel levels (default on; main LR
  linked); external key via `Dynamics::process(io, Some(keys))` / `DynBlock::process_keyed`; key listen via
  `process_listen`; `position()` for X035's slot order. All time constants are [I] (WING-Edit constants).
  Tests (`cargo test -p x32-blocks`): 19 unit + oracle + no-alloc. Oracle numbers: static law vs
  dyn-static.json 722 curves / 216,600 points, max 7.1e-4 dB (JSON rounding 1e-3); full block end to end
  (DC key, PEAK, settled GR) all 216,600 points max 2.3e-3 dB (`--include-ignored`, 11 s release; sampled
  2,496 points in `make check`); key filter vs keyfilter.json 99 curves max 5.3e-5 dB (coeffs 1.4e-7: X32-Edit
  uses f32 tanf). Time constants: attack/release one-pole 63.2 % / 36.8 % at tau (±0.2 % / ±1 %), hold exact,
  LIN rate ±0.05 dB, RMS detector tau (COMP 20 ms, EXP 2 ms) ±0.02 dB, AUTO programme dependence, EXP
  open/close. RMS vs PEAK: sine RMS reads -3.01 dB (±0.1), PEAK within 1 dB of the peak; 1 ms burst/20 ms:
  PEAK > RMS + 6 dB GR. Zero allocations over 2000 blocks with parameter churn + 500 DynBlock cycles incl. a
  rate change. Bench (M-series, 64 samples @ 48 kHz): comp RMS mono 0.55 us, PEAK 0.54 us, EXP LIN 0.68 us,
  AUTO + key filter 0.62 us, stereo linked 0.55 us, stereo unlinked 1.00 us, off 3.5 ns, commit 33 ns.
  `make check` and `make check-full` pass; clippy clean for linux-gnu and windows-msvc targets.
  Proposed follow-ups:
  1. Dedupe the key filter: X031-X032 added `crates/x32-blocks/src/key.rs` (`KeyFilter`, `KeyBank`/`KeyIn`)
     on its branch; once merged, replace `dynamics::{KeyFilter, KeyFilterType, key_filter_coeffs}` with
     `key::*` (same X007 law) and route `keysrc` through `KeyIn` in X035 (`DynBlock::process_keyed`).
  2. X035: order the Dyn slot from `DynBlock::position()` / `param::POS`; set `param::LINK` for linked pairs.
  3. X062 hardware: detector constants (RMS window, PEAK release), LIN/LOG shapes, AUTO, attack 0 ms floor,
     the 1.0034 threshold factor, whether make-up is pre- or post-mix, EXP floor.
  4. Perf (optional): precompute the static-law constants per commit (~8 ns/sample now).
- 2026-11-01 coordinator: merged (make check passes). Key-filter dedupe -> X035.
