//! CLI opt-in for the confined Pi runtime. Gated like the other confined
//! suites: missing `SWITCHYARD_*` prerequisites fail this test, and the flag
//! never falls back to FakeRuntime. The binary runs the composed scenario's
//! `s3-acceptance` fixture (one write, one process start, one process status).
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[path = "support/locality.rs"]
mod locality;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_switchyard")
}

fn require_env(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("{key} required; no fallback"))
}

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

fn run(args: &[&str]) -> (i32, Value, Value) {
    run_fixture(args, None)
}

/// `fixture` is frozen into the attempt's runtime config on create, and every
/// later open has to present the same value.
fn run_fixture(args: &[&str], fixture: Option<&str>) -> (i32, Value, Value) {
    let mut command = Command::new(bin());
    command
        .args(args)
        .env("GH_TOKEN", "SENTINEL_GH_TOKEN_SHOULD_NOT_PERSIST")
        .env(
            "ANTHROPIC_API_KEY",
            "SENTINEL_ANTHROPIC_KEY_SHOULD_NOT_PERSIST",
        )
        // The endpoint is the flag alone. A leftover environment value must
        // not change the composed fixture's `network: denied` record.
        .env_remove("SWITCHYARD_MODEL_ENDPOINT");
    if let Some(fixture) = fixture {
        command.env("SWITCHYARD_CONFINED_FIXTURE", fixture);
    }
    let output = command.output().unwrap();
    let stdout = serde_json::from_slice::<Value>(&output.stdout).unwrap_or(Value::Null);
    let stderr = serde_json::from_slice::<Value>(&output.stderr).unwrap_or(Value::Null);
    (output.status.code().unwrap_or(1), stdout, stderr)
}

#[test]
fn cli_confined_pi_runs_composed_s3_acceptance_scenario() {
    for key in [
        "SWITCHYARD_PI_RUNTIME",
        "SWITCHYARD_BWRAP",
        "SWITCHYARD_CGROUP_ROOT",
        "SWITCHYARD_PI_NODE",
        "SWITCHYARD_BRIDGE_LAUNCHER",
        "SWITCHYARD_BRIDGE_POLICY",
        "SWITCHYARD_EXECUTION_HELPER",
    ] {
        require_env(key);
    }
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let db = tmp.path().join("mission.sqlite");
    let root = tmp.path().join("workspaces");
    std::fs::create_dir(&root).unwrap();
    init_repo(&repo);
    let db_arg = db.to_str().unwrap();
    let (code, created, error) = run(&[
        "mission",
        "create",
        "--runtime",
        "confined-pi",
        "--db",
        db_arg,
        "--repo",
        repo.to_str().unwrap(),
        "--issue",
        "97",
        "--objective",
        "composed scenario from the CLI",
        "--acceptance",
        "one write, one process start, one process status",
    ]);
    assert_eq!(code, 0, "{error}");
    assert_eq!(created["mission"]["runtimeAdapter"], "pi-confined-v1");
    let mission = created["mission"]["missionId"].as_str().unwrap();
    let attempt = created["mission"]["attemptId"].as_str().unwrap();
    let (code, prepared, error) = run(&[
        "mission",
        "workspace",
        "--runtime",
        "confined-pi",
        "--db",
        db_arg,
        "--mission",
        mission,
        "--attempt",
        attempt,
        "--root",
        root.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{error}");
    assert_eq!(prepared["workspace"]["state"], "ready");
    let workspace = Path::new(prepared["workspace"]["path"].as_str().unwrap());
    // Operators cannot admit `plan_completed`: that observation must come from
    // the runtime, and a confined host refuses fake notifications as mission
    // facts. The s3-acceptance fixture does not plan. Reaching
    // `awaiting_plan_approval` is the same seeded row the probe harness writes,
    // not an S4 command. This import is what lets `approve_plan` run the
    // composed scenario from the CLI.
    let frozen = switchyard_core::read_attempt_freeze(Path::new(db_arg), mission).unwrap();
    let digest = switchyard_core::bound_plan_digest("fixture plan", attempt, &frozen).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute(
        "UPDATE missions SET phase='awaiting_plan_approval' WHERE id=?1",
        [mission],
    )
    .unwrap();
    conn.execute(
        "UPDATE attempts SET frozen_inputs_json=?1, plan_body='fixture plan', plan_digest=?2 WHERE id=?3",
        rusqlite::params![frozen, digest, attempt],
    )
    .unwrap();
    let (code, status, error) = run(&[
        "mission",
        "status",
        "--runtime",
        "confined-pi",
        "--db",
        db_arg,
        "--mission",
        mission,
    ]);
    assert_eq!(code, 0, "{error}");
    assert_eq!(status["missions"][0]["phase"], "awaiting_plan_approval");
    let revision = status["missions"][0]["revision"]
        .as_u64()
        .unwrap()
        .to_string();
    let payload = json!({"planDigest": digest}).to_string();
    let (code, approved, error) = run(&[
        "mission",
        "command",
        "--runtime",
        "confined-pi",
        "--db",
        db_arg,
        "--mission",
        mission,
        "--kind",
        "approve_plan",
        "--expected-revision",
        &revision,
        "--payload",
        &payload,
    ]);
    assert_eq!(code, 0, "{error}");
    let mission_json = &approved["mission"];
    assert_eq!(mission_json["runtimeAdapter"], "pi-confined-v1");
    assert_eq!(mission_json["phase"], "implementing");
    assert_eq!(approved["composedScenario"], "complete");
    let effects = mission_json["linuxExecutionEffects"].as_array().unwrap();
    assert_eq!(effects.len(), 3, "{approved}");
    for method in ["write_file", "exec_start", "exec_status"] {
        assert_eq!(
            effects
                .iter()
                .filter(|effect| effect["method"] == method)
                .count(),
            1,
            "{approved}"
        );
    }
    assert!(effects.iter().all(|effect| effect["simulated"] == false));
    assert_eq!(
        std::fs::read_to_string(workspace.join("output.txt")).unwrap(),
        "once"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("process.marker")).unwrap(),
        "once\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("README.md")).unwrap(),
        "hello\n"
    );
    let config: String = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("SELECT runtime_config_json FROM attempts", [], |row| {
            row.get(0)
        })
        .unwrap();
    let config: Value = serde_json::from_str(&config).unwrap();
    assert_eq!(config["adapter"], "pi-confined-v1");
    assert_eq!(config["credentials"], "none");
    assert_eq!(config["fixture"], "s3-acceptance");
    // No `--model-endpoint` flag. `run` also clears `SWITCHYARD_MODEL_ENDPOINT`
    // so this denial does not depend on the process environment.
    assert_eq!(config["network"], "denied");
    assert!(
        !config
            .to_string()
            .contains("SENTINEL_GH_TOKEN_SHOULD_NOT_PERSIST")
    );
    assert!(
        !config
            .to_string()
            .contains("SENTINEL_ANTHROPIC_KEY_SHOULD_NOT_PERSIST")
    );
    let (code, _, error) = run(&["mission", "recover", "--db", db_arg, "--mission", mission]);
    assert_eq!(code, 2, "{error}");
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.contains("no adapter replacement"), "{error}");
    assert!(message.contains("--runtime confined-pi"), "{error}");
}

/// The endpoint is parsed before the `SWITCHYARD_*` path prerequisites, so
/// these tests stay deterministic without the confined runtime installed.
fn run_without_prerequisites(repo: &Path, db: &Path, endpoint: &str) -> std::process::Output {
    Command::new(bin())
        .args([
            "mission",
            "create",
            "--runtime",
            "confined-pi",
            "--model-endpoint",
            endpoint,
            "--db",
            db.to_str().unwrap(),
            "--repo",
            repo.to_str().unwrap(),
            "--issue",
            "97",
            "--objective",
            "model endpoint guard",
            "--acceptance",
            "one write",
        ])
        .env_remove("SWITCHYARD_MODEL_ENDPOINT")
        .env_remove("SWITCHYARD_PI_RUNTIME")
        .env_remove("SWITCHYARD_BWRAP")
        .env_remove("SWITCHYARD_CGROUP_ROOT")
        .env_remove("SWITCHYARD_PI_NODE")
        .env_remove("SWITCHYARD_BRIDGE_LAUNCHER")
        .env_remove("SWITCHYARD_BRIDGE_POLICY")
        .env_remove("SWITCHYARD_EXECUTION_HELPER")
        .output()
        .unwrap()
}

fn error_message(output: &std::process::Output, category: &str) -> String {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(stderr["ok"], false);
    assert_eq!(stderr["error"]["category"], category, "{stderr}");
    stderr["error"]["message"].as_str().unwrap().to_string()
}

#[test]
fn model_endpoint_flag_fails_closed_on_https_loopback() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let db = tmp.path().join("mission.sqlite");
    init_repo(&repo);
    let output = run_without_prerequisites(&repo, &db, "https://127.0.0.1/v1");
    let message = error_message(&output, "model_endpoint_not_allowed");
    assert!(!message.contains("guard failed"), "{message}");
    assert!(message.contains("TLS client"), "{message}");
    assert!(!message.contains("https://127.0.0.1"), "{message}");
    assert!(!message.contains("SWITCHYARD_MODEL_ENDPOINT"), "{message}");
    assert!(!db.exists());
    assert!(!tmp.path().join("mission.sqlite.pi-bridge").exists());
}

#[test]
fn model_endpoint_loopback_literals_pass_parse_before_path_prerequisites() {
    let literals = [
        "http://127.0.0.1:8000/v1",
        "http://127.0.0.1/v1",
        "http://[::1]:8000/v1",
        "http://[::1]/v1",
        "http://127.42.1.2:9/v1",
    ];
    for endpoint in literals {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let db = tmp.path().join("mission.sqlite");
        init_repo(&repo);
        let output = run_without_prerequisites(&repo, &db, endpoint);
        let message = error_message(&output, "guard_failed");
        assert!(
            message.contains("SWITCHYARD_PI_RUNTIME"),
            "{endpoint}: {message}"
        );
        assert!(
            !message.contains("loopback IP literal"),
            "{endpoint}: {message}"
        );
        assert!(!message.contains("TLS client"), "{endpoint}: {message}");
        assert!(!message.contains("SWITCHYARD_MODEL_ENDPOINT"), "{message}");
        assert!(!db.exists(), "{endpoint}");
        assert!(!tmp.path().join("mission.sqlite.pi-bridge").exists());
    }
}

/// Create stores the pin. A later `cancel` reopens the host, so a different
/// flag fails in that open and the original flag is admitted. Both need the
/// confined-execution prerequisites, same as the composed scenario above,
/// and run in the `execution-confinement` job. `cancel --persist-only` still
/// opens the host; it does not dispatch the faux bridge.
#[test]
fn model_endpoint_reopen_refuses_a_different_value_and_accepts_the_original() {
    for key in [
        "SWITCHYARD_PI_RUNTIME",
        "SWITCHYARD_BWRAP",
        "SWITCHYARD_CGROUP_ROOT",
        "SWITCHYARD_PI_NODE",
        "SWITCHYARD_BRIDGE_LAUNCHER",
        "SWITCHYARD_BRIDGE_POLICY",
        "SWITCHYARD_EXECUTION_HELPER",
    ] {
        require_env(key);
    }
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let db = tmp.path().join("mission.sqlite");
    init_repo(&repo);
    let db_arg = db.to_str().unwrap();
    let endpoint = "http://127.0.0.1:8000/v1";
    let other = "http://127.0.0.2:8000/v1";
    let (code, created, error) = run(&[
        "mission",
        "create",
        "--runtime",
        "confined-pi",
        "--model-endpoint",
        endpoint,
        "--db",
        db_arg,
        "--repo",
        repo.to_str().unwrap(),
        "--issue",
        "97",
        "--objective",
        "pin the model endpoint for the mission lifetime",
        "--acceptance",
        "reopen with the same literal",
    ]);
    assert_eq!(code, 0, "{error}");
    let mission = created["mission"]["missionId"].as_str().unwrap();
    let revision = created["mission"]["revision"].as_u64().unwrap().to_string();
    let config: String = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("SELECT runtime_config_json FROM attempts", [], |row| {
            row.get(0)
        })
        .unwrap();
    let config: Value = serde_json::from_str(&config).unwrap();
    assert_eq!(config["fixture"], "product");
    assert_eq!(config["network"]["mode"], "model-endpoint");
    assert_eq!(config["network"]["url"], endpoint);
    assert_eq!(config["network"]["pinned"], "127.0.0.1:8000");
    assert!(config["network"]["url"].as_str().unwrap().contains("/v1"));

    let (code, stdout, error) = run(&[
        "mission",
        "command",
        "--runtime",
        "confined-pi",
        "--model-endpoint",
        other,
        "--db",
        db_arg,
        "--mission",
        mission,
        "--kind",
        "cancel",
        "--expected-revision",
        &revision,
    ]);
    assert_eq!(code, 2, "{stdout} {error}");
    let message = error["error"]["message"].as_str().unwrap();
    assert_eq!(error["error"]["category"], "guard_failed");
    assert!(message.contains("network"), "{message}");
    assert!(message.contains("frozen"), "{message}");
    assert!(message.contains("supplied"), "{message}");
    assert!(message.contains("no adapter replacement"), "{message}");
    let (code, status, error) = run(&["mission", "status", "--db", db_arg, "--mission", mission]);
    assert_eq!(code, 0, "{error}");
    assert_eq!(status["missions"][0]["phase"], "draft");

    let (code, cancelled, error) = run(&[
        "mission",
        "command",
        "--runtime",
        "confined-pi",
        "--model-endpoint",
        endpoint,
        "--db",
        db_arg,
        "--mission",
        mission,
        "--kind",
        "cancel",
        "--expected-revision",
        &revision,
        "--persist-only",
    ]);
    assert_eq!(code, 0, "{error}");
    assert_eq!(cancelled["ok"], true);
    assert_eq!(cancelled["mission"]["phase"], "cancelling");
}

