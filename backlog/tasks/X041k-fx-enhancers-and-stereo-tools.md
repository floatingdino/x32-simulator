---
id: X041k
title: FX family: Enhancers and stereo tools
stage: S4
status: done
owner: agent-X041k
depends: [X030, X040, X007]
branch: task/X041k
---

## Goal
Implement the X32 FX types ENH, ENH2, EXC, EXC2, IMG, EDI, SON (size M) as x32-blocks models in the FX rack (X040), with exact parameter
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
- 2026-11-01 agent-X041k: started (deps X030, X040, X007 done); worktree .claude/worktrees/x041k, branch task/X041k.
- 2026-11-01 agent-X041k: **review.** Seven types implemented in `crates/x32-blocks/src/models/enhance/`
  (`pub mod enhance;` + 7 registration lines in models/mod.rs, `[[bench]] fx_enhance`):
  - `enhancer.rs` ENH (stereo) / ENH2 half (`Split(8)`, half positions = ENH without Spread): fork of WING
    `ENHANCE` (fx_enhance.rs @ 957b406): 4x oversampled band split (bass LP2 / mid BP 1 kHz with Q = MidQ /
    high HP2), biased-tanh ADAA1 residual harmonics + linear band share, Spread = side scale of the
    enhancement (1 + Spread/100), Solo = added signal only. Maps [I] (WING): BassFreq 1..50 -> 30..400 Hz,
    MidQ 1..50 -> Q 0.3..8, HiFreq 1..50 -> 2..12 kHz (log).
  - `exciter.rs` EXC / EXC2 half (`Split(7)`): fork of WING `EXCITER`: HP2 at Tune (Q 0.71..2.5 by Peak) ->
    drive 1 + 5 Harmonics -> ADAA1 shaper at 4x -> HP2 0.7 Tune -> Mix; Solo drops the dry. **Changed from
    WING:** Timbre is odd <-> even per models.md (`(1-w) tanh u + w (u + 0.5 tanh^2 u)`, w = (Timbre+50)/100;
    WING's signed bias was even-rich at both ends); WING's +-6 dB tilt shelf dropped.
  - `imager.rs` IMG (new on primitives): M/S, Balance gM/gS [I], Mono/Stereo pan = linear balance on M / S [I],
    RBJ low shelf on S (ShvGain/Freq/Q), OutGain; pans centred => L+R independent of S (mono compatible).
  - `edison.rs` EDI (new): ST or M/S in/out, StSpread S x (1 + v/50), LMFSpread on a 400 Hz Q 0.7 band of S [I],
    CntrDist = M level +-6 dB at +-50 [I], Balance (linear), Gain; On fade; mode changes dip through zero (5 ms);
    output correlation meter computed (`correlation()`) but not written to /meters (layout unknown).
  - `maxer.rs` SON half (`Split(4)`): fork of WING `MAX` (filter_tool.rs, WING-Edit coefficient port): one f64
    section, all-pass at 0/0 (low band delayed vs highs), LoCont / Process 0..10 = WING 0..100 % [I], coefficient
    ramp 10 ms, On fade, Gain.
  - Latency: ENH/ENH2/EXC/EXC2 46 samples while running (4x oversampler 45.5 + 2 samples at 4x, so the linear
    band path is phase-exact with the delayed dry: tested), 0 once bypassed (neutral settings fade to a bit-exact
    zero-latency bypass over 10 ms, as ULC); registry `max_latency` = 46. IMG/EDI/SON 0. After a state reset the
    dry delay / processed path ramp in (96 / 480 samples) so a rack type switch is click-free (an empty dry delay
    and the side-chain HP seeing the signal start abruptly had clicked); the dry delay keeps running in bypass.
  - Gotcha (fixed): `x32_dsp::shaper::Adaa1` starts at (0, 0), so an antiderivative with F(0) != 0 (biased tanh:
    ln cosh b) spikes on the first sample; the enhancer subtracts F(0).
  - Tests `crates/x32-blocks/tests/fx_enhance.rs` (24): check_type for all 7 (neutral: ENH gains 0, EXC Mix 0,
    IMG defaults, EDI On off, SON On off both); latency from registry + impulse at 10+46; ENH band gains vs the
    designed band responses incl. phase (< 0.05 dB), Solo = output - delayed dry, Spread doubles the side of the
    enhancement / mono stays mono, click-free on/off; EXC tone 2 octaves below Tune < -35 dB, tone above Tune:
    harmonics > -40 dBc and nothing below Tune (< -70 dBc) for Timbre -50/0/+50, Timbre -50 odd only / +50 even
    only (other kind < -40 dB below) / 0 both, alias lines < -70 dBc (7 kHz, 0.8, Harm 60, 100 % wet), Solo/Mix;
    IMG balance -100 mono / +100 side only / 50 halves M, pans place M and S, shelf magnitude through the path,
    L+R = g (Lin+Rin), mono stays mono; EDI mono stays mono, StSpread side ratio (0, .5, 1.5, 2), -50 collapses to
    mono, LMF spread 2x / 0x at 400 Hz, ~1 at 10 kHz, centre distance +-6/-3 dB, balance, ST->M/S->ST identity,
    smooth mode change; SON path = designed section (A and B), group delay 80 Hz > 1 kHz > 8 kHz (> 0.2 ms),
    contours monotonic. Unit tests in each module (ADAA antiderivative, band maps, all-pass, ...).
  - Bench (`cargo bench -p x32-blocks --bench fx_enhance`, M-series, 64 samples @ 48 kHz): ENH default stereo
    22.1 us, ENH busy+solo 21.6 us, ENH2 half 10.7 us, EXC default stereo 15.9 us, EXC busy 14.9 us, EXC2 half
    6.9 us, IMG 0.20 us, EDI 0.32 us, SON half 0.19 us (all < 30 us; ENH is dominated by libm ln_cosh at 4x as
    WING's 16.7 us ENHANCE).
  - `make check-full` passes (after merging main @ 2a580f7).
  - Hardware verification items (tools/verify-hardware, X062): ENH band frequency maps (BassFreq/HiFreq/MidQ knob
    -> Hz/Q), band gain law and Spread; EXC Tune/Peak response, Timbre odd/even mapping, Zero Fill meaning (WING
    reading: zero-crossing filler; Aphex "null fill" alternative), Harmonics drive law; IMG Balance / pan laws and
    whether ShvQ is an RBJ shelf Q; EDI LMF band frequency, StSpread/CntrDist scaling, Balance law, correlation
    meter word layout; SON whether X32 Process is level-dependent (482i VCA) and the LoCont/Process 0..10 scaling
    vs WING MAX; latency of ENH/EXC on hardware (X32 does not report FX latency) and whether neutral settings are
    zero-latency on X32.
  - Proposed follow-ups: EDI correlation into /meters once protocol.md 12.6 settles; a faster ln_cosh (would cut
    ENH ~40 %, output change within ADAA accuracy).
- 2026-11-01 coordinator: merged (make check passes).
