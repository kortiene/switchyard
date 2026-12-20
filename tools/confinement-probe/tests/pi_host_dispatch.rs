//! Host-driven B5 conformance. The approved-plan database fixture deliberately
//! bypasses S4 planning, but neither setup nor execution uses FakeRuntime or
//! calls PiBridge/ConfinedPiSession directly.
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use switchyard_core::{
    AdmitRequest, CommandBody, CommandOrigin, ConfinedPiConfig, CreateMission, Host,
    LinuxExecutionConfig, ModelEndpoint, Phase, payload_hash,
};

#[path = "pi_host_dispatch/budget_cancel.rs"]
mod budget_cancel;
#[path = "pi_host_dispatch/composed.rs"]
mod composed;
#[path = "pi_host_dispatch/egress_allowance.rs"]
mod egress_allowance;
#[path = "pi_host_dispatch/held_tool.rs"]
mod held_tool;
#[path = "pi_host_dispatch/repair_after_settle.rs"]
mod repair_after_settle;
#[path = "pi_host_dispatch/sigkill_windows.rs"]
mod sigkill_windows;
#[path = "pi_host_dispatch/slow_stream.rs"]
mod slow_stream;
#[path = "pi_host_dispatch/stop_admission.rs"]
mod stop_admission;

fn env_path(key: &str) -> PathBuf {
    std::env::var_os(key)
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("{key} required; no fallback"))
}
fn bridge(root: &Path) -> ConfinedPiConfig {
    ConfinedPiConfig {
        root: root.into(),
        cgroup_root: env_path("SWITCHYARD_CGROUP_ROOT"),
        runtime: env_path("SWITCHYARD_PI_RUNTIME"),
        node: env_path("SWITCHYARD_PI_NODE"),
        bubblewrap: env_path("SWITCHYARD_BWRAP"),
        launcher: env_path("SWITCHYARD_BRIDGE_LAUNCHER"),
        policy: env_path("SWITCHYARD_BRIDGE_POLICY"),
        model_endpoint: None,
    }
}
fn open_confined(db: &Path, config: ConfinedPiConfig, fixture: &str) -> Host {
    let linux = linux(None);
    if fixture == "busy-once" || fixture == "slow-stream" || fixture == "write-then-hold" {
        Host::open_confined_test_fixture(db, config, linux, fixture).unwrap()
    } else {
        Host::open_confined_pi(db, config, linux, fixture).unwrap()
    }
}
fn linux(stage: Option<&str>) -> LinuxExecutionConfig {
    LinuxExecutionConfig {
        cgroup_root: env_path("SWITCHYARD_CGROUP_ROOT"),
        bubblewrap: env_path("SWITCHYARD_BWRAP"),
        helper: env_path("SWITCHYARD_EXECUTION_HELPER"),
        crash_at: stage.map(str::to_owned),
        probe_request: None,
        fail_launch: false,
    }
}
fn git(repo: &Path, args: &[&str]) -> Vec<u8> {
    let result = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}
