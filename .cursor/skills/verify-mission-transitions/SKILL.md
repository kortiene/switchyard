---
name: verify-mission-transitions
description: Model-check Switchyard mission phase transitions with TLA+/TLC and replay approval-gate paths on the real switchyard CLI. Use when changing crates/switchyard-core/src/transitions.rs, domain.rs recovery helpers, policy.rs pause/resume/recovery projection, or CLI command admission.
---

# Verify mission transitions

A mission must not skip approval gates: `implementing` only after plan approval, `approved` only after a complete pass and review approval, `publishing`/`published` only after review approval, and a terminal phase never moves again. If that breaks, Switchyard can treat unapproved work as ready to publish.

This skill checks that promise with TLA+ and TLC, then probes the real `switchyard` CLI. TLA+ is the tool because the question is whether commands can fire in a bad order across pause, cancel, uncertainty, and recovery, which unit tests sample rather than exhaust. The model is finite: 15 phases and boolean approval flags.

## Fixed finding

The code once broke `PlanApprovalBeforeWork`: a draft mission could take `detect_uncertainty` with `invalid_approval`, recover to `verifying`, and reach `publishing` with no `approve_plan`. `policy.rs` `require_plan_approval` now refuses `explicit_recovery` and `resume` into `implementing`, `verifying`, `awaiting_review` or `approved` with `guard_failed` unless the current attempt has an `approve_plan` decision that is not invalidated. `publish` has the same check, for missions that an older ledger already holds in `approved`. The model starts from `draft`, so it cannot reach that state; `acceptance/skip_plan_recovery.rs` covers it.

`scripts/replay-finding.py` replays that path. It exits 1 with `FINDING` if the CLI admits it again. Do not weaken `PlanApprovalBeforeWork` to make TLC pass.

## Property and harm

- Property: every reachable phase sequence obeys the normative transition table, and approval/publication phases keep their recorded approval bits.
- Harm: a skipped gate lets a mission look `approved` or `published` without the plan or review the operator actually accepted.

## What is covered

| Code | Role |
| --- | --- |
| `crates/switchyard-core/src/transitions.rs` `target_spec` | Allowed `(phase, command)` edges, terminal immutability |
| `crates/switchyard-core/src/domain.rs` `Phase::is_pause_source`, `permitted_recovery_target`, `validated_recovery_target`, `repaired_resume_target` | Pause sources and recovery/resume targets |
| `crates/switchyard-core/src/policy.rs` `project` | Pause stores `resumeTarget`; recovery rewrites targets after drift |
| `crates/switchyard-core/src/policy.rs` `require_plan_approval` | Recovery and resume into approved work, and `publish`, need a current `approve_plan` |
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

A successful run prints `check ok` and exits 0. `FINDING` with exit 1 means the skipped plan gate is back.

Read every TLC result with `/statechart`. If an invariant fails, treat the counterexample as a sequence of mission commands and phases, then replay it on the CLI or as a unit test. If the replay does not happen, the model is wrong until proven otherwise.

Java 21 and Python 3 are enough besides the repo's Rust toolchain. The first run needs network access to fetch the TLC jar.

## Tell a bug from a modeling error

- Correspondence extra/missing edges: `transitions.rs` changed. If the change is intended, update the expected table, the TLA+ actions, and the sync commit. If not, the code is wrong.
- CLI probe got a category other than `illegal_transition` for draft `publish` / `approve_plan` / `approve_review`: the host admitted a skipped gate. That is a product bug. Do not weaken the probe.
- TLC invariant failure on `PlanApprovalBeforeWork`: replay with `scripts/replay-finding.py`. If the CLI reaches `publishing` with `planDigest` null, the fixed finding has regressed. Do not drop the invariant to make TLC pass.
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
