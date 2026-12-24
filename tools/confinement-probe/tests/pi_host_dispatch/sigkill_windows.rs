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
use std::path::{Path, PathBuf};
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

/// The one write of the fixture's first command, `echo once >>
/// /workspace/process.marker` (`heldProcess` in
/// `runtime/pi-source/test/bridge-child.ts`). The shell opens the file with
/// `O_WRONLY|O_CREAT|O_APPEND` and writes these bytes afterwards, in one
/// `write`.
const MARKER_WRITE: &[u8] = b"once\n";

/// How long a proved workspace is watched for a write. The fixture's
/// heartbeat loop appends every 50 ms, so a survivor shows several times.
const PROVED_WATCH: Duration = Duration::from_millis(500);

/// The leaf of every effect the mission stored.
fn effect_leaves(world: &World) -> Vec<PathBuf> {
    let conn = rusqlite::Connection::open_with_flags(
        world.db(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let leaves: Vec<PathBuf> = conn
        .prepare(
            "SELECT cgroup_path FROM linux_execution_effects
             WHERE mission_id=?1 AND cgroup_path IS NOT NULL",
        )
        .unwrap()
        .query_map([&world.mission], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|path| PathBuf::from(path.unwrap()))
        .collect();
    assert!(!leaves.is_empty(), "the mission stored no leaf");
    leaves
}

/// What the one launch left in `workspace` once every leaf in `leaves` was
/// proved empty. Returns the marker.
///
/// The kill that empties a leaf is asynchronous to the shell in it, so it can
/// land between the shell's `open` and its `write`. The marker then exists
/// and is empty: one run, cut before its first write. That outcome is
/// admitted together with what makes it one run and nothing after the proof:
///
/// - the marker holds nothing or exactly the one write. A second run appends,
///   so it leaves more than one write whatever the first one left;
/// - with no write in the marker the shell never reached its next command,
///   so the heartbeat loop left no file;
/// - no process is in a proved leaf, and neither file changes while the
///   workspace is watched. A leaf that was removed holds no process. A leaf
///   whose `cgroup.procs` cannot be read for another reason is not known to
///   be empty, and that fails.
///
/// An admitted empty marker is printed with the state it was admitted in, so
/// that every occurrence leaves that state in the log of the run.
///
/// What this does not see:
///
/// - two launches that were both cut before their write leave the same empty
///   marker as one, and a cut launch followed by a complete one leaves the
///   one write. Each needs a second launch, which the callers refuse before
///   they come here: one effect row with the identity it had, and work that
///   was not sent again;
/// - a process that writes neither file and is in no leaf the mission
///   stored;
/// - a process that enters a stored leaf after the first look, leaves it
///   before the second and writes nothing;
/// - a launch that began after the proof and ended before the first look
///   here. It leaves the one write in the marker, perhaps a heartbeat, no
///   process and nothing that changes. That is what a launch before the
///   proof leaves, and it is admitted as one run. The proof the reconcile
///   stores can be that early (see `released_start_is_unsettled_turn`), so
///   of the launches after an early proof the watch sees only one that is
///   still in a leaf or still writing when it looks. The assertion this
///   helper replaced admitted that outcome as well;
/// - a write later than the watch. Both callers read the marker again later.
fn marker_after_proof(workspace: &Path, leaves: &[PathBuf], label: &str) -> Option<String> {
    // Only a file that is not there is absent. One that cannot be read may
    // hold a write.
    let read_file = |name: &str| {
        let path = workspace.join(name);
        match fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => panic!("{label}: {} cannot be read: {error}", path.display()),
        }
    };
    let read = || (read_file("process.marker"), read_file("process.heartbeat"));
    let pids = || -> Vec<String> {
        leaves
            .iter()
            .flat_map(|leaf| {
                let procs = leaf.join("cgroup.procs");
                match fs::read_to_string(&procs) {
                    Ok(text) => text
                        .split_whitespace()
                        .map(str::to_string)
                        .collect::<Vec<_>>(),
                    // The leaf was removed, and a removed leaf holds nothing.
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                    Err(error) => panic!(
                        "{label}: {} cannot be read, so its leaf is not known to be empty: {error}",
                        procs.display()
                    ),
                }
            })
            .collect()
    };
    let describe = |files: &(Option<Vec<u8>>, Option<Vec<u8>>), pids: &[String]| {
        format!(
            "marker {:?}, heartbeat of {:?} bytes, leaf pids {pids:?}",
            files.0.as_deref().map(String::from_utf8_lossy),
            files.1.as_ref().map(Vec::len),
        )
    };
    let (proved, in_leaf) = (read(), pids());
    let found = describe(&proved, &in_leaf);
    assert!(
        in_leaf.is_empty(),
        "{label}: a process is in a proved leaf: {found}"
    );
    match proved.0.as_deref() {
        None | Some([]) => assert!(
            proved.1.is_none(),
            "{label}: the heartbeat loop ran and the write before it is missing: {found}"
        ),
        Some(bytes) => assert!(
            bytes == MARKER_WRITE,
            "{label}: the marker is not one write: {found}"
        ),
    }
    std::thread::sleep(PROVED_WATCH);
    let (watched, in_leaf) = (read(), pids());
    assert!(
        watched == proved && in_leaf.is_empty(),
        "{label}: something ran after the proof: it left {found}, and {PROVED_WATCH:?} later {}",
        describe(&watched, &in_leaf)
    );
    if matches!(proved.0.as_deref(), Some([])) {
        eprintln!(
            "{label}: admitted an empty process marker, a start cut before its first write: \
             {found}, the same {PROVED_WATCH:?} later, leaves {leaves:?}"
        );
    }
    proved
        .0
        .map(|bytes| String::from_utf8(bytes).expect("nothing or the one write"))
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
    // The reconcile's proof. A reconcile that waits for the dead host's
    // supervisor stores an unproven `supervisor_alive` when that supervisor
    // outlives the wait, and this line then fails. That row is not admitted
    // here: a supervisor still there that long after its host was killed is
    // to be looked at, and a defect that kept it alive, or that took a dead
    // one for alive, would leave the same row.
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
    // The proof stored by now is the reconcile's, not a cancel's. Whether
    // the reconcile waits for the dead host's supervisor before it stores
    // that proof is not fixed by this test. Where it does not wait, it
    // kills and proves the leaf as it finds it, and can store `populated 0`
    // while that supervisor is still about to start the workload; #256 and
    // #257 describe that gap for two other callers. Where it waits, it
    // stores `populated 0` only once that supervisor is gone, and an
    // unproven `supervisor_alive` while it is there, which the assertion
    // on the stored proof in `assert_unsettled_and_blocked` does not admit.
    // The watch is made here in both cases. It is what tells an empty
    // marker left by a start that was cut before the proof from one read
    // while a start is under way after it, and only the first is admitted.
    // So a failure of the watch here, "a process is in a proved leaf" or
    // "something ran after the proof", is an early proof in the product
    // and not a defect of this test. GO was never written at `released`.
    let settled_marker = marker_after_proof(
        &world.workspace,
        &effect_leaves(world),
        &format!("{stage}, the reconcile's proof"),
    );
    if stage == "released" {
        assert_eq!(settled_marker, None, "{stage}: the workload ran without GO");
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

    // Whatever the writer did, it did once and before the proof. The output
    // is read first, at the proof: the helper then watches the workspace for
    // a while, and the re-read below covers that time for the output too.
    let output = output_text(world);
    let process = marker_after_proof(&world.workspace, &effect_leaves(world), &label);
    if stage == "released" {
        assert_eq!(process, None, "{label}: the workload ran without GO");
    }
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
