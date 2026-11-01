---
id: X053
title: Scene diff tool (x32-diff)
stage: S5
status: done
owner: agent-X053
depends: [X011]
branch: task/X053
---

## Goal
Human-readable diff of two scenes (per channel/bus, dB/Hz units).

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Diff test on modified Rivers.scn

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X011): use x32-model files/scene loaders (X011).
- 2026-11-01 agent-X053: started in worktree .claude/worktrees/x053. Plan: apps/x32-diff forked from wing-simulator
  apps/wing-diff @ 957b406 (lib + bin), loading via x32-model scene/snippet/preset loaders onto power-on stores and
  comparing parsed values (so formatting-only differences vanish); docs/user/x32-diff.md.
- 2026-11-01 agent-X053: done, status review. Files: `apps/x32-diff/` (new crate: `src/lib.rs` load + diff +
  `Section`/`Options`, `src/describe.rs` strip/section placement and value formatting, `src/render.rs` text/JSON,
  `src/main.rs` CLI, `tests/rivers.rs`), `Cargo.toml` (workspace member), `docs/user/x32-diff.md`.
  Design: both files load via x32-model (`load_scene`/`load_snippet`/`load_preset`) onto `power_on()` stores, then
  every in-scene parameter is compared by parsed value (strings by text, not the store's change generation), so
  formatting, line order, header pad and the `/-stat` tail never differ. Grouped by strip (B names, `(was X)` on
  rename) and section (scene/config/fx/preamp/gate/dyn/insert/eq/fader/sends/routing/groups/automix/console); units
  from the schema, deltas at the parameter's display precision (Hz as octaves), pan L/C/R, ratio `N:1`, source and
  output names, DCA lists, `mix on` shown as mute. FX params are named from the slot's type; a type change shows
  `type: Room Reverb (ROOM) -> Hall Reverb (HALL)` plus one collapsed "N parameters differ" item. Headamps are
  filed under the channel whose input they feed in B (routing IN/PLAY blocks + user-in patch), else Headamps.
  CLI: `--json`, `--only <sections>` (aliases), `--ignore <glob>` (repeatable); exit 0 same / 1 different / 2 error.
  Test: `cargo test -p x32-diff` (10 integration tests: identical + formatting-only, fader move, EQ change, FX type
  change + same-type FX param, routing change, rename, sends/mute/DCA/headamp, --only/--ignore, JSON, CLI exit
  codes) - all pass; `make check` passes. Committed on task/X053.
  Proposed follow-ups: (1) a `--strips ch/1-8,bus` filter like wing-diff `--filter`; (2) markdown output;
  (3) attribute `/config/userrout` and `/config/routing` changes to the affected channels; (4) X32SimMenu
  integration (Wing T063 had a diff panel).
- 2026-11-01 coordinator: merged (make check passes).