/// Five-second bridge abort deadline (`pins.json` `deadlineMs`). A cancel
/// must finish inside it while the model socket is still held open.
const CANCEL_BOUND: Duration = Duration::from_secs(5);

fn read_http_request(stream: &mut std::net::TcpStream) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    let mut tmp = [0_u8; 2048];
    loop {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        let Some(split) = buf.windows(4).position(|window| window == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&buf[..split]);
        let length = head.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case("content-length") {
                value.trim().parse::<usize>().ok()
            } else {
                None
            }
        });
        if let Some(length) = length
            && buf.len() >= split + 4 + length
        {
            break;
        }
    }
    Ok(buf)
}

fn sse_reply() -> Vec<u8> {
    sse_response(
        "data: {\"id\":\"stub\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"stub-done\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"stub\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
    )
}

/// One streamed `write_file` call, as an OpenAI-compatible endpoint sends it.
fn sse_write_file(path: &str, content: &str) -> Vec<u8> {
    let chunk = |delta: Value, finish: Value| {
        let chunk = json!({"id": "stub", "object": "chat.completion.chunk",
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
        format!("data: {chunk}\n\n")
    };
    let arguments = json!({"path": path, "content": content}).to_string();
    let call = json!({"role": "assistant", "tool_calls": [{"index": 0, "id": "call_write",
        "type": "function", "function": {"name": "write_file", "arguments": arguments}}]});
    sse_response(&format!(
        "{}{}data: [DONE]\n\n",
        chunk(call, Value::Null),
        chunk(json!({}), json!("tool_calls"))
    ))
}

fn sse_response(body: &str) -> Vec<u8> {
    let mut bytes = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    bytes.extend(body.as_bytes());
    bytes
}

const CONFINED_ENV: [&str; 7] = [
    "SWITCHYARD_PI_RUNTIME",
    "SWITCHYARD_BWRAP",
    "SWITCHYARD_CGROUP_ROOT",
    "SWITCHYARD_PI_NODE",
    "SWITCHYARD_BRIDGE_LAUNCHER",
    "SWITCHYARD_BRIDGE_POLICY",
    "SWITCHYARD_EXECUTION_HELPER",
];

/// Longest a brief request stays parked. Longer than every wait in these
/// tests, so a hold ends early only when the test releases it.
const STUB_HOLD: Duration = Duration::from_secs(120);

/// What the stub does with a request that carries the work brief.
#[derive(Clone, Copy)]
enum BriefReply {
    /// Keep the socket open and unanswered until [`ModelStub::finish`].
    Hold,
    /// Close the socket without a response, as a failed provider would.
    Close,
    /// Ask for one `write_file`, and end the turn once the request carries
    /// that tool's result.
    WriteFile {
        path: &'static str,
        content: &'static str,
    },
}

/// The JSON body of a request the stub recorded.
fn request_json(raw: &str) -> Value {
    let body = raw.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    serde_json::from_str(body).unwrap_or(Value::Null)
}

/// The content of every tool result a request carries.
fn tool_results(raw: &str) -> Vec<Value> {
    let request = request_json(raw);
    let messages = request["messages"].as_array().cloned().unwrap_or_default();
    messages
        .into_iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].clone())
        .collect()
}

/// Local model stub on a loopback port. [`BriefReply`] says what becomes of a
/// request that carries the work brief, which every request of that turn
/// does. Every other request gets one SSE reply.
struct ModelStub {
    endpoint: String,
    seen: Arc<Mutex<Vec<String>>>,
    /// True from before a brief request is published in `seen` until its
    /// socket has been dropped.
    holding: Arc<AtomicBool>,
    release: mpsc::Sender<()>,
    stop: Arc<AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
}

