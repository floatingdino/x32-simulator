---
id: X065
title: Bind remaining audio params (mono/link, solo masterctrl/mute, tape gains)
stage: S3
status: todo
owner: -
depends: [X03C]
branch: -
---

## Goal
Close the 6 gaps in docs/milestones/v0.3.md coverage table: /config/mono/link (M/C fader+mute follow main LR),
/config/solo/masterctrl and /config/solo/mute (research exact console behaviour, cite), /config/tape gainL/gainR/
autoplay (USB player/recorder gains). Regenerate the coverage table (X03C_WRITE_COVERAGE=1) to 0 gaps.

## Acceptance criteria
- [ ] Behaviour tests per param; coverage gaps = 0; `make check` passes

## Log
- 2026-11-01 coordinator: created from X03C.
