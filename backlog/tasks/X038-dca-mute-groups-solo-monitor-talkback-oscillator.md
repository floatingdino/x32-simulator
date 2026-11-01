---
id: X038
title: DCA, mute groups, solo/monitor, talkback, oscillator
stage: S3
status: in_progress
owner: agent-X038
depends: [X036]
branch: task/X038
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
- 2026-11-01 coordinator (from X023, docs/research/routing.md): add monitor L/R and talkback injection as routing sources; single source of truth for effective mute (DCA/mute groups) shared with +M taps (routing table currently recomputes mute from store).
- 2026-11-01 coordinator (from X03A, engine.md contract): add DCA/mute-group composer in the param dispatcher like send groups.
- 2026-11-01 coordinator (from X031-X032): key solo routing: GateBlock::key_signal() exists.
- 2026-11-01 coordinator (from milestones): milestone checklist listens on local/15-16 because cr is silent until X038 lands.
- 2026-11-01 coordinator: (from X036) extend mix::MuteState (DCA faders + mute groups already there) — no second mute calc; (from X039) fill out::MON and misc::OSC meter cells; RTA monitor source currently reads main LR post until monitor bus exists; /config/mono/link not modelled.
- 2026-11-01 agent-X038: started in .claude/worktrees/x038. Plan: new graph nodes `gen` (L0: oscillator + talkback
  A/B, injected into bus / LR / M/C / matrix send sums as extra send inputs) and `monitor` (after the matrices:
  solo bus PFL/AFL/key + monitor source -> mono / dim / level / delay -> monitor L/R = `cr` and `phones`); the
  output router moves one level down and gains `Source::Monitor`. Control: `mix::monitor::MonitorLogic` inside
  `MixLogic` (new `MixField::Mon(..)` bindings: /-stat/solosw, /config/solo, /-stat/keysolo, /config/talk,
  /-stat/talk, /config/osc, /-stat/osc), DCA solo from `MuteState` DCA bits; exclusive solo / clearsolo /
  follow-sel in x32-proto `Service` (store-level, so X32-Edit sees the switches). Key solo: new
  `StripBlock::key_signal` + input-strip `tap::KEY` output.
