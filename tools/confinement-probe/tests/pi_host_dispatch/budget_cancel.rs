//! SIGINT and SIGKILL on the confined path. Both settle through the existing
//! `stop` proof (`rekill_and_prove`, then reconcile and `ops_blocked`).
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::Value;
use switchyard_core::{CommandBody, Host, Phase};

use super::{
    World, admit, bridge, host_settle_marker, linux, lose_acknowledgement, request_verification,
    stored_command, until, verification_commands,
};

static OPERATOR_STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop(_: libc::c_int) {
    OPERATOR_STOP.store(true, Ordering::SeqCst);
}

fn arm_stop() {
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_stop as *const () as usize;
        action.sa_flags = 0;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(libc::SIGINT, &action, std::ptr::null_mut());
        libc::sigaction(libc::SIGTERM, &action, std::ptr::null_mut());
    }
}

fn worker_host(root: &std::path::Path, fixture: &str) -> Host {
    Host::open_confined_pi(
        &root.join("mission.sqlite"),
        bridge(&root.join("bridge")),
        linux(None),
        fixture,
    )
    .unwrap()
}

fn wait_line(child: &mut std::process::Child, needle: &str) {
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) if line.contains(needle) => return,
            Ok(_) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("missing {needle}: {error}");
            }
        }
    }
}

fn confirm_receipt(db: &std::path::Path, mission: &str) -> Value {
    let export = Host::export_document(db, mission, "s2-2").unwrap();
    export["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|command| command["kind"] == "confirm_cancelled")
        .unwrap()["receipt"]
        .clone()
}

#[test]
fn pre_budget_ledger_cancels_with_a_cgroup_proof() {
    let (world, mut host) = World::new("answer");
    let conn = rusqlite::Connection::open(world.db()).unwrap();
    let policy: String = conn
        .query_row(
            "SELECT policy_json FROM attempts WHERE active = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let mut policy: Value = serde_json::from_str(&policy).unwrap();
    for key in [
        "attemptWallSeconds",
        "bridgeCpuSeconds",
        "bridgeWallSeconds",
        "maxModelRequests",
        "maxRequestBytes",
        "maxResponseBytes",
    ] {
        policy.as_object_mut().unwrap().remove(key);
    }
    conn.execute(
        "UPDATE attempts SET policy_json = ?1 WHERE active = 1",
        [policy.to_string()],
    )
    .unwrap();
    drop(conn);
    let frozen = host.canonical_attempt_freeze(&world.mission).unwrap();
    assert!(
        !frozen.contains("maxModelRequests"),
        "an old ledger freeze has no budget keys: {frozen}"
    );
    rusqlite::Connection::open(world.db())
        .unwrap()
        .execute(
            "UPDATE attempts SET frozen_inputs_json = ?1 WHERE active = 1",
            [frozen],
        )
        .unwrap();
    let settled = host.interrupt_operator(&world.mission).unwrap();
    assert_eq!(settled.phase, Phase::Cancelled);
    let receipt = confirm_receipt(&world.db(), &world.mission);
    assert_eq!(receipt["proven"], true, "{receipt}");
    assert!(receipt["cgroup"].is_object(), "{receipt}");
}

/// A writer the ledger holds as `uncertain`: it entered its sandbox and its
/// owner died without capturing an outcome. `boot` is the boot id the row
/// records for its leaf. The leaf is a real, empty cgroup.
fn quarantined_writer(world: &World, host: &Host, name: &str, boot: &str) -> std::path::PathBuf {
    use std::os::unix::fs::MetadataExt;
    let snap = host.snapshot(&world.mission).unwrap();
    let root = std::path::PathBuf::from(std::env::var("SWITCHYARD_CGROUP_ROOT").unwrap());
    let leaf = root.join(format!("{name}-{}", std::process::id()));
    std::fs::create_dir_all(&leaf).unwrap();
    let meta = std::fs::metadata(&leaf).unwrap();
    let request = serde_json::json!({
        "operation": {"method": "exec_start", "argv": ["/bin/true"]},
        "scope": "linux.exec.start.v1",
        "deadlineMs": 1,
        "toolTaskId": name,
        "effectKey": format!("{name}-start")
    });
    rusqlite::Connection::open(world.db())
        .unwrap()
        .execute(
            "INSERT INTO linux_execution_effects(
                operation_id, mission_id, attempt_id, session_id, payload_hash, request_json,
                started_generation, state, cgroup_path, cgroup_dev, cgroup_ino, boot_id,
                entered_at, created_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,'uncertain',?8,?9,?10,?11,1,?12)",
            rusqlite::params![
                name,
                snap.mission_id,
                snap.attempt_id,
                snap.session_id,
                format!("sha256:{name}"),
                request.to_string(),
                host.generation(),
                leaf.to_str().unwrap(),
                i64::try_from(meta.dev()).unwrap(),
                i64::try_from(meta.ino()).unwrap(),
                boot,
                1_i64,
            ],
        )
        .unwrap();
    leaf
}

fn this_boot() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .unwrap()
        .trim()
        .to_string()
}

