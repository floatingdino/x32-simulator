---
id: X025
title: Virtual soundcheck mode + daemon routing refresh
stage: S2
status: done
owner: agent-X025
depends: [X023, X03A]
branch: task/X025
---

## Goal
The core user story is "multitrack recording + the show's scene": scenes saved at the gig are usually in REC mode
(channels hear the stage box, e.g. Rivers.scn: AES50-B), so DAW tracks on card in 1-32 never reach the channels.
On the real console the engineer flips /config/routing to PLAY (virtual soundcheck). Provide that, plus the daemon
wiring that makes routing live:
1. Wire x32-engine `RoutingControl` into apps/x32-sim: refresh after scene loads and on routing-affecting changes
   (`affects(ParamId)`) from X32-Edit, off the RT thread.
2. Daemon option `--virtual-soundcheck` (and a control.sock command + status.json field for X054) that, without
   altering the scene's saved routing, makes the recorded sources play from card in: either by forcing PLAY mode in
   the engine or by mapping the scene's record sources (what card out 1-32 carried at the gig, per the /config/routing
   CARD/OUT blocks) back to card in 1-32 — so track N of a multitrack recorded from that console lands on the channel
   it came from even when the patch isn't 1:1. Document the rule; default ON for the simulator (configurable).
3. Saving the scene must keep its original REC/PLAY setting unless the user changed it in X32-Edit.

## Acceptance criteria
- [x] Rivers.scn with virtual soundcheck: card in N reaches the channel whose source was recorded on card out N
- [x] Toggling /config/routing from X32-Edit updates audio within a block, zero RT alloc
- [x] Saved scene routing unchanged by the virtual soundcheck mode
- [x] `make check` passes

## Log
- 2026-11-01 coordinator: created from X023 finding (Rivers is REC mode; DAW silent on channels as saved).
- 2026-11-01 coordinator (from X03A, engine.md contract): also attach the ParamStore + OSC server to the Console in apps/x32-sim (Console::attach_store); drive routing refresh from params::watch::ChangeWatch + RoutingControl::affects.
- 2026-11-01 agent-X025: started (worktree .claude/worktrees/x025). Engine side done: `routing/soundcheck.rs` (record map
  from /config/routing/CARD + user patch -> remap REC-mode input strips to card in N; PLAY untouched; outputs never
  remapped), `RoutingControl::{set_soundcheck, soundcheck_strips, affects_table, last_config}`,
  `ChangeWatch::hook_then` (wake after bump), `Console::{attach_store_consumer, detach_store}` (console rebuilds on a
  rate change keep the store's single RT consumer). Next: apps/x32-sim console_host.rs + wiring + e2e tests.
- 2026-11-01 agent-X025: done, status review (branch task/X025, main merged incl. X013/X033/X053).
  Daemon (apps/x32-sim): `console_host.rs` (new) = one `ParamStore` per daemon (`power_on()` then `--scene` via
  X011 `load_scene`, full scope) shared by the OSC server and every audio session's console (`attach_store`; the RT
  consumer moves to a console rebuilt on a rate change via `detach_store`/`attach_store_consumer`). Routing: store
  hook `ChangeWatch::hook_then(RoutingControl::affects_table, unpark)` wakes the `x32-routing` thread, which refreshes
  + publishes at once (measured UDP `/config/routing` -> table published ~0.5 ms debug, < 1 block; the next cycle runs
  it). Virtual soundcheck: default on, `--no-virtual-soundcheck`/`--virtual-soundcheck`, control command
  `soundcheck [on|off]`, `status.json` `virtual_soundcheck` + `routing` {switch, attached, card_strips,
  soundcheck_strips, published} (fixtures/control/status.json updated for X054). Rule documented in
  docs/research/routing.md ("Daemon wiring and virtual soundcheck") and `x32_engine::routing::soundcheck`: record
  map from the CARD blocks (+ user in/out) -> in REC mode every strip whose live source was recorded on card out N
  reads card in N; PLAY = the scene's PLAY blocks; outputs never remapped; store never written. Also `--dummy-tone
  CH,..` (dummy-clock test tone inputs) and x32-hostio `resolve` now taps p16/aes50a/aes50b (router outputs exist
  since X023).
  Files: apps/x32-sim/src/{console_host.rs (new), main.rs, osc.rs, audio.rs, control.rs},
  apps/x32-sim/tests/{soundcheck_daemon.rs (new), meters_loopback.rs (power-on faders: test pushes ch1-2 + main to
  0 dB first)}, crates/x32-engine/src/{routing/soundcheck.rs (new), routing/{mod,model,table}.rs, console.rs,
  params/{pipeline,watch}.rs}, crates/x32-engine/tests/{routing.rs, alloc_soundcheck.rs (new)},
  crates/x32-hostio/src/router.rs, docs/research/{routing,engine}.md, fixtures/control/status.json.
  Tests: `console_host::tests` (Rivers + soundcheck: card in 28 -> ch 24 "MD" -> P16 14, card in 24 not; OSC
  /config/routing + /ch/01/config/source from a UDP client change audio on the next block; scene saves back
  byte-identically incl. `/config/routing REC` after toggles; rate-change rebuild keeps store + routing),
  `audio::tests::dummy_clock_rivers_virtual_soundcheck_reaches_host_output` (dummy clock, tone on card 28 -> fake host
  device on p16/14, p16/15 silent), `tests/soundcheck_daemon.rs` (binary: status.json + control command),
  engine `rivers_virtual_soundcheck`, `soundcheck` unit tests, `alloc_soundcheck` (0 allocs/frees in 3000 cycles
  with store attached, routing refresh + soundcheck toggles). `make check` passes; cross clippy linux/windows clean.
  Behaviour change to note: the daemon's engine now follows the power-on store (faders down until a scene or
  X32-Edit raises them) instead of the X021 unity skeleton.
  Human check (not run: no GUI apps from agents): 1) `x32-sim --scene fixtures/Rivers.scn` (driver installed;
  virtual soundcheck is on by default; `x32-sim --ctl soundcheck` should say `32 strips from card in`). 2) Host
  output: e.g. `local/13-14 -> "<speakers>" 1/2` (Rivers local 13-16 = mtx 1/2 POST; or try `p16/14` = MD) via
  `reload-hostio`. 3) REAPER: output device "X32 Simulator", play the Rivers multitrack with track N -> out N.
  4) Expect the Rivers mix audible; in X32-Edit `/config/routing` still shows REC; switching it to PLAY keeps audio
  (Rivers PLAY = CARD 1:1); `x32-sim --ctl "soundcheck off"` in REC silences the channels (stage box).
  Proposed follow-ups: persist the soundcheck toggle in the state dir (X015/X054); X015 scene recalls from X32-Edit
  get routing refresh for free via the store hook; output delay; X054 menu toggle for `soundcheck on|off`.
- 2026-11-01 coordinator: merged (make check passes). Daemon now follows power-on store (faders down until scene/edit).
