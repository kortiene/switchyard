//! S2-2: frozen budgets exhaust into needs_attention, and verifier time is
//! not attempt-wall time. No live provider.
use std::time::Duration;

use super::fixtures::{admit, deliver, open_world};
use crate::budget::{
    ATTEMPT_WALL_COUNTS_VERIFIER, ATTEMPT_WALL_SECONDS, DEFAULT_MAX_PLAN_REVISIONS,
    DEFAULT_MAX_REPAIRS,
};
use crate::{CommandBody, CreateMission, Phase, SuccessorChanges};

#[test]
fn attempt_wall_exhausts_without_a_provider_and_does_not_verify() {
    let world = open_world();
    let mut host = crate::Host::open(&world.db).unwrap();
    let created = host
        .create_mission(CreateMission {
            repo: world.repo.clone(),
            issue_number: 218,
            issue_title: "budgets".into(),
            objective: "Freeze the runtime budgets".into(),
            acceptance: "Caps exhaust without a provider".into(),
            actor: "operator".into(),
            max_repairs: DEFAULT_MAX_REPAIRS,
            max_plan_revisions: DEFAULT_MAX_PLAN_REVISIONS,
        })
        .unwrap();
    admit(&mut host, &created.mission_id, CommandBody::StartPlanning);
    let frozen = host.snapshot(&created.mission_id).unwrap();
    assert_eq!(frozen.phase, Phase::Planning);
    let document: serde_json::Value =
        serde_json::from_str(frozen.frozen_inputs_json.as_deref().unwrap()).unwrap();
    let limits = &document["executionLimits"];
    assert_eq!(limits["maxPlanRevisions"], 2);
    assert_eq!(limits["maxRepairs"], 1);
    assert_eq!(limits["bridgeWallSeconds"], 1200);
    assert_eq!(limits["attemptWallSeconds"], 2700);
    assert_eq!(limits["maxModelRequests"], 40);
    assert_eq!(limits["maxRequestBytes"], 256 * 1024);
    assert_eq!(limits["maxResponseBytes"], 1024 * 1024);
    assert_eq!(limits["bridgeCpuSeconds"], 120);
    let before = frozen.frozen_inputs_json.clone();
    let objective = frozen.objective.clone();
    let digest = frozen.content_digest.clone();
    let revision = frozen.revision;

    host.begin_bridge_for_test(&created.mission_id);
    host.advance_attempt_clock_for_test(
        &created.mission_id,
        Duration::from_secs(ATTEMPT_WALL_SECONDS + 1),
    );
    let error = host.enforce_attempt_wall(&created.mission_id).unwrap_err();
    assert_eq!(error.category(), "runtime_budget_exhausted");
    let attention = host.snapshot(&created.mission_id).unwrap();
    assert_eq!(attention.phase, Phase::NeedsAttention);
    assert_eq!(
        attention.attention_reason.as_deref(),
        Some("runtime_budget_exhausted")
    );
    assert_eq!(attention.frozen_inputs_json, before);
    assert_eq!(attention.objective, objective);
    assert_eq!(attention.content_digest, digest);
    assert_eq!(attention.plan_digest, frozen.plan_digest);
    assert_eq!(attention.repair_count, frozen.repair_count);
    assert_eq!(attention.revision, revision + 1);
    assert_ne!(
        attention.permitted_recovery_target,
        Some(Phase::Verifying),
        "budget exhaustion must not take the verification edge"
    );
    assert!(
        attention
            .commands
            .iter()
            .all(|command| command.kind != "request_verification")
    );
    assert!(
        attention
            .commands
            .iter()
            .any(|command| command.kind == "detect_uncertainty")
    );

    let again = host.enforce_attempt_wall(&created.mission_id).unwrap_err();
    assert_eq!(again.category(), "runtime_budget_exhausted");
    let still = host.snapshot(&created.mission_id).unwrap();
    assert_eq!(still.revision, attention.revision);
    assert_eq!(still.frozen_inputs_json, before);

    admit(&mut host, &created.mission_id, CommandBody::Cancel);
    deliver(&mut host, &created.mission_id);
    admit(
        &mut host,
        &created.mission_id,
        CommandBody::ConfirmCancelled,
    );
    assert_eq!(
        host.snapshot(&created.mission_id).unwrap().phase,
        Phase::Cancelled
    );
    let successor = host
        .create_successor_with(
            &created.mission_id,
            "operator",
            &SuccessorChanges {
                max_repairs: Some(4),
                ..SuccessorChanges::default()
            },
        )
        .unwrap();
    assert_eq!(successor.max_repairs, 4);
    assert_eq!(successor.phase, Phase::Draft);
    assert!(successor.frozen_inputs_json.is_none());
    let source = host.snapshot(&created.mission_id).unwrap();
    assert_eq!(source.phase, Phase::Cancelled);
    assert_eq!(source.frozen_inputs_json, before);
}

