---
id: X066
title: Host output bridge stuck in Priming / underruns on the live daemon
stage: S6
status: todo
owner: -
depends: [X060]
branch: -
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
