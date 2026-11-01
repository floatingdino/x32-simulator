# Backlog protocol (read before working a task)

Every task is one file `backlog/tasks/<ID>-<slug>.md` (IDs `X0xx`) with a YAML header:

```
id: X0xx
title: ...
stage: S0..S6
status: todo | in_progress | blocked | review | done
owner: <agent name or ->
depends: [X0yy, ...]
branch: <git branch or ->
```
followed by **Goal**, **Context**, **Acceptance criteria** (testable), **Log** (append-only, dated).
`python3 tools/backlog.py` lists tasks; `--ready` lists todo tasks whose deps are all done.

Rules for engineering agents
1. Only work tasks whose `depends` are all `done`. Record start in your task Log.
2. Atomic + resumable: append to the Log after each meaningful step (done, next, gotchas) so another agent can
   resume from the file alone. Commit early and often on branch `task/<ID>`.
3. Code tasks work in their own worktree: `git -C /Users/sam/code/x32-simulator worktree add
   .claude/worktrees/<id> -b task/<ID> main` (reuse it if it exists — you may be resuming). Research tasks may do the
   same and write only their named output files.
4. Finish with `status: review` + a Log entry listing files changed, how to test, test results, committed on the
   branch. The coordinator merges to `main` and sets `done`. Do not merge to main yourself.
5. Discovered extra work: don't expand scope; add a `Proposed follow-ups` list in the Log.
6. Never commit X32-Edit.app, firmware, fixture zips or large audio. Never run sudo; if something needs root,
   write the exact command into the Log and set `status: blocked`.
7. `make check` must pass before `review`; DSP tasks also run `make check-full`.
8. RT code: no alloc/lock/syscall/logging on audio threads; every DSP block has a unit test and a bench.
9. wing-simulator (`/Users/sam/code/wing-simulator`) is read-only reference: copy code from it, never modify it.

Coordinator rules: the coordinator does not edit a task file on `main` while its branch is in flight; in-flight
state lives in backlog/COORDINATOR.md. `tools/merge-union.py` is only for additive conflicts (Cargo.toml member
lists, `pub mod` lines, registrations); a conflict in real code goes back to the task agent to merge `main`.

Additional rules (from the Wing project, X006)
- FX families: each family adds its own `pub mod <family>;` line in crates/x32-blocks/src/models/mod.rs, one
  registration line per model, and its own `[[bench]]` block — keeps merges additive.
- Tests never hard-code FX slot latency; derive it from the model registry (`max_latency`).
- No test binds the real UDP port 10023 (use port 0 / ephemeral ports) so tests don't collide with a running daemon.
- Dev-only GPL analysis tools (e.g. Unicorn) must never ship in `make dist`. GPL sources (pmaillot X32-Behringer,
  OpenX32) are behaviour/fact references only: never copy their code.
- Never launch or drive GUI apps (X32-Edit, REAPER, the menu app) natively: the user is using the desktop. Write
  human steps into the Log instead. Use your own subfolder in the scratchpad (other agents share it).
- Never `git add -A` / `git add .` in the main checkout: the user keeps multi-GB multitrack sessions under fixtures/
  (gitignored). Stage explicit paths. Read-only use of those sessions in tests/tools is fine (env-var path, skipped if absent).
