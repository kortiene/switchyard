//! Which reason a reopen records for the turn a dead generation left open.
//!
//! These run without a bridge, a cgroup or a Pi node. The Linux rows are
//! written by the store's own transitions on a FakeRuntime ledger, the host
//! is dropped and reopened as the next generation, and the decision is then
//! made from those rows. What needs the confined backend is not asserted
//! here: the reconcile that settles a never-released intent as
//! `not_applied`, the quarantine to `uncertain`, and the cgroup proofs. The
//! `pi_host_dispatch` suite covers those against real crashes.
use std::path::{Path, PathBuf};

use super::*;
use crate::CreateMission;
use crate::domain::EffectProof;
use crate::execution::RuntimeNotification;
use crate::linux_execution::{
    BUBBLEWRAP_BACKEND, LinuxExecutionRequest, LinuxExecutionView, LinuxOperation,
};

/// How far the dead generation got with one tool before it was killed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Window {
    /// Intent committed. No GO marker.
    Prepared,
    /// GO marker committed. No entry reported.
    Released,
    Entered,
    Running,
    /// The original result is stored and the row is not completed yet.
    ReceiptKept,
    Completed,
    /// Proved never released.
    NotApplied,
    /// Released, and the live supervisor reported that nothing entered.
    LaunchNotApplied,
    /// Never released, and quarantined by an earlier pass.
    QuarantinedUnreleased,
}

const ALL_WINDOWS: [Window; 9] = [
    Window::Prepared,
    Window::Released,
    Window::Entered,
    Window::Running,
    Window::ReceiptKept,
    Window::Completed,
    Window::NotApplied,
    Window::LaunchNotApplied,
    Window::QuarantinedUnreleased,
];

struct Ledger {
    _dir: tempfile::TempDir,
    db: PathBuf,
    mission: String,
    /// The generation that wrote the row and then died.
    dead_generation: u64,
    operation: String,
}

fn git(repo: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn admit(host: &mut Host, mission: &str, body: CommandBody) -> Result<AdmitResult> {
    let revision = host.snapshot(mission).unwrap().revision;
    host.admit(AdmitRequest {
        command_id: None,
        mission_id: mission.into(),
        attempt_id: None,
        expected_revision: revision,
        actor: "operator".into(),
        origin: CommandOrigin::Operator,
        body,
    })
}

/// An implementing mission with a ready workspace, on FakeRuntime.
fn implementing_host(dir: &Path) -> (Host, RuntimeBinding) {
    let repo = dir.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "--initial-branch=main"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["commit", "--allow-empty", "-m", "base"]);
    let mut host = Host::open(&dir.join("mission.sqlite")).unwrap();
    let created = host
        .create_mission(CreateMission {
            repo,
            issue_number: 218,
            issue_title: "dead generation turn".into(),
            objective: "name the open turn".into(),
            acceptance: "one reason per ledger state".into(),
            actor: "operator".into(),
            max_repairs: 1,
            max_plan_revisions: 1,
        })
        .unwrap();
    let workspaces = dir.join("workspaces");
    std::fs::create_dir(&workspaces).unwrap();
    host.prepare_workspace(&created.mission_id, &created.attempt_id, &workspaces)
        .unwrap();
    admit(&mut host, &created.mission_id, CommandBody::StartPlanning).unwrap();
    host.dispatch_pending(&created.mission_id).unwrap();
    host.apply_notification(
        &created.mission_id,
        RuntimeNotification::PlanCompleted {
            plan: "plan".into(),
            quiescent: true,
        },
    )
    .unwrap();
    let digest = host
        .snapshot(&created.mission_id)
        .unwrap()
        .plan_digest
        .unwrap();
    admit(
        &mut host,
        &created.mission_id,
        CommandBody::ApprovePlan {
            plan_digest: digest,
        },
    )
    .unwrap();
    let mission = host.store.load_mission(&created.mission_id).unwrap();
    assert_eq!(mission.phase, Phase::Implementing);
    let binding = host.binding(&mission);
    (host, binding)
}

