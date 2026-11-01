---
id: X016
title: Research: power-on defaults + .shw/.snp/.bnk headers via X32-Edit emulation
stage: S1
status: todo
owner: -
depends: [X003]
branch: -
---

## Goal
Using tools/schema-extract/x32emu.py (X003), emulate X32-Edit's init-scene load to extract power-on defaults for
every non-FX parameter (data/schema/x32-defaults.scn or a `default` field in x32.json), and emulate
`Cfileio::saveNode2File` / the show saver to pin exact headers of .shw, .snp, .bnk (and v2.0 short-line presets).
Add `--allow-short` mode to validate_scn.py for preset files.

## Acceptance criteria
- [ ] Default scene file generated; validates; documented in docs/research/x32-edit-schema.md
- [ ] Header formats for .shw/.snp/.bnk with emulator-produced sample files in fixtures/formats/
- [ ] validate_scn.py --allow-short accepts the 134 embedded factory presets

## Log
- 2026-11-01 coordinator: created from X003 follow-ups.