/// The stored row of one Linux effect: state, receipt, quiescence proof.
fn writer_row(world: &World, name: &str) -> (String, Option<String>, Value) {
    let (state, receipt, quiescence): (String, Option<String>, Option<String>) =
        rusqlite::Connection::open(world.db())
            .unwrap()
            .query_row(
                "SELECT state, receipt_json, quiescence_json FROM linux_execution_effects
                 WHERE operation_id=?1",
                [name],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
    let quiescence = quiescence
        .map(|text| serde_json::from_str(&text).unwrap())
        .unwrap_or(Value::Null);
    (state, receipt, quiescence)
}

fn commands_of_kind(host: &Host, mission: &str, kind: &str) -> usize {
    host.snapshot(mission).unwrap().to_json()["commands"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|command| command["kind"] == kind)
        .count()
}

/// A quarantined writer whose own leaf does not prove empty blocks
/// `confirm_cancelled`. The mission bridge may still stop; that is not
/// evidence this cgroup is empty.
#[test]
fn unproven_writer_leaf_blocks_confirm_cancelled() {
    let (world, mut host) = World::new("answer");
    let leaf = quarantined_writer(&world, &host, "unproven-writer", "not-this-boot");
    let settled = host.interrupt_operator(&world.mission).unwrap();
    assert_eq!(settled.phase, Phase::Cancelling);
    let (state, receipt, _) = writer_row(&world, "unproven-writer");
    assert_eq!(state, "uncertain");
    assert!(receipt.is_none(), "{receipt:?}");
    assert_eq!(
        commands_of_kind(&host, &world.mission, "confirm_cancelled"),
        0
    );
    // A cgroup directory is removed with `rmdir`; its files cannot be unlinked.
    let _ = std::fs::remove_dir(&leaf);
}

/// The owner of a quarantined writer died without capturing an outcome. Its
/// leaf proves empty now, which says nothing is running and says nothing
/// about what the writer did. A cancellation needs only the first. The
/// mission reaches `cancelled`, and the row stays `uncertain` with no
/// receipt: it used to be completed with a `cancelled` receipt nobody
/// observed.
#[test]
fn cancel_settles_over_a_quarantined_writer_and_keeps_its_outcome_unknown() {
    let (world, mut host) = World::new("answer");
    let leaf = quarantined_writer(&world, &host, "quiet-writer", &this_boot());
    let settled = host.interrupt_operator(&world.mission).unwrap();
    assert_eq!(settled.phase, Phase::Cancelled);
    let (state, receipt, quiescence) = writer_row(&world, "quiet-writer");
    assert_eq!(state, "uncertain");
    assert!(receipt.is_none(), "{receipt:?}");
    assert_eq!(quiescence["proven"], true, "{quiescence}");
    let confirm = confirm_receipt(&world.db(), &world.mission);
    assert_eq!(confirm["proven"], true, "{confirm}");
    // A cgroup directory is removed with `rmdir`; its files cannot be unlinked.
    let _ = std::fs::remove_dir(&leaf);
}

/// The same holds for every quarantined writer row, not only a start that
/// reported entry. A `write_file`, and a start that was released and never
/// reported entry, both used to keep the mission in `cancelling`. A row
/// whose kind this host does not know is not proved and still blocks.
#[test]
fn cancel_settles_over_any_quarantined_writer_row_whose_leaf_is_empty() {
    for (name, settles) in [
        ("quiet-write", true),
        ("released-start", true),
        ("unknown-kind", false),
    ] {
        let (world, mut host) = World::new("answer");
        let leaf = quarantined_writer(&world, &host, name, &this_boot());
        let conn = rusqlite::Connection::open(world.db()).unwrap();
        let stored: String = conn
            .query_row(
                "SELECT request_json FROM linux_execution_effects WHERE operation_id=?1",
                [name],
                |row| row.get(0),
            )
            .unwrap();
        let mut request: Value = serde_json::from_str(&stored).unwrap();
        match name {
            "quiet-write" => {
                request["operation"] =
                    serde_json::json!({"method": "write_file", "path": "a", "content": "b"});
            }
            "unknown-kind" => request["kind"] = "other".into(),
            _ => {}
        }
        conn.execute(
            "UPDATE linux_execution_effects SET request_json=?2 WHERE operation_id=?1",
            rusqlite::params![name, request.to_string()],
        )
        .unwrap();
        if name == "released-start" {
            conn.execute(
                "UPDATE linux_execution_effects SET entered_at=NULL, released_at=1
                 WHERE operation_id=?1",
                [name],
            )
            .unwrap();
        }
        drop(conn);
        let settled = host.interrupt_operator(&world.mission).unwrap();
        let (state, receipt, quiescence) = writer_row(&world, name);
        assert_eq!(state, "uncertain", "{name}");
        assert!(receipt.is_none(), "{name}: {receipt:?}");
        if settles {
            assert_eq!(settled.phase, Phase::Cancelled, "{name}");
            assert_eq!(quiescence["proven"], true, "{name}: {quiescence}");
        } else {
            assert_eq!(settled.phase, Phase::Cancelling, "{name}");
            assert_eq!(
                commands_of_kind(&host, &world.mission, "confirm_cancelled"),
                0,
                "{name}"
            );
        }
        // A cgroup directory is removed with `rmdir`; its files cannot be unlinked.
        let _ = std::fs::remove_dir(&leaf);
    }
}

/// A row of unknown kind is not interpreted before a reconcile has
/// quarantined it either. It is still `running` here, with a real leaf that
/// is empty in this boot. The stop path used to kill and prove that leaf
/// without reading the kind. For a row an earlier owner launched it then
/// excused the row, and the first cancel pass confirmed. For a row of this
/// generation it wrote a `cancelled` receipt. Neither happens now: the row
/// gets no receipt, the reconcile quarantines it, and it blocks this pass
/// and the next.
#[test]
fn a_running_row_of_unknown_kind_blocks_the_first_cancel_pass() {
    for (name, earlier_owner) in [("unknown-earlier", true), ("unknown-current", false)] {
        let (world, host) = World::new("answer");
        // A second owner, so the generation before this one is a real one.
        drop(host);
        let mut host = world.reopen();
        let leaf = quarantined_writer(&world, &host, name, &this_boot());
        let generation = if earlier_owner {
            host.generation() - 1
        } else {
            host.generation()
        };
        let conn = rusqlite::Connection::open(world.db()).unwrap();
        let stored: String = conn
            .query_row(
                "SELECT request_json FROM linux_execution_effects WHERE operation_id=?1",
                [name],
                |row| row.get(0),
            )
            .unwrap();
        let mut request: Value = serde_json::from_str(&stored).unwrap();
        request["kind"] = "other".into();
        conn.execute(
            "UPDATE linux_execution_effects
             SET state='running', request_json=?2, started_generation=?3
             WHERE operation_id=?1",
            rusqlite::params![name, request.to_string(), generation],
        )
        .unwrap();
        drop(conn);
        let first = host.interrupt_operator(&world.mission).unwrap();
        assert_eq!(first.phase, Phase::Cancelling, "{name}: first pass");
        assert_eq!(
            commands_of_kind(&host, &world.mission, "confirm_cancelled"),
            0,
            "{name}: first pass"
        );
        let (state, receipt, _) = writer_row(&world, name);
        assert_eq!(state, "uncertain", "{name}");
        assert!(receipt.is_none(), "{name}: {receipt:?}");
        let second = host.interrupt_operator(&world.mission).unwrap();
        assert_eq!(second.phase, Phase::Cancelling, "{name}: second pass");
        assert_eq!(
            commands_of_kind(&host, &world.mission, "confirm_cancelled"),
            0,
            "{name}: second pass"
        );
        let (state, receipt, _) = writer_row(&world, name);
        assert_eq!(state, "uncertain", "{name}");
        assert!(receipt.is_none(), "{name}: {receipt:?}");
        // A cgroup directory is removed with `rmdir`; its files cannot be unlinked.
        let _ = std::fs::remove_dir(&leaf);
    }
}

/// The quarantined row stays unresolved after the cancel settled over it,
/// so the execution block is still set. `recover` and `dispatch_pending`
/// deliver the cancel inside their blocked branch. They used to return
/// `execution_blocked` right after it had completed.
#[test]
fn a_cancel_that_settles_inside_the_blocked_branch_is_not_reported_as_blocked() {
    for through_recover in [true, false] {
        let (world, mut host) = World::new("answer");
        let leaf = quarantined_writer(&world, &host, "blocking-writer", &this_boot());
        admit(&mut host, &world.mission, CommandBody::Cancel);
        let result = if through_recover {
            host.recover(&world.mission).map(|_| ())
        } else {
            host.dispatch_pending(&world.mission).map(|_| ())
        };
        result.unwrap_or_else(|error| panic!("recover={through_recover}: {error}"));
        let settled = host.snapshot(&world.mission).unwrap();
        assert_eq!(settled.phase, Phase::Cancelled, "recover={through_recover}");
        assert!(settled.execution_blocked, "the row is still unresolved");
        let (state, receipt, _) = writer_row(&world, "blocking-writer");
        assert_eq!(state, "uncertain");
        assert!(receipt.is_none(), "{receipt:?}");
        // A cgroup directory is removed with `rmdir`; its files cannot be unlinked.
        let _ = std::fs::remove_dir(&leaf);
    }
}

/// The same writer does not let a pause settle. A paused mission can be
/// resumed, and resuming over an effect whose outcome is unknown is what
/// the quarantine prevents. The pause is delivered and stays unconfirmed,
/// and the row is not touched. A cancel then settles as above.
#[test]
fn pause_stays_blocked_by_a_quarantined_writer_whose_leaf_is_empty() {
    let (world, mut host) = World::new("answer");
    let leaf = quarantined_writer(&world, &host, "paused-writer", &this_boot());
    admit(&mut host, &world.mission, CommandBody::Pause);
    host.dispatch_stops(&world.mission).unwrap();
    assert_eq!(host.snapshot(&world.mission).unwrap().phase, Phase::Pausing);
    assert_eq!(stored_command(&world.db(), "pause").0, "acknowledged");
    assert_eq!(
        commands_of_kind(&host, &world.mission, "confirm_stopped"),
        0
    );
    let (state, receipt, _) = writer_row(&world, "paused-writer");
    assert_eq!(state, "uncertain");
    assert!(receipt.is_none(), "{receipt:?}");
    // A second pass still does not confirm the pause.
    host.dispatch_stops(&world.mission).unwrap();
    assert_eq!(host.snapshot(&world.mission).unwrap().phase, Phase::Pausing);
    assert_eq!(
        commands_of_kind(&host, &world.mission, "confirm_stopped"),
        0
    );

    let settled = host.interrupt_operator(&world.mission).unwrap();
    assert_eq!(settled.phase, Phase::Cancelled);
    let (state, receipt, quiescence) = writer_row(&world, "paused-writer");
    assert_eq!(state, "uncertain");
    assert!(receipt.is_none(), "{receipt:?}");
    assert_eq!(quiescence["proven"], true, "{quiescence}");
    // A cgroup directory is removed with `rmdir`; its files cannot be unlinked.
    let _ = std::fs::remove_dir(&leaf);
}

/// An unproven stop leaves the session stopped in this process. Cancel must
/// not abort that bridge. It re-proves, and `confirm_cancelled` is recorded
/// only when that fresh proof is `proven`.
#[test]
fn unproven_settle_then_cancel_reproves_in_the_same_process() {
    // `answer` finishes with no blocking linux effect, so the workspace is
    // verified before the unproven stop. `process-hold` leaves an effect in
    // `running` and `dispatch_pending` returns `execution_blocked` before the
    // cancel re-proof.
    let (world, mut host) = World::new("answer");
    host.dispatch_pending(&world.mission).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        host.poll_runtime(&world.mission).unwrap();
        let value = host.snapshot(&world.mission).unwrap().to_json();
        if value["piHost"]["observation"]["runtimeIdle"] == true
            && !value["executionBlocked"].as_bool().unwrap_or(true)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "workspace was not verified: {value}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let unproven = host
        .settle_unproven_bridge_for_test(&world.mission)
        .unwrap();
    assert_eq!(unproven["proven"], false, "{unproven}");
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_pending(&world.mission)
        .expect("cancel must re-prove a stopped session instead of refusing the abort");
    let settled = host.snapshot(&world.mission).unwrap();
    assert_eq!(settled.phase, Phase::Cancelled);
    let receipt = confirm_receipt(&world.db(), &world.mission);
    assert_eq!(receipt["proven"], true, "{receipt}");
    assert!(receipt["cgroup"].is_object(), "{receipt}");
}

/// The fresh re-proof is still unproven. Cancel stays pending and the mission
/// stays cancelling. No `confirm_cancelled`.
#[test]
fn unproven_reproof_leaves_cancel_pending() {
    let (world, mut host) = World::new("answer");
    host.dispatch_pending(&world.mission).unwrap();
    let unproven = host
        .settle_unproven_bridge_for_test(&world.mission)
        .unwrap();
    assert_eq!(unproven["proven"], false, "{unproven}");
    host.miss_bridge_leaf_for_test(&world.mission).unwrap();
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_pending(&world.mission)
        .expect("an unproven stop stays pending; recover re-proves");
    let settled = host.snapshot(&world.mission).unwrap();
    assert_eq!(settled.phase, Phase::Cancelling);
    let value = settled.to_json();
    let cancel = value["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|command| command["kind"] == "cancel")
        .unwrap();
    assert_eq!(cancel["state"], "pending", "{cancel}");
    assert!(
        value["commands"]
            .as_array()
            .unwrap()
            .iter()
            .all(|command| command["kind"] != "confirm_cancelled"),
        "{value}"
    );
    drop(host);
    let mut host = world.reopen();
    let recovered = host.recover(&world.mission).unwrap();
    assert_eq!(recovered.phase, Phase::Cancelled);
    let receipt = confirm_receipt(&world.db(), &world.mission);
    assert_eq!(receipt["proven"], true, "{receipt}");
}

#[test]
fn sigint_worker() {
    let Ok(root) = std::env::var("SW_BUDGET_ROOT") else {
        return;
    };
    let root = std::path::PathBuf::from(root);
    let mission = std::env::var("SW_BUDGET_MISSION").unwrap();
    let mut host = worker_host(&root, "process-hold");
    host.dispatch_pending(&mission).unwrap();
    println!("AT-waiting");
    let _ = std::io::stdout().flush();
    arm_stop();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !OPERATOR_STOP.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "SIGINT did not arrive");
        std::thread::sleep(Duration::from_millis(20));
    }
    let settled = host.interrupt_operator(&mission).unwrap();
    assert_eq!(settled.phase, Phase::Cancelled);
}

