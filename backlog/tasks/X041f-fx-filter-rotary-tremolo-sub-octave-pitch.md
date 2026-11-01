---
id: X041f
title: FX family: Filter, rotary, tremolo, sub-octave, pitch
stage: S4
status: done
owner: agent-X041f
depends: [X030, X040, X007]
branch: task/X041f
---

## Goal
Implement the X32 FX types FILT, ROTA, PAN, SUB, PIT, PIT2 (size L) as x32-blocks models in the FX rack (X040), with exact parameter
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
- 2026-11-01 coordinator: user scenes use SUB (fixtures/rivers-reaper.scn, riversxsam.scn); pitch buffers via ArenaStorage.
- 2026-11-01 agent-X041f: started in worktree .claude/worktrees/x041f (branch task/X041f). Plan: family module `models/filtpitch/` (mood, rotary, panner, sub, pitch), forks of wing-blocks `fx_mod.rs` MOOD/ROTARY/PANNER and `fx_pitch.rs` SUB/PITCH/D-PITCH @ 957b406; pitch lines in an ArenaStorage (x32-dsp pitch made generic over a `LineRead` trait so it can read arena-backed rings).
- 2026-11-01 agent-X041f: **review.** Files: `crates/x32-blocks/src/models/filtpitch/{mod,mood,rotary,panner,sub,pitch}.rs`
  (new family module, forks of wing-blocks `fx_mod.rs` MOOD/ROTARY/PANNER and `fx_pitch.rs` SUB/PITCH/D-PITCH @ 957b406),
  `models/mod.rs` (one `pub mod filtpitch;` + 6 registration lines), `Cargo.toml` (`[[bench]] fx_filtpitch`),
  `benches/fx_filtpitch.rs`, `tests/fx_filtpitch.rs`; x32-dsp: `delay.rs` adds `LineRead` trait (impl for `DelayLine`),
  `Ring` / `RingView` (power-of-two ring on borrowed memory) and `lagrange3`; `pitch.rs` readers (`Shifter::read`,
  `search_jump`, `grain_step`, `GrainVoice::tick`) are generic over `LineRead` (API-compatible for `DelayLine` callers).
  * Topologies: FILT/ROTA/PAN/PIT/PIT2 stereo, SUB dual (`HalfMap::Split(5)`, half = one channel with On/Range/Dry/Oct1/Oct2).
    PIT2 is the schema's 12-position list (Semi1 Cent1 Delay1 Gain1 Pan1 Mix Semi2 Cent2 Delay2 Gain2 Pan2 HiCut): two
    voices from the mono sum, constant-power pan, linear gain, shared Mix/HiCut.
  * Latency: every type reports 0 (no dry delay); the registry's `max_latency` = 0 (test derives it from the registry).
    PIT/PIT2 wet delay = Delay param (+ shifter window when shifting), exposed as `wet_delay_range()` and tested.
  * Arena: PIT (2 x 32768 samples at 48 kHz = 256 kB) and PIT2 (1 x 32768) keep their lines in an `ArenaStorage`
    (claim -> clear on hand-over; test `pitch_lines_share_the_slot_arena_cleanly`). Others own small buffers.
  * FILT adds over Wing MOOD: self-oscillation (damping `k = 2(1-r)^1.7 - 0.03 r^16`, negative from ~95 % Reso,
    bounded by a nonlinear damping term), side chain (L filtered to both outs, R envelope), X32 has no hold.
  * Tests (`cargo test -p x32-blocks --test fx_filtpitch`, 25 tests): check_type for all 6 (round trip, silence/fuzz,
    bit-exact dry at Mix 0 / PAN Depth 0 / SUB both Off, dual independence, zero alloc incl. rack switch, CPU, click-free
    switch); FILT BP peak at Base (200/1k/5k), 12 vs 24 dB/oct LP and HP slopes (+-1.5 dB), self-oscillation at 1 kHz
    (+-5 %) at Reso 100 and ring-out at 70, envelope sweep +6 oct / attack / release / negative EnvMod, side chain,
    LFO 5-oct depth / rate / 180 deg phase; ROTA speeds at Lo/Hi/Stop (drum 0.85x), spin-up 63 % at tau and spin-down
    at 1.6 tau for 3 Accel values, horn AM at the rotor rate, Balance; PAN depth 0/50/100, phase 0/90/180, rate at
    0.5/1.44/5 Hz, EnvSpd 4x, EnvDepth; SUB f/2 (Oct1) and f/4 (Oct2) per Range LO/MID/HI, Dry level, bit-exact Off,
    riversxsam.scn `/fx/5 SUB ON LO 100 40 0 ON LO 100 30 0` parsed from the file on E1/A1/E2 plucked bass notes (sub
    -20..0 dB re fundamental, A/B ratio = 40/30, follows the note decay, gates in silence); PIT shift within 1 cent for
    7 semi/cent combinations, constant level, impulse at the Delay (1/5/22.4/500 ms), dry undelayed; PIT2 voices
    shift and pan independently (1 cent).
  * Bench (`cargo bench -p x32-blocks --bench fx_filtpitch`, 64 samples @ 48 kHz; machine load avg ~30-50 from other
    agents, so numbers are noisy upper bounds): FILT default 2.9 us, FILT LFO+env+4-pole 2.2-3.3 us, ROTA fast
    3.6-4.4 us, PAN 0.8-1.0 us, PIT unison 0.8-1.3 us, PIT +7 st 3.3-5.8 us (splice search blocks peak higher),
    PIT2 +7/-5 2.9-3.9 us, SUB half (mono) 1.4-1.9 us. All < 30 us budget.
  * `make check-full`: fmt, clippy, all tests pass except two real-time timing tests that also fail on `main` under the
    current machine load (load avg 30-65 from concurrent agents; verified on a detached `main` checkout):
    `x32-engine --test deadline` (hot p99) and `x32-sim --test milestone_v0_2 daemon_driver_mode_unity_passthrough_bit_exact`.
    Re-run them on an idle machine. Merged `main` (95b6216) cleanly before review.
  * Hardware verification items (X062, tools/verify-hardware): FILT Reso law and where self-oscillation starts, EnvMod
    octave range and envelope reference level, LFO octave range, Drive gain, side-chain routing (R key, L to both outs?);
    ROTA rotor time constants vs Accel, drum/horn speed ratio, Stop = coast vs brake, Distance effect; PAN Wave axis
    (triangle<->square on X32 vs skewed saw here), EnvSpd/EnvDepth laws; SUB Range frequencies (200/400/800 Hz
    assumed), Oct1/Oct2 level calibration, character of the -2 octave (OC-2 polarity switching gives 3f/4, 5f/4
    components); PIT/PIT2 wet delay at unison vs Delay, splice artefacts, PIT2 gain compensation/pan law; whether PIT
    Delay range is really 1..500 ms.
  * Proposed follow-ups: (1) docs/research/fx-framework.md section 1 map / section 9 measurements: add the F6 rows and
    note pitch is now on the arena (left untouched to keep merges additive); (2) dsp-primitives.md: note `LineRead` /
    `Ring` in the delay row; (3) per-type meter words for FILT (cutoff) / ROTA (rotor speed) if X32-Edit shows them.
- 2026-11-01 coordinator: merged (fmt/clippy/x32-blocks+x32-dsp tests).