impl ModelStub {
    fn start(reply: BriefReply) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let holding = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (release, released) = mpsc::channel::<()>();
        let server_seen = Arc::clone(&seen);
        let server_holding = Arc::clone(&holding);
        let server_stop = Arc::clone(&stop);
        listener.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            while !server_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let raw = read_http_request(&mut stream).unwrap_or_default();
                        let text = String::from_utf8_lossy(&raw).into_owned();
                        let brief = text.contains("switchyard.work-brief.v1");
                        let hold = brief && matches!(reply, BriefReply::Hold);
                        if hold {
                            // Before the request is published, so a test that
                            // has seen the brief also sees the hold.
                            server_holding.store(true, Ordering::SeqCst);
                        }
                        let answer = match reply {
                            _ if !brief => Some(sse_reply()),
                            BriefReply::WriteFile { path, content } => {
                                Some(if tool_results(&text).is_empty() {
                                    sse_write_file(path, content)
                                } else {
                                    sse_reply()
                                })
                            }
                            BriefReply::Hold | BriefReply::Close => None,
                        };
                        server_seen.lock().unwrap().push(text);
                        if hold {
                            // The child half-closes after the request body and
                            // the model proxy forwards that, so a read here
                            // returns end-of-stream at once and holds nothing.
                            // Park on the channel with the socket open and
                            // unanswered instead.
                            let _ = released.recv_timeout(STUB_HOLD);
                            drop(stream);
                            server_holding.store(false, Ordering::SeqCst);
                        } else if let Some(answer) = answer {
                            let _ = stream.write_all(&answer);
                        }
                        // `BriefReply::Close` drops the socket here, unanswered.
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            endpoint: format!("http://127.0.0.1:{port}/v1"),
            seen,
            holding,
            release,
            stop,
            server: Some(server),
        }
    }

    fn requests(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }

    /// The stub still owns the brief request's socket and has sent nothing on it.
    fn holding(&self) -> bool {
        self.holding.load(Ordering::SeqCst)
    }

    /// Wait for the request that carries the work brief.
    fn brief_request(&self) -> String {
        let started = Instant::now();
        loop {
            let hit = self
                .requests()
                .into_iter()
                .find(|raw| raw.contains("switchyard.work-brief.v1"));
            if let Some(hit) = hit {
                return hit;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "approve_plan did not reach the stub"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Release a held socket, stop accepting, and join the server thread.
    fn finish(mut self) {
        let _ = self.release.send(());
        self.stop.store(true, Ordering::Relaxed);
        self.server.take().unwrap().join().unwrap();
    }
}

impl Drop for ModelStub {
    fn drop(&mut self) {
        // A failed assertion must not leave the accept loop running.
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// A product mission at `awaiting_plan_approval` through the operator path.
struct ProductMission {
    _tmp: tempfile::TempDir,
    db: std::path::PathBuf,
    mission: String,
    attempt: String,
    digest: String,
    brief: String,
}

/// `mission create --plan-source operator`, `start_planning`, then
/// `mission plan --file`. None of them calls the model.
fn product_mission(stub: &ModelStub) -> ProductMission {
    let endpoint = stub.endpoint.as_str();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let db = tmp.path().join("mission.sqlite");
    init_repo(&repo);
    let db_arg = db.to_str().unwrap();
    let (code, created, error) = run(&[
        "mission",
        "create",
        "--runtime",
        "confined-pi",
        "--model-endpoint",
        endpoint,
        "--plan-source",
        "operator",
        "--db",
        db_arg,
        "--repo",
        repo.to_str().unwrap(),
        "--issue",
        "217",
        "--objective",
        "product work brief",
        "--acceptance",
        "the stub sees the brief",
    ]);
    assert_eq!(code, 0, "{error}");
    let mission = created["mission"]["missionId"]
        .as_str()
        .unwrap()
        .to_string();
    let attempt = created["mission"]["attemptId"]
        .as_str()
        .unwrap()
        .to_string();
    let revision = created["mission"]["revision"].as_u64().unwrap().to_string();
    let (code, planned, error) = run(&[
        "mission",
        "command",
        "--runtime",
        "confined-pi",
        "--model-endpoint",
        endpoint,
        "--db",
        db_arg,
        "--mission",
        &mission,
        "--kind",
        "start_planning",
        "--expected-revision",
        &revision,
        "--payload",
        "{}",
    ]);
    assert_eq!(code, 0, "{error}");
    assert_eq!(planned["commandState"], "reconciled", "{planned}");
    assert_eq!(planned["dispatched"], false, "{planned}");
    assert!(
        stub.requests().is_empty(),
        "operator start_planning enqueues no model turn: {:?}",
        stub.requests()
    );
    let plan = "fixture plan\n";
    let plan_path = tmp.path().join("plan.txt");
    std::fs::write(&plan_path, plan).unwrap();
    let (code, filed, error) = run(&[
        "mission",
        "plan",
        "--runtime",
        "confined-pi",
        "--model-endpoint",
        endpoint,
        "--db",
        db_arg,
        "--mission",
        &mission,
        "--file",
        plan_path.to_str().unwrap(),
        "--quiescent",
        "true",
    ]);
    assert_eq!(code, 0, "{error}");
    assert_eq!(filed["phase"], "awaiting_plan_approval", "{filed}");
    let frozen = switchyard_core::read_attempt_freeze(Path::new(db_arg), &mission).unwrap();
    let digest = switchyard_core::bound_plan_digest(plan, &attempt, &frozen).unwrap();
    let brief = switchyard_core::work_brief(&frozen, plan, &digest, None).unwrap();
    assert_eq!(filed["mission"]["planDigest"], digest, "{filed}");
    assert!(
        stub.requests().is_empty(),
        "plan --file does not call the model: {:?}",
        stub.requests()
    );
    ProductMission {
        _tmp: tmp,
        db,
        mission,
        attempt,
        digest,
        brief,
    }
}

/// An endpoint mission that the runtime plans, created by one invocation and
/// started by the next. The second invocation dispatches once before it
/// admits `start_planning`. That dispatch used to open the bridge while the
/// mission was still a draft with no freeze, so its splice was granted no
/// model connection, and the planning work admitted next was sent on that
/// bridge. The bridge now opens after the freeze, with the frozen 40.
#[test]
fn start_planning_in_its_own_invocation_opens_the_bridge_against_the_freeze() {
    for key in CONFINED_ENV {
        require_env(key);
    }
    let stub = ModelStub::start(BriefReply::Close);
    let endpoint = stub.endpoint.as_str();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let db = tmp.path().join("mission.sqlite");
    init_repo(&repo);
    let db_arg = db.to_str().unwrap();
    let (code, created, error) = run(&[
        "mission",
        "create",
        "--runtime",
        "confined-pi",
        "--model-endpoint",
        endpoint,
        "--db",
        db_arg,
        "--repo",
        repo.to_str().unwrap(),
        "--issue",
        "218",
        "--objective",
        "runtime planning",
        "--acceptance",
        "the planning bridge has the frozen allowance",
    ]);
    assert_eq!(code, 0, "{error}");
    assert_eq!(created["mission"]["phase"], "draft", "{created}");
    let mission = created["mission"]["missionId"].as_str().unwrap();
    let revision = created["mission"]["revision"].as_u64().unwrap().to_string();
    let (code, planned, error) = run(&[
        "mission",
        "command",
        "--runtime",
        "confined-pi",
        "--model-endpoint",
        endpoint,
        "--db",
        db_arg,
        "--mission",
        mission,
        "--kind",
        "start_planning",
        "--expected-revision",
        &revision,
        "--payload",
        "{}",
    ]);
    assert_eq!(code, 0, "{error}");
    assert_eq!(planned["dispatched"], true, "{planned}");
    assert_eq!(planned["mission"]["phase"], "planning", "{planned}");
    assert_eq!(
        planned["mission"]["piHost"]["lifecycle"]["modelEgressHistory"],
        json!({
            "accepted": 0, "unknown": false, "refused": false,
            "splice": true, "allowance": 40,
        }),
        "the planning bridge was not opened against the freeze: {planned}"
    );
    stub.finish();
}

/// In-process confined host on the `product` fixture, so a test can time a
/// cancel while the stub in the same process holds the model response.
fn product_host(db: &Path, endpoint: &str) -> switchyard_core::Host {
    let bridge = {
        let name = db.file_name().unwrap().to_str().unwrap();
        std::fs::canonicalize(db.parent().unwrap().join(format!("{name}.pi-bridge"))).unwrap()
    };
    let model = switchyard_core::ModelEndpoint::parse(endpoint).unwrap();
    switchyard_core::Host::open_confined_pi(
        db,
        switchyard_core::ConfinedPiConfig {
            root: bridge,
            cgroup_root: require_env("SWITCHYARD_CGROUP_ROOT").into(),
            runtime: require_env("SWITCHYARD_PI_RUNTIME").into(),
            node: require_env("SWITCHYARD_PI_NODE").into(),
            bubblewrap: require_env("SWITCHYARD_BWRAP").into(),
            launcher: require_env("SWITCHYARD_BRIDGE_LAUNCHER").into(),
            policy: require_env("SWITCHYARD_BRIDGE_POLICY").into(),
            model_endpoint: Some(model),
        },
        switchyard_core::LinuxExecutionConfig {
            cgroup_root: require_env("SWITCHYARD_CGROUP_ROOT").into(),
            bubblewrap: require_env("SWITCHYARD_BWRAP").into(),
            helper: require_env("SWITCHYARD_EXECUTION_HELPER").into(),
            crash_at: None,
            probe_request: None,
            fail_launch: false,
        },
        "product",
    )
    .unwrap()
}

fn admit(host: &mut switchyard_core::Host, mission: &str, body: switchyard_core::CommandBody) {
    let expected_revision = host.snapshot(mission).unwrap().revision;
    host.admit(switchyard_core::AdmitRequest {
        command_id: None,
        mission_id: mission.to_string(),
        attempt_id: None,
        expected_revision,
        actor: "operator".into(),
        origin: switchyard_core::CommandOrigin::Operator,
        body,
    })
    .unwrap();
}

fn command_state(host: &switchyard_core::Host, mission: &str, kind: &str) -> String {
    let snapshot = host.snapshot(mission).unwrap();
    let command = snapshot
        .commands
        .iter()
        .find(|command| command.kind == kind)
        .unwrap_or_else(|| panic!("no {kind} command"));
    command.state.clone()
}

#[test]
fn product_fixture_sends_the_work_brief_and_cancel_returns_while_the_stub_holds() {
    for key in CONFINED_ENV {
        require_env(key);
    }
    let secret = "sk-real-key-must-not-appear";
    // SAFETY: test-only sentinel. Rust 1.99 makes env mutation unsafe because
    // it races other threads. execution-confinement runs this suite on one thread.
    unsafe {
        std::env::set_var("OPENAI_API_KEY", secret);
    }
    let stub = ModelStub::start(BriefReply::Hold);
    let product = product_mission(&stub);
    let mission = product.mission.as_str();
    let mut host = product_host(&product.db, &stub.endpoint);
    admit(
        &mut host,
        mission,
        switchyard_core::CommandBody::ApprovePlan {
            plan_digest: product.digest.clone(),
        },
    );
    host.dispatch_pending(mission).unwrap();
    let request = stub.brief_request();
    assert!(
        request.starts_with("POST /v1/chat/completions "),
        "{request}"
    );
    assert!(
        request.contains("\"stream\":true") || request.contains("\"stream\": true"),
        "{request}"
    );
    assert!(
        request
            .to_ascii_lowercase()
            .contains("authorization: bearer unused"),
        "{request}"
    );
    assert!(!request.contains(secret), "{request}");
    let body = request.split("\r\n\r\n").nth(1).unwrap_or("");
    let parsed: Value = serde_json::from_str(body).unwrap();
    let content = parsed["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["content"].as_str())
        .find(|content| content.contains("switchyard.work-brief.v1"))
        .unwrap_or("");
    assert_eq!(content, product.brief);

    // The model call is still pending: the stub has neither answered nor
    // closed the brief request's socket.
    assert!(
        stub.holding(),
        "the stub is not holding the model response when cancel starts"
    );
    let started = Instant::now();
    admit(&mut host, mission, switchyard_core::CommandBody::Cancel);
    host.dispatch_stops(mission).unwrap();
    let elapsed = started.elapsed();
    assert!(
        stub.holding(),
        "the stub let go of the model response before cancel returned"
    );
    assert!(
        elapsed < CANCEL_BOUND,
        "cancel took {elapsed:?}, bound is {CANCEL_BOUND:?}"
    );
    stub.finish();
    // SAFETY: clears the sentinel set above. Same single-threaded suite.
    unsafe {
        std::env::remove_var("OPENAI_API_KEY");
    }
}

/// The history check that runs before the abort rebuilds the acknowledged
/// `approve_plan` brief. It must use the plan the approval recorded, so a
/// later change to `attempts.plan_body` cannot keep an admitted cancel from
/// completing.
#[test]
fn product_cancel_completes_after_the_stored_plan_is_damaged() {
    for key in CONFINED_ENV {
        require_env(key);
    }
    // The model call is not the subject here, so the stub fails it at once.
    let stub = ModelStub::start(BriefReply::Close);
    let product = product_mission(&stub);
    let mission = product.mission.as_str();
    let mut host = product_host(&product.db, &stub.endpoint);
    admit(
        &mut host,
        mission,
        switchyard_core::CommandBody::ApprovePlan {
            plan_digest: product.digest.clone(),
        },
    );
    host.dispatch_pending(mission).unwrap();
    stub.brief_request();
    assert_eq!(
        command_state(&host, mission, "approve_plan"),
        "acknowledged"
    );

    let changed = rusqlite::Connection::open(&product.db)
        .unwrap()
        .execute(
            "UPDATE attempts SET plan_body = 'tampered plan' WHERE id = ?1",
            [product.attempt.as_str()],
        )
        .unwrap();
    assert_eq!(changed, 1);

    admit(&mut host, mission, switchyard_core::CommandBody::Cancel);
    host.dispatch_stops(mission).unwrap();
    let after = host.snapshot(mission).unwrap();
    assert_eq!(after.phase, switchyard_core::Phase::Cancelled);
    assert_eq!(command_state(&host, mission, "cancel"), "acknowledged");
    // The approval keeps its Pi receipt, and the ledger was not repaired.
    assert_eq!(
        command_state(&host, mission, "approve_plan"),
        "acknowledged"
    );
    assert_eq!(after.plan_body.as_deref(), Some("tampered plan"));
    stub.finish();
}

/// The first send builds the brief from the plan the approval recorded. A
/// stored plan that changed between admission and that send is not what the
/// model receives.
#[test]
fn product_first_send_carries_the_approved_plan_after_the_stored_plan_changes() {
    for key in CONFINED_ENV {
        require_env(key);
    }
    // The model call is not the subject here, so the stub fails it at once.
    let stub = ModelStub::start(BriefReply::Close);
    let product = product_mission(&stub);
    let mission = product.mission.as_str();
    let mut host = product_host(&product.db, &stub.endpoint);
    admit(
        &mut host,
        mission,
        switchyard_core::CommandBody::ApprovePlan {
            plan_digest: product.digest.clone(),
        },
    );
    assert_eq!(command_state(&host, mission, "approve_plan"), "pending");
    let changed = rusqlite::Connection::open(&product.db)
        .unwrap()
        .execute(
            "UPDATE attempts SET plan_body = 'tampered plan' WHERE id = ?1",
            [product.attempt.as_str()],
        )
        .unwrap();
    assert_eq!(changed, 1);

    host.dispatch_pending(mission).unwrap();
    let request = stub.brief_request();
    assert!(!request.contains("tampered plan"), "{request}");
    let body = request.split("\r\n\r\n").nth(1).unwrap_or("");
    let parsed: Value = serde_json::from_str(body).unwrap();
    let content = parsed["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["content"].as_str())
        .find(|content| content.contains("switchyard.work-brief.v1"))
        .unwrap_or("");
    assert_eq!(content, product.brief);
    assert_eq!(
        command_state(&host, mission, "approve_plan"),
        "acknowledged"
    );
    // The ledger was not repaired.
    assert_eq!(
        host.snapshot(mission).unwrap().plan_body.as_deref(),
        Some("tampered plan")
    );
    stub.finish();
}

/// Real `switchyard` process. SIGINT during the foreground wait admits
/// cancel and settles with the existing cgroup proof. `process-hold` keeps
/// the runtime busy so the wait does not finish first. The default fixture
/// stays `s3-acceptance`.
#[test]
fn cli_sigint_during_foreground_wait_cancels_with_cgroup_proof() {
    for key in [
        "SWITCHYARD_PI_RUNTIME",
        "SWITCHYARD_BWRAP",
        "SWITCHYARD_CGROUP_ROOT",
        "SWITCHYARD_PI_NODE",
        "SWITCHYARD_BRIDGE_LAUNCHER",
        "SWITCHYARD_BRIDGE_POLICY",
        "SWITCHYARD_EXECUTION_HELPER",
    ] {
        require_env(key);
    }
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let db = tmp.path().join("mission.sqlite");
    let root = tmp.path().join("workspaces");
    std::fs::create_dir(&root).unwrap();
    init_repo(&repo);
    let db_arg = db.to_str().unwrap();
    let (code, created, error) = run_fixture(
        &[
            "mission",
            "create",
            "--runtime",
            "confined-pi",
            "--db",
            db_arg,
            "--repo",
            repo.to_str().unwrap(),
            "--issue",
            "218",
            "--objective",
            "hold the bridge open",
            "--acceptance",
            "Ctrl-C cancels with a cgroup proof",
        ],
        Some("process-hold"),
    );
    assert_eq!(code, 0, "{error}");
    let mission = created["mission"]["missionId"].as_str().unwrap();
    let attempt = created["mission"]["attemptId"].as_str().unwrap();
    let (code, prepared, error) = run_fixture(
        &[
            "mission",
            "workspace",
            "--runtime",
            "confined-pi",
            "--db",
            db_arg,
            "--mission",
            mission,
            "--attempt",
            attempt,
            "--root",
            root.to_str().unwrap(),
        ],
        Some("process-hold"),
    );
    assert_eq!(code, 0, "{error}");
    assert_eq!(prepared["workspace"]["state"], "ready");
    let frozen = switchyard_core::read_attempt_freeze(Path::new(db_arg), mission).unwrap();
    let digest = switchyard_core::bound_plan_digest("fixture plan", attempt, &frozen).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute(
        "UPDATE missions SET phase='awaiting_plan_approval' WHERE id=?1",
        [mission],
    )
    .unwrap();
    conn.execute(
        "UPDATE attempts SET frozen_inputs_json=?1, plan_body='fixture plan', plan_digest=?2 WHERE id=?3",
        rusqlite::params![frozen, digest, attempt],
    )
    .unwrap();
    drop(conn);
    let (code, status, error) = run_fixture(
        &[
            "mission",
            "status",
            "--runtime",
            "confined-pi",
            "--db",
            db_arg,
            "--mission",
            mission,
        ],
        Some("process-hold"),
    );
    assert_eq!(code, 0, "{error}");
    let revision = status["missions"][0]["revision"]
        .as_u64()
        .unwrap()
        .to_string();
    let payload = json!({"planDigest": digest}).to_string();
    let mut child = Command::new(bin())
        .args([
            "mission",
            "command",
            "--runtime",
            "confined-pi",
            "--db",
            db_arg,
            "--mission",
            mission,
            "--kind",
            "approve_plan",
            "--expected-revision",
            &revision,
            "--payload",
            &payload,
        ])
        .env("SWITCHYARD_CONFINED_FIXTURE", "process-hold")
        .env("GH_TOKEN", "SENTINEL_GH_TOKEN_SHOULD_NOT_PERSIST")
        .env(
            "ANTHROPIC_API_KEY",
            "SENTINEL_ANTHROPIC_KEY_SHOULD_NOT_PERSIST",
        )
        .env_remove("SWITCHYARD_MODEL_ENDPOINT")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let phase: String = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("SELECT phase FROM missions WHERE id=?1", [mission], |row| {
                row.get(0)
            })
            .unwrap_or_default();
        let effects: i64 = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM linux_execution_effects", [], |row| {
                row.get(0)
            })
            .unwrap_or(0);
        if phase == "implementing" && effects > 0 {
            break;
        }
        match child.try_wait().unwrap() {
            Some(status) => {
                let output = child.wait_with_output().unwrap();
                panic!(
                    "foreground wait ended before SIGINT: {status} phase={phase} stderr={}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            None => panic!("process-hold did not enter the foreground wait"),
        }
    }
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        child.try_wait().unwrap().is_none(),
        "wait ended before SIGINT"
    );
    let status = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    let output = child.wait_with_output().unwrap();
    let stdout = serde_json::from_slice::<Value>(&output.stdout).unwrap_or(Value::Null);
    assert!(
        output.status.success(),
        "stderr {} stdout {stdout}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout["composedScenario"], "cancelled", "{stdout}");
    assert_eq!(stdout["mission"]["phase"], "cancelled", "{stdout}");
    let export =
        switchyard_core::Host::export_document(Path::new(db_arg), mission, "s2-2").unwrap();
    let receipt = export["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|command| command["kind"] == "confirm_cancelled")
        .unwrap()["receipt"]
        .clone();
    assert_eq!(receipt["proven"], true, "{receipt}");
    assert!(receipt["cgroup"].is_object(), "{receipt}");
}

/// A real `switchyard mission command --kind approve_plan` in its foreground
/// wait. `process-hold` keeps the runtime busy, so the wait does not end by
/// itself.
struct HeldWait {
    _tmp: tempfile::TempDir,
    db: std::path::PathBuf,
    mission: String,
    child: std::process::Child,
}

fn held_foreground_wait() -> HeldWait {
    held_foreground_wait_with(|_| {})
}

/// As [`held_foreground_wait`], with the last word on the command that waits.
fn held_foreground_wait_with(prepare: impl FnOnce(&mut Command)) -> HeldWait {
    for key in CONFINED_ENV {
        require_env(key);
    }
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let db = tmp.path().join("mission.sqlite");
    let root = tmp.path().join("workspaces");
    std::fs::create_dir(&root).unwrap();
    init_repo(&repo);
    let db_arg = db.to_str().unwrap();
    let (code, created, error) = run_fixture(
        &[
            "mission",
            "create",
            "--runtime",
            "confined-pi",
            "--db",
            db_arg,
            "--repo",
            repo.to_str().unwrap(),
            "--issue",
            "218",
            "--objective",
            "hold the bridge open",
            "--acceptance",
            "Ctrl-C during a poll cancels with a cgroup proof",
        ],
        Some("process-hold"),
    );
    assert_eq!(code, 0, "{error}");
    let mission = created["mission"]["missionId"].as_str().unwrap();
    let attempt = created["mission"]["attemptId"].as_str().unwrap();
    let (code, prepared, error) = run_fixture(
        &[
            "mission",
            "workspace",
            "--runtime",
            "confined-pi",
            "--db",
            db_arg,
            "--mission",
            mission,
            "--attempt",
            attempt,
            "--root",
            root.to_str().unwrap(),
        ],
        Some("process-hold"),
    );
    assert_eq!(code, 0, "{error}");
    assert_eq!(prepared["workspace"]["state"], "ready");
    let frozen = switchyard_core::read_attempt_freeze(Path::new(db_arg), mission).unwrap();
    let digest = switchyard_core::bound_plan_digest("fixture plan", attempt, &frozen).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute(
        "UPDATE missions SET phase='awaiting_plan_approval' WHERE id=?1",
        [mission],
    )
    .unwrap();
    conn.execute(
        "UPDATE attempts SET frozen_inputs_json=?1, plan_body='fixture plan', plan_digest=?2 WHERE id=?3",
        rusqlite::params![frozen, digest, attempt],
    )
    .unwrap();
    drop(conn);
    let (code, status, error) = run_fixture(
        &[
            "mission",
            "status",
            "--runtime",
            "confined-pi",
            "--db",
            db_arg,
            "--mission",
            mission,
        ],
        Some("process-hold"),
    );
    assert_eq!(code, 0, "{error}");
    let revision = status["missions"][0]["revision"]
        .as_u64()
        .unwrap()
        .to_string();
    let payload = json!({"planDigest": digest}).to_string();
    let mut command = Command::new(bin());
    command
        .args([
            "mission",
            "command",
            "--runtime",
            "confined-pi",
            "--db",
            db_arg,
            "--mission",
            mission,
            "--kind",
            "approve_plan",
            "--expected-revision",
            &revision,
            "--payload",
            &payload,
        ])
        .env("SWITCHYARD_CONFINED_FIXTURE", "process-hold")
        .env_remove("SWITCHYARD_MODEL_ENDPOINT")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    prepare(&mut command);
    let mut child = command.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let phase: String = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("SELECT phase FROM missions WHERE id=?1", [mission], |row| {
                row.get(0)
            })
            .unwrap_or_default();
        let effects: i64 = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM linux_execution_effects", [], |row| {
                row.get(0)
            })
            .unwrap_or(0);
        if phase == "implementing" && effects > 0 {
            break;
        }
        match child.try_wait().unwrap() {
            Some(status) => {
                let output = child.wait_with_output().unwrap();
                panic!(
                    "foreground wait ended before SIGINT: {status} phase={phase} stderr={}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            None => panic!("process-hold did not enter the foreground wait"),
        }
    }
    let mission = mission.to_string();
    HeldWait {
        _tmp: tmp,
        db,
        mission,
        child,
    }
}

/// The host row of the bridge: when a bridge call last stored it, and the
/// leaf of the bridge that is up.
fn bridge_row(db: &Path) -> Option<(i64, std::path::PathBuf)> {
    let (observed, lifecycle): (i64, String) = rusqlite::Connection::open(db)
        .ok()?
        .query_row(
            "SELECT observed_at, lifecycle_json FROM pi_host_sessions",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok()?;
    let lifecycle: Value = serde_json::from_str(&lifecycle).ok()?;
    let leaf = lifecycle["cgroup"]["path"].as_str()?;
    Some((observed, std::path::PathBuf::from(leaf)))
}

/// The process has a handler installed for SIGINT. `None` once it is gone.
fn catches_sigint(pid: u32) -> Option<bool> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let caught = status
        .lines()
        .find_map(|line| line.strip_prefix("SigCgt:"))?;
    let caught = u64::from_str_radix(caught.trim(), 16).ok()?;
    // Bit n-1 is signal n, and SIGINT is 2.
    Some(caught & 0b10 != 0)
}

/// Owner generation and phase of the bridge control record of this ledger.
/// The phase is `prepared`, then `released` once the bridge is launched,
/// then `opened` once its handshake is done, and `stopped` or `uncertain`
/// after the stop. The record is replaced by rename, so a read sees a whole
/// one. These tests give a ledger one mission, so there is one record.
fn bridge_control(db: &Path) -> Option<(u64, String)> {
    let record = bridge_record(db)?;
    Some((
        record["generation"].as_u64()?,
        record["phase"].as_str()?.to_owned(),
    ))
}

/// The whole bridge control record of this ledger.
fn bridge_record(db: &Path) -> Option<Value> {
    let db = std::fs::canonicalize(db).ok()?;
    let root = db
        .parent()?
        .join(format!("{}.pi-bridge", db.file_name()?.to_str()?));
    std::fs::read_dir(root).ok()?.flatten().find_map(|session| {
        let record = std::fs::read_to_string(session.path().join("current.json")).ok()?;
        serde_json::from_str(&record).ok()
    })
}

/// SIGINT arrives while the foreground wait has an inspect outstanding.
///
/// Every process of the bridge is frozen, so the poll that is running gets
/// no answer and no later poll starts. The signal then lands inside that
/// bridge read, not between two polls. The read is abandoned and the poll
/// fails. The wait must act on the stop before it reads that failure: it
/// used to return `pending` and exit 0 with no cancel admitted.
///
/// The cancel is acknowledged with the host marker. A frozen bridge cannot
/// have answered an abort, so no abort was sent.
#[test]
fn cli_sigint_while_an_inspect_is_outstanding_cancels_with_cgroup_proof() {
    let HeldWait {
        _tmp,
        db,
        mission,
        mut child,
    } = held_foreground_wait();
    // Polls are completing: each bridge call stores the host row again.
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut seen = Vec::new();
    while seen.len() < 3 {
        if let Some((observed, _)) = bridge_row(&db)
            && seen.last() != Some(&observed)
        {
            seen.push(observed);
        }
        assert!(
            child.try_wait().unwrap().is_none(),
            "wait ended before SIGINT"
        );
        assert!(
            Instant::now() < deadline,
            "the wait is not polling: {seen:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let leaf = bridge_row(&db).unwrap().1;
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
    // A poll that was already answered may still store its row. The one
    // after it is sent to a frozen bridge and stays outstanding. The bridge
    // call gives up after 8 seconds, so this has to be seen well before that.
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let before = bridge_row(&db).unwrap().0;
        std::thread::sleep(Duration::from_millis(400));
        if bridge_row(&db).unwrap().0 == before {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the wait kept polling a frozen bridge"
        );
    }
    assert!(
        child.try_wait().unwrap().is_none(),
        "wait ended before SIGINT"
    );
    let status = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    let output = child.wait_with_output().unwrap();
    // A failed run must not leave the leaf frozen for whoever cleans it up.
    let _ = std::fs::write(leaf.join("cgroup.freeze"), "0");
    let stdout = serde_json::from_slice::<Value>(&output.stdout).unwrap_or(Value::Null);
    assert!(
        output.status.success(),
        "stderr {} stdout {stdout}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout["composedScenario"], "cancelled", "{stdout}");
    assert_eq!(stdout["mission"]["phase"], "cancelled", "{stdout}");
    let cancel: String = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT runtime_receipt_json FROM commands WHERE kind='cancel'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let cancel: Value = serde_json::from_str(&cancel).unwrap();
    assert_eq!(cancel["adapter"], "host-settle-proof", "{cancel}");
    assert_eq!(cancel["delivered"], false, "{cancel}");
    let export = switchyard_core::Host::export_document(&db, &mission, "s2-2").unwrap();
    let receipt = export["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|command| command["kind"] == "confirm_cancelled")
        .expect("confirm_cancelled")["receipt"]
        .clone();
    assert_eq!(receipt["proven"], true, "{receipt}");
    assert!(receipt["cgroup"].is_object(), "{receipt}");
}

/// A spawned command that is killed and reaped when a failed assertion drops
/// it while it still runs.
struct Reaped(Option<std::process::Child>);

impl Reaped {
    /// The pid, after checking that the command has not ended.
    fn running(&mut self, waiting_for: &str) -> u32 {
        let child = self.0.as_mut().expect("the command was collected");
        assert!(
            child.try_wait().unwrap().is_none(),
            "the command ended before {waiting_for}"
        );
        child.id()
    }

    fn finish(mut self) -> std::process::Output {
        let child = self.0.take().expect("the command was collected");
        child.wait_with_output().unwrap()
    }
}

impl Drop for Reaped {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// `mission command --kind request_verification --persist-only`. The flag
/// skips both dispatches, and the admission still settles: it opens the
/// bridge and stops it under proof. Ctrl-C used to keep its default
/// disposition for this combination, so a SIGINT during the settle ended the
/// process with the bridge up. It is handled now: verification is not
/// admitted, cancel is delivered under the cgroup proof, and the exit is 2.
///
/// The signal is not timed against the settle. Once the handler is armed
/// this test takes the write lock of the ledger, checks under the lock that
/// verification is not admitted, and keeps the lock until the handler has
/// run. The settle cannot commit anything in between: not the host row it
/// writes after the handshake and after every bridge call, and not
/// `request_verification`. The signal is sent once the control record shows
/// the bridge of this invocation opened. So the stop is set with the bridge
/// up and before the admission, whatever the load on the runner. A lifecycle
/// row used to be the cue, and it only showed that the bridge had opened: on
/// a loaded runner the signal could land after the admission or after the
/// process had exited.
///
/// The stop makes the inspect that follows the open return at once. That is
/// not an uncertain execution, so no `detect_uncertainty` is recorded.
#[test]
fn cli_sigint_during_a_persist_only_request_verification_cancels_with_cgroup_proof() {
    for key in CONFINED_ENV {
        require_env(key);
    }
    let stub = ModelStub::start(BriefReply::Close);
    let product = product_mission(&stub);
    let db_arg = product.db.to_str().unwrap();
    let command = |kind: &'static str, revision: String, payload: String| {
        let mut command = Command::new(bin());
        command
            .args(["mission", "command", "--runtime", "confined-pi"])
            .args(["--model-endpoint", stub.endpoint.as_str(), "--db", db_arg])
            .args(["--mission", product.mission.as_str(), "--kind", kind])
            .args(["--expected-revision", revision.as_str()])
            .args(["--payload", payload.as_str(), "--persist-only"])
            .env_remove("SWITCHYARD_MODEL_ENDPOINT")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    };
    let phase_and_revision = || {
        let (code, status, error) = run(&[
            "mission",
            "status",
            "--db",
            db_arg,
            "--mission",
            &product.mission,
        ]);
        assert_eq!(code, 0, "{error}");
        let mission = &status["missions"][0];
        (
            mission["phase"].as_str().unwrap().to_string(),
            mission["revision"].as_u64().unwrap().to_string(),
        )
    };
    // Admitted and never sent, so the mission is implementing with no
    // bridge up. Earlier invocations opened one and stopped it at their exit.
    let approved = command(
        "approve_plan",
        phase_and_revision().1,
        json!({"planDigest": product.digest}).to_string(),
    )
    .output()
    .unwrap();
    assert!(
        approved.status.success(),
        "{}",
        String::from_utf8_lossy(&approved.stderr)
    );
    let (phase, revision) = phase_and_revision();
    assert_eq!(phase, "implementing");
    let earlier = bridge_control(&product.db);
    assert!(
        earlier.as_ref().is_none_or(|(_, phase)| phase != "opened"),
        "an earlier invocation left its bridge open: {earlier:?}"
    );
    let earlier = earlier.map(|(generation, _)| generation);
    let mut child = Reaped(Some(
        command(
            "request_verification",
            revision,
            json!({"quiescent": false}).to_string(),
        )
        .spawn()
        .unwrap(),
    ));
    let pid = child.0.as_ref().expect("just spawned").id();
    // Armed: the command has opened its host and is about to admit. The
    // settle writes nothing before its bridge has answered the handshake.
    let deadline = Instant::now() + Duration::from_secs(60);
    while catches_sigint(pid) != Some(true) {
        child.running("it armed Ctrl-C");
        assert!(Instant::now() < deadline, "Ctrl-C was not armed");
        std::thread::sleep(Duration::from_millis(1));
    }
    // The barrier. A failed assertion drops this connection, which releases
    // the lock, and then kills and reaps the command, so nothing is left
    // held or running.
    let barrier = rusqlite::Connection::open(&product.db).unwrap();
    barrier.busy_timeout(Duration::from_secs(10)).unwrap();
    barrier.execute_batch("BEGIN IMMEDIATE").unwrap();
    let admitted: i64 = barrier
        .query_row(
            "SELECT COUNT(*) FROM commands WHERE kind='request_verification'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(admitted, 0, "the settle finished before the barrier");
    // The bridge of this invocation is up and has answered the handshake.
    // The settle is at its next write, or about to reach it, and stays there.
    let deadline = Instant::now() + Duration::from_secs(60);
    while !bridge_control(&product.db)
        .is_some_and(|(generation, phase)| Some(generation) != earlier && phase == "opened")
    {
        child.running("its bridge opened");
        assert!(
            Instant::now() < deadline,
            "the settle did not open a bridge"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    // The command's next ledger write waits behind the barrier from about
    // here, for at most the 5 seconds of its busy timeout. The lock has to
    // be released within that, or the command fails with `database is
    // locked` for a reason that is this test's and not the stop's.
    let opened = Instant::now();
    let status = Command::new("kill")
        .args(["-INT", &pid.to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    // The handler restores the default disposition after it has set the
    // stop, so this shows that the stop is set.
    let deadline = opened + Duration::from_secs(4);
    while catches_sigint(pid) != Some(false) {
        child.running("its handler ran");
        assert!(
            Instant::now() < deadline,
            "the handler did not run within 4 s of the bridge opening; the ledger lock this test holds would outlast the command's 5 s busy timeout"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    barrier.execute_batch("ROLLBACK").unwrap();
    drop(barrier);
    let held = opened.elapsed();
    let output = child.finish();
    let error = serde_json::from_slice::<Value>(&output.stderr).unwrap_or(Value::Null);
    assert_eq!(
        output.status.code(),
        Some(2),
        "SIGINT was not handled (this test held the ledger lock for {held:?} after the bridge opened; past 5 s the command fails with `database is locked`): stderr {error} stdout {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let message = error["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("operator stop"), "{error}");
    assert_eq!(phase_and_revision().0, "cancelled");
    let export =
        switchyard_core::Host::export_document(&product.db, &product.mission, "s2-2").unwrap();
    let commands = export["commands"].as_array().unwrap();
    assert!(
        commands.iter().all(|command| {
            command["kind"] != "request_verification" && command["kind"] != "detect_uncertainty"
        }),
        "{export}"
    );
    let receipt = &commands
        .iter()
        .find(|command| command["kind"] == "confirm_cancelled")
        .expect("confirm_cancelled")["receipt"];
    assert_eq!(receipt["proven"], true, "{receipt}");
    stub.finish();
}

/// SIGKILL while a turn is still open and its tool is held: released,
/// entered, running, no receipt. The next open must record `unsettled_turn`
/// instead of failing the following submit with `bridge: busy`. Cancel then
/// uses the same cgroup proof.
///
/// The kill is taken only once the ledger shows that row, and the row is
/// asserted again after the kill. The product binary has no crash barrier,
/// so the two sides of the release are pinned by barrier in
/// `pi_host_dispatch::sigkill_windows` instead: before the release nothing
/// is recorded and the turn is replayed, after it the reason is the one
/// asserted here.
#[test]
fn cli_sigkill_mid_turn_reopens_uncertain_and_cancel_needs_proof() {
    for key in [
        "SWITCHYARD_PI_RUNTIME",
        "SWITCHYARD_BWRAP",
        "SWITCHYARD_CGROUP_ROOT",
        "SWITCHYARD_PI_NODE",
        "SWITCHYARD_BRIDGE_LAUNCHER",
        "SWITCHYARD_BRIDGE_POLICY",
        "SWITCHYARD_EXECUTION_HELPER",
    ] {
        require_env(key);
    }
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let db = tmp.path().join("mission.sqlite");
    let root = tmp.path().join("workspaces");
    std::fs::create_dir(&root).unwrap();
    init_repo(&repo);
    let db_arg = db.to_str().unwrap();
    let (code, created, error) = run_fixture(
        &[
            "mission",
            "create",
            "--runtime",
            "confined-pi",
            "--db",
            db_arg,
            "--repo",
            repo.to_str().unwrap(),
            "--issue",
            "227",
            "--objective",
            "die mid turn",
            "--acceptance",
            "reopen names the unsettled turn",
        ],
        Some("process-hold"),
    );
    assert_eq!(code, 0, "{error}");
    let mission = created["mission"]["missionId"].as_str().unwrap();
    let attempt = created["mission"]["attemptId"].as_str().unwrap();
    let (code, prepared, error) = run_fixture(
        &[
            "mission",
            "workspace",
            "--runtime",
            "confined-pi",
            "--db",
            db_arg,
            "--mission",
            mission,
            "--attempt",
            attempt,
            "--root",
            root.to_str().unwrap(),
        ],
        Some("process-hold"),
    );
    assert_eq!(code, 0, "{error}");
    assert_eq!(prepared["workspace"]["state"], "ready");
    let frozen = switchyard_core::read_attempt_freeze(Path::new(db_arg), mission).unwrap();
    let digest = switchyard_core::bound_plan_digest("fixture plan", attempt, &frozen).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute(
        "UPDATE missions SET phase='awaiting_plan_approval' WHERE id=?1",
        [mission],
    )
    .unwrap();
    conn.execute(
        "UPDATE attempts SET frozen_inputs_json=?1, plan_body='fixture plan', plan_digest=?2 WHERE id=?3",
        rusqlite::params![frozen, digest, attempt],
    )
    .unwrap();
    drop(conn);
    let (code, status, error) = run_fixture(
        &[
            "mission",
            "status",
            "--runtime",
            "confined-pi",
            "--db",
            db_arg,
            "--mission",
            mission,
        ],
        Some("process-hold"),
    );
    assert_eq!(code, 0, "{error}");
    let revision = status["missions"][0]["revision"]
        .as_u64()
        .unwrap()
        .to_string();
    let payload = json!({"planDigest": digest}).to_string();
    let mut child = Command::new(bin())
        .args([
            "mission",
            "command",
            "--runtime",
            "confined-pi",
            "--db",
            db_arg,
            "--mission",
            mission,
            "--kind",
            "approve_plan",
            "--expected-revision",
            &revision,
            "--payload",
            &payload,
        ])
        .env("SWITCHYARD_CONFINED_FIXTURE", "process-hold")
        .env_remove("SWITCHYARD_MODEL_ENDPOINT")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Every Linux effect row: method, state, released, entered, receipt kept.
    let effect_rows = |db: &Path| -> Vec<(String, String, bool, bool, bool)> {
        let Ok(conn) = rusqlite::Connection::open(db) else {
            return Vec::new();
        };
        let Ok(mut statement) = conn.prepare(
            "SELECT json_extract(request_json, '$.operation.method'), state,
                    released_at IS NOT NULL, entered_at IS NOT NULL, receipt_json IS NOT NULL
             FROM linux_execution_effects ORDER BY created_at, operation_id",
        ) else {
            return Vec::new();
        };
        statement
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .map(|rows| rows.filter_map(|row| row.ok()).collect())
            .unwrap_or_default()
    };
    // The held tool: one process start, released and entered, running, with
    // no receipt. Under `process-hold` this is where the row rests for as
    // long as the process is held. A row count would also be true while the
    // start is only prepared or only released, which are other windows with
    // other outcomes.
    let held = vec![(
        "exec_start".to_string(),
        "running".to_string(),
        true,
        true,
        false,
    )];
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let phase: String = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("SELECT phase FROM missions WHERE id=?1", [mission], |row| {
                row.get(0)
            })
            .unwrap_or_default();
        if phase == "implementing" && effect_rows(&db) == held {
            break;
        }
        match child.try_wait().unwrap() {
            Some(status) => {
                let output = child.wait_with_output().unwrap();
                panic!(
                    "turn ended before SIGKILL: {status} phase={phase} stderr={}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            None => panic!("process-hold did not enter the turn"),
        }
    }
    let status = Command::new("kill")
        .args(["-KILL", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    let killed = child.wait_with_output().unwrap();
    assert!(!killed.status.success());
    // The host is dead, so the row can no longer move. It is the held tool.
    assert_eq!(
        effect_rows(&db),
        held,
        "the kill did not land while the tool was held"
    );
    // What a later review or publication is bound to. Recovery reports the
    // turn the dead generation left open and must not put it here.
    let content_digest = |db: &Path| -> String {
        rusqlite::Connection::open(db)
            .unwrap()
            .query_row(
                "SELECT content_digest FROM missions WHERE id=?1",
                [mission],
                |row| row.get(0),
            )
            .unwrap()
    };
    let digest_before_recovery = content_digest(&db);
    assert!(!digest_before_recovery.is_empty());
    let (code, recovered, error) = run_fixture(
        &[
            "mission",
            "recover",
            "--runtime",
            "confined-pi",
            "--db",
            db_arg,
            "--mission",
            mission,
        ],
        Some("process-hold"),
    );
    let recovered_text = format!("{recovered} {error}");
    assert!(
        !recovered_text.contains("bridge: busy"),
        "reopen must not surface bridge: busy ({code}): {recovered_text}"
    );
    let (code, status, error) = run_fixture(
        &[
            "mission",
            "status",
            "--runtime",
            "confined-pi",
            "--db",
            db_arg,
            "--mission",
            mission,
        ],
        Some("process-hold"),
    );
    assert_eq!(code, 0, "{error}");
    assert_eq!(
        status["missions"][0]["phase"], "needs_attention",
        "{status}"
    );
    assert_eq!(
        status["missions"][0]["attentionReason"], "unsettled_turn",
        "{status}"
    );
    let (payload, turn): (String, Option<String>) = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT payload_canonical, runtime_receipt_json FROM commands WHERE kind='detect_uncertainty' ORDER BY created_at DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert!(payload.contains("unsettled_turn"), "{payload}");
    assert!(payload.contains("contentDigest"), "{payload}");
    // The fact carries no digest, so the mission keeps the one it had. The
    // turn is in the supervisor receipt of the fact.
    let fact: Value = serde_json::from_str(&payload).unwrap();
    assert!(fact["body"]["contentDigest"].is_null(), "{fact}");
    assert_eq!(
        content_digest(&db),
        digest_before_recovery,
        "recovery replaced the content digest"
    );
    assert_eq!(
        status["missions"][0]["contentDigest"], digest_before_recovery,
        "{status}"
    );
    let turn: Value = serde_json::from_str(&turn.expect("the turn evidence")).unwrap();
    assert!(
        turn["unsettledTurn"]
            .as_str()
            .is_some_and(|turn| !turn.is_empty()),
        "{turn}"
    );
    // One fact. The reconcile that followed the open found the same row and
    // added none of its own.
    let facts: i64 = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM commands WHERE kind='detect_uncertainty'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(facts, 1, "{status}");
    // The effect is quarantined and keeps blocking. It is not settled.
    assert_eq!(
        effect_rows(&db),
        vec![(
            "exec_start".to_string(),
            "uncertain".to_string(),
            true,
            true,
            false,
        )],
        "{status}"
    );
    assert_eq!(status["missions"][0]["executionBlocked"], true, "{status}");
    assert_eq!(
        status["missions"][0]["permittedRecoveryTarget"], "implementing",
        "{status}"
    );
    // Recovery sent no work. Pi holds the one submission the dead process
    // made, and its schedule was never resumed, which any submit would do.
    let observation = &status["missions"][0]["piHost"]["observation"];
    assert_eq!(observation["unsettledSubmissionCount"], 1, "{status}");
    assert_eq!(observation["scheduling"], "paused", "{status}");
    assert_eq!(
        observation["liveRun"], turn["unsettledTurn"],
        "the recorded turn is not the one Pi holds open: {status}"
    );
    let revision = status["missions"][0]["revision"]
        .as_u64()
        .unwrap()
        .to_string();
    let (code, cancelled, error) = run_fixture(
        &[
            "mission",
            "command",
            "--runtime",
            "confined-pi",
            "--db",
            db_arg,
            "--mission",
            mission,
            "--kind",
            "cancel",
            "--expected-revision",
            &revision,
        ],
        Some("process-hold"),
    );
    assert_eq!(code, 0, "{error}");
    assert_eq!(cancelled["mission"]["phase"], "cancelled", "{cancelled}");
    let export =
        switchyard_core::Host::export_document(Path::new(db_arg), mission, "s2-2").unwrap();
    let receipt = export["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|command| command["kind"] == "confirm_cancelled")
        .expect("confirm_cancelled")["receipt"]
        .clone();
    assert_eq!(receipt["proven"], true, "{receipt}");
}

/// A terminal of the test's own. The command attached to it leads a session
/// with this as its controlling terminal, so its process group is the
/// foreground group, and a Ctrl-C typed here goes to that group. The other
/// SIGINT tests signal one pid, which is not what a terminal does.
struct Terminal(OwnedFd);

impl Terminal {
    fn attach(command: &mut Command) -> Self {
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: the descriptors are checked before they are owned. The
        // closure only makes the two system calls between fork and exec, and
        // stdin is the terminal by then.
        unsafe {
            let opened = libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert_eq!(opened, 0, "{}", std::io::Error::last_os_error());
            let (master, slave) = (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave));
            for fd in [&master, &slave] {
                let set = libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
                assert_eq!(set, 0, "{}", std::io::Error::last_os_error());
            }
            command.stdin(slave).pre_exec(|| {
                if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
            Self(master)
        }
    }

    /// Type Ctrl-C. The foreground group has to be the one `host` leads,
    /// with nothing in it but `host` and what it started.
    fn ctrl_c(&self, host: u32) {
        // SAFETY: reads the foreground group of an open terminal.
        let foreground = unsafe { libc::tcgetpgrp(self.0.as_raw_fd()) };
        assert_eq!(u32::try_from(foreground).unwrap(), host);
        let all = processes();
        let ours = below(&all, host);
        for process in &all {
            assert!(
                process.group != host || ours.contains(process),
                "{process:?} is not of this test"
            );
        }
        let typed = std::fs::File::from(self.0.try_clone().unwrap()).write(b"\x03");
        assert_eq!(typed.unwrap(), 1);
    }
}

/// A process that has not ended. A zombie has.
#[derive(Clone, Debug, PartialEq)]
struct Process {
    pid: u32,
    /// With the pid, this names one process also after the pid is reused.
    start: String,
    parent: u32,
    group: u32,
}

fn process(pid: u32) -> Option<Process> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<_> = stat.rsplit_once(") ")?.1.split_whitespace().collect();
    if matches!(fields[0], "Z" | "X") {
        return None;
    }
    Some(Process {
        pid,
        start: fields[19].to_owned(),
        parent: fields[1].parse().ok()?,
        group: fields[2].parse().ok()?,
    })
}

fn processes() -> Vec<Process> {
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|entry| process(entry.file_name().to_str()?.parse().ok()?))
        .collect()
}

/// `root` and everything below it.
fn descendants(root: u32) -> Vec<Process> {
    below(&processes(), root)
}

fn below(all: &[Process], root: u32) -> Vec<Process> {
    let mut found: Vec<Process> = all.iter().filter(|p| p.pid == root).cloned().collect();
    let mut next = 0;
    while next < found.len() {
        let parent = found[next].pid;
        found.extend(all.iter().filter(|p| p.parent == parent).cloned());
        next += 1;
    }
    found
}

/// None of `started` is left, and every leaf reads empty or was removed,
/// which the kernel allows only for an empty one.
fn assert_no_survivors(started: &[Process], leaves: &[&Path]) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left: Vec<_> = started
            .iter()
            .filter(|was| process(was.pid).is_some_and(|now| now.start == was.start))
            .collect();
        let populated: Vec<_> = leaves
            .iter()
            .filter(|leaf| {
                std::fs::read_to_string(leaf.join("cgroup.events"))
                    .is_ok_and(|events| !events.lines().any(|line| line == "populated 0"))
            })
            .collect();
        if left.is_empty() && populated.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "survivors {left:?}, populated leaves {populated:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The one process start of a held wait, once its writer is running.
struct HeldWriter {
    supervisor: u32,
    leaf: std::path::PathBuf,
}

fn held_writer(db: &Path, child: &mut Reaped) -> HeldWriter {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let running = rusqlite::Connection::open(db).unwrap().query_row(
            "SELECT launcher_pid, cgroup_path FROM linux_execution_effects WHERE state='running'",
            [],
            |row| Ok((row.get(0)?, row.get::<_, String>(1)?)),
        );
        if let Ok((supervisor, leaf)) = running {
            return HeldWriter {
                supervisor,
                leaf: leaf.into(),
            };
        }
        child.running("its writer ran");
        assert!(Instant::now() < deadline, "no writer is running");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// State and receipt of the one writer row.
fn writer_outcome(db: &Path) -> (String, Option<Value>) {
    rusqlite::Connection::open(db)
        .unwrap()
        .query_row(
            "SELECT state, receipt_json FROM linux_execution_effects",
            [],
            |row| Ok((row.get(0)?, row.get::<_, Option<String>>(1)?)),
        )
        .map(|(state, receipt)| (state, receipt.map(|r| serde_json::from_str(&r).unwrap())))
        .unwrap()
}

/// The outer process and the leaf of the bridge that is up.
fn bridge_process(db: &Path) -> (Process, std::path::PathBuf) {
    let record = bridge_record(db).expect("a bridge record");
    let pid = record["supervisor"]["pid"].as_u64().expect("bridge pid");
    let process = process(u32::try_from(pid).unwrap()).expect("the bridge is running");
    assert_eq!(record["supervisor"]["start"], process.start, "{record}");
    let leaf = record["cgroup"]["path"].as_str().expect("bridge leaf");
    (process, leaf.into())
}

/// The command reported a confirmed cancel, and the ledger holds the proof.
fn assert_cancelled_with_proof(output: &std::process::Output, db: &Path, mission: &str) {
    let stdout = serde_json::from_slice::<Value>(&output.stdout).unwrap_or(Value::Null);
    assert!(
        output.status.success(),
        "stderr {} stdout {stdout}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout["composedScenario"], "cancelled", "{stdout}");
    assert_eq!(stdout["mission"]["phase"], "cancelled", "{stdout}");
    let export = switchyard_core::Host::export_document(db, mission, "s2-2").unwrap();
    let commands = export["commands"].as_array().unwrap();
    let receipt = &commands
        .iter()
        .find(|command| command["kind"] == "confirm_cancelled")
        .expect("confirm_cancelled")["receipt"];
    assert_eq!(receipt["proven"], true, "{receipt}");
    assert!(receipt["cgroup"].is_object(), "{receipt}");
    // The host ended the bridge and proved it, in its own record as well.
    let record = bridge_record(db).unwrap();
    assert_eq!(record["phase"], "stopped", "{record}");
    assert_eq!(record["termination"]["proven"], true, "{record}");
}

/// Ctrl-C typed at the terminal while a writer is held (#249). Only the host
/// gets it. The stop path then closes the supervisor's stdin, and what the
/// supervisor writes about the writer it ended is the receipt. The
/// supervisor used to die of the same Ctrl-C, and the row ended `uncertain`
/// with no receipt.
#[test]
fn cli_terminal_ctrl_c_with_a_writer_held_keeps_the_supervisors_receipt() {
    let mut terminal = None;
    let HeldWait {
        _tmp,
        db,
        mission,
        child,
    } = held_foreground_wait_with(|command| terminal = Some(Terminal::attach(command)));
    let terminal = terminal.unwrap();
    let mut child = Reaped(Some(child));
    let writer = held_writer(&db, &mut child);
    let (bridge, bridge_leaf) = bridge_process(&db);
    let host = child.running("Ctrl-C");
    let started = descendants(host);
    for pid in [writer.supervisor, bridge.pid] {
        assert!(started.iter().any(|p| p.pid == pid), "{pid}: {started:?}");
    }

    terminal.ctrl_c(host);

    let output = child.finish();
    assert_cancelled_with_proof(&output, &db, &mission);
    let (state, receipt) = writer_outcome(&db);
    assert_eq!(state, "completed", "{receipt:?}");
    let receipt = receipt.expect("the writer's receipt");
    assert_eq!(receipt["disposition"], "cancelled", "{receipt}");
    // Only the supervisor's own result says these. The receipt the host
    // writes when there is no result has the disposition alone.
    assert_eq!(receipt["result"]["disposition"], "cancelled", "{receipt}");
    assert_eq!(receipt["result"]["workloadEntered"], true, "{receipt}");
    assert_eq!(receipt["result"]["quiescenceProven"], true, "{receipt}");
    assert_eq!(
        receipt["cgroup"]["path"].as_str().map(Path::new),
        Some(writer.leaf.as_path()),
        "{receipt}"
    );
    assert_no_survivors(&started, &[&writer.leaf, &bridge_leaf]);
}

/// The same Ctrl-C while the model holds the turn and no writer is in
/// flight. The bridge must not get it: the stop path ends the bridge.
///
/// This test holds the write lock of the ledger from before the key until it
/// has looked. The host cannot admit the cancel in between, so it has
/// stopped nothing yet, and a bridge that is gone was ended by the signal.
#[test]
fn cli_terminal_ctrl_c_with_no_writer_leaves_the_bridge_to_the_stop_path() {
    for key in CONFINED_ENV {
        require_env(key);
    }
    let stub = ModelStub::start(BriefReply::Hold);
    let product = product_mission(&stub);
    let db_arg = product.db.to_str().unwrap();
    let (code, status, error) = run(&[
        "mission",
        "status",
        "--db",
        db_arg,
        "--mission",
        &product.mission,
    ]);
    assert_eq!(code, 0, "{error}");
    let revision = status["missions"][0]["revision"].as_u64().unwrap();
    let mut command = Command::new(bin());
    command
        .args(["mission", "command", "--runtime", "confined-pi"])
        .args(["--model-endpoint", stub.endpoint.as_str(), "--db", db_arg])
        .args(["--mission", &product.mission, "--kind", "approve_plan"])
        .args(["--expected-revision", &revision.to_string()])
        .args([
            "--payload",
            &json!({"planDigest": product.digest}).to_string(),
        ])
        .env_remove("SWITCHYARD_MODEL_ENDPOINT")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let terminal = Terminal::attach(&mut command);
    let mut child = Reaped(Some(command.spawn().unwrap()));
    // The turn is open: the model has the brief and does not answer, and Pi
    // has acknowledged the work.
    stub.brief_request();
    assert!(stub.holding());
    let count = |conn: &rusqlite::Connection, sql: &str| -> i64 {
        conn.query_row(sql, [], |row| row.get(0)).unwrap()
    };
    let ledger = rusqlite::Connection::open(&product.db).unwrap();
    ledger.busy_timeout(Duration::from_secs(10)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while count(
        &ledger,
        "SELECT COUNT(*) FROM commands WHERE kind='approve_plan' AND state='acknowledged'",
    ) == 0
    {
        child.running("Pi acknowledged the plan");
        assert!(Instant::now() < deadline, "the plan was not acknowledged");
        std::thread::sleep(Duration::from_millis(20));
    }
    let host = child.running("Ctrl-C");
    let (bridge, bridge_leaf) = bridge_process(&product.db);
    let started = descendants(host);
    assert!(started.contains(&bridge), "{started:?}");

    ledger.execute_batch("BEGIN IMMEDIATE").unwrap();
    let locked = Instant::now();
    assert_eq!(
        count(&ledger, "SELECT COUNT(*) FROM linux_execution_effects"),
        0
    );
    assert_eq!(catches_sigint(host), Some(true));
    terminal.ctrl_c(host);
    // The handler restores the default disposition once it has set the stop.
    // The command's writes wait for this lock for 5 seconds at most.
    let deadline = locked + Duration::from_secs(4);
    while catches_sigint(host) != Some(false) {
        child.running("its handler ran");
        assert!(Instant::now() < deadline, "the handler did not run");
        std::thread::sleep(Duration::from_millis(1));
    }
    // The signal went to the group `host` leads. The bridge is not in it.
    assert_ne!(bridge.group, host, "the bridge is in the foreground group");
    assert_eq!(
        process(bridge.pid),
        Some(bridge),
        "the bridge ended before the host could stop it"
    );
    assert_eq!(bridge_record(&product.db).unwrap()["phase"], "opened");
    ledger.execute_batch("ROLLBACK").unwrap();
    drop(ledger);

    let output = child.finish();
    assert_cancelled_with_proof(&output, &product.db, &product.mission);
    assert_no_survivors(&started, &[&bridge_leaf]);
    stub.finish();
}

/// The loopback address of the stub's endpoint, as `127.0.0.1:port`.
fn endpoint_address(endpoint: &str) -> &str {
    endpoint
        .strip_prefix("http://")
        .and_then(|rest| rest.strip_suffix("/v1"))
        .expect("a stub endpoint")
}

/// What a confined command is handed and may open (#218): the files and
/// directories its settings name, the directory of the mission's ledger and
/// repository, and `/tmp`, where the host makes the directory of the model
/// proxy whatever the temporary directory is (`create_proxy_dir` in the
/// core). The planted tree stays closed.
///
/// `/tmp` is allowed whole, and that is wider than the host needs: by
/// reading, it makes one directory there, `/tmp/sy-<32 hex digits>`. So
/// these two tests do not notice a stray open of another file under `/tmp`,
/// nor a connection to a Unix socket there, which is where an agent's socket
/// usually is. The rule is to be narrowed to what a first run on the
/// confined host shows the cancel to open. That run prints the record
/// (`--show-output`).
fn allow_confined(observers: &mut locality::Observers, product: &ProductMission) {
    for key in CONFINED_ENV {
        observers.allow(Path::new(&require_env(key)));
    }
    observers.allow(product.db.parent().unwrap());
    observers.allow(Path::new("/tmp"));
}

/// `mission command --kind cancel` in a process of its own, with the
/// forwarder gone (#218).
///
/// The mission is `implementing`: its plan is approved and was never sent,
/// and no bridge is up. The model stub has ended. A listener that only
/// counts stands on its port, which is the endpoint frozen into the attempt.
/// The cancel opens a bridge to deliver the abort, stops it under the cgroup
/// proof and confirms.
///
/// It is observed from outside (`support/locality.rs`). The host looks up no
/// name, makes no network connection and sends no datagram. It opens nothing
/// outside what a confined command is handed ([`allow_confined`]) and the
/// system trees. Nothing opens a planted credential file, and nothing
/// connects to the agent socket or to the endpoint. The bridge's own record
/// agrees: its splice was granted no connection and made none.
///
/// The record is of the host process and of what inherits its environment.
/// The bridge launcher, `git` and the version checks start with a cleared
/// environment and are not in it: for them the watch on the planted files
/// and the two listeners are the observers. A Linux-execution supervisor
/// would inherit the environment and be in the record. By reading, this
/// cancel starts none: the plan was never sent, so no tool ran.
///
/// The record itself is held to be there: the one observed command is in it
/// from the library's start to the process's exit, and it has the open of
/// the mission's ledger.
#[test]
fn cli_cancel_with_the_forwarder_gone_is_local() {
    for key in CONFINED_ENV {
        require_env(key);
    }
    let stub = ModelStub::start(BriefReply::Close);
    let product = product_mission(&stub);
    let db_arg = product.db.to_str().unwrap();
    let endpoint = stub.endpoint.clone();
    let command = |kind: &'static str, revision: String| {
        let mut command = Command::new(bin());
        command
            .args(["mission", "command", "--runtime", "confined-pi"])
            .args(["--model-endpoint", endpoint.as_str(), "--db", db_arg])
            .args(["--mission", product.mission.as_str(), "--kind", kind])
            .args(["--expected-revision", revision.as_str()])
            .env_remove("SWITCHYARD_MODEL_ENDPOINT")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    };
    let phase_and_revision = || {
        let (code, status, error) = run(&[
            "mission",
            "status",
            "--db",
            db_arg,
            "--mission",
            &product.mission,
        ]);
        assert_eq!(code, 0, "{error}");
        let mission = &status["missions"][0];
        (
            mission["phase"].as_str().unwrap().to_string(),
            mission["revision"].as_u64().unwrap().to_string(),
        )
    };
    let approved = command("approve_plan", phase_and_revision().1)
        .args([
            "--payload",
            &json!({"planDigest": product.digest}).to_string(),
        ])
        .arg("--persist-only")
        .output()
        .unwrap();
    assert!(
        approved.status.success(),
        "{}",
        String::from_utf8_lossy(&approved.stderr)
    );
    let (phase, revision) = phase_and_revision();
    assert_eq!(phase, "implementing");
    let earlier = bridge_control(&product.db);
    assert!(
        earlier.as_ref().is_none_or(|(_, phase)| phase != "opened"),
        "an earlier invocation left its bridge open: {earlier:?}"
    );
    assert!(
        stub.requests().is_empty(),
        "the model was asked before the cancel: {:?}",
        stub.requests()
    );
    // The forwarder goes away, and the tripwire takes its place.
    let port: u16 = endpoint_address(&endpoint)
        .rsplit_once(':')
        .unwrap()
        .1
        .parse()
        .unwrap();
    stub.finish();
    let watched = tempfile::tempdir().unwrap();
    let mut observers = locality::Observers::start(watched.path(), Some(port));
    assert_eq!(observers.endpoint(), endpoint);
    allow_confined(&mut observers, &product);

    let mut cancel = command("cancel", revision);
    observers.attach(&mut cancel);
    let output = cancel.output().unwrap();
    assert_eq!(observers.commands(), 1, "the one cancel");
    observers.assert_opened(&product.db);

    let stdout = serde_json::from_slice::<Value>(&output.stdout).unwrap_or(Value::Null);
    assert!(
        output.status.success(),
        "stderr {} stdout {stdout}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout["mission"]["phase"], "cancelled", "{stdout}");
    let export =
        switchyard_core::Host::export_document(&product.db, &product.mission, "s2-2").unwrap();
    let receipt = &export["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|command| command["kind"] == "confirm_cancelled")
        .expect("confirm_cancelled")["receipt"];
    assert_eq!(receipt["proven"], true, "{receipt}");
    let record = bridge_record(&product.db).unwrap();
    assert_eq!(record["phase"], "stopped", "{record}");
    assert_eq!(record["termination"]["proven"], true, "{record}");
    assert_eq!(record["modelEgressHistory"]["allowance"], 0, "{record}");
    assert_eq!(record["modelEgress"]["accepted"], 0, "{record}");
    observers.assert_silent("the cancel");
}

/// Ctrl-C while the model holds the turn (#218). The host that sent the work
/// is the one that cancels, so its connection to the model is still open.
///
/// The library saw that connection being made, which shows that it is in the
/// host. From the signal on the host makes no other one, sends no datagram
/// and opens nothing outside what a confined command is handed
/// ([`allow_confined`]) and the system trees. In the whole invocation it
/// looks up no name and nothing opens a planted credential file or connects
/// to the agent socket. The model is not asked again.
///
/// The host is in the record to its exit as well, and the record still
/// begins with what it held when the signal was sent. By reading, the model
/// holds the turn before any tool runs, so no supervisor that would inherit
/// the environment is started.
#[test]
fn cli_ctrl_c_mid_turn_cancels_locally() {
    for key in CONFINED_ENV {
        require_env(key);
    }
    let stub = ModelStub::start(BriefReply::Hold);
    let product = product_mission(&stub);
    let db_arg = product.db.to_str().unwrap();
    let watched = tempfile::tempdir().unwrap();
    let mut observers = locality::Observers::start(watched.path(), None);
    allow_confined(&mut observers, &product);
    let (code, status, error) = run(&[
        "mission",
        "status",
        "--db",
        db_arg,
        "--mission",
        &product.mission,
    ]);
    assert_eq!(code, 0, "{error}");
    let revision = status["missions"][0]["revision"].as_u64().unwrap();
    let mut command = Command::new(bin());
    command
        .args(["mission", "command", "--runtime", "confined-pi"])
        .args(["--model-endpoint", stub.endpoint.as_str(), "--db", db_arg])
        .args(["--mission", &product.mission, "--kind", "approve_plan"])
        .args(["--expected-revision", &revision.to_string()])
        .args([
            "--payload",
            &json!({"planDigest": product.digest}).to_string(),
        ])
        .env_remove("SWITCHYARD_MODEL_ENDPOINT")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    observers.attach(&mut command);
    let mut child = Reaped(Some(command.spawn().unwrap()));
    // The turn is open: the model has the brief and does not answer, and Pi
    // has acknowledged the work.
    stub.brief_request();
    assert!(stub.holding());
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let acknowledged: i64 = rusqlite::Connection::open(&product.db)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM commands WHERE kind='approve_plan' AND state='acknowledged'",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        if acknowledged > 0 {
            break;
        }
        child.running("Pi acknowledged the plan");
        assert!(Instant::now() < deadline, "the plan was not acknowledged");
        std::thread::sleep(Duration::from_millis(20));
    }
    let host = child.running("Ctrl-C");
    assert_eq!(catches_sigint(host), Some(true));
    let asked = stub.requests().len();
    let before = observers.mark();
    let splice = format!("connect {}", endpoint_address(&stub.endpoint));
    assert!(
        before.connections().contains(&splice),
        "the library did not see the host connect to the model: {:?}",
        before.connections()
    );

    let status = Command::new("kill")
        .args(["-INT", &host.to_string()])
        .status()
        .unwrap();
    assert!(status.success());

    let output = child.finish();
    assert_cancelled_with_proof(&output, &product.db, &product.mission);
    assert_eq!(
        stub.requests().len(),
        asked,
        "the model was asked again after Ctrl-C"
    );
    assert_eq!(
        observers.commands(),
        1,
        "the one command that was cancelled"
    );
    observers.assert_opened(&product.db);
    observers.assert_silent_since("the Ctrl-C cancel", &before);
    stub.finish();
}

/// Neither the supervisor nor the bridge is in the host's process group, and
/// both still end with a host that is killed. There is no terminal here that
/// could end them with a hangup. Nobody captured the writer's outcome, so
/// recovery keeps it unknown.
#[test]
fn cli_host_sigkill_with_a_writer_held_leaves_no_survivor() {
    let HeldWait {
        _tmp,
        db,
        mission,
        child,
    } = held_foreground_wait();
    let mut child = Reaped(Some(child));
    let writer = held_writer(&db, &mut child);
    let (bridge, bridge_leaf) = bridge_process(&db);
    let host = child.running("SIGKILL");
    let started = descendants(host);
    for pid in [writer.supervisor, bridge.pid] {
        let member = started.iter().find(|p| p.pid == pid).expect("started");
        assert_eq!(member.group, pid, "it leads no group of its own");
    }

    // SIGKILL to the pid of the host alone.
    drop(child);

    assert_no_survivors(&started, &[&writer.leaf, &bridge_leaf]);
    assert_eq!(writer_outcome(&db), ("running".into(), None));
    run_fixture(
        &[
            "mission",
            "recover",
            "--runtime",
            "confined-pi",
            "--db",
            db.to_str().unwrap(),
            "--mission",
            &mission,
        ],
        Some("process-hold"),
    );
    assert_eq!(writer_outcome(&db), ("uncertain".into(), None));
}

/// The writer ends by itself, and the operator types Ctrl-C before anybody
/// has looked (#249, #250). The cancel completes, and the writer keeps the
/// end it had.
///
/// The supervisor is stopped with SIGSTOP while the writer ends and the host
/// closes its stdin, and is let go within the two seconds the host waits for
/// it. So it finds the exit and the stop together. The held writer has no
/// quick end of its own, so its last command is killed from outside:
/// Bubblewrap reports that as exit code 137, which no stop produces.
#[test]
fn cli_terminal_ctrl_c_after_the_writer_ended_keeps_its_own_result() {
    let mut terminal = None;
    let HeldWait {
        _tmp,
        db,
        mission,
        child,
    } = held_foreground_wait_with(|command| terminal = Some(Terminal::attach(command)));
    let terminal = terminal.unwrap();
    let mut child = Reaped(Some(child));
    let writer = held_writer(&db, &mut child);
    let (_, bridge_leaf) = bridge_process(&db);
    let host = child.running("the writer ended");
    let named = |pid: u32, name: &str| {
        std::fs::read_to_string(format!("/proc/{pid}/cmdline"))
            .is_ok_and(|line| line.split('\0').eq(name.split(' ').chain([""])))
    };
    // The writer's shell reaches its last command a moment after `running`.
    let deadline = Instant::now() + Duration::from_secs(10);
    let last = loop {
        let below = descendants(writer.supervisor);
        if let Some(last) = below.iter().find(|p| named(p.pid, "sleep 30")) {
            break last.pid;
        }
        assert!(Instant::now() < deadline, "no last command: {below:?}");
        std::thread::sleep(Duration::from_millis(5));
    };
    let started = descendants(host);
    let launcher = started
        .iter()
        .find(|p| p.parent == writer.supervisor)
        .expect("the writer's launcher")
        .pid;
    let supervisor = i32::try_from(writer.supervisor).unwrap();
    let stdin = std::fs::read_link(format!("/proc/{supervisor}/fd/0")).unwrap();
    let signal = |pid: i32, signal| {
        // SAFETY: both processes were just seen below this test's host.
        assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
    };
    signal(supervisor, libc::SIGSTOP);
    signal(i32::try_from(last).unwrap(), libc::SIGKILL);
    let deadline = Instant::now() + Duration::from_secs(10);
    while process(launcher).is_some() {
        assert!(Instant::now() < deadline, "the writer did not end");
        std::thread::sleep(Duration::from_millis(1));
    }

    terminal.ctrl_c(host);

    let holds_stdin = || {
        std::fs::read_dir(format!("/proc/{host}/fd")).is_ok_and(|fds| {
            fds.flatten()
                .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|open| open == stdin))
        })
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    while holds_stdin() {
        assert!(
            Instant::now() < deadline,
            "the host did not stop the writer"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    signal(supervisor, libc::SIGCONT);

    let output = child.finish();
    assert_cancelled_with_proof(&output, &db, &mission);
    let (state, receipt) = writer_outcome(&db);
    assert_eq!(state, "completed", "{receipt:?}");
    let receipt = receipt.expect("the writer's receipt");
    let result = &receipt["result"];
    assert_eq!(result["disposition"], "runtime_failure", "{receipt}");
    assert_eq!(result["exitCode"], 137, "{receipt}");
    assert_ne!(receipt["disposition"], "cancelled", "{receipt}");
    let rows: i64 = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM linux_execution_effects", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(rows, 1, "the writer was started again");
    assert_no_survivors(&started, &[&writer.leaf, &bridge_leaf]);
}

/// The `rust-verify.v1` definition, as `crates/switchyard/tests/cli.rs` has it.
const RUST_VERIFY: &str = concat!(
    r#"{"allowedPaths":["crates/*/tests/**","docs/**"],"argv":["./scripts/rust-verify.sh"],"#,
    r#""confinement":"linux-bubblewrap-0.9.0","deniedPaths":["crates/switchyard-core/tests/pi_bridge.rs","#,
    r#""crates/switchyard/tests/linux_execution.rs","crates/switchyard/tests/cli_confined.rs"],"#,
    r#""executes":true,"frozen":true,"id":"switchyard.verifier.rust-verify.v1","maxAddedLines":400,"#,
    r#""outputCapBytes":1048576,"timeoutSeconds":1800}"#
);

/// What the stub model writes: a test the verifier has to run. It is in the
/// allowed paths and formatted, and it checks the fixture crate.
const ADDED_TEST_PATH: &str = "crates/demo/tests/added.rs";
const ADDED_TEST: &str = "#[test]\nfn added_by_the_turn() {\n    assert_eq!(demo::kept(), 1);\n}\n";

/// A Cargo workspace whose `scripts/rust-verify.sh` runs the three commands
/// this repository's own one starts with. No dependency, so it builds offline.
fn init_cargo_repo(repo: &Path) {
    use std::os::unix::fs::PermissionsExt;
    init_repo(repo);
    let script = "scripts/rust-verify.sh";
    for (path, body) in [
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/demo\"]\nresolver = \"2\"\n",
        ),
        (
            "rust-toolchain.toml",
            "[toolchain]\nchannel = \"1.99.1\"\ncomponents = [\"rustfmt\", \"clippy\"]\nprofile = \"minimal\"\n",
        ),
        (
            script,
            "#!/usr/bin/env bash\nset -euo pipefail\ncd \"$(dirname \"$0\")/..\"\ncargo fmt --all -- --check\ncargo clippy --workspace --all-targets --locked -- -D warnings\ncargo test --workspace --locked\n",
        ),
        (
            "crates/demo/Cargo.toml",
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "crates/demo/src/lib.rs",
            "pub fn kept() -> i32 {\n    1\n}\n",
        ),
        (
            "crates/demo/tests/kept.rs",
            "#[test]\nfn kept() {\n    assert_eq!(demo::kept(), 1);\n}\n",
        ),
    ] {
        let path = repo.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
    std::fs::set_permissions(repo.join(script), std::fs::Permissions::from_mode(0o755)).unwrap();
    for (program, args) in [
        ("cargo", &["generate-lockfile", "--offline"][..]),
        ("git", &["add", "."][..]),
        ("git", &["commit", "-m", "fixture"][..]),
    ] {
        let output = Command::new(program)
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(output.status.success(), "{program} {args:?}: {output:?}");
    }
}

/// #220. One confined mission from create to a verifier PASS, each step its
/// own `switchyard` process, as an operator runs them. A stub on a loopback
/// port stands in for the model and nothing else is replaced: Pi runs in the
/// bridge, the write goes through the Rust owner, `request_verification`
/// settles the bridge under a cgroup proof, and `mission verify` runs the
/// frozen `rust-verify.v1` in its own sandbox over what the turn wrote.
#[test]
fn cli_confined_mission_settles_and_passes_the_real_verifier() {
    for key in CONFINED_ENV {
        require_env(key);
    }
    let stub = ModelStub::start(BriefReply::WriteFile {
        path: ADDED_TEST_PATH,
        content: ADDED_TEST,
    });
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let db = tmp.path().join("mission.sqlite");
    let root = tmp.path().join("workspaces");
    std::fs::create_dir(&root).unwrap();
    init_cargo_repo(&repo);
    let db_arg = db.to_str().unwrap();
    let cli = |command: &str, args: &[&str]| -> Value {
        let mut all = vec!["mission", command, "--runtime", "confined-pi"];
        all.extend(["--model-endpoint", stub.endpoint.as_str(), "--db", db_arg]);
        all.extend(args);
        let (code, reply, error) = run(&all);
        assert_eq!(code, 0, "{command} {args:?}: {error}");
        reply
    };
    let created = cli(
        "create",
        &[
            "--plan-source",
            "operator",
            "--verifier",
            RUST_VERIFY,
            "--repo",
            repo.to_str().unwrap(),
            "--issue",
            "220",
            "--objective",
            "add one test",
            "--acceptance",
            "the verifier passes",
        ],
    );
    let mission = created["mission"]["missionId"].as_str().unwrap();
    let attempt = created["mission"]["attemptId"].as_str().unwrap();
    let command = |kind: &str, payload: Value| -> Value {
        let status = cli("status", &["--mission", mission]);
        let revision = status["missions"][0]["revision"].as_u64().unwrap();
        cli(
            "command",
            &[
                "--mission",
                mission,
                "--kind",
                kind,
                "--expected-revision",
                &revision.to_string(),
                "--payload",
                &payload.to_string(),
            ],
        )
    };
    let prepared = cli(
        "workspace",
        &[
            "--mission",
            mission,
            "--attempt",
            attempt,
            "--root",
            root.to_str().unwrap(),
        ],
    );
    assert_eq!(prepared["workspace"]["state"], "ready", "{prepared}");
    let workspace = Path::new(prepared["workspace"]["path"].as_str().unwrap());
    command("start_planning", json!({}));
    let plan = tmp.path().join("plan.txt");
    std::fs::write(&plan, "add one test\n").unwrap();
    let filed = cli(
        "plan",
        &[
            "--mission",
            mission,
            "--file",
            plan.to_str().unwrap(),
            "--quiescent",
            "true",
        ],
    );
    assert_eq!(filed["phase"], "awaiting_plan_approval", "{filed}");
    assert!(stub.requests().is_empty(), "{:?}", stub.requests());

    // The turn. The foreground wait returns when Pi is idle.
    let approved = command(
        "approve_plan",
        json!({"planDigest": filed["mission"]["planDigest"]}),
    );
    assert_eq!(approved["composedScenario"], "complete", "{approved}");
    assert_eq!(approved["mission"]["phase"], "implementing", "{approved}");
    let effects = approved["mission"]["linuxExecutionEffects"]
        .as_array()
        .unwrap();
    assert_eq!(effects.len(), 1, "{approved}");
    assert_eq!(effects[0]["method"], "write_file", "{approved}");
    assert_eq!(effects[0]["state"], "completed", "{approved}");
    assert_eq!(effects[0]["simulated"], false, "{approved}");
    assert_eq!(effects[0]["receiptRetained"], true, "{approved}");
    assert_eq!(
        std::fs::read_to_string(workspace.join(ADDED_TEST_PATH)).unwrap(),
        ADDED_TEST
    );
    // Two model calls: the one that asked for the write, and the one that
    // carried its result back.
    let requests = stub.requests();
    let results: Vec<usize> = requests.iter().map(|raw| tool_results(raw).len()).collect();
    assert_eq!(results, [0, 1], "{requests:?}");

    // Settlement. The host proves the bridge stopped and admits the fact.
    let settled = command("request_verification", json!({"quiescent": true}));
    assert_eq!(settled["mission"]["phase"], "verifying", "{settled}");
    assert!(settled["mission"]["attentionReason"].is_null(), "{settled}");
    assert_eq!(settled["mission"]["executionBlocked"], false, "{settled}");
    assert_eq!(
        settled["mission"]["piHost"]["lifecycle"]["termination"]["proven"], true,
        "{settled}"
    );
    let conn = rusqlite::Connection::open(&db).unwrap();
    let facts: Vec<String> = conn
        .prepare("SELECT origin FROM commands WHERE kind='request_verification'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(|origin| origin.unwrap())
        .collect();
    assert_eq!(facts, ["host_supervisor"], "{settled}");
    drop(conn);

    // The verifier, over the settled workspace.
    let verified = cli("verify", &["--mission", mission]);
    let (evidence, provenance): (String, String) = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT e.body_json, e.provenance_json FROM verifications v
             JOIN evidence e ON e.id = v.evidence_id
             WHERE v.mission_id = ?1 AND v.invalidated = 0 ORDER BY v.seq DESC LIMIT 1",
            [mission],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(verified["outcome"], "pass", "{evidence}");
    assert_eq!(
        verified["mission"]["phase"], "awaiting_review",
        "{verified}"
    );
    let evidence: Value = serde_json::from_str(&evidence).unwrap();
    assert_eq!(evidence["outcome"], "pass", "{evidence}");
    // The verifier ran the test this turn wrote, and not only the ones that
    // were there.
    assert!(
        evidence["stdoutTail"]
            .as_str()
            .is_some_and(|tail| tail.contains("test added_by_the_turn ... ok")),
        "{evidence}"
    );
    let provenance: Value = serde_json::from_str(&provenance).unwrap();
    assert_eq!(
        provenance["collector"], "switchyard-host-verifier",
        "{provenance}"
    );
    assert_eq!(provenance["bubblewrap"], "0.9.0", "{provenance}");
    // The model was not asked again, and the source repository is untouched.
    assert_eq!(stub.requests().len(), 2);
    assert!(!repo.join(ADDED_TEST_PATH).exists());
    let source = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["status", "--porcelain"])
        .output()
        .unwrap();
    assert!(
        source.status.success() && source.stdout.is_empty(),
        "{source:?}"
    );
    stub.finish();
}
