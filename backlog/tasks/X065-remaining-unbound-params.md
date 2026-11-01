---
id: X065
title: Bind remaining audio params (mono/link, solo masterctrl/mute, tape gains)
stage: S3
status: in_progress
owner: agent-X065
depends: [X03C]
branch: task/X065
---

## Goal
Close the 6 gaps in docs/milestones/v0.3.md coverage table: /config/mono/link (M/C fader+mute follow main LR),
/config/solo/masterctrl and /config/solo/mute (research exact console behaviour, cite), /config/tape gainL/gainR/
autoplay (USB player/recorder gains). Regenerate the coverage table (X03C_WRITE_COVERAGE=1) to 0 gaps.

## Acceptance criteria
- [ ] Behaviour tests per param; coverage gaps = 0; `make check` passes

## Log
- 2026-11-01 coordinator: created from X03C.
- 2026-11-01 agent-X065: started. Research: `masterctrl` = X32-Edit "Use Master Fader" (solo option labels in the
  X32-Edit 4.4.1 binary: Exclusive (last), Solo follows Select, Select follows Solo, Channel/Mixbus/DCA Solo AFL,
  Use DIM for PFL, Use Master Fader); X32 manual 7.10.1 "allows the Main Fader/mute button to control the solo/mon
  output", preliminary manual: "master output level cannot be changed in this mode". `mute` = monitor mute
  (X32-Mix monitor tab). `mono/link` = Setup/Global link prefs "M/C depends on Main LR": main LR fader acts as a
  DCA on M/C (forum reports; mute [I]). `tape gainL/R` = USB recorder input trim L/R (manual 7.11.2), `autoplay`
  = USB player plays the next track (7.11.1) -> no audio effect. Implemented in MuteState (mc_link), MixLogic
  (MonoLink, main hold), MonitorLogic (MasterCtrl, Mute), OutputRouter (REC_GAIN); reference test steps added.