struct World {
    dir: tempfile::TempDir,
    mission: String,
    workspace: PathBuf,
    fixture: String,
}
impl World {
    fn new(fixture: &str) -> (Self, Host) {
        Self::configured(fixture, |_, _| {})
    }
    fn configured(
        fixture: &str,
        configure: impl FnOnce(&Path, &mut ConfinedPiConfig),
    ) -> (Self, Host) {
        Self::frozen_with(fixture, configure, &[])
    }
    /// A mission whose freeze carries these execution limits in place of the
    /// defaults. They are set on the attempt policy before the freeze is
    /// computed, so the stored freeze matches the attempt.
    fn with_budgets(fixture: &str, budgets: &[(&str, u64)]) -> (Self, Host) {
        Self::frozen_with(fixture, |_, _| {}, budgets)
    }
    fn frozen_with(
        fixture: &str,
        configure: impl FnOnce(&Path, &mut ConfinedPiConfig),
        budgets: &[(&str, u64)],
    ) -> (Self, Host) {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "--initial-branch=main"]);
        git(&repo, &["config", "user.name", "Test"]);
        git(&repo, &["config", "user.email", "test@example.com"]);
        fs::write(repo.join("README.md"), "original").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "base"]);
        let root = dir.path().join("bridge");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let db = dir.path().join("mission.sqlite");
        let mut config = bridge(&root);
        configure(dir.path(), &mut config);
        let mut host = open_confined(&db, config, fixture);
        let m = host
            .create_mission(CreateMission {
                repo,
                issue_number: 148,
                issue_title: "Host dispatch".into(),
                objective: "one confined effect".into(),
                acceptance: "original receipts".into(),
                actor: "operator".into(),
                max_repairs: 1,
                max_plan_revisions: 1,
            })
            .unwrap();
        let workspaces = dir.path().join("workspaces");
        fs::create_dir(&workspaces).unwrap();
        host.prepare_workspace(&m.mission_id, &m.attempt_id, &workspaces)
            .unwrap();
        if !budgets.is_empty() {
            let conn = rusqlite::Connection::open(&db).unwrap();
            let policy: String = conn
                .query_row(
                    "SELECT policy_json FROM attempts WHERE id=?1",
                    [&m.attempt_id],
                    |row| row.get(0),
                )
                .unwrap();
            let mut policy: Value = serde_json::from_str(&policy).unwrap();
            for (key, value) in budgets {
                assert!(policy.get(*key).is_some(), "unknown budget {key}: {policy}");
                policy[*key] = json!(value);
            }
            conn.execute(
                "UPDATE attempts SET policy_json=?1 WHERE id=?2",
                rusqlite::params![policy.to_string(), m.attempt_id],
            )
            .unwrap();
        }
        // S4 planning is not this fixture. Seed the freeze and the bound plan
        // digest so approve_plan can admit the composed scenario.
        let frozen = host.canonical_attempt_freeze(&m.mission_id).unwrap();
        for (key, value) in budgets {
            assert!(
                frozen.contains(&format!("\"{key}\":{value}")),
                "the freeze does not carry {key}={value}: {frozen}"
            );
        }
        let digest =
            switchyard_core::bound_plan_digest("fixture plan", &m.attempt_id, &frozen).unwrap();
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "UPDATE missions SET phase='awaiting_plan_approval' WHERE id=?1",
            [&m.mission_id],
        )
        .unwrap();
        conn.execute(
            "UPDATE attempts SET frozen_inputs_json=?1, plan_body='fixture plan', plan_digest=?2 WHERE id=?3",
            rusqlite::params![frozen, digest, m.attempt_id],
        )
        .unwrap();
        admit(
            &mut host,
            &m.mission_id,
            CommandBody::ApprovePlan {
                plan_digest: digest,
            },
        );
        let workspace = PathBuf::from(
            host.snapshot(&m.mission_id)
                .unwrap()
                .workspace
                .unwrap()
                .path,
        );
        (
            Self {
                dir,
                mission: m.mission_id,
                workspace,
                fixture: fixture.into(),
            },
            host,
        )
    }
    fn db(&self) -> PathBuf {
        self.dir.path().join("mission.sqlite")
    }
    fn reopen(&self) -> Host {
        open_confined(
            &self.db(),
            bridge(&self.dir.path().join("bridge")),
            &self.fixture,
        )
    }
    fn receipts(&self) -> Vec<(String, Option<String>)> {
        let conn = rusqlite::Connection::open_with_flags(
            self.db(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let mut statement = conn.prepare("SELECT operation_id, receipt_json FROM linux_execution_effects ORDER BY operation_id").unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }
    fn origin(&self) {
        let repo = self.dir.path().join("repo");
        assert_eq!(fs::read(repo.join("README.md")).unwrap(), b"original");
        assert!(git(&repo, &["status", "--porcelain"]).is_empty());
    }
}
fn command_origin(host: &Host, mission: &str, kind: &str) -> String {
    host.snapshot(mission).unwrap().to_json()["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|command| command["kind"] == kind)
        .unwrap_or_else(|| panic!("missing {kind}"))["origin"]
        .as_str()
        .unwrap()
        .to_string()
}
fn request_verification(
    host: &mut Host,
    mission: &str,
    quiescent: bool,
) -> switchyard_core::Result<()> {
    host.admit(AdmitRequest {
        command_id: None,
        mission_id: mission.into(),
        attempt_id: None,
        expected_revision: host.snapshot(mission).unwrap().revision,
        actor: "operator".into(),
        origin: CommandOrigin::Operator,
        body: CommandBody::RequestVerification { quiescent },
    })
    .map(|_| ())
}

fn verification_commands(db: &Path, mission: &str) -> Vec<(String, bool)> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut statement = conn
        .prepare(
            "SELECT origin, payload_canonical FROM commands
             WHERE mission_id=?1 AND kind='request_verification' ORDER BY seq",
        )
        .unwrap();
    statement
        .query_map([mission], |row| {
            let origin: String = row.get(0)?;
            let payload: String = row.get(1)?;
            Ok((origin, payload))
        })
        .unwrap()
        .map(Result::unwrap)
        .map(|(origin, payload)| {
            let value: Value = serde_json::from_str(&payload).unwrap();
            (origin, value["body"]["quiescent"] == true)
        })
        .collect()
}

fn schema_version(db: &Path) -> i64 {
    rusqlite::Connection::open(db)
        .unwrap()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap()
}

fn admit(host: &mut Host, mission: &str, body: CommandBody) {
    host.admit(AdmitRequest {
        command_id: None,
        mission_id: mission.into(),
        attempt_id: None,
        expected_revision: host.snapshot(mission).unwrap().revision,
        actor: "operator".into(),
        origin: CommandOrigin::Operator,
        body,
    })
    .unwrap();
}
fn until(host: &mut Host, mission: &str, predicate: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        host.poll_runtime(mission).unwrap();
        let value = host.snapshot(mission).unwrap().to_json();
        if predicate(&value) {
            return value;
        }
        assert!(Instant::now() < deadline, "Host did not settle: {value}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
#[test]
fn host_dispatch_writes_and_reopens_original_receipts() {
    let (world, mut host) = World::new("tools");
    assert_eq!(host.dispatch_pending(&world.mission).unwrap(), 1);
    let before = until(&mut host, &world.mission, |v| {
        v["piHost"]["observation"]["runtimeIdle"] == true
    });
    assert_eq!(before["linuxExecutionEffects"].as_array().unwrap().len(), 3);
    assert_eq!(
        fs::read_to_string(world.workspace.join("pair-1")).unwrap(),
        "first"
    );
    assert_eq!(
        fs::read_to_string(world.workspace.join("nested")).unwrap(),
        "child"
    );
    let receipts = world.receipts();
    assert!(receipts.iter().all(|(_, receipt)| receipt.is_some()));
    fs::write(world.workspace.join("pair-1"), "do not replay").unwrap();
    drop(host);
    let mut host = world.reopen();
    host.recover(&world.mission).unwrap();
    let after = until(&mut host, &world.mission, |v| {
        v["piHost"]["observation"]["runtimeIdle"] == true
    });
    assert_eq!(
        before["linuxExecutionEffects"],
        after["linuxExecutionEffects"]
    );
    assert_eq!(
        fs::read_to_string(world.workspace.join("pair-1")).unwrap(),
        "do not replay"
    );
    assert_eq!(after["piHost"]["lifecycle"]["recovered"]["proven"], true);
    assert_eq!(world.receipts(), receipts);
    assert!(Host::inspect(&world.db(), Some(&world.mission)).is_ok());
    world.origin();
}
#[test]
fn host_dispatch_process_status_and_cancel_are_durable() {
    let (world, mut host) = World::new("process-cancel");
    host.dispatch_pending(&world.mission).unwrap();
    let result = until(&mut host, &world.mission, |v| {
        v["piHost"]["observation"]["runtimeIdle"] == true
    });
    assert_eq!(result["linuxExecutionEffects"].as_array().unwrap().len(), 3);
    assert_eq!(result["executionBlocked"], false);
    assert_eq!(
        fs::read_to_string(world.workspace.join("process.marker")).unwrap(),
        "once\n"
    );
    world.origin();
}
#[test]
fn host_operator_cancel_proves_both_sandboxes_empty() {
    let (world, mut host) = World::new("process-hold");
    host.dispatch_pending(&world.mission).unwrap();
    until(&mut host, &world.mission, |v| {
        v["linuxExecutionEffects"]
            .as_array()
            .is_some_and(|v| v.iter().any(|e| e["state"] == "running"))
            && world.workspace.join("process.heartbeat").exists()
    });
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_stops(&world.mission).unwrap();
    let snap = host.snapshot(&world.mission).unwrap();
    assert_eq!(snap.phase, Phase::Cancelled);
    let value = snap.to_json();
    assert_eq!(value["piHost"]["lifecycle"]["termination"]["proven"], true);
    assert_eq!(value["executionBlocked"], false);
    let heartbeat = fs::read(world.workspace.join("process.heartbeat")).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(
        fs::read(world.workspace.join("process.heartbeat")).unwrap(),
        heartbeat
    );
    assert_eq!(
        command_origin(&host, &world.mission, "confirm_cancelled"),
        "host_supervisor"
    );
}
#[test]
fn host_forwarded_write_denies_escape_and_preserves_original() {
    let (world, mut host) = World::new("file-write");
    symlink(
        world.dir.path().join("repo/README.md"),
        world.workspace.join("output.txt"),
    )
    .unwrap();
    host.dispatch_pending(&world.mission).unwrap();
    let result = until(&mut host, &world.mission, |v| {
        v["piHost"]["observation"]["runtimeIdle"] == true
    });
    assert_eq!(result["linuxExecutionEffects"].as_array().unwrap().len(), 1);
    let receipt: Value = serde_json::from_str(world.receipts()[0].1.as_deref().unwrap()).unwrap();
    assert_eq!(receipt["disposition"], "denied");
    world.origin();
}
#[test]
fn host_confined_refuses_forged_authority_and_adapter_switch() {
    let (world, mut host) = World::new("answer");
    for origin in [
        CommandOrigin::RuntimeObservation,
        CommandOrigin::HostSupervisor,
    ] {
        for body in [
            CommandBody::ConfirmStopped,
            CommandBody::ConfirmCancelled,
            CommandBody::RequestVerification { quiescent: true },
        ] {
            assert!(
                host.admit(AdmitRequest {
                    command_id: None,
                    mission_id: world.mission.clone(),
                    attempt_id: None,
                    expected_revision: host.snapshot(&world.mission).unwrap().revision,
                    actor: "forged".into(),
                    origin,
                    body,
                })
                .is_err()
            );
        }
    }
    drop(host);
    assert!(Host::open(&world.db()).is_err());
    assert!(Host::open_pi_probe(&world.db(), &env_path("SWITCHYARD_PI_NODE")).is_err());
}

#[test]
fn confined_request_verification_reaches_verifying_under_proof() {
    let (world, mut host) = World::new("answer");
    host.dispatch_pending(&world.mission).unwrap();
    until(&mut host, &world.mission, |value| {
        value["piHost"]["observation"]["runtimeIdle"] == true
    });
    let before = host.snapshot(&world.mission).unwrap();
    // The operator flag is not the fact. The host admits quiescent:true.
    request_verification(&mut host, &world.mission, false).unwrap();
    let snap = host.snapshot(&world.mission).unwrap();
    assert_eq!(snap.phase, Phase::Verifying);
    assert!(snap.to_json()["attentionReason"].is_null());
    let rows = verification_commands(&world.db(), &world.mission);
    assert_eq!(rows, vec![("host_supervisor".into(), true)]);
    assert_eq!(
        snap.to_json()["piHost"]["lifecycle"]["termination"]["proven"],
        true
    );
    assert_eq!(schema_version(&world.db()), 12);
    assert!(
        snap.commands
            .iter()
            .filter(|command| command.kind == "request_verification")
            .count()
            == before
                .commands
                .iter()
                .filter(|command| command.kind == "request_verification")
                .count()
                + 1
    );
    let error = host.verify_mission(&world.mission).unwrap_err();
    assert_ne!(error.category(), "illegal_transition", "{error}");
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Verifying
    );
}

#[test]
fn unproven_cancel_after_settle_stays_cancelling() {
    let (world, mut host) = World::new("answer");
    host.dispatch_pending(&world.mission).unwrap();
    until(&mut host, &world.mission, |value| {
        value["piHost"]["observation"]["runtimeIdle"] == true
    });
    request_verification(&mut host, &world.mission, true).unwrap();
    let settled = host.snapshot(&world.mission).unwrap().to_json();
    assert_eq!(settled["phase"], "verifying");
    let leaf = settled["piHost"]["lifecycle"]["cgroup"]["path"]
        .as_str()
        .unwrap();
    fs::remove_dir(leaf).unwrap();
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_stops(&world.mission).unwrap();
    let snap = host.snapshot(&world.mission).unwrap();
    assert_eq!(snap.phase, Phase::Cancelling);
    let cancel = snap
        .commands
        .iter()
        .find(|command| command.kind == "cancel")
        .unwrap();
    assert_eq!(cancel.state, "pending");
    assert!(
        !snap
            .commands
            .iter()
            .any(|command| command.kind == "confirm_cancelled")
    );
    host.dispatch_stops(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelling
    );
}

#[test]
fn live_writer_is_settle_not_proven_until_cancel_or_retry() {
    let (world, mut host) = World::new("process-hold");
    host.dispatch_pending(&world.mission).unwrap();
    until(&mut host, &world.mission, |value| {
        value["linuxExecutionEffects"]
            .as_array()
            .is_some_and(|effects| effects.iter().any(|effect| effect["state"] == "running"))
            && world.workspace.join("process.heartbeat").exists()
    });
    let error = request_verification(&mut host, &world.mission, true).unwrap_err();
    assert_eq!(error.category(), "settle_not_proven", "{error}");
    let blocked = host.snapshot(&world.mission).unwrap();
    assert_eq!(blocked.phase, Phase::Implementing);
    assert!(blocked.to_json()["attentionReason"].is_null());
    assert!(
        !blocked
            .commands
            .iter()
            .any(|command| command.kind == "detect_uncertainty")
    );
    assert!(verification_commands(&world.db(), &world.mission).is_empty());
    assert_eq!(
        blocked.to_json()["piHost"]["lifecycle"]["termination"]["proven"],
        true
    );

    let again = request_verification(&mut host, &world.mission, true).unwrap_err();
    assert_eq!(again.category(), "settle_not_proven", "{again}");
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Implementing
    );

    let observed_before = host.snapshot(&world.mission).unwrap().to_json()["piHost"]["observedAt"]
        .as_i64()
        .unwrap();
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_stops(&world.mission).unwrap();
    let cancelled = host.snapshot(&world.mission).unwrap();
    assert_eq!(cancelled.phase, Phase::Cancelled);
    let after = cancelled.to_json();
    assert_eq!(after["piHost"]["lifecycle"]["termination"]["proven"], true);
    assert!(
        after["piHost"]["observedAt"].as_i64().unwrap() > observed_before,
        "cancel must store a fresh termination proof"
    );
    let conn = rusqlite::Connection::open(world.db()).unwrap();
    let receipt: String = conn
        .query_row(
            "SELECT runtime_receipt_json FROM commands WHERE mission_id=?1 AND kind='cancel'",
            [&world.mission],
            |row| row.get(0),
        )
        .unwrap();
    let marker: Value = serde_json::from_str(&receipt).unwrap();
    assert_eq!(marker["adapter"], "host-settle-proof");
    assert_eq!(marker["delivered"], false);
    assert!(marker.get("receiptId").is_none(), "{marker}");
    assert!(
        !receipt.contains("pi-confined-v1") && !receipt.contains("receiptId"),
        "{receipt}"
    );
}

#[test]
fn retry_after_the_writer_exits_reaches_verifying() {
    let (world, mut host) = World::new("process-hold");
    host.dispatch_pending(&world.mission).unwrap();
    until(&mut host, &world.mission, |value| {
        value["linuxExecutionEffects"]
            .as_array()
            .is_some_and(|effects| effects.iter().any(|effect| effect["state"] == "running"))
            && world.workspace.join("process.heartbeat").exists()
    });
    let error = request_verification(&mut host, &world.mission, true).unwrap_err();
    assert_eq!(error.category(), "settle_not_proven", "{error}");
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Implementing
    );
    let conn = rusqlite::Connection::open(world.db()).unwrap();
    let paths: Vec<String> = conn
        .prepare(
            "SELECT cgroup_path FROM linux_execution_effects
             WHERE mission_id=?1 AND cgroup_path IS NOT NULL",
        )
        .unwrap()
        .query_map([&world.mission], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(!paths.is_empty());
    for path in &paths {
        fs::write(Path::new(path).join("cgroup.kill"), "1").unwrap();
    }
    let drained = Instant::now() + Duration::from_secs(10);
    while paths.iter().any(|path| {
        fs::read_to_string(Path::new(path).join("cgroup.procs"))
            .map(|text| !text.trim().is_empty())
            .unwrap_or(false)
    }) && Instant::now() < drained
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    // The helper writes result.json after the sandbox exits. Give it that beat
    // before the host reconciles, so a missing result is not an orphan.
    std::thread::sleep(Duration::from_millis(200));
    let observed_before = host.snapshot(&world.mission).unwrap().to_json()["piHost"]["observedAt"]
        .as_i64()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match request_verification(&mut host, &world.mission, true) {
            Ok(()) => break,
            Err(error) if error.category() == "settle_not_proven" && Instant::now() < deadline => {
                assert_eq!(
                    host.snapshot(&world.mission).unwrap().phase,
                    Phase::Implementing,
                    "{error}"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => panic!("{error}"),
        }
    }
    let snap = host.snapshot(&world.mission).unwrap();
    assert_eq!(snap.phase, Phase::Verifying);
    assert_eq!(
        verification_commands(&world.db(), &world.mission),
        vec![("host_supervisor".into(), true)]
    );
    assert!(snap.to_json()["attentionReason"].is_null());
    assert!(
        snap.to_json()["piHost"]["observedAt"].as_i64().unwrap() > observed_before,
        "retry must store a fresh termination proof"
    );
}

#[test]
fn unproven_leaf_with_pending_work_is_settle_not_proven() {
    let (world, mut host) = World::new("answer");
    host.dispatch_pending(&world.mission).unwrap();
    until(&mut host, &world.mission, |value| {
        value["piHost"]["observation"]["runtimeIdle"] == true
    });
    admit(
        &mut host,
        &world.mission,
        CommandBody::Continue {
            activity: "implementing".into(),
        },
    );
    request_verification(&mut host, &world.mission, true).unwrap();
    let settled = host.snapshot(&world.mission).unwrap();
    assert_eq!(settled.phase, Phase::Verifying);
    let leaf = settled.to_json()["piHost"]["lifecycle"]["cgroup"]["path"]
        .as_str()
        .unwrap()
        .to_string();
    fs::remove_dir(&leaf).unwrap();
    let error = host.dispatch_reconciled(&world.mission).unwrap_err();
    assert_eq!(error.category(), "settle_not_proven", "{error}");
    let snap = host.snapshot(&world.mission).unwrap();
    assert_eq!(snap.phase, Phase::Verifying);
    let pending = snap
        .commands
        .iter()
        .find(|command| command.kind == "continue")
        .unwrap();
    assert_eq!(pending.state, "pending");
}

#[test]
fn settle_drops_the_model_proxy_before_verify() {
    let (world, mut host) = World::configured("answer", |_, config| {
        config.model_endpoint = Some(ModelEndpoint::parse("http://127.0.0.1:9/v1").unwrap());
    });
    host.dispatch_pending(&world.mission).unwrap();
    until(&mut host, &world.mission, |value| {
        value["piHost"]["observation"]["runtimeIdle"] == true
    });
    request_verification(&mut host, &world.mission, false).unwrap();
    let snap = host.snapshot(&world.mission).unwrap();
    assert_eq!(snap.phase, Phase::Verifying);
    let directory = snap.to_json()["piHost"]["lifecycle"]["proxyDirectory"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!Path::new(&directory).exists(), "{directory}");
    assert!(
        UnixStream::connect(Path::new(&directory).join("endpoint.sock")).is_err(),
        "{directory}"
    );
    let error = host.verify_mission(&world.mission).unwrap_err();
    assert_ne!(error.category(), "illegal_transition", "{error}");
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Verifying
    );
}

/// `(state, request_id, runtime_receipt_json)` of the one command of this kind.
fn stored_command(db: &Path, kind: &str) -> (String, String, Option<String>) {
    let conn =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    conn.query_row(
        "SELECT state, request_id, runtime_receipt_json FROM commands WHERE kind=?1",
        [kind],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .unwrap()
}

/// Make an acknowledged command look as it does when Pi accepted it and the
/// host acknowledgement was lost. Returns the receipt the host had stored.
fn lose_acknowledgement(db: &Path, kind: &str) -> String {
    let (state, _, receipt) = stored_command(db, kind);
    assert_eq!(state, "acknowledged", "{kind}");
    let changed = rusqlite::Connection::open(db)
        .unwrap()
        .execute(
            "UPDATE commands SET state='pending',runtime_receipt_json=NULL WHERE kind=?1",
            [kind],
        )
        .unwrap();
    assert_eq!(changed, 1, "{kind}");
    receipt.unwrap()
}

/// The exact text the host stores for a stop it proved without delivering it.
fn host_settle_marker(request_id: &str) -> Value {
    json!({"adapter": "host-settle-proof", "delivered": false, "requestId": request_id})
}

/// Settle stops the bridge under proof, so a Pause admitted afterwards is
/// acknowledged with the host marker and Pi never receives it. A later owner
/// generation checks acknowledged history against Pi before it dispatches.
/// That row must pass, for a resume and for a cancel from `paused`.
#[test]
fn host_settle_marker_passes_the_history_check_in_a_later_generation() {
    for cancel in [false, true] {
        let (world, mut host) = World::new("answer");
        host.dispatch_pending(&world.mission).unwrap();
        until(&mut host, &world.mission, |value| {
            value["piHost"]["observation"]["runtimeIdle"] == true
        });
        request_verification(&mut host, &world.mission, true).unwrap();
        admit(&mut host, &world.mission, CommandBody::Pause);
        host.dispatch_stops(&world.mission).unwrap();
        assert_eq!(
            host.snapshot(&world.mission).unwrap().phase,
            Phase::Paused,
            "cancel={cancel}"
        );
        let pause = stored_command(&world.db(), "pause");
        assert_eq!(pause.0, "acknowledged", "cancel={cancel}");
        assert_eq!(
            serde_json::from_str::<Value>(pause.2.as_deref().unwrap()).unwrap(),
            host_settle_marker(&pause.1),
            "cancel={cancel}"
        );
        drop(host);

        let mut host = world.reopen();
        if cancel {
            admit(&mut host, &world.mission, CommandBody::Cancel);
            host.dispatch_stops(&world.mission).unwrap();
            let after = host.snapshot(&world.mission).unwrap();
            assert_eq!(after.phase, Phase::Cancelled);
            // This stop reached a live bridge, so it holds a Pi receipt.
            let stop = stored_command(&world.db(), "cancel");
            assert_eq!(stop.0, "acknowledged");
            let receipt: Value = serde_json::from_str(stop.2.as_deref().unwrap()).unwrap();
            assert_eq!(receipt["adapter"], "pi-confined-v1", "{receipt}");
        } else {
            admit(
                &mut host,
                &world.mission,
                CommandBody::Resume { authorized: true },
            );
            host.dispatch_pending(&world.mission).unwrap();
            let after = host.snapshot(&world.mission).unwrap();
            assert_eq!(after.phase, Phase::Verifying);
            assert!(after.to_json()["attentionReason"].is_null());
        }
        // The marker row is evidence. The check reads it and leaves it alone.
        assert_eq!(
            stored_command(&world.db(), "pause"),
            pause,
            "cancel={cancel}"
        );
    }
}

/// The marker says Pi never received the stop. A Pause that Pi did
/// acknowledge, with the marker written over its receipt, contradicts Pi's
/// own record and stays a Host/Pi disagreement.
#[test]
fn host_settle_marker_with_a_pi_record_is_a_disagreement() {
    let (world, mut host) = World::new("answer");
    host.dispatch_pending(&world.mission).unwrap();
    until(&mut host, &world.mission, |value| {
        value["piHost"]["observation"]["runtimeIdle"] == true
    });
    admit(&mut host, &world.mission, CommandBody::Pause);
    host.dispatch_stops(&world.mission).unwrap();
    assert_eq!(host.snapshot(&world.mission).unwrap().phase, Phase::Paused);
    let pause = stored_command(&world.db(), "pause");
    let delivered: Value = serde_json::from_str(pause.2.as_deref().unwrap()).unwrap();
    assert_eq!(delivered["adapter"], "pi-confined-v1", "{delivered}");
    drop(host);
    let changed = rusqlite::Connection::open(world.db())
        .unwrap()
        .execute(
            "UPDATE commands SET runtime_receipt_json=?1 WHERE kind='pause'",
            [host_settle_marker(&pause.1).to_string()],
        )
        .unwrap();
    assert_eq!(changed, 1);

    let mut host = world.reopen();
    admit(&mut host, &world.mission, CommandBody::Cancel);
    let error = host.dispatch_stops(&world.mission).unwrap_err();
    assert_eq!(error.category(), "guard_failed", "{error}");
    assert!(
        error.to_string().contains("receipt disagreement"),
        "{error}"
    );
    let after = host.snapshot(&world.mission).unwrap();
    assert_eq!(after.phase, Phase::NeedsAttention);
    assert_eq!(stored_command(&world.db(), "cancel").0, "pending");
}

/// Pi accepted `approve_plan` and the host acknowledgement was lost. Settle
/// closes the bridge, so it has to recover that receipt first. Work dispatch
/// on the stopped bridge afterwards must not supersede the command.
#[test]
fn settle_reconciles_lost_work_ack_before_closing_bridge() {
    let (world, mut host) = World::new("answer");
    host.dispatch_pending(&world.mission).unwrap();
    until(&mut host, &world.mission, |value| {
        value["piHost"]["observation"]["runtimeIdle"] == true
    });
    let receipt = lose_acknowledgement(&world.db(), "approve_plan");
    request_verification(&mut host, &world.mission, true).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Verifying
    );
    let recovered = stored_command(&world.db(), "approve_plan");
    assert_eq!(
        (recovered.0.as_str(), recovered.2.as_deref()),
        ("acknowledged", Some(receipt.as_str()))
    );
    host.dispatch_reconciled(&world.mission).unwrap();
    assert_eq!(stored_command(&world.db(), "approve_plan"), recovered);
}

/// Settle asks the live bridge about pending work before it stops it. Work
/// dispatch on the stopped bridge then supersedes only what Pi was seen not to
/// have. A command whose standing was never observed stays pending.
#[test]
fn stopped_bridge_supersedes_only_work_pi_was_seen_not_to_have() {
    let (world, mut host) = World::new("answer");
    host.dispatch_pending(&world.mission).unwrap();
    until(&mut host, &world.mission, |value| {
        value["piHost"]["observation"]["runtimeIdle"] == true
    });
    // Never sent. Settle asks, and Pi has no record of it.
    admit(
        &mut host,
        &world.mission,
        CommandBody::Continue {
            activity: "implementing".into(),
        },
    );
    request_verification(&mut host, &world.mission, true).unwrap();
    assert_eq!(stored_command(&world.db(), "continue").0, "pending");
    // Lost only after the bridge stopped, so nothing asked Pi about it.
    lose_acknowledgement(&world.db(), "approve_plan");
    host.dispatch_reconciled(&world.mission).unwrap();
    assert_eq!(stored_command(&world.db(), "continue").0, "superseded");
    let unknown = stored_command(&world.db(), "approve_plan");
    assert_eq!(
        (unknown.0.as_str(), unknown.2.as_deref()),
        ("pending", None)
    );
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Verifying
    );
}

