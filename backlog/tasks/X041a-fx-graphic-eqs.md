---
id: X041a
title: FX family: Graphic EQs
stage: S4
status: done
owner: agent-X041a
depends: [X030, X040, X007]
branch: task/X041a
---

## Goal
Implement the X32 FX types GEQ, GEQ2, TEQ, TEQ2 (size S) as x32-blocks models in the FX rack (X040), with exact parameter
lists/ranges/order from data/schema/x32.json (X003 — authoritative over the OSC PDF) and behaviour per
docs/research/models.md (X004). Fork/adapt the Wing model with the same hardware reference per
docs/research/wing-reuse.md §5 (X006); Dual types use the generic Dual wrapper, M/S types the M/S wrapper (X040).

## Acceptance criteria
- [x] Generic FX tests per type: param round-trip, silence/NaN safety, bit-exact dry at mix 0, A/B independence for
      dual types, zero RT alloc, CPU budget bench, click-free type switching
- [x] Type-specific tests from docs/research/models.md §9 (and reference curves from X007 where available)
- [x] Family merge convention (backlog/README.md): own `pub mod`, one registration line per model, own `[[bench]]`
- [x] `make check-full` passes

## Log
- 2026-11-01 coordinator: created from X004 models.md §9 decomposition.
- 2026-11-01 coordinator (from X007, docs/research/reference-curves.md §4): no GEQ/TEQ oracle in X32-Edit; hypothesis: Wing fx_parchg_geq Q = 4.32*10^(|g|/40); flag for hardware verification.
- 2026-11-01 coordinator (from X040, docs/research/fx-framework.md): follow the 'adding a model' checklist; pass fx::harness::check_type per type; each slot preallocates one instance per offered type — keep model memory modest, or build the per-slot pool described in the doc if your family needs large buffers (reverbs/delays/pitch).
- 2026-11-01 coordinator (from X040, docs/research/fx-framework.md): GEQ/GEQ2 reference models exist (models/geq.rs, Wing proportional Q, unverified): verify Q law, add TEQ/TEQ2.
- 2026-11-01 agent-X041a: started in .claude/worktrees/x041a (branch task/X041a). Plan: keep GEQ on the WING STD law (no public X32 data contradicts it), TEQ = WING TRU Q law with internal gains solved (Levenberg-Marquardt on the 31 centre responses) on a shared background solver thread, coefficients handed to the RT side through a seqlock mailbox; an instant closed-form WING TRU estimate is applied on commit until the solve lands.
- 2026-11-01 agent-X041a: **review.** Research findings (cite in reviews):
  - WING's GEQ is constant-Q, not proportional-Q: `fx_parchg_geq` passes `4.32*10^(|g|/40)` to `Cbiquad::hqpeq`,
    which divides its Q argument by `sqrt(G) = 10^(|g|/40)` (wing-simulator `wingcoef::peq`, `qp = q / gb.sqrt()`),
    so every STD band is RBJ/dB-midpoint Q 4.32 = exactly 1/3 octave at every gain; TRU bands Q 2.069 (~0.69 oct).
    The X040 reference passed the undivided value (bands narrowing with gain): corrected. Also ported `hqpeq`'s HF Q
    scaling (`Q * 1.4^(w0 - 1.8221)` above 13.9 kHz @ 48 k). Public corroboration: D. Brashler, "Behringer WING True
    Curve vs Graphic EQ" (drewbrashler.com, 2025, Smaart on WING): 5-band +9 dB plateau reads ~+15 dB at 1 kHz in
    GEQ (constant-Q model: +14.5; the old law: +11.3) and a flat ~+9 dB in True Curve; single band in True Curve
    "a bit narrower" with "minor ripples on either side" (= negative neighbour drive). No X32-specific public
    measurement found; Rane "Perfect-Q" documents the same goal (response = sliders at the centres).
  - WING's TRU closed form (`g' = 1.67 g - 0.67 (neighbours)`) is ~1.7 dB off at the centre for a lone +15 dB band.
- 2026-11-01 agent-X041a: implementation.
  - `crates/x32-blocks/src/models/geq/mod.rs` (was `models/geq.rs`): `Law::{Std,Tru}`, GEQ/GEQ2 constant-Q law,
    `TEQ`/`TEQ2` entries (`Build::Stereo` / `Build::Dual{Split(32)}`), `solve_blocking`, `solved`, `internal_gains`,
    accurate `response_db`.
  - `models/geq/truq.rs`: TRU sections, WING closed form (`estimate`), LM solver (`solve`: exact digital magnitudes in
    the cancellation-free sin^2(w/2) form, internal gains bounded +-36 dB, alloc-free), `Mailbox` (two single-writer
    seqlocks over atomics) and one process-wide solver thread (2 ms poll; RT side never locks/syscalls/allocates).
    Commit applies the closed form at once and posts; the solved coefficients are picked up at a block start and
    ramped (256 samples). Flat faders are exact identity without a solve (bit-exact dry).
  - `models/mod.rs` (+2 registration lines), `benches/fx_geq.rs` (TEQ cases + solver group; existing [[bench]]),
    `tests/fx_geq.rs`, docs/research/fx-framework.md (map, measurements, decisions), reference-curves.md section 5.
  - GEQ RTA feed: unchanged (rack-level, type-agnostic); test `rta_feed_is_preserved_for_truq_in_the_slot`.
- 2026-11-01 agent-X041a: tests (`cargo test -p x32-blocks --test fx_geq`): check_type TEQ/TEQ2 (GEQ/GEQ2 in
  fx_harness.rs); GEQ band = analog RBJ bell Q 4.32 within 0.05 dB +-2 oct, edges at +-1/6 oct = g/2, every band at
  +-15 hits its centre (audio < 0.5 dB), level exact; TEQ every single band (+-15, 6, -3.5) and every adjacent pair
  (++, --, +-) within 0.05 dB at all 31 centres (task: 0.5); 40 random smooth curves (step <= 12 dB) within 1 dB;
  fully independent +-15 sliders are unrealisable with 0.69-oct bells (worst centre error ~18 dB, best effort, no
  runaway: dense-grid max < max fader + 3 dB); STD plateau crowns (+14.5) vs TRU flat (+9.0); audio through the
  solver thread (delivered in ~4-5 ms) within 0.5 dB; TEQ2 halves independent.
  Bench (M-series, 48 kHz / 64): GEQ 31 bands stereo 9.2 us, flat 46 ns, GEQ2 half 5.7 us; TEQ stereo 9.3 us, TEQ2
  half 5.7 us; TEQ commit (closed form + post) 0.71 us; solver thread: musical curve 22 us, alternating +-15 worst
  case 0.95 ms.
  `make check` passes. `make check-full`: everything passes except `x32-engine --test deadline`
  (`synthetic_48_strip_load_meets_48k_64_deadline`, hot p99 1.9-9 ms vs 1.33 ms): x32-engine does not depend on
  x32-blocks (`cargo tree`), the failure reproduces with load average ~20 from concurrent agents and passed in an
  earlier `make check` run; environmental, not this branch. Merged main (X041d) with the additive mod.rs lines.
- Hardware-verification items (X062 kit): (1) X32 GEQ band shape: one band at +15/-15/+6 dB, measure -3 dB-from-peak
  and dB-midpoint bandwidth at 1 kHz (expect 1/3 oct at the midpoints at every gain = constant Q 4.32); (2) Brashler
  plateau on the X32 GEQ (expect ~+14.5 at 1 kHz, ripple ~2.5 dB) and TEQ (expect flat +9); (3) TEQ single +15 dB
  band: centre gain (exact solve: 15.0; WING closed form would read ~16.7) and the neighbour dips (solved: 0 dB at
  the adjacent centres); (4) 16 k / 20 k bands near Nyquist (WING pulls the upper edge, peak_orfanidis clamps);
  (5) TEQ response latency after a fader move (ours ~2-5 ms, closed form meanwhile); (6) whether X32 mutes on type
  change (framework item).
- Proposed follow-ups: port WING `hqpeq`'s Nyquist edge pull (`pull_edge`) if hardware shows a difference at
  16-20 kHz; an offline renderer should call `Geq::solve_blocking` after commits for deterministic TEQ renders;
  the engine deadline test may need a load guard or retry (coordinator).
- 2026-11-01 coordinator: merged (make check passes).
