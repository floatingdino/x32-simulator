---
id: X065
title: Bind remaining audio params (mono/link, solo masterctrl/mute, tape gains)
stage: S3
status: done
owner: agent-X065
depends: [X03C]
branch: task/X065
---

## Goal
Close the 6 gaps in docs/milestones/v0.3.md coverage table: /config/mono/link (M/C fader+mute follow main LR),
/config/solo/masterctrl and /config/solo/mute (research exact console behaviour, cite), /config/tape gainL/gainR/
autoplay (USB player/recorder gains). Regenerate the coverage table (X03C_WRITE_COVERAGE=1) to 0 gaps.

## Acceptance criteria
- [x] Behaviour tests per param; coverage gaps = 0; `make check` passes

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
- 2026-11-01 agent-X065: done, `status: review`. Behaviour:
  * `/config/mono/link` ON: M/C FADER = own fader x DCAs x main LR fader x DCAs (M/C fader not moved); main LR's
    mute mutes M/C (POST, assigns, matrix sends) and, via `MuteState::mc_link` in `RoutingControl` (now affects
    `/config/mono/link`), its `+M` output taps.
  * `/config/solo/mute`: monitor output muted (LEVEL ramps to 0). `/config/solo/masterctrl` ("Use Master Fader"):
    while ON and any solo active, monitor level x live main LR fader (x DCAs), 0 when main LR muted; main LR output
    holds the fader / mute latched when the hold began (MixLogic::main_hold), released -> live (ramped). [I] parts
    listed in docs/milestones/v0.3.md Known gaps.
  * `/config/tape/gainL|gainR`: USB recorder input trim, `OutputRouter::REC_GAIN + 0/1` (linear) on outputs
    OUT_REC L/R, ramped over one block. `autoplay`: no audio effect (USB file player track sequencing).
  Files: crates/x32-engine/src/mix/{mute,compose,monitor,mod}.rs, params/console_map.rs, routing/{model,nodes}.rs,
  tests/{mix.rs,common/mixref.rs,alloc_mix.rs,alloc_monitor.rs}; apps/x32-sim/src/{coverage,audit}.rs;
  docs/milestones/v0.3.md (coverage table regenerated: GAP 0, 100.0 %), docs/research/{engine,signal-flow}.md.
  Tests: audit `mono_link_mc_follows_main_lr`, `solo_use_master_fader_and_monitor_mute`, `usb_recorder_trim`
  (over UDP OSC); engine `usb_recorder_trim_ramps`, Rivers reference steps with mono link, unit tests in mute.rs /
  monitor.rs; alloc bursts include the new fields. Merged main (X041k); `make check` passes.
  Proposed follow-ups: verify the [I] items on hardware (M/C mute under link, main-output hold under Use Master
  Fader); USB file player / recorder files if wanted.
- 2026-11-01 coordinator: merged (make check passes).
