---
id: X015
title: Shows, scenes, snippets, cues, libraries + persistence
stage: S1
status: done
owner: agent-X015
depends: [X011, X012, X016]
branch: task/X015
---

## Goal
X32 show management (/-show), 100 scene slots, snippets, cues, channel/effect/routing libraries (/-libs), scene safes, autosave of console state across daemon restarts.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] Save/recall scene from X32-Edit works (OSC loopback tests pass; human check with X32-Edit pending, see Log)
- [x] State persists across restart

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X016): .shw format pinned (fixtures/formats/sample.shw, relative /-show/showfile/ lines); load data/schema/x32-defaults-internal.scn for -prefs/-stat/-libs defaults; human follow-up: diff real console show/snippet/preset saves vs fixtures/formats.
- 2026-11-01 coordinator (from X012): implement x32-proto Library trait (/copy /add /save /load /rename /delete currently answer failure); handle /-action/goscene|gocue|gosnippet; define when a cue exists.
- 2026-11-01 coordinator (from X011): build snippet line layout from filter masks (only first two channel filter bits confirmed); recall settings plug into X011's per-parameter guard; scene safes groups mapping needs hardware confirmation.
- 2026-11-01 agent-X015: started in worktree .claude/worktrees/x015 (branch task/X015). Limits verified from the schema:
  cues 000-499, scenes 000-099, snippets 000-099, `/-libs/{ch,fx,r}/001-100` (no `/-libs/mon` in the X32 tree).
- 2026-11-01 agent-X015: snippet layout pinned by emulating X32-Edit's `SnippetControl::saveBit` once per filter bit
  (107 runs, Unicorn venv in the scratchpad, never committed) plus an all-on run, committed as
  `fixtures/formats/sample-all.snp` (68 kB, X32-Edit writer output at power-on). Rule written up in
  docs/research/x32-edit-schema.md §6. Commit e197be6: `crates/x32-model/src/show.rs` (entries, cues, `.shw`,
  `snippet_layout`, `StripSafes`, `recall_scene`/`recall_snippet`), `tests/show.rs`.
- 2026-11-01 agent-X015: daemon side committed (fb9c0ff + tests): `apps/x32-sim/src/persist.rs` (state dir layout,
  atomic writes, `state.scn` = scene + `/-prefs` `/-show` `/-libs` trees, debounced autosaver thread fed by a lock-free
  change counter hook), `apps/x32-sim/src/library.rs` (`ShowLibrary`, the x32-proto `Library`), `osc.rs` start-up
  (power_on -> restore state.scn unless `--fresh` -> reconcile entries with files -> autosaver -> `--scene` on top ->
  OSC server with the library), control commands `shows`, `show-save`, `show-load`, `show-new`, `strip-safes`.
  x32-proto: `Library::action` (default no-op) gets every set of `/-action/<x>` (OSC set or `/` line); showdump cue
  existence aligned with the show writer (numb != 0). RT engine untouched: recalls are store sets with ORIGIN_LOCAL
  (pushed to every /xremote client, requester included).
