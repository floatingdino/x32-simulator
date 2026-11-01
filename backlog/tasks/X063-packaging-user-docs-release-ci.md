---
id: X063
title: Packaging, user docs, release CI
stage: S6
status: done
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
- [x] make dist works; release workflow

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
- 2026-11-01 agent-X063: **review**. Branch task/X063 (main merged twice, incl. X041g harness fix and X056).
  Done:
  * Packaging (forked from wing-simulator T073): `make dist` -> tools/dist/dist.sh -> dist/X32Simulator-<ver>/
    (release x32-sim/x32-render/x32-diff in bin/, ad-hoc signed driver, X32SimMenu.app with all three tools in
    Contents/Resources/bin and no repo root in Info.plist, docs/user, README, hostio.example.toml, install.sh,
    install-driver.sh, uninstall.sh, VERSION, SHA256SUMS; codesign --verify, `--version` of every tool). Never sudo.
    install.sh installs into $HOME only (app -> ~/Applications, tools -> ~/.local/bin, driver+docs+scripts ->
    ~/Library/Application Support/X32Simulator/kit) and **prints the one sudo step**
    `sudo ".../kit/install-driver.sh"` (root-only script: copy driver to /Library/Audio/Plug-Ins/HAL, chown,
    kickstart coreaudiod; `--remove` removes). uninstall.sh removes app/tools, asks before quitting a running daemon,
    prints the one sudo removal command, `--purge-state` moves state to the Trash. tools/dist/dist-tools.sh
    (Linux/Windows CLI archive), get.sh / get.ps1 one-line installers, .github/workflows/release.yml (tag vX.Y.Z,
    macos-26 dist + linux x86_64/aarch64 + windows tools, pinned installers, SHA256SUMS.txt).
    `make app` / build.sh also bundle x32-render.
  * CI: `doc` job (`make doc` = `RUSTDOCFLAGS=-D warnings cargo doc --no-deps --workspace`), macOS job for script
    syntax + menu app Swift tests. Fixed ~220 rustdoc errors: evidence markers in doc comments escaped `\[I]` etc.
    (CLAUDE.md now says so), private/broken links (swap Mailbox, strip stereo_tap, rack SlotCell, limiter latency,
    Oversampler4x, truq mag_db, Eq/render/reference disambiguation, combo Head).
  * `scene-load <abs path>` control command (control.rs, main.rs `scene_load`): X011 loader into the live store, full
    scope like --scene; routing watch republishes; status `scene_file` updated; `x32-sim --ctl "scene-load rel.scn"`
    absolutizes against the caller's cwd. Menu app: "Load Scene…" uses it (falls back to the old restart when the
    daemon answers unknown command). Menu: '+'-joined host-output routes now load (TapRef.parseJoined /
    HostRoute.parseAll split into one editable route per tap, adjacent parts merged).
  * console_host_tests temp state dirs removed on drop (TempDir guard). (~450 stale x32sim-x015-*host* dirs from
    earlier runs remain in $TMPDIR; harmless, safe to delete.)
  * README.md (what it is, quick start, limitations, build), docs/user/index.md (one row per page; loudness.md
    added; X051 adds recording.md as a new row), docs/user/getting-started.md.
  Tests: `make check` pass (928 tests); `make doc` clean; clippy -p x32-sim for windows-msvc and linux-gnu clean;
  `swift test` 32 pass; smoke.sh ok; `make dist` ok (15 MB); install.sh into scratch dirs ok, uninstall --dry-run
  ok, install-driver.sh refuses non-root; dist-tools.sh macos-arm64 archive ok.
  Assumption: GitHub repo `floatingdino/x32-simulator` (no git remote configured; X32SIM_REPO overrides) in
  get.sh/get.ps1/README.
  Human steps (not run by the agent; root): to install a dist build: `make dist`, then
  `dist/X32Simulator-0.1.0/install.sh`, quit audio apps, run the printed
  `sudo "$HOME/Library/Application Support/X32Simulator/kit/install-driver.sh"`; open ~/Applications/X32SimMenu,
  Start, menu > Load Scene… on a running daemon should load without a restart; open a hostio.toml with a
  `card/31+card/32` route in Host Output Routing (it should show as an editable route). First release: push tag v0.1.0
  (repo must exist on GitHub with Actions enabled).
  Proposed follow-ups: keep unchanged device bridges running across hostio reload (from X022, not done here);
  Developer ID signing/notarisation if one becomes available; a CI job running `make dist` on PRs (needs cmake +
  network for libASPL).
- 2026-11-01 coordinator: merged (make check passes). GitHub repo assumed floatingdino/x32-simulator (matches wing-simulator owner); no remote yet.
