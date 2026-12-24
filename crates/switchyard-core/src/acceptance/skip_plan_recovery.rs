//! Recovery and resume cannot enter work that no `approve_plan` authorized,
//! and publish cannot deliver it.
use super::fixtures::{
    admit, admit_expect, create, deliver, notify, open_world, pass_note, plan_note,
    stored_plan_digest,
};
use crate::domain::AttentionReason;
use crate::execution::RuntimeNotification;
use crate::{CommandBody, EffectProof, Host, MissionSnapshot, Phase};
use std::path::Path;

const REVIEW_REASONS: [AttentionReason; 3] = [
    AttentionReason::InvalidApproval,
    AttentionReason::VerificationError,
    AttentionReason::VerificationIncomplete,
];

const BEFORE_APPROVAL: [Phase; 3] = [Phase::Draft, Phase::Planning, Phase::AwaitingPlanApproval];

const AFTER_APPROVAL: [Phase; 4] = [
    Phase::Implementing,
    Phase::Verifying,
    Phase::AwaitingReview,
    Phase::Approved,
];

/// Drive a new mission to `target` through admitted commands only.
fn drive_to(host: &mut Host, mission: &str, target: Phase) {
    let phase = |host: &Host| host.snapshot(mission).unwrap().phase;
    while phase(host) != target {
        match phase(host) {
            Phase::Draft => {
                admit(host, mission, CommandBody::StartPlanning);
                deliver(host, mission);
            }
            Phase::Planning => {
                notify(host, mission, plan_note("implement the ledger"));
            }
            Phase::AwaitingPlanApproval => {
                let plan_digest = stored_plan_digest(host, mission);
                admit(host, mission, CommandBody::ApprovePlan { plan_digest });
                deliver(host, mission);
            }
            Phase::Implementing => {
                notify(
                    host,
                    mission,
                    RuntimeNotification::ImplementationSettled { quiescent: true },
                );
            }
            Phase::Verifying => {
                let digest = host.snapshot(mission).unwrap().content_digest;
                notify(host, mission, pass_note(&digest));
            }
            Phase::AwaitingReview => {
                let digest = host.snapshot(mission).unwrap().content_digest;
                admit(
                    host,
                    mission,
                    CommandBody::ApproveReview {
                        digest,
                        rationale: "matches the frozen acceptance".into(),
                    },
                );
            }
            other => panic!("no step from {other} towards {target}"),
        }
    }
}

fn mission_at(host: &mut Host, repo: &Path, target: Phase) -> String {
    let mission = create(host, repo, 2).mission_id;
    drive_to(host, &mission, target);
    mission
}

fn attention(host: &mut Host, mission: &str, reason: AttentionReason) -> MissionSnapshot {
    let phase = notify(
        host,
        mission,
        RuntimeNotification::Uncertainty {
            reason,
            detail: "operator must look".into(),
        },
    );
    assert_eq!(phase, Phase::NeedsAttention);
    host.snapshot(mission).unwrap()
}

fn recovery(expected_target: Phase) -> CommandBody {
    CommandBody::ExplicitRecovery {
        expected_target,
        ownership_proven: true,
        effects: EffectProof::Reconciled,
    }
}

fn publish() -> CommandBody {
    CommandBody::Publish {
        target_branch: "switchyard/s1".into(),
        base_branch: "main".into(),
        authorized: true,
    }
}

fn pause(host: &mut Host, mission: &str) {
    admit(host, mission, CommandBody::Pause);
    deliver(host, mission);
    admit(host, mission, CommandBody::ConfirmStopped);
    assert_eq!(host.snapshot(mission).unwrap().phase, Phase::Paused);
}

/// The plan-approval guard refuses, and the mission does not move.
fn assert_refused(host: &mut Host, mission: &str, body: CommandBody, case: &str) {
    let before = host.snapshot(mission).unwrap();
    let error = admit_expect(host, mission, body).unwrap_err();
    assert_eq!(error.category(), "guard_failed", "{case}: {error}");
    assert!(
        error.to_string().contains("requires an approve_plan"),
        "{case}: {error}"
    );
    let after = host.snapshot(mission).unwrap();
    assert_eq!(after.phase, before.phase, "{case}");
    assert_eq!(after.revision, before.revision, "{case}");
    assert_eq!(
        after.permitted_recovery_target, before.permitted_recovery_target,
        "{case}"
    );
    assert_eq!(after.resume_target, before.resume_target, "{case}");
}

