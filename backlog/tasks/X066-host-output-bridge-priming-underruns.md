---
id: X066
title: Host output bridge stuck in Priming / underruns on the live daemon
stage: S6
status: in_progress
owner: agent-X066
depends: [X060]
branch: task/X066
---

## Goal
X060 read the user's live daemon status (driver mode, Rivers, REAPER playing, ~1.5 h): host-output bridge stuck in
"Priming" with 12 underruns (plus 20 engine xruns on the pre-X060 build). Reproduce (simulated device + driver ring;
real default device only read-only/silent), find why the bridge never leaves Priming (resampler drift estimator,
ring fill targets, device buffer size vs driver period mismatch, sample-rate mismatch e.g. 44.1k host device vs 48k
engine), fix, and keep unchanged device bridges running across `reload-hostio` (X022/X063 follow-up). Expose bridge
state/fill/drift/underruns clearly in status.json and the menu app.

## Acceptance criteria
- [ ] Repro test of the stuck-Priming condition, fixed; bridge reaches Running within 1 s under the user's config shape
- [ ] 1 h drift simulation at ±200 ppm with mismatched buffer sizes: 0 underruns after priming
- [ ] Unchanged devices keep running across reload-hostio
- [ ] `make check` passes

## Log
- 2026-11-01 coordinator: created from X060 observation of the user's live daemon.
- 2026-11-01 agent-X066: started in worktree .claude/worktrees/x066 (branch task/X066). Live snapshot (status.json,
  daemon pid 56600 no longer running, file stale): default = Scarlett 2i4 USB 48 kHz / 512 (read-only device query),
  bridge Priming, fill -16.2 ms vs target 26.3 ms (= 512 burst + 512 device + 5 ms), drift est -125 ppm, 13 underruns.
  A negative fill estimate while priming means the producer-position model put the producer *behind* the reader:
  the consumer's host time is far behind the producer's stamps. Suspect: `coreaudio/output.rs::timebase()` reduces
  ns/1e9 to a u32 fraction; for the Apple-silicon timebase 125/3 that is 20833333333/500000000 and the numerator
  overflows u32 (-> 3653464149), so IO-proc `now_ns` = mHostTime * 7.31 instead of * 41.67 (5.7x too small).