/// The stop path on an already stopped bridge follows the same rule, and so
/// does a paused mission. The next owner generation asks its own bridge and
/// recovers the receipt Pi kept.
#[test]
fn stop_on_a_stopped_bridge_leaves_unobserved_work_for_the_next_generation() {
    let (world, mut host) = World::new("answer");
    host.dispatch_pending(&world.mission).unwrap();
    until(&mut host, &world.mission, |value| {
        value["piHost"]["observation"]["runtimeIdle"] == true
    });
    request_verification(&mut host, &world.mission, true).unwrap();
    let receipt = lose_acknowledgement(&world.db(), "approve_plan");
    admit(&mut host, &world.mission, CommandBody::Pause);
    host.dispatch_stops(&world.mission).unwrap();
    assert_eq!(host.snapshot(&world.mission).unwrap().phase, Phase::Paused);
    let pause = stored_command(&world.db(), "pause");
    assert_eq!(
        serde_json::from_str::<Value>(pause.2.as_deref().unwrap()).unwrap(),
        host_settle_marker(&pause.1)
    );
    let unknown = stored_command(&world.db(), "approve_plan");
    assert_eq!(
        (unknown.0.as_str(), unknown.2.as_deref()),
        ("pending", None)
    );
    // Paused, same generation: the bridge still cannot be asked.
    host.dispatch_reconciled(&world.mission).unwrap();
    assert_eq!(stored_command(&world.db(), "approve_plan"), unknown);
    drop(host);

    let mut host = world.reopen();
    host.dispatch_pending(&world.mission).unwrap();
    let recovered = stored_command(&world.db(), "approve_plan");
    assert_eq!(
        (recovered.0.as_str(), recovered.2.as_deref()),
        ("acknowledged", Some(receipt.as_str()))
    );
    assert_eq!(host.snapshot(&world.mission).unwrap().phase, Phase::Paused);
    assert_eq!(stored_command(&world.db(), "pause"), pause);
}

