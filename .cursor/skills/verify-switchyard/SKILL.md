---
name: verify-switchyard
description: Drive the Switchyard Rust CLI (`switchyard`) the way an operator does, on an isolated FakeRuntime ledger, and capture JSON evidence. Use when proving mission create, plan, workspace, write, status, export, pause, cancel, or successor behavior.
---

# Verify Switchyard

Switchyard's primary user surface is the `switchyard` CLI in `crates/switchyard`. The default runtime is FakeRuntime. `mission status` and `mission export` are read-only. Mutating commands take an exclusive flock on `<db>.owner.lock`. The read-only dashboard in `crates/switchyard-ui` is a secondary surface; this skill drives the CLI. The frozen TypeScript package in `adw_sdlc/` is not the product host.

Each `switchyard` invocation is short-lived. Launch means build the binary once, seed an isolated Git repo, and keep one scratch ledger for the run. Drive each command in its own process. Two verification runs can proceed side by side when they use different `RUN_ID` values, because each run owns its own `--db` path. Never drive a ledger this run did not create. Never point `--db` at a developer's `mission.sqlite`.

The helper is `.cursor/skills/verify-switchyard/scripts/control-switchyard`. It is executable. Run it from the repository root.

## Launch

Pick a unique `RUN_ID` (letters, digits, hyphen). Then:

```bash
export RUN_ID="proof-$(date -u +%Y%m%dT%H%M%SZ)"
.cursor/skills/verify-switchyard/scripts/control-switchyard launch
```

Launch runs `cargo build --locked -p switchyard`, creates `/tmp/switchyard-verify-$RUN_ID/scratch/` with a Git repo that already has one commit, and leaves the ledger path empty until `mission create`. Ready means `./target/debug/switchyard --version` prints `switchyard 0.1.0` and the scratch repo has a `HEAD`. There is no server to wait on.

Print the paths this run owns:

```bash
.cursor/skills/verify-switchyard/scripts/control-switchyard env
```

Teardown is Cleanup below. After a failed drive, still run cleanup so scratch state does not linger. Evidence stays.

## Doctor

```bash
.cursor/skills/verify-switchyard/scripts/control-switchyard doctor
```

Doctor is read-only. It checks that this run's binary exists and reports `switchyard 0.1.0`, that the scratch Git repo is present, that `mission status` can read the ledger when the file exists, and that a recorded `mission lock` holder is still alive. `doctor=healthy` means the instance is worth driving. If doctor fails, do not drive.

## Drive

Read [features/README.md](features/README.md), then the matching feature file. Drive only through the helper so stdout, stderr, exit code, and the command line land in the evidence directory.

```bash
CLI_LABEL=status .cursor/skills/verify-switchyard/scripts/control-switchyard cli -- mission status --db "$DB"
```

`$DB`, `$REPO`, and `$WORKSPACES` come from `control-switchyard env`. A non-zero `switchyard` exit is a result, not a helper crash: refusals use exit 2 and print JSON on stderr with `"ok":false`. Exit 3 means the command was recorded and the workspace blocked dispatch.

Stable handles are the CLI flags and JSON fields, not log prose:

- Phase: `mission.phase` on mutating commands, `missions[0].phase` on `mission status`
- Identity: `mission.missionId`, `mission.attemptId`, `mission.revision`
- Plan: `mission.planDigest`
- Workspace: `workspace.state`, `workspace.path`
- Errors: stderr `error.category`

`--acceptance` is required on `mission create` and must not be empty or whitespace-only. `mission command` needs `--expected-revision` from the latest status. `approve_plan` needs `--payload '{"planDigest":"<digest>"}'`. `approve_review` needs `--payload '{"digest":"<contentDigest>","rationale":"..."}'`. `resume` needs `--payload '{"authorized":true}'`. `publish` needs `--payload '{"targetBranch":"...","baseBranch":"...","authorized":true}'` and still does not write to GitHub on this host.

Default FakeRuntime path used by the map:

1. `mission create`
2. `mission command --kind start_planning`
3. `mission plan --file <plan> --quiescent true`
4. `mission command --kind approve_plan`
5. `mission workspace` then `mission write` while `implementing`
6. `mission notify --json-body '{"kind":"implementation_settled","quiescent":true}'`
7. `mission notify` of `verification_pass` with the current `contentDigest` (default verifier `switchyard.verifier.v1` does not execute)
8. `mission command --kind approve_review`

`mission verify` needs `switchyard.verifier.rust-verify.v1` and Linux confinement. Do not treat a default-verifier `verifier_gate_unavailable` refusal as a failed review path.

## Evidence

Proof artifacts live in `/tmp/switchyard-verify-$RUN_ID/evidence/`. Each `cli` call writes:

- `evidence/cli/<utc>-<label>.cmd`
- `evidence/cli/<utc>-<label>.stdout`
- `evidence/cli/<utc>-<label>.stderr`
- `evidence/cli/<utc>-<label>.exit`

Standards:

- Drive the real CLI, not `Host` internals or test-only endpoints.
- Capture the command and the resulting `mission status` or `mission export`, not only the mutating command's stdout.
- Check side effects the operator can observe: ledger phase, worktree file bytes, export document, original repo `HEAD` unchanged.
- FakeRuntime `mission notify` is a production observation path for the default runtime. It is not a mock. Confined Pi, live model calls, and GitHub publication are out of scope for this skill until those surfaces work on the default host.
- `mission status` is read-only and does not take the owner lock. Use it as the second view after a mutation.

## Cleanup

```bash
.cursor/skills/verify-switchyard/scripts/control-switchyard cleanup
```

Cleanup kills only the `mission lock` pid this run recorded, then deletes `/tmp/switchyard-verify-$RUN_ID/scratch/` and the state file. It does not kill by process name. It does not delete `/tmp/switchyard-verify-$RUN_ID/evidence/`. After cleanup, confirm the evidence files from the proof are still there.

## Helpers

```bash
.cursor/skills/verify-switchyard/scripts/control-switchyard launch
.cursor/skills/verify-switchyard/scripts/control-switchyard doctor
.cursor/skills/verify-switchyard/scripts/control-switchyard env
CLI_LABEL=<label> .cursor/skills/verify-switchyard/scripts/control-switchyard cli -- <switchyard args>
.cursor/skills/verify-switchyard/scripts/control-switchyard seed-plan-file
.cursor/skills/verify-switchyard/scripts/control-switchyard hold-lock
.cursor/skills/verify-switchyard/scripts/control-switchyard release-lock
.cursor/skills/verify-switchyard/scripts/control-switchyard cleanup
```

`seed-plan-file` writes `implement the ledger\n` to the scratch plan path and prints that path. `hold-lock` starts `switchyard mission lock` for this run's ledger so a second writer can be shown to fail with `second_active_owner`. Release it before cleanup if the recipe acquired it.

Keep the map honest with `/maintain-verification-skill` after CLI flags, phases, or JSON fields change.