#[test]
fn sigint_during_implementation_reaches_cancelled_with_cgroup_proof() {
    let (world, host) = World::new("process-hold");
    drop(host);
    let mut worker = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "budget_cancel::sigint_worker", "--nocapture"])
        .env("SW_BUDGET_ROOT", world.dir.path())
        .env("SW_BUDGET_MISSION", &world.mission)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    wait_line(&mut worker, "AT-waiting");
    nix_signal(worker.id(), "INT");
    let status = worker.wait().unwrap();
    assert!(status.success(), "{status}");
    let inspected = Host::inspect(&world.db(), Some(&world.mission)).unwrap();
    assert_eq!(inspected[0].phase, Phase::Cancelled);
    let receipt = confirm_receipt(&world.db(), &world.mission);
    assert_eq!(receipt["proven"], true, "{receipt}");
    assert!(receipt["cgroup"].is_object(), "{receipt}");
    assert!(
        receipt["events"]
            .as_str()
            .is_some_and(|events| events.contains("populated 0")),
        "{receipt}"
    );
}

#[test]
fn sigkill_worker() {
    let Ok(root) = std::env::var("SW_BUDGET_ROOT") else {
        return;
    };
    let root = std::path::PathBuf::from(root);
    let mission = std::env::var("SW_BUDGET_MISSION").unwrap();
    let mut host = worker_host(&root, "process-hold");
    host.dispatch_pending(&mission).unwrap();
    println!("AT-bridge");
    let _ = std::io::stdout().flush();
    loop {
        std::thread::sleep(Duration::from_secs(30));
    }
}

#[test]
fn sigkill_next_open_proves_the_cgroup_then_cancel_settles() {
    let (world, host) = World::new("process-hold");
    drop(host);
    let mut worker = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "budget_cancel::sigkill_worker", "--nocapture"])
        .env("SW_BUDGET_ROOT", world.dir.path())
        .env("SW_BUDGET_MISSION", &world.mission)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    wait_line(&mut worker, "AT-bridge");
    nix_signal(worker.id(), "KILL");
    let status = worker.wait().unwrap();
    assert!(!status.success());
    let mut host = world.reopen();
    // Open proves the previous cgroup empty before launch. Poll is that open.
    let _ = host.poll_runtime(&world.mission);
    let opened = host.snapshot(&world.mission).unwrap().to_json();
    assert_eq!(
        opened["piHost"]["lifecycle"]["recovered"]["proven"], true,
        "next open must prove the old cgroup before anything else: {opened}"
    );
    assert_ne!(opened["phase"], "cancelled");
    let settled = host.interrupt_operator(&world.mission).unwrap();
    assert_eq!(settled.phase, Phase::Cancelled);
    let receipt = confirm_receipt(&world.db(), &world.mission);
    assert_eq!(receipt["proven"], true, "{receipt}");
    assert!(receipt["cgroup"].is_object(), "{receipt}");
}

/// The core Ctrl-C flag, set in this process. It is process-wide, so these
/// tests need `--test-threads=1`, which the suite already runs with. Cleared
/// on drop, so a failed assertion does not leave it set for the next test.
struct CtrlC;

impl CtrlC {
    fn press() -> Self {
        switchyard_core::request_operator_stop();
        Self
    }
}

impl Drop for CtrlC {
    fn drop(&mut self) {
        switchyard_core::clear_operator_stop();
    }
}

fn idle_bridge(host: &mut Host, mission: &str) {
    host.dispatch_pending(mission).unwrap();
    until(host, mission, |value| {
        value["piHost"]["observation"]["runtimeIdle"] == true
    });
}

fn stored_receipt(db: &std::path::Path, kind: &str) -> (String, Value) {
    let (state, _, receipt) = stored_command(db, kind);
    (
        state,
        receipt
            .map(|receipt| serde_json::from_str(&receipt).unwrap())
            .unwrap_or(Value::Null),
    )
}

/// Ctrl-C admits the cancel and sends no abort. That cancel was written by
/// this process and never sent, so the proven stop acknowledges it with the
/// host marker.
#[test]
fn ctrl_c_marks_the_cancel_it_admitted_and_never_sent() {
    let (world, mut host) = World::new("answer");
    idle_bridge(&mut host, &world.mission);
    let ctrl_c = CtrlC::press();
    let settled = host.interrupt_operator(&world.mission).unwrap();
    drop(ctrl_c);
    assert_eq!(settled.phase, Phase::Cancelled);
    let request_id = stored_command(&world.db(), "cancel").1;
    assert_eq!(
        stored_receipt(&world.db(), "cancel"),
        ("acknowledged".to_string(), host_settle_marker(&request_id))
    );
    let receipt = confirm_receipt(&world.db(), &world.mission);
    assert_eq!(receipt["proven"], true, "{receipt}");
}

/// Pi accepted a Pause and the host acknowledgement was lost. Ctrl-C in a
/// later owner generation finds that Pause pending. It did not write that
/// row, so it asks Pi and stores Pi's receipt. Only its own cancel gets the
/// host marker.
#[test]
fn ctrl_c_stores_pis_receipt_for_a_stop_pi_already_holds() {
    let (world, mut host) = World::new("answer");
    idle_bridge(&mut host, &world.mission);
    admit(&mut host, &world.mission, CommandBody::Pause);
    host.dispatch_stops(&world.mission).unwrap();
    assert_eq!(host.snapshot(&world.mission).unwrap().phase, Phase::Paused);
    let delivered = lose_acknowledgement(&world.db(), "pause");
    drop(host);

    let mut host = world.reopen();
    // Ctrl-C reaches a bridge that is already open. Poll is that open.
    host.poll_runtime(&world.mission).unwrap();
    let ctrl_c = CtrlC::press();
    let settled = host.interrupt_operator(&world.mission).unwrap();
    drop(ctrl_c);
    assert_eq!(settled.phase, Phase::Cancelled);
    let pause = stored_command(&world.db(), "pause");
    assert_eq!(
        (pause.0.as_str(), pause.2.as_deref()),
        ("acknowledged", Some(delivered.as_str()))
    );
    let request_id = stored_command(&world.db(), "cancel").1;
    assert_eq!(
        stored_receipt(&world.db(), "cancel"),
        ("acknowledged".to_string(), host_settle_marker(&request_id))
    );
}

