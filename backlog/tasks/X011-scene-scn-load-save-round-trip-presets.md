---
id: X011
title: Scene .scn load/save round-trip (+ presets)
stage: S1
status: done
owner: agent-X011
depends: [X010]
branch: task/X011
---

## Goal
Load and save .scn (and .chn/.efx/.rou/.snp) files. Rivers.scn loads and saves byte-identical (modulo documented whitespace). Partial scene recall scopes (X32 scene safes) supported in the model.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [x] Rivers.scn round-trip test
- [x] Unknown/unsupported lines preserved and reported

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 agent-X011: started in worktree .claude/worktrees/x011. Findings so far: scene header is
  `#4.0# ` + the `/-show/showfile/scene/NNN` node values (`"name" "notes" %safes hasdata`) padded with spaces to
  127 chars (128-byte header incl. newline; X016 x32files.py `scene_file`). X32-Edit's scene list (`SceneControl`)
  has 8 safe columns Rou/Out/HA/Con/Ch/Bus/FX/TB (buttons "Routing I/O", "Out Patch/User", "Preamp (HA)",
  "Configuration", "Chan Process", "Buses", "Effects", "Talkback"); `safesClicked(row, col)` toggles
  bit `0x100 >> (col-4)`, so Rou = bit 8 ... TB = bit 1; bit 0 has no column. Factory presets (134, embedded,
  `#2.0#`): efx header arg = `Cfxdsp` algorithm id (checked against x32.json), chn arg = 16-bit mask.
- 2026-11-01 agent-X011: merged main (X016 formats + defaults). Done, status review.
  Files: crates/x32-model/src/{files.rs, scene.rs, preset.rs} (new), src/lib.rs (mods + re-exports),
  tests/files.rs (new), docs/research/x32-edit-schema.md §6 (scene safes paragraph).
  - `files`: FileKind (+ext, sniff), `Header` (raw `#V.V#` line, keeps padding width; HEADER_WIDTH 127),
    LoadReport (unknown + rejected lines with line numbers), scoped line applier (lenient enums as X32-Edit's
    parser: enum index, ON/OFF for 2-valued enums), LayoutLine (per-line path + value count, verbatim unknown/blank),
    SceneSafes (9-bit, groups per X32-Edit columns) and RecallScope (safes + safe_masterlevels + /-stat on/off +
    per-param guard for channel safes / X015 recall settings).
  - `scene`: SceneHeader/Scene, load_scene / load_scene_with_safes / save_scene (canonical tree-order writer =
    X32-Edit's, no /-stat tail; non-canonical known lines (the console's /-stat tail), unknown and blank lines kept
    as `extras` anchored after the preceding line, so loaded files save byte-identically); SnippetHeader/Snippet,
    load_snippet/save_snippet (layout-preserving); power-on: `power_on()`, `reset_to_power_on()`,
    `load_power_on_defaults()` from data/schema/x32-defaults.scn + x32-defaults-internal.scn (include_str).
    `ParamStore::new()` is unchanged (step-0 state; X012 and existing tests rely on it).
  - `preset`: LibraryHeader (4.x `%` flags, 2.0 decimal FX flags), PresetTarget {Channel(strip), Effect(slot),
    Routing}, load_preset (ChannelScope: header low byte or explicit; /headamp line remapped to the target strip's
    source headamp), save_preset (effect flags = slot algorithm), default_layout/new_preset = X32-Edit 4.4.1 layout
    (verified against fixtures/formats samples), headerless FX-window .efx.
  Tests (`cargo test -p x32-model --test files`): Rivers byte-identical (step-0 and power-on stores), unknown lines
  preserved+reported, safes/safe-main-levels/per-param guard partial recall, every fixtures/formats sample
  (scn, snp, chn, efx, fx-window efx, rou) byte-identical + default layouts reproduce them, defaults scene
  round-trips, factory presets: 134 extracted from a local X32-Edit binary at test time (X32_EDIT_BIN or
  fixtures/extracted in this/parent checkout; skipped otherwise, nothing committed): 129 byte-identical, 5
  normalised (tolerated tokens) and fixed points. `make check` passes (227 tests).
  Proposed follow-ups: (1) X015: generate a new snippet's layout from its masks (only the bit-0/1 channel order is
  confirmed by sample.snp); (2) confirm the channel-preset scope byte (we use the low byte; high byte is 0x3f in
  all factory presets but one) and the safes group node sets on hardware; (3) headamp mapping for non-local
  sources (AES50) in channel presets; (4) decide whether ParamStore::new() should start at power-on state.
- 2026-11-01 coordinator: merged. Decision on follow-up 4: keep ParamStore::new() at step 0 for tests; the daemon starts from power_on() (X014).