/// The first send of `approve_plan` carries the plan the operator approved.
/// A stored plan that does not bind to the approved digest is not sent, even
/// when the stored plan and digest agree with each other.
#[test]
fn pending_approve_plan_is_not_sent_for_a_plan_that_was_not_approved() {
    let (world, mut host) = World::new("answer");
    let conn = rusqlite::Connection::open(world.db()).unwrap();
    let (attempt, frozen, approved): (String, String, String) = conn
        .query_row(
            "SELECT id, frozen_inputs_json, plan_digest FROM attempts WHERE mission_id=?1",
            [&world.mission],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    let other = switchyard_core::bound_plan_digest("another plan", &attempt, &frozen).unwrap();
    assert_ne!(other, approved);
    let set_plan = |plan: &str, digest: &str| {
        let changed = conn
            .execute(
                "UPDATE attempts SET plan_body=?1, plan_digest=?2 WHERE id=?3",
                rusqlite::params![plan, digest, attempt],
            )
            .unwrap();
        assert_eq!(changed, 1);
    };
    set_plan("another plan", &other);
    let error = host.dispatch_pending(&world.mission).unwrap_err();
    assert_eq!(error.category(), "guard_failed", "{error}");
    assert!(
        error
            .to_string()
            .contains("no stored plan binds to the approved plan digest"),
        "{error}"
    );
    let unsent = stored_command(&world.db(), "approve_plan");
    assert_eq!((unsent.0.as_str(), unsent.2.as_deref()), ("pending", None));
    // Pi received nothing. The approved plan is still the first send.
    set_plan("fixture plan", &approved);
    assert_eq!(host.dispatch_pending(&world.mission).unwrap(), 1);
    assert_eq!(
        stored_command(&world.db(), "approve_plan").0,
        "acknowledged"
    );
}

/// A stored plan that no longer binds stops the send. It does not stop a
/// stop. Pi has no record of the unsent `approve_plan`, and learning that
/// needs no brief, so the cancel closes that command and completes.
#[test]
fn cancel_closes_an_unsent_approve_plan_whose_plan_no_longer_binds() {
    let (world, mut host) = World::new("answer");
    let changed = rusqlite::Connection::open(world.db())
        .unwrap()
        .execute(
            "UPDATE attempts SET plan_body='another plan' WHERE mission_id=?1",
            [&world.mission],
        )
        .unwrap();
    assert_eq!(changed, 1);
    // The send fails closed and leaves a live bridge that holds nothing.
    let error = host.dispatch_pending(&world.mission).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("no stored plan binds to the approved plan digest"),
        "{error}"
    );
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Implementing
    );
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_stops(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelled
    );
    assert_eq!(stored_command(&world.db(), "approve_plan").0, "superseded");
    let cancel = stored_command(&world.db(), "cancel");
    assert_eq!(cancel.0, "acknowledged");
    let receipt: Value = serde_json::from_str(cancel.2.as_deref().unwrap()).unwrap();
    assert_eq!(receipt["adapter"], "pi-confined-v1", "{receipt}");
}