/// A Pause this process admitted and never sent is still pending when
/// Ctrl-C arrives. Pi cannot hold it: the row did not exist before this
/// process wrote it, and nothing was sent for it. It gets the host marker
/// with the cancel, and the mission settles in the one call.
#[test]
fn ctrl_c_marks_every_stop_this_process_admitted_and_never_sent() {
    let (world, mut host) = World::new("answer");
    idle_bridge(&mut host, &world.mission);
    admit(&mut host, &world.mission, CommandBody::Pause);
    let ctrl_c = CtrlC::press();
    let settled = host.interrupt_operator(&world.mission).unwrap();
    drop(ctrl_c);
    assert_eq!(settled.phase, Phase::Cancelled);
    for kind in ["pause", "cancel"] {
        let request_id = stored_command(&world.db(), kind).1;
        assert_eq!(
            stored_receipt(&world.db(), kind),
            ("acknowledged".to_string(), host_settle_marker(&request_id)),
            "{kind}"
        );
    }
    let receipt = confirm_receipt(&world.db(), &world.mission);
    assert_eq!(receipt["proven"], true, "{receipt}");
}

/// Stop every process in the leaf of the mission's live bridge. A request
/// sent to it now gets no answer until the bridge call times out. The leaf
/// can still be killed and proved empty.
fn freeze_bridge(host: &Host, mission: &str) {
    freeze_leaf(bridge_leaf(host, mission));
}

fn bridge_leaf(host: &Host, mission: &str) -> std::path::PathBuf {
    let value = host.snapshot(mission).unwrap().to_json();
    std::path::PathBuf::from(
        value["piHost"]["lifecycle"]["cgroup"]["path"]
            .as_str()
            .unwrap_or_else(|| panic!("no bridge leaf: {value}")),
    )
}

fn freeze_leaf(leaf: std::path::PathBuf) {
    std::fs::write(leaf.join("cgroup.freeze"), "1").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let events = std::fs::read_to_string(leaf.join("cgroup.events")).unwrap();
        if events.lines().any(|line| line.trim() == "frozen 1") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the leaf did not freeze: {events}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // A test that stops before the leaf is killed must not leave it frozen.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(60));
        let _ = std::fs::write(leaf.join("cgroup.freeze"), "0");
    });
}

/// Ctrl-C lands as the settle of `request_verification` sends its abort.
/// The abort returns at once and its result is not read. The bridge is
/// still stopped and proved. The operator asked to stop, so verification is
/// not admitted. It used to be, and the cancel came after it.
#[test]
fn ctrl_c_between_the_settle_abort_and_the_host_fact_does_not_admit_verification() {
    let (world, mut host) = World::new("answer");
    idle_bridge(&mut host, &world.mission);
    host.before_next_abort_for_test(Box::new(switchyard_core::request_operator_stop))
        .unwrap();
    let ctrl_c = CtrlC;
    let error = request_verification(&mut host, &world.mission, false).unwrap_err();
    assert!(error.to_string().contains("operator stop"), "{error}");
    assert!(verification_commands(&world.db(), &world.mission).is_empty());
    let stopped = host.snapshot(&world.mission).unwrap();
    assert_eq!(stopped.phase, Phase::Implementing);
    let value = stopped.to_json();
    assert_eq!(
        value["piHost"]["lifecycle"]["termination"]["proven"], true,
        "the interrupted settle did not prove the stop: {value}"
    );
    let settled = host.interrupt_operator(&world.mission).unwrap();
    drop(ctrl_c);
    assert_eq!(settled.phase, Phase::Cancelled);
    assert!(verification_commands(&world.db(), &world.mission).is_empty());
    let receipt = confirm_receipt(&world.db(), &world.mission);
    assert_eq!(receipt["proven"], true, "{receipt}");
}

/// Ctrl-C lands after the settle made its last check and before the
/// verification fact is written. The abort was delivered and the bridge is
/// stopped and proved. The settle used to read the stop before it reloaded
/// the mission and entered the admission, so a stop in that stretch left
/// `request_verification` durable, and the cancel came after it. The stop is
/// read at the admission boundary of that fact now, directly before the
/// transaction.
#[test]
fn ctrl_c_after_the_last_settle_check_does_not_admit_verification() {
    let (world, mut host) = World::new("answer");
    idle_bridge(&mut host, &world.mission);
    host.press_ctrl_c_at_for_test(switchyard_core::CtrlCPoint::BeforeSettleFact)
        .unwrap();
    let ctrl_c = CtrlC;
    let error = request_verification(&mut host, &world.mission, false).unwrap_err();
    assert!(error.to_string().contains("operator stop"), "{error}");
    assert!(verification_commands(&world.db(), &world.mission).is_empty());
    let stopped = host.snapshot(&world.mission).unwrap();
    assert_eq!(stopped.phase, Phase::Implementing);
    let value = stopped.to_json();
    assert_eq!(
        value["piHost"]["lifecycle"]["termination"]["proven"], true,
        "the settle did not prove the stop: {value}"
    );
    let settled = host.interrupt_operator(&world.mission).unwrap();
    drop(ctrl_c);
    assert_eq!(settled.phase, Phase::Cancelled);
    assert!(verification_commands(&world.db(), &world.mission).is_empty());
    let receipt = confirm_receipt(&world.db(), &world.mission);
    assert_eq!(receipt["proven"], true, "{receipt}");
}

/// Ctrl-C while the history inspect of a dispatch is outstanding. The
/// inspect returns at once because of the stop, not because the bridge
/// misbehaved or its history disagrees with the host. That used to be
/// recorded as `detect_uncertainty` / `execution_uncertain`, and the false
/// record stayed in the history of a mission that was then cancelled.
#[test]
fn ctrl_c_during_the_history_inspect_records_no_uncertainty() {
    let (world, mut host) = World::new("answer");
    idle_bridge(&mut host, &world.mission);
    let before = host.snapshot(&world.mission).unwrap();
    let ctrl_c = CtrlC::press();
    let error = host.dispatch_pending(&world.mission).unwrap_err();
    assert!(error.to_string().contains("operator stop"), "{error}");
    let after = host.snapshot(&world.mission).unwrap();
    assert_eq!(after.phase, before.phase, "{}", after.to_json());
    assert_eq!(after.revision, before.revision, "{}", after.to_json());
    assert_eq!(
        commands_of_kind(&host, &world.mission, "detect_uncertainty"),
        0
    );
    let settled = host.interrupt_operator(&world.mission).unwrap();
    drop(ctrl_c);
    assert_eq!(settled.phase, Phase::Cancelled);
    assert_eq!(
        commands_of_kind(&host, &world.mission, "detect_uncertainty"),
        0
    );
}

/// Ctrl-C right after a bridge opened, while the inspect that asks it about
/// the previous generation's turn is outstanding. The bridge was not asked,
/// so nothing is known about that turn. This used to be recorded as
/// `unsettled_turn` with `unreadable`. Nothing is recorded now, the open
/// returns the stop, and the cancel settles on that bridge.
#[test]
fn ctrl_c_during_the_inspect_after_an_open_records_no_unsettled_turn() {
    let (world, mut host) = World::new("answer");
    idle_bridge(&mut host, &world.mission);
    drop(host);
    let mut host = world.reopen();
    let before = host.snapshot(&world.mission).unwrap();
    host.press_ctrl_c_at_for_test(switchyard_core::CtrlCPoint::AfterOpen)
        .unwrap();
    let ctrl_c = CtrlC;
    // Poll is the open.
    let error = host.poll_runtime(&world.mission).unwrap_err();
    assert!(error.to_string().contains("operator stop"), "{error}");
    let after = host.snapshot(&world.mission).unwrap();
    assert_eq!(
        after.to_json()["piHost"]["lifecycle"]["recovered"]["proven"],
        true,
        "the open did not prove the previous generation dead: {}",
        after.to_json()
    );
    assert_eq!(after.phase, before.phase, "{}", after.to_json());
    assert_eq!(after.revision, before.revision, "{}", after.to_json());
    assert_eq!(
        commands_of_kind(&host, &world.mission, "detect_uncertainty"),
        0
    );
    let settled = host.interrupt_operator(&world.mission).unwrap();
    drop(ctrl_c);
    assert_eq!(settled.phase, Phase::Cancelled);
    assert_eq!(
        commands_of_kind(&host, &world.mission, "detect_uncertainty"),
        0
    );
}

