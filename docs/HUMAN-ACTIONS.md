# Actions needed from the human (coordinator-maintained)

Agents never run sudo. Items here unblock tasks.

| # | Action | Unblocks | Status |
|---|---|---|---|
| 1 | Allow agent permissions for /Users/sam/code/x32-simulator (cargo, make, git, python3, swift, cmake, unzip, otool, strings, WebSearch/WebFetch) in `.claude/settings.local.json`, or keep auto mode on. The coordinator is not allowed to edit permission settings itself. | unattended running | open |
| 2 | (later, X020) Quit REAPER, `driver/build.sh && sudo driver/install.sh`, then `driver/verify.sh` | X020, X024 | pending X020 |
| 3 | (later, X014) Point X32-Edit at 127.0.0.1 and run the docs/milestones/v0.1.md checklist | X014 | pending |
