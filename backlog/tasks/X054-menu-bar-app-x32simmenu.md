---
id: X054
title: Menu-bar app (X32SimMenu)
stage: S5
status: in_progress
owner: agent-X054
depends: [X022, X024]
branch: task/X054
---

## Goal
Port WingSimMenu: start/stop, status, host output routing, scenes, A/B, diff.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Swift tests + smoke test

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X021, see docs/research/engine.md): daemon has no status.json/control socket yet: fork from wing apps/wing-sim.
- 2026-11-01 coordinator (from X022): drive the daemon via control.sock (ping/status/devices/reload-hostio/hostio-off/quit), write <state-dir>/hostio.toml; status schema fixtures/control/status.json.
- 2026-11-01 coordinator (from X012): show status.json osc.addr and osc.xremote_clients.
- 2026-11-01 coordinator (from X053): integrate x32-diff (apps/x32-diff lib) into the menu app; follow-ups: strip filter, markdown output, attribute /config/routing changes to channels.
- 2026-11-01 coordinator (from X025): menu toggle for virtual soundcheck (control 'soundcheck [on|off]', status.json virtual_soundcheck + routing block); persist the setting across restarts.
- 2026-11-01 coordinator (from X015/X025): persist virtual soundcheck setting in state dir with a three-way flag; show name/position in status.json.
- 2026-11-01 agent-X054: start. Plan: fork wing apps/WingSimMenu @ 957b406 -> apps/X32SimMenu (X32SimCore lib +
  X32SimMenu app, Swift tests, build.sh, headless smoke.sh, `make app`). Daemon side (small): status.json `show`
  (name, mode, position, item) + `scene_file`; virtual soundcheck three-way flag (`--virtual-soundcheck` /
  `--no-virtual-soundcheck` / unset = `<state-dir>/virtual-soundcheck` file, default on), `soundcheck on|off`
  persists it.
