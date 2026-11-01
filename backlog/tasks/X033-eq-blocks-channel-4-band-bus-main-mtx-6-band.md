---
id: X033
title: EQ blocks: channel 4-band, bus/main/mtx 6-band
stage: S3
status: in_progress
owner: agent-X033
depends: [X030, X004, X007]
branch: task/X033
---

## Goal
LCut/LShv/PEQ/VEQ/HShv/HCut band types with X32 curve shapes, Q/gain mapping; 4-band channel and 6-band bus versions.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Magnitude responses match reference curves within 0.2 dB
- [ ] bench

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): Wing eq.rs STD is xseries: adapt; only the X32 VEQ band type is new.
- 2026-11-01 coordinator (from X007, docs/research/reference-curves.md §4): PEQ = RBJ constant-Q; VEQ boost (s²+sG/Q+1)/(s²+s/Q+1), cut inverse; shelves 2nd-order BW poles (q ignored); LCut/HCut 2nd-order BW; mtx/main eq/1,eq/6 xover types (BU6..LR24) consume eq/2/eq/5 slot. Oracles eq-bands/eq-xover/eq-combined.json: match < 0.01 dB designed at 96k, < 0.1 dB below ~6 kHz at 48k.
- 2026-11-01 coordinator (X030): add VEQ prototype to x32-dsp design.rs from X007's recovered law; Orfanidis/RBJ available. See docs/research/dsp-primitives.md task map.
- 2026-11-01 agent-X033: started (worktree .claude/worktrees/x033). Plan: x32-dsp design.rs gets generic analog
  2nd/1st-order sections (`AnalogSection`, bilinear prewarped at f + magnitude-matched alternative) and the band
  prototypes incl. VEQ; x32-blocks `eq` module (own module, additive lib.rs/Cargo.toml edits). Findings so far:
  VEQ = RBJ peak with Q' = Q*10^(-|g|/40) (proportional-Q, boost/cut exact inverses); X32 shelf = RBJ S=1 shelf at
  f*10^(|g|/80); BS24 sections from eq-xover.json biquads: HP (1.0588175 f, Q 0.80553830), (0.9444499 f,
  Q 0.52193457), LP the Qs swapped (per-section prewarp).
