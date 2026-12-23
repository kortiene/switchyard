# Workspace and write

Workspace and write lets an operator create the attempt's owned worktree and, on FakeRuntime in `implementing`, copy one local file into that tree without bumping the mission revision.

## Sub-features

- `workspace-prepare` creates or reopens the owned worktree at the frozen base SHA.
- `write-copy` copies one regular file into the worktree.
- `write-phase-closed` refuses `mission write` before `implementing`.
- `write-revision-stable` leaves `mission.revision` unchanged after a successful write.

## How to get to it (user POV)

- Run `switchyard mission workspace --db <ledger> --mission <id> --attempt <attemptId> --root <dir>`.
- Run `switchyard mission write --db <ledger> --mission <id> --attempt <attemptId> --path <rel> --from <file>`.

## Driving it with control-switchyard

Preconditions:

- A draft mission exists, with `attemptId` from create.
- `$WORKSPACES` is an existing directory from launch.
- For the copy path, the mission is in `implementing` after [Plan and approve](./plan-and-approve.md) `approve_plan`.

- **Refuse write in draft.** Run `mission write --path note.txt --from <local file>` while `phase` is `draft`. Exit code `2`, stderr `error.category` is `operator_write_phase_closed`.
- **Prepare workspace.** Run `mission workspace --db "$DB" --mission "<missionId>" --attempt "<attemptId>" --root "$WORKSPACES"`. Exit code `0`, `workspace.state` is `ready`, `workspace.baseSha` equals the create `baseSha`, and `workspace.path` is a directory under `$WORKSPACES`.
- **Copy file.** Write `note\n` to `$SCRATCH/body.txt`. After `approve_plan`, run `mission write --path note.txt --from "$SCRATCH/body.txt"`. Exit code `0`, `write.path` is `note.txt`, `write.authoredBy` is `operator`, `mission.phase` is `implementing`.
- **Confirm bytes.** Read `$WORKSPACES/<attemptId>/tree/note.txt` or `write.workspacePath` joined with `note.txt`. The bytes match `body.txt`. `sha256sum` of that file matches `write.sha256`.
- **Confirm revision.** `mission status` revision equals the revision from `approve_plan`.
- **Proof.** Keep workspace stdout, write stdout, status stdout, and the copied file hash.

## Gotchas

- `--root` must be an existing canonical absolute directory outside the source checkout. Launch already creates `$WORKSPACES`.
- `mission write` is admitted only on FakeRuntime and only in `implementing`.
- Destination `--path` must be workspace-relative, with no `..`, `.`, `.git`, or symlink component.
- `--from` must be a regular file of at most 64 KiB.
- Status `workspace.state` `ready` is recorded readiness, not a live filesystem probe. Read the file bytes for write proof.
