# Delivery plan: One Recoverable, Verified Change

Tracker: [#94](https://github.com/kortiene/switchyard/issues/94). Architecture: [Rust-first prototype](README.md). Protocol: [initial v0 contract](runtime-protocol.md). Disposition updated 2026-11-02; see [#109](https://github.com/kortiene/switchyard/issues/109) for current disposition.

## Current status

This table is the status source of truth (updated 2026-12-22). S2 acceptance is recorded separately in [the contract gate](s2-contract-gate.md), and bounded composed S3 acceptance is recorded in [s3-composed-acceptance.md](s3-composed-acceptance.md). This does not change normative transitions or record a live run. Test-only PRs do not get new slice docs.

| Work | Status |
| --- | --- |
| S1 ([#95](https://github.com/kortiene/switchyard/issues/95), [#105](https://github.com/kortiene/switchyard/pull/105)) | Implemented. Mission ledger, command outbox, and fake runtime: `crates/switchyard-core/` and `crates/switchyard/` persist missions and drive them with a fake runtime. No model calls, GitHub writes, state v1 resume, or confinement. |
| S2 ([#96](https://github.com/kortiene/switchyard/issues/96)) | **GO for the credential-free source-built candidate**, accepted 2026-11-02. See the [reviewed revision and evidence](s2-contract-gate.md). The published-package audit remains NO-GO. |
| S3 ([#97](https://github.com/kortiene/switchyard/issues/97)) | S3-A1 adds explicit [worktree ownership/recovery](s3-workspace-ownership.md). S3-A2 adds [simulated effect receipts](s3-execution-receipts.md). S3-A3 adds a [Linux confinement feasibility probe](s3-linux-confinement.md). S3-A4 adds a non-default [confined Linux ExecutionEnv](s3-linux-execution-contract.md) with durable quiescence evidence. S3-A5 adds [supersession of an abandoned decision](s3-execution-supersede.md) after fresh quiescence and a workspace digest. Track A is delivered within its documented scope: owned worktrees, effect receipts, a non-default Linux backend, and evidence-backed recovery. FakeRuntime stays the product default. Track B slices B1–B6 are delivered. Track B adds confined write/process recovery, the non-default [Rust-owned bridge lifecycle](s3-bridge-lifecycle.md), the [bridge confinement harness](s3-bridge-confinement.md), and [model-endpoint egress](s3-model-egress.md) (S3-B6), which stays off unless the host sets one endpoint. [Follow-up #151](s3-bridge-cgroup-retention.md) bounds recorded bridge leaves while preserving current recovery identities and recovery evidence. S3 is not complete: bounded acceptance of the [composed Host/Pi/Linux evidence](s3-composed-acceptance.md) (#156, delivered by #157 at `65a7ce7`) was recorded 2026-11-10 for that credential-free fixture only; the artifact stays `PENDING_REVIEW`. Confined [operator-stop admission](s3-pi-stop-admission.md) is tested on that path only and does not enable Pi. The confined runtime root is a [relocatable, digest-pinned install](s3-pi-runtime-install.md); the compile-time source-tree lookup is retired. The confined Pi runtime is now an explicit CLI opt-in, `--runtime confined-pi` ([runtime install](s3-pi-runtime-install.md)); with [`--model-endpoint`](s3-model-endpoint-wiring.md) it runs the `product` fixture, and the [operator model forwarder](../../tools/model-forwarder/README.md) adds the provider credential outside Switchyard. #97 closed as completed on 2026-11-13. Full S3 acceptance and reboot recovery remain open. TypeScript managed-worktree work is stopped. |
| S4 ([#98](https://github.com/kortiene/switchyard/issues/98)) | Partly implemented. S4-A ([#172](https://github.com/kortiene/switchyard/issues/172), closed 2026-11-15) freezes attempt inputs, stores and checks the plan digest, and adds plan approval, revision, rejection, `mission plan --file`, and successor attempts ([architecture](README.md#s4-a-resolutions-slice-172a)). An operator plan source on a confined host is delivered ([#219](https://github.com/kortiene/switchyard/issues/219)). S4-B to S4-E ([#173](https://github.com/kortiene/switchyard/issues/173)–[#176](https://github.com/kortiene/switchyard/issues/176)) and #98 remain open. |
| S5 ([#99](https://github.com/kortiene/switchyard/issues/99)) | Partly implemented. `mission verify` is the host gate for `switchyard.verifier.rust-verify.v1` and runs the verifier on a settled confined ledger ([architecture](README.md#verification-and-delivery)). #99 remains open. |
| S6 ([#100](https://github.com/kortiene/switchyard/issues/100)) | Open. The Rust host does not publish to GitHub. |
| S7 ([#101](https://github.com/kortiene/switchyard/issues/101)) | Partly implemented. The read-only native dashboard ([`crates/switchyard-ui/`](../../crates/switchyard-ui/README.md)), `mission export`, and `mission write` (FakeRuntime only) are delivered. #101 remains open. |
| S8 ([#102](https://github.com/kortiene/switchyard/issues/102)) | Open. The confined-Pi dogfood ([#223](https://github.com/kortiene/switchyard/issues/223)) and live-provider prerequisites ([#166](https://github.com/kortiene/switchyard/issues/166), [#167](https://github.com/kortiene/switchyard/issues/167)) remain open. |
| Native Rust agent runtime | Accepted long-term target (2026-10-29). Not implemented. A published-package NO-GO does not select the TypeScript engine instead. Replacing the proof-of-concept adapter needs its own reviewed gate. The proposed contract is [runtime-adapter-contract.md](runtime-adapter-contract.md); it is not accepted, adds no trait, and does not change the FakeRuntime default. |

## Implementation sequence

Use focused PRs in dependency order. S1's domain with a fake runtime is complete in [#105](https://github.com/kortiene/switchyard/pull/105), closing [#95](https://github.com/kortiene/switchyard/issues/95). Next prove separate bridge confinement and product Pi-to-Linux integration in [#97](https://github.com/kortiene/switchyard/issues/97), before live effects. S2 is GO for the credential-free source-built candidate; see the [reviewed revision and evidence](s2-contract-gate.md).

| Slice | Issue | Depends on | Reviewable outcome |
| --- | --- | --- | --- |
| S1 | [#95](https://github.com/kortiene/switchyard/issues/95) | Planning review | Create the smallest runnable Rust host that can create, inspect, and recover a mission using a fake runtime. |
| S2 | [#96](https://github.com/kortiene/switchyard/issues/96) | #95 | Proof-of-concept gate: a pinned Pi Durable 1.4.0 session, behind the sandboxed TypeScript bridge, controlled and recovered by Rust. Not an end-state runtime decision. |
| S3 | [#97](https://github.com/kortiene/switchyard/issues/97) | #95, #96 | Let the proof-of-concept runtime use coding tools while Rust owns the filesystem/process boundary, trusted credentials, and worktree lifecycle. TypeScript managed-worktree work is stopped. |
| S4 | [#98](https://github.com/kortiene/switchyard/issues/98) | #95, #96, #97 | Run the mission lifecycle in Rust while Pi owns only its agent session and internal tasks. |
| S5 | [#99](https://github.com/kortiene/switchyard/issues/99) | #97, #98 | Make verified and approved states depend on observed content and host-controlled checks rather than agent messages. |
| S6 | [#100](https://github.com/kortiene/switchyard/issues/100) | #99 | Produce one explicitly authorized PR and recover safely when a GitHub response is lost. |
| S7 | [#101](https://github.com/kortiene/switchyard/issues/101) | #98, #99, #100 | Expose the complete mission experience without putting authority in the browser. |
| S8 | [#102](https://github.com/kortiene/switchyard/issues/102) | #95, #96, #97, #98, #99, #100, #101 | Close the milestone only with evidence that interruption, verification, and delivery boundaries hold. |

The issue checklist is the operational source for progress. This document explains sequencing and milestone acceptance; it must not be marked implemented merely because issues or tests exist.

## S2 integration gate and fallback

S2 is the proof-of-concept gate for pinned Pi Durable 1.4.0 behind the sandboxed TypeScript bridge. Switchyard is unreleased and has no users. Rust is the sole long-term engine, including a native Rust agent runtime. GO means this proof of concept may be used for downstream M1 live work behind the replaceable adapter. GO does not make Pi Durable the end state, and it does not create a TypeScript coexistence or user-compatibility promise. `adw_sdlc/` stays only as a reference while useful. `runner-pi` and the TypeScript execution path stay frozen legacy (fixes only).

| Term | Meaning for this gate |
| --- | --- |
| Pi Durable 1.4.0 behind the sandboxed TypeScript bridge | Proof-of-concept runtime. The GO/NO-GO rows below test this adapter only. |
| Native Rust agent runtime | Long-term target behind the same replaceable adapter. A NO-GO does not demote this target and does not select the TypeScript engine instead. |
| `adw_sdlc/` | Reference while useful. No long-term coexistence or user-compatibility promise. |
| State v1 | Frozen (`adw/state.schema.json`, `agents/<adw-id>/state.json`): no further changes, no new consumers. Python compatibility is dropped. |

S2 records GO or NO-GO in its issue and evidence ledger with exact source/package/Node identities, commands, results and unresolved constraints. The [2026-10-29 package audit](s2-feasibility.md) records NO-GO for published 1.4.0: its source/API does not match the inspected baseline. The [S2-E contract gate](s2-contract-gate.md) now assembles source-build, Host, effect, cancellation and recovery evidence in `pi-bridge-contract`. The matrix was accepted on 2026-11-02 for merged #141 at `c19a5ea`; the exact pins, CI run and bounded GO are recorded there. Required-check enforcement is the separate administrator task [#142](https://github.com/kortiene/switchyard/issues/142). The diagnostic `pi-package-audit`, source rebuild and partial probe are not acceptance decisions. An unproven mandatory property is NO-GO, not a warning.

| Required proof | NO-GO condition |
| --- | --- |
| Reproducible installation | No installable, integrity-locked package/source combination matching the reviewed baseline, or undocumented source/package divergence |
| Public recovery APIs | Cannot reopen and inspect persisted submissions/live work or deduplicate admission without private table access; cursor replay is optional if snapshot resync is proven |
| Stable tool-effect identity | Cannot recover the same durable Pi tool-task identity/effect-key mapping across replay and route it to Rust receipts |
| Controlled registry/execution | Required coding tools bypass the Rust ExecutionEnv, or the bridge cannot disable arbitrary extension/code loading under the stated allowlist |
| Observable shutdown | Cannot distinguish answered/idle/abort settlement, or cannot expose enough ownership/process state for host-supervised stop and recovery |
| Protocol correctness | Lost acknowledgment, restart, identity conflict, stale-generation or bounded transport tests fail under the pinned runtime |

Package 1.4.0 is an inspected source baseline, not a waiver for a missing release. A different published version or reproducible source build may be proposed with exact integrity/provenance and a compatibility delta; review and update the pinned baseline, then rerun the full S2 gate. Do not silently use latest, import private Pi internals, or weaken a required invariant to obtain GO. S2 validates the logical confinement seam; actual bridge/agent OS enforcement is a separate blocking S3 gate.

On NO-GO:

1. Keep S1 and the fake runtime usable. Record the failing test/API/version and mark Pi-dependent live work in S3-S8 blocked by #96; do not mark #96 completed as a successful integration.
2. S3-S8 may prepare runtime-independent fixtures, domain/verification tests, UI mocks, and delivery reconciliation against fake runtime/forge adapters. Those results do not satisfy the Pi Durable proof of concept, the sandbox, or live acceptance criteria.
3. Do not fall back to `adw_sdlc/` as the product. It remains a reference only. No automatic substitution that promotes `runner-pi`, no Pi source fork, and no user-compatibility promise.
4. The target runtime remains native Rust behind the replaceable adapter. A compatible pin or bounded adapter fix may still be proposed to unblock the proof of concept; that remedy does not change the target. This NO-GO note does not itself authorize a broad rewrite. Downstream live work waits on a revised Pi Durable GO or a reviewed native-Rust runtime gate, not on the TypeScript engine.
5. Resume the real S3-S8 path only after that revised gate is GO. S3 must pass the OS confinement gate, including native worktree lifecycle, before live mission execution. TypeScript managed-worktree work stays stopped.

## Incremental demonstrations

1. **Foundation:** create a mission through the Rust CLI, restart, inspect the same attempt and pending command. No model or forge access.
2. **Runtime proof:** Rust starts the pinned Pi Durable proof of concept, submits through the bridge, loses an acknowledgment, recovers one submission, and steers at a documented boundary. This does not adopt Pi Durable as the end state.
3. **Controlled implementation:** Pi edits only its owned, confined workspace through Rust; cancellation stops descendants; stale generations cannot publish results.
4. **Verified review:** frozen checks fail, a bounded repair changes the content, new evidence passes, stale approval is refused, and the operator approves the current digest.
5. **Delivery:** materialize that approved Git tree and publish one PR; recover a simulated lost response without duplication.
6. **Product demonstration:** perform the same lifecycle through the local mission page, including browser reconnect, process restart, review and explicit publication.

The final live run uses a deliberately selected fixture repository/issue and explicit operator authorization for provider spend and publication. Planning approval does not itself run those effects.

## Acceptance matrix

| Scenario | Required observation | Owning slice |
| --- | --- | --- |
| Browser closes | Host continues; reconnect reconstructs persisted state | S7 |
| Restart before/after Pi admission | One command, one submission, same business attempt | S1, S2, S4 |
| Crash during tool effect | Stable tool-task/effect key returns the original receipt after a new generation; ambiguous outcomes block | S2, S3, S8 |
| Old worker/process remains alive | No replacement writer or review; stale results rejected | S3 |
| Cancellation during shell execution | All supervised descendants stopped before terminal state | S3, S4 |
| Agent changes tests or claims success | Host's frozen verification contract still decides | S5 |
| Truncated/missing evidence | INCOMPLETE / ERROR blocks approval | S5 |
| File mutation after tests | Review digest becomes stale and approval is rejected | S5 |
| Repair or usage limit reached | Counter survives restart; no automatic new paid assignment | S4, S5 |
| PR created, response lost | Reconcile original branch/PR, retain one delivery | S6 |
| Existing branch has another head | Conflict reported; no blind overwrite or silent rebase | S6 |
| Runtime version changes | Compatible pinned reopen or explicit block | S2 |
| Unsupported bridge or agent confinement | Live implementation/verifier fails closed; confinement CI fails rather than skips | S3, S5 |
| Pi Durable proof-of-concept gate fails | NO-GO recorded; Pi-dependent live path blocked. The TypeScript engine is not the fallback product. Native Rust remains the target runtime. Fake-only preparation is explicitly identified | S2 |
| Final operator demonstration | Reviewed digest, evidence and single PR linked in ledger | S8 |

Credential-free automation should include fake-provider/fake-forge protocol tests and real Git/process/sandbox integration on the declared supported platform. A live provider run is a separate acceptance gate. Keep the existing `npm run verify` behavior unchanged; invoke it from `adw_sdlc/` when running the current package gate. Add and document the Rust/bridge checks in S1/S2. Do not claim unrun checks pass.

## Planned CI and required checks

The current [verify workflow](../../.github/workflows/verify.yml) runs the TypeScript gate on Node 20.19.0 and 22 with check names verify (node 20.19.0) and verify (node 22). The floor leg skips the optional existing Pi SDK; both current suites use mocks. Neither proves the new Pi Durable bridge. S1 adds the separate `rust-core` job and does not change those TypeScript checks or branch protection.

As of 2026-10-30, `pi-package-audit` and `pi-source-candidate` also exist. They record the published-package NO-GO and the pinned source rebuild. They are not `pi-bridge-contract`. S2 is GO for the credential-free source-built candidate; see the [reviewed revision and evidence](s2-contract-gate.md). A green audit or source rebuild is not live execution.

Add these separate jobs as their implementation slices land:

| Stable proposed check name | Runner / runtime | Required coverage | Owner |
| --- | --- | --- | --- |
| rust-core | ubuntu-24.04; Rust 1.99.1, which is also the S1 MSRV (`rust-toolchain.toml`) | Formatting/lint, Rust unit/domain/persistence tests, fake runtime and real Git fixtures. The job exists; it is not a required check until a maintainer adds that exact name to branch protection or rulesets. | S1 |
| pi-bridge-contract | ubuntu-24.04; Rust toolchain plus an exact maintained Node 22 patch >=22.19.0, pinned and verified in S2 | Locked Pi install/typecheck and faux-provider protocol/replay/receipt tests; never inherit the Node 20 leg or skip Pi | S2 |
| execution-confinement | ubuntu-24.04 Linux x86_64; same pinned Rust/Node; backend/image and capabilities recorded by S3 | Real bridge and agent confinement, process-tree stop, denied filesystem/egress/credential access, replayed effect identity | S3 |
| prototype-acceptance | ubuntu-24.04; same pins and backend | Composed fake-provider/fake-forge crash drills and local UI/CLI integration; real Git/workspaces | S8, with S7 tests |

The Node patch and Rust toolchain must be committed with reproducible install instructions; Node >=22.19.0 is a compatibility floor, not an unbounded installation target. The bridge job must assert its resolved version and dependency presence. The confinement job must fail, not skip or fall back to unconfined execution, when the runner lacks a required kernel/container capability. If hosted ubuntu-24.04 cannot enforce the selected backend, S3 stays blocked until a reviewed runner/backend change supplies the same proof; do not award a synthetic green result.

Retain the existing TS checks. After each new job exists and reports reliably, an administrator must add its exact reported check name to main's branch protection/ruleset, then verify the enforced set. Renaming a job/matrix requires a corresponding protection update. Adding workflow YAML alone does not make a job required, and this plan does not claim current settings were inspected or changed. Keep stable aggregate names if a matrix is later introduced.

Live provider spend and real GitHub publication remain a separately authorized operator acceptance run, not required credential-bearing jobs on arbitrary PR code. A green prototype-acceptance job proves simulated provider/forge scenarios only.

## Existing backlog triage

Planning snapshot (2026-10-28): eight of these issues were open, and the repository had no open pull requests. The repository is not GitHub-archived. Current disposition is [consolidation tracker #109](https://github.com/kortiene/switchyard/issues/109). This section records that disposition. It does not copy #109's delivery sequence, and it does not open, close, or reassign the issues.

| Existing issue | Disposition aligned with #109 |
| --- | --- |
| [#28](https://github.com/kortiene/switchyard/issues/28) — fenced-output sample | Closed 2026-10-30 as not planned. Frozen TypeScript work; historical evidence retained, not completed. No M1 dependency. |
| [#30](https://github.com/kortiene/switchyard/issues/30) — nudge rate | Closed 2026-10-30 as not planned. Prior cost/latency evidence retained, not completed. No M1 dependency. |
| [#34](https://github.com/kortiene/switchyard/issues/34) — Python/TS cutover | Closed 2026-10-30 as not planned. The 2026-10-29 Rust direction supersedes the old cutover. Not marked completed. Closing it does not authorize deleting `adw/` or `adw_sdlc/`. State v1 stays frozen: no further changes, no new consumers. |
| [#38](https://github.com/kortiene/switchyard/issues/38) — TS linter | Closed 2026-10-30 as not planned. Frozen TypeScript work, not completed. Bridge checks keep their own explicit scope. |
| [#40](https://github.com/kortiene/switchyard/issues/40) — Pi TUI tests | Closed 2026-10-30 as not planned. Frozen Cockpit work, not completed or replaced by S7 in this cleanup. |
| [#42](https://github.com/kortiene/switchyard/issues/42) — provider code plugins | Deferred and demand-gated. No implementation in the consolidation track. Distinct from a bundled trusted Pi adapter. |
| [#43](https://github.com/kortiene/switchyard/issues/43) — provider extension tail | Deferred and demand-gated. No implementation in the consolidation track. M1 has one GitHub delivery path. |
| [#44](https://github.com/kortiene/switchyard/issues/44) — institutional memory | Deferred and demand-gated. No implementation in the consolidation track. Beyond M1. |

Preserve historical issue bodies. Reconcile this dated table with #109 when status changes; keep delivery sequencing in #109 rather than growing a second queue here.

Reuse behavior and test cases from the existing implementation where relevant: secret allowlists, Git ownership, worktree reconciliation, dry-run expectations, bounded repair and structured errors. Do not port the entire phase engine, generalized provider framework, or all runner backends before demonstrating one mission.

## Decisions implementation must resolve

These are bounded engineering choices, not reasons to reopen the agreed architecture:

- S1, resolved in the mission-ledger implementation: Rust 1.99.1 is the committed toolchain and MSRV. The mission database uses WAL and `synchronous=FULL` for committed process-crash durability; power-loss recovery is not claimed. Payload hashes use the integer-only JCS subset documented in the [S1 resolutions](README.md#s1-resolutions). The CLI is `switchyard mission` with abandon-execution, supersede-execution, workspace, write, create, status, export, command, recover, notify, plan, lock, successor, verify, and content (see `switchyard mission --help`). The owner lock is an exclusive flock plus a monotonic generation row; status does not take it. Tests cover the generated transition matrix, restart, fake runtime, and real Git. Live provider and live GitHub acceptance are not claimed.
- S2: exact installable Pi/Node versions, bridge mapping storage, public API compatibility and replay/resync details.
- S3: one Linux confinement backend proven on ubuntu-24.04, bridge/agent mount layout, process-tree supervision and egress/resource policy.
- S5: verifier-visible workspace manifest, snapshot/freeze mechanism, completeness limits and artifact retention.
- S6: commit materialization/exclusion semantics, branch identity, target/base drift handling and GitHub credential setup.
- S7: resolved 2026-11-13 as a native Rust UI with no HTTP surface in M1; see the [decision register](../../wiki/decisions/invariants.md). The operator write path is implemented as `mission write`, admitted only on FakeRuntime. It records a `decisions` row with `command_id` NULL, not a persisted `--command-id`, and does not bump the revision ([architecture](README.md#operator-worktree-write)). [#171](https://github.com/kortiene/switchyard/issues/171) remains open.

Record each decision with its owning implementation PR and tests. Do not let an unresolved boundary silently fall back to unconfined execution or automatic approval.

## Composed S3 evidence gate

[#156](s3-composed-acceptance.md) adds one credential-free Host/Pi/Linux
scenario to the required `execution-confinement` job, combining receipt-gap
SIGKILL/reopen, real writer stops, pinned local-stub policy and original-checkout
preservation. The plan is seeded, responses are faux, and HTTP requests are
startup connectivity probes rather than live model calls. The artifact's
hash-bound reports deliberately remain `PENDING_REVIEW`.

**Bounded acceptance of that evidence was recorded 2026-11-10** in #97 and #94.
Reviewed merged #157 at `65a7ce7b8b91fbdc9a89308c8a52e397a17fbecc`, tree
`45e756fae02d2a45298b33df8ea159edbfecceb8` (identical to reviewed head
`bebc82a`). Post-merge
[run 42207467133](https://github.com/kortiene/switchyard/actions/runs/42207467133)
(push to `main`, attempt 1, all eight checks passed) is the reviewed run.
That tracker decision is separate from the artifact field, which stays
`PENDING_REVIEW`. **FakeRuntime remains the product default.** It does not
authorize product CLI or Pi enablement, credentials, live-provider spend, a
TLS or model client, S4–S8, or full M1. #97 closed on 2026-11-13; #94 stays open; #94's S3 slice
box stays unchecked. Hash bindings, the downloaded artifact, and the accepted
observations are in the [acceptance record](s3-composed-acceptance.md).

## Definition of done

All eight issue acceptance checklists are satisfied and an acceptance ledger records:

- exact source/package versions, lockfiles, supported platform/backend, and actual commands run;
- input issue, base SHA, mission/attempt/session identities and approved plan;
- the injected interruption and recovery result;
- failed and passing verification evidence, repair/usage accounting, and current review digest;
- explicit plan, review and publication decisions;
- resulting commit, branch and one PR URL;
- original-checkout preservation, limitations, and any blocked/deferred cases.

M1 does not promise cross-host failover, lossless power-failure recovery, exactly-once arbitrary effects, hard provider billing caps, green external CI, automatic merge, or deployment. Claims should be no stronger than the recorded evidence.

### S3-A3 partial confinement evidence

The [Linux confinement probe](s3-linux-confinement.md) in #127 introduces the
`execution-confinement` check for deterministic Bubblewrap boundary and lifecycle
scenarios. It is not the complete bridge/agent contract in the table above.
Full S3 acceptance, real-backend #125 evidence and S2 GO remain separate gates.

### S3-A4 confined Linux effects

The [Linux execution contract](s3-linux-execution-contract.md) runs file and
process effects through the S3-A2 intent flow inside the pinned Bubblewrap
policy and a delegated cgroup v2 subtree. It is non-default and test-driven.
FakeRuntime remains the product adapter. S2 was NO-GO at this delivery; the later
source-candidate acceptance is recorded above. `execution-confinement` is now
required on main by ruleset 26316769 (audited 2026-11-02).

### S3-A5 supersede an abandoned decision

[s3-execution-supersede.md](s3-execution-supersede.md) appends one
evidence-backed supersession for an abandoned simulated or Linux effect. The
effect stays `uncertain`, the outcome stays unknown, and the existing worktree
is kept after a fresh S3-A1 verify. Linux supersession is Host API only and
runs in the `execution-confinement` job. FakeRuntime remains the product
adapter. This is not a full S3 claim; the later S2 acceptance is recorded above.

### S3-B1 separate bridge confinement

The [credential-free bridge harness](s3-bridge-confinement.md) runs the real
Rust-supervised Pi bridge under a separate mount/process/network policy. It
proves boundary denials, private storage recovery and termination of a hung tool
in the required `execution-confinement` job. This remains test-only; product
Pi-to-Linux integration, model-only egress and full S3 acceptance stay open.

### S3-B2 recoverable Pi-to-Linux writes

The [file-write integration](s3-pi-linux-write.md) maps the bundled Pi forwarder
to the public Rust Linux execution API and composes both real confinement
boundaries in credential-free tests. Stable receipt replay, frozen deadlines,
host-kill recovery and explicit uncertainty are covered. Product Pi mission
dispatch, production supervision and full S3 acceptance
remain separate; FakeRuntime stays the default.

### S3-B3 process handles and stop delivery

The [process integration](s3-pi-linux-process.md) maps bundled start/status/cancel
tools to the Linux ledger and exercises both confinement boundaries, descendant
termination and host-crash replay. Credential-free Host/Pi abort delivery also
bypasses blocked workspaces. These remain explicit test seams. Later slices add Host dispatch and
model-endpoint egress. Full S3 acceptance remains open.

### S3-B4 Rust-owned confined bridge sessions

The [bridge lifecycle](s3-bridge-lifecycle.md) adds a non-default Rust session API
with protected control records, no-follow storage inspection, generation fences,
cgroup limits, a startup barrier and quiescent recovery. It remains credential-free
and uses the fixed conformance entry point. Product Host/Pi/Linux dispatch and full S3 acceptance remain open
(as of B4; model-endpoint egress is B6).

### S3-B5 Host-owned confined dispatch (delivered)

The [Host dispatch](s3-pi-host-dispatch.md) was delivered in #150 (`fc7a9e4`,
2026-11-04). It adds an explicit confined adapter that owns the outbox, bridge
and Linux effect callbacks. The `pi-host-dispatch.log` gate exercises restart
and stop boundaries. Accepted: all 7 CI checks passed, including
`execution-confinement` with the `pi_host_dispatch` suite, and #148 is closed.
FakeRuntime remains the CLI default. This does not enable Pi in the product.
[Follow-up #151](s3-bridge-cgroup-retention.md) bounds retained bridge leaves.
At B5 delivery, composed S3 acceptance remained and model-endpoint egress was
B6. The bounded acceptance is now recorded above; #97 closed on 2026-11-13, and #94 stays open.

### S3-B6 model-endpoint-only egress (delivered)

The [model-endpoint policy](s3-model-egress.md) keeps default-deny egress for
the confined bridge and, only when the host sets one endpoint, allows a
read-only Unix socket to a host proxy that splices to that pinned address.
In-bridge tests deny every other destination and one local stub proves the
route. Only credential-free HTTP is admitted; HTTPS fails closed until a
reviewed TLS client exists. FakeRuntime remains the CLI default. This does not
enable Pi, carry provider credentials, or complete S3. At B6 delivery, composed
acceptance remained; the bounded decision is recorded above.
[#151's retention follow-up](s3-bridge-cgroup-retention.md) handles recorded
obsolete cgroup leaves.

### Operator model-endpoint wiring (CLI flag)

The [endpoint wiring](s3-model-endpoint-wiring.md) adds one optional
`--model-endpoint` flag, valid only with `--runtime confined-pi`. Unset keeps
default-deny egress. A set value must be one credential-free HTTP URL whose
host is a loopback IP literal (`127.0.0.0/8` or `::1`), parsed and pinned
before launch with no DNS lookup, failing closed on its own guard. The same
value is required for the mission's lifetime. The CLI's `s3-acceptance` run
covers parse, pin, and record only; it is not model-egress evidence. No TLS
client, provider credential, or default change: #166 and #167 stay open.

### Confined operator-stop admission (tests only)

[s3-pi-stop-admission.md](s3-pi-stop-admission.md) adds `pi_host_dispatch`
coverage for Pause and Cancel while a busy or undelivered Continue is pending,
including blocked-workspace defects and Host restart. The old note that
`dispatch_stops` does not yet deliver Pi stops past a blocked workspace is
covered on the confined path by those tests only. FakeRuntime remains the
product default. This does not enable Pi in the CLI. #97 closed on 2026-11-13, and #94 stays open.
