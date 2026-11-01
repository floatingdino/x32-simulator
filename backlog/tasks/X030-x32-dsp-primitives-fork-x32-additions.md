---
id: X030
title: x32-dsp primitives (fork + X32 additions)
stage: S3
status: in_progress
owner: agent-X030
depends: [X001, X004]
branch: task/X030
---

## Goal
Confirm forked primitives cover X32 needs; add any missing (e.g. X32-specific EQ prototypes, true-peak/RMS detectors, LUFS).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Unit tests + benches for added primitives

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X030: start. Worktree .claude/worktrees/x030 on task/X030. Plan: gap analysis of x32-dsp vs X031-X034, X039, X041a-l, X056; port generic primitives buried in wing-blocks models (LFO/noise/drift, AHR envelope, crossfading tap, Schroeder allpass/comb/Hadamard, lane biquads, grain pitch shifter, ADAA shapers, gain computer + sliding max, Orfanidis/Massberg/Bessel/LR-crossover designs) and wing-render loudness (made RT-safe) + new true-peak/correlation meters; doc docs/research/dsp-primitives.md.
