---
id: X038
title: DCA, mute groups, solo/monitor, talkback, oscillator
stage: S3
status: todo
owner: -
depends: [X036]
branch: -
---

## Goal
8 DCAs, 6 mute groups, solo bus (PFL/AFL, dim, mono, solo delay, exclusive), control room / phones outs, talkback A/B routing, oscillator (sine/pink/white) to destinations.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Behaviour tests per feature

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X022): add default route cr -> "default" once CR/phones exist; extend x32-hostio router.rs tap->port map for CR/phones.