fn budget_mission(
    host: &mut crate::Host,
    world: &super::fixtures::World,
) -> crate::MissionSnapshot {
    let created = host
        .create_mission(CreateMission {
            repo: world.repo.clone(),
            issue_number: 218,
            issue_title: "budgets".into(),
            objective: "Freeze the runtime budgets".into(),
            acceptance: "Caps exhaust without a provider".into(),
            actor: "operator".into(),
            max_repairs: DEFAULT_MAX_REPAIRS,
            max_plan_revisions: DEFAULT_MAX_PLAN_REVISIONS,
        })
        .unwrap();
    admit(host, &created.mission_id, CommandBody::StartPlanning);
    host.snapshot(&created.mission_id).unwrap()
}

/// The numbers a bridge open reads come from the stored freeze. A stored
/// freeze that no longer matches the attempt must not be read: changing only
/// `maxModelRequests` from 40 to 80 used to hand the splice 80.
#[test]
fn a_drifted_freeze_grants_a_bridge_open_nothing_and_cancel_still_settles() {
    let world = open_world();
    let mut host = crate::Host::open(&world.db).unwrap();
    let frozen = budget_mission(&mut host, &world);
    let intact = host.open_budgets(&frozen.mission_id).unwrap();
    assert_eq!(intact.max_model_requests, Some(40));
    assert_eq!(intact.bridge_wall, Some(Duration::from_secs(1200)));
    assert!(!intact.no_work);
    assert_eq!(
        host.snapshot(&frozen.mission_id).unwrap().revision,
        frozen.revision,
        "an intact freeze records nothing"
    );

    let stored = frozen.frozen_inputs_json.clone().unwrap();
    let raised = stored.replace(r#""maxModelRequests":40"#, r#""maxModelRequests":80"#);
    assert_ne!(raised, stored);
    let raised = raised.replace(r#""bridgeWallSeconds":1200"#, r#""bridgeWallSeconds":9000"#);
    rusqlite::Connection::open(&world.db)
        .unwrap()
        .execute(
            "UPDATE attempts SET frozen_inputs_json = ?1 WHERE id = ?2",
            rusqlite::params![raised, frozen.attempt_id],
        )
        .unwrap();
    // The plain read still shows the stored number. That is what the open
    // used to pass to the splice.
    assert_eq!(
        host.frozen_budgets(&frozen.mission_id)
            .unwrap()
            .unwrap()
            .max_model_requests,
        Some(80)
    );
    let drifted = host.open_budgets(&frozen.mission_id).unwrap();
    assert_eq!(drifted.max_model_requests, None);
    assert_eq!(drifted.bridge_wall, None);
    assert!(
        drifted.no_work,
        "the open that finds the drift already sends no work"
    );
    assert_eq!(
        crate::budget::model_connection_allowance(
            drifted.max_model_requests,
            crate::budget::EgressHistory::fold(None),
            drifted.no_work,
        ),
        0
    );
    let attention = host.snapshot(&frozen.mission_id).unwrap();
    assert_eq!(attention.phase, Phase::NeedsAttention);
    assert_eq!(
        attention.attention_reason.as_deref(),
        Some("frozen_input_drift")
    );
    assert_eq!(
        attention.frozen_inputs_json.as_deref(),
        Some(raised.as_str())
    );

    // A second open grants nothing and writes nothing. The mission is in
    // `needs_attention` now, where an open sends no work.
    let again = host.open_budgets(&frozen.mission_id).unwrap();
    assert_eq!(
        (again.max_model_requests, again.bridge_wall, again.no_work),
        (None, None, true)
    );
    assert_eq!(
        host.snapshot(&frozen.mission_id).unwrap().revision,
        attention.revision
    );

    // Cancel is still the way out. The open that delivers it parses nothing.
    admit(&mut host, &frozen.mission_id, CommandBody::Cancel);
    let stopping = host.open_budgets(&frozen.mission_id).unwrap();
    assert_eq!(
        (
            stopping.max_model_requests,
            stopping.bridge_wall,
            stopping.no_work
        ),
        (None, None, true)
    );
    deliver(&mut host, &frozen.mission_id);
    admit(&mut host, &frozen.mission_id, CommandBody::ConfirmCancelled);
    assert_eq!(
        host.snapshot(&frozen.mission_id).unwrap().phase,
        Phase::Cancelled
    );
}

/// Recovery returns a mission to the phase it left. A frozen budget cannot
/// be raised, so an exhausted attempt must not get back to work that way,
/// on any adapter.
#[test]
fn explicit_recovery_does_not_leave_budget_exhaustion() {
    let world = open_world();
    let mut host = crate::Host::open(&world.db).unwrap();
    let frozen = budget_mission(&mut host, &world);
    host.begin_bridge_for_test(&frozen.mission_id);
    host.advance_attempt_clock_for_test(
        &frozen.mission_id,
        Duration::from_secs(ATTEMPT_WALL_SECONDS + 1),
    );
    host.enforce_attempt_wall(&frozen.mission_id).unwrap_err();
    let attention = host.snapshot(&frozen.mission_id).unwrap();
    assert_eq!(attention.phase, Phase::NeedsAttention);
    assert_eq!(attention.permitted_recovery_target, Some(Phase::Planning));
    let error = host
        .admit(crate::AdmitRequest {
            command_id: None,
            mission_id: frozen.mission_id.clone(),
            attempt_id: Some(frozen.attempt_id.clone()),
            expected_revision: attention.revision,
            actor: "operator".into(),
            origin: crate::CommandOrigin::Operator,
            body: CommandBody::ExplicitRecovery {
                expected_target: Phase::Planning,
                ownership_proven: true,
                effects: crate::domain::EffectProof::Reconciled,
            },
        })
        .unwrap_err();
    assert_eq!(error.category(), "runtime_budget_exhausted", "{error}");
    let still = host.snapshot(&frozen.mission_id).unwrap();
    assert_eq!(still.phase, Phase::NeedsAttention);
    assert_eq!(still.revision, attention.revision);
    admit(&mut host, &frozen.mission_id, CommandBody::Cancel);
    assert_eq!(
        host.snapshot(&frozen.mission_id).unwrap().phase,
        Phase::Cancelling
    );
}

/// SIGKILL recovery records `unsettled_turn` for the turn the dead generation
/// left open. The Pi run id used to be passed as the fact's content digest,
/// so the mission's content digest became `turn-7` or `unreadable`. The
/// digest stays what it was, and the run id is in the supervisor receipt.
#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
#[test]
fn confined_pi_unsettled_turn_keeps_the_content_digest() {
    for turn in ["turn-7", "unreadable"] {
        let world = open_world();
        let mut host = crate::Host::open(&world.db).unwrap();
        let frozen = budget_mission(&mut host, &world);
        let digest = frozen.content_digest.clone();
        assert_ne!(digest, turn);
        host.admit_unsettled_turn(&frozen.mission_id, turn).unwrap();
        let attention = host.snapshot(&frozen.mission_id).unwrap();
        assert_eq!(attention.phase, Phase::NeedsAttention);
        assert_eq!(
            attention.attention_reason.as_deref(),
            Some("unsettled_turn")
        );
        assert_eq!(
            attention.content_digest, digest,
            "the turn evidence replaced the content digest"
        );
        let (payload, receipt): (String, Option<String>) = rusqlite::Connection::open(&world.db)
            .unwrap()
            .query_row(
                "SELECT payload_canonical, runtime_receipt_json FROM commands
                 WHERE kind = 'detect_uncertainty'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(
            payload["body"],
            serde_json::json!({"reason": "unsettled_turn", "contentDigest": null})
        );
        let receipt: serde_json::Value = serde_json::from_str(&receipt.unwrap()).unwrap();
        assert_eq!(receipt, serde_json::json!({"unsettledTurn": turn}));
        // A second report does not write.
        host.admit_unsettled_turn(&frozen.mission_id, "other")
            .unwrap();
        assert_eq!(
            host.snapshot(&frozen.mission_id).unwrap().revision,
            attention.revision
        );
    }
}

/// A host fact and its proof receipt are one write. The receipt used to be
/// stored by a second transaction after the transition had committed, so a
/// failure between the two left the fact durable with no proof. The cancel
/// and pause confirmations store their cgroup proof through the same call.
#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
#[test]
fn confined_pi_host_fact_does_not_commit_without_its_receipt() {
    let world = open_world();
    let mut host = crate::Host::open(&world.db).unwrap();
    let frozen = budget_mission(&mut host, &world);
    let conn = rusqlite::Connection::open(&world.db).unwrap();
    // Fail every write that would put a receipt on the fact.
    conn.execute_batch(
        "CREATE TRIGGER receipt_insert_fails BEFORE INSERT ON commands
           WHEN NEW.kind = 'detect_uncertainty' AND NEW.runtime_receipt_json IS NOT NULL
           BEGIN SELECT RAISE(ABORT, 'receipt write failed'); END;
         CREATE TRIGGER receipt_update_fails BEFORE UPDATE OF runtime_receipt_json ON commands
           WHEN NEW.kind = 'detect_uncertainty'
           BEGIN SELECT RAISE(ABORT, 'receipt write failed'); END;",
    )
    .unwrap();
    host.admit_unsettled_turn(&frozen.mission_id, "turn-7")
        .unwrap_err();
    let after = host.snapshot(&frozen.mission_id).unwrap();
    assert_eq!(
        after.phase,
        Phase::Planning,
        "the fact committed without its receipt"
    );
    assert_eq!(after.revision, frozen.revision);
    assert!(
        after
            .commands
            .iter()
            .all(|command| command.kind != "detect_uncertainty")
    );

    conn.execute_batch("DROP TRIGGER receipt_insert_fails; DROP TRIGGER receipt_update_fails;")
        .unwrap();
    host.admit_unsettled_turn(&frozen.mission_id, "turn-7")
        .unwrap();
    assert_eq!(
        host.snapshot(&frozen.mission_id).unwrap().phase,
        Phase::NeedsAttention
    );
    let receipt: Option<String> = conn
        .query_row(
            "SELECT runtime_receipt_json FROM commands WHERE kind = 'detect_uncertainty'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(receipt.as_deref(), Some(r#"{"unsettledTurn":"turn-7"}"#));
}

/// One host can hold two attempts, one after the other: a mission that
/// ended and the next mission, or a mission and its successor. Each attempt
/// has its own wall. The host used to keep one clock, so the first attempt's
/// charge was the second one's as well.
#[test]
fn attempt_wall_is_charged_per_attempt_in_one_host() {
    let world = open_world();
    let mut host = crate::Host::open(&world.db).unwrap();
    let first = budget_mission(&mut host, &world);
    host.begin_bridge_for_test(&first.mission_id);
    host.advance_attempt_clock_for_test(
        &first.mission_id,
        Duration::from_secs(ATTEMPT_WALL_SECONDS + 1),
    );
    let error = host.enforce_attempt_wall(&first.mission_id).unwrap_err();
    assert_eq!(error.category(), "runtime_budget_exhausted");
    admit(&mut host, &first.mission_id, CommandBody::Cancel);
    deliver(&mut host, &first.mission_id);
    admit(&mut host, &first.mission_id, CommandBody::ConfirmCancelled);
    assert_eq!(
        host.snapshot(&first.mission_id).unwrap().phase,
        Phase::Cancelled
    );

    // The same host, a new attempt. Its bridge is up and nothing was charged.
    let second = budget_mission(&mut host, &world);
    assert_ne!(second.attempt_id, first.attempt_id);
    host.begin_bridge_for_test(&second.mission_id);
    host.enforce_attempt_wall(&second.mission_id)
        .expect("the second attempt has not used the first attempt's wall");
    assert_eq!(
        host.snapshot(&second.mission_id).unwrap().phase,
        Phase::Planning
    );
    // One second short of its own wall is still inside it.
    host.advance_attempt_clock_for_test(
        &second.mission_id,
        Duration::from_secs(ATTEMPT_WALL_SECONDS - 1),
    );
    host.enforce_attempt_wall(&second.mission_id)
        .expect("the second attempt is charged only its own time");
    host.advance_attempt_clock_for_test(&second.mission_id, Duration::from_secs(2));
    let error = host.enforce_attempt_wall(&second.mission_id).unwrap_err();
    assert_eq!(error.category(), "runtime_budget_exhausted");
}

#[test]
fn attempt_wall_does_not_count_two_verifier_deadlines() {
    const {
        assert!(!ATTEMPT_WALL_COUNTS_VERIFIER);
    }
    let world = open_world();
    let mut host = crate::Host::open(&world.db).unwrap();
    let created = host
        .create_mission(CreateMission {
            repo: world.repo.clone(),
            issue_number: 218,
            issue_title: "budgets".into(),
            objective: "Freeze the runtime budgets".into(),
            acceptance: "Caps exhaust without a provider".into(),
            actor: "operator".into(),
            max_repairs: DEFAULT_MAX_REPAIRS,
            max_plan_revisions: DEFAULT_MAX_PLAN_REVISIONS,
        })
        .unwrap();
    admit(&mut host, &created.mission_id, CommandBody::StartPlanning);
    host.begin_bridge_for_test(&created.mission_id);
    host.advance_attempt_clock_for_test(&created.mission_id, Duration::from_secs(20 * 60));
    host.begin_verify_for_test(&created.mission_id);
    // Original verify plus the one repair verify. Each deadline is 1800s.
    host.advance_attempt_clock_for_test(&created.mission_id, Duration::from_secs(1800 * 2));
    host.end_verify_for_test(&created.mission_id);
    host.enforce_attempt_wall(&created.mission_id).unwrap();
    let running = host.snapshot(&created.mission_id).unwrap();
    assert_eq!(running.phase, Phase::Planning);
    assert!(running.attention_reason.is_none());

    host.advance_attempt_clock_for_test(
        &created.mission_id,
        Duration::from_secs(ATTEMPT_WALL_SECONDS - 20 * 60 + 1),
    );
    let error = host.enforce_attempt_wall(&created.mission_id).unwrap_err();
    assert_eq!(error.category(), "runtime_budget_exhausted");
    let attention = host.snapshot(&created.mission_id).unwrap();
    assert_eq!(attention.phase, Phase::NeedsAttention);
    assert_eq!(
        attention.attention_reason.as_deref(),
        Some("runtime_budget_exhausted")
    );
    assert!(
        attention
            .commands
            .iter()
            .all(|command| command.kind != "request_verification")
    );
}

#[test]
fn product_mode_completes_when_idle_with_no_pending_work() {
    assert!(crate::foreground_run_complete(
        false, true, false, false, false
    ));
    assert!(!crate::foreground_run_complete(
        false, true, true, true, false
    ));
    assert!(!crate::foreground_run_complete(
        false, false, false, true, false
    ));
    assert!(crate::foreground_run_complete(
        true, true, false, true, false
    ));
    assert!(
        !crate::foreground_run_complete(true, true, false, false, false),
        "the s3-acceptance replay still waits for its composed effects"
    );
    assert!(
        !crate::foreground_run_complete(false, true, false, true, true),
        "a failed or unanswered run is not complete"
    );
    assert_eq!(
        crate::plan_wait_outcome(false, true, false, true, true),
        Some("failed"),
        "a failed or unanswered plan wait ends without the bridge wall"
    );
    assert_eq!(
        crate::plan_wait_outcome(false, false, true, false, true),
        Some("failed")
    );
    assert_eq!(
        crate::plan_wait_outcome(false, true, false, true, false),
        Some("complete")
    );
    assert_eq!(
        crate::plan_wait_outcome(true, true, false, false, false),
        None
    );
    assert!(
        !crate::OPERATOR_STOP_NO_RECEIPT.contains("before runtime accepted"),
        "the stop reason must not claim the command was not accepted"
    );
}

/// #258. A refused `approve_plan` starts no run. The runtime is idle,
/// nothing is pending and no run failed, which is what a finished run looks
/// like. The wait used to see only those three facts.
#[test]
fn plan_wait_reports_a_refused_approval_as_rejected() {
    // What the wait reported for a refused approval before it was given the
    // state of the command: the product fixture, idle, nothing pending.
    assert_eq!(
        crate::plan_wait_outcome(false, true, false, true, false),
        Some("complete")
    );
    // With the state, the same facts are `rejected`.
    assert_eq!(
        crate::approval_wait_outcome(Some("rejected"), false, true, false, true, false),
        Some("rejected")
    );
    // The refusal is the outcome whatever else is on record: a bridge that
    // is still busy, a failure left by an earlier run, the composed replay.
    for s3_acceptance in [false, true] {
        for idle in [false, true] {
            for pending in [false, true] {
                for composed in [false, true] {
                    for failed in [false, true] {
                        assert_eq!(
                            crate::approval_wait_outcome(
                                Some("rejected"),
                                s3_acceptance,
                                idle,
                                pending,
                                composed,
                                failed
                            ),
                            Some("rejected"),
                            "s3={s3_acceptance} idle={idle} pending={pending} \
                             composed={composed} failed={failed}"
                        );
                    }
                }
            }
        }
    }
}

/// #258. Only `rejected` changes the plan wait. An approval that is pending,
/// acknowledged or reconciled, and a mission with no approval at all, get
/// exactly what the wait reported before.
#[test]
fn plan_wait_is_unchanged_for_an_approval_that_was_not_refused() {
    for state in [
        None,
        Some("pending"),
        Some("acknowledged"),
        Some("reconciled"),
        Some("superseded"),
    ] {
        for s3_acceptance in [false, true] {
            for idle in [false, true] {
                for pending in [false, true] {
                    for composed in [false, true] {
                        for failed in [false, true] {
                            assert_eq!(
                                crate::approval_wait_outcome(
                                    state,
                                    s3_acceptance,
                                    idle,
                                    pending,
                                    composed,
                                    failed
                                ),
                                crate::plan_wait_outcome(
                                    s3_acceptance,
                                    idle,
                                    pending,
                                    composed,
                                    failed
                                ),
                                "state={state:?} s3={s3_acceptance} idle={idle} \
                                 pending={pending} composed={composed} failed={failed}"
                            );
                        }
                    }
                }
            }
        }
    }
    // An acknowledged approval whose run ended normally is still complete.
    assert_eq!(
        crate::approval_wait_outcome(Some("acknowledged"), false, true, false, true, false),
        Some("complete")
    );
    // One whose run failed or went unanswered is still failed.
    assert_eq!(
        crate::approval_wait_outcome(Some("acknowledged"), false, true, false, true, true),
        Some("failed")
    );
    // One that is still running keeps the wait going.
    assert_eq!(
        crate::approval_wait_outcome(Some("acknowledged"), false, false, false, false, false),
        None
    );
}

#[test]
fn repair_wait_does_not_treat_a_pending_or_superseded_repair_as_complete() {
    assert_eq!(
        crate::repair_wait_outcome(true, Some("pending"), false),
        None
    );
    assert_eq!(
        crate::repair_wait_outcome(true, Some("superseded"), false),
        Some("repair_after_settle")
    );
    assert_eq!(
        crate::repair_wait_outcome(true, Some("acknowledged"), false),
        Some("complete")
    );
    // A repair run that failed or went unanswered is not complete. It is
    // over, so the wait ends with its own outcome. It used to return `None`
    // and wait until a frozen wall ran out.
    for state in ["acknowledged", "reconciled"] {
        assert_eq!(
            crate::repair_wait_outcome(true, Some(state), true),
            Some("failed"),
            "{state}"
        );
        // Still running: the failure on record may be the previous run's.
        assert_eq!(
            crate::repair_wait_outcome(false, Some(state), true),
            None,
            "{state}"
        );
    }
    // A repair Pi refused was sent and refused, so no run of it started and
    // none will end. The wait ends at once and says so, whatever the bridge
    // is doing. It used to return `None` and wait until a frozen wall ran
    // out.
    for (idle, failed) in [(true, false), (false, false), (true, true), (false, true)] {
        assert_eq!(
            crate::repair_wait_outcome(idle, Some("rejected"), failed),
            Some("rejected"),
            "idle={idle} failed={failed}"
        );
    }
    // A failure does not change what pending and superseded mean.
    assert_eq!(
        crate::repair_wait_outcome(true, Some("pending"), true),
        None
    );
    assert_eq!(
        crate::repair_wait_outcome(true, Some("superseded"), true),
        Some("repair_after_settle")
    );
    let error = crate::Error::RepairAfterSettle;
    assert_eq!(error.category(), "repair_after_settle");
    assert!(error.to_string().contains("mission recover"), "{error}");
}

#[test]
fn ledger_frozen_at_1a12f25_reopens_without_drift_and_admits_pause_and_verification() {
    let world = open_world();
    let mut host = crate::Host::open(&world.db).unwrap();
    let written = plant_pre_budget_freeze(&mut host, &world);
    let conn = rusqlite::Connection::open(&world.db).unwrap();
    conn.execute(
        "UPDATE attempts SET frozen_inputs_json = ?1 WHERE id = ?2",
        rusqlite::params![crate::freeze::FREEZE_AT_1A12F25, written.attempt_id],
    )
    .unwrap();
    drop(conn);
    drop(host);

    let mut host = crate::Host::open(&world.db).unwrap();
    assert_eq!(
        host.canonical_attempt_freeze(&written.mission_id).unwrap(),
        crate::freeze::FREEZE_AT_1A12F25
    );
    admit(&mut host, &written.mission_id, CommandBody::Pause);
    let paused = host.snapshot(&written.mission_id).unwrap();
    assert_eq!(paused.phase, Phase::Pausing);
    assert!(paused.attention_reason.is_none());
    assert_eq!(
        paused.frozen_inputs_json.as_deref(),
        Some(crate::freeze::FREEZE_AT_1A12F25)
    );

    let world = open_world();
    let mut host = crate::Host::open(&world.db).unwrap();
    let created = plant_pre_budget_freeze(&mut host, &world);
    let digest = {
        use super::fixtures::{notify, plan_note, stored_plan_digest};
        assert_eq!(
            notify(&mut host, &created.mission_id, plan_note("do the work")),
            Phase::AwaitingPlanApproval
        );
        let digest = stored_plan_digest(&host, &created.mission_id);
        admit(
            &mut host,
            &created.mission_id,
            CommandBody::ApprovePlan {
                plan_digest: digest.clone(),
            },
        );
        digest
    };
    let _ = digest;
    admit(
        &mut host,
        &created.mission_id,
        CommandBody::RequestVerification { quiescent: true },
    );
    let verifying = host.snapshot(&created.mission_id).unwrap();
    assert_eq!(verifying.phase, Phase::Verifying);
    assert!(verifying.attention_reason.is_none());
    assert_eq!(
        verifying.frozen_inputs_json.as_deref(),
        Some(crate::freeze::FREEZE_AT_1A12F25)
    );
}

#[test]
fn old_freeze_without_model_harness_still_cancels() {
    let world = open_world();
    let mut host = crate::Host::open(&world.db).unwrap();
    let written = plant_pre_budget_freeze(&mut host, &world);
    admit(&mut host, &written.mission_id, CommandBody::Cancel);
    let cancelling = host.snapshot(&written.mission_id).unwrap();
    assert_eq!(cancelling.phase, Phase::Cancelling);
    assert!(
        cancelling
            .frozen_inputs_json
            .as_deref()
            .is_some_and(|frozen| !frozen.contains("modelHarness")),
        "{}",
        cancelling.frozen_inputs_json.as_deref().unwrap_or("")
    );
    assert_eq!(
        cancelling.frozen_inputs_json.as_deref(),
        Some(crate::freeze::FREEZE_AT_1A12F25)
    );
}

fn plant_pre_budget_freeze(
    host: &mut crate::Host,
    world: &super::fixtures::World,
) -> crate::MissionSnapshot {
    let created = super::fixtures::create(host, &world.repo, 2);
    let conn = rusqlite::Connection::open(&world.db).unwrap();
    conn.execute(
        "UPDATE missions SET objective = ?1, source_issue_json = ?2 WHERE id = ?3",
        rusqlite::params![
            "Ship the freeze",
            r#"{"number":172,"provider":"github","snapshotAt":10,"title":"S4-A"}"#,
            created.mission_id,
        ],
    )
    .unwrap();
    conn.execute(
        "UPDATE tasks SET acceptance_criteria = ?1 WHERE mission_id = ?2 AND root = 1",
        rusqlite::params!["Inputs stay put", created.mission_id],
    )
    .unwrap();
    conn.execute(
        "UPDATE attempts SET base_sha = 'abc', max_repairs = 2, max_plan_revisions = 3, policy_json = ?1 WHERE mission_id = ?2 AND active = 1",
        rusqlite::params![
            r#"{"credentials":"none","maxPlanRevisions":3,"maxRepairs":2,"planningTools":"read-only"}"#,
            created.mission_id,
        ],
    )
    .unwrap();
    drop(conn);
    admit(host, &created.mission_id, CommandBody::StartPlanning);
    let written = host.snapshot(&created.mission_id).unwrap();
    assert_eq!(
        written.frozen_inputs_json.as_deref(),
        Some(crate::freeze::FREEZE_AT_1A12F25)
    );
    written
}