fn execute(db: &Path, sql: &str, mission: &str) {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
    assert_eq!(conn.execute(sql, [mission]).unwrap(), 1, "{sql}");
}

#[test]
fn recovery_to_verifying_is_refused_before_plan_approval() {
    let world = open_world();
    let mut host = Host::open(&world.db).unwrap();
    for start in BEFORE_APPROVAL {
        for reason in REVIEW_REASONS {
            let case = format!("{start} {reason:?}");
            let mission = mission_at(&mut host, &world.repo, start);
            let snap = attention(&mut host, &mission, reason);
            assert_eq!(
                snap.permitted_recovery_target,
                Some(Phase::Verifying),
                "{case}"
            );
            // A stored digest is present here and still does not prove approval.
            assert_eq!(
                snap.plan_digest.is_some(),
                start == Phase::AwaitingPlanApproval,
                "{case}"
            );
            assert_refused(&mut host, &mission, recovery(Phase::Verifying), &case);

            admit(&mut host, &mission, CommandBody::Cancel);
            deliver(&mut host, &mission);
            admit(&mut host, &mission, CommandBody::ConfirmCancelled);
            assert_eq!(
                host.snapshot(&mission).unwrap().phase,
                Phase::Cancelled,
                "{case}"
            );
        }
    }
}

#[test]
fn a_recovery_target_recorded_by_an_older_ledger_is_still_refused() {
    let world = open_world();
    let mut host = Host::open(&world.db).unwrap();
    let mission = create(&mut host, &world.repo, 2).mission_id;
    drop(host);
    execute(
        &world.db,
        "UPDATE missions SET phase = 'needs_attention', prior_phase = 'draft',
         attention_reason = 'invalid_approval', permitted_recovery_target = 'verifying'
         WHERE id = ?1",
        &mission,
    );
    let mut host = Host::open(&world.db).unwrap();
    assert_refused(
        &mut host,
        &mission,
        recovery(Phase::Verifying),
        "older ledger",
    );
}

/// Before recovery checked plan approval, this mission could reach `verifying`
/// from `draft`. The ledger is edited to that point; later steps are commands.
#[test]
fn an_older_ledger_approved_without_a_plan_cannot_publish() {
    let world = open_world();
    let mut host = Host::open(&world.db).unwrap();
    let mission = create(&mut host, &world.repo, 2).mission_id;
    drop(host);
    execute(
        &world.db,
        "UPDATE missions SET phase = 'verifying' WHERE id = ?1",
        &mission,
    );
    let mut host = Host::open(&world.db).unwrap();
    drive_to(&mut host, &mission, Phase::Approved);
    assert!(
        host.decisions(&mission)
            .unwrap()
            .iter()
            .all(|decision| decision.action != "approve_plan")
    );

    assert_refused(&mut host, &mission, publish(), "older ledger");
    let snap = host.snapshot(&mission).unwrap();
    assert_eq!(snap.phase, Phase::Approved);
    assert!(snap.delivery.is_none());

    admit(&mut host, &mission, CommandBody::Cancel);
    deliver(&mut host, &mission);
    admit(&mut host, &mission, CommandBody::ConfirmCancelled);
    assert_eq!(host.snapshot(&mission).unwrap().phase, Phase::Cancelled);
}

#[test]
fn publish_requires_a_current_plan_approval() {
    for (change, restore) in [
        ("invalidated = 1", "invalidated = 0"),
        (
            "attempt_id = 'a-other'",
            "attempt_id = (SELECT attempt_id FROM decisions
             WHERE mission_id = ?1 AND action = 'approve_review')",
        ),
    ] {
        let world = open_world();
        let mut host = Host::open(&world.db).unwrap();
        let mission = mission_at(&mut host, &world.repo, Phase::Approved);
        drop(host);
        let set = |value: &str| {
            let sql = format!(
                "UPDATE decisions SET {value}
                 WHERE mission_id = ?1 AND action = 'approve_plan'"
            );
            execute(&world.db, &sql, &mission);
        };

        set(change);
        let mut host = Host::open(&world.db).unwrap();
        assert_refused(&mut host, &mission, publish(), change);
        drop(host);

        set(restore);
        let mut host = Host::open(&world.db).unwrap();
        admit(&mut host, &mission, publish());
        let snap = host.snapshot(&mission).unwrap();
        assert_eq!(snap.phase, Phase::Publishing);
        assert!(snap.delivery.is_some());
    }
}

