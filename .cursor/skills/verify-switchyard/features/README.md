# Switchyard CLI verification map

This directory is the maintained source for verifying the user-facing behavior of the `switchyard` CLI. Read this index before driving, then use the matching feature file as the recipe.

## Baseline preconditions

- Launch with `RUN_ID=<token> .cursor/skills/verify-switchyard/scripts/control-switchyard launch`.
- Read paths with `control-switchyard env`. The ledger is `$DB`, the source repo is `$REPO`, owned worktrees go under `$WORKSPACES`.
- Run `control-switchyard doctor` and require `doctor=healthy`.
- Never drive a ledger that this verification run did not create.
- Default runtime is FakeRuntime. Omit `--runtime confined-pi`.

## Driving conventions

- Start every recipe from a fresh launch unless its preconditions say otherwise.
- Prefer CLI flags and JSON fields over human log text.
- Treat every command as literal. Keep quoted names and flags unchanged.
- Run CLI actions through `CLI_LABEL=<label> control-switchyard cli -- <args>`.
- After a mutation, confirm with `mission status` or `mission export`.
- Restore nothing by editing SQLite. Isolation is a new `RUN_ID`.
- Do not remove proof artifacts during cleanup.

## Proof and skip reporting

- Capture the user action and the resulting state, not only the final JSON.
- CLI proof includes the command, stdout, stderr, and exit code under `/tmp/switchyard-verify-$RUN_ID/evidence/`.
- Mutation proof includes a read-only second view (`mission status` or `mission export`).
- Record the feature ID and entry point used with every artifact.
- Report an unreachable path with the attempted command and the unmet precondition.
- Do not report a skipped entry point as verified through a different path.

## Feature entry contract

Each feature file starts with an H1 title and one paragraph describing the user-visible behavior. It then uses exactly four H2 sections in this order.

1. `Sub-features` lists short IDs with one line for each behavior.
2. `How to get to it (user POV)` lists every user entry point.
3. `Driving it with control-switchyard` starts with `Preconditions:` and uses labeled bullets that pair each user action with an exact command and observable result.
4. `Gotchas` lists traps that can waste or invalidate a verification run.

Keep implementation details out of the map. Name only user paths, stable handles, required state, commands, and observable proof.

## Features

- [Create a mission](./create-mission.md) covers required acceptance, draft status, empty-acceptance refusal, and a second create while a mission is active.
- [Plan and approve](./plan-and-approve.md) covers `start_planning`, `mission plan --file`, `approve_plan`, and the FakeRuntime path through review approval.
- [Workspace and write](./workspace-write.md) covers owned worktree prepare, operator file copy in `implementing`, and the closed-phase refusal.
- [Status and export](./status-export.md) covers read-only status, ledger export, and status while another process holds the owner lock.
- [Pause, cancel, and successor](./pause-cancel-successor.md) covers pause/resume authorization, cancel settlement, and successor after a terminal mission.
