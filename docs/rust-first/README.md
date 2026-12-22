# Rust-first Switchyard prototype

Status: direction accepted 2026-10-29. S1 implemented (#105). S2 is GO for the credential-free source-built candidate; see [the acceptance record](s2-contract-gate.md). S3 delivers owned workspaces, confined effects and a non-default [bridge lifecycle](s3-bridge-lifecycle.md). Bounded acceptance of the [composed evidence](s3-composed-acceptance.md) was recorded 2026-11-10 for the credential-free fixture only; FakeRuntime remains the default runtime. The confined Pi runtime is an explicit CLI opt-in (`--runtime confined-pi`), and current stage status is the [delivery-plan status table](delivery-plan.md#current-status). The native Rust agent runtime is the long-term target and is not implemented.

Planning date: 2026-10-28 (America/New_York).

Direction update: 2026-10-29 (America/New_York). Rust is the sole long-term engine. Pi Durable is the proof-of-concept adapter only.

S1 decisions recorded 2026-10-29.

Disposition recorded 2026-10-30. See [#109](https://github.com/kortiene/switchyard/issues/109) for current disposition.

Milestone tracker: [#94 — One Recoverable, Verified Change](https://github.com/kortiene/switchyard/issues/94).

## Outcome and user experience

One operator selects a repository and a GitHub issue, freezes an objective and acceptance criteria, approves a plan, steers an implementation, reviews independent verification, and explicitly publishes one pull request. A browser disconnect does not cancel the mission. A host restart recovers persisted state and reconciles interrupted work before continuing.

The decisive demonstration is: start a real change, steer it, restart the host, recover the same attempt, observe a failed verification, repair within limits, approve the exact result, and publish one PR while preserving the original checkout's branch, HEAD, index, and working tree.

Recovery is conditional on the host, session storage, and workspace being available. An uncertain external effect enters `needs_attention`; it is not silently repeated or declared successful.

Read the [runtime protocol](runtime-protocol.md) and [delivery plan](delivery-plan.md) before implementation.

## Implementation status

Status for S1–S8 and the native Rust agent runtime is the [delivery-plan status table](delivery-plan.md#current-status). See [#109](https://github.com/kortiene/switchyard/issues/109) for consolidation disposition.

`runtime/pi/` is the historical published-package NO-GO audit. `runtime/pi-source/` is the reproducible source candidate accepted by S2. Neither is the product runtime. See [S2 acceptance](s2-contract-gate.md) and [S3 bridge confinement](s3-bridge-confinement.md).

## Repository baseline

The planning baseline (2026-10-28) is [`4b07a8ed72be`](https://github.com/kortiene/switchyard/tree/4b07a8ed72be97b4eb7dd5a5a37ad89d4eae4c21). That tree is a TypeScript/Node control plane in `adw_sdlc/`, with phase orchestration, four runner adapters, explicit project checks, Git/forge authority, and persisted ADW state. Its existing Pi runner is not evidence of Pi Durable integration. Run `babe0070` (PR #73) is partial evidence for that legacy runner only: it needed one scope fix from the owner, and an unassisted Pi real-issue run is still owed. `runner-pi` and the TypeScript execution path are frozen legacy (fixes only), to be retired with the TypeScript engine.

Existing implementation and reference sources:

- [Orchestrator](../../adw_sdlc/src/orchestrator.ts), [state](../../adw_sdlc/src/state.ts), and [runner seam](../../adw_sdlc/src/invoker.ts).
- [Control-plane invariants](../../wiki/decisions/invariants.md) and [worktree design](../../adw_sdlc/docs/DESIGN-managed-git-worktrees.md).
- [TypeScript package guide](../../adw_sdlc/README.md), [readiness](../../adw_sdlc/MVP-READINESS.md), and [contributor workflow](../../wiki/workflows/contributing.md).

Switchyard is unreleased and has no users. Rust is the sole engine long term, including a native Rust agent runtime. Pi Durable 1.4.0 behind the sandboxed TypeScript bridge is the M1 proof-of-concept runtime behind a replaceable adapter, not the end state. Keep `adw_sdlc/`, its CLI, runtime defaults, and generated prompt mirrors in tree as a reference while useful. Do not move or delete that package as part of M1. There is no long-term coexistence or user-compatibility promise. State v1 (`adw/state.schema.json`, `agents/<adw-id>/state.json`) is frozen as is: no further changes and no new consumers. Rust missions do not resume legacy ADW runs.

## Architecture decision

Rust owns the product's durable authority. For M1, Pi Durable 1.4.0 is the proof-of-concept agent runtime behind a bundled, trusted, sandboxed TypeScript adapter. The native Rust agent runtime is the target that replaces that adapter.

| Owner | Responsibilities |
| --- | --- |
| Rust core | Mission transitions, authorization, plan approval, limits, command outbox, recovery decisions |
| Rust execution boundary | Worktree ownership, confined file/process operations, process-tree supervision, operation receipts |
| Rust verification and delivery | Trusted evidence, content-bound review, approval validity, Git and GitHub mutations |
| Pi Durable 1.4.0 (proof of concept) | Conversation, model requests, internal tasks, tool lifecycle, steering inbox, session persistence, behind the replaceable adapter |
| Interface | Send commands with identity/revision checks; display committed state and explicit uncertainty |

This is Rust-first, not a claim that M1 is already a Node-free or single-executable implementation. The native Rust agent runtime is the long-term target, not an optional later evaluation. M1 still proves the mission core against the Pi Durable proof of concept. Runtime replacement applies to new attempts; live Pi session migration is not promised.

```mermaid
flowchart TD
    UI["CLI / local web interface"] --> CORE["Rust mission authority"]
    CORE --> DOMAIN["Switchyard SQLite"]
    CORE --> BRIDGE["Pi runtime adapter"]
    BRIDGE --> SESSION["Pi session storage"]
    BRIDGE --> EXEC["Rust execution boundary"]
    CORE --> EXEC
    EXEC --> WORK["Confined worktree"]
    CORE --> VERIFY["Trusted verification"]
    VERIFY --> WORK
    CORE --> FORGE["GitHub delivery"]
```

Start with one Rust library crate and one executable, using modules before adding more crates. S1 adds `crates/switchyard-core/` and `crates/switchyard/`. `runtime/pi/` contains the published-package audit. `runtime/pi-source/` contains the pinned source candidate from #107 and the [partial bridge probe](s2-bridge-probe.md) (retired 2026-11-13). The Rust client is enabled only by `pi-contract` and does not replace the CLI's fake runtime. S2 is GO for the credential-free source-built candidate; see [the acceptance record](s2-contract-gate.md). `web/` and `tests/acceptance/` remain planned paths, not packages or usable product commands.

## Runtime baseline

Pi was inspected at [`e65b3b88c084`](https://github.com/earendil-works/pi/tree/e65b3b88c08412bb8ffbd21fb5dc5756064a6e5a). Its [package manifest](https://github.com/earendil-works/pi/blob/e65b3b88c08412bb8ffbd21fb5dc5756064a6e5a/packages/durable/package.json) reports version 1.4.0 and Node >=22.19.0. The [README](https://github.com/earendil-works/pi/blob/e65b3b88c08412bb8ffbd21fb5dc5756064a6e5a/packages/durable/README.md) identifies the API as experimental.

S2 must establish an exact installable version and lockfile, supported Node version, source/package compatibility, and public API contract tests. A source version string does not prove a registry release is available.

The [S2 feasibility audit](s2-feasibility.md) found that npm 1.4.0 comes from a
different source commit and lacks reviewed admission APIs. It records NO-GO
(2026-10-29) and reproducible faux-provider probes. The source-built candidate
was later accepted in [#96](https://github.com/kortiene/switchyard/issues/96);
see the [S2 acceptance record](s2-contract-gate.md). The
diagnostic `pi-package-audit` job does not satisfy `pi-bridge-contract` or
authorize live execution.

Relevant semantics:

- Pi commits tool intent before executing it. Interrupted calls rerun only under their replay policy; replay-safe external effects still need idempotency/reconciliation.
- Submission request IDs support deduplication after a lost acknowledgment.
- A steer is applied at a supported tool-round boundary, not an immediate preemption.
- Submission answered, runtime idle, verification passed, and human approved are different facts. Pi after-run tasks may still run after a submission is answered.
- One process owns a Pi storage at a time. The host must prevent competing owners.
- SQLite's documented NORMAL synchronization survives process crashes but does not guarantee the latest commits survive power/host failure. Configure and validate the required durability policy in S1/S2; backups and lost-host recovery are separate.
- Pi does not force-terminate non-cooperative extension code in-process. Rust must supervise the process and the execution environment.

Sources: [README](https://github.com/earendil-works/pi/blob/e65b3b88c08412bb8ffbd21fb5dc5756064a6e5a/packages/durable/README.md), [specification](https://github.com/earendil-works/pi/blob/e65b3b88c08412bb8ffbd21fb5dc5756064a6e5a/packages/durable/docs/spec.md).

## Domain model

| Record | Durable meaning |
| --- | --- |
| Mission | Objective, source issue snapshot, repository identity, current revision |
| Task | One work unit with frozen acceptance criteria; only one root task in M1 |
| Attempt | One execution snapshot: base SHA, task, runtime/model configuration, policy, verifier, environment and session binding |
| Command | Authorized operation with stable ID, payload hash, expected revision and delivery state |
| Operation receipt | External effect identity, intent, known outcome or explicit uncertainty |
| Evidence | Host-collected observations with content hashes, completeness and provenance |
| Verification | PASS / FAIL / ERROR / INCOMPLETE against frozen requirements and inspected content |
| Decision | Actor, action, rationale and exact plan/review digest |
| Delivery | Authorized repository/branch target, tree/commit identity, publication state and PR identity |

A runtime restart retains the business Attempt. A new scope, changed policy, or explicitly abandoned attempt creates a successor with new authority; old evidence/decisions remain auditable. A bounded repair within an attempt creates a new review revision and invalidates earlier verification/approval.

## Normative mission transitions

This table is normative for the proposed M1 implementation. Rust rejects every unlisted state transition. Each accepted transition checks the expected mission revision and atomically records its command/decision, resulting revision, and any outbox entry. Runtime notifications are observations used by Rust to evaluate guards; they cannot set mission state. Steering and inspection may leave state unchanged and still receive durable command receipts.

| From | Command or reconciled observation | Guard and required effect | To |
| --- | --- | --- | --- |
| draft | start planning | Freeze attempt inputs and policy; acquire exclusive ownership; planning tools are read-only | planning |
| planning | plan completed | Persist the complete plan and its digest; planning work is quiescent | awaiting_plan_approval |
| awaiting_plan_approval | request revised plan | Record feedback; invalidate the old plan decision; enforce usage limits | planning |
| awaiting_plan_approval | approve plan | Authorized actor confirms current plan digest; implementation policy is unchanged | implementing |
| implementing | request verification / implementation settles | Freeze new mutation admission; confirm runtime and all writers quiescent; retain any interrupted effects for reconciliation | verifying |
| verifying | complete PASS | Every frozen requirement passes with complete evidence for the current stable content | awaiting_review |
| verifying | authorize bounded repair | FAIL is attributable to repairable code; policy permits repair; writers quiescent; limits available; atomically increment persistent repair count and invalidate old review/approval | implementing |
| awaiting_review | request changes | Authorized feedback stays within frozen scope; writers quiescent; limits available; increment persistent repair count and invalidate old evidence/approval for the new revision | implementing |
| awaiting_review | approve review | Confirm current digest, complete PASS and unchanged content; record actor/rationale | approved |
| approved | publish | Explicit publication authority for this digest and target; revalidate frozen content; record delivery intent before external effects | publishing |
| publishing | reconcile delivery complete | Exact approved tree/commit and one matching PR are proven; record delivery receipt | published |
| awaiting_plan_approval, awaiting_review, approved | reject | Record explicit rejection; no delivery is in flight; writers quiescent | rejected |
| draft, planning, awaiting_plan_approval, implementing, verifying, awaiting_review, approved | pause | Record resume target; close new admission and request drain/stop | pausing |
| pausing | confirm stopped | Runtime and every writer quiescent; interrupted effects reconciled | paused |
| paused | resume | Explicit authorization; original resume target revalidated with the same guards, plan/content/policy checks and ownership; no silent approval reuse | saved resume target |
| Any nonterminal state except cancelling | cancel | Close admission, persist cancellation intent, request stop; retain in-flight publication receipts | cancelling |
| cancelling | confirm cancelled | All writers stopped, effects reconciled, and no matching published PR exists; retain any already-created branch/commit | cancelled |
| cancelling | discover publication already completed | Exact authorized delivery/PR is proven; cancellation cannot undo publication | published |
| Any nonterminal state except needs_attention | detect uncertainty, invalid approval, ERROR/INCOMPLETE, exhausted limits, or failed stop | Revoke mutation/publication admission; persist prior phase, reason and permitted recovery target; invalidate stale evidence/approval | needs_attention |
| needs_attention | explicit recovery | Prove ownership and effect outcomes; restore only a recorded, revalidated normal phase or paused; require that phase's guards; content drift returns to verifying, never directly approved | validated recovery target |

On a confined host the operator `quiescent` value on `request_verification` is ignored. The host admits `RequestVerification{quiescent:true}` only after the bridge cgroup proof.

Normal phases are draft, planning, awaiting_plan_approval, implementing, verifying, awaiting_review, approved, and publishing. Recovery cannot jump past a failed gate: pending stop/cancel intents must settle before resuming, and uncertain publication must reconcile before another publish attempt. A pause during publishing is rejected; cancellation during publishing follows the delivery-reconciliation rows above.

published, rejected, and cancelled are terminal for the attempt. A successor attempt requires an explicit new command and identity; terminal records are never reopened. Policy/scope/verifier changes also require a successor attempt and new plan approval. A restart is not a new business attempt.

A verification FAIL does not authorize unlimited automatic repair. Its guarded repair edge must consume a persisted allowance; ERROR/INCOMPLETE and unresolved external effects go to needs_attention. Changes after approval first invalidate it and enter needs_attention; reinspection/reverification and a new review are required before delivery.

Plan approval authorizes implementation under the frozen policy. Delivery approval authorizes an exact reviewed result and target. Steering can refine work within policy; it cannot expand capabilities, alter acceptance tests, or approve publication.

## S1 resolutions

S1 (#95) implements the ledger and transition kernel with the clarifications below. They specify table edges the plan left to the implementation. They do not add Pi, confinement, live verification, or GitHub publication.

- **Recovery targets.** Entering `needs_attention` stores one permitted target. `cancelling` is stored when that is the prior phase so cancellation can settle; it is not a normal phase and does not resume work. `pausing` and `paused` recover to `paused` only after quiescence is proven. An in-flight delivery recovers to `publishing` as reconcile-only: content drift does not skip that reconciliation, and `publish` is not an edge from `publishing`. Invalid approval, verification error, and incomplete verification recover to `verifying` when no delivery is in flight. Explicit recovery must name that validated target. A saved `awaiting_review` or `approved` resume target is revalidated against current complete PASS evidence for the current content digest, not against `reviewed_digest` (that digest is absent before approval). Invalidated or missing PASS evidence changes the saved resume target to `verifying` while the mission stays paused. Drift from `approved` or `awaiting_review` as the recovery phase itself still validates to `verifying`, never `approved`.
- **Stop and resume.** `confirm_stopped` and `confirm_cancelled` are rejected while their runtime abort is still pending, or while admitted runtime work has no delivered abort. Recovery into `paused` and resume apply the same pause-settlement guard. Pending aborts are not superseded once runtime work was admitted, including admission discovered while reconciling a lost acknowledgment. The latest persisted phase-entry command identifies the current planning, implementation, or repair activity; earlier activities cannot satisfy its continuation check. A delivered abort ends preceding work. Resume and recovery into `planning` or `implementing` reuse a pending or acknowledged submission for the current activity after that stop boundary, including a pending continuation. Otherwise they enqueue one new continuation in the transition transaction. Pending requests retain their original identity until reconciliation; superseded commands are not revived.
- **Terminal evidence and notification quarantine.** Terminal missions reject verification observations before any evidence or verification row is written. Evidence that belongs to a transition is committed in that same transaction. Permanently invalid runtime notifications (`illegal_transition`, `terminal_immutable`, stale or invalid frames, and other validation errors) are removed from the queue and stored in `notification_quarantine`, which `mission status` lists. Only storage and git IO errors stay at the head of the queue for retry.
- **Verification FAIL** records evidence and does not change phase. Only `authorize_bounded_repair` consumes the persisted allowance. ERROR and INCOMPLETE are uncertainty observations.
- **One verification edge.** `request_verification` is the single edge for an operator request and for the observation that implementation settled. `plan_completed`, `complete_pass`, `reconcile_delivery_complete`, and `discover_publication_completed` are runtime observations. An operator command cannot certify them, except `plan_completed` from `mission plan --file` when the frozen `planSource` is `operator`. On Fake, `mission plan --file` keeps origin `runtime_observation` regardless of `planSource`. `start_planning` with `planSource` `operator` freezes and enqueues no runtime work, and `request_revised_plan` with that source enqueues none either. A confined host records origin `operator` for that file; `runtime` or an absent `planSource` refuses `plan_source_not_operator`. Publication still requires a receipt recorded from `publication_observed`.
- **Successor identity.** Terminal mission rows are immutable. A successor is a new mission and attempt that reference the closed records. A restart is not a new attempt.
- **Durability.** The mission database uses WAL and `synchronous=FULL`. Committed transactions are the process-crash boundary under test. Power loss and lost-host recovery are not claimed.
- **Canonical hashing.** Payload hashes are `sha256:` plus hex SHA-256 of RFC 8785 JSON, restricted to null, booleans, strings, arrays, objects, and integers. Non-integer numbers are rejected. Operation IDs use the M1 formula. Full ES6 number vectors remain an S2 deliverable.
- **Owner lock and CLI.** Mutating opens take an exclusive flock on `<database>.owner.lock` and increment a generation row. `switchyard mission status` and `switchyard mission export` are read-only, do not take the lock, and set SQLite `query_only`. FakeRuntime is the default adapter. The confined Pi adapter is selected only by `--runtime confined-pi`. Create reads Git and does not call GitHub.
- **Create acceptance.** `mission create --acceptance` is required and must not be empty or whitespace-only. It has no default and no drill value, because acceptance is part of the frozen mission contract. An empty or whitespace-only value is `guard_failed` and is refused before the ledger is opened. The way out is to pass a real acceptance string. A refusal that depends only on this CLI input happens before the host opens. Omitting `--acceptance` on `mission successor` copies the source mission's acceptance. An empty or whitespace-only successor override, including an empty `@file`, is refused before the ledger is opened.

## S4-A resolutions (slice 172a)

172a implements only `draft → planning`. It freezes attempt inputs, records exclusive ownership, and declares planning tools read-only. It does not persist a plan or replace the existing plan-text hash. Plan digest, approval, revision, and rejection stay later slices of [#172](https://github.com/kortiene/switchyard/issues/172). Ledger v11 adds `attempts.frozen_inputs_json` and `attempts.owner_generation`. Historical inspection of an older ledger still loads; the new columns are absent until a writer migrates.

- **Frozen inputs.** `start_planning` writes one canonical snapshot onto the attempt in the same transaction as the command, the decision, the resulting revision, and the pending outbox row. The snapshot is the objective, issue snapshot, acceptance criteria, base SHA, runtime configuration (without the `sessionInitialized` marker), sandbox policy, verifier definition, and execution limits (`maxRepairs`, `maxPlanRevisions`). The document carries `"schema":"switchyard.attempt-freeze.v1"`. Canonical form is RFC 8785 JSON from `canonicalize`: object keys sorted by UTF-16 code units, no insignificant whitespace, integers only. Sandbox policy is `{"environment": {...}, "policy": {...}}` inside that one document. Limit keys stay out of `policy`. There is no separate inner digest. The `start_planning` decision digest is `sha256:` plus the hex SHA-256 of that document (`payload_hash`). After the write, those fields are immutable. This slice never re-freezes them in place. A successor attempt is a later slice.
- **Drift.** If the live inputs no longer match the snapshot, progressing commands are not applied. The refusal category is `frozen_input_drift` for the first refused command and for later ones. The first refusal still records `detect_uncertainty` with reason `frozen_input_drift` and the mission enters `needs_attention` (revision +1). Later refusals return the same category and leave the revision unchanged. That is the table's uncertainty edge. Cancel stays admitted from every nonterminal phase except `cancelling`, and `confirm_cancelled` stays admitted so cancellation can settle. Reject stays admitted from `awaiting_plan_approval`, `awaiting_review`, and `approved`. The frozen document is not rewritten. The way out is `cancel`, then `confirm_cancelled`, then `mission successor` if scope must change.
- **Unfrozen historical attempts.** An attempt that left `draft` before ledger v11 has `frozen_inputs_json` NULL. This slice does not backfill it. 172b `approve_plan` refuses that attempt with `frozen_inputs_missing`. Continuing the work requires a successor attempt.
- **Exclusive ownership.** The transition records the host owner generation that holds the exclusive flock. Start planning is rejected when that generation is not bound.
- **Planning tools.** `PlanningToolProfile.admits_writes` is false on every sealed adapter. The host asks `admit_planning_tool` and does not branch on adapter name, `is_fake`, or `is_confined`. `AuthorityProfile.certifies_mission_facts` stays an authority gate. It is not used to validate the freeze, the plan shape, or a digest. Enforcement of the read-only declaration:
  - Fake enforces it at simulated effect admission.
  - Confined enforces it at host-mediated Linux effect admission. This slice still does not dispatch a planning read.
  - The Pi probe only declares it. It has no host-mediated planning tool path.
- **Plan digest.** Not stored by this slice. Slice 172b stores and checks it.

## S4-A resolutions (slice 172b)

172b persists the current plan and admits `approve_plan`, `request_revised_plan`, and `reject` against its digest. It does not create a successor attempt (172c), does not re-freeze inputs, and does not enable Pi or a live provider. FakeRuntime stays the product and CLI default. Ledger v12 adds nullable `attempts.plan_body` and `attempts.plan_digest`. The migration is additive and does not backfill. Existing attempt rows keep those columns NULL. `missions.plan_body` and `missions.plan_digest` remain in the schema and are deprecated and unused: a v12 host does not read or write them. CLI status, snapshots, and the read-only UI take the plan digest from the host snapshot, which loads `attempts.plan_digest`. A read-only open of a ledger that has not migrated to v12 still shows the historical mission columns, because the attempt columns do not exist yet. After a writer migrates, status shows no current plan until a new `plan_completed`.

- **Plan digest.** The host computes `payload_hash` (`sha256:` plus hex) of `freeze::plan_digest_document(plan, attempt_id, frozen_inputs_digest)` and stores that with the plan text on the attempt. The document is RFC 8785 JSON `{schema:"switchyard.plan-digest.v1", attemptId, frozenInputsDigest, plan}`. `frozenInputsDigest` is `payload_hash` of the whole stored `switchyard.attempt-freeze.v1` document. There is no inner hash. Empty plan text, attempt id, or frozen-input digest is refused. `certifies_mission_facts` does not compute or check it. A `digest` field on a `plan_completed` observation is optional and is not part of the command payload, so it does not change the command's payload hash. The attempt columns, the command, the decision, and the resulting revision are written in one transaction. An operator command that the runtime must deliver is the pending outbox row in that transaction. The pre-172b plan-text hash is not an approval target. Drift or `plan_digest_mismatch` leaves through `cancel`, then `confirm_cancelled`, then a successor. `frozen_inputs_missing` leaves through `reject` or `cancel`, then a successor.
- **Approval guard order.** `approve_plan` checks the expected revision first. Then: (a) `frozen_inputs_json` NULL, which is an attempt that left `draft` before v11, refuses in place with `frozen_inputs_missing`. The command receipt is stored, mission state does not change, and the mission does not enter `needs_attention`. The old plan-text hash is not accepted. Cancel and reject stay admitted. The way out is `reject` or `cancel`, then `confirm_cancelled` when the mission is cancelling, then `mission successor`. (b) Live inputs that differ from the stored freeze follow 172a. The refusal category is `frozen_input_drift` for the first refused command and for later ones. The first refusal still commits `needs_attention`. The approval is not applied. The way out of drift is `cancel`, then `confirm_cancelled`, then `mission successor`. Cancel and `confirm_cancelled` still settle cancellation. Reject stays admitted from `awaiting_plan_approval`. The frozen document is not rewritten. (c) `attempts.plan_digest` does not match the digest recomputed from `attempts.plan_body` and the freeze: `detect_uncertainty` with `plan_digest_mismatch`, then `needs_attention`. Approve stays refused. The way out of a mismatch is `cancel`, then `confirm_cancelled`, then `mission successor`. Cancel stays admitted. Reject stays admitted from `awaiting_plan_approval`. (d) A named digest other than that recomputed current plan digest refuses with `stale_plan_digest` and writes nothing.
- **Revision.** `request_revised_plan` goes from `awaiting_plan_approval` to `planning`. The feedback is decision data and is not hashed into the frozen inputs. The current plan and its digest are cleared, and any `approve_plan` decision is invalidated. The next plan gets a new digest. `plan_revision_count` increments in the same transaction as that decision. A restart or a replay of the same command does not increment it again. The cap is the frozen `max_plan_revisions`. The CLI default is 2. At the cap the command refuses with `plan_revision_limit_reached` and does not enter `needs_attention`. Approve of the current plan, reject, and cancel stay admitted. A higher cap needs a successor attempt. Planning tools stay read-only.
- **Reject and approver.** Reject from `awaiting_plan_approval` is terminal (`rejected`) and starts no implementation. That decision records the current plan digest. Reject from `awaiting_review` or `approved` records no plan digest. The approver is the local CLI operator, the `--actor` stored on the decision (default `operator`). There is no second approver identity.

`switchyard mission plan --db <path> --mission <id> --file <path> --quiescent <true|false>` admits a `plan_completed` observation from a regular file. On a FakeRuntime ledger it takes the same path as `mission notify`. It also works on a confined ledger created with `--plan-source operator`, where `mission notify` is refused. The file is capped at 64 KiB. The file bytes are the plan text verbatim, with no trimming or newline normalization; successor `--acceptance @path` strips one trailing newline. The recorded actor is `operator-plan-file`, the origin is `runtime_observation` on a FakeRuntime ledger and `operator` on a confined one, and the schema stays at 12.

## S4-A resolutions (slice 172c)

172c finishes `Host::create_successor` and `mission successor`. A successor is a new mission and attempt. It does not add a transition, does not change `drift_exit`, does not re-freeze the source, does not reopen the source, and does not add a ledger migration. FakeRuntime stays the product and CLI default. There is no lineage cap, no `--expected-revision`, and no draft-edit command.

- **Identity.** `missions.successor_of_mission_id` and `attempts.successor_of` link the new rows to the closed source. The new mission starts in `draft`. `repair_count` and `plan_revision_count` are 0. `attempts.plan_body` and `attempts.plan_digest` are NULL, and the deprecated mission plan columns stay NULL. The plan digest binds `attemptId`, so a digest from the source cannot approve the successor. The freeze is written later, at the successor's own `start_planning`.
- **Source.** Only `published`, `rejected`, or `cancelled`. Drift or `plan_digest_mismatch`: `cancel`, then `confirm_cancelled`, then successor. `frozen_inputs_missing`: `reject` or `cancel`, then successor. A source with `frozen_inputs_json` NULL is not refused. The source row is not updated by a successful successor.
- **Copy and flags.** Omitted flags are copied from the source: objective, acceptance, issue snapshot, `max_repairs`, `max_plan_revisions`, and verifier. Omitting `--acceptance` copies the source mission's acceptance. An empty or whitespace-only override, including an empty `@file`, is refused before the ledger is opened. Base SHA and runtime configuration are always re-read from the host. `mission successor` accepts `--objective`, `--acceptance` (repeat the flag, or pass `@path` to read a file; a value that starts with `@` is read as a file path; an empty value is refused; values join with newlines), `--max-repairs`, `--max-plan-revisions`, `--verifier` (a supported verifier document: `switchyard.verifier.v1` or `switchyard.verifier.rust-verify.v1`), and `--plan-source` (`runtime` or `operator`) to replace who writes the plan. When `--plan-source` is omitted, the successor copies the source mission's plan source. `--actor` defaults to `operator`.
- **Create decision.** The new mission's `create` decision stores the actor and a canonical JSON rationale `{actor, overridden, sourceAttemptId, sourceMissionId}`. `overridden` lists only supplied fields, in this order when present: `acceptanceCriteria`, `maxPlanRevisions`, `maxRepairs`, `objective`, `planSource`, `verifier`. The decision digest stays the new content digest, which is the re-read base SHA.
- **Refusals.** Checked in this order. `successor_exists` is checked before `active_mission_exists` so a retry names the existing mission id even while that successor is still open.
  1. `successor_source_not_terminal`. Way out: `cancel`, then `confirm_cancelled`.
  2. `successor_exists`. Way out: continue with the existing successor. The refusal names that mission id. The lookup runs in the default build. `attempts.successor_of` has no UNIQUE index; this guard keeps the chain linear.
  3. `verifier_not_supported`, when `--verifier` is supplied and is not an exact canonical match for a document this host can run. Way out: omit the flag, or pass a supported document (`switchyard.verifier.v1` or `switchyard.verifier.rust-verify.v1`). An empty objective or acceptance is `guard_failed` at this same step. Nothing is written.
  4. `active_mission_exists`. Way out: finish or cancel that mission. A non-terminal mission counts, including a pending successor of a different source.
  5. `source_changed_during_create`. Compared inside the insert transaction before any write. Way out: nothing is written; retry.

## S2-2 resolutions (frozen budgets and cancel)

`start_planning` freezes the §3.4 budgets into `executionLimits` and does not rewrite them. Each budget key is copied only when the attempt policy already has it. A pre-#218 ledger has none of those keys; absence is the old behaviour, not an error, and cancel does not parse budgets. The CLI defaults are `maxRepairs` 1 and `maxPlanRevisions` 2. When the policy has them, the other caps are bridge wall 1200s per generation, attempt wall 2700s, 40 model requests, 256 KiB request, 1 MiB response, and 120s bridge CPU. A different limit is a successor. The conformance 60s effect deadline, policy `wallSeconds`, and the #208 verifier profile stay as they are. Direct `ConfinedPiSession::open` keeps the 60s watchdog. A host session whose freeze has `bridgeWallSeconds` uses that generation wall. The foreground wait replaces the fixed 60s `approve_plan` poll. The composed `s3-acceptance` replay still waits for its write, process start, and process status. Any other fixture, including a later product fixture, completes when the runtime is idle and nothing is pending.

The bridge wall, the attempt wall, and bridge CPU are enforced. Intended: bridge CPU is the frozen `bridgeCpuSeconds` (120s by default), measured from the bridge cgroup's `cpu.stat` `usage_usec`; passing it records `runtime_budget_exhausted`. Current code: every confined bridge is launched under `prlimit --cpu=10:10` (`policy.rs`), so a bridge process that uses 10s of CPU is killed by the kernel before the frozen budget is reached, and the outcome is an unexpected bridge exit rather than `runtime_budget_exhausted`. Tracked as a code fix; the frozen budget is the intended contract. Hitting one records `detect_uncertainty` with reason `runtime_budget_exhausted` and enters `needs_attention`. It does not admit `request_verification`. The way out is `cancel`, then `confirm_cancelled`, then a successor. The 40, the 256 KiB request, and the 1 MiB response stay in the freeze and are not enforced by counting submit or steer commands or by measuring host RPC JSON. Confirmed by the owner: "yes, #218's 45-min attempt wall counts only bridge-alive time and excludes mission verify". `ATTEMPT_WALL_COUNTS_VERIFIER` stays false, and it remains the only switch. Two verifies at the frozen 1800s deadline are not charged. Also confirmed: "40 requests is the frozen per-mission cap". That cap is enforced by the splice connection allowance (`model_connection_allowance`). The allowance is the frozen cap minus every recorded connection across prior generations, saturating at 0. `u64` converts to `u32` with `try_from`, and overflow is 0. Each generation's final `modelEgress` is persisted durably before the next generation opens; `current.json` and the `pi_host_sessions` row are overwritten, so they are not that record. A prior generation that had egress but no recorded count, and a mission with no frozen budget, get allowance 0 rather than 40. So do a mission whose earlier splice refused a connection at the mission cap, and an open that sends no work. Old ledgers keep cancel and get no new model egress. `maxRetries` is 0 in the runtime and is not part of the freeze. If the proxy reports `exhausted()`, the host admits `detect_uncertainty` with reason `runtime_budget_exhausted` and does not admit `request_verification`. `egress.rs` counts the connections each generation splices and refuses those past the granted allowance, and each read or write on a splice times out after 300s. `stop()` persists the generation's final `modelEgress` counts in `current.json`; see [model-endpoint egress](s3-model-egress.md).

SIGINT and SIGTERM in the CLI admit `cancel` as the operator and call `dispatch_stops`: in the foreground wait, and also when the stop arrives during a dispatch that does not enter that wait. A stop that arrives before a command is admitted refuses that command instead of applying it. The first Ctrl-C restores the default disposition, so a second Ctrl-C ends the process. The writer's supervisor and the bridge run in process groups of their own, so a Ctrl-C typed at a terminal reaches the host and not them. When an operator stop or Ctrl-C stops a writer that this process still supervises, the host closes the supervisor's stdin, waits for it, proves the leaf empty, and reads the writer's `result.json`. A readable result keeps the writer's own exit receipt; `cancelled` is recorded only when that file is missing or does not parse. A writer left by an earlier, dead owner has an unknown outcome and gets no receipt; its row is quarantined as `uncertain` with the fresh proof stored on it. Confined proof is `ConfinedPiSession::stop` (`terminate`, then `rekill_and_prove`), then `reconcile_execution` and the stop-confirmation check, which records `confirm_cancelled` with the cgroup proof as the command receipt. A cancellation reads `cancel_blocked`, not `ops_blocked`: `confirm_cancelled` can settle over a quarantined (`uncertain`) Linux writer row whose own leaf this pass freshly proved empty, and that row stays `uncertain` with no receipt. A pause reads `ops_blocked` and stays blocked by such a row. SIGKILL still relies on `--die-with-parent`. The next open proves the old cgroup empty before launch, and `cancel` then uses that same stop path. Cancel and that teardown do not resolve DNS and do not open a credential file. A repair dispatched after that proof stays pending (`repair_after_settle`); the way out is mission recover, or cancel then `confirm_cancelled`. Cancel supersedes a repair that is still pending.

When a `Pause` or `Cancel` was never sent to Pi, the host records a host-settle marker for it after fresh bridge proof instead of a Pi runtime receipt. History verification accepts that marker only while Pi holds no record of the request (#237).

A connection the splice refused, or a frozen wall the attempt passed, while the mission was pausing is not raised then, because a paused mission can be resumed. Once `confirm_stopped` commits, the host raises it into `needs_attention` with reason `runtime_budget_exhausted`. A cancelled mission raises nothing further.

## Ledger export

`switchyard mission export --db <ledger> --mission <id> [--out <file>]` writes `switchyard.ledger-export.v1`. It takes no owner lock, does not migrate, and does not dispatch. Every read of that export runs in one deferred SQLite transaction on the read-only connection, so the mission, commands, decisions, and verifications are one snapshot. `query_only` stays on. The schema stays at 12.

The freeze is the exact stored `attempts.frozen_inputs_json` string plus `payload_hash` of that string (`sha256:` plus the hex SHA-256 of the canonical document). There is no parsed freeze object and no `inputsFrozen` field. A reader derives the freeze state from whether `frozenInputsJson` is null. An attempt that has not frozen yet exports both fields as null.

Without `--out`, the document is written to stdout. With `--out`, the file receives the document and stdout prints a receipt `{ok, out, bytes, sha256}`. `bytes` is the number of bytes written. `sha256` is `sha256:` plus the hex SHA-256 of those bytes. The file is created with `O_CREAT|O_EXCL|O_NOFOLLOW` only after the read succeeds. A write that fails after the file is created removes that file.

Refusals:

1. `not_found`, when the mission id is not stored, or the ledger file is missing. A missing parent directory is the same refusal and is not created. Way out: pass a stored mission id, and point `--db` at an initialized schema-12 ledger.
2. `storage_failed`, when the file exists but is uninitialized or has a newer schema. Way out: point `--db` at an initialized schema-12 ledger.
3. `export_target_exists`, when `--out` is an existing path, including a symlink or a directory. The target is left unchanged. Way out: pick a new path, or remove it.

## Operator worktree write

`switchyard mission write --db --mission --attempt --path --from [--actor]` copies one local file into the attempt's owned worktree. It is not a transition. The revision is not bumped, no command kind is added, and `content_digest` is not recomputed. The ledger row is a `decisions` record through `insert_decision`: `action` `operator_write`, `command_id` NULL, `digest` `sha256:` plus the hex SHA-256 of the file bytes, and a canonical JSON rationale `{actor, authoredBy, bytes, path, sha256}` with `authoredBy` `operator`. FakeRuntime `WriteFile` stays in memory and is not this path. The schema stays at 12.

Refusals:

1. `operator_write_unavailable`, when the open runtime is not Fake. Way out: Pi missions write through the confined `WriteFile` path. This command does not enable that path.
2. `operator_write_phase_closed`, when the phase is not `implementing`. Way out: `approve_plan` first. Repair writes are not this command.
3. `frozen_input_drift`, when live attempt inputs differ from the stored freeze. Drift is checked before the phase gate, the same order as admission. The first refusal records `needs_attention` and does not create the file. A later write returns `frozen_input_drift` again, and the revision increases only on that first refusal. Way out: `cancel`, then `confirm_cancelled`, then `mission successor`.
4. `workspace_uncertain`, when no workspace is recorded, or reconciliation still leaves it short of `ready` for this owner. Way out: `mission workspace` when none is recorded; otherwise `mission recover`. An unresolved Linux execution row is `execution_blocked` instead. The check does not deliver an admitted stop or terminate a writer. Way out: dispatch (delivers the admitted stop) or mission recover once effects settle.
5. `guard_failed`, when the path is absolute, empty, or contains `..`, `.`, or `.git`, or is a path through any symlink, or the leaf exists and is not a regular file. Way out: pass one workspace-relative path of a new file or an existing regular file, with no symlink component.
6. `guard_failed`, when `--from` is missing, is a symlink, or is not a regular file (including a FIFO), or the content is over 64 KiB (the Linux `WriteFile` cap). Way out: pass an existing regular file of at most 64 KiB. A symlinked `--from` is refused as not a regular file.

The bytes are written to the worktree before the decision row on purpose. Host verify re-derives changed paths, so a failed decision insert is not rolled back. A new file gets the default creation mode under the process umask. Overwriting an existing regular file keeps that file's permission bits.

## Persistence and recovery

Use separate application-owned and runtime-owned stores. Rust never writes Pi's internal tables. There is no atomic commit across these stores.

1. Persist domain transition plus command outbox entry in one Rust transaction.
2. Dispatch with stable identities and a payload hash.
3. Pi durably admits the submission; the bridge returns its receipt.
4. Rust records acknowledgment and later reconciles completion.
5. On restart, acquire exclusive ownership, inspect Pi state and execution receipts, then reconcile before admitting further work.

A lost reply is not failure evidence. Reuse the same request identity, never a fresh one merely because the connection broke. Notifications improve responsiveness but are not the recovery authority.

Each supervisor activation has a generation. Reject calls/results from stale generations. Generation checks protect admission; they cannot prevent an old process from writing files. Stop or quarantine its execution environment before a replacement can write. If termination is uncertain, retain files and enter needs_attention.

## Workspace and trust boundary

The Rust host creates an owned worktree from an exact base commit and provides a confined ExecutionEnv to the proof-of-concept runtime through the protocol. S3 ([#97](https://github.com/kortiene/switchyard/issues/97)) owns that worktree lifecycle natively in Rust as part of the sandbox. In-progress TypeScript managed-worktree work is stopped and is not this design. M1 targets Linux; S3 must prove one confinement backend on the planned ubuntu-24.04 CI runner and record its actual filesystem, network, process, and resource guarantees. Other host platforms remain unsupported for live execution until separately proven.

Agent-run processes must not access the original checkout, control databases, Pi storage, host credentials, bridge code, or writable Git administrative state. Mediate any required read-only Git inspection. Worktree metadata that refers to the base repository needs explicit mount/access treatment; it is not automatically isolated.

Model-provider credentials belong to the trusted runtime process, not agent shell commands. GitHub publication credentials belong only to the Rust delivery component. Build environments from explicit allowlists. Repository scripts and test code run in confinement too.

### Bridge process confinement and in-process allowlist

The Pi bridge is a separate confined trust domain from the agent execution environment. It holds model credentials and session storage, so forwarding coding operations to Rust is necessary but insufficient.

M1 permits only the pinned Pi Durable/Pi AI runtime and provider/storage adapters, schema validation, deterministic prompt/formatting helpers, and bundled read/write/edit/bash tool adapters whose file/process effects exclusively use the Rust-backed ExecutionEnv. Select these by a host-owned allowlist; freeze their versions and configuration with the attempt. Hooks may validate, record observations, or forward approved operations; they cannot open host tools or broaden policy.

Disable code mode/eval, model-supplied JavaScript, dynamic extension loading, project/user extension discovery, arbitrary MCP servers, direct NodeExecutionEnv, detached subagents, and tools/hooks that perform independent shell/filesystem/network effects. Bundled implementation code is the reviewed trusted computing base; model/repository content is data, never imported or evaluated as host code. Package presence is not permission to register a capability.

| Bridge capability | M1 boundary |
| --- | --- |
| Read | Read-only pinned runtime/package files, immutable host-supplied configuration, and its own session directory |
| Write | Only its private Pi/adapter journal directory and a private bounded temporary directory; neither is agent-accessible |
| Workspace and host filesystem | No direct mount/access to the repository/worktree, Rust mission database, home directory, forge credentials, host sockets or Git metadata |
| Network | OS-enforced default-deny egress except the host-configured model endpoint through a controlled route/proxy and required narrowly controlled resolution; no runtime registry downloads or arbitrary redirects/URLs |
| Process control | No arbitrary child-process creation, ptrace or access to host process credentials; Rust executes commands in the separate agent sandbox |
| IPC | Only inherited supervised channels; requests must pass Rust capability, attempt and generation checks |

Endpoint selection and credentials come from the operator, not the repository/model. Provider endpoints may receive the model context by design; that scoped disclosure is not a general internet capability. The confinement policy must also exclude cloud metadata/local host services and unapproved destination changes. An environment allowlist or an HTTP wrapper alone is not an egress boundary.

Rust supervises bridge resources and lifetime independently of Pi's cooperative cancellation. S3 must demonstrate denied reads/writes/network/child-process attempts from test extension code executing inside the bridge, plus a hung extension that Rust terminates while retaining recoverable storage. If the selected platform cannot enforce either the bridge policy or agent sandbox policy, live execution remains blocked. S2 can prove the protocol with fake providers and execution stubs without claiming these OS guarantees.

Cancellation means stop admission, request runtime abort, stop/drain the entire process tree, and confirm quiescence. Killing a bridge process alone does not prove that descendants stopped.

## Verification and delivery

Rust freezes the verifier definition before implementation and runs it independently of model claims. Observations must cover changes from every tool, including shell commands, and relevant ignored/generated files. Protect the verifier contract; a rewritten test that always exits zero cannot manufacture approval.

A confined host admits the implementing → verifying edge only as a host-supervisor fact, `RequestVerification{quiescent:true}`, after it aborts the session, proves the bridge cgroup empty, and reconciles effects. An unproven cgroup or a live writer is `settle_not_proven` and leaves the phase unchanged; the way out is to retry `request_verification`, or `cancel`. The session record keeps `proxyDirectory`, the host path of the model-proxy directory that `stop` removes.

`mission verify` is the host gate for `switchyard.verifier.rust-verify.v1`. Refusal order is frozen-input drift, then plan-digest mismatch, then the phase gate, then the owned workspace. Drift is `frozen_input_drift`. A plan digest that does not match the plan body is `guard_failed` with `plan_digest_mismatch` and enters `needs_attention` on the first refusal; the way out is `cancel`, then `confirm_cancelled`, then `mission successor`. The check is before any verifier process starts. A missing or uncertain workspace is `workspace_uncertain`; the way out is `mission recover`. An unresolved Linux execution row is `execution_blocked` from that same workspace check. The check does not deliver an admitted stop. Assume-unchanged or skip-worktree index flags are `verifier_index_flags_set`; the way out is `git update-index --no-assume-unchanged <path>` or `--no-skip-worktree <path>`, then run verify again. A path outside `allowedPaths`, a path in `deniedPaths`, more added lines than `maxAddedLines`, a file past the 1 MiB byte cap (`maxBytes:<path>`), or more than 4096 changed paths (`maxChangedPaths:<n>`, evidence keeps the first 4096 paths and the count) records a complete FAIL and leaves the mission in `verifying`. While repairs remain, the way out of that FAIL is `authorize_bounded_repair`. When the repair allowance is exhausted, the way out is `cancel`, then `confirm_cancelled`, then `mission successor`. A clean gate runs `./scripts/rust-verify.sh` in a second bubblewrap profile: the worktree, toolchain, and `RUSTUP_HOME` are read-only, `CARGO_HOME` is an empty directory with read-only `registry/` and `git/` binds, `CARGO_TARGET_DIR` is a writable directory outside the tree, and the network is unshared. The run is a `linux_execution_effects` row with `kind` `verifier`. A host without the `linux-execution` feature, bubblewrap 0.9.0, a delegated cgroup, or a readable pinned toolchain returns `verifier_confinement_unavailable` and stays in `verifying`. Nothing runs unconfined. A timeout, truncated output, or content-digest mismatch is incomplete evidence and enters `needs_attention` through `verification_incomplete`. The way out is explicit recovery to `verifying`, and on a confined ledger, which refuses that, `cancel` and then a successor. A non-zero exit of the script itself, with complete output and a stable digest, is a complete FAIL and stays in `verifying`. A signal, including `SIGXCPU`, is not that exit. The script's wait status comes from a host-trusted record delivered out of band, never from exit-code inference or stdout/stderr. A successful run admits `complete_pass` with origin `host_supervisor`. Notify `verification_pass` and `verification_fail` are `verification_not_host_run` while the frozen verifier has `executes: true`. When that verifier executes, a pass used for admission must also be collected by `switchyard-host-verifier`. A frozen verifier that does not parse, or whose `executes` value is anything other than false or absent, still requires that collector.

Before the script starts, the host runs `rustc -Vv` and `cargo -V` from the pinned toolchain and hashes that output. It does not read identity files from the sandbox. The same profile then builds a fixed no-dependency probe crate `--offline` and runs `cargo metadata --locked --offline`. If that pre-flight fails, `mission verify` returns `verifier_confinement_unavailable` with detail `toolchain_unavailable` or `dependencies_unavailable`. No verdict or evidence row is written, the effect row is `not_applied`, and the mission stays in `verifying`. Way out: install the pinned toolchain under `RUSTUP_HOME`, prefetch `registry/` and `git/` with `cargo fetch --locked`, then verify again. The sandbox `CARGO_HOME` is an empty directory with only those two directories bound read-only.

A run that starts but gives no verdict is incomplete evidence and enters `needs_attention` through `verification_incomplete`. That covers a signal, an OOM kill (`memory.events` `oom_kill`), a `pids.max` or `SIGXCPU` death, the deadline, and a missing, garbage, or empty-hash result. It does not use a repair. Way out: explicit recovery to `verifying`. A confined ledger refuses explicit recovery; its way out is `cancel`, then a successor. Only the script's own non-zero exit, with complete output, both hashes, and a stable digest, is a complete FAIL. A segfault inside `cargo test` is a FAIL because cargo exits 101. Evidence stores `stdoutTail` and `stderrTail` as the last 64 KiB and hashes the full stream. `etcBinds` lists the allowlisted `/etc` paths that existed on the host (`/etc/alternatives`, `/etc/ld.so.cache`, `/etc/ld.so.conf`, `/etc/ld.so.conf.d`). The verifier cgroup is `cpu.max` `200000 100000`, `memory.max` `4G`, and `pids.max` `2048`, recorded next to the toolchain hash. The `prlimit --cpu` backstop is twice the deadline window and is stored as `cpuBackstopSeconds`.

After a kill, the next `mission verify` is `execution_blocked`. `mission recover` settles the `kind: "verifier"` row once the cgroup is proven empty, in that same call. The mission may be in `needs_attention`; explicit recovery to `verifying` is the way out, then verify runs again. On a confined ledger it is `cancel`, then a successor. An unknown `kind` stays `execution_blocked` and is never skipped. Way out: `mission recover` does not settle it; the row stays blocking until an operator removes that effect through the documented execution recovery.

Before verification and review, fence/drain writers and inspect a stable workspace. Evidence records command/environment identity, results, output completeness, and content hashes. Missing/truncated evidence, failed confinement, or incomplete requirements block approval.

Bind approval to a digest of the attempt snapshot, reviewed workspace and ordered evidence/verification. Any review-relevant mutation invalidates it. Recheck at approval and publication, with the workspace frozen through materialization; never rely on a time-of-check/time-of-use gap.

Git trees cannot represent every workspace property. Declare and hash the delivery manifest and exclusion ledger, and prove the published tree corresponds to its promoted entries. Retain verifier-visible excluded artifacts needed to audit the claim.

Publishing requires an explicit authorized command. Persist stable delivery identity and expected branch/commit state before effects. On a lost GitHub reply, inspect/reconcile the existing branch and PR before retrying. A foreign branch or unexpected head is a conflict, not permission to overwrite. Do not silently rebase an approved result. M1 ends at PR publication, not merge or a claim of green CI.

## Scope and deferred work

M1: one operator, one active mission, one repository per mission, one Pi Durable proof-of-concept configuration, one supported confinement backend, CLI plus a local mission page, persistent steering, bounded repairs, independent verification, explicit PR publication.

Deferred past M1: Absurd/PostgreSQL fleet orchestration; multi-host handoff; remote multi-user access; collaborative file editing; arbitrary project-supplied plugins; multiple forge providers; automatic merge/deploy; CI repair automation; institutional memory; legacy session migration.

The native Rust agent runtime is the long-term target, not one of those deferred alternatives. M1 uses the Pi Durable proof of concept. Replacing that adapter is later work on the accepted path.

The trusted bundled Pi adapter is not the arbitrary forge-provider plugin mechanism deferred in [#42](https://github.com/kortiene/switchyard/issues/42).

Forgeyard's [review and promotion model](https://github.com/kortiene/forgeyard/blob/293687987d7b7d7104785513bb0c87ffd3efffbb/README.md) is design input for trusted evidence and exact-content approval. This plan does not claim its implementation can be reused unchanged or modify that repository.
