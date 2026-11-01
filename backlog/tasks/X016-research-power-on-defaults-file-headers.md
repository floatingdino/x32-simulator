---
id: X016
title: Research: power-on defaults + .shw/.snp/.bnk headers via X32-Edit emulation
stage: S1
status: done
owner: agent-X016
depends: [X003]
branch: task/X016
---

## Goal
Using tools/schema-extract/x32emu.py (X003), emulate X32-Edit's init-scene load to extract power-on defaults for
every non-FX parameter (data/schema/x32-defaults.scn or a `default` field in x32.json), and emulate
`Cfileio::saveNode2File` / the show saver to pin exact headers of .shw, .snp, .bnk (and v2.0 short-line presets).
Add `--allow-short` mode to validate_scn.py for preset files.

## Acceptance criteria
- [x] Default scene file generated; validates; documented in docs/research/x32-edit-schema.md
- [x] Header formats for .shw/.snp/.bnk with emulator-produced sample files in fixtures/formats/
- [x] validate_scn.py --allow-short accepts the 134 embedded factory presets

## Log
- 2026-11-01 coordinator: created from X003 follow-ups.
- 2026-11-01 agent-X016: started in worktree .claude/worktrees/x016 (task/X016); scratch in scratchpad/x016.
- 2026-11-01 agent-X016: found the init configs: `_binary_11`..`_binary_18` (one per `_Xmdl` model; table
  0x10101CA88/0x10101CA48), loaded via `Cnode::loadFromRcFile` at app start and on offline "Initialize ALL
  settings". Model map from SetupModuleTabbedComponent::processMessage: X32 M32 M32R X32C X32P T8 X32RACK X32CORE.
  `_binary_20` = console default system prefs (unreferenced). Writers located: Cfileio::saveScene/saveBit
  (128-byte `#4.0#` header via getAllParams strip trick), Preset::run (.shw), Preset::saveLibPreset + copy2Buffer
  (.chn/.efx/.rou), Cfileio::saveNode2File (.bnk, FX-window .efx).
- 2026-11-01 agent-X016: DONE. Files: tools/schema-extract/x32files.py (new: FileEmu, emulates all writers with a
  hook on Cfileio::savePreset / juce::File::replaceWithData; also --dump-presets), tools/schema-extract/x32defaults.py
  (new), tools/schema-extract/validate_scn.py (multi-file, preset/snippet/show headers, --allow-short, --base),
  data/schema/x32-defaults.scn + x32-defaults-internal.scn, fixtures/formats/sample.{scn,snp,shw,chn,efx,rou,bnk}
  + sample-fxwindow.efx, docs/research/x32-edit-schema.md (§1 reproduce, TL;DR, §4 scene layout, §6 rewritten,
  new §8 defaults, §9 gaps; also fixed the §4 `1k13` example per X010: 1139.99 -> `1k14`, 1139.94 -> `1k13`).
  x32emu.py/x32tree.py untouched. Coordinator question answered (§6 "Parser rounding"): the app's parser picks
  the nearest step in the taper's value domain (fader -10.0 -> 512; log params round geometrically).
  Test: `VENV/bin/python -I tools/schema-extract/x32defaults.py --app fixtures/extracted/X32-Edit.app --out-dir
  data/schema` and `... x32files.py --out fixtures/formats --dump-presets DIR` reproduce the committed files
  byte-identically; validate_scn.py: defaults 2118/2118 + 1268/1268, all samples valid, 134/134 factory presets
  with --allow-short (53 strictly), Rivers unchanged 2124/2124. `make check` passes (107 tests).
  Proposed follow-ups: (1) crates/x32-model: load x32-defaults.scn (+internal) as the power-on state;
  (2) human: save a show/snippet/preset on a real console and diff against fixtures/formats (console may differ,
  e.g. it adds the /-stat scene tail); (3) x32-model loaders for .snp/.shw/.chn/.efx/.rou per §6.
- 2026-11-01 coordinator: merged; defaults/format loaders routed to X011 (in flight) and X015.
