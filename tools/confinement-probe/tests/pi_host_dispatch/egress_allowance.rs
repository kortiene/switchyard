//! Mission allowance on the host model splice. The frozen cap is 40
//! connections for the whole mission. A refused connection is
//! `detect_uncertainty` / `runtime_budget_exhausted` and never a verification
//! request. Each generation's count reaches the next open, also when the
//! stop was not proven. A bridge opened while the mission sends no work gets
//! no connections and takes no work.
//!
//! The `answer` fixture never calls the model. The test connects to the
//! splice socket itself, so every count here is exact.
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use switchyard_core::{CommandBody, Host, ModelEndpoint, Phase};

use super::{
    World, admit, bridge, linux, lose_acknowledgement, request_verification, stored_command, until,
    verification_commands,
};

const FIXTURE: &str = "answer";
const FROZEN_CAP: usize = 40;

/// Loopback endpoint that answers every connection and counts it.
struct Endpoint {
    url: String,
    count: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Endpoint {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let connections = Arc::clone(&count);
        let flag = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // Counted before the reply, so a caller that has the
                        // reply also sees the count.
                        connections.fetch_add(1, Ordering::SeqCst);
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                        let mut request = Vec::new();
                        let mut buffer = [0u8; 256];
                        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                            match stream.read(&mut buffer) {
                                Ok(0) | Err(_) => break,
                                Ok(size) => request.extend_from_slice(&buffer[..size]),
                            }
                        }
                        let _ = stream.write_all(
                            b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        );
                        let _ = stream.shutdown(Shutdown::Both);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            url,
            count,
            stop,
            thread: Some(thread),
        }
    }

    fn count(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn configured(endpoint: &Endpoint) -> (World, Host) {
    let url = endpoint.url.clone();
    World::configured(FIXTURE, |_, config| {
        config.model_endpoint = Some(ModelEndpoint::parse(&url).unwrap());
    })
}

fn reopen(world: &World, endpoint: &Endpoint) -> Host {
    let mut config = bridge(&world.dir.path().join("bridge"));
    config.model_endpoint = Some(ModelEndpoint::parse(&endpoint.url).unwrap());
    Host::open_confined_pi(&world.db(), config, linux(None), FIXTURE).unwrap()
}

fn lifecycle(host: &Host, mission: &str) -> Value {
    host.snapshot(mission).unwrap().to_json()["piHost"]["lifecycle"].clone()
}

/// Host path of the splice socket of the generation that is open now.
fn splice_socket(host: &Host, mission: &str) -> PathBuf {
    let lifecycle = lifecycle(host, mission);
    PathBuf::from(
        lifecycle["proxyDirectory"]
            .as_str()
            .unwrap_or_else(|| panic!("no model splice: {lifecycle}")),
    )
    .join("endpoint.sock")
}

/// One connection through the splice. Returns what came back: the endpoint's
/// reply, or nothing when the splice closed the connection without dialing.
fn exchange(socket: &Path) -> Vec<u8> {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    // The splice may already have closed a refused connection.
    let _ = stream.write_all(b"GET /v1/models HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n");
    let _ = stream.shutdown(Shutdown::Write);
    let mut reply = Vec::new();
    let _ = stream.read_to_end(&mut reply);
    reply
}

/// Splice exactly `wanted` more connections. A connection the splice drops
/// because its in-flight table is briefly full is not counted and is retried.
fn splice(socket: &Path, endpoint: &Endpoint, wanted: usize) {
    let target = endpoint.count() + wanted;
    let deadline = Instant::now() + Duration::from_secs(30);
    while endpoint.count() < target {
        assert!(
            Instant::now() < deadline,
            "only {} of {target} connections reached the endpoint",
            endpoint.count()
        );
        if exchange(socket).is_empty() {
            thread::sleep(Duration::from_millis(20));
        }
    }
    assert_eq!(endpoint.count(), target);
}

/// The splice closes this connection without dialing the endpoint.
fn refused(socket: &Path, endpoint: &Endpoint) {
    let before = endpoint.count();
    assert!(
        exchange(socket).is_empty(),
        "a connection past the allowance got a reply"
    );
    thread::sleep(Duration::from_millis(100));
    assert_eq!(
        endpoint.count(),
        before,
        "a connection past the allowance reached the endpoint"
    );
}

fn idle(host: &mut Host, mission: &str) {
    host.dispatch_pending(mission).unwrap();
    until(host, mission, |value| {
        value["piHost"]["observation"]["runtimeIdle"] == true
    });
    assert_eq!(host.snapshot(mission).unwrap().phase, Phase::Implementing);
}

/// `modelEgressHistory` of a generation that has a splice: what earlier
/// generations accepted, whether one of them refused a connection, and the
/// allowance this generation's splice was granted.
fn history(accepted: u64, refused: bool, allowance: u64) -> Value {
    json!({
        "accepted": accepted, "unknown": false, "refused": refused,
        "splice": true, "allowance": allowance,
    })
}

/// The same for an open that sends no work: granted 0 and marked so, which
/// keeps a refusal on that splice from reading as exhaustion.
fn no_work_history(accepted: u64, refused: bool) -> Value {
    let mut value = history(accepted, refused, 0);
    value["noWork"] = json!(true);
    value
}

/// The last `continue` the ledger holds: state, request id, receipt.
fn latest_continue(world: &World) -> (String, String, Option<String>) {
    rusqlite::Connection::open(world.db())
        .unwrap()
        .query_row(
            "SELECT state, request_id, runtime_receipt_json FROM commands
             WHERE kind='continue' ORDER BY seq DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap()
}

fn session_record(world: &World) -> Value {
    let directory = std::fs::read_dir(world.dir.path().join("bridge"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("session-")
        })
        .unwrap();
    serde_json::from_slice(&std::fs::read(directory.join("current.json")).unwrap()).unwrap()
}

/// 40 connections are the frozen cap and are not exhaustion. The 41st is
/// refused without a dial. The next bridge call records
/// `runtime_budget_exhausted`. Cancel is the way out and keeps its proof.
#[test]
fn the_41st_model_connection_is_refused_and_recorded_as_budget_exhaustion() {
    let endpoint = Endpoint::new();
    let (world, mut host) = configured(&endpoint);
    idle(&mut host, &world.mission);
    let opened = lifecycle(&host, &world.mission);
    assert_eq!(
        opened["modelEgressHistory"],
        history(0, false, 40),
        "{opened}"
    );
    let socket = splice_socket(&host, &world.mission);
    splice(&socket, &endpoint, FROZEN_CAP);
    host.poll_runtime(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Implementing,
        "the 40th connection is inside the frozen cap"
    );
    refused(&socket, &endpoint);
    let exhausted = until(&mut host, &world.mission, |value| {
        value["phase"] == "needs_attention"
    });
    assert_eq!(
        exhausted["attentionReason"], "runtime_budget_exhausted",
        "{exhausted}"
    );
    assert!(request_verification(&mut host, &world.mission, false).is_err());
    assert!(verification_commands(&world.db(), &world.mission).is_empty());
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_pending(&world.mission).unwrap();
    let cancelled = host.snapshot(&world.mission).unwrap();
    assert_eq!(cancelled.phase, Phase::Cancelled);
    let closed = lifecycle(&host, &world.mission);
    assert_eq!(closed["termination"]["proven"], true, "{closed}");
    assert_eq!(
        closed["modelEgress"],
        json!({
            "allowance": 40, "accepted": 40, "refused": 1, "scope": "mission",
            "reason": "runtime_budget_exhausted",
        }),
        "{closed}"
    );
    assert_eq!(endpoint.count(), FROZEN_CAP);
}

/// The refusal has not been seen by any bridge call when the operator asks
/// for verification. Settle records `runtime_budget_exhausted`, from the
/// first bridge call it makes or from the final count after the stop. It
/// stops the bridge either way. No `request_verification` row exists.
#[test]
fn settle_after_a_refused_connection_does_not_admit_verification() {
    let endpoint = Endpoint::new();
    let (world, mut host) = configured(&endpoint);
    idle(&mut host, &world.mission);
    let socket = splice_socket(&host, &world.mission);
    splice(&socket, &endpoint, FROZEN_CAP);
    refused(&socket, &endpoint);
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Implementing,
        "no bridge call has run since the refusal"
    );
    let error = request_verification(&mut host, &world.mission, false).unwrap_err();
    assert_eq!(error.category(), "runtime_budget_exhausted", "{error}");
    let settled = host.snapshot(&world.mission).unwrap();
    assert_eq!(settled.phase, Phase::NeedsAttention);
    assert_eq!(
        settled.to_json()["attentionReason"],
        "runtime_budget_exhausted"
    );
    assert!(verification_commands(&world.db(), &world.mission).is_empty());
    let stopped = lifecycle(&host, &world.mission);
    assert_eq!(stopped["modelEgress"]["accepted"], 40, "{stopped}");
    assert_eq!(stopped["modelEgress"]["refused"], 1, "{stopped}");
    assert_eq!(
        stopped["modelEgress"]["reason"], "runtime_budget_exhausted",
        "{stopped}"
    );
    // A second request is refused the same way. It is still not admitted.
    assert!(request_verification(&mut host, &world.mission, false).is_err());
    assert!(verification_commands(&world.db(), &world.mission).is_empty());
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_pending(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelled
    );
    assert_eq!(endpoint.count(), FROZEN_CAP);
}

/// The stop proof fails, so `stop` returns an error. The count is in the
/// session record and in the host row anyway. The next generation adds it to
/// its history instead of marking the history unknown. That generation opens
/// while the mission is cancelling, so its own allowance is 0.
///
/// Pi acknowledged the cancel before the proof failed, so no stop is pending
/// afterwards. The mission still owes `confirm_cancelled`. The next owner
/// generation stops its own bridge under a fresh proof and admits it.
#[test]
fn the_connection_count_survives_an_unproven_stop() {
    let endpoint = Endpoint::new();
    let (world, mut host) = configured(&endpoint);
    idle(&mut host, &world.mission);
    let socket = splice_socket(&host, &world.mission);
    splice(&socket, &endpoint, 3);
    host.miss_bridge_leaf_for_test(&world.mission).unwrap();
    admit(&mut host, &world.mission, CommandBody::Cancel);
    let error = host.dispatch_pending(&world.mission).unwrap_err();
    assert!(error.to_string().contains("unproven"), "{error}");
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelling
    );
    assert_eq!(stored_command(&world.db(), "cancel").0, "acknowledged");
    let counted = json!({"allowance": 40, "accepted": 3, "refused": 0, "scope": "mission"});
    let row = lifecycle(&host, &world.mission);
    assert_eq!(row["termination"]["proven"], false, "{row}");
    assert_eq!(row["modelEgress"], counted, "{row}");
    assert_eq!(row["modelEgressHistory"], history(0, false, 40), "{row}");
    let record = session_record(&world);
    assert_eq!(record["modelEgress"], counted, "{record}");
    drop(host);

    let mut host = reopen(&world, &endpoint);
    host.poll_runtime(&world.mission).unwrap();
    let next = lifecycle(&host, &world.mission);
    assert_eq!(
        next["modelEgressHistory"],
        no_work_history(3, false),
        "{next}"
    );
    assert!(next.get("modelEgress").is_none(), "{next}");
    let socket = splice_socket(&host, &world.mission);
    refused(&socket, &endpoint);
    host.poll_runtime(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelling
    );
    // No stop is pending. The acknowledged cancel is confirmed on the proof
    // of this generation's bridge.
    host.dispatch_stops(&world.mission).unwrap();
    let cancelled = host.snapshot(&world.mission).unwrap();
    assert_eq!(cancelled.phase, Phase::Cancelled);
    let closed = lifecycle(&host, &world.mission);
    assert_eq!(closed["termination"]["proven"], true, "{closed}");
    let confirmed = cancelled.to_json()["commands"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|command| command["kind"] == "confirm_cancelled")
        .count();
    assert_eq!(confirmed, 1);
    drop(host);
    let record = session_record(&world);
    assert_eq!(
        record["modelEgress"],
        json!({
            "allowance": 0, "accepted": 0, "refused": 1, "scope": "mission",
            "reason": "runtime_budget_exhausted",
        }),
        "{record}"
    );
    assert_eq!(
        record["modelEgressHistory"],
        no_work_history(3, false),
        "{record}"
    );
    assert_eq!(endpoint.count(), 3);
}

