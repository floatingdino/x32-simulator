---
id: X050
title: Offline renderer (x32-render)
stage: S5
status: done
owner: agent-X050
depends: [X036, X037, X038]
branch: task/X050
---

## Goal
Multitrack WAVs + .scn -> stereo mix and stems, faster than real time, same engine.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Render equals live engine output bit-exactly for same input (`apps/x32-render/tests/live_equivalence.rs`)

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator: real multitrack available at fixtures/2025-10-13 (GRACE:ELLY)/ (32 x 732 MB WAV 'P&W RECORDING TEMPLATE_N#01.wav', REAPER .RPP; gitignored, never commit). Use read-only via an env var path for integration/soak/render tests; skip if absent.
- 2026-11-01 coordinator: deps relaxed to the engine pieces so the renderer can be built alongside the v0.3 milestone (which uses it for real-multitrack verification).
- 2026-11-01 agent-X050: started in .claude/worktrees/x050 (branch task/X050). Plan: x32-sim gains a library target
  (`x32_sim::console_host` + `x32_sim::session`: the daemon's console construction, warm-up, driver service) that
  both the daemon and apps/x32-render use; renderer forked from wing-render @ 957b406 (WAV I/O, inputs, RPP).
- 2026-11-01 agent-X050: implemented; ready for review (branch task/X050, main merged at the end).
  - Shared console path (refactor, no duplication): `apps/x32-sim` gained a library target `x32_sim` with
    `console_host` (moved; its OSC-dependent tests moved to the bin as `console_host_tests.rs`) and `session`:
    `build_console` (strip blocks + FX rack X040 + meters; the daemon's `AudioOptions::build_console` now calls
    it), `WARM_UP_CYCLES`, `service` (the per-block driver-ring RT function, moved from audio.rs), `load_scene_file`
    (moved from osc.rs) and `standalone(recall, soundcheck, cfg)`: the daemon's console wiring without OSC (power-on
    store, `ConsoleHost::prepare`, links on share, scene + `--set` lines, routing thread with virtual soundcheck,
    build, attach, warm-up). Daemon behaviour unchanged.
  - `apps/x32-render` (forked from wing-render @ 957b406): `wav.rs` (reader 8-32 PCM/f32/f64, RIFF+RF64; writer
    f32 or s24, RF64 past 4 GiB), `inputs.rs` (card in 1-32 by track number incl. the recorder's `Name_N#01.wav`,
    `--map`, timeline in seconds, every item, 44.1<->48 kHz conversion with the x32-hostio 64-tap polyphase
    resampler at the exact ratio, gated in file samples so split items stay continuous; sources decoded in
    parallel), `rpp.rs` (all items per track with POSITION/SOFFS/LENGTH/MUTE; mapping auto = HWOUT if any track has
    one else track order = N-th track with items -> card N; folder tracks skipped, muted tracks keep their number;
    HWOUTs past card 32 ignored with a note), `taps.rs` (mainlr, mc, bus/mtx/ch/auxin/fxrtn ranges with
    @in|@preeq|@posteq|@pre|@post, cr/phones, physical outputs via x32-hostio tap syntax), `render.rs` (3-stage
    pipeline: input thread (+N decode threads) / engine (Console::cycle per 64-frame block, engine workers) /
    output thread (WAV, sample peak, BS.1770 true peak, integrated LUFS, LRA, max short-term via x32-dsp loudness);
    per-stage busy time), CLI `main.rs`, `--report` JSON. Render rates 48000 (default) / 44100.
  - Tests: `live_equivalence.rs` - synthetic WAVs (24-bit/float, mono/stereo, length not a block/chunk multiple)
    + Rivers.scn: offline render vs the live path (same session console fed through `x32_shm::sim::DriverSim` +
    `x32_sim::session::service`, lock-step) are bit-identical for mainlr, mc, bus/01-02, mtx/1, cr, ch/24@pre
    (REC + virtual soundcheck, DCAs unmuted via lines) and for card out 1-32 read back through the ring (PLAY,
    card outs patched from the outputs); render identical with 0 vs 2 workers / 1 vs 2 input threads. Unit tests
    for WAV, inputs (resampler accuracy < 2e-4 on a 1 kHz sine, chunk/start invariance, split items), synthetic
    RPP (track order and HWOUT), taps, CLI; `tests/cli.rs` runs the binary end to end.
    `tests/real_multitrack.rs` (#[ignore]): 10 s (600-610 s) of the real session through fixtures/rivers-reaper.scn
    (per coordinator), found via `$X32_MULTITRACK` (the .RPP or its folder) or fixtures/ of the checkout.
  - Speed (release, this Mac while other agents loaded it, load avg ~25): 10 s test 35.7x real time (mainlr,
    bus/01-02, card/1-32; 7 workers). Full session CLI (92 min, 31 sources, 21 files 44.1k->48k, rivers-reaper.scn,
    mainlr + bus/01-02, s24): 5520 s in 151.8 s = 36.4x real time; busy input 80 s, engine 151 s, output 47 s
    (engine-bound). Main LR -23.2 LUFS, true peak -0.73 dBTP. 44.1 kHz render (`--rate 44100`, no conversion) is
    a little faster. Before the FX-rack merge with Rivers.scn: 31.9x.
  - Note: the user's RPP now has HWOUTs (out 1-32 per track), so auto mapping uses them; AMB R also has a stereo
    HWOUT to outs 32/33 (33 ignored, 32 doubled, as REAPER would play it).
  - Files: Cargo.toml (member), apps/x32-sim/src/{lib.rs,session.rs,console_host.rs,console_host_tests.rs,main.rs,
    audio.rs,osc.rs,control.rs}, apps/x32-render/** , docs/user/x32-render.md.
  - How to test: `make check` (passes; x32-engine `deadline` test and x32-sim
    `driver_session_reconfigures_host_outputs_live` and `milestone_v0_2` daemon test each failed once under heavy
    machine load and pass on rerun:
    timing tests, untouched here); `cargo test -p x32-render`; real session:
    `X32_MULTITRACK="<path>/2025-10-13 (GRACE:ELLY)" cargo test --release -p x32-render --test real_multitrack -- --include-ignored --nocapture`.
  - Proposed follow-ups: `--preroll S` (process audio before `--start` and discard it, for settled reverb/dynamics);
    scene/snippet automation along the timeline (cue list); share wav.rs with a daemon recorder if one is added;
    not checked locally: `cargo clippy --target x86_64-pc-windows-msvc` (nothing OS-specific added; CI covers it).
- 2026-11-01 agent-X050: merged main again (675b88a, X041a GEQs); fmt + clippy clean, workspace tests pass.
- 2026-11-01 agent-X050: merged main (X03C audit/coverage, X041j, X041h, then X041b at ec1d0fd). Resolved apps/x32-sim/src/audio.rs: `AudioOptions::build_console` stays pub(crate) for X03C's audit.rs / coverage.rs but only delegates to the shared `x32_sim::session::build_console` (strip blocks + FX rack + meters), the single construction used by the daemon, the audit/coverage tests and x32-render; audit.rs imports `x32_sim::console_host`. `make check` passes (incl. the 33 audit tests and the bit-exact live_equivalence test). Status stays review.
- 2026-11-01 coordinator: merged (make check passes). Follow-ups: --preroll, timeline scene/snippet changes, TEQ solve_blocking for deterministic renders.
