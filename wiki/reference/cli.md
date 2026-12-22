---
type: CLI Reference
title: Command-line interface
description: The supported command families, common run flags, and safety-sensitive CLI behavior.
resource: https://github.com/kortiene/switchyard/blob/main/adw_sdlc/src/cli.ts
tags: [reference, cli, commands, flags]
timestamp: "2026-10-30T22:00:00Z"
---

# Entry points

Run commands from `adw_sdlc/`:

```bash
npm run issue -- <work-item-id> --dry-run
npm run issue -- <work-item-id> --runner claude
npm run issue -- <work-item-id> --resume --adw-id a1b2c3d4
```

`issue` is retained as a backward-compatible name even when the configured provider uses a different kind of work item. The TypeScript engine is the bundled reference, not a long-term coexistence or user-compatibility promise (accepted 2026-10-29). Selecting `py` fails closed because the Python sibling is not part of this distribution. Python compatibility is dropped. State v1 (`adw/state.schema.json`, `agents/<adw-id>/state.json`) is frozen: no further changes, no new consumers. `runner-pi` and the TypeScript execution path are frozen legacy (fixes only).

# Common run flags

| Flag | Effect |
| --- | --- |
| `--runner <id>` | Select `claude`, `codex`, `opencode`, or `pi`. |
| `--phases <csv>` | Override the configured/default phase order for this run. |
| `--resume --adw-id <id>` | Resume a known run and skip completed phases. |
| `--test-cmd <cmd>` | Set the deterministic repair/finalization test gate. |
| `--project-root <dir>` | Target another trusted repository's config, prompts, state, and worktree. |
| `--timeout <seconds>` | Abort each runner invocation after the limit. |
| `--max-budget-usd <amount>` | Apply the supported native or parent-side run budget behavior. |
| `--no-merge` | Leave a green change request open and resumable. |
| `--dry-run` | Validate and show the plan without running phases or mutating external state. |

Use `npm run issue -- --help` for the complete current flag list.

# Safety-sensitive flags

* `--inherit-env` bypasses the deny-by-default runner environment and can expose parent secrets.
* `--allow-dirty` bypasses the ordinary clean-working-tree precondition.
* `--force` permits work on an already closed work item.
* `--no-verify` skips the post-run closed-state verification.
* `--yes` suppresses merge confirmation and is mutually exclusive with `--no-merge`.

# Managed-worktree commands

TypeScript managed-worktree work is stopped (2026-10-29). S3 ([#97](https://github.com/kortiene/switchyard/issues/97)) owns worktree lifecycle natively in Rust. The current source still exposes conservative inspection and cleanup commands for opt-in managed runs:

```bash
npm run issue -- worktree list --json
npm run issue -- worktree status <adw-id> --json
npm run issue -- worktree remove <adw-id>
npm run issue -- worktree prune --dry-run
```

See the [managed-worktree playbook](/operations/managed-worktrees.md) before removal.

# Rust prototype CLI

S1 adds a separate `switchyard` binary. It is the active host in this checkout. It is not the TypeScript CLI above and it does not read ADW state. `switchyard mission status` is read-only. `switchyard mission create` records a local Git snapshot and does not call GitHub. FakeRuntime is the default adapter. `--runtime confined-pi` is an explicit opt-in for the confined Pi runtime. It runs the composed `s3-acceptance` scenario, or the `product` fixture when `--model-endpoint` is given. Omitting `--runtime confined-pi` keeps FakeRuntime, and a missing confinement prerequisite fails closed instead of falling back. `mission status` does not open a runtime. With the default plan source the CLI cannot record `plan_completed` for a confined attempt, because that observation belongs to the runtime. A mission created with `--plan-source operator` reaches `awaiting_plan_approval` through `mission plan --file`. S2 is GO for the credential-free source-built Pi candidate; see [#96](https://github.com/kortiene/switchyard/issues/96) and the [S2 acceptance record](../../docs/rust-first/s2-contract-gate.md). Command details live in the binary's `--help` output and in the [Rust-first S1 resolutions](../../docs/rust-first/README.md#s1-resolutions). The local Rust check is `./scripts/rust-verify.sh` from the repository root.

# Precedence

Explicit CLI values generally override canonical `ADW_*` environment variables, which override validated project-pack defaults. Deprecated `MX_AGENT_*` aliases remain compatibility inputs; conflicting canonical and legacy values fail loudly.

# Citations

[1] [CLI parser and usage text](https://github.com/kortiene/switchyard/blob/main/adw_sdlc/src/cli.ts)

[2] [CLI behavior tests](https://github.com/kortiene/switchyard/blob/main/adw_sdlc/test/cli.test.ts)

[3] [Environment alias handling](https://github.com/kortiene/switchyard/blob/main/adw_sdlc/src/env-vars.ts)

[4] [Rust host CLI](../../crates/switchyard/src/main.rs)