/// A real disagreement and Ctrl-C together. The receipt the host stored for
/// an acknowledged command no longer matches Pi's, and Ctrl-C arrives after
/// the history check found that and before its result is classified. The
/// stop path that follows does not run the check again, so the record made
/// here is the only one there will be. The guard used to read the stop flag
/// and not the error, and the disagreement was recorded nowhere.
#[test]
fn a_history_disagreement_found_while_ctrl_c_is_pending_is_recorded() {
    let (world, mut host) = World::new("answer");
    idle_bridge(&mut host, &world.mission);
    let (state, _, receipt) = stored_command(&world.db(), "approve_plan");
    assert_eq!(state, "acknowledged");
    let mut receipt: Value = serde_json::from_str(&receipt.unwrap()).unwrap();
    receipt["tampered"] = Value::Bool(true);
    let changed = rusqlite::Connection::open(world.db())
        .unwrap()
        .execute(
            "UPDATE commands SET runtime_receipt_json=?1 WHERE kind='approve_plan'",
            [receipt.to_string()],
        )
        .unwrap();
    assert_eq!(changed, 1);
    host.press_ctrl_c_at_for_test(switchyard_core::CtrlCPoint::AfterHistoryCheck)
        .unwrap();
    let ctrl_c = CtrlC;
    let error = host.dispatch_pending(&world.mission).unwrap_err();
    let pressed = switchyard_core::operator_stop_requested();
    drop(ctrl_c);
    assert!(pressed, "Ctrl-C did not arrive after the history check");
    assert!(
        error.to_string().contains("receipt disagreement"),
        "{error}"
    );
    let after = host.snapshot(&world.mission).unwrap();
    assert_eq!(after.phase, Phase::NeedsAttention, "{}", after.to_json());
    assert_eq!(
        after.to_json()["attentionReason"],
        "execution_uncertain",
        "{}",
        after.to_json()
    );
    assert_eq!(
        commands_of_kind(&host, &world.mission, "detect_uncertainty"),
        1
    );
}

/// The inspect after an open fails for a reason of its own while Ctrl-C is
/// pending: it names a request id longer than a host frame, so the bridge
/// refuses to send it and was not asked about the previous generation's
/// turn. That error is not the stop, so the turn is recorded as
/// `unsettled_turn` with `unreadable`. The guard used to read the stop flag
/// and not the error, and recorded nothing.
///
/// The setup is that of
/// `ctrl_c_during_the_inspect_after_an_open_records_no_unsettled_turn`, and
/// one hook more: this world has no stored request id of that length, so the
/// host adds one to that inspect.
#[test]
fn an_inspect_after_an_open_that_fails_while_ctrl_c_is_pending_is_unreadable() {
    let (world, mut host) = World::new("answer");
    idle_bridge(&mut host, &world.mission);
    drop(host);
    let mut host = world.reopen();
    host.press_ctrl_c_at_for_test(switchyard_core::CtrlCPoint::AfterOpen)
        .unwrap();
    host.oversize_turn_inspect_for_test().unwrap();
    let ctrl_c = CtrlC;
    // Poll is the open. What the poll returns after it is not the subject.
    let polled = host
        .poll_runtime(&world.mission)
        .map(|_| ())
        .map_err(|error| error.to_string());
    let pressed = switchyard_core::operator_stop_requested();
    drop(ctrl_c);
    assert!(pressed, "Ctrl-C did not arrive after the open: {polled:?}");
    let after = host.snapshot(&world.mission).unwrap();
    let lifecycle = after.to_json()["piHost"]["lifecycle"].clone();
    assert_eq!(
        lifecycle["recovered"]["proven"], true,
        "the open did not prove the previous generation dead ({polled:?}): {lifecycle}"
    );
    assert_eq!(
        after.phase,
        Phase::NeedsAttention,
        "the poll returned {polled:?}: {lifecycle}"
    );
    assert_eq!(after.to_json()["attentionReason"], "unsettled_turn");
    assert_eq!(
        commands_of_kind(&host, &world.mission, "detect_uncertainty"),
        1
    );
    // The fact says the bridge could not be asked. It names no turn.
    assert_eq!(
        stored_receipt(&world.db(), "detect_uncertainty").1,
        serde_json::json!({"unsettledTurn": "unreadable"})
    );
}

/// The cgroup proof of a cancel is the receipt of `confirm_cancelled`, and
/// the two are one write. The receipt used to be stored by a second
/// transaction, so a failure between them left the mission `cancelled` with
/// no proof stored. Now the confirmation does not commit, and the next
/// dispatch proves the stopped bridge again and commits both.
#[test]
fn a_cancel_does_not_become_terminal_without_its_proof_receipt() {
    let (world, mut host) = World::new("answer");
    idle_bridge(&mut host, &world.mission);
    let conn = rusqlite::Connection::open(world.db()).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER receipt_insert_fails BEFORE INSERT ON commands
           WHEN NEW.kind = 'confirm_cancelled' AND NEW.runtime_receipt_json IS NOT NULL
           BEGIN SELECT RAISE(ABORT, 'receipt write failed'); END;
         CREATE TRIGGER receipt_update_fails BEFORE UPDATE OF runtime_receipt_json ON commands
           WHEN NEW.kind = 'confirm_cancelled'
           BEGIN SELECT RAISE(ABORT, 'receipt write failed'); END;",
    )
    .unwrap();
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_stops(&world.mission).unwrap_err();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelling,
        "the cancel became terminal without its proof receipt"
    );
    assert_eq!(
        commands_of_kind(&host, &world.mission, "confirm_cancelled"),
        0
    );
    conn.execute_batch("DROP TRIGGER receipt_insert_fails; DROP TRIGGER receipt_update_fails;")
        .unwrap();
    host.dispatch_stops(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelled
    );
    let receipt = confirm_receipt(&world.db(), &world.mission);
    assert_eq!(receipt["proven"], true, "{receipt}");
}

/// Ctrl-C lands as the abort for a pending cancel is sent, and the read of
/// its answer is abandoned. The stop path then asks Pi about that cancel.
/// The bridge is frozen across both sends, so Pi reads the abort and the
/// inspect together, and the inspect can answer "no record" from a snapshot
/// taken before the abort commits. That answer used to make the cancel one
/// Pi cannot hold, and the proven stop then wrote `delivered: false` for an
/// abort Pi held.
///
/// Whatever Pi answers, an abort this process started to send never gets
/// the host marker. It is acknowledged with Pi's receipt or it stays pending
/// for the next owner generation, which asks Pi.
#[test]
fn an_abort_whose_send_began_gets_no_host_marker_from_an_overlapping_inspect() {
    let (world, mut host) = World::new("answer");
    idle_bridge(&mut host, &world.mission);
    admit(&mut host, &world.mission, CommandBody::Cancel);
    let leaf = bridge_leaf(&host, &world.mission);
    let frozen = leaf.clone();
    host.before_next_abort_for_test(Box::new(move || {
        freeze_leaf(frozen);
        switchyard_core::request_operator_stop();
    }))
    .unwrap();
    let ctrl_c = CtrlC;
    let error = host.dispatch_stops(&world.mission).unwrap_err();
    assert!(error.to_string().contains("operator stop"), "{error}");
    assert_eq!(
        stored_receipt(&world.db(), "cancel"),
        ("pending".to_string(), Value::Null)
    );
    // The 300 ms is not a cue this test depends on. It only decides which of
    // Pi's two answers this run sees, "no record" or the receipt, and both
    // are accepted below. The rule itself, that a stop whose send began in
    // this process is never put back as "never sent", is covered without any
    // timing by the unit test
    // `confined_pi_stop_admitted_on_ctrl_c_is_never_sent_until_a_send_begins`.
    let thaw = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(leaf.join("cgroup.freeze"), "0").unwrap();
    });
    let settled = host.interrupt_operator(&world.mission).unwrap();
    thaw.join().unwrap();
    drop(ctrl_c);
    let value = settled.to_json();
    assert_eq!(
        value["piHost"]["lifecycle"]["termination"]["proven"], true,
        "{value}"
    );
    let request_id = stored_command(&world.db(), "cancel").1;
    let (state, receipt) = stored_receipt(&world.db(), "cancel");
    assert_ne!(
        receipt,
        host_settle_marker(&request_id),
        "an abort that was sent was marked as never delivered"
    );
    if state == "pending" {
        assert_eq!(settled.phase, Phase::Cancelling);
        assert_eq!(
            commands_of_kind(&host, &world.mission, "confirm_cancelled"),
            0
        );
    }
    drop(host);

    let mut host = world.reopen();
    host.dispatch_stops(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelled
    );
    let (state, receipt) = stored_receipt(&world.db(), "cancel");
    assert_eq!(state, "acknowledged");
    assert_eq!(receipt["adapter"], "pi-confined-v1", "{receipt}");
    assert_ne!(receipt, host_settle_marker(&request_id));
}