#[test]
fn a_revised_plan_still_needs_its_own_approval() {
    let world = open_world();
    let mut host = Host::open(&world.db).unwrap();
    let mission = mission_at(&mut host, &world.repo, Phase::AwaitingPlanApproval);
    admit(
        &mut host,
        &mission,
        CommandBody::RequestRevisedPlan {
            feedback: "narrow the change".into(),
        },
    );
    deliver(&mut host, &mission);
    notify(&mut host, &mission, plan_note("a narrower plan"));
    attention(&mut host, &mission, AttentionReason::InvalidApproval);
    assert_refused(
        &mut host,
        &mission,
        recovery(Phase::Verifying),
        "revised plan",
    );
}

/// No command returns an approved mission to planning today, so the ledger is
/// edited to hold an approval that is invalidated or belongs elsewhere.
#[test]
fn an_approval_that_is_not_current_does_not_admit_recovery() {
    for change in ["invalidated = 1", "attempt_id = 'a-other'"] {
        let world = open_world();
        let mut host = Host::open(&world.db).unwrap();
        let mission = mission_at(&mut host, &world.repo, Phase::Implementing);
        attention(&mut host, &mission, AttentionReason::Uncertainty);
        drop(host);
        let sql = format!(
            "UPDATE decisions SET {change}
             WHERE mission_id = ?1 AND action = 'approve_plan'"
        );
        execute(&world.db, &sql, &mission);
        let mut host = Host::open(&world.db).unwrap();
        assert_refused(&mut host, &mission, recovery(Phase::Implementing), change);
    }
}

#[test]
fn recovery_after_plan_approval_is_unchanged() {
    for start in AFTER_APPROVAL {
        let mut cases = vec![(AttentionReason::Uncertainty, start)];
        cases.extend(REVIEW_REASONS.map(|reason| (reason, Phase::Verifying)));
        for (reason, target) in cases {
            let world = open_world();
            let mut host = Host::open(&world.db).unwrap();
            let mission = mission_at(&mut host, &world.repo, start);
            let snap = attention(&mut host, &mission, reason);
            assert_eq!(snap.permitted_recovery_target, Some(target));
            admit(&mut host, &mission, recovery(target));
            assert_eq!(
                host.snapshot(&mission).unwrap().phase,
                target,
                "{start} {reason:?}"
            );
        }
    }
}

#[test]
fn recovery_to_a_phase_before_plan_approval_is_unchanged() {
    for start in BEFORE_APPROVAL {
        for reason in [
            AttentionReason::Uncertainty,
            AttentionReason::ExecutionUncertain,
        ] {
            let world = open_world();
            let mut host = Host::open(&world.db).unwrap();
            let mission = mission_at(&mut host, &world.repo, start);
            attention(&mut host, &mission, reason);
            admit(&mut host, &mission, recovery(start));
            assert_eq!(host.snapshot(&mission).unwrap().phase, start);
        }
    }
}

#[test]
fn a_pause_before_plan_approval_recovers_and_resumes_to_the_same_phase() {
    for start in BEFORE_APPROVAL {
        let world = open_world();
        let mut host = Host::open(&world.db).unwrap();
        let mission = mission_at(&mut host, &world.repo, start);
        pause(&mut host, &mission);
        attention(&mut host, &mission, AttentionReason::InvalidApproval);
        admit(&mut host, &mission, recovery(Phase::Paused));
        admit(
            &mut host,
            &mission,
            CommandBody::Resume { authorized: true },
        );
        assert_eq!(host.snapshot(&mission).unwrap().phase, start);
    }
}

#[test]
fn resume_into_approved_work_requires_a_current_plan_approval() {
    for target in AFTER_APPROVAL {
        let world = open_world();
        let mut host = Host::open(&world.db).unwrap();
        let mission = mission_at(&mut host, &world.repo, target);
        pause(&mut host, &mission);
        drop(host);
        let set_invalidated = |value: u8| {
            let sql = format!(
                "UPDATE decisions SET invalidated = {value}
                 WHERE mission_id = ?1 AND action = 'approve_plan'"
            );
            execute(&world.db, &sql, &mission);
        };
        let resume = CommandBody::Resume { authorized: true };

        // No command sequence reaches this state, so the ledger is edited.
        set_invalidated(1);
        let mut host = Host::open(&world.db).unwrap();
        assert_refused(&mut host, &mission, resume.clone(), &target.to_string());
        drop(host);

        set_invalidated(0);
        let mut host = Host::open(&world.db).unwrap();
        admit(&mut host, &mission, resume);
        assert_eq!(host.snapshot(&mission).unwrap().phase, target);
    }
}
