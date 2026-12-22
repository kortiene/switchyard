//! A cancel is local (#218): it reaches `cancelled` with no name lookup, no
//! network connection, no datagram and no open of a credential file.
//!
//! These tests run the real `switchyard` command against a real ledger on
//! any Linux host, and assert on the record of what it opened and where it
//! connected (`support/locality.rs`). The ledger and the repository are in
//! the state directory of the planted home, so the rule a cancel is held to
//! is: nothing in that home but its state directory, nothing planted, and
//! nothing else outside the system trees. The temporary directory is not
//! allowed either.
//!
//! The runtime is the default `FakeRuntime`, so they cover what every
//! cancel shares: the argument checks, the admission, the stop dispatch and
//! `confirm_cancelled`. They do not cover the stop path of the confined
//! runtime: opening a bridge to deliver the abort, stopping it and proving
//! its cgroup empty. That path needs the confined host. It is observed the
//! same way in `cli_confined`
//! (`cli_cancel_with_the_forwarder_gone_is_local` and
//! `cli_ctrl_c_mid_turn_cancels_locally`), which runs on x86_64 only.
//!
//! Every assertion on the record is that something is absent from it. So
//! each test also holds the record to be there: it says how many commands it
//! observed, the observers require each of them in the record from the
//! library's start in the process to the process's exit, a command that
//! reaches the ledger must have the open of that ledger in its record, and
//! the record of each observed command must name the arguments the test ran
//! it with. A command that ran unobserved, a record of another command, or a
//! record that was cut, fails the test.
//!
//! What the observers cannot see is listed in `support/locality.rs`. In
//! short: the record is of calls made through the C library, by the host
//! process and by any descendant that inherits its environment, and the
//! planted tree is watched for every process. The record is judged when the
//! command has exited: what a descendant it left running does later is not
//! judged. And a descendant started without the variable that names the
//! record is not in it.

#![cfg(target_os = "linux")]

#[path = "support/locality.rs"]
mod locality;

use std::path::Path;
use std::process::Command;

use locality::Observers;
use serde_json::Value;

/// What selects and configures the confined runtime. A test here must see
/// the same refusal whether or not the runner has them set.
const CONFINED_ENV: [&str; 8] = [
    "SWITCHYARD_PI_RUNTIME",
    "SWITCHYARD_BWRAP",
    "SWITCHYARD_CGROUP_ROOT",
    "SWITCHYARD_PI_NODE",
    "SWITCHYARD_BRIDGE_LAUNCHER",
    "SWITCHYARD_BRIDGE_POLICY",
    "SWITCHYARD_EXECUTION_HELPER",
    "SWITCHYARD_CONFINED_FIXTURE",
];

fn init_repo(repo: &Path) {
    let git = |args: &[&str]| {
        let output = Command::new("git")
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
    };
    std::fs::create_dir_all(repo).unwrap();
    git(&["init", "--initial-branch=main"]);
    git(&["config", "user.email", "switchyard@example.com"]);
    git(&["config", "user.name", "Switchyard"]);
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-m", "init"]);
}

/// Run `switchyard`, observed when `observers` is given.
fn switchyard(observers: Option<&Observers>, args: &[&str]) -> (i32, Value, Value) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_switchyard"));
    command.args(args);
    for name in CONFINED_ENV {
        command.env_remove(name);
    }
    if let Some(observers) = observers {
        observers.attach(&mut command);
    }
    let output = command.output().unwrap();
    if let Some(observers) = observers {
        // The record is of this command and of no other.
        observers.assert_ran(&command);
    }
    let stdout = serde_json::from_slice::<Value>(&output.stdout).unwrap_or(Value::Null);
    let stderr = serde_json::from_slice::<Value>(&output.stderr).unwrap_or(Value::Null);
    (output.status.code().unwrap_or(1), stdout, stderr)
}

/// A mission on the default runtime, created unobserved in a directory of
/// its own under `state`. `admit` is a command admitted with the create and
/// not sent, so the cancel finds work that was never delivered.
struct Mission {
    _tmp: tempfile::TempDir,
    db: String,
    id: String,
    revision: String,
}

fn mission(state: &Path, admit: Option<&str>) -> Mission {
    let tmp = tempfile::tempdir_in(state).unwrap();
    let repo = tmp.path().join("repo");
    let db = tmp.path().join("mission.sqlite");
    init_repo(&repo);
    let db = db.to_str().unwrap().to_owned();
    let mut args = vec![
        "mission",
        "create",
        "--db",
        db.as_str(),
        "--repo",
        repo.to_str().unwrap(),
        "--issue",
        "218",
        "--objective",
        "cancel without leaving the machine",
        "--acceptance",
        "no lookup, no connection, no key file",
    ];
    if let Some(admit) = admit {
        args.extend(["--admit", admit, "--persist-only"]);
    }
    let (code, created, error) = switchyard(None, &args);
    assert_eq!(code, 0, "{error}");
    Mission {
        id: created["mission"]["missionId"].as_str().unwrap().to_owned(),
        revision: created["mission"]["revision"].as_u64().unwrap().to_string(),
        db,
        _tmp: tmp,
    }
}

