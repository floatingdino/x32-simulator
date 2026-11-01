---
id: X063
title: Packaging, user docs, release CI
stage: S6
status: in_progress
owner: agent-X063
depends: [X054]
branch: task/X063
---

## Goal
dist bundle, installers, README, user guide.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] make dist works; release workflow

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X022): rustdoc -D warnings errors in x32-engine (params telemetry, strip stereo_tap, swap Mailbox); add a doc check to CI. Keep unchanged device bridges running across hostio reload (avoid gap).
- 2026-11-01 coordinator (from X015): console_host.rs test temp state dirs are not cleaned up; fix.
- 2026-11-01 coordinator: (from X054) make dist packaging of X32SimMenu.app; add scene-load control command (menu restarts daemon today); routes joined with '+' not editable in menu.
- 2026-11-01 agent-X063: started in .claude/worktrees/x063. Plan: tools/dist/ (dist.sh, install.sh/uninstall.sh that
  print the one sudo step, dist-tools.sh, get.sh/get.ps1) forked from wing-simulator T073; `make dist` + `make doc`;
  release.yml; CI doc check + rustdoc fixes; `scene-load <path>` control command + menu app switch; '+'-joined routes
  editable in the menu (split into per-tap routes); console_host test temp dirs cleaned; README + docs/user/index.md +
  getting-started.md.
