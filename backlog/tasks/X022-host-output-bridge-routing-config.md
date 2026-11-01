---
id: X022
title: Host output bridge + routing config
stage: S2
status: in_progress
owner: agent-X022
depends: [X001, X021]
branch: task/X022
---

## Goal
x32-hostio: map any X32 output (local out 1-16, aux out 1-6, card out 1-32, AES50 A/B 1-48, P16 1-16, CR/phones) to any channel of any host CoreAudio device with drift compensation; config file + control socket.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Drift simulation tests pass
- [ ] Live test: card out 31/32 audible on a host device

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator: from X001 — x32-hostio tap set is still Wing's (mon, main 1-4, bus, mtx 1-8, local_out); replace with X32 outputs. Also fix rustdoc link to private REBALANCE_CYCLES in x32-engine sched docs.
- 2026-11-01 agent-X022: started on task/X022 (worktree .claude/worktrees/x022). Plan: X32 tap set in config.rs, router.rs (tap->port resolve, RT feed set with lock-free hot swap), daemon wiring (--hostio, control.sock, status.json forked from wing-sim T064), rustdoc fix.
- 2026-11-01 agent-X022: committed x32-hostio part: config.rs X32 taps (local/aux/card/aes50a/aes50b/p16/cr/phones), router.rs (resolve, Feed/FeedSet, RouterControl/HostRouter mailbox), tests/router_alloc.rs, device enumeration test + env-gated ignored live test, sched.rs rustdoc fix. Next: apps/x32-sim wiring (hostio.rs, control.rs, status.json).