- 2026-11-01 agent-X015: DONE, status review.
  Files: crates/x32-model/src/{show.rs,lib.rs,files.rs,scene.rs}, crates/x32-model/tests/show.rs,
  crates/x32-proto/src/service.rs, apps/x32-sim/src/{persist.rs,library.rs,osc.rs,control.rs,main.rs},
  apps/x32-sim/tests/persistence.rs, fixtures/formats/sample-all.snp, docs/research/{x32-edit-schema.md,protocol.md}.
  State dir: `state.scn`, `shows/current/NNN.scn|.snp`, `shows/<Name>.shw` + `<Name>.NNN.scn|.snp`,
  `libs/{ch,fx,r}/NNN.{chn,efx,rou}`.
  Semantics chosen (protocol.md §8 is silent): indices 0-based; `/save scene` keeps the entry's safes; `/save snippet`
  uses the masks the client set on the entry (empty masks save an empty snippet); scene recall uses the entry's safes
  + `/-prefs/safe_masterlevels` (ON at power-on) + strip safes; snippet recall ignores scene safes; `/copy` of a
  libchan with a mask replaces the preset's low scope bits; `/delete` of an empty slot fails; `initall` resets the mix
  to power-on but keeps show and libraries; `initshow`/`initlib` delete the files.
  Tests: `make check` passes (fmt, clippy -D warnings, all tests); clippy also clean for x86_64-unknown-linux-gnu and
  x86_64-pc-windows-msvc. Loopback (apps/x32-sim/src/library.rs tests, ephemeral port, temp state dir): scene
  save/recall/goscene with safes and strip safes, copy/rename/delete; snippet save from masks + recall; cues add
  (sorted)/gocue/rename/delete; libchan/libfx/librout save/load/copy/rename/delete, libmon fails; show save ->
  new -> load round trip and X32-Edit's sample.shw import; reconcile; init actions. Restart:
  apps/x32-sim/tests/persistence.rs runs x32-sim twice on a temp state dir. Model: sample.shw and sample.snp /
  sample-all.snp reproduced byte for byte.
  Human check (not done, needs the desktop): start `x32-sim --dummy-clock` (default state dir), connect X32-Edit
  4.4.1, Scenes window: save the current state to scene 1 with a name, move a fader, recall scene 1 -> the fader
  returns in X32-Edit; set a safe column on scene 1, move a fader of that group, recall -> it stays; quit and restart
  x32-sim, reconnect -> scene list and fader positions survive. Also confirm X32-Edit's online snippet save sends the
  masks (`/-show/showfile/snippet/NNN/eventtyp...`) before `/save snippet`, and whether it uses `/load` or
  `/-action/goscene` for recall (both work).
  Proposed follow-ups: confirm channel-safe semantics and their OSC address on hardware (StripSafes is only
  settable from the control socket); expose show name/position in status.json for X054; `/-action/savestate` could
  force an immediate autosave; snippet/scene file name export for X052's console-compatible save.
- 2026-11-01 agent-X015: merged main (X013 meters, X053 x32-diff) into task/X015. Conflicts in apps/x32-sim/src/
  main.rs and osc.rs resolved keeping both: `osc::start(opts, state_dir, bank, log)` builds power-on store ->
  restore state.scn -> library reconcile -> autosaver -> `--scene`, and the server's `ServiceConfig` carries both
  `library` and `meters: meter_source(opts, bank)`; `--fresh` and `--synthetic-meters` both parsed; main.rs keeps
  X013's LevelBank/`args.audio.meters` wiring (change kept to the `osc::start` call line). `make check` passes.
  Status stays review.
- 2026-11-01 agent-X015: merged main again (X025 daemon restructure). Resolved control.rs (both command sets:
  `soundcheck` + `shows`/`show-save`/`show-load`/`show-new`/`strip-safes`), main.rs and osc.rs keeping X025's
  single-store ownership: main builds `power_on()` + `ConsoleHost::prepare(&mut store)` and passes the store into
  `osc::start(opts, state_dir, store, bank, log)`, which attaches the OSC feed + autosave counter, restores state.scn
  (unless `--fresh`), opens/reconciles the show library, spawns the autosaver, applies `--scene` (X025's
  `load_scene_file`), starts the OSC server, and returns `ConsoleState { store, library, server, .. }`; main hands
  `console.store` to `prep.start(..)`, so recalls, autosave and the engine share one store. console_host tests use
  a temp state dir with `fresh`/no autosave. `make check` passes. Soundcheck is not persisted: it is ConsoleHost
  state, not a store parameter, and `--virtual-soundcheck` defaults on without an "unset" state; proposed follow-up
  (persist it in the state dir and make the flag tri-state). Status stays review.
- 2026-11-01 coordinator: merged after second re-merge (make check passes).
- 2026-11-01 coordinator (from milestones): (post-done note) /-stat surface state not persisted across restart; /node for console-only /-stat paths returns only the path.