fn start_request(binding: &RuntimeBinding, key: &str) -> LinuxExecutionRequest {
    let operation = LinuxOperation::ExecStart {
        argv: vec!["/bin/true".into()],
    };
    LinuxExecutionRequest {
        binding: binding.clone(),
        tool_task_id: "start".into(),
        effect_key: key.into(),
        capability_scope: operation.scope().into(),
        deadline_ms: crate::domain::now_ms() + 5_000,
        operation,
    }
}

fn empty_leaf() -> Value {
    json!({"proven": true, "reason": "populated 0", "populated": 0})
}

/// Take one tool as far as `window` with the transitions the launch itself
/// commits. No row is written by hand.
fn record(host: &mut Host, request: &LinuxExecutionRequest, window: Window) {
    let receipt = json!({
        "operationId": request.operation_id().unwrap(),
        "payloadHash": request.payload_hash().unwrap(),
        "simulated": false,
        "backend": BUBBLEWRAP_BACKEND,
        "disposition": "exited",
        "result": {"disposition": "exited"},
    });
    let id = request.operation_id().unwrap();
    let store = &mut host.store;
    store.prepare_linux(request, None).unwrap();
    match window {
        Window::Prepared => {}
        Window::Released => store.mark_linux_released(request, 1, "1").unwrap(),
        Window::Entered => {
            store.mark_linux_released(request, 1, "1").unwrap();
            store.mark_linux_entered(request, 1, "1").unwrap();
        }
        Window::Running => {
            store.mark_linux_released(request, 1, "1").unwrap();
            store.mark_linux_entered(request, 1, "1").unwrap();
            store.mark_linux_running(request).unwrap();
        }
        Window::ReceiptKept => {
            store.mark_linux_released(request, 1, "1").unwrap();
            store.mark_linux_entered(request, 1, "1").unwrap();
            store.save_linux_receipt(request, &receipt).unwrap();
        }
        Window::Completed => {
            store.mark_linux_released(request, 1, "1").unwrap();
            store.mark_linux_entered(request, 1, "1").unwrap();
            store
                .complete_linux(request, &receipt, &empty_leaf())
                .unwrap();
        }
        Window::NotApplied => store.linux_not_applied(request, &empty_leaf()).unwrap(),
        Window::LaunchNotApplied => {
            store.mark_linux_released(request, 1, "1").unwrap();
            store
                .linux_launch_not_applied(request, &empty_leaf())
                .unwrap();
        }
        Window::QuarantinedUnreleased => store.quarantine_linux(&id).unwrap(),
    }
}

/// One mission whose only tool reached `window` before its host died.
fn ledger_at(window: Window) -> Ledger {
    let dir = tempfile::tempdir().unwrap();
    let (mut host, binding) = implementing_host(dir.path());
    let request = start_request(&binding, "tool");
    record(&mut host, &request, window);
    drop(host);
    Ledger {
        db: dir.path().join("mission.sqlite"),
        _dir: dir,
        mission: binding.mission_id,
        dead_generation: binding.generation,
        operation: request.operation_id().unwrap(),
    }
}

impl Ledger {
    /// The next owner generation. The one that wrote the row is gone.
    fn reopen(&self) -> Host {
        let host = Host::open(&self.db).unwrap();
        assert_eq!(host.generation(), self.dead_generation + 1);
        host
    }

    fn views(&self, host: &Host) -> Vec<LinuxExecutionView> {
        host.store.linux_views(&self.mission).unwrap()
    }

    fn view(&self, host: &Host) -> LinuxExecutionView {
        self.views(host)
            .into_iter()
            .find(|view| view.operation_id == self.operation)
            .unwrap()
    }

