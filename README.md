# Switchyard

Switchyard is built to turn a development task—usually a GitHub issue—into a
tested, reviewable pull request: a coding agent plans and edits the code, and
Switchyard keeps the workflow moving, saves progress, runs checks, and controls
Git and GitHub, publishing only with explicit approval. The Rust host does not
publish to GitHub yet. See [What works today](#what-works-today).

Switchyard is unreleased and has no users. There is no long-term coexistence
or user-compatibility promise.

> [!IMPORTANT]
> Active development is the Rust mission host under `crates/`. It keeps
> missions in a local SQLite ledger. The default runtime is FakeRuntime. The
> binary also offers an explicit, credential-free confined Pi runtime,
> `--runtime confined-pi`, which needs a Linux build with `pi-contract` and
> `linux-execution` and its confinement prerequisites; otherwise it fails
> closed. The host also supports explicit Rust-owned worktree
> preparation/recovery (S3-A1). The TypeScript package in `adw_sdlc/` is a
> frozen reference.

## Quick start (Rust host)

Prerequisites: Rust, which `rust-toolchain.toml` pins to 1.99.1 and rustup
installs automatically, and Git. The default FakeRuntime needs nothing else.

```bash
cargo build --locked -p switchyard
./target/debug/switchyard --help
./scripts/rust-verify.sh
```

Create a mission from a local Git repository and inspect it:

```bash
./target/debug/switchyard mission create --db mission.sqlite --repo . \
  --issue 1 --objective "Describe the change" --acceptance "Checks pass"
./target/debug/switchyard mission status --db mission.sqlite --mission <missionId>
```

`mission create` prints the `missionId`. `--acceptance` is required. Then
`mission command --kind start_planning` and `mission plan --file <plan>` move
the mission through planning. See the [CLI reference](./wiki/reference/cli.md#rust-prototype-cli).

`--runtime confined-pi` needs a Linux build with `--features pi-contract,linux-execution`
and the prerequisites in the [runtime install](./docs/rust-first/s3-pi-runtime-install.md).

`./scripts/rust-verify.sh` is the Rust check. It expects the committed Rust
1.99.1 toolchain in `rust-toolchain.toml` and runs `cargo fmt --all -- --check`,
Clippy, and `cargo test` for the default feature set. CI runs this as the
`rust-core` job inside `verify.yml`. The required `pi-bridge-contract` job also
checks the workspace with `pi-contract`; the required `execution-confinement`
job checks the Linux backend and bridge lifecycle. `rust-core` itself is not
in the current required-check set.

The frozen TypeScript reference has a separate check. From `adw_sdlc/`:

```bash
npm run verify
```

There is no root `package.json`. The stage list, Node 20.19.0 / 22 matrix, and
the Pi audit jobs are in
[Testing and CI](./wiki/reference/testing-and-ci.md). Package-level detail is
in the [package development guide](./adw_sdlc/README.md#development).

## What works today

The Rust host started as S1 ([#95](https://github.com/kortiene/switchyard/issues/95),
[#105](https://github.com/kortiene/switchyard/pull/105)) and has grown since.
`crates/switchyard-core` persists missions in an application-owned
SQLite ledger. By default, the `switchyard` binary drives them with
FakeRuntime.

- **Default FakeRuntime.** Create a mission from a local Git snapshot, admit
  commands, recover after restart, and record fake-runtime observations.
  `mission workspace` creates or reopens an attempt’s
  [owned worktree at its frozen base](./docs/rust-first/s3-workspace-ownership.md).
  Uncertain ownership blocks recovery and retains evidence. This does not
  enable agent commands or provide confinement. `mission write` copies one
  local file into that worktree and is admitted only on FakeRuntime.
  `mission export` writes a read-only ledger snapshot. `mission plan --file`
  admits a plan from a file. `mission successor` starts a new mission after a
  terminal one. With the default runtime the host does not call a model, write
  to GitHub, confine a process, or resume frozen state v1.
  `switchyard mission status` is read-only and does not take the owner lock.
- **Opt-in confined Pi.** With `--runtime confined-pi`, the binary runs the
  credential-free confined Pi runtime in a Linux sandbox. Without
  `--model-endpoint`, it runs the composed `s3-acceptance` scenario; with
  `--model-endpoint http://<loopback>:<port>/v1`, it runs the `product`
  fixture, which can reach that one loopback endpoint (for example through the
  operator forwarder in
  [`tools/model-forwarder/`](./tools/model-forwarder/README.md)). A mission
  created with `--plan-source operator` takes its plan from `mission plan --file`.
  Confined runs do not write to GitHub. See the
  [CLI reference](./wiki/reference/cli.md#rust-prototype-cli) and the
  [runtime install](./docs/rust-first/s3-pi-runtime-install.md).
- **Host verifier.** `mission verify` runs the frozen host verifier.
- **Read-only dashboard.** [`crates/switchyard-ui/`](./crates/switchyard-ui/)
  is a read-only native mission dashboard over the Rust ledger.
- **Not yet.** The Rust host does not yet complete a live-provider run or
  publish to GitHub.

The product objective is one recoverable, verified change: freeze an
objective, approve a plan, restart and recover the same attempt, repair a
failed verification within limits, and publish one pull request only with an
explicit approval. That outcome is milestone #94. The Rust host does not yet
complete it against a live model or publish to GitHub.

## Where the work stands

Status for S1–S8 and the native Rust agent runtime is the [delivery-plan status table](./docs/rust-first/delivery-plan.md#current-status).

Product milestone:
[#94](https://github.com/kortiene/switchyard/issues/94).

## Documentation

Read these before changing mission, recovery, or runtime behavior.

The wiki is an
[OKF v0.1](https://github.com/GoogleCloudPlatform/knowledge-catalog/blob/main/okf/SPEC.md)
bundle rooted at [`wiki/index.md`](./wiki/index.md). Validate it from
`adw_sdlc/` with `npm run wiki:check`. Maintenance rules are in
[`wiki/contributing/wiki-maintenance.md`](./wiki/contributing/wiki-maintenance.md).

- [Rust-first architecture and M1 scope](./docs/rust-first/README.md)
- [Delivery plan and gates](./docs/rust-first/delivery-plan.md)
- [Runtime protocol](./docs/rust-first/runtime-protocol.md)
- [CLI reference](./wiki/reference/cli.md#rust-prototype-cli)
- [S2 package audit (published package NO-GO, 2026-10-29)](./docs/rust-first/s2-feasibility.md)
- [S2 acceptance record (source-built candidate GO, 2026-11-02)](./docs/rust-first/s2-contract-gate.md)
- [S2 Host/outbox recovery probe (#119)](./docs/rust-first/s2-host-outbox.md)
- [Bounded composed S3 acceptance (credential-free fixture, 2026-11-10)](./docs/rust-first/s3-composed-acceptance.md)
- [Decision register](./wiki/decisions/invariants.md)
- [`wiki/index.md`](./wiki/index.md) — knowledge map.
- [Testing and CI](./wiki/reference/testing-and-ci.md)
- [`adw_sdlc/README.md`](./adw_sdlc/README.md) — TypeScript CLI and package reference.
- [`adw_sdlc/docs/UNIVERSAL.md`](./adw_sdlc/docs/UNIVERSAL.md) — kernel and project-pack architecture for that package.
- [`adw_sdlc/HANDOVER.md`](./adw_sdlc/HANDOVER.md) — historical status notes for the TypeScript port.

## Repository map

| Path | Role | What it is |
| --- | --- | --- |
| [`crates/switchyard-core/`](./crates/switchyard-core/), [`crates/switchyard/`](./crates/switchyard/) | Active | Mission library and host binaries: `switchyard`, `switchyard-execution-helper`, and `switchyard-bridge-launcher` (the last needs `pi-contract` and `linux-execution`). |
| [`docs/rust-first/`](./docs/rust-first/) | Active | Architecture, protocol, and gates. |
| [`scripts/rust-verify.sh`](./scripts/rust-verify.sh) | Active | Rust local gate. |
| [`scripts/ui-verify.sh`](./scripts/ui-verify.sh) | Active | Gate for `crates/switchyard-ui`: fmt, clippy, tests, and optional headless snapshots. Separate so the core gate never acquires GPU dependencies. |
| [`wiki/`](./wiki/) | Active | OKF v0.1 map. Concepts cite canonical sources; they do not replace them. |
| [`.github/workflows/`](./.github/workflows/) | Active | Legacy verification and the `rust-core` job in `verify.yml`; UI, operator model forwarder, package audit, source rebuild, full contract, and confinement workflows; plus the advisory `ai-review-advisory` workflow, which is not a required check. |
| [`adw_sdlc/`](./adw_sdlc/) | Reference | Frozen TypeScript engine: CLI, kernel, runners, and package docs. Kept while useful. |
| [`adw/`](./adw/) | Reference | Frozen state v1 schema and fixtures. |
| [`.adw/`](./.adw/) | Reference | Project pack. `.adw/prompts/` is generated; `npm run pack:check` owns that drift gate. |
| [`.pi/prompts/`](./.pi/prompts/) | Reference | Hand-maintained neutral prompt source. |
| [`.claude/commands/`](./.claude/commands/) | Reference | Generated byte mirror of `.pi/prompts/`. `npm run mirror:check` owns that drift gate. |
| [`.pi/extensions/adw-cockpit/`](./.pi/extensions/adw-cockpit/) | Reference | Optional Pi TUI. Read-only by default. |
| [`runtime/pi/`](./runtime/pi/) | Experimental | Published Pi Durable 1.4.0 audit. NO-GO evidence, not a runtime. |
| [`runtime/pi-source/`](./runtime/pi-source/) | Experimental | Pinned source candidate accepted by S2; credential-free bridge and confinement policy. Not the product default. |
| [`tools/model-forwarder/`](./tools/model-forwarder/) | Operator | D1(b) operator model forwarder, run outside Switchyard. Adds the provider credential and opens TLS to one pinned address; Switchyard never holds the key. |
| [`tools/confinement-probe/`](./tools/confinement-probe/) | Test | Linux confinement probe used by `execution-confinement`. |
| [`specs/`](./specs/) | Reference | Historical implementation specifications. |
| [`crates/switchyard-ui/`](./crates/switchyard-ui/) | Experimental | Read-only Rune mission dashboard over the Rust ledger, in the ADW Cockpit layout. Its own workspace and gate; see its README. |
| `web/`, `tests/acceptance/` | Deferred | Named in the plan. Not packages or commands in this checkout. The read-only native dashboard in `crates/switchyard-ui/` fills the `web/` slot. |
| [#42](https://github.com/kortiene/switchyard/issues/42), [#43](https://github.com/kortiene/switchyard/issues/43), [#44](https://github.com/kortiene/switchyard/issues/44) | Deferred | Demand-gated. No implementation in the cleanup track. |

`agents/` is git-ignored run output. Do not treat it as source.

## Direction and history

The accepted long-term engine is Rust, including a native Rust agent runtime
([decision, 2026-10-29](./wiki/decisions/invariants.md)). Pi Durable is a
proof-of-concept adapter only, not that runtime. The planned M1 shape is Pi
Durable 1.4.0 behind a sandboxed TypeScript bridge. Its source-built protocol
candidate is accepted for credential-free M1 work. The confined Pi runtime is
available as an explicit opt-in (`--runtime confined-pi`). Full S3 acceptance,
including reboot recovery, remains open, and no live-provider run has been
accepted.

The optional `pi-contract` feature also exposes a credential-free
[Host/outbox recovery probe](./docs/rust-first/s2-host-outbox.md) for #119.
The default CLI still uses FakeRuntime.

S2 is **GO for the credential-free source-built candidate**, accepted 2026-11-02.
See [the acceptance record](./docs/rust-first/s2-contract-gate.md). The
[published-package audit](./docs/rust-first/s2-feasibility.md) remains historical NO-GO evidence.

The TypeScript path and `runner-pi` are frozen (2026-10-29) and will be
retired with the TypeScript engine. Python compatibility is dropped. State v1
(`adw/state.schema.json`, `agents/<adw-id>/state.json`) is frozen as-is: no
further changes and no new consumers. Rust missions do not resume those runs.
Worktree lifecycle is owned by S3
([#97](https://github.com/kortiene/switchyard/issues/97)) in Rust. TypeScript
managed-worktree work is stopped.

Do not delete `adw_sdlc/` or `adw/` under these decisions. Cleanup of the Rust
tree is tracked in
[#109](https://github.com/kortiene/switchyard/issues/109). This page does not
repeat that queue. Normative mission transitions stay in the
[Rust-first architecture](./docs/rust-first/README.md#normative-mission-transitions).

## Legacy TypeScript reference

`adw_sdlc/` is frozen as of 2026-10-29: fixes only, and it will be retired.
`runner-pi` is part of that path. It is not the Pi Durable proof of concept
and not the native Rust runtime. The package is private and does not publish
a global CLI. Commands below run from `adw_sdlc/` after `npm ci`, with Node
`>=20.19`. Node `>=22.19` is required for the legacy Pi adapter.

The package default engine is `ts` (`DEFAULT_ENGINE`). `--engine py` fails
closed. Python compatibility is dropped; that default is not a promise that
the TypeScript engine remains the product.

A dry run does not look up the issue, load a runner, create run state, change
files, call GitHub, or spend model credits:

```bash
cd adw_sdlc
npm run issue -- 123 \
  --runner claude \
  --dry-run \
  --no-merge \
  --test-cmd "npm run verify"
```

The literal issue number `123` is safe in dry-run mode. A successful preview
only confirms that the local package and project pack load.

> [!WARNING]
> A live run can execute repository commands, edit files, post issue updates,
> push a branch, open a pull request, watch CI, and spend provider credits.
> Only target repositories you trust. Pass `--test-cmd` or `ADW_TEST_CMD`;
> this repository's default test command is empty.

Live-run prerequisites (`gh auth status`, a clean dedicated checkout, approval
to spend credits, and a `--no-merge` budget example) are in the
[package quick start](./adw_sdlc/README.md#quick-start), with the flag list and
managed-worktree commands. Historical evidence is in
[`adw_sdlc/PARITY.md`](./adw_sdlc/PARITY.md) and
[`adw_sdlc/MVP-READINESS.md`](./adw_sdlc/MVP-READINESS.md).

| Runner | Recorded role on this frozen path |
| --- | --- |
| **Claude** | Default runner for the reference package. Real issue-to-PR evidence is recorded. |
| **OpenCode** | Adapter with recorded real issue-to-PR runs. |
| **Codex** | Adapter implemented. The live ledger records an authentication blocker. |
| **Pi** (`runner-pi`) | Frozen legacy adapter. Run `babe0070` (issue #70, PR #73) is **partial** evidence only: it needed one scope fix from the owner. An unassisted Pi real-issue run is still owed. |

The reference pipeline is `setup → classify → plan → implement → tests →
resolve → e2e → review → patch → document → finalize → ci-fix → merge →
report`. Phase rules are in
[orchestration](./wiki/architecture/orchestration.md). The orchestrator, not
the agent, owns Git and GitHub. Runner children do not receive `GH_TOKEN` in
normal phased mode.

`--worktree` still exists on this path. Further TypeScript managed-worktree
development is stopped (2026-10-29). New lifecycle work is S3. See
[managed worktrees](./wiki/operations/managed-worktrees.md).

The [ADW Cockpit](./.pi/extensions/adw-cockpit/index.ts) is an optional
[Pi](https://github.com/earendil-works/pi) terminal dashboard on the same
frozen path. Its views are read-only by default. `/adw-run` is the explicit
state-changing command: it asks for confirmation and delegates to the
orchestrator. Design notes are in [`.impeccable.md`](./.impeccable.md).

## License

Switchyard is available under the [MIT License](./LICENSE).