#[test]
fn open_pi_probe_on_a_fresh_ledger_still_requires_fake_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("fresh.sqlite");
    let mut host = Host::open_pi_probe(&db, &env_path("SWITCHYARD_PI_NODE")).unwrap();
    let error = host
        .enable_linux_execution(LinuxExecutionConfig {
            cgroup_root: dir.path().join("cgroup"),
            bubblewrap: dir.path().join("bwrap"),
            helper: dir.path().join("helper"),
            crash_at: None,
            probe_request: None,
            fail_launch: false,
        })
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("requires an adapter that admits Linux effects"),
        "{error}"
    );
    assert!(host.runtime_mut().is_none());
}

#[test]
fn open_confined_pi_rejects_busy_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("bridge");
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let Err(error) = Host::open_confined_pi(
        &dir.path().join("mission.sqlite"),
        bridge(&root),
        linux(None),
        "busy-once",
    ) else {
        panic!("busy-once must be refused by the production open");
    };
    assert_eq!(error.category(), "guard_failed", "{error}");
    assert!(
        error
            .to_string()
            .contains("unsupported credential-free Host fixture"),
        "{error}"
    );
}

fn output_text(world: &World) -> Option<String> {
    fs::read_to_string(world.workspace.join("output.txt")).ok()
}
fn effect_ids(value: &Value) -> Vec<String> {
    value["linuxExecutionEffects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|effect| effect["operationId"].as_str().unwrap().to_string())
        .collect()
}
/// `process.marker` is appended (`echo once >>`). A missing file hides a
/// relaunch that creates the first line; a second line is a relaunch.
fn assert_process_not_relaunched(world: &World, stage: &str) {
    let text = fs::read_to_string(world.workspace.join("process.marker")).unwrap_or_else(|_| {
        panic!(
            "{stage}: process.marker is missing; the expected first launch never happened, so a relaunch would look like the original write"
        )
    });
    assert_eq!(
        text, "once\n",
        "{stage}: process marker changed; recovery relaunched the command"
    );
}

#[test]
fn host_sigkill_reconciles_bridge_outbox_and_original_effects() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::sync::mpsc;
    // Proven boundaries recover and replay. Unproven ones stay needs_attention.
    // `recovered == true` means `Host::recover` succeeds and the mission does
    // not land in needs_attention. #148: never repeat a write or relaunch.
    let cases = [
        ("file-write", "bridge-live", true),
        ("file-write", "pi-before-ack", true),
        ("file-write", "prepared", true),
        ("file-write", "receipt", true),
        ("process-hold", "running", false),
        ("process-fast", "result", false),
        ("process-fast", "receipt", true),
    ];
    for (fixture, stage, recovered) in cases {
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
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(line) if line.contains(&format!("AT-{stage}")) => break,
                Ok(_) => {}
                Err(error) => {
                    let _ = worker.kill();
                    let _ = worker.wait();
                    panic!("missing Host barrier {stage}: {error}");
                }
            }
        }
        worker.kill().unwrap();
        worker.wait().unwrap();
        let before = Host::inspect(&world.db(), Some(&world.mission)).unwrap()[0].to_json();
        let original_receipts = world.receipts();
        // `pi-before-ack` is after submit returns and before the Host ack. The
        // tool write may not have run yet, so absence is the pre-write crash
        // and "once" means it already settled. Either way a second write fails.
        let mut write_settled = false;
        if fixture == "file-write" {
            let text = output_text(&world);
            match stage {
                // Killed before the call. The one write happens on recovery.
                "bridge-live" => assert!(text.is_none(), "{stage}: write landed before the call"),
                // Intent committed, workload not released.
                "prepared" => assert!(text.is_none(), "{stage}: unreleased write is present"),
                "pi-before-ack" => match text.as_deref() {
                    None => {}
                    Some("once") => {
                        write_settled = true;
                        fs::write(world.workspace.join("output.txt"), "must not repeat").unwrap();
                    }
                    other => panic!("{stage}: unexpected write {other:?}"),
                },
                // The write already settled. A later "once" would hide a repeat.
                "receipt" => {
                    assert_eq!(
                        text.as_deref(),
                        Some("once"),
                        "{stage}: expected first write"
                    );
                    write_settled = true;
                    fs::write(world.workspace.join("output.txt"), "must not repeat").unwrap();
                }
                other => panic!("unmapped file-write stage {other}"),
            }
        }
        if fixture.starts_with("process-") {
            assert_process_not_relaunched(&world, stage);
        }
        let mut host = world.reopen();
        let outcome = host.recover(&world.mission);
        let snapshot = host.snapshot(&world.mission).unwrap().to_json();
        assert_eq!(
            snapshot["piHost"]["lifecycle"]["recovered"]["proven"], true,
            "{fixture}/{stage}"
        );
        if recovered {
            assert!(
                outcome.is_ok(),
                "{fixture}/{stage} must recover: {outcome:?}"
            );
            until(&mut host, &world.mission, |v| {
                v["piHost"]["observation"]["runtimeIdle"] == true
            });
            let snap = host.snapshot(&world.mission).unwrap();
            assert_ne!(
                snap.phase,
                Phase::NeedsAttention,
                "{fixture}/{stage} recovered into needs_attention"
            );
            assert!(!snap.execution_blocked, "{fixture}/{stage}");
        } else {
            assert!(
                outcome.is_err(),
                "{fixture}/{stage} must stay uncertain: {outcome:?}"
            );
            let snap = host.snapshot(&world.mission).unwrap();
            assert_eq!(snap.phase, Phase::NeedsAttention, "{fixture}/{stage}");
            assert!(snap.execution_blocked, "{fixture}/{stage}");
        }
        if fixture == "file-write" {
            let text = output_text(&world);
            match stage {
                "bridge-live" => assert_eq!(text.as_deref(), Some("once"), "{stage}"),
                "prepared" => assert!(text.is_none(), "{stage}: recovery relaunched the write"),
                "pi-before-ack" if write_settled => {
                    assert_eq!(text.as_deref(), Some("must not repeat"), "{stage}")
                }
                "pi-before-ack" => {
                    assert_eq!(
                        text.as_deref(),
                        Some("once"),
                        "{stage}: expected first write missing"
                    )
                }
                "receipt" => assert_eq!(text.as_deref(), Some("must not repeat"), "{stage}"),
                other => panic!("unmapped file-write stage {other}"),
            }
        }
        if fixture.starts_with("process-") {
            assert_process_not_relaunched(&world, stage);
        }
        let after = host.snapshot(&world.mission).unwrap().to_json();
        let first_write_on_recovery =
            stage == "bridge-live" || (stage == "pi-before-ack" && !write_settled);
        if first_write_on_recovery {
            assert!(
                effect_ids(&before).is_empty(),
                "{stage}: an effect existed before the first write"
            );
            assert_eq!(
                effect_ids(&after).len(),
                1,
                "{stage}: expected the one write"
            );
            fs::write(world.workspace.join("output.txt"), "must not repeat").unwrap();
            host.dispatch_pending(&world.mission).unwrap();
            host.poll_runtime(&world.mission).unwrap();
            assert_eq!(
                output_text(&world).as_deref(),
                Some("must not repeat"),
                "{stage}: recovery wrote the file again"
            );
            assert_eq!(
                effect_ids(&host.snapshot(&world.mission).unwrap().to_json()).len(),
                1
            );
        } else {
            assert_eq!(
                effect_ids(&before),
                effect_ids(&after),
                "{fixture}/{stage}: effect identity changed"
            );
        }
        if stage == "receipt" && fixture == "file-write" {
            assert!(original_receipts[0].1.is_some());
            assert_eq!(original_receipts, world.receipts());
        }
        world.origin();
    }
}