/// The main property of the allowance: it is one number for the mission. A
/// generation uses part of it and stops. The next one is granted exactly
/// what is left, that many connections reach the endpoint, and the next one
/// is refused without a dial.
#[test]
fn a_reopened_bridge_is_granted_exactly_the_remaining_allowance() {
    const USED: usize = 15;
    let left = FROZEN_CAP - USED;
    let endpoint = Endpoint::new();
    let (world, mut host) = configured(&endpoint);
    idle(&mut host, &world.mission);
    let socket = splice_socket(&host, &world.mission);
    splice(&socket, &endpoint, USED);
    drop(host);
    let record = session_record(&world);
    assert_eq!(
        record["modelEgress"],
        json!({"allowance": 40, "accepted": USED, "refused": 0, "scope": "mission"}),
        "{record}"
    );

    let mut host = reopen(&world, &endpoint);
    host.poll_runtime(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Implementing
    );
    let opened = lifecycle(&host, &world.mission);
    assert_eq!(
        opened["modelEgressHistory"],
        history(USED as u64, false, left as u64),
        "{opened}"
    );
    let socket = splice_socket(&host, &world.mission);
    splice(&socket, &endpoint, left);
    assert_eq!(endpoint.count(), FROZEN_CAP);
    host.poll_runtime(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Implementing,
        "the last connection of the remainder is inside the frozen cap"
    );
    refused(&socket, &endpoint);
    let exhausted = until(&mut host, &world.mission, |value| {
        value["phase"] == "needs_attention"
    });
    assert_eq!(
        exhausted["attentionReason"], "runtime_budget_exhausted",
        "{exhausted}"
    );
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_pending(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelled
    );
    let closed = lifecycle(&host, &world.mission);
    assert_eq!(
        closed["modelEgress"],
        json!({
            "allowance": left, "accepted": left, "refused": 1, "scope": "mission",
            "reason": "runtime_budget_exhausted",
        }),
        "{closed}"
    );
    assert_eq!(endpoint.count(), FROZEN_CAP);
}