/// Ctrl-C arrives while a poll is waiting for the bridge to answer an
/// inspect. The read is abandoned at once and the poll fails. That failure
/// is not a mission state, and the cancel that follows stops the bridge
/// under proof without asking it anything.
#[test]
fn ctrl_c_during_an_outstanding_inspect_fails_the_poll_and_cancel_still_proves() {
    let (world, mut host) = World::new("answer");
    idle_bridge(&mut host, &world.mission);
    freeze_bridge(&host, &world.mission);
    let presser = std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(500));
        switchyard_core::request_operator_stop();
    });
    let started = Instant::now();
    let polled = host.poll_runtime(&world.mission);
    let waited = started.elapsed();
    presser.join().unwrap();
    let ctrl_c = CtrlC;
    let error = polled.expect_err("a frozen bridge answered the inspect");
    assert!(error.to_string().contains("operator stop"), "{error}");
    assert!(
        waited >= Duration::from_millis(400) && waited < Duration::from_secs(6),
        "the inspect was not outstanding when the stop arrived: {waited:?}"
    );
    let before = host.snapshot(&world.mission).unwrap();
    assert_eq!(before.phase, Phase::Implementing);
    assert!(before.to_json()["attentionReason"].is_null());
    let settled = host.interrupt_operator(&world.mission).unwrap();
    drop(ctrl_c);
    assert_eq!(settled.phase, Phase::Cancelled);
    let request_id = stored_command(&world.db(), "cancel").1;
    assert_eq!(
        stored_receipt(&world.db(), "cancel"),
        ("acknowledged".to_string(), host_settle_marker(&request_id))
    );
    let receipt = confirm_receipt(&world.db(), &world.mission);
    assert_eq!(receipt["proven"], true, "{receipt}");
}

/// Pi holds a Pause whose host acknowledgement was lost. Ctrl-C in a later
/// owner generation cannot read it: the bridge does not answer. The Pause
/// stays pending and holds `confirm_cancelled` back. The bridge is stopped
/// under proof all the same.
///
/// A second dispatch in that process finds the stopped bridge. It used to
/// acknowledge the Pause with the host marker, which says Pi never received
/// it. Now the Pause stays pending there too. The next owner generation
/// asks Pi, stores Pi's receipt, and the mission settles.
#[test]
fn a_pause_pi_holds_gets_no_host_marker_from_a_bridge_that_cannot_be_asked() {
    let (world, mut host) = World::new("answer");
    idle_bridge(&mut host, &world.mission);
    admit(&mut host, &world.mission, CommandBody::Pause);
    host.dispatch_stops(&world.mission).unwrap();
    assert_eq!(host.snapshot(&world.mission).unwrap().phase, Phase::Paused);
    let delivered = lose_acknowledgement(&world.db(), "pause");
    drop(host);

    let mut host = world.reopen();
    // Ctrl-C reaches a bridge that is already open. Poll is that open.
    host.poll_runtime(&world.mission).unwrap();
    freeze_bridge(&host, &world.mission);
    let ctrl_c = CtrlC::press();
    let settled = host.interrupt_operator(&world.mission).unwrap();
    drop(ctrl_c);
    assert_eq!(settled.phase, Phase::Cancelling);
    let value = settled.to_json();
    assert_eq!(
        value["piHost"]["lifecycle"]["termination"]["proven"], true,
        "{value}"
    );
    assert_eq!(
        commands_of_kind(&host, &world.mission, "confirm_cancelled"),
        0
    );
    assert_eq!(
        stored_receipt(&world.db(), "pause"),
        ("pending".to_string(), Value::Null)
    );
    let request_id = stored_command(&world.db(), "cancel").1;
    let marked = ("acknowledged".to_string(), host_settle_marker(&request_id));
    assert_eq!(stored_receipt(&world.db(), "cancel"), marked);

    // The stopped bridge cannot be asked either.
    host.dispatch_stops(&world.mission).unwrap();
    assert_eq!(
        stored_receipt(&world.db(), "pause"),
        ("pending".to_string(), Value::Null),
        "a stop Pi holds was marked as never delivered"
    );
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelling
    );
    drop(host);

    let mut host = world.reopen();
    host.dispatch_stops(&world.mission).unwrap();
    let pause = stored_command(&world.db(), "pause");
    assert_eq!(
        (pause.0.as_str(), pause.2.as_deref()),
        ("acknowledged", Some(delivered.as_str()))
    );
    assert_eq!(stored_receipt(&world.db(), "cancel"), marked);
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelled
    );
    let receipt = confirm_receipt(&world.db(), &world.mission);
    assert_eq!(receipt["proven"], true, "{receipt}");
}

/// Ctrl-C is already pressed when the first dispatch runs, and this process
/// has no bridge yet. Nothing is launched: every call on a bridge opened
/// now would return at once, and the open would use up the generation. No
/// uncertainty is recorded. The cancel that follows opens the bridge inert,
/// delivers the abort and stops it under proof.
#[test]
fn ctrl_c_before_the_bridge_opens_launches_nothing_and_cancel_still_settles() {
    let (world, mut host) = World::new("answer");
    let ctrl_c = CtrlC::press();
    let error = host.dispatch_pending(&world.mission).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("the confined bridge was not opened"),
        "{error}"
    );
    let before = host.snapshot(&world.mission).unwrap().to_json();
    assert_eq!(before["phase"], "implementing", "{before}");
    assert!(before["attentionReason"].is_null(), "{before}");
    assert!(before["piHost"]["lifecycle"].is_null(), "{before}");
    let settled = host.interrupt_operator(&world.mission).unwrap();
    drop(ctrl_c);
    assert_eq!(settled.phase, Phase::Cancelled);
    // The abort reached a live bridge, so the cancel holds Pi's receipt.
    let (state, receipt) = stored_receipt(&world.db(), "cancel");
    assert_eq!(state, "acknowledged");
    assert_eq!(receipt["adapter"], "pi-confined-v1", "{receipt}");
    let confirm = confirm_receipt(&world.db(), &world.mission);
    assert_eq!(confirm["proven"], true, "{confirm}");
}

/// Ctrl-C arrives while the bridge is opening: it is launched, and its
/// handshake is abandoned. This generation cannot be launched again. The
/// bridge is stopped under proof and kept, no uncertainty is recorded, and
/// the cancel that follows proves on it again and confirms. The mission
/// used to stay in `cancelling`: the open was recorded as an uncertain
/// execution, and the cancel then tried to open the same generation twice.
#[test]
fn ctrl_c_while_the_bridge_is_opening_keeps_the_stopped_bridge_for_the_cancel() {
    let (world, mut host) = World::new("answer");
    host.press_ctrl_c_during_next_open_for_test().unwrap();
    let opened = host.dispatch_pending(&world.mission);
    let ctrl_c = CtrlC;
    opened.expect_err("the open ran to the end with Ctrl-C pressed");
    let before = host.snapshot(&world.mission).unwrap().to_json();
    assert_eq!(before["phase"], "implementing", "{before}");
    assert!(before["attentionReason"].is_null(), "{before}");
    let lifecycle = &before["piHost"]["lifecycle"];
    assert_eq!(lifecycle["phase"], "stopped", "{before}");
    assert_eq!(lifecycle["termination"]["proven"], true, "{before}");
    let settled = host.interrupt_operator(&world.mission).unwrap();
    drop(ctrl_c);
    assert_eq!(settled.phase, Phase::Cancelled);
    // No second bridge was opened, so Pi never received the cancel.
    let request_id = stored_command(&world.db(), "cancel").1;
    assert_eq!(
        stored_receipt(&world.db(), "cancel"),
        ("acknowledged".to_string(), host_settle_marker(&request_id))
    );
    let confirm = confirm_receipt(&world.db(), &world.mission);
    assert_eq!(confirm["proven"], true, "{confirm}");
}

/// The frozen bridge wall is 300 seconds here, a quarter of the default. A
/// generation that has run past it is budget exhaustion. Settle measures it
/// before it admits verification, also when no poll has run since.
#[test]
fn settle_past_the_frozen_bridge_wall_does_not_admit_verification() {
    let (world, mut host) = World::with_budgets("answer", &[("bridgeWallSeconds", 300)]);
    idle_bridge(&mut host, &world.mission);
    host.pass_bridge_time_for_test(&world.mission, Duration::from_secs(200))
        .unwrap();
    host.poll_runtime(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Implementing,
        "200 seconds are inside the frozen wall"
    );
    host.pass_bridge_time_for_test(&world.mission, Duration::from_secs(110))
        .unwrap();
    let error = request_verification(&mut host, &world.mission, false).unwrap_err();
    assert_eq!(error.category(), "runtime_budget_exhausted", "{error}");
    let settled = host.snapshot(&world.mission).unwrap();
    assert_eq!(settled.phase, Phase::NeedsAttention);
    assert_eq!(
        settled.to_json()["attentionReason"],
        "runtime_budget_exhausted"
    );
    assert!(verification_commands(&world.db(), &world.mission).is_empty());
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_pending(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelled
    );
}