#[test]
fn host_dispatch_crash_worker() {
    let Some(root) = std::env::var_os("SW_HOST_ROOT").map(PathBuf::from) else {
        return;
    };
    let stage = std::env::var("SW_HOST_STAGE").unwrap();
    let mission = std::env::var("SW_HOST_MISSION").unwrap();
    let mut host = Host::open_confined_pi(
        &root.join("mission.sqlite"),
        bridge(&root.join("bridge")),
        linux(Some(&stage)),
        &std::env::var("SW_HOST_FIXTURE").unwrap(),
    )
    .unwrap();
    host.dispatch_pending(&mission).unwrap();
    until(&mut host, &mission, |_| false);
    panic!("Host passed mandatory crash barrier");
}

#[test]
fn host_pause_bypasses_unverified_workspace_and_stops_descendants() {
    let (world, mut host) = World::new("process-hold");
    host.dispatch_pending(&world.mission).unwrap();
    until(&mut host, &world.mission, |v| {
        v["linuxExecutionEffects"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["state"] == "running"))
            && world.workspace.join("process.heartbeat").exists()
    });
    // Stops are delivered without verifying/reusing this intentionally blocked workspace.
    rusqlite::Connection::open(world.db())
        .unwrap()
        .execute("UPDATE workspaces SET verified_generation=NULL", [])
        .unwrap();
    admit(&mut host, &world.mission, CommandBody::Pause);
    host.dispatch_stops(&world.mission).unwrap();
    let snap = host.snapshot(&world.mission).unwrap();
    assert_eq!(snap.phase, Phase::Paused);
    let value = snap.to_json();
    assert_eq!(value["piHost"]["lifecycle"]["termination"]["proven"], true);
    assert_eq!(value["executionBlocked"], false);
    let heartbeat = fs::read(world.workspace.join("process.heartbeat")).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(
        fs::read(world.workspace.join("process.heartbeat")).unwrap(),
        heartbeat
    );
    assert_eq!(
        command_origin(&host, &world.mission, "confirm_stopped"),
        "host_supervisor"
    );
}

