---
name: verify-mission-transitions
description: Model-check Switchyard mission phase transitions with TLA+/TLC and replay approval-gate paths on the real switchyard CLI. Use when changing crates/switchyard-core/src/transitions.rs, domain.rs recovery helpers, policy.rs pause/resume/recovery projection, or CLI command admission.
---

# Verify mission transitions

A mission must not skip approval gates: `implementing` only after plan approval, `approved` only after a complete pass and review approval, `publishing`/`published` only after review approval, and a terminal phase never moves again. If that breaks, Switchyard can treat unapproved work as ready to publish.

This skill checks that promise with TLA+ and TLC, then probes the real `switchyard` CLI. TLA+ is the tool because the question is whether commands can fire in a bad order across pause, cancel, uncertainty, and recovery, which unit tests sample rather than exhaust. The model is finite: 15 phases and boolean approval flags.

## Current finding

The current code breaks `PlanApprovalBeforeWork`. Replay on the CLI:

1. `mission create` leaves the mission in `draft` with `planDigest` null and `inputsFrozen` false.
2. `mission command --kind detect_uncertainty --payload '{"reason":"invalid_approval"}'` moves it to `needs_attention` with `permittedRecoveryTarget` `verifying`. `policy.rs` admits every `DetectUncertainty`. `domain.rs` `permitted_recovery_target` sends `invalid_approval` to `verifying` from any non-special phase.
3. `mission command --kind explicit_recovery --payload '{"expectedTarget":"verifying","ownershipProven":true,"effects":"reconciled"}'` moves it to `verifying` with still no plan.
4. FakeRuntime `mission notify` `verification_pass` moves it to `awaiting_review`.
5. `approve_review` moves it to `approved`.
6. `publish` with `"authorized":true` moves it to `publishing` and records delivery intent. This host still does not write to GitHub.
7. The same recovered `awaiting_review` state also admits `request_changes`, which enters `implementing` with no plan. That is the same skipped plan gate.

Harm: the ledger can show `approved` and `publishing` for a mission that never froze planning or approved a plan. Do not weaken `PlanApprovalBeforeWork` to make TLC pass. Do not change product code unless the user asks.

`scripts/check.sh` exits 1 with `FINDING:` while this path still works.

## Property and harm

- Property: every reachable phase sequence obeys the normative transition table, and approval/publication phases keep their recorded approval bits.
- Harm: a skipped gate lets a mission look `approved` or `published` without the plan or review the operator actually accepted.

## What is covered

| Code | Role |
| --- | --- |
| `crates/switchyard-core/src/transitions.rs` `target_spec` | Allowed `(phase, command)` edges, terminal immutability |
| `crates/switchyard-core/src/domain.rs` `Phase::is_pause_source`, `permitted_recovery_target`, `validated_recovery_target`, `repaired_resume_target` | Pause sources and recovery/resume targets |
| `crates/switchyard-core/src/policy.rs` `project` | Pause stores `resumeTarget`; recovery rewrites targets after drift |
| `crates/switchyard/src/cli.rs` `mission command` | Operator admission of those command kinds |

Sync commit: `3030aa87748b785302482ae7f22e815cf33216e4`

Move that commit forward only after you confirm the model and correspondence script still describe the code at the new commit.

## Bounds and assumptions

- One mission, one command at a time. No owner-lock races, no SQLite crash, no confined Pi.
- Payloads, digests, and GitHub receipts are abstracted to booleans: `planApproved`, `completePass`, `reviewApproved`, `contentDrift`, `deliveryInFlight`.
- `mission content` drift in `awaiting_review` or `approved` is modeled as `ObserveDrift`, matching review-gated `needs_attention`.
- `DiscoverPublicationCompleted` is allowed only when a delivery was in flight or review was approved, matching the product rule that cancellation cannot invent a publication.
- Repair and plan-revision counters are not modeled. Exhausting those limits is a later target.
- A TLC pass covers this model, not the whole host.

## Run

From the repository root:

```bash
.cursor/skills/verify-mission-transitions/scripts/check.sh
```

The script:

1. Runs `scripts/correspond.py`, which checks that `transitions.rs` still has the 48 edges and that a draft CLI mission still refuses `publish`, `approve_plan`, and `approve_review` with `illegal_transition`.
2. Downloads TLC `tla2tools.jar` v1.7.4 into `/tmp/switchyard-tla` if needed, then model-checks `tla/MissionTransitions.tla`.
3. Replays the skip-plan path on the CLI with `scripts/replay-finding.py`.
4. Model-checks `tla/MissionTransitionsBroken.tla`, which adds publish-from-draft. That run must fail. A passing broken variant means the check cannot fail.

While the finding above is open, a successful skill run ends with `FINDING:` and exit 1. After a code fix, the same command must print `check ok` and exit 0.

Read every TLC result with `/statechart`. If an invariant fails, treat the counterexample as a sequence of mission commands and phases, then replay it on the CLI or as a unit test. If the replay does not happen, the model is wrong until proven otherwise.

Java 21 and Python 3 are enough besides the repo's Rust toolchain. The first run needs network access to fetch the TLC jar.

## Tell a bug from a modeling error

- Correspondence extra/missing edges: `transitions.rs` changed. If the change is intended, update the expected table, the TLA+ actions, and the sync commit. If not, the code is wrong.
- CLI probe got a category other than `illegal_transition` for draft `publish` / `approve_plan` / `approve_review`: the host admitted a skipped gate. That is a product bug. Do not weaken the probe.
- TLC invariant failure on `PlanApprovalBeforeWork`: replay with `scripts/replay-finding.py`. If the CLI still reaches `publishing` with `planDigest` null, this is the documented product finding. Do not drop the invariant to make TLC pass.
- Any other TLC invariant failure: either the model drifted or a different rule broke. Replay the path. Do not drop the invariant.
- Broken variant unexpectedly passes: the checker is not looking at `PublishingRequiresReviewApproval`. Fix the skill, not the product.

## Update after an intended change

1. Edit the code.
2. Update `MissionTransitions.tla`, `correspond.py` `EXPECTED`, and this coverage table so they describe the new code.
3. Rerun `scripts/check.sh`.
4. Confirm `/statechart` still matches the operator phases.
5. Move the sync commit to the commit you just confirmed.

If a later change touched the covered files and nobody reran this skill, use `/maintain-formal-verification-skill`.

## Not covered

Owner-lock exclusion, command-id idempotency, plan-digest matching, confined-path writes, and GitHub publication receipts are outside this check. A close second target is exclusive owner-lock admission (`second_active_owner`).