fn phase(mission: &Mission) -> String {
    let (code, status, error) = switchyard(
        None,
        &[
            "mission",
            "status",
            "--db",
            &mission.db,
            "--mission",
            &mission.id,
        ],
    );
    assert_eq!(code, 0, "{error}");
    status["missions"][0]["phase"].as_str().unwrap().to_owned()
}

/// `cancel`, then `confirm_cancelled`, both observed. Each must have opened
/// the mission's ledger: a record with that open is a record of the command
/// at work.
fn cancel_to_cancelled(mission: &Mission, observers: &Observers) {
    let (code, cancelling, error) = switchyard(
        Some(observers),
        &[
            "mission",
            "command",
            "--db",
            &mission.db,
            "--mission",
            &mission.id,
            "--kind",
            "cancel",
            "--expected-revision",
            &mission.revision,
        ],
    );
    assert_eq!(code, 0, "{error}");
    assert_eq!(cancelling["commandState"], "acknowledged", "{cancelling}");
    assert_eq!(cancelling["mission"]["phase"], "cancelling", "{cancelling}");
    observers.assert_opened(Path::new(&mission.db));
    let revision = cancelling["mission"]["revision"]
        .as_u64()
        .unwrap()
        .to_string();
    let (code, cancelled, error) = switchyard(
        Some(observers),
        &[
            "mission",
            "command",
            "--db",
            &mission.db,
            "--mission",
            &mission.id,
            "--kind",
            "confirm_cancelled",
            "--expected-revision",
            &revision,
        ],
    );
    assert_eq!(code, 0, "{error}");
    assert_eq!(cancelled["mission"]["phase"], "cancelled", "{cancelled}");
    observers.assert_opened(Path::new(&mission.db));
}

#[test]
fn a_cancel_reaches_cancelled_with_no_lookup_no_connection_and_no_key_file() {
    let watched = tempfile::tempdir().unwrap();
    let mut observers = Observers::start(watched.path(), None);
    // A draft, and a mission whose planning was admitted and never sent.
    for admit in [None, Some("start_planning")] {
        let mission = mission(observers.state_dir(), admit);
        cancel_to_cancelled(&mission, &observers);
        assert_eq!(phase(&mission), "cancelled");
    }
    assert_eq!(
        observers.commands(),
        4,
        "a cancel and its confirmation, for each of the two missions"
    );
    observers.assert_silent("the cancel");
}

/// The model endpoint is an operator's flag on every confined command, the
/// cancel included. A name in it is refused by reading it, and the refusal
/// changes nothing in the ledger.
#[test]
fn a_cancel_that_names_a_host_is_refused_without_a_lookup() {
    let watched = tempfile::tempdir().unwrap();
    let mut observers = Observers::start(watched.path(), None);
    let mission = mission(observers.state_dir(), None);
    for endpoint in [
        "http://switchyard-cancel.invalid:8000/v1",
        "http://localhost:8000/v1",
    ] {
        let (code, stdout, error) = switchyard(
            Some(&observers),
            &[
                "mission",
                "command",
                "--runtime",
                "confined-pi",
                "--model-endpoint",
                endpoint,
                "--db",
                &mission.db,
                "--mission",
                &mission.id,
                "--kind",
                "cancel",
                "--expected-revision",
                &mission.revision,
            ],
        );
        assert_eq!(code, 2, "{stdout} {error}");
        assert_eq!(
            error["error"]["category"], "model_endpoint_not_allowed",
            "{error}"
        );
    }
    assert_eq!(phase(&mission), "draft");
    assert_eq!(observers.commands(), 2, "the two refused cancels");
    observers.assert_silent("the refused cancel");
    // The ledger is as it was: the same cancel without the flag is admitted.
    cancel_to_cancelled(&mission, &observers);
    assert_eq!(
        observers.commands(),
        4,
        "then the cancel and its confirmation"
    );
    observers.assert_silent("the cancel");
}

/// A loopback literal is the only endpoint a confined command accepts. It is
/// read as an address: no lookup, and nothing connects to it before the
/// runtime opens. Without the confined runtime's settings the command then
/// stops at that open, on every build and host.
#[test]
fn a_cancel_that_names_a_loopback_literal_reads_it_without_a_lookup() {
    let watched = tempfile::tempdir().unwrap();
    let mut observers = Observers::start(watched.path(), Some(0));
    let mission = mission(observers.state_dir(), None);
    let endpoint = observers.endpoint();
    let (code, stdout, error) = switchyard(
        Some(&observers),
        &[
            "mission",
            "command",
            "--runtime",
            "confined-pi",
            "--model-endpoint",
            &endpoint,
            "--db",
            &mission.db,
            "--mission",
            &mission.id,
            "--kind",
            "cancel",
            "--expected-revision",
            &mission.revision,
        ],
    );
    assert_eq!(code, 2, "{stdout} {error}");
    assert_eq!(error["error"]["category"], "guard_failed", "{error}");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("refusing to fall back to FakeRuntime"),
        "{error}"
    );
    assert_eq!(phase(&mission), "draft");
    assert_eq!(observers.commands(), 1, "the one cancel");
    observers.assert_silent("the cancel that could not open its runtime");
}