    /// Every `detect_uncertainty` fact: origin, state, payload body, receipt.
    fn uncertainty_facts(&self) -> Vec<(String, String, Value, Option<Value>)> {
        let conn = rusqlite::Connection::open(&self.db).unwrap();
        let mut statement = conn
            .prepare(
                "SELECT origin, state, payload_canonical, runtime_receipt_json FROM commands
                 WHERE mission_id=?1 AND kind='detect_uncertainty' ORDER BY seq",
            )
            .unwrap();
        statement
            .query_map([&self.mission], |row| {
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
}

/// What the stored row of each window looks like, so a wrong fixture does
/// not pass for a wrong reason.
#[test]
fn confined_pi_dead_turn_windows_are_the_rows_the_launch_commits() {
    let expected = [
        (Window::Prepared, "prepared", Some(false), false, false),
        (Window::Released, "prepared", Some(true), false, false),
        (Window::Entered, "entered", Some(true), true, false),
        (Window::Running, "running", Some(true), true, false),
        (Window::ReceiptKept, "entered", Some(true), true, true),
        (Window::Completed, "completed", Some(true), true, true),
        (Window::NotApplied, "not_applied", Some(false), false, false),
        (
            Window::LaunchNotApplied,
            "not_applied",
            Some(true),
            false,
            false,
        ),
        (
            Window::QuarantinedUnreleased,
            "uncertain",
            Some(false),
            false,
            false,
        ),
    ];
    assert_eq!(expected.len(), ALL_WINDOWS.len());
    for (window, state, released, entered, receipt) in expected {
        let ledger = ledger_at(window);
        let host = ledger.reopen();
        let view = ledger.view(&host);
        assert_eq!(
            (
                view.state.as_str(),
                view.released,
                view.entered,
                view.receipt_retained
            ),
            (state, released, entered, receipt),
            "{window:?}"
        );
        assert_eq!(view.started_generation, ledger.dead_generation);
        assert!(!view.superseded);
    }
}

/// The decision for every window, with and without a model endpoint. It
/// reads nothing but the stored rows.
///
/// A tool that was released counts from the GO marker on, whether or not
/// its entry was reported: the host cannot tell the two apart once it is
/// dead. Only a row with no GO marker, a kept receipt or a settled outcome
/// leaves the turn free to be replayed.
#[test]
fn confined_pi_dead_turn_decision_is_a_function_of_the_stored_rows() {
    // (window, unsettled without an endpoint, unsettled with one)
    let table = [
        (Window::Prepared, false, true),
        (Window::Released, true, true),
        (Window::Entered, true, true),
        (Window::Running, true, true),
        (Window::ReceiptKept, false, false),
        (Window::Completed, false, false),
        (Window::NotApplied, false, true),
        (Window::LaunchNotApplied, false, true),
        (Window::QuarantinedUnreleased, true, true),
    ];
    assert_eq!(table.len(), ALL_WINDOWS.len());
    for (window, plain, endpoint) in table {
        let ledger = ledger_at(window);
        let host = ledger.reopen();
        let views = ledger.views(&host);
        let dead = ledger.dead_generation;
        assert_eq!(
            dead_generation_turn_unsettled(&views, false, dead),
            plain,
            "{window:?} without an endpoint"
        );
        assert_eq!(
            dead_generation_turn_unsettled(&views, true, dead),
            endpoint,
            "{window:?} with an endpoint"
        );
        // Asked again, the same rows give the same answer.
        assert_eq!(
            dead_generation_turn_unsettled(&views, false, dead),
            plain,
            "{window:?} asked twice"
        );
    }
    // No tool at all: only an endpoint mission has a turn to protect.
    assert!(!dead_generation_turn_unsettled(&[], false, 3));
    assert!(dead_generation_turn_unsettled(&[], true, 3));
}

/// The two sides of the release boundary differ, and the two sides of the
/// entry report do not. The second half is what used to depend on timing.
#[test]
fn confined_pi_dead_turn_release_is_the_boundary_and_entry_is_not() {
    let unsettled = |window| {
        let ledger = ledger_at(window);
        let host = ledger.reopen();
        dead_generation_turn_unsettled(&ledger.views(&host), false, ledger.dead_generation)
    };
    assert!(
        !unsettled(Window::Prepared),
        "an intent with no GO marker is not a stuck tool"
    );
    assert_eq!(
        unsettled(Window::Released),
        unsettled(Window::Entered),
        "released and entered are one durable condition: released, no receipt"
    );
    assert!(unsettled(Window::Released));
}

/// A superseded row is not a stuck tool, released or not. The supersession
/// is its own audited decision and the outcome stays unknown there.
#[test]
fn confined_pi_dead_turn_ignores_a_superseded_released_row() {
    let ledger = ledger_at(Window::Released);
    let host = ledger.reopen();
    let inserted = rusqlite::Connection::open(&ledger.db)
        .unwrap()
        .execute(
            "INSERT INTO execution_supersessions(
                command_id, operation_id, journal, abandonment_command_id,
                request_hash, audit_json
             ) VALUES ('supersede-tool', ?1, 'linux', 'abandon-tool', 'sha256:supersede', '{}')",
            [&ledger.operation],
        )
        .unwrap();
    assert_eq!(inserted, 1);
    let views = ledger.views(&host);
    assert!(views[0].superseded);
    assert!(!dead_generation_turn_unsettled(
        &views,
        false,
        ledger.dead_generation
    ));
}

/// An endpoint mission replays only when the generation that died kept a
/// receipt itself. A receipt from an older generation does not count.
#[test]
fn confined_pi_dead_turn_endpoint_needs_the_dead_generations_own_receipt() {
    let ledger = ledger_at(Window::Completed);
    let host = ledger.reopen();
    let views = ledger.views(&host);
    let dead = ledger.dead_generation;
    assert!(!dead_generation_turn_unsettled(&views, true, dead));
    assert!(dead_generation_turn_unsettled(&views, true, dead + 1));
    assert!(!dead_generation_turn_unsettled(&views, false, dead + 1));
}

fn assert_unsettled_turn_recorded(ledger: &Ledger, host: &Host, turn: &str, label: &str) {
    let attention = host.snapshot(&ledger.mission).unwrap();
    assert_eq!(attention.phase, Phase::NeedsAttention, "{label}");
    assert_eq!(
        attention.attention_reason.as_deref(),
        Some("unsettled_turn"),
        "{label}"
    );
    assert_eq!(attention.prior_phase, Some(Phase::Implementing), "{label}");
    assert_eq!(
        attention.permitted_recovery_target,
        Some(Phase::Implementing),
        "{label}"
    );
    assert!(attention.execution_blocked, "{label}");
    assert_eq!(
        ledger.uncertainty_facts(),
        vec![(
            "host_supervisor".to_string(),
            "reconciled".to_string(),
            json!({"reason": "unsettled_turn", "contentDigest": null}),
            Some(json!({"unsettledTurn": turn})),
        )],
        "{label}"
    );
}

/// The failure seen on main, in the order `recover` runs the two steps: the
/// open's check of the turn, then the reconcile. The ledger is the one the
/// failed run left: a start released by the dead generation, no entry
/// report, no receipt. That run recorded `execution_uncertain`.
#[test]
fn confined_pi_dead_turn_released_without_entry_recovers_as_unsettled_turn() {
    let ledger = ledger_at(Window::Released);
    let mut host = ledger.reopen();
    let view = ledger.view(&host);
    assert_eq!(
        (
            view.state.as_str(),
            view.released,
            view.entered,
            view.receipt_retained
        ),
        ("prepared", Some(true), false, false)
    );
    host.record_dead_generation_turn(
        &ledger.mission,
        "pi.live.run",
        false,
        ledger.dead_generation,
    )
    .unwrap();
    host.reconcile_execution_for_recover(&ledger.mission)
        .unwrap();
    let attention = host.snapshot(&ledger.mission).unwrap();
    assert_eq!(attention.phase, Phase::NeedsAttention);
    assert_eq!(
        attention.attention_reason.as_deref(),
        Some("unsettled_turn")
    );
}

/// The same case in full. A tool was released and its entry never reached
/// the host. With `pi.live.run` open that is `unsettled_turn`, recorded at
/// the open, before the reconcile. The reconcile used to get there first
/// and record `execution_uncertain`, because a released row is still
/// `prepared` and the open only looked at `entered`, `running` and
/// `uncertain`.
#[test]
fn confined_pi_dead_turn_released_without_entry_is_unsettled_before_the_reconcile() {
    let ledger = ledger_at(Window::Released);
    let mut host = ledger.reopen();
    let before = host.snapshot(&ledger.mission).unwrap();
    assert_eq!(before.phase, Phase::Implementing);
    let unsettled = host
        .record_dead_generation_turn(
            &ledger.mission,
            "pi.live.run",
            false,
            ledger.dead_generation,
        )
        .unwrap();
    assert!(unsettled, "a released tool with no receipt is a stuck tool");
    assert_unsettled_turn_recorded(&ledger, &host, "pi.live.run", "at the open");
    let attention = host.snapshot(&ledger.mission).unwrap();
    assert_eq!(attention.revision, before.revision + 1);
    assert_eq!(
        attention.content_digest, before.content_digest,
        "the turn evidence replaced the content digest"
    );

    // What `recover` runs next. It finds the same row and must neither
    // replace the reason nor add a second fact, and the row keeps blocking.
    host.reconcile_execution_for_recover(&ledger.mission)
        .unwrap();
    assert_unsettled_turn_recorded(&ledger, &host, "pi.live.run", "after the reconcile");
    let after = host.snapshot(&ledger.mission).unwrap();
    assert_eq!(after.revision, attention.revision);
    let view = ledger.view(&host);
    assert_eq!(view.released, Some(true));
    assert!(!view.entered && !view.receipt_retained && !view.superseded);
    // This host has no Linux backend, so the reconcile cannot prove the leaf
    // and leaves the row as it is. With the backend it quarantines the row
    // to `uncertain`, which `pi_host_dispatch::sigkill_windows` asserts.
    assert_eq!(
        view.state, "prepared",
        "the released row was settled without proof"
    );
    assert!(host.store.linux_execution_blocked(&ledger.mission).unwrap());

    // Neither reason lets the attempt back to work over that row.
    let error = admit(
        &mut host,
        &ledger.mission,
        CommandBody::ExplicitRecovery {
            expected_target: Phase::Implementing,
            ownership_proven: true,
            effects: EffectProof::Reconciled,
        },
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("unresolved effects block recovery"),
        "{error}"
    );
    assert_eq!(
        host.snapshot(&ledger.mission).unwrap().revision,
        after.revision
    );

    // A later owner generation sees the same record and adds nothing.
    drop(host);
    let mut host = Host::open(&ledger.db).unwrap();
    host.reconcile_execution_for_recover(&ledger.mission)
        .unwrap();
    assert_unsettled_turn_recorded(&ledger, &host, "pi.live.run", "in the next generation");
    assert_eq!(
        host.snapshot(&ledger.mission).unwrap().revision,
        after.revision
    );
}

/// The same crash a moment later: the entry was reported. The record is the
/// same, fact for fact, as in the released case.
#[test]
fn confined_pi_dead_turn_entered_or_running_is_unsettled_before_the_reconcile() {
    for window in [Window::Entered, Window::Running] {
        let ledger = ledger_at(window);
        let mut host = ledger.reopen();
        let unsettled = host
            .record_dead_generation_turn(&ledger.mission, "task-7", false, ledger.dead_generation)
            .unwrap();
        assert!(unsettled, "{window:?}");
        assert_unsettled_turn_recorded(&ledger, &host, "task-7", "at the open");
        let revision = host.snapshot(&ledger.mission).unwrap().revision;
        host.reconcile_execution_for_recover(&ledger.mission)
            .unwrap();
        assert_unsettled_turn_recorded(&ledger, &host, "task-7", "after the reconcile");
        assert_eq!(host.snapshot(&ledger.mission).unwrap().revision, revision);
        let view = ledger.view(&host);
        assert!(view.entered && !view.receipt_retained, "{window:?}");
        assert!(host.store.linux_execution_blocked(&ledger.mission).unwrap());
    }
}

/// Before the release. The open records nothing about the turn, on a
/// mission with no endpoint: no GO marker means the tool cannot have run.
/// The confined reconcile then proves that leaf empty and settles the row
/// `not_applied`, and the turn is replayed. That part needs the cgroup
/// backend and is asserted in `pi_host_dispatch`.
#[test]
fn confined_pi_dead_turn_never_released_records_nothing_at_the_open() {
    let ledger = ledger_at(Window::Prepared);
    let mut host = ledger.reopen();
    let before = host.snapshot(&ledger.mission).unwrap();
    let unsettled = host
        .record_dead_generation_turn(
            &ledger.mission,
            "pi.live.run",
            false,
            ledger.dead_generation,
        )
        .unwrap();
    assert!(!unsettled);
    let after = host.snapshot(&ledger.mission).unwrap();
    assert_eq!(after.phase, Phase::Implementing);
    assert_eq!(after.revision, before.revision);
    assert!(after.attention_reason.is_none());
    assert!(ledger.uncertainty_facts().is_empty());
    let view = ledger.view(&host);
    assert_eq!(
        (view.state.as_str(), view.released, view.entered),
        ("prepared", Some(false), false)
    );
}

/// A kept receipt is not a stuck tool either, so the turn can be replayed
/// to that receipt.
#[test]
fn confined_pi_dead_turn_with_a_kept_receipt_records_nothing_at_the_open() {
    for window in [Window::ReceiptKept, Window::Completed] {
        let ledger = ledger_at(window);
        let mut host = ledger.reopen();
        let before = host.snapshot(&ledger.mission).unwrap();
        let unsettled = host
            .record_dead_generation_turn(&ledger.mission, "task-7", false, ledger.dead_generation)
            .unwrap();
        assert!(!unsettled, "{window:?}");
        let after = host.snapshot(&ledger.mission).unwrap();
        assert_eq!(after.phase, Phase::Implementing, "{window:?}");
        assert_eq!(after.revision, before.revision, "{window:?}");
        assert!(ledger.uncertainty_facts().is_empty(), "{window:?}");
    }
}

/// The other reason, and when it is the right one. No turn was left open,
/// so the open has nothing to record, and the reconcile reports the
/// released row on its own as `execution_uncertain`, with no receipt.
/// `unsettled_turn` is not recorded just because a tool is orphaned.
#[test]
fn confined_pi_released_row_with_no_open_turn_is_execution_uncertain() {
    let ledger = ledger_at(Window::Released);
    let mut host = ledger.reopen();
    // The bridge reported no `pi.live.run`, so the open decided nothing.
    host.reconcile_execution_for_recover(&ledger.mission)
        .unwrap();
    let attention = host.snapshot(&ledger.mission).unwrap();
    assert_eq!(attention.phase, Phase::NeedsAttention);
    assert_eq!(
        attention.attention_reason.as_deref(),
        Some("execution_uncertain")
    );
    assert_eq!(
        attention.permitted_recovery_target,
        Some(Phase::Implementing)
    );
    assert!(attention.execution_blocked);
    let facts = ledger.uncertainty_facts();
    assert_eq!(facts.len(), 1, "{facts:?}");
    assert_eq!(
        facts[0].2,
        json!({"reason": "execution_uncertain", "contentDigest": null})
    );
    assert_eq!(facts[0].3, None, "this fact carries no turn evidence");

    // Once a reason is recorded, a later report of the turn does not
    // replace it. The first durable fact stands.
    let recorded = host
        .record_dead_generation_turn(
            &ledger.mission,
            "pi.live.run",
            false,
            ledger.dead_generation,
        )
        .unwrap();
    assert!(recorded, "the decision is unchanged by the mission phase");
    assert_eq!(
        host.snapshot(&ledger.mission).unwrap().revision,
        attention.revision
    );
    assert_eq!(ledger.uncertainty_facts().len(), 1);
}
