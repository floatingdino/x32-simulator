---
id: X040
title: FX rack framework (8 slots, send/insert, stereo/dual)
stage: S4
status: in_progress
owner: agent-X040
depends: [X036, X03A]
branch: task/X040
---

## Goal
/fx/N/type, source, par/01..64; slots 1-4 send/return to FX returns, 5-8 insert; insert assignment on ch/bus/main; dual-mono FX; type switching without RT alloc; latency reporting.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Slot routing tests
- [ ] Type switch is glitch-free and alloc-free

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): add generic Dual (two mono A/B) and M/S model wrappers (14 X32 types need them); FX 5-8 offer only insert types (verify list vs X32-Edit); tests derive slot latency from the registry max_latency, never hard-code.
- 2026-11-01 coordinator: (from X039) implement StripBlock::fx_meters / TelemetryWriter::fx_meter_words(slot) (FX_METER10/FX_METER14: 4 words/slot on /meters/10, 10 on /14 — guessed); push pre-GEQ RTA signal for GEQ RTA sources 74+2k+side / 90+k.
- 2026-11-01 agent-X040: started in worktree .claude/worktrees/x040 (branch task/X040). Plan: x32-blocks `fx/` (FxModel trait, TypeSpec decoding, Dual/M-S wrappers, registry with max_latency, FxRack with per-half insert ownership, send/return FX node effects, L0 service for type switches and split-stereo inserts, meters/RTA), `models/` family table + GEQ/GEQ2 reference, generic harness, docs/research/fx-framework.md.