/// The splice refuses a connection and the host goes away before any bridge
/// call has seen it. The refusal is in the session record. The next owner
/// generation is asked for verification straight away, with no poll in
/// between. Its bridge gets no connections and verification is not admitted.
#[test]
fn a_refusal_survives_a_host_drop_and_the_next_generation_does_not_verify() {
    let endpoint = Endpoint::new();
    let (world, mut host) = configured(&endpoint);
    idle(&mut host, &world.mission);
    let socket = splice_socket(&host, &world.mission);
    splice(&socket, &endpoint, FROZEN_CAP);
    refused(&socket, &endpoint);
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Implementing,
        "no bridge call has run since the refusal"
    );
    drop(host);
    let record = session_record(&world);
    assert_eq!(record["modelEgress"]["refused"], 1, "{record}");

    let mut host = reopen(&world, &endpoint);
    let error = request_verification(&mut host, &world.mission, false).unwrap_err();
    assert_eq!(error.category(), "runtime_budget_exhausted", "{error}");
    let settled = host.snapshot(&world.mission).unwrap();
    assert_eq!(settled.phase, Phase::NeedsAttention);
    assert_eq!(
        settled.to_json()["attentionReason"],
        "runtime_budget_exhausted"
    );
    assert!(verification_commands(&world.db(), &world.mission).is_empty());
    let opened = lifecycle(&host, &world.mission);
    assert_eq!(
        opened["modelEgressHistory"],
        history(FROZEN_CAP as u64, true, 0),
        "{opened}"
    );
    // The refusal stays in every later generation's history.
    drop(host);
    let mut host = reopen(&world, &endpoint);
    assert!(request_verification(&mut host, &world.mission, false).is_err());
    assert!(verification_commands(&world.db(), &world.mission).is_empty());
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_pending(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelled
    );
    // This generation opened in `needs_attention`, where nothing is sent.
    let closed = lifecycle(&host, &world.mission);
    assert_eq!(
        closed["modelEgressHistory"],
        no_work_history(FROZEN_CAP as u64, true),
        "{closed}"
    );
    assert_eq!(endpoint.count(), FROZEN_CAP);
}

