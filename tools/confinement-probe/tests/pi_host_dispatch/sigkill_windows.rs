//! Host SIGKILL at a named point of one `process.start`, on each side of the
//! release and on each side of the entry report.
//!
//! The worker host stops at a `crash_at` barrier inside the launch, prints
//! `AT-<stage>` and never returns. The test kills it there, so the ledger a
//! reopen finds is the one that stage commits and not whatever the scheduler
//! reached:
//!
//! | stage | committed before it | stored row |
//! | --- | --- | --- |
//! | `ready` | intent, supervisor ready, no GO marker | `prepared`, not released |
//! | `released` | GO marker; GO not written yet | `prepared`, released |
//! | `go` | GO written; entry not read | `prepared`, released |
//! | `entered` | entry report | `entered` |
//!
//! `ready` and `released` are the two sides of the release. `go` and
//! `entered` are the two sides of the entry report, which is not a boundary:
//! both record `unsettled_turn`. Before the release nothing is recorded and
//! the turn is replayed.
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use switchyard_core::{AdmitRequest, CommandBody, CommandOrigin, EffectProof, Host, Phase};

use super::{World, effect_ids, output_text, stored_command, until};

/// What the dead generation left, read without a lock before any reopen.
struct Crash {
    world: World,
    /// `Host::inspect` of the ledger as the kill left it.
    before: Value,
    /// `(state, request_id, runtime_receipt_json)` of the one work command.
    work: (String, String, Option<String>),
    /// The generation that launched the tool and was killed.
    dead_generation: u64,
}

fn marker(world: &World) -> Option<String> {
    fs::read_to_string(world.workspace.join("process.marker")).ok()
}

fn only_effect(snapshot: &Value) -> Value {
    let effects = snapshot["linuxExecutionEffects"].as_array().unwrap();
    assert_eq!(
        effects.len(),
        1,
        "expected the one effect of the turn: {snapshot}"
    );
    effects[0].clone()
}

/// Every `detect_uncertainty` fact: origin, state, payload body, receipt.
fn uncertainty_facts(world: &World) -> Vec<(String, String, Value, Option<Value>)> {
    let conn = rusqlite::Connection::open_with_flags(
        world.db(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut statement = conn
        .prepare(
            "SELECT origin, state, payload_canonical, runtime_receipt_json FROM commands
             WHERE mission_id=?1 AND kind='detect_uncertainty' ORDER BY seq",
        )
        .unwrap();
    statement
        .query_map([&world.mission], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })
        .unwrap()
        .map(|row| {
            let (origin, state, payload, receipt) = row.unwrap();
            let payload: Value = serde_json::from_str(&payload).unwrap();
            let receipt = receipt.map(|text| serde_json::from_str::<Value>(&text).unwrap());
            (origin, state, payload["body"].clone(), receipt)
        })
        .collect()
}

fn confirm_cancelled_receipts(world: &World) -> Vec<Value> {
    let export = Host::export_document(&world.db(), &world.mission, "s2-2").unwrap();
    export["commands"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|command| command["kind"] == "confirm_cancelled")
        .map(|command| command["receipt"].clone())
        .collect()
}

/// Run one `process-hold` turn in a worker host up to `stage` and SIGKILL it
/// there.
fn crash_at(stage: &str) -> Crash {
    crash_during("process-hold", "exec_start", stage)
}

/// Run one turn of `fixture`, whose first effect is a `method`, in a worker
/// host up to `stage` and SIGKILL it there. The barrier line is the
/// synchronisation: the worker prints it after the commit the stage is named
/// for and then does nothing else.
fn crash_during(fixture: &str, method: &str, stage: &str) -> Crash {
    let (world, host) = World::new(fixture);
    drop(host);
    let mut worker = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "host_dispatch_crash_worker", "--nocapture"])
        .env("SW_HOST_ROOT", world.dir.path())
        .env("SW_HOST_MISSION", &world.mission)
        .env("SW_HOST_STAGE", stage)
        .env("SW_HOST_FIXTURE", fixture)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let stdout = worker.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let barrier = format!("AT-{stage}");
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) if line.contains(&barrier) => break,
            Ok(_) => {}
            Err(error) => {
                let _ = worker.kill();
                let _ = worker.wait();
                panic!("missing Host barrier {stage}: {error}");
            }
        }
    }
    worker.kill().unwrap();
    let killed = worker.wait().unwrap();
    assert_eq!(killed.signal(), Some(9), "{stage}: {killed}");

    let before = Host::inspect(&world.db(), Some(&world.mission)).unwrap()[0].to_json();
    assert_eq!(before["phase"], "implementing", "{stage}: {before}");
    assert!(before["attentionReason"].is_null(), "{stage}: {before}");
    assert!(uncertainty_facts(&world).is_empty(), "{stage}");
    let effect = only_effect(&before);
    assert_eq!(effect["method"], method, "{stage}: {effect}");
    assert_eq!(effect["receiptRetained"], false, "{stage}: {effect}");
    // The row the stage commits. This is what pins the window: a kill that
    // landed anywhere else fails here, before any recovery is judged.
    let (state, released, entered) = match stage {
        "ready" => ("prepared", false, false),
        "released" | "go" => ("prepared", true, false),
        "entered" => ("entered", true, true),
        other => panic!("unmapped stage {other}"),
    };
    assert_eq!(
        (&effect["state"], &effect["released"], &effect["entered"]),
        (&json!(state), &json!(released), &json!(entered)),
        "{stage}: {effect}"
    );
    // GO is written after the `released` barrier, so nothing ran before it.
    if matches!(stage, "ready" | "released") {
        assert_eq!(marker(&world), None, "{stage}: the workload ran without GO");
    }
    let dead_generation = effect["startedGeneration"].as_u64().unwrap();
    let work = stored_command(&world.db(), "approve_plan");
    Crash {
        world,
        before,
        work,
        dead_generation,
    }
}

