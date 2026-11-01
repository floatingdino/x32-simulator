---
id: X035
title: Channel strip assembly + processing order
stage: S3
status: todo
owner: -
depends: [X031, X032, X033, X034]
branch: -
---

## Goal
Strip with insert pre/post, dyn pos, stereo link behaviour (chlink), aux-in and FX-return strip variants.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Order/tap tests
- [ ] Linked pair behaviour test

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X006 docs/research/wing-reuse.md): fork ModelSlot/FaderGain from wing-engine params/strip.rs; routing/feedback.rs for key-source loop checks.
- 2026-11-01 coordinator (X004): channel delay position, pre-send tap vs POST insert, pan/LCR laws, GRP send level, oscillator injection are open questions in docs/research/signal-flow.md; VEQ/shelf/cut curve shapes unmeasured -> use X007 curves.
- 2026-11-01 coordinator (from X021, see docs/research/engine.md): implement StripBlock (crates/x32-engine/src/strip.rs; slots Input/Gate/Dyn/Eq/Insert, reorderable); fork wing-engine probe.rs.
- 2026-11-01 coordinator (from X034): dedupe key filter (dynamics.rs local copy vs X031-X032 key.rs); feed external keys via DynBlock::process_keyed; order Dyn slot by position(); set link on linked pairs.
- 2026-11-01 coordinator (from X03A, engine.md contract): map dyn/insert position to StripChain::set_order; ModelSlot/FaderGain/BlockGain available in params/strip.rs.
- 2026-11-01 coordinator (from X031-X032): build InputBlock/GateBlock/DynBlock (+EQ) in the BlockFactory; replace dynamics.rs local key filter with key.rs KeyFilter/KeyBank; linked pairs need a shared gate+dyn detector; control layer sends headamp gain to every strip fed by that headamp (0 dB for card/DAW sources) via input::map_param.
- 2026-11-01 coordinator (from X033): x32_blocks::eq::Eq has no StripBlock impl: add thin adapter (set_param/process 1:1; params 0=on, 1+4*band+{type,f,g,q}); EQ defaults should come from power-on store (X016), not block defaults.
