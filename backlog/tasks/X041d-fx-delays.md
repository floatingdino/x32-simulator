---
id: X041d
title: FX family: Delays
stage: S4
status: done
owner: agent-X041d
depends: [X030, X040, X007]
branch: task/X041d
---

## Goal
Implement the X32 FX types DLY, 3TAP, 4TAP (size S) as x32-blocks models in the FX rack (X040), with exact parameter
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
- 2026-11-01 coordinator (from X040, docs/research/fx-framework.md): follow the 'adding a model' checklist; pass fx::harness::check_type per type; each slot preallocates one instance per offered type — keep model memory modest, or build the per-slot pool described in the doc if your family needs large buffers (reverbs/delays/pitch).
- 2026-11-01 agent-X041d: started in .claude/worktrees/x041d (branch task/X041d from main b146329). No per-slot pool on main or an X041b branch yet: lines are sized once at construction for the full TIME x FACTOR + OFFSET range and allocated zeroed (calloc: resident only once used), with an O(1) lazy clear on `reset` (read positions older than the last reset return 0), so a type switch never sweeps megabytes on the RT thread.
- 2026-11-01 agent-X041d: implemented, status review (branch task/X041d; main merged, already up to date at b146329).
  Files: `crates/x32-blocks/src/models/delay.rs` (new: `StereoDelay` = DLY, `TapDelay` = 3TAP/4TAP via `LAYOUT_3TAP`/`LAYOUT_4TAP`; forked from wing-simulator `models/fx_delay.rs` ST-DL/XfadeHead @ 957b406), `models/mod.rs` (+`pub mod delay;`, 3 registration lines), `Cargo.toml` (+`[[bench]] fx_delay`), `benches/fx_delay.rs`, `tests/fx_delay.rs`.
  DSP: integer-sample taps `round(TIME x FACTOR (+offset) x fs/1000)`; time changes crossfade old -> new read position over 30 ms (queued if mid-fade); one-pole smoothed gains/pans/mix/feedback; DLY: Mode ST/X(cross feedback)/M((L+R)/2 in), LC/HC 2nd-order Butterworth on the wet, FeedLC/FeedHC 1st-order in the loop, linear Mix; 3TAP/4TAP: base tap feeds back (X-Feed crosses), LC/HC 2nd-order in the line input (repeats darken cumulatively), balance pans, 4TAP Spread s -> pans w*(-1,-1/3,1/3,1), w=s/6, Mono sums input, Dry adds input. Loop gain max 0.99; LC 10 Hz / HC 20 kHz = bypass. All [I] choices listed in the module doc.
  Memory: each instance owns two lines for the full 9.1 s range (2 x 2 MB at 48 kHz), zeroed allocation (lazily resident) with O(1) reset (`Line::filled`); a full rack = 4 slots x 3 types = 48 MB virtual, resident only for types that ran.
  Tests (`cargo test -p x32-blocks --test fx_delay`, 18): check_type for DLY (neutral Mix 0), 3TAP and 4TAP (neutral Dry ON + all tap gains 0); exact tap times in samples for 7 DLY time/factor/offset cases + max 9100 ms, 3TAP and 4TAP taps/pans/spread; feedback decay = FEED^n per repeat (DLY 30/50/90 %, per-side), 3TAP/4TAP pattern repeats; ST/X ping-pong/M routing; X-Feed/Mono/Dry; FeedLC/FeedHC -3.01 dB at the corner (+-0.1 dB) and flat passband; output cuts 12 dB/oct; time change 300->1000->37 ms with no step above the sine's own and no pitch residue; queued changes; reset O(1) + silent. Unit tests in delay.rs (line lazy clear, factors, default times).
  Bench (`cargo bench -p x32-blocks --bench fx_delay`, M-series, stereo 64-sample block @48 kHz): DLY defaults 0.40 us, DLY mode M 0.41 us, DLY crossfading every block 0.46 us, 3TAP 0.36 us, 4TAP 0.49 us (budget 30 us).
  Results: `make check` and `make check-full` pass.
  Proposed follow-ups: (1) hardware check (tools/verify-hardware) of the [I] items: whether X32 clamps TIME x FACTOR (we allow 9 s), Offset sign, which 3TAP/4TAP tap feeds back, 4TAP Spread pan law, filter orders, Mix law; (2) if rack memory matters, the per-slot arena of fx-framework.md section 6 could share one 9 s stereo line among DLY/3TAP/4TAP per slot (types never run concurrently); (3) X041g (D/RV, D/CR, D/FL, MODD) can reuse `Line`/`Head` if they are made `pub(crate)`.
- 2026-11-01 coordinator: merged. Delay line/read head could be made crate-public for X041g; per-slot shared buffer would cut memory 3x.