/// The record a blocked recovery must leave, whatever was done since.
fn assert_unsettled_and_blocked(crash: &Crash, host: &Host, entered: bool, label: &str) -> Value {
    let world = &crash.world;
    let snapshot = host.snapshot(&world.mission).unwrap().to_json();
    assert_eq!(snapshot["phase"], "needs_attention", "{label}: {snapshot}");
    assert_eq!(
        snapshot["attentionReason"], "unsettled_turn",
        "{label}: {snapshot}"
    );
    assert_eq!(snapshot["priorPhase"], "implementing", "{label}");
    assert_eq!(
        snapshot["permittedRecoveryTarget"], "implementing",
        "{label}"
    );
    assert_eq!(snapshot["executionBlocked"], true, "{label}");
    assert_eq!(
        snapshot["contentDigest"], crash.before["contentDigest"],
        "{label}: the turn evidence replaced the content digest"
    );

    // One fact, from the supervisor, with the turn Pi still holds open as
    // its receipt and no content digest.
    let facts = uncertainty_facts(world);
    assert_eq!(facts.len(), 1, "{label}: {facts:?}");
    let (origin, state, body, receipt) = &facts[0];
    assert_eq!(origin, "host_supervisor", "{label}");
    assert_eq!(state, "reconciled", "{label}");
    assert_eq!(
        body,
        &json!({"reason": "unsettled_turn", "contentDigest": null}),
        "{label}"
    );
    let turn = receipt.as_ref().unwrap()["unsettledTurn"].as_str().unwrap();
    assert!(!turn.is_empty(), "{label}");
    let observation = &snapshot["piHost"]["observation"];
    assert_eq!(observation["liveRun"], turn, "{label}: {observation}");

    // The effect is quarantined, not settled, and it is the original row.
    assert_eq!(
        effect_ids(&snapshot),
        effect_ids(&crash.before),
        "{label}: effect identity changed"
    );
    let effect = only_effect(&snapshot);
    assert_eq!(effect["state"], "uncertain", "{label}: {effect}");
    assert_eq!(effect["released"], true, "{label}: {effect}");
    assert_eq!(effect["entered"], entered, "{label}: {effect}");
    assert_eq!(effect["receiptRetained"], false, "{label}: {effect}");
    assert_eq!(effect["superseded"], false, "{label}: {effect}");
    assert_eq!(effect["method"], "exec_start", "{label}: {effect}");
    assert_eq!(
        effect["startedGeneration"], crash.dead_generation,
        "{label}: {effect}"
    );
    assert_eq!(effect["quiescence"], "populated 0", "{label}: {effect}");

    // Nothing was sent. Pi holds the one submission the dead generation
    // made, its schedule was never resumed, and the outbox row is the one
    // the kill left, byte for byte. A resend would resume the schedule.
    let rows = observation["commands"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{label}: {observation}");
    assert_eq!(observation["unsettledSubmissionCount"], 1, "{label}");
    assert_eq!(observation["scheduling"], "paused", "{label}");
    assert_eq!(
        stored_command(&world.db(), "approve_plan"),
        crash.work,
        "{label}: the work command changed"
    );
    snapshot
}

/// A crash with a released start and no receipt, at `stage`. `entered` is
/// whether the entry report was stored.
fn released_start_is_unsettled_turn(stage: &str, entered: bool) {
    let crash = crash_at(stage);
    let world = &crash.world;

    let mut host = world.reopen();
    let outcome = host.recover(&world.mission);
    let error = outcome.expect_err("a released start with no receipt must block recovery");
    assert_eq!(error.category(), "execution_blocked", "{stage}: {error}");
    let recovered = assert_unsettled_and_blocked(&crash, &host, entered, stage);
    // The open proved the generation that released the tool dead.
    let proof = &recovered["piHost"]["lifecycle"]["recovered"];
    assert_eq!(proof["proven"], true, "{stage}: {proof}");
    assert_eq!(proof["generation"], crash.dead_generation, "{stage}");
    // The reconcile killed and proved the leaf, so nothing can write the
    // marker from here on. GO was never written at `released`.
    let settled_marker = marker(world);
    match stage {
        "released" => assert_eq!(settled_marker, None, "{stage}: the workload ran without GO"),
        _ => assert!(
            matches!(settled_marker.as_deref(), None | Some("once\n")),
            "{stage}: the command ran more than once: {settled_marker:?}"
        ),
    }

    // Asking again changes nothing: same reason, same single fact, same
    // revision, still blocked, still nothing sent.
    let again = host.recover(&world.mission).unwrap_err();
    assert_eq!(again.category(), "execution_blocked", "{stage}: {again}");
    let repeated = assert_unsettled_and_blocked(&crash, &host, entered, stage);
    assert_eq!(repeated["revision"], recovered["revision"], "{stage}");

    // The operator cannot return the attempt to work. The confined adapter
    // certifies no mission fact, so its authority gate refuses an operator's
    // explicit recovery before policy reads the effect. On an adapter that
    // passes the gate, policy refuses the same request while a row blocks.
    // `dead_turn_tests` asserts that for the released row with no entry.
    // The refusal records nothing.
    let refused = host
        .admit(AdmitRequest {
            command_id: None,
            mission_id: world.mission.clone(),
            attempt_id: None,
            expected_revision: host.snapshot(&world.mission).unwrap().revision,
            actor: "operator".into(),
            origin: CommandOrigin::Operator,
            body: CommandBody::ExplicitRecovery {
                expected_target: Phase::Implementing,
                ownership_proven: true,
                effects: EffectProof::Reconciled,
            },
        })
        .unwrap_err();
    assert_eq!(refused.category(), "guard_failed", "{stage}: {refused}");
    assert!(
        refused
            .to_string()
            .contains("adapter has no mission-fact or execution-quiescence authority"),
        "{stage}: {refused}"
    );
    let unchanged = assert_unsettled_and_blocked(&crash, &host, entered, stage);
    assert_eq!(unchanged["revision"], recovered["revision"], "{stage}");
    assert!(
        unchanged["commands"]
            .as_array()
            .unwrap()
            .iter()
            .all(|command| command["kind"] != "explicit_recovery"),
        "{stage}: the refused recovery was recorded"
    );
    drop(host);

    // A later owner generation finds the same record. It stays visible and
    // blocking, and that generation sends nothing either.
    let mut host = world.reopen();
    let later = host.recover(&world.mission).unwrap_err();
    assert_eq!(later.category(), "execution_blocked", "{stage}: {later}");
    assert_unsettled_and_blocked(&crash, &host, entered, stage);
    assert_eq!(marker(world), settled_marker, "{stage}: relaunched");

    // The way out is cancel. It settles on a cgroup proof made now, and the
    // effect keeps its unknown outcome: no receipt is invented for it.
    assert!(confirm_cancelled_receipts(world).is_empty(), "{stage}");
    let cancelled = host.interrupt_operator(&world.mission).unwrap();
    assert_eq!(cancelled.phase, Phase::Cancelled, "{stage}");
    let receipts = confirm_cancelled_receipts(world);
    assert_eq!(receipts.len(), 1, "{stage}: {receipts:?}");
    assert_eq!(receipts[0]["proven"], true, "{stage}: {}", receipts[0]);
    assert!(
        receipts[0]["cgroup"].is_object(),
        "{stage}: {}",
        receipts[0]
    );
    let effect = only_effect(&host.snapshot(&world.mission).unwrap().to_json());
    assert_eq!(effect["state"], "uncertain", "{stage}: {effect}");
    assert_eq!(effect["receiptRetained"], false, "{stage}: {effect}");
    assert_eq!(effect["entered"], entered, "{stage}: {effect}");
    assert_eq!(marker(world), settled_marker, "{stage}: relaunched");
    assert_eq!(uncertainty_facts(world).len(), 1, "{stage}");
    world.origin();
}

/// Before the release: the intent is committed, the supervisor is ready and
/// no GO marker exists. The tool cannot have run. The reopen records no
/// reason, the reconcile proves the leaf empty and settles the intent
/// `not_applied`, and the turn Pi already holds is resumed. The start is
/// refused on replay and never launched.
#[test]
fn sigkill_before_release_records_no_reason_and_never_launches() {
    let stage = "ready";
    let crash = crash_at(stage);
    let world = &crash.world;

    let mut host = world.reopen();
    let outcome = host.recover(&world.mission);
    assert!(outcome.is_ok(), "{stage} must recover: {outcome:?}");
    let recovered = host.snapshot(&world.mission).unwrap().to_json();
    let proof = &recovered["piHost"]["lifecycle"]["recovered"];
    assert_eq!(proof["proven"], true, "{stage}: {proof}");
    assert_eq!(proof["generation"], crash.dead_generation, "{stage}");
    until(&mut host, &world.mission, |value| {
        value["piHost"]["observation"]["runtimeIdle"] == true
    });

    // No reason of either kind.
    let snapshot = host.snapshot(&world.mission).unwrap().to_json();
    assert_eq!(snapshot["phase"], "implementing", "{stage}: {snapshot}");
    assert!(snapshot["attentionReason"].is_null(), "{stage}: {snapshot}");
    assert!(
        snapshot["permittedRecoveryTarget"].is_null(),
        "{stage}: {snapshot}"
    );
    assert_eq!(snapshot["executionBlocked"], false, "{stage}");
    assert!(uncertainty_facts(world).is_empty(), "{stage}");

    // The original intent, settled as never applied. No second effect.
    assert_eq!(
        effect_ids(&snapshot),
        effect_ids(&crash.before),
        "{stage}: effect identity changed"
    );
    let effect = only_effect(&snapshot);
    assert_eq!(effect["state"], "not_applied", "{stage}: {effect}");
    assert_eq!(effect["released"], false, "{stage}: {effect}");
    assert_eq!(effect["entered"], false, "{stage}: {effect}");
    assert_eq!(effect["receiptRetained"], false, "{stage}: {effect}");
    assert_eq!(
        effect["startedGeneration"], crash.dead_generation,
        "{stage}: {effect}"
    );
    assert_eq!(
        marker(world),
        None,
        "{stage}: recovery launched the command"
    );

    // One submission, the original one. Pi holds one record for the request
    // and the outbox row is acknowledged with a receipt. When the dead
    // generation had already stored that receipt it is unchanged.
    let observation = &snapshot["piHost"]["observation"];
    let rows = observation["commands"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{stage}: {observation}");
    let (state, request_id, receipt) = stored_command(&world.db(), "approve_plan");
    assert_eq!(state, "acknowledged", "{stage}");
    assert_eq!(request_id, crash.work.1, "{stage}");
    assert!(receipt.is_some(), "{stage}");
    if crash.work.2.is_some() {
        assert_eq!(
            receipt, crash.work.2,
            "{stage}: the stored receipt was replaced"
        );
    }

    // Another dispatch and poll still launch nothing.
    host.dispatch_pending(&world.mission).unwrap();
    host.poll_runtime(&world.mission).unwrap();
    let after = host.snapshot(&world.mission).unwrap().to_json();
    assert_eq!(effect_ids(&after), effect_ids(&crash.before), "{stage}");
    assert_eq!(only_effect(&after)["state"], "not_applied", "{stage}");
    assert_eq!(marker(world), None, "{stage}: a later dispatch launched it");
    world.origin();
}

/// After the release, before GO is written. The GO marker is durable and
/// the workload never ran, which the host cannot know once it is dead. This
/// is the ledger of the failed run on main: `prepared`, released, no entry.
#[test]
fn sigkill_after_release_before_go_is_unsettled_turn() {
    released_start_is_unsettled_turn("released", false);
}

/// After GO is written, before the entry report is stored. The same stored
/// row as the case above, and the same reason.
#[test]
fn sigkill_after_go_before_entry_is_unsettled_turn() {
    released_start_is_unsettled_turn("go", false);
}

/// After the entry report is stored. The other side of the entry report
/// records the same reason as the two cases before it.
#[test]
fn sigkill_after_entry_is_unsettled_turn() {
    released_start_is_unsettled_turn("entered", true);
}

/// #242. An operator cancel is the first thing the next process does, with no
/// recover before it. The effect was not quarantined when the host died, and
/// the one stop proves its leaf empty and confirms. The effect keeps its
/// unknown outcome. A start that never reported entry, and an entered write,
/// used to be quarantined only after the gate had read the row, so the first
/// cancel was left in `cancelling` and a second one confirmed it.
fn first_cancel_settles(fixture: &str, method: &str, stage: &str) {
    let label = format!("{method} at {stage}");
    let crash = crash_during(fixture, method, stage);
    let world = &crash.world;
    let entered = stage == "entered";

    let mut host = world.reopen();
    let cancelled = host.interrupt_operator(&world.mission).unwrap();
    assert_eq!(cancelled.phase, Phase::Cancelled, "{label}");

    let receipts = confirm_cancelled_receipts(world);
    assert_eq!(receipts.len(), 1, "{label}: {receipts:?}");
    assert_eq!(receipts[0]["proven"], true, "{label}: {}", receipts[0]);
    assert!(
        receipts[0]["cgroup"].is_object(),
        "{label}: {}",
        receipts[0]
    );
    let snapshot = host.snapshot(&world.mission).unwrap().to_json();
    assert_eq!(
        effect_ids(&snapshot),
        effect_ids(&crash.before),
        "{label}: effect identity changed"
    );
    let effect = only_effect(&snapshot);
    assert_eq!(effect["state"], "uncertain", "{label}: {effect}");
    assert_eq!(effect["released"], true, "{label}: {effect}");
    assert_eq!(effect["entered"], entered, "{label}: {effect}");
    assert_eq!(effect["receiptRetained"], false, "{label}: {effect}");
    assert_eq!(effect["superseded"], false, "{label}: {effect}");
    assert_eq!(effect["quiescence"], "populated 0", "{label}: {effect}");
    assert_eq!(
        effect["startedGeneration"], crash.dead_generation,
        "{label}: {effect}"
    );
    // The cancel was admitted before anything looked at the dead turn, so
    // there is no uncertainty fact, and the work was not sent again.
    assert!(uncertainty_facts(world).is_empty(), "{label}");
    assert_eq!(
        stored_command(&world.db(), "approve_plan").1,
        crash.work.1,
        "{label}"
    );

    // Whatever the writer did, it did once and before the proof.
    let (process, output) = (marker(world), output_text(world));
    if stage == "released" {
        assert_eq!(process, None, "{label}: the workload ran without GO");
    }
    assert!(
        matches!(process.as_deref(), None | Some("once\n")),
        "{label}: {process:?}"
    );
    if method == "write_file" {
        assert!(
            matches!(output.as_deref(), None | Some("" | "once")),
            "{label}: {output:?}"
        );
    }
    drop(host);
    let host = world.reopen();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelled,
        "{label}"
    );
    assert_eq!(
        (marker(world), output_text(world)),
        (process, output),
        "{label}"
    );
    world.origin();
}

#[test]
fn first_cancel_after_sigkill_settles_over_a_start_released_before_go() {
    first_cancel_settles("process-hold", "exec_start", "released");
}

#[test]
fn first_cancel_after_sigkill_settles_over_a_start_with_no_entry_report() {
    first_cancel_settles("process-hold", "exec_start", "go");
}

#[test]
fn first_cancel_after_sigkill_settles_over_an_entered_start() {
    first_cancel_settles("process-hold", "exec_start", "entered");
}

#[test]
fn first_cancel_after_sigkill_settles_over_an_entered_write() {
    first_cancel_settles("file-write", "write_file", "entered");
}