#[test]
fn host_finished_confined_session_is_proven_stopped_and_not_relaunched() {
    let (world, mut host) = World::new("answer");
    host.dispatch_pending(&world.mission).unwrap();
    let live = until(&mut host, &world.mission, |v| {
        v["piHost"]["observation"]["runtimeIdle"] == true
    });
    assert_eq!(live["piHost"]["lifecycle"]["phase"], "opened");
    // Terminal without stop delivery: the bridge is still the live generation.
    rusqlite::Connection::open(world.db())
        .unwrap()
        .execute(
            "UPDATE missions SET phase='cancelled' WHERE id=?1",
            [&world.mission],
        )
        .unwrap();
    host.dispatch_pending(&world.mission).unwrap();
    let stopped = host.snapshot(&world.mission).unwrap();
    assert_eq!(stopped.phase, Phase::Cancelled);
    let lifecycle = stopped.to_json()["piHost"]["lifecycle"].clone();
    assert_eq!(lifecycle["phase"], "stopped");
    assert_eq!(lifecycle["termination"]["proven"], true);
    host.poll_runtime(&world.mission).unwrap();
    host.dispatch_pending(&world.mission).unwrap();
    let again = host.snapshot(&world.mission).unwrap().to_json();
    assert_eq!(again["piHost"]["lifecycle"], lifecycle);
    assert_eq!(again["phase"], "cancelled");
}

#[test]
fn host_hung_extension_stop_recovers_inert_and_confirms_only_after_proof() {
    let (world, mut host) = World::new("ignore-abort");
    host.dispatch_pending(&world.mission).unwrap();
    until(&mut host, &world.mission, |v| {
        v["piHost"]["observation"]["liveTaskCount"]
            .as_u64()
            .is_some_and(|n| n > 0)
    });
    std::thread::sleep(Duration::from_millis(200));
    admit(&mut host, &world.mission, CommandBody::Cancel);
    let result = host.dispatch_stops(&world.mission);
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("cancellation_timeout")
    );
    let before = host.snapshot(&world.mission).unwrap();
    assert_eq!(before.phase, Phase::Cancelling);
    assert_eq!(
        before.to_json()["piHost"]["lifecycle"]["termination"]["proven"],
        true
    );
    drop(host);
    let mut host = world.reopen();
    host.dispatch_stops(&world.mission).unwrap();
    let after = host.snapshot(&world.mission).unwrap();
    assert_eq!(after.phase, Phase::Cancelled);
    assert_eq!(
        after.to_json()["piHost"]["lifecycle"]["recovered"]["proven"],
        true
    );
}

#[test]
fn host_rejects_stale_and_foreign_effect_bindings_without_mutation() {
    use switchyard_core::{PiEffectOutcome, RuntimeBinding};
    let (world, host) = World::new("file-write");
    let snapshot = host.snapshot(&world.mission).unwrap();
    let old = RuntimeBinding {
        mission_id: world.mission.clone(),
        attempt_id: snapshot.attempt_id.clone(),
        session_id: snapshot.session_id.clone(),
        generation: host.generation(),
    };
    drop(host);
    let mut host = world.reopen();
    assert!(host.accept_runtime_binding(&old, &world.mission).is_err());
    let mut foreign = old.clone();
    foreign.generation = host.generation();
    foreign.session_id.push_str("-foreign");
    for binding in [old, foreign] {
        assert_eq!(
            host.execute_pi_linux_write(&binding, &json!({}), 0),
            PiEffectOutcome::Rejected
        );
        assert_eq!(
            host.execute_pi_linux_process(&binding, &json!({}), 0),
            PiEffectOutcome::Rejected
        );
    }
    assert!(
        host.snapshot(&world.mission)
            .unwrap()
            .linux_execution_effects
            .is_empty()
    );
    assert!(!world.workspace.join("output.txt").exists());
    world.origin();
}