/// A pause is admitted after the refusal and before any bridge call saw it.
/// The exhaustion is not raised while the mission is pausing. It is raised
/// once the pause has settled, so the mission cannot be resumed into work or
/// into verification.
#[test]
fn a_refusal_before_a_pause_is_raised_once_the_pause_has_settled() {
    let endpoint = Endpoint::new();
    let (world, mut host) = configured(&endpoint);
    idle(&mut host, &world.mission);
    let socket = splice_socket(&host, &world.mission);
    splice(&socket, &endpoint, FROZEN_CAP);
    refused(&socket, &endpoint);
    admit(&mut host, &world.mission, CommandBody::Pause);
    host.dispatch_stops(&world.mission).unwrap();
    let paused = host.snapshot(&world.mission).unwrap();
    let value = paused.to_json();
    assert_eq!(stored_command(&world.db(), "pause").0, "acknowledged");
    assert!(
        value["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|command| command["kind"] == "confirm_stopped"),
        "{value}"
    );
    assert_eq!(paused.phase, Phase::NeedsAttention, "{value}");
    assert_eq!(value["attentionReason"], "runtime_budget_exhausted");
    let resume = host.admit(switchyard_core::AdmitRequest {
        command_id: None,
        mission_id: world.mission.clone(),
        attempt_id: None,
        expected_revision: paused.revision,
        actor: "operator".into(),
        origin: switchyard_core::CommandOrigin::Operator,
        body: CommandBody::Resume { authorized: true },
    });
    assert!(resume.is_err(), "an exhausted mission was resumed");
    assert!(request_verification(&mut host, &world.mission, false).is_err());
    assert!(verification_commands(&world.db(), &world.mission).is_empty());
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_pending(&world.mission).unwrap();
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelled
    );
    assert_eq!(endpoint.count(), FROZEN_CAP);
}