/// The same for the attempt wall, which a single generation does not reach.
#[test]
fn settle_past_the_frozen_attempt_wall_does_not_admit_verification() {
    let (world, mut host) = World::with_budgets(
        "answer",
        &[("bridgeWallSeconds", 900), ("attemptWallSeconds", 400)],
    );
    idle_bridge(&mut host, &world.mission);
    host.pass_bridge_time_for_test(&world.mission, Duration::from_secs(410))
        .unwrap();
    let error = request_verification(&mut host, &world.mission, false).unwrap_err();
    assert_eq!(error.category(), "runtime_budget_exhausted", "{error}");
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::NeedsAttention
    );
    assert!(verification_commands(&world.db(), &world.mission).is_empty());
}

fn past_the_attempt_wall() -> (World, Host) {
    let (world, mut host) = World::with_budgets(
        "answer",
        &[("bridgeWallSeconds", 900), ("attemptWallSeconds", 400)],
    );
    idle_bridge(&mut host, &world.mission);
    host.pass_bridge_time_for_test(&world.mission, Duration::from_secs(410))
        .unwrap();
    (world, host)
}

/// An attempt that is past its frozen wall sends no more work. Only a poll
/// and a settle used to measure the attempt, so a dispatch that ran first
/// sent the pending work. Cancel stays available.
#[test]
fn an_attempt_past_its_frozen_wall_sends_no_more_work() {
    let (world, mut host) = past_the_attempt_wall();
    admit(
        &mut host,
        &world.mission,
        CommandBody::Continue {
            activity: "implementing".into(),
        },
    );
    host.dispatch_pending(&world.mission).unwrap();
    let after = host.snapshot(&world.mission).unwrap();
    assert_eq!(after.phase, Phase::NeedsAttention, "{}", after.to_json());
    assert_eq!(
        after.to_json()["attentionReason"],
        "runtime_budget_exhausted"
    );
    assert_eq!(
        pending_continues(&world),
        1,
        "work was sent past the attempt wall"
    );
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_pending(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelled
    );
}

fn pending_continues(world: &World) -> i64 {
    rusqlite::Connection::open(world.db())
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM commands WHERE kind='continue' AND state='pending'",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

/// The attempt is under its frozen wall when the dispatch starts and
/// measures, and over it by the time the pending work would be sent: the
/// history check and the lookups run in between. Only the start of the
/// dispatch used to measure, so the work was sent past the wall. The
/// attempt is measured again directly before every work-bearing send.
#[test]
fn an_attempt_that_crosses_its_frozen_wall_during_a_dispatch_sends_no_work() {
    let (world, mut host) = World::with_budgets(
        "answer",
        &[("bridgeWallSeconds", 900), ("attemptWallSeconds", 400)],
    );
    idle_bridge(&mut host, &world.mission);
    admit(
        &mut host,
        &world.mission,
        CommandBody::Continue {
            activity: "implementing".into(),
        },
    );
    host.pass_time_before_next_work_for_test(Duration::from_secs(410))
        .unwrap();
    host.dispatch_pending(&world.mission).unwrap();
    let after = host.snapshot(&world.mission).unwrap();
    assert_eq!(after.phase, Phase::NeedsAttention, "{}", after.to_json());
    assert_eq!(
        after.to_json()["attentionReason"],
        "runtime_budget_exhausted"
    );
    assert_eq!(
        pending_continues(&world),
        1,
        "work was sent past the attempt wall"
    );
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_pending(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelled
    );
}

/// The same crossing before the replay of acknowledged work. A reopened
/// bridge is inert, and the dispatch sends the latest acknowledged work
/// again to resume it. That send is work too, and it is not made past the
/// wall. The time passes at the measurement before the replay: without that
/// measurement nothing here would raise the exhaustion.
#[test]
fn an_attempt_that_crosses_its_frozen_wall_before_a_replay_does_not_replay() {
    let (world, mut host) = World::with_budgets(
        "answer",
        &[("bridgeWallSeconds", 900), ("attemptWallSeconds", 400)],
    );
    idle_bridge(&mut host, &world.mission);
    drop(host);
    let mut host = world.reopen();
    // Poll is the open. Nothing is pending, so the next dispatch has only
    // the replay to send.
    host.poll_runtime(&world.mission).unwrap();
    let opened = host.snapshot(&world.mission).unwrap();
    assert_eq!(opened.phase, Phase::Implementing, "{}", opened.to_json());
    host.pass_time_before_next_work_for_test(Duration::from_secs(410))
        .unwrap();
    host.dispatch_pending(&world.mission).unwrap();
    let after = host.snapshot(&world.mission).unwrap();
    assert_eq!(after.phase, Phase::NeedsAttention, "{}", after.to_json());
    assert_eq!(
        after.to_json()["attentionReason"],
        "runtime_budget_exhausted"
    );
}

/// A pause is admitted on an attempt that is already past its frozen wall,
/// before anything measured it. Nothing is raised while the mission is
/// pausing. Once the pause has settled the exhaustion is recorded, so the
/// mission cannot be resumed into work. It used to stay `paused`.
#[test]
fn a_pause_that_settles_past_the_frozen_attempt_wall_cannot_be_resumed() {
    let (world, mut host) = past_the_attempt_wall();
    admit(&mut host, &world.mission, CommandBody::Pause);
    host.dispatch_stops(&world.mission).unwrap();
    let paused = host.snapshot(&world.mission).unwrap();
    assert_eq!(stored_command(&world.db(), "pause").0, "acknowledged");
    assert_eq!(
        commands_of_kind(&host, &world.mission, "confirm_stopped"),
        1
    );
    assert_eq!(paused.phase, Phase::NeedsAttention, "{}", paused.to_json());
    assert_eq!(
        paused.to_json()["attentionReason"],
        "runtime_budget_exhausted"
    );
    let resume = host.admit(switchyard_core::AdmitRequest {
        command_id: None,
        mission_id: world.mission.clone(),
        attempt_id: None,
        expected_revision: paused.revision,
        actor: "operator".into(),
        origin: switchyard_core::CommandOrigin::Operator,
        body: CommandBody::Resume { authorized: true },
    });
    assert!(resume.is_err(), "an exhausted attempt was resumed");
}

/// The bridge dies between two calls. The next call finds it gone, and the
/// session stops itself there. The attempt clock used to keep running after
/// that for as long as this host lived. It stops with the bridge, so time
/// that passes afterwards is not charged to the attempt.
#[test]
fn a_bridge_that_exits_inside_a_call_stops_the_attempt_clock() {
    let (world, mut host) = World::with_budgets(
        "answer",
        &[("bridgeWallSeconds", 900), ("attemptWallSeconds", 400)],
    );
    idle_bridge(&mut host, &world.mission);
    std::fs::write(bridge_leaf(&host, &world.mission).join("cgroup.kill"), "1").unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let _ = host.poll_runtime(&world.mission);
        let value = host.snapshot(&world.mission).unwrap().to_json();
        let phase = &value["piHost"]["lifecycle"]["phase"];
        if phase == "stopped" || phase == "uncertain" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the dead bridge was not noticed: {value}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    host.pass_bridge_time_for_test(&world.mission, Duration::from_secs(410))
        .unwrap();
    host.enforce_attempt_wall(&world.mission)
        .expect("time after the bridge exited was charged to the attempt");
}

/// A paused mission keeps its stopped bridge in the host. Time after the
/// stop is not bridge time. The frozen wall is 30 seconds and the mission
/// stays paused for longer than that, in real time. A poll used to measure
/// from the open and end this run as budget exhaustion.
#[test]
fn a_paused_bridge_does_not_age_past_its_frozen_wall() {
    let (world, mut host) = World::with_budgets("answer", &[("bridgeWallSeconds", 30)]);
    let opened = Instant::now();
    idle_bridge(&mut host, &world.mission);
    admit(&mut host, &world.mission, CommandBody::Pause);
    host.dispatch_stops(&world.mission).unwrap();
    assert!(
        opened.elapsed() < Duration::from_secs(25),
        "the pause took too long for this test to mean anything"
    );
    assert_eq!(host.snapshot(&world.mission).unwrap().phase, Phase::Paused);
    std::thread::sleep(Duration::from_secs(31).saturating_sub(opened.elapsed()));
    assert!(opened.elapsed() > Duration::from_secs(30));
    host.poll_runtime(&world.mission).unwrap();
    host.dispatch_pending(&world.mission).unwrap();
    let paused = host.snapshot(&world.mission).unwrap();
    assert_eq!(paused.phase, Phase::Paused);
    assert!(
        paused.to_json()["attentionReason"].is_null(),
        "{}",
        paused.to_json()
    );
}

fn nix_signal(pid: u32, name: &str) {
    let status = Command::new("kill")
        .args([&format!("-{name}"), &pid.to_string()])
        .status()
        .unwrap();
    assert!(status.success());
}

/// The `--require` preload that burns the bridge's CPU.
///
/// Node runs a `--require` preload in every worker thread as well as in the
/// main thread, which `guard.cjs` relies on. Without the `isMainThread` test
/// each worker would start one more worker. The leaf would then gain a
/// spinning thread and its memory about every two seconds, and would run into
/// its memory, descriptor, or task limit at about the time the CPU cap is due.
/// With the test there is one worker for the life of the bridge.
const CPU_SPIN_PRELOAD: &str = "'use strict';\n\
     const { Worker, isMainThread } = require('node:worker_threads');\n\
     if (isMainThread) {\n\
       new Worker('while (true) { Math.imul(1, 1); }', { eval: true });\n\
     }\n";

/// Burn CPU on one Node worker so the main thread can still answer the host.
/// The product launch path, including `prlimit --cpu`, stays in place.
fn cpu_spin_world(budgets: &[(&str, u64)]) -> (World, Host) {
    World::frozen_with(
        "answer",
        |root, config| {
            fs::write(root.join("cpu-spin.cjs"), CPU_SPIN_PRELOAD).unwrap();
            let original = config.launcher.clone();
            let wrapper = root.join("cpu-spin-launcher");
            for path in [root, &original] {
                assert!(!path.to_str().unwrap().contains('\''));
            }
            fs::write(
                &wrapper,
                format!(
                    r#"#!/bin/bash
set -euo pipefail
args=()
previous=''
for arg in "$@"; do
  if [[ "$arg" == --unshare-user ]]; then
    args+=(--ro-bind '{root}/cpu-spin.cjs' /cpu-spin.cjs)
  fi
  # `/guard.cjs` is also a bind destination. Only the Node `--require` pair
  # is the preload list.
  if [[ "$previous" == --require && "$arg" == /guard.cjs ]]; then
    args+=(/guard.cjs --require /cpu-spin.cjs)
  else
    args+=("$arg")
  fi
  previous="$arg"
done
exec '{launcher}' "${{args[@]}}"
"#,
                    root = root.display(),
                    launcher = original.display()
                ),
            )
            .unwrap();
            fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
            config.launcher = wrapper;
        },
        budgets,
    )
}

fn bridge_cpu_usage(host: &Host, mission: &str) -> Duration {
    let stat = fs::read_to_string(bridge_leaf(host, mission).join("cpu.stat")).unwrap();
    for line in stat.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() == Some("usage_usec") {
            let usec: u64 = parts.next().unwrap().parse().unwrap();
            return Duration::from_micros(usec);
        }
    }
    panic!("cpu.stat has no usage_usec:\n{stat}");
}