#[test]
fn host_driven_bridge_denies_files_sockets_and_child_processes() {
    use std::net::{TcpListener, TcpStream};
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let _positive = TcpStream::connect(tcp.local_addr().unwrap()).unwrap();
    let mut unix_positive = None;
    let (world, mut host) = World::configured("answer", |root, config| {
        unix_positive =
            Some(std::os::unix::net::UnixListener::bind(root.join("host.sock")).unwrap());
        let _control = std::os::unix::net::UnixStream::connect(root.join("host.sock")).unwrap();
        // Reuse the B1 negative probes as a trusted test-only entry point in the
        // Host's actual bridge. The wrapper only adds read-only probe/spec mounts;
        // every production namespace, resource limit and seccomp option remains.
        // B4 keeps its owner lock outside /state, so the old B1 lock-mount checks
        // do not apply. Its actual Host lock is instead a protected absent path.
        let probe = include_str!("../bridge/probe.mjs")
            .lines()
            .filter(|line| !line.starts_with("denied('owner lock"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(root.join("probe.mjs"), probe).unwrap();
        fs::write(root.join("case.json"), json!({
            "protected":[root.join("mission.sqlite"), root.join("mission.sqlite.owner.lock"), root.join("repo/README.md")],
            "port":tcp.local_addr().unwrap().port(), "socket":root.join("host.sock"),
        }).to_string()).unwrap();
        let original = config.launcher.clone();
        let wrapper = root.join("probe-launcher");
        // Test-created paths have no shell metacharacters; argv is otherwise
        // forwarded as an array, never joined or evaluated as shell source.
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
    args+=(--ro-bind '{root}/probe.mjs' /probe.mjs --ro-bind '{root}/case.json' /case.json)
  fi
  if [[ "$arg" == /runtime/test/bridge-child.ts && "$previous" == --experimental-strip-types ]]; then
    args+=(/probe.mjs)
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
    });
    host.dispatch_pending(&world.mission).unwrap();
    until(&mut host, &world.mission, |v| {
        v["piHost"]["observation"]["runtimeIdle"] == true
    });
    let session = fs::read_dir(world.dir.path().join("bridge"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("session-")
        })
        .unwrap();
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let mut report_bytes = Vec::new();
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(0o400000)
        .open(session.join("state/probe.json"))
        .unwrap()
        .read_to_end(&mut report_bytes)
        .unwrap();
    let report: Vec<String> = serde_json::from_slice(&report_bytes).unwrap();
    for required in [
        "existing Node executable cannot spawn",
        "host TCP denied",
        "host Unix socket denied",
        "loopback listener denied",
        "worker works and inherits subprocess denial",
    ] {
        assert!(
            report.iter().any(|line| line == required),
            "missing {required}: {report:?}"
        );
    }
    assert!(
        report
            .iter()
            .filter(|line| line.starts_with("read "))
            .count()
            >= 3
    );
    assert!(
        report
            .iter()
            .filter(|line| line.starts_with("write "))
            .count()
            >= 3
    );
    world.origin();
}

#[test]
fn host_stop_reconciles_lost_work_ack_before_closing_bridge() {
    let (world, mut host) = World::new("file-write");
    host.dispatch_pending(&world.mission).unwrap();
    until(&mut host, &world.mission, |v| {
        v["piHost"]["observation"]["runtimeIdle"] == true
    });
    let conn = rusqlite::Connection::open(world.db()).unwrap();
    let (id, receipt): (String, String) = conn
        .query_row(
            "SELECT id,runtime_receipt_json FROM commands WHERE kind='approve_plan'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    conn.execute(
        "UPDATE commands SET state='pending',runtime_receipt_json=NULL WHERE id=?1",
        [&id],
    )
    .unwrap();
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_stops(&world.mission).unwrap();
    let after: (String, String) = conn
        .query_row(
            "SELECT state,runtime_receipt_json FROM commands WHERE id=?1",
            [&id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(after, ("acknowledged".into(), receipt));
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelled
    );
    assert_eq!(
        fs::read_to_string(world.workspace.join("output.txt")).unwrap(),
        "once"
    );
}

/// Makes the checkout's source tree unreadable for the duration of the test.
struct HiddenCheckout {
    path: PathBuf,
    mode: u32,
}

impl HiddenCheckout {
    fn new(path: &Path) -> Self {
        let mode = fs::metadata(path).unwrap().permissions().mode() & 0o7777;
        let hidden = Self {
            path: path.to_path_buf(),
            mode,
        };
        fs::set_permissions(&hidden.path, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(
            fs::read_dir(&hidden.path).is_err(),
            "checkout runtime must be unreadable"
        );
        hidden
    }
}

impl Drop for HiddenCheckout {
    fn drop(&mut self) {
        fs::set_permissions(&self.path, fs::Permissions::from_mode(self.mode)).unwrap();
    }
}

#[test]
fn confined_host_runs_from_relocated_runtime_outside_checkout() {
    let runtime = env_path("SWITCHYARD_PI_RUNTIME");
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/pi-source")
        .canonicalize()
        .unwrap();
    assert!(runtime.is_absolute());
    assert!(
        !runtime.starts_with(&checkout),
        "relocated runtime {} must sit outside {}",
        runtime.display(),
        checkout.display()
    );
    let _hidden = HiddenCheckout::new(&checkout);
    {
        let (world, mut host) = World::new("answer");
        assert_eq!(host.dispatch_pending(&world.mission).unwrap(), 1);
        let done = until(&mut host, &world.mission, |value| {
            value["piHost"]["observation"]["runtimeIdle"] == true
        });
        assert_eq!(
            done["piHost"]["lifecycle"]["configuration"]["runtimeRoot"]["path"].as_str(),
            runtime.to_str()
        );
        assert!(
            done["piHost"]["lifecycle"]["configuration"]["runtimeRoot"]["digest"]
                .as_str()
                .is_some_and(|digest| digest.starts_with("sha256:")),
            "{done}"
        );
        assert!(fs::read_dir(&checkout).is_err());
    }
    {
        let (world, mut host) = World::new("process-hold");
        host.dispatch_pending(&world.mission).unwrap();
        until(&mut host, &world.mission, |value| {
            value["linuxExecutionEffects"]
                .as_array()
                .is_some_and(|effects| effects.iter().any(|effect| effect["state"] == "running"))
                && world.workspace.join("process.heartbeat").exists()
        });
        admit(&mut host, &world.mission, CommandBody::Cancel);
        host.dispatch_stops(&world.mission).unwrap();
        let snap = host.snapshot(&world.mission).unwrap();
        assert_eq!(snap.phase, Phase::Cancelled);
        let value = snap.to_json();
        assert_eq!(value["piHost"]["lifecycle"]["termination"]["proven"], true);
        assert_eq!(
            value["piHost"]["lifecycle"]["configuration"]["runtimeRoot"]["path"].as_str(),
            runtime.to_str()
        );
        assert!(fs::read_dir(&checkout).is_err());
    }
}