/// A paused mission with a command Pi never acknowledged to the host opens a
/// bridge only to ask Pi about it. That bridge gets allowance 0. The mission
/// is then resumed in the same owner generation. `resume` is a ledger
/// decision and is reconciled when it is admitted. The work it resumes is
/// the `continue` it generates. That command is not sent on this bridge,
/// where the splice would refuse the model. The next owner generation opens
/// with the frozen allowance and sends it.
///
/// A connection that splice refuses is not a refusal at the mission cap:
/// the 0 was granted because the open sends no work. It used to be recorded
/// as exhaustion of the mission, for good.
#[test]
fn a_bridge_opened_only_to_ask_gets_no_model_connections_and_no_work() {
    let endpoint = Endpoint::new();
    let (world, mut host) = configured(&endpoint);
    idle(&mut host, &world.mission);
    admit(&mut host, &world.mission, CommandBody::Pause);
    host.dispatch_stops(&world.mission).unwrap();
    assert_eq!(host.snapshot(&world.mission).unwrap().phase, Phase::Paused);
    drop(host);
    // Pi accepted `approve_plan`. Its host acknowledgement is lost while no
    // host is running, so the paused mission has something to ask about.
    let receipt = lose_acknowledgement(&world.db(), "approve_plan");

    let mut host = reopen(&world, &endpoint);
    host.dispatch_pending(&world.mission).unwrap();
    let asked = stored_command(&world.db(), "approve_plan");
    assert_eq!(
        (asked.0.as_str(), asked.2.as_deref()),
        ("acknowledged", Some(receipt.as_str())),
        "the bridge was opened and asked"
    );
    assert_eq!(host.snapshot(&world.mission).unwrap().phase, Phase::Paused);
    let asking = lifecycle(&host, &world.mission);
    assert_eq!(
        asking["modelEgressHistory"],
        no_work_history(0, false),
        "{asking}"
    );
    refused(&splice_socket(&host, &world.mission), &endpoint);
    host.poll_runtime(&world.mission).unwrap();
    assert_eq!(host.snapshot(&world.mission).unwrap().phase, Phase::Paused);
    admit(
        &mut host,
        &world.mission,
        CommandBody::Resume { authorized: true },
    );
    assert_eq!(stored_command(&world.db(), "resume").0, "reconciled");
    let generated = latest_continue(&world);
    assert_eq!(generated.0, "pending");
    host.dispatch_reconciled(&world.mission).unwrap();
    let resumed = host.snapshot(&world.mission).unwrap();
    assert_eq!(resumed.phase, Phase::Implementing);
    assert!(
        resumed.to_json()["attentionReason"].is_null(),
        "{}",
        resumed.to_json()
    );
    assert_eq!(
        latest_continue(&world),
        generated,
        "the work was sent on a bridge with no model connections"
    );
    drop(host);
    let record = session_record(&world);
    assert_eq!(
        record["modelEgress"],
        json!({
            "allowance": 0, "accepted": 0, "refused": 1, "scope": "mission",
            "reason": "runtime_budget_exhausted",
        }),
        "{record}"
    );

    let mut host = reopen(&world, &endpoint);
    host.dispatch_pending(&world.mission).unwrap();
    let opened = lifecycle(&host, &world.mission);
    assert_eq!(
        opened["modelEgressHistory"],
        history(0, false, 40),
        "the refusal on the asking bridge was kept as a refusal of the mission: {opened}"
    );
    let sent = latest_continue(&world);
    assert_eq!(
        (sent.0.as_str(), sent.1.as_str()),
        ("acknowledged", generated.1.as_str()),
        "the same command, sent by the next generation"
    );
    let delivered: Value = serde_json::from_str(sent.2.as_deref().unwrap()).unwrap();
    assert_eq!(delivered["adapter"], "pi-confined-v1", "{delivered}");
    let after = host.snapshot(&world.mission).unwrap();
    assert_eq!(after.phase, Phase::Implementing);
    assert!(
        after.to_json()["attentionReason"].is_null(),
        "{}",
        after.to_json()
    );
    drop(host);
    let record = session_record(&world);
    assert_eq!(
        record["modelEgress"],
        json!({"allowance": 40, "accepted": 0, "refused": 0, "scope": "mission"}),
        "{record}"
    );
    assert_eq!(endpoint.count(), 0);
}