/// What the bridge leaf says about itself, for a failure message: the CPU it
/// used, and whether it ran into its memory or task limit. The leaf outlives
/// the bridge, so this still reads after a stop.
///
/// It is built inside the message of a failing assertion, so it must not
/// panic: a panic there would replace the failure it describes. A snapshot
/// that cannot be read is reported as its error, and the rest is
/// `leaf_report`.
fn bridge_leaf_report(host: &Host, mission: &str) -> String {
    match host.snapshot(mission) {
        Ok(snapshot) => leaf_report(&snapshot.to_json()),
        Err(error) => format!("no snapshot to find the bridge leaf in: {error}"),
    }
}

/// The report of the leaf `snapshot` names. A snapshot that names no leaf
/// and a file that cannot be read are reported as text.
fn leaf_report(snapshot: &Value) -> String {
    let Some(leaf) = snapshot["piHost"]["lifecycle"]["cgroup"]["path"].as_str() else {
        return "the snapshot names no bridge leaf".into();
    };
    let leaf = std::path::Path::new(leaf);
    ["cpu.stat", "memory.events", "pids.events"]
        .iter()
        .map(|name| format!("{name}: {:?}", fs::read_to_string(leaf.join(name))))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The leaf report is text whatever the snapshot holds. It needs no bridge.
#[test]
fn the_bridge_leaf_report_is_text_for_a_snapshot_with_no_leaf() {
    let missing = "the snapshot names no bridge leaf";
    assert_eq!(leaf_report(&serde_json::json!({})), missing);
    assert_eq!(
        leaf_report(&serde_json::json!({"piHost": {"lifecycle": {"cgroup": {"path": 7}}}})),
        missing
    );
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("cpu.stat"), "usage_usec 5\n").unwrap();
    let report = leaf_report(&serde_json::json!({
        "piHost": {"lifecycle": {"cgroup": {"path": dir.path()}}}
    }));
    assert!(
        report.contains(r#"cpu.stat: Ok("usage_usec 5\n")"#),
        "{report}"
    );
    assert!(report.contains("memory.events: Err("), "{report}");
    assert!(report.contains("pids.events: Err("), "{report}");
}

fn bridge_cpu_rlimit_seconds(host: &Host, mission: &str) -> u64 {
    let leaf = bridge_leaf(host, mission);
    let pids = fs::read_to_string(leaf.join("cgroup.procs")).unwrap();
    for pid in pids.split_whitespace() {
        let limits = fs::read_to_string(format!("/proc/{pid}/limits")).unwrap_or_default();
        for line in limits.lines() {
            if line.starts_with("Max cpu time") {
                let soft = line.split_whitespace().nth(3).unwrap();
                if soft != "unlimited" {
                    return soft.parse().unwrap();
                }
            }
        }
    }
    panic!("no CPU rlimit on bridge leaf {}", leaf.display());
}

fn wait_for_bridge_cpu(
    host: &mut Host,
    mission: &str,
    minimum: Duration,
    timeout: Duration,
) -> Duration {
    let deadline = Instant::now() + timeout;
    loop {
        let poll = host.poll_runtime(mission);
        let usage = bridge_cpu_usage(host, mission);
        if usage > minimum {
            return usage;
        }
        if let Err(error) = poll {
            panic!(
                "bridge stopped before {minimum:?} of CPU ({usage:?}): {error}; {}",
                host.snapshot(mission).unwrap().to_json()
            );
        }
        assert!(
            Instant::now() < deadline,
            "bridge CPU stayed at {usage:?}, need more than {minimum:?}: {}",
            host.snapshot(mission).unwrap().to_json()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A busy bridge that has used more than the leftover 10s rlimit, but is
/// still under the frozen cap, keeps running. The host launch rlimit sits
/// above that freeze, so the kernel does not end the process first.
#[test]
fn a_bridge_past_ten_cpu_seconds_keeps_running_under_the_frozen_cap() {
    let frozen = 30;
    let (world, mut host) = cpu_spin_world(&[("bridgeCpuSeconds", frozen)]);
    idle_bridge(&mut host, &world.mission);
    assert_eq!(
        bridge_cpu_rlimit_seconds(&host, &world.mission),
        frozen + switchyard_core::BRIDGE_CPU_RLIMIT_GRACE_SECONDS
    );
    let usage = wait_for_bridge_cpu(
        &mut host,
        &world.mission,
        Duration::from_secs(11),
        Duration::from_secs(90),
    );
    assert!(usage > Duration::from_secs(10), "{usage:?}");
    assert!(usage < Duration::from_secs(frozen), "{usage:?}");
    let live = host.snapshot(&world.mission).unwrap();
    assert_eq!(live.phase, Phase::Implementing, "{}", live.to_json());
    assert!(live.attention_reason.is_none(), "{}", live.to_json());
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_pending(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelled
    );
}

/// Passing the frozen CPU cap records `runtime_budget_exhausted`. The
/// launch rlimit is above that cap, so the host check is what ends the run.
#[test]
fn a_bridge_past_the_frozen_cpu_cap_records_runtime_budget_exhausted() {
    let frozen = 12;
    let (world, mut host) = cpu_spin_world(&[("bridgeCpuSeconds", frozen)]);
    idle_bridge(&mut host, &world.mission);
    assert_eq!(
        bridge_cpu_rlimit_seconds(&host, &world.mission),
        frozen + switchyard_core::BRIDGE_CPU_RLIMIT_GRACE_SECONDS
    );
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        // The error of a poll that found the bridge gone names what ended
        // it, and carries the bridge's last stderr. It is kept for the
        // message below.
        let poll = host.poll_runtime(&world.mission);
        let snap = host.snapshot(&world.mission).unwrap();
        if snap.phase == Phase::NeedsAttention {
            assert_eq!(
                snap.attention_reason.as_deref(),
                Some("runtime_budget_exhausted"),
                "the poll returned {:?}; the leaf reads {}; {}",
                poll.as_ref().err().map(ToString::to_string),
                bridge_leaf_report(&host, &world.mission),
                snap.to_json()
            );
            assert_eq!(
                snap.to_json()["attentionReason"],
                "runtime_budget_exhausted"
            );
            return;
        }
        assert!(
            Instant::now() < deadline,
            "frozen CPU cap did not exhaust: {}",
            snap.to_json()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}
