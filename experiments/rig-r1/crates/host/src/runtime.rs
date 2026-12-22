//! One run of the Host stand-in: recover from the ledger in a new
//! generation, supervise one driver process, and serve its requests.
//!
//! The Host decides everything with an effect. The driver may ask; the
//! answer to every question is recorded in the ledger before it is given.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use rig_r1_common::canon::payload_hash;
use rig_r1_common::fault::Faults;
use rig_r1_common::mission::{Frozen, effect_payload};
use rig_r1_common::wire::{Binding, Frame, Kind, WireError, read_frame, write_frame};
use rig_r1_common::{fsio, ids};
use serde_json::{Value, json};

use crate::ledger::{Ledger, LedgerError, Tail};
use crate::state::State;
use rig_r1_fixture::provider::{Provider, Reply};

/// How one host run ended. The process exit code says which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// The mission completed.
    Completed,
    /// The mission is blocked and needs the operator.
    NeedsAttention,
    /// The operator's cancel is settled and execution is quiescent.
    Cancelled,
    /// The driver process was lost. The mission is unchanged; run again.
    DriverLost,
    /// The session could not be opened compatibly. State is retained.
    OpenBlocked,
}

impl Exit {
    pub fn code(self) -> u8 {
        match self {
            Self::Completed => 0,
            Self::NeedsAttention => 10,
            Self::Cancelled => 11,
            Self::DriverLost => 12,
            Self::OpenBlocked => 13,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::NeedsAttention => "needs_attention",
            Self::Cancelled => "cancelled",
            Self::DriverLost => "driver_lost",
            Self::OpenBlocked => "open_blocked",
        }
    }
}

/// A failure of the Host itself, as opposed to an outcome of the mission.
#[derive(Debug)]
pub enum HostError {
    Ledger(LedgerError),
    Io(std::io::Error),
    Invalid(String),
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ledger(error) => write!(f, "{error}"),
            Self::Io(error) => write!(f, "host io: {error}"),
            Self::Invalid(detail) => write!(f, "{detail}"),
        }
    }
}

impl std::error::Error for HostError {}

impl From<LedgerError> for HostError {
    fn from(error: LedgerError) -> Self {
        Self::Ledger(error)
    }
}

impl From<std::io::Error> for HostError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// The id of the mission's one submit command.
pub const SUBMIT_COMMAND: &str = "c-submit-1";

/// Where the ledger lives under a state directory.
pub fn ledger_dir(dir: &Path) -> PathBuf {
    dir.join("ledger")
}

/// Where the controlled fixture lives under a state directory.
pub fn fixture_path(dir: &Path) -> PathBuf {
    dir.join("fixture").join("target.log")
}

/// Create a state directory: the ledger, the frozen mission, the provider
/// script and the mission's submit command in the outbox.
pub fn init(dir: &Path, mission: &Path) -> Result<Value, HostError> {
    let mut document: Value = serde_json::from_slice(&std::fs::read(mission)?)
        .map_err(|error| HostError::Invalid(format!("mission file: {error}")))?;
    let script = document
        .as_object_mut()
        .and_then(|map| map.remove("script"))
        .ok_or_else(|| HostError::Invalid("mission file has no `script`".to_owned()))?;
    let frozen: Frozen = serde_json::from_value(document)
        .map_err(|error| HostError::Invalid(format!("mission file: {error}")))?;
    for sub in ["provider", "fixture", "driver", "host", "control"] {
        fsio::create_private_dir(&dir.join(sub))?;
    }
    fsio::write_atomic(
        &dir.join("provider").join("script.json"),
        script.to_string().as_bytes(),
    )?;
    let digest = frozen
        .digest()
        .map_err(|error| HostError::Invalid(error.to_string()))?;
    // What ties a driver checkpoint to this state directory and no other:
    // a sibling initialised from the same mission file gets another value.
    let state_id = random_state_id()?;
    let mut ledger = Ledger::create(&ledger_dir(dir))?;
    ledger.append(
        "mission_created",
        json!({ "frozen": frozen, "frozenDigest": digest, "stateId": state_id }),
    )?;
    let payload = json!({ "type": "submit", "content": frozen.prompt });
    let hash = payload_hash(&payload).map_err(|error| HostError::Invalid(error.to_string()))?;
    ledger.append(
        "command_recorded",
        json!({
            "commandId": SUBMIT_COMMAND,
            "kind": "submit",
            "requestId": format!("{}:{SUBMIT_COMMAND}", frozen.attempt_id),
            "payload": payload,
            "payloadHash": hash,
        }),
    )?;
    Ok(
        json!({ "initialized": true, "frozenDigest": digest, "stateId": state_id, "ledgerRecords": ledger.seq() }),
    )
}

/// Sixteen bytes from the kernel, as hex.
fn random_state_id() -> Result<String, HostError> {
    use std::io::Read as _;
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// The tool calls of a recorded model response, in response order. A
/// call's index here is its slot.
fn tool_calls(response: &Value) -> Vec<Value> {
    response["choice"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["type"] == "toolCall")
        .cloned()
        .collect()
}

/// Whether two JSON values are the same content, whatever their key order.
fn same_content(a: &Value, b: &Value) -> bool {
    match (payload_hash(a), payload_hash(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// The one line an effect slot would append, if the arguments carry a valid
/// one under `argument`.
fn valid_line<'a>(arguments: &'a Value, argument: &str) -> Option<&'a str> {
    arguments[argument]
        .as_str()
        .filter(|line| !line.is_empty() && !line.contains('\n') && line.len() <= 64 * 1024)
}

/// Whether `digest` has the shape `sha256:<64 hex digits>`.
fn well_formed_digest(digest: &str) -> bool {
    digest.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

/// The state folded from the ledger, without owning it.
pub fn status(dir: &Path) -> Result<Value, HostError> {
    let replayed = crate::ledger::replay(&ledger_dir(dir))?;
    let mut summary = replayed.state.summary();
    let detail = match &replayed.tail {
        Tail::Lost { kind, detail } => json!({ "kind": kind, "detail": detail }),
        _ => Value::Null,
    };
    summary["ledger"] = json!({
        "records": replayed.seq,
        "head": replayed.head,
        "tornTailBytes": replayed.torn_tail_bytes,
        "badTailBytes": replayed.bad_tail_bytes,
        "tail": replayed.tail.name(),
        "tailDetail": detail,
        "headRecord": replayed.head_record.as_ref().map(|head| json!({ "seq": head.seq, "digest": head.digest })),
    });
    Ok(summary)
}

enum Event {
    Frame(Box<Frame>, String),
    Eof,
    ReadError(String),
    EffectDone {
        operation_id: String,
        outcome: Applied,
    },
}

enum Applied {
    Written(rig_r1_fixture::Appended),
    /// The executor gave the effect up before its write.
    Withdrawn(String),
    Failed(String),
}

struct InFlight {
    cancel: Arc<AtomicBool>,
    waiters: Vec<Frame>,
}

/// One effect a recorded tool call maps to.
struct CalledEffect {
    slot: usize,
    tool: String,
    effect_key: String,
    operation_id: String,
}

impl CalledEffect {
    /// `the tool call at turn T slot S (`tool`) has no effect `key``: the
    /// start of the sentence that says what is missing for it.
    fn describe(&self, turn: u64) -> String {
        format!(
            "the tool call at turn {turn} slot {} (`{}`) has no effect `{}`",
            self.slot, self.tool, self.effect_key
        )
    }
}

/// One host process: the ledger owner of one generation.
pub struct Host {
    dir: PathBuf,
    driver_path: PathBuf,
    ledger: Ledger,
    frozen: Frozen,
    faults: Arc<Faults>,
    provider: Provider,
    binding: Binding,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    next_wire: u64,
    responses: BTreeMap<String, Frame>,
    in_flight: BTreeMap<String, InFlight>,
    driver_gone: bool,
    driver_exit: Option<String>,
    abort_wire_id: Option<String>,
    /// The one request sent before the session is bound (`runtime.hello`).
    unbound_wire_id: Option<String>,
    abort_deadline: Option<Instant>,
    diagnostics: File,
    trace: Option<File>,
}

type Outcome = Result<Value, WireError>;

impl Host {
    fn open(dir: &Path, driver_path: &Path) -> Result<Self, HostError> {
        let faults = Arc::new(Faults::host());
        let mut ledger = Ledger::open(&ledger_dir(dir))?;
        // A fault build can die between a record and the head record that
        // names it. In a default build the point is inert.
        let hooked = Arc::clone(&faults);
        ledger.before_head = Some(Box::new(move |kind| {
            hooked.hit(&format!("host.ledger.before_head.{kind}"));
        }));
        let frozen: Frozen = serde_json::from_value(ledger.state.frozen.clone())
            .map_err(|error| HostError::Invalid(format!("no frozen mission: {error}")))?;
        let (tx, rx) = channel();
        let binding = Binding {
            mission_id: frozen.mission_id.clone(),
            attempt_id: frozen.attempt_id.clone(),
            session_id: frozen.session_id.clone(),
            generation: 0,
        };
        Ok(Self {
            provider: Provider::open(dir)?,
            diagnostics: fsio::open_append(&dir.join("host").join("diagnostics.jsonl"))?,
            dir: dir.to_owned(),
            driver_path: driver_path.to_owned(),
            ledger,
            frozen,
            faults,
            binding,
            child: None,
            stdin: None,
            tx,
            rx,
            next_wire: 0,
            responses: BTreeMap::new(),
            in_flight: BTreeMap::new(),
            driver_gone: false,
            driver_exit: None,
            abort_wire_id: None,
            unbound_wire_id: None,
            abort_deadline: None,
            trace: None,
        })
    }

    fn state(&self) -> &State {
        &self.ledger.state
    }

    fn log(&self, message: &str) {
        eprintln!("[host g{}] {message}", self.binding.generation);
    }

    /// A non-authoritative diagnostic record. Refusals that must change
    /// nothing are written here, not to the ledger.
    fn diag(&mut self, mut record: Value) {
        record["generation"] = json!(self.binding.generation);
        record["ledgerSeq"] = json!(self.ledger.seq());
        let _ = fsio::append_durable(&mut self.diagnostics, record.to_string().as_bytes());
    }

    fn append(&mut self, kind: &str, body: Value) -> Result<u64, HostError> {
        Ok(self.ledger.append(kind, body)?)
    }

    fn set_phase(&mut self, phase: &str, reason: &str) -> Result<(), HostError> {
        if self.state().phase == phase && self.state().phase_reason == reason {
            return Ok(());
        }
        self.log(&format!(
            "phase {} -> {phase} ({reason})",
            self.state().phase
        ));
        self.append("phase", json!({ "phase": phase, "reason": reason }))?;
        Ok(())
    }

    /// Start a new generation and settle what the previous one left open.
    /// Nothing is re-executed here or anywhere else.
    fn recover(&mut self) -> Result<(), HostError> {
        let generation = self.state().generation + 1;
        self.binding.generation = generation;
        self.append(
            "generation_started",
            json!({
                "generation": generation, "hostPid": std::process::id(),
                // Which build this Host process is. A fault build can be
                // armed; the record says so whether or not it was.
                "faultBuild": rig_r1_common::fault::ENABLED,
            }),
        )?;
        // Records this Host acted on are gone from the ledger. Whether an
        // effect that looks `mapped` was started, or one that looks
        // `applying` has a receipt, cannot be read from it any more: every
        // open effect is uncertain. None is applied again.
        if let Tail::Lost { kind, .. } = self.ledger.found.clone() {
            let open: Vec<String> = self
                .state()
                .open_effects()
                .iter()
                .map(|e| e.operation_id.clone())
                .collect();
            for operation_id in open {
                self.append(
                    "effect_uncertain",
                    json!({
                        "operationId": operation_id,
                        "reason": format!("ledger_tail_lost ({kind}): the record of this effect's start or receipt may be among the lost records"),
                    }),
                )?;
            }
        }
        // An effect the previous generation told its executor to start, with
        // no outcome on record: the write may or may not have happened. The
        // ledger alone cannot tell, so it is uncertain. It is never applied
        // again.
        let applying: Vec<String> = self
            .state()
            .effects
            .iter()
            .filter(|e| e.state == "applying")
            .map(|e| e.operation_id.clone())
            .collect();
        for operation_id in applying {
            self.append(
                "effect_uncertain",
                json!({
                    "operationId": operation_id,
                    "reason": "the host stopped while the effect was applying; its outcome is unknown",
                }),
            )?;
        }
        // A model request whose intent is durable but whose outcome is not:
        // it may have reached the provider and been billed.
        let intents: Vec<(String, u64)> = self
            .state()
            .model
            .iter()
            .flat_map(|r| {
                r.attempts
                    .iter()
                    .filter(|a| a.state == "intent")
                    .map(|a| (r.model_request_id.clone(), a.attempt))
            })
            .collect();
        for (model_request_id, attempt) in intents {
            self.append(
                "model_uncertain",
                json!({
                    "modelRequestId": model_request_id,
                    "attempt": attempt,
                    "reason": "the host stopped after the request intent and before its outcome; usage is unknown",
                }),
            )?;
        }
        // A stop recorded before an effect was dispatched withdraws it: it is
        // provably not started, so `not_applied` is a fact.
        if self.state().stopping() {
            self.withdraw_mapped()?;
        }
        if self.state().in_doubt() && !self.state().terminal() {
            self.set_phase("needs_attention", "ledger_tail_lost")?;
        } else if self.state().has_uncertain_effect() && !self.state().terminal() {
            self.set_phase("needs_attention", "execution_uncertain")?;
        }
        Ok(())
    }

    /// Withdraw every effect that is mapped and not dispatched. Dispatch
    /// records `effect_applying` first, so an effect still `mapped` was
    /// never handed to the executor: `not_applied` is a fact, not a guess.
    /// Called wherever a stop is found on record or is recorded, because
    /// from that record on no effect is started and a `mapped` one would
    /// stay open for ever.
    fn withdraw_mapped(&mut self) -> Result<(), HostError> {
        let mapped: Vec<String> = self
            .state()
            .effects
            .iter()
            .filter(|e| e.state == "mapped")
            .map(|e| e.operation_id.clone())
            .collect();
        for operation_id in mapped {
            self.append(
                "effect_not_applied",
                json!({ "operationId": operation_id, "reason": "withdrawn: a stop was recorded before dispatch" }),
            )?;
        }
        Ok(())
    }

    fn spawn(&mut self) -> Result<(), HostError> {
        let mut child = Command::new(&self.driver_path)
            .arg("--state")
            .arg(self.dir.join("driver"))
            // The driver gets none of the Host's environment. A default
            // build hands it nothing at all; a fault build hands it its own
            // two fault variables and nothing else.
            .env_clear()
            .envs(Faults::driver_environment())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|error| {
                HostError::Invalid(format!(
                    "cannot start {}: {error}",
                    self.driver_path.display()
                ))
            })?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| HostError::Invalid("no stdout".into()))?;
        self.stdin = child.stdin.take();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                match read_frame(&mut reader) {
                    Ok(Some((frame, line))) => {
                        if tx.send(Event::Frame(Box::new(frame), line)).is_err() {
                            return;
                        }
                    }
                    Ok(None) => {
                        let _ = tx.send(Event::Eof);
                        return;
                    }
                    Err(error) => {
                        // A malformed or oversized frame ends the connection.
                        let _ = tx.send(Event::ReadError(error.to_string()));
                        return;
                    }
                }
            }
        });
        self.trace =
            Some(fsio::open_append(&self.dir.join("host").join(format!(
                "frames-gen{}.jsonl",
                self.binding.generation
            )))?);
        self.log(&format!("driver started, pid {}", child.id()));
        self.child = Some(child);
        Ok(())
    }

    fn trace(&mut self, direction: &str, line: &str) {
        if let Some(trace) = &mut self.trace {
            let record = json!({ "dir": direction, "line": line });
            let _ = writeln!(trace, "{record}");
        }
    }

    fn send(&mut self, frame: &Frame) {
        let Some(stdin) = &mut self.stdin else { return };
        match write_frame(stdin, frame) {
            Ok(line) => self.trace("out", &line),
            // The driver is gone; the reader thread reports it.
            Err(_) => self.stdin = None,
        }
    }

    fn reply(&mut self, to: &Frame, outcome: Outcome) {
        let frame = Frame::response(to, Some(self.binding.clone()), outcome);
        self.send(&frame);
    }

    fn wire_id(&mut self) -> String {
        self.next_wire += 1;
        format!("host:{}", self.next_wire)
    }

    fn request(&mut self, method: &str, binding: Option<Binding>, params: Value) -> String {
        let id = self.wire_id();
        let frame = Frame::request(id.clone(), method, binding, params);
        self.send(&frame);
        id
    }

    /// Send a request and serve the driver until its response arrives.
    /// `None` means the driver was lost first.
    fn call(&mut self, method: &str, params: Value) -> Result<Option<Outcome>, HostError> {
        let binding = self.binding.clone();
        self.call_as(method, Some(binding), params)
    }

    fn call_as(
        &mut self,
        method: &str,
        binding: Option<Binding>,
        params: Value,
    ) -> Result<Option<Outcome>, HostError> {
        let unbound = binding.is_none();
        let id = self.request(method, binding, params);
        if unbound {
            self.unbound_wire_id = Some(id.clone());
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(frame) = self.responses.remove(&id) {
                if unbound {
                    self.unbound_wire_id = None;
                }
                return Ok(Some(match frame.error {
                    Some(error) => Err(error),
                    None => Ok(frame.result.unwrap_or(Value::Null)),
                }));
            }
            if self.driver_gone {
                return Ok(None);
            }
            if Instant::now() > deadline {
                self.log(&format!(
                    "no response to {method} in time; killing the driver"
                ));
                self.kill_driver("call timeout");
                return Ok(None);
            }
            self.pump(Duration::from_millis(20))?;
        }
    }

    /// Handle at most one event.
    fn pump(&mut self, wait: Duration) -> Result<(), HostError> {
        match self.rx.recv_timeout(wait) {
            Ok(event) => self.handle(event),
            Err(RecvTimeoutError::Timeout) => Ok(()),
            Err(RecvTimeoutError::Disconnected) => {
                self.driver_gone = true;
                Ok(())
            }
        }
    }

    fn handle(&mut self, event: Event) -> Result<(), HostError> {
        match event {
            Event::Frame(frame, line) => {
                self.trace("in", &line);
                self.dispatch(*frame)
            }
            Event::Eof => {
                self.reap("end of stream");
                Ok(())
            }
            Event::ReadError(detail) => {
                self.diag(json!({ "type": "connection_closed", "detail": detail }));
                self.kill_driver("unreadable frame");
                Ok(())
            }
            Event::EffectDone {
                operation_id,
                outcome,
            } => self.complete_effect(&operation_id, outcome),
        }
    }

    fn reap(&mut self, why: &str) {
        self.driver_gone = true;
        self.stdin = None;
        if let Some(mut child) = self.child.take() {
            let status = child
                .wait()
                .map(|s| s.to_string())
                .unwrap_or_else(|e| e.to_string());
            self.log(&format!("driver exited ({why}): {status}"));
            self.diag(json!({ "type": "driver_exited", "why": why, "status": status }));
            self.driver_exit = Some(status);
        }
    }

    /// Deliver `SIGKILL` to the driver process and reap it.
    fn kill_driver(&mut self, why: &str) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
        }
        self.reap(why);
    }

    /// Reject a frame from another generation or another binding before any
    /// read or effect. Stale generation is checked first.
    fn check_binding(&mut self, frame: &Frame) -> Result<(), WireError> {
        let error = match &frame.binding {
            None => Some(WireError::rejected(
                "binding_mismatch",
                "the frame carries no binding",
            )),
            Some(binding) if binding.generation != self.binding.generation => {
                Some(WireError::rejected(
                    "stale_generation",
                    format!(
                        "frame is for generation {}, the session is generation {}",
                        binding.generation, self.binding.generation
                    ),
                ))
            }
            Some(binding) if *binding != self.binding => Some(WireError::rejected(
                "binding_mismatch",
                "the frame names another mission, attempt or session",
            )),
            Some(_) => None,
        };
        let Some(error) = error else { return Ok(()) };
        let state_digest = payload_hash(&serde_json::to_value(self.state()).unwrap_or(Value::Null))
            .unwrap_or_default();
        self.diag(json!({
            "type": "frame_rejected",
            "category": error.category,
            "method": frame.method(),
            "frameKind": frame.kind,
            "wireId": frame.id,
            "offeredBinding": frame.binding,
            "stateDigest": state_digest,
            "ledgerHead": self.ledger.head(),
        }));
        Err(error)
    }

    fn dispatch(&mut self, frame: Frame) -> Result<(), HostError> {
        match frame.kind {
            Kind::Response => {
                // A result is fenced like a request: one that does not carry
                // this generation's binding is dropped, whatever id it names.
                // The only unbound result is the answer to `runtime.hello`.
                let hello =
                    frame.binding.is_none() && self.unbound_wire_id.as_ref() == Some(&frame.id);
                if !hello && self.check_binding(&frame).is_err() {
                    return Ok(());
                }
                if Some(&frame.id) == self.abort_wire_id.as_ref() {
                    self.abort_wire_id = None;
                    return self.on_abort_response(frame);
                }
                self.responses.insert(frame.id.clone(), frame);
                Ok(())
            }
            Kind::Request => {
                if let Err(error) = self.check_binding(&frame) {
                    self.reply(&frame, Err(error));
                    return Ok(());
                }
                match frame.method() {
                    "model.request" => {
                        let outcome = self.model_request(&frame)?;
                        self.reply(&frame, outcome);
                        Ok(())
                    }
                    "execution.request" => self.execution_request(frame),
                    "checkpoint.record" => {
                        let outcome = self.checkpoint_record(&frame)?;
                        self.reply(&frame, outcome);
                        Ok(())
                    }
                    other => {
                        let error = WireError::rejected(
                            "unsupported_capability",
                            format!("the host serves no method `{other}`"),
                        );
                        self.reply(&frame, Err(error));
                        Ok(())
                    }
                }
            }
            Kind::Event => {
                if self.check_binding(&frame).is_err() {
                    return Ok(());
                }
                self.observe(frame)
            }
        }
    }

    // ----- model gateway -------------------------------------------------

    /// The transport boundary for model requests. Every request the driver
    /// makes crosses here; nothing reaches the provider any other way.
    fn model_request(&mut self, frame: &Frame) -> Result<Outcome, HostError> {
        let params = frame.params.clone().unwrap_or(Value::Null);
        let text = |key: &str| params[key].as_str().unwrap_or_default().to_owned();
        let (id, route, request_id) = (text("modelRequestId"), text("route"), text("requestId"));
        let turn = params["turn"].as_u64().unwrap_or_default();
        let generation = self.binding.generation;
        if self.state().stopping() {
            self.diag(json!({ "type": "refused_while_stopping", "method": "model.request", "modelRequestId": id }));
            return Ok(Err(WireError::rejected(
                "stopping",
                "a stop is recorded; no model request is admitted",
            )));
        }
        if route != self.frozen.model.route {
            self.append(
                "model_denied",
                json!({ "category": "route_denied", "route": route, "modelRequestId": id, "turn": turn, "generation": generation }),
            )?;
            return Ok(Err(WireError::rejected(
                "route_denied",
                format!("route `{route}` is not the attempt's model route"),
            )));
        }
        let hash = match payload_hash(&params["payload"]) {
            Ok(hash) => hash,
            Err(error) => {
                return Ok(Err(WireError::rejected(
                    "invalid_payload",
                    error.to_string(),
                )));
            }
        };
        if hash != text("payloadHash") {
            return Ok(Err(WireError::rejected(
                "payload_hash_mismatch",
                "the payload does not hash to the stated payloadHash",
            )));
        }
        let expected = ids::model_request_id(
            &self.frozen.attempt_id,
            &self.frozen.session_id,
            &request_id,
            turn,
        );
        if expected != id {
            return Ok(Err(WireError::rejected(
                "identity_mismatch",
                "modelRequestId is not derived from this attempt, session, request and turn",
            )));
        }
        // The run the Host started is the one for its submit command. A
        // model request under any other request id belongs to no run.
        if request_id != self.submitted_request_id() {
            self.append(
                "model_denied",
                json!({ "category": "unknown_request", "requestId": request_id, "modelRequestId": id, "turn": turn, "generation": generation }),
            )?;
            return Ok(Err(WireError::rejected(
                "unknown_request",
                "the request id is not the one of the submitted command",
            )));
        }
        // Turns are asked in order: turn N is admitted only after the Host
        // recorded an answer to turn N-1.
        let previous_answered =
            turn == 1 || (turn > 1 && self.answered_calls(&request_id, turn - 1).is_some());
        if !previous_answered {
            self.append(
                "model_denied",
                json!({ "category": "turn_out_of_order", "modelRequestId": id, "turn": turn, "generation": generation }),
            )?;
            return Ok(Err(WireError::rejected(
                "turn_out_of_order",
                format!(
                    "turn {turn} is asked before the Host recorded an answer to the turn before it"
                ),
            )));
        }
        // A turn is asked with the results of the turn before it. The Host
        // admits it only when every tool call of that turn that maps to an
        // effect has its receipt on record. A runtime that hands the model
        // a result the Host never produced cannot go on to the next turn.
        if turn > 1 {
            let calls = self
                .answered_calls(&request_id, turn - 1)
                .unwrap_or_default();
            let open: Vec<String> = self
                .called_effects(&request_id, turn - 1, &calls)
                .into_iter()
                .filter_map(|called| {
                    match self.state().effect(&called.operation_id) {
                        Some(effect) if effect.state == "completed" => None,
                        Some(effect) => Some(format!(
                            "effect `{}` of the tool call at turn {} slot {} (`{}`) is {}, not completed",
                            called.effect_key,
                            turn - 1,
                            called.slot,
                            called.tool,
                            effect.state
                        )),
                        None => Some(format!("{} on record", called.describe(turn - 1))),
                    }
                })
                .collect();
            if !open.is_empty() {
                self.append(
                    "model_denied",
                    json!({ "category": "effects_unsettled", "modelRequestId": id, "turn": turn, "open": open, "generation": generation }),
                )?;
                return Ok(Err(WireError::rejected(
                    "effects_unsettled",
                    format!(
                        "turn {turn} is asked before every tool call of turn {} has a receipt on record: {}",
                        turn - 1,
                        open.join("; ")
                    ),
                )));
            }
        }
        if let Some(error) = self.checkpoint_reference(&params, "model.request")? {
            return Ok(Err(error));
        }
        // What the model would be offered must be inside the frozen catalog.
        let outside: Vec<String> = params["payload"]["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tool| tool["name"].as_str())
            .filter(|name| self.frozen.tool(name).is_none())
            .map(str::to_owned)
            .collect();
        if !outside.is_empty() {
            self.append(
                "model_denied",
                json!({ "category": "catalog_mismatch", "tools": outside, "modelRequestId": id, "turn": turn, "generation": generation }),
            )?;
            return Ok(Err(WireError::rejected(
                "catalog_mismatch",
                format!("the request advertises tools outside the frozen catalog: {outside:?}"),
            )));
        }
        let mut attempt = 1;
        if let Some(existing) = self.state().model_request(&id).cloned() {
            if existing.payload_hash != hash {
                return Ok(Err(WireError::rejected(
                    "model_request_conflict",
                    "this model request identity is bound to a different payload",
                )));
            }
            attempt = existing.attempts.len() as u64 + 1;
            match existing.attempts.last() {
                Some(last) if last.state == "answered" => {
                    // The original response, with no second physical request.
                    self.append(
                        "model_replayed",
                        json!({ "modelRequestId": id, "attempt": last.attempt, "generation": generation }),
                    )?;
                    return Ok(Ok(json!({
                        "response": last.response,
                        "responseDigest": last.response_digest,
                        "attempt": last.attempt,
                        "replayed": true,
                    })));
                }
                Some(last) if last.state == "failed" => {
                    // A recorded failure is returned as recorded. The gateway
                    // never retries on its own.
                    return Ok(Err(provider_error(&last.error)));
                }
                Some(last) if last.state == "uncertain" => {
                    if !self.frozen.policy.resend_uncertain_model_requests {
                        return Ok(Err(WireError::uncertain(
                            "model_request_uncertain",
                            format!(
                                "physical attempt {} of this request has an unknown outcome; it is not re-sent",
                                last.attempt
                            ),
                        )));
                    }
                }
                _ => {
                    return Ok(Err(WireError::uncertain(
                        "model_request_uncertain",
                        "an attempt of this request is still in flight",
                    )));
                }
            }
        }
        // A blocked mission sends nothing new to the provider. A request
        // already answered was replayed from the record above.
        if self.state().phase == "needs_attention" {
            self.append(
                "model_denied",
                json!({ "category": "mission_blocked", "modelRequestId": id, "turn": turn, "generation": generation }),
            )?;
            return Ok(Err(WireError::rejected(
                "mission_blocked",
                "the mission is blocked; no model request is sent",
            )));
        }
        // The budget counts physical attempts, uncertain ones included.
        let spent = self.state().physical_model_attempts();
        if spent >= self.frozen.limits.max_model_requests {
            self.append(
                "model_denied",
                json!({ "category": "budget_exhausted", "modelRequestId": id, "turn": turn, "spent": spent, "generation": generation }),
            )?;
            return Ok(Err(WireError::rejected(
                "budget_exhausted",
                format!(
                    "{spent} physical model requests already sent; the frozen limit is {}",
                    self.frozen.limits.max_model_requests
                ),
            )));
        }
        // Intent first: a request that reached the provider is never missing
        // from the ledger. The price is that the ledger can count a request
        // that a crash stopped just before it was sent.
        self.append(
            "model_intent",
            json!({ "modelRequestId": id, "requestId": request_id, "turn": turn, "route": route, "payloadHash": hash, "attempt": attempt, "generation": generation }),
        )?;
        self.faults.hit("host.model.after_intent");
        self.provider.receive(&id, attempt, turn)?;
        self.faults.hit("host.model.after_send");
        match self.provider.answer(turn) {
            Reply::Answer(response) => {
                let digest = payload_hash(&response).unwrap_or_default();
                self.append(
                    "model_answered",
                    json!({ "modelRequestId": id, "attempt": attempt, "usage": response["usage"], "response": response, "responseDigest": digest }),
                )?;
                self.faults.hit("host.model.after_answer_commit");
                if self
                    .faults
                    .fires("host.model.after_answer_commit.kill_driver")
                {
                    self.kill_driver("fault: host.model.after_answer_commit.kill_driver");
                }
                Ok(Ok(
                    json!({ "response": response, "responseDigest": digest, "attempt": attempt, "replayed": false }),
                ))
            }
            Reply::Failure {
                kind,
                message,
                retryable,
            } => {
                let error = json!({ "kind": kind, "message": message, "retryable": retryable });
                self.append(
                    "model_failed",
                    json!({ "modelRequestId": id, "attempt": attempt, "error": error }),
                )?;
                Ok(Err(provider_error(&error)))
            }
        }
    }

    // ----- effects -------------------------------------------------------

    /// Refuse an effect request and record why. The record changes no
    /// effect and no mission state.
    fn deny_effect(
        &mut self,
        frame: &Frame,
        category: &str,
        reason: &str,
    ) -> Result<(), HostError> {
        let params = frame.params.clone().unwrap_or(Value::Null);
        self.append(
            "effect_denied",
            json!({
                "category": category, "reason": reason,
                "tool": params["tool"], "method": params["method"],
                "scope": params["scope"], "deadlineMs": params["deadlineMs"],
                "toolTaskId": params["toolTaskId"], "effectKey": params["effectKey"],
                "requestId": params["requestId"], "turn": params["turn"], "slot": params["slot"],
                "generation": self.binding.generation,
            }),
        )?;
        self.reply(frame, Err(WireError::rejected(category, reason)));
        Ok(())
    }

    /// The request id of the mission's one submit command.
    fn submitted_request_id(&self) -> String {
        self.state()
            .command(SUBMIT_COMMAND)
            .map(|command| command.request_id.clone())
            .unwrap_or_default()
    }

    /// The tool calls of the answer the Host recorded for `turn` of the
    /// request, in response order. `None` if no answer is on record.
    fn answered_calls(&self, request_id: &str, turn: u64) -> Option<Vec<Value>> {
        let id = ids::model_request_id(
            &self.frozen.attempt_id,
            &self.frozen.session_id,
            request_id,
            turn,
        );
        self.state()
            .model_request(&id)?
            .attempts
            .iter()
            .rev()
            .find(|attempt| attempt.state == "answered")
            .map(|attempt| tool_calls(&attempt.response))
    }

    /// The effects the tool calls of one recorded answer map to, in
    /// response order. A call to a tool outside the frozen catalog maps to
    /// none, and so does an effect slot whose argument is not a valid line:
    /// the Host would refuse to execute either.
    fn called_effects(&self, request_id: &str, turn: u64, calls: &[Value]) -> Vec<CalledEffect> {
        let mut called = Vec::new();
        for (slot, call) in calls.iter().enumerate() {
            let name = call["name"].as_str().unwrap_or_default();
            let Some(spec) = self.frozen.tool(name) else {
                continue;
            };
            let tool_task_id =
                ids::tool_task_id(&self.frozen.session_id, request_id, turn, slot as u64);
            for (effect_key, argument) in spec.effects() {
                if valid_line(&call["arguments"], &argument).is_none() {
                    continue;
                }
                called.push(CalledEffect {
                    slot,
                    tool: name.to_owned(),
                    operation_id: ids::operation_id(
                        &self.frozen.attempt_id,
                        &self.frozen.session_id,
                        &tool_task_id,
                        &effect_key,
                    ),
                    effect_key,
                });
            }
        }
        called
    }

    /// A request that depends on a checkpoint names it. It must be the one
    /// the Host last recorded; a request made from an older or another
    /// checkpoint is refused before anything is admitted.
    fn checkpoint_reference(
        &mut self,
        params: &Value,
        method: &str,
    ) -> Result<Option<WireError>, HostError> {
        if self.faults.is_set("host.accept_any_checkpoint") {
            return Ok(None);
        }
        let offered = params["checkpoint"].clone();
        let seq = offered["seq"].as_u64();
        let digest = offered["digest"].as_str().unwrap_or_default();
        let anchor = self.state().anchor.clone();
        let (category, detail) = match &anchor {
            Some(anchor) if seq == Some(anchor.seq) && digest == anchor.digest => {
                return Ok(None);
            }
            Some(anchor) if seq.is_some_and(|seq| seq < anchor.seq) => (
                "stale_checkpoint",
                format!(
                    "the request is made from checkpoint {}; the Host recorded checkpoint {}",
                    seq.unwrap_or_default(),
                    anchor.seq
                ),
            ),
            Some(anchor) => (
                "checkpoint_mismatch",
                format!(
                    "the request names a checkpoint that is not the recorded checkpoint {}",
                    anchor.seq
                ),
            ),
            None => (
                "checkpoint_missing",
                "the Host has recorded no checkpoint for this session".to_owned(),
            ),
        };
        self.append(
            "checkpoint_refused",
            json!({ "category": category, "detail": detail, "at": method, "offered": offered, "anchor": anchor, "generation": self.binding.generation }),
        )?;
        Ok(Some(WireError::rejected(category, detail)))
    }

    /// The driver has written a checkpoint beside the current one and asks
    /// the Host to record it. The Host judges whether it continues the
    /// checkpoint it last recorded; only then does the driver put it in
    /// place. Nothing that depends on a checkpoint is admitted before this
    /// record exists.
    fn checkpoint_record(&mut self, frame: &Frame) -> Result<Outcome, HostError> {
        let params = frame.params.clone().unwrap_or(Value::Null);
        let generation = self.binding.generation;
        let seq = params["seq"].as_u64().unwrap_or_default();
        let digest = params["digest"].as_str().unwrap_or_default().to_owned();
        let base = params["base"].clone();
        let anchor = self.state().anchor.clone();
        self.faults.hit("host.checkpoint.before_record");
        let based = (base["seq"].as_u64(), base["digest"].as_str());
        let refusal: Option<(&str, String)> = if params["stateId"] != json!(self.state().state_id) {
            Some((
                "foreign_checkpoint",
                "the checkpoint carries the state id of another state directory".to_owned(),
            ))
        } else if seq == 0 || !well_formed_digest(&digest) {
            Some((
                "invalid_checkpoint",
                "a checkpoint record needs a sequence and a sha256 digest".to_owned(),
            ))
        } else if self.faults.is_set("host.accept_any_checkpoint") {
            None
        } else {
            match (&anchor, based) {
                (None, _) if base.is_null() => None,
                (None, _) => Some((
                    "checkpoint_mismatch",
                    "the driver builds on a checkpoint this Host never recorded".to_owned(),
                )),
                (Some(anchor), _) if base.is_null() => Some((
                    "checkpoint_missing",
                    format!(
                        "the Host recorded checkpoint {} and the driver starts from none",
                        anchor.seq
                    ),
                )),
                (Some(anchor), (Some(base_seq), Some(base_digest)))
                    if base_seq == anchor.seq && base_digest == anchor.digest =>
                {
                    (seq != base_seq + 1).then(|| {
                        (
                            "checkpoint_mismatch",
                            format!("checkpoint {seq} does not follow checkpoint {base_seq}"),
                        )
                    })
                }
                (Some(anchor), (Some(base_seq), _)) if base_seq < anchor.seq => Some((
                    "stale_checkpoint",
                    format!(
                        "the driver builds on checkpoint {base_seq}; the Host recorded checkpoint {}",
                        anchor.seq
                    ),
                )),
                (Some(anchor), _) => Some((
                    "checkpoint_mismatch",
                    format!(
                        "the driver builds on a checkpoint that is not the recorded checkpoint {}",
                        anchor.seq
                    ),
                )),
            }
        };
        if let Some((category, detail)) = refusal {
            self.append(
                "checkpoint_refused",
                json!({
                    "category": category, "detail": detail, "at": "checkpoint.record",
                    "offered": { "seq": seq, "digest": digest, "base": base, "stateId": params["stateId"] },
                    "anchor": anchor, "generation": generation,
                }),
            )?;
            // A checkpoint the Host cannot place blocks the mission. It is
            // not replayed and not repaired here.
            if !self.state().stopping() && !self.state().terminal() {
                self.set_phase("needs_attention", category)?;
            }
            return Ok(Err(WireError::rejected(category, detail)));
        }
        self.append(
            "checkpoint_anchor",
            json!({ "seq": seq, "digest": digest, "base": base, "status": params["status"], "step": params["step"], "generation": generation }),
        )?;
        self.faults.hit("host.checkpoint.after_record");
        Ok(Ok(
            json!({ "recorded": true, "seq": seq, "digest": digest }),
        ))
    }

    fn execution_request(&mut self, frame: Frame) -> Result<(), HostError> {
        let params = frame.params.clone().unwrap_or(Value::Null);
        let text = |key: &str| params[key].as_str().unwrap_or_default().to_owned();
        let (tool, method) = (text("tool"), text("method"));
        let (tool_task_id, effect_key, scope) =
            (text("toolTaskId"), text("effectKey"), text("scope"));
        let request_id = text("requestId");
        let deadline_ms = params["deadlineMs"].as_u64().unwrap_or_default();
        let generation = self.binding.generation;
        if self.state().stopping() {
            self.diag(json!({ "type": "refused_while_stopping", "method": "execution.request", "toolTaskId": tool_task_id }));
            let error =
                WireError::rejected("stopping", "a stop is recorded; no effect is admitted");
            self.reply(&frame, Err(error));
            return Ok(());
        }
        // Authorization: the tool and its method must be in the frozen catalog.
        let Some(spec) = self
            .frozen
            .tool(&tool)
            .filter(|spec| spec.method == method)
            .cloned()
        else {
            return self.deny_effect(
                &frame,
                "unauthorized_tool",
                &format!("tool `{tool}` with method `{method}` is not in the frozen catalog"),
            );
        };
        if scope != spec.scope || deadline_ms != spec.deadline_ms {
            return self.deny_effect(
                &frame,
                "unauthorized_scope",
                "scope or deadline differs from the frozen catalog",
            );
        }
        let Some(line_argument) = spec.line_argument(&effect_key) else {
            let error = WireError::rejected(
                "invalid_identity",
                "the tool has no effect with this effect key",
            );
            self.reply(&frame, Err(error));
            return Ok(());
        };
        // Identity. The Host derives the tool-task id from the position the
        // request states: session, submitted request, turn, slot. Nothing
        // the runtime mints is part of it, and a stated id that is not the
        // derived one is refused.
        let position = (params["turn"].as_u64(), params["slot"].as_u64());
        let (Some(turn), Some(slot)) = position else {
            return self.deny_effect(
                &frame,
                "unauthorized_effect",
                "the request states no (turn, slot) position",
            );
        };
        if request_id != self.submitted_request_id() {
            return self.deny_effect(
                &frame,
                "unauthorized_effect",
                "the request id is not the one of the submitted command",
            );
        }
        let derived = ids::tool_task_id(&self.frozen.session_id, &request_id, turn, slot);
        if derived != tool_task_id {
            return self.deny_effect(
                &frame,
                "unauthorized_effect",
                "the tool task id is not the one derived from session, request, turn and slot",
            );
        }
        let payload = effect_payload(&method, &params["arguments"], &scope, deadline_ms);
        let hash = match payload_hash(&payload) {
            Ok(hash) if hash == text("payloadHash") => hash,
            Ok(_) => {
                let error = WireError::rejected(
                    "payload_hash_mismatch",
                    "the payload does not hash to the stated payloadHash",
                );
                self.reply(&frame, Err(error));
                return Ok(());
            }
            Err(error) => {
                self.reply(
                    &frame,
                    Err(WireError::rejected("invalid_payload", error.to_string())),
                );
                return Ok(());
            }
        };
        // Generation is not part of the operation id.
        let operation_id = ids::operation_id(
            &self.frozen.attempt_id,
            &self.frozen.session_id,
            &tool_task_id,
            &effect_key,
        );
        let existing = self.state().effect(&operation_id).cloned();
        if let Some(existing) = &existing
            && existing.payload_hash != hash
        {
            self.append(
                "effect_conflict",
                json!({ "operationId": operation_id, "offeredPayloadHash": hash, "generation": generation }),
            )?;
            let error = WireError::rejected(
                "operation_conflict",
                "this operation identity is bound to a different payload",
            );
            self.reply(&frame, Err(error));
            return Ok(());
        }
        // Content. The Host recorded every model response at its gateway.
        // The request must be the tool call that response holds at this
        // position: same tool, same arguments. A request that matches no
        // recorded tool call is not something the model asked for.
        let recorded = self.answered_calls(&request_id, turn);
        let mismatch = match recorded.as_ref().map(|calls| calls.get(slot as usize)) {
            None => Some("the Host holds no answered model response for this turn"),
            Some(None) => Some("the recorded model response has no tool call at this slot"),
            Some(Some(call)) if call["name"] != json!(tool) => {
                Some("the recorded tool call at this position names another tool")
            }
            Some(Some(call)) if !same_content(&call["arguments"], &params["arguments"]) => {
                Some("the recorded tool call at this position has other arguments")
            }
            Some(Some(_)) => None,
        };
        if let Some(reason) = mismatch {
            return self.deny_effect(&frame, "unauthorized_effect", reason);
        }
        if let Some(error) = self.checkpoint_reference(&params, "execution.request")? {
            self.reply(&frame, Err(error));
            return Ok(());
        }
        if let Some(existing) = existing {
            match existing.state.as_str() {
                "completed" => {
                    self.append(
                        "effect_replayed",
                        json!({ "operationId": operation_id, "receiptDigest": existing.receipt_digest, "generation": generation }),
                    )?;
                    let result = json!({ "receipt": existing.receipt, "receiptDigest": existing.receipt_digest, "replayed": true });
                    self.reply(&frame, Ok(result));
                }
                "not_applied" => {
                    self.reply(
                        &frame,
                        Err(WireError::rejected("execution_rejected", existing.reason)),
                    );
                }
                // A blocked mission starts nothing, also not an effect that
                // was mapped before the block.
                "mapped" if self.state().phase == "needs_attention" => {
                    let error = WireError::rejected(
                        "execution_rejected",
                        "the mission is blocked; no effect is started",
                    );
                    self.reply(&frame, Err(error));
                }
                "mapped" => self.start_effect(&operation_id, frame)?,
                "applying" => match self.in_flight.get_mut(&operation_id) {
                    // The same effect is running in this process: wait for it.
                    Some(flight) => flight.waiters.push(frame),
                    None => self.reply(
                        &frame,
                        Err(WireError::uncertain(
                            "execution_uncertain",
                            "outcome unknown",
                        )),
                    ),
                },
                _ => {
                    // Uncertain: surfaced, never applied again.
                    self.reply(
                        &frame,
                        Err(WireError::uncertain("execution_uncertain", existing.reason)),
                    );
                }
            }
            return Ok(());
        }
        if self.state().has_uncertain_effect() || self.state().phase == "needs_attention" {
            let error = WireError::rejected(
                "execution_rejected",
                "the mission is blocked; no new effect is admitted",
            );
            self.reply(&frame, Err(error));
            return Ok(());
        }
        let Some(line) = valid_line(&params["arguments"], &line_argument).map(str::to_owned) else {
            self.reply(
                &frame,
                Err(WireError::rejected(
                    "invalid_arguments",
                    format!("`{line_argument}` must be one non-empty line"),
                )),
            );
            return Ok(());
        };
        // The mapping is durable before anything is dispatched.
        self.append(
            "effect_mapped",
            json!({
                "operationId": operation_id, "toolTaskId": tool_task_id, "effectKey": effect_key,
                "requestId": request_id, "turn": turn, "slot": slot, "line": line,
                "tool": tool, "method": method, "payloadHash": hash, "payload": payload, "generation": generation,
            }),
        )?;
        self.faults.hit("host.effect.after_mapped");
        self.start_effect(&operation_id, frame)
    }

    /// Record that the executor is being told to start, then start it. From
    /// this record until the receipt, a crash leaves the outcome unknown.
    fn start_effect(&mut self, operation_id: &str, frame: Frame) -> Result<(), HostError> {
        let Some(effect) = self.state().effect(operation_id).cloned() else {
            return Ok(());
        };
        self.append("effect_applying", json!({ "operationId": operation_id }))?;
        self.faults.hit("host.effect.after_applying");
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, faults, flag) = (
            self.tx.clone(),
            Arc::clone(&self.faults),
            Arc::clone(&cancel),
        );
        let path = fixture_path(&self.dir);
        let line = json!({
            "operationId": effect.operation_id,
            "payloadHash": effect.payload_hash,
            "line": effect.line,
        })
        .to_string();
        let operation = operation_id.to_owned();
        std::thread::spawn(move || {
            let cancelled = || flag.load(Ordering::SeqCst);
            let limit = Duration::from_secs(30);
            let released = faults.gate("host.effect.hold_before_apply", limit, &cancelled);
            let outcome = if !released || cancelled() {
                Applied::Withdrawn(
                    "withdrawn by the executor before the write: a stop was requested".to_owned(),
                )
            } else {
                // Past the check above the write is no longer withdrawn. A
                // stop that arrives from here on finds the effect running:
                // it completes and its receipt is recorded before the Host
                // calls execution quiescent.
                faults.gate("host.effect.hold_at_write", limit, &|| false);
                match rig_r1_fixture::append(&path, &line) {
                    Ok(appended) => {
                        faults.hit("host.effect.after_apply");
                        faults.gate("host.effect.hold_after_apply", limit, &|| false);
                        Applied::Written(appended)
                    }
                    Err(error) => Applied::Failed(error.to_string()),
                }
            };
            let _ = tx.send(Event::EffectDone {
                operation_id: operation,
                outcome,
            });
        });
        self.in_flight.insert(
            operation_id.to_owned(),
            InFlight {
                cancel,
                waiters: vec![frame],
            },
        );
        Ok(())
    }

    fn complete_effect(&mut self, operation_id: &str, outcome: Applied) -> Result<(), HostError> {
        let waiters = self
            .in_flight
            .remove(operation_id)
            .map(|f| f.waiters)
            .unwrap_or_default();
        let Some(effect) = self.state().effect(operation_id).cloned() else {
            return Ok(());
        };
        let reply: Outcome = match outcome {
            Applied::Written(appended) => {
                let receipt = json!({
                    "schema": "rig-r1.receipt.v1",
                    "operationId": operation_id,
                    "payloadHash": effect.payload_hash,
                    "method": effect.method,
                    "result": { "bytes": appended.bytes, "lineDigest": appended.line_digest },
                    "appliedGeneration": self.binding.generation,
                });
                let digest = payload_hash(&receipt).unwrap_or_default();
                self.append(
                    "effect_completed",
                    json!({ "operationId": operation_id, "receipt": receipt, "receiptDigest": digest }),
                )?;
                self.faults.hit("host.effect.after_receipt_commit");
                if self
                    .faults
                    .fires("host.effect.after_receipt_commit.kill_driver")
                {
                    self.kill_driver("fault: host.effect.after_receipt_commit.kill_driver");
                }
                Ok(json!({ "receipt": receipt, "receiptDigest": digest, "replayed": false }))
            }
            Applied::Withdrawn(reason) => {
                self.append(
                    "effect_not_applied",
                    json!({ "operationId": operation_id, "reason": reason }),
                )?;
                Err(WireError::rejected("execution_rejected", reason))
            }
            Applied::Failed(detail) => {
                let reason = format!("the fixture write failed part way: {detail}");
                self.append(
                    "effect_uncertain",
                    json!({ "operationId": operation_id, "reason": reason }),
                )?;
                self.set_phase("needs_attention", "execution_uncertain")?;
                Err(WireError::uncertain("execution_uncertain", reason))
            }
        };
        for waiter in waiters {
            self.reply(&waiter, reply.clone());
        }
        Ok(())
    }

    // ----- observations --------------------------------------------------

    /// A driver event is an observation. It never sets mission state by
    /// itself: the Host applies its own guard to what it already recorded.
    fn observe(&mut self, frame: Frame) -> Result<(), HostError> {
        let params = frame.params.clone().unwrap_or(Value::Null);
        let generation = self.binding.generation;
        match frame.method() {
            "run.completed" => {
                let mut body = params.clone();
                body["kind"] = json!("run_completed");
                body["generation"] = json!(generation);
                self.append("observation", body)?;
                // The report is the driver's claim. The mission completes
                // only if the Host's own record shows the same thing.
                let gaps = self.completion_gaps();
                if self.state().stopping() || self.state().terminal() {
                    // A stop wins over a late completion report, and a
                    // mission that is over is not completed a second time.
                } else if self.state().phase == "needs_attention" {
                    // A blocked mission stays blocked whatever the driver
                    // reports afterwards: the report cannot answer the
                    // reason the Host blocked it for. The refusal is
                    // recorded; the phase and its reason are not touched.
                    let reason = self.state().phase_reason.clone();
                    self.append(
                        "completion_refused",
                        json!({
                            "gaps": [format!("the mission is blocked ({reason}); a driver report does not release it")],
                            "blocked": reason, "generation": generation,
                        }),
                    )?;
                } else if !gaps.is_empty() {
                    self.append(
                        "completion_refused",
                        json!({ "gaps": gaps, "generation": generation }),
                    )?;
                    self.set_phase("needs_attention", "completion_not_corroborated")?;
                } else {
                    self.set_phase("completed", "run_completed_and_every_effect_has_a_receipt")?;
                }
            }
            "run.blocked" => {
                let mut body = params.clone();
                body["kind"] = json!("run_blocked");
                body["generation"] = json!(generation);
                self.append("observation", body)?;
                // A mission that is already blocked keeps its first reason,
                // and one that is over stays over.
                if !self.state().stopping()
                    && !self.state().terminal()
                    && self.state().phase != "needs_attention"
                {
                    let reason = params["category"]
                        .as_str()
                        .unwrap_or("run_blocked")
                        .to_owned();
                    self.set_phase("needs_attention", &reason)?;
                }
            }
            "run.invalid_tool_call" => {
                let mut body = params.clone();
                body["kind"] = json!("invalid_tool_call");
                body["generation"] = json!(generation);
                self.append("observation", body)?;
            }
            "abort.settled" => {
                let command_id = params["commandId"].as_str().unwrap_or_default().to_owned();
                self.record_abort_settled(&command_id, &params)?;
            }
            other => self.diag(json!({ "type": "unknown_event", "method": other })),
        }
        Ok(())
    }

    /// What the Host's own record lacks for a completion report to be
    /// true. Empty means: the submit is acknowledged, every model turn of
    /// the submitted request is answered in order, the last one asks for no
    /// tool, every effect has a receipt, and every recorded tool call that
    /// maps to an effect has that effect completed. These are checks of
    /// what is on record and of nothing else: the output the driver reports
    /// is recorded as its claim and is not compared with the last recorded
    /// answer, and the tool results the driver puts into its next model
    /// request are hashed with the rest of that request, not inspected.
    fn completion_gaps(&self) -> Vec<String> {
        let state = self.state();
        let mut gaps = Vec::new();
        if !state
            .command(SUBMIT_COMMAND)
            .is_some_and(|command| command.state == "acked")
        {
            gaps.push("the submit command is not acknowledged".to_owned());
        }
        for effect in &state.effects {
            if effect.state != "completed" {
                gaps.push(format!(
                    "effect {} is {}, not completed",
                    effect.operation_id, effect.state
                ));
            }
        }
        let request_id = self.submitted_request_id();
        let mut turns: Vec<_> = state
            .model
            .iter()
            .filter(|request| request.request_id == request_id)
            .collect();
        turns.sort_by_key(|request| request.turn);
        if turns.is_empty() {
            gaps.push("no model turn is on record for the submitted request".to_owned());
        }
        if state.model.len() != turns.len() {
            gaps.push("a model request of another request id is on record".to_owned());
        }
        for (index, request) in turns.iter().enumerate() {
            let turn = request.turn;
            if turn != index as u64 + 1 {
                gaps.push(format!(
                    "model turn {} is missing from the record",
                    index + 1
                ));
            }
            let Some(calls) = self.answered_calls(&request_id, turn) else {
                gaps.push(format!("model turn {turn} has no recorded answer"));
                continue;
            };
            if index + 1 == turns.len() && !calls.is_empty() {
                gaps.push(format!(
                    "the last recorded model turn ({turn}) asks for {} tool call(s); no final answer is on record",
                    calls.len()
                ));
            }
            for called in self.called_effects(&request_id, turn, &calls) {
                if state.effect(&called.operation_id).is_none() {
                    gaps.push(format!("{} on record", called.describe(turn)));
                }
            }
        }
        gaps
    }

    // ----- cancellation --------------------------------------------------

    /// Pick up an operator cancel left in the control directory.
    fn poll_control(&mut self) -> Result<(), HostError> {
        let path = self.dir.join("control").join("cancel.json");
        let Ok(bytes) = std::fs::read(&path) else {
            return Ok(());
        };
        let Ok(request) = serde_json::from_slice::<Value>(&bytes) else {
            return Ok(());
        };
        let command_id = request["commandId"]
            .as_str()
            .unwrap_or("c-cancel-1")
            .to_owned();
        if self.state().command(&command_id).is_some() {
            return Ok(());
        }
        // A blocked mission is not cancelled, and neither is one that is
        // over: the request is answered with a recorded refusal when this
        // run ends (`refuse_unrecorded_cancel`).
        if self.state().phase == "needs_attention" || self.state().terminal() {
            return Ok(());
        }
        let payload = json!({ "type": "cancel", "actor": request["actor"] });
        let hash = payload_hash(&payload).unwrap_or_default();
        self.append(
            "command_recorded",
            json!({ "commandId": command_id, "kind": "cancel", "requestId": format!("{}:{command_id}", self.frozen.attempt_id), "payload": payload, "payloadHash": hash }),
        )?;
        // Admission closes with this record: from here no model request and
        // no effect is admitted.
        self.set_phase("cancelling", "operator_cancel")?;
        // An effect a previous generation mapped and never dispatched would
        // now never be started and never be settled. It is withdrawn here,
        // with the stop, so the cancel can reach quiescence in this run.
        self.withdraw_mapped()?;
        for flight in self.in_flight.values() {
            flight.cancel.store(true, Ordering::SeqCst);
        }
        self.send_abort(&command_id)
    }

    /// At the end of a run: an operator cancel is waiting in the control
    /// directory, was never recorded as a command, and the mission is
    /// blocked or over, so no later run will record it either. The Host
    /// says so in the ledger instead of leaving the request unanswered.
    /// A mission that is still live keeps the request for its next run.
    fn refuse_unrecorded_cancel(&mut self) -> Result<(), HostError> {
        let Some(command_id) = pending_cancel(&self.dir) else {
            return Ok(());
        };
        let state = self.state();
        let blocked = state.phase == "needs_attention";
        let known = state.command(&command_id).is_some()
            || state
                .cancel_refusals
                .iter()
                .any(|refusal| refusal["commandId"] == command_id.as_str());
        if known || !(blocked || state.terminal()) {
            return Ok(());
        }
        let (phase, reason) = (state.phase.clone(), state.phase_reason.clone());
        self.append(
            "cancel_refused",
            json!({
                "commandId": command_id, "phase": phase, "phaseReason": reason,
                "detail": cancel_refusal(&phase),
                "generation": self.binding.generation,
            }),
        )?;
        self.log(&format!(
            "cancel {command_id} refused: the mission is {phase} ({reason})"
        ));
        Ok(())
    }

    fn send_abort(&mut self, command_id: &str) -> Result<(), HostError> {
        let hash = self
            .state()
            .command(command_id)
            .map(|c| c.payload_hash.clone())
            .unwrap_or_default();
        let binding = self.binding.clone();
        let id = self.request(
            "runtime.abort",
            Some(binding),
            json!({ "commandId": command_id, "payloadHash": hash }),
        );
        self.abort_wire_id = Some(id);
        self.abort_deadline =
            Some(Instant::now() + Duration::from_millis(self.frozen.limits.abort_deadline_ms));
        self.append(
            "abort_sent",
            json!({ "commandId": command_id, "deadlineMs": self.frozen.limits.abort_deadline_ms }),
        )?;
        Ok(())
    }

    fn on_abort_response(&mut self, frame: Frame) -> Result<(), HostError> {
        match (&frame.result, &frame.error) {
            (Some(result), _) => {
                let command_id = result["commandId"].as_str().unwrap_or_default().to_owned();
                // Accepted means the stop is durably delivered. It is not
                // settlement and it is not quiescence.
                self.append(
                    "abort_accepted",
                    json!({ "commandId": command_id, "driverState": result["state"] }),
                )?;
                if result["state"] == "settled" {
                    self.record_abort_settled(&command_id, result)?;
                }
            }
            (None, Some(error)) => {
                let error = json!(error);
                self.diag(json!({ "type": "abort_refused", "error": error }));
            }
            _ => {}
        }
        Ok(())
    }

    fn record_abort_settled(&mut self, command_id: &str, detail: &Value) -> Result<(), HostError> {
        if self
            .state()
            .abort
            .as_ref()
            .is_some_and(|a| a.state == "settled")
        {
            return Ok(());
        }
        self.append(
            "abort_settled",
            json!({ "commandId": command_id, "runStatus": detail["runStatus"], "checkpoint": detail["checkpoint"] }),
        )?;
        Ok(())
    }

    /// Whether the Host itself can show execution is quiescent: no effect is
    /// running or waiting to run in this process or on record.
    fn execution_quiescent(&self) -> bool {
        self.in_flight.is_empty() && self.state().open_effects().is_empty()
    }

    /// Confirm the cancel once the runtime settled its stop AND the Host has
    /// its own proof: the executor is idle and the driver process is reaped.
    fn try_confirm_cancelled(&mut self) -> Result<(), HostError> {
        let settled = self
            .state()
            .abort
            .as_ref()
            .is_some_and(|a| a.state == "settled");
        if self.state().phase != "cancelling" || !settled || !self.execution_quiescent() {
            return Ok(());
        }
        self.close_driver()?;
        let command_id = self
            .state()
            .abort
            .as_ref()
            .map(|a| a.command_id.clone())
            .unwrap_or_default();
        self.append(
            "quiescence_proven",
            json!({ "commandId": command_id, "driverExited": self.child.is_none(), "driverExit": self.driver_exit, "openEffects": self.state().open_effects().len() + self.in_flight.len(), "by": "host" }),
        )?;
        if let Some(index) = self
            .state()
            .commands
            .iter()
            .position(|c| c.command_id == command_id && c.state == "pending")
        {
            let id = self.state().commands[index].command_id.clone();
            self.append(
                "command_acked",
                json!({ "commandId": id, "via": "abort_settled" }),
            )?;
        }
        self.set_phase("cancelled", "stop_settled_and_execution_quiescent")
    }

    /// The driver did not settle its stop in time: kill it, wait for the
    /// executor, and leave the mission for the operator.
    fn escalate_abort(&mut self) -> Result<(), HostError> {
        let command_id = self
            .state()
            .abort
            .as_ref()
            .map(|a| a.command_id.clone())
            .unwrap_or_default();
        self.append(
            "abort_timeout",
            json!({ "commandId": command_id, "category": "cancellation_timeout", "deadlineMs": self.frozen.limits.abort_deadline_ms }),
        )?;
        self.kill_driver("abort deadline passed");
        while !self.in_flight.is_empty() {
            self.pump(Duration::from_millis(20))?;
        }
        let open = self.state().open_effects().len();
        self.append(
            "quiescence_proven",
            json!({ "commandId": command_id, "driverExited": self.child.is_none(), "driverExit": self.driver_exit, "openEffects": open, "by": "host", "after": "cancellation_timeout" }),
        )?;
        self.abort_deadline = None;
        self.set_phase("needs_attention", "cancellation_timeout")
    }

    // ----- session -------------------------------------------------------

    fn block_open(&mut self, category: &str, detail: &str) -> Result<Exit, HostError> {
        self.append(
            "open_blocked",
            json!({ "category": category, "detail": detail, "generation": self.binding.generation }),
        )?;
        self.set_phase("needs_attention", category)?;
        Ok(Exit::OpenBlocked)
    }

    fn handshake(&mut self) -> Result<Option<Exit>, HostError> {
        let Some(hello) = self.call_as("runtime.hello", None, json!({}))? else {
            return Ok(Some(Exit::DriverLost));
        };
        let hello = match hello {
            Ok(hello) => hello,
            Err(error) => return self.block_open(&error.category, &error.detail).map(Some),
        };
        let fingerprint = hello["fingerprint"].clone();
        let driver_fault_build = hello["faultBuild"].clone();
        if self.state().runtime_fingerprint.is_null() {
            self.append(
                "runtime_frozen",
                json!({ "fingerprint": fingerprint, "hello": hello }),
            )?;
        } else if self.state().runtime_fingerprint != fingerprint {
            let detail = format!(
                "the attempt froze runtime {} and the driver reports {}",
                self.state().runtime_fingerprint,
                fingerprint
            );
            return self.block_open("incompatible_runtime", &detail).map(Some);
        }
        // The driver is told which checkpoint the Host last recorded and
        // which state directory it belongs to. Its first save of this
        // generation comes back as `checkpoint.record`, where the Host
        // judges what the driver loaded.
        let anchor = self.state().anchor.clone();
        let params = json!({
            "requireExisting": anchor.is_some(),
            "frozen": self.frozen,
            "frozenDigest": self.state().frozen_digest,
            "stateId": self.state().state_id,
            "anchor": anchor.as_ref().map(|anchor| json!({ "seq": anchor.seq, "digest": anchor.digest })),
        });
        let Some(opened) = self.call("runtime.open", params)? else {
            return Ok(Some(Exit::DriverLost));
        };
        match opened {
            Ok(opened) => {
                // The session the driver opened must stand on the
                // checkpoint the Host recorded, whatever the driver says
                // it checked itself.
                let anchor = self.state().anchor.clone();
                let reported = &opened["checkpoint"];
                let same = anchor.as_ref().is_some_and(|anchor| {
                    reported["seq"] == json!(anchor.seq)
                        && reported["digest"] == json!(anchor.digest)
                });
                if !same && !self.faults.is_set("host.accept_any_checkpoint") {
                    let detail = format!(
                        "the driver opened on checkpoint {} and the Host recorded {}",
                        reported,
                        json!(anchor)
                    );
                    self.append(
                        "checkpoint_refused",
                        json!({ "category": "checkpoint_mismatch", "detail": detail, "at": "runtime.open", "offered": reported, "anchor": anchor, "generation": self.binding.generation }),
                    )?;
                    return self.block_open("checkpoint_mismatch", &detail).map(Some);
                }
                let pid = self.child.as_ref().map(Child::id);
                self.append(
                    "session_opened",
                    json!({
                        "generation": self.binding.generation, "driverPid": pid,
                        "created": opened["created"], "checkpoint": opened["checkpoint"],
                        // The driver's own statement of its build. It is a
                        // claim: the Host cannot check it.
                        "driverFaultBuild": driver_fault_build,
                    }),
                )?;
                Ok(None)
            }
            Err(error) => self.block_open(&error.category, &error.detail).map(Some),
        }
    }

    /// Send frames of a superseded generation and of a wrong binding on every
    /// runtime method, and check the driver's state is unchanged afterwards.
    fn probe_stale_frames(&mut self) -> Result<(), HostError> {
        let Some(Ok(before)) = self.call("runtime.inspect", json!({}))? else {
            return Ok(());
        };
        let stale = Binding {
            generation: self.binding.generation - 1,
            ..self.binding.clone()
        };
        let wrong = Binding {
            session_id: "s-other".to_owned(),
            ..self.binding.clone()
        };
        let mut probes = Vec::new();
        for (label, binding) in [("stale_generation", stale), ("wrong_session", wrong)] {
            for method in [
                "runtime.open",
                "runtime.submit",
                "runtime.continue",
                "runtime.inspect",
                "runtime.abort",
                "runtime.close",
            ] {
                let params = json!({ "requestId": "forged", "content": "forged", "payloadHash": "sha256:00", "commandId": "c-forged" });
                let Some(outcome) = self.call_as(method, Some(binding.clone()), params)? else {
                    return Ok(());
                };
                probes.push(json!({
                    "probe": label, "method": method,
                    "category": outcome.as_ref().err().map(|e| e.category.clone()),
                    "accepted": outcome.is_ok(),
                }));
            }
        }
        let Some(Ok(after)) = self.call("runtime.inspect", json!({}))? else {
            return Ok(());
        };
        self.diag(json!({ "type": "stale_probe", "probes": probes, "driverStateUnchanged": before == after, "before": before, "after": after }));
        Ok(())
    }

    /// Settle the outbox against the runtime. Inspect comes first: a command
    /// the runtime already admitted is acknowledged, never sent again; one it
    /// does not know is sent with its original identity.
    fn reconcile_outbox(&mut self) -> Result<Option<Exit>, HostError> {
        let Some(inspected) = self.call("runtime.inspect", json!({}))? else {
            return Ok(Some(Exit::DriverLost));
        };
        let inspected = match inspected {
            Ok(inspected) => inspected,
            Err(error) => return self.block_open(&error.category, &error.detail).map(Some),
        };
        let known = |request_id: &str| -> Option<Value> {
            inspected["submissions"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|s| s["requestId"] == request_id)
                .cloned()
        };
        let submits: Vec<_> = self
            .state()
            .commands
            .iter()
            .filter(|c| c.kind == "submit")
            .cloned()
            .collect();
        for command in submits {
            let found = known(&command.request_id);
            match (command.state.as_str(), found) {
                ("acked", Some(found)) if found["payloadHash"] == command.payload_hash => {}
                ("acked", _) => {
                    // The Host holds a receipt the runtime cannot show.
                    self.set_phase("needs_attention", "acknowledged_submission_missing")?;
                    return Ok(Some(Exit::NeedsAttention));
                }
                ("pending", Some(found)) if found["payloadHash"] == command.payload_hash => {
                    // Lost acknowledgment: known to the runtime, so no resend.
                    self.append("command_acked", json!({ "commandId": command.command_id, "via": "inspect", "receipt": found }))?;
                }
                ("pending", Some(_)) => {
                    self.set_phase("needs_attention", "command_conflict")?;
                    return Ok(Some(Exit::NeedsAttention));
                }
                ("pending", None) => {
                    let params = json!({ "requestId": command.request_id, "content": command.payload["content"], "payloadHash": command.payload_hash });
                    let Some(outcome) = self.call("runtime.submit", params.clone())? else {
                        // Transport loss mid-admit: uncertain. The row stays
                        // pending and is inspected on the next generation.
                        return Ok(Some(Exit::DriverLost));
                    };
                    match outcome {
                        Ok(receipt) => {
                            self.append("command_acked", json!({ "commandId": command.command_id, "via": "submit", "receipt": receipt }))?;
                        }
                        Err(error)
                            if error.admission == rig_r1_common::wire::Admission::Rejected =>
                        {
                            self.append("command_rejected", json!({ "commandId": command.command_id, "category": error.category, "detail": error.detail }))?;
                            self.set_phase("needs_attention", &error.category)?;
                            return Ok(Some(Exit::NeedsAttention));
                        }
                        Err(_) => return Ok(Some(Exit::DriverLost)),
                    }
                    if self.faults.fires("host.duplicate_submit") {
                        let again = self.call("runtime.submit", params.clone())?;
                        let again = again.map(|o| o.map_err(|e| json!(e)));
                        self.diag(json!({ "type": "duplicate_submit", "outcome": again }));
                    }
                    if self.faults.fires("host.conflicting_submit") {
                        let altered = json!({ "type": "submit", "content": "a different prompt under the same request id" });
                        let forged = json!({ "requestId": command.request_id, "content": altered["content"], "payloadHash": payload_hash(&altered).unwrap_or_default() });
                        let outcome = self.call("runtime.submit", forged)?;
                        let outcome = outcome.map(|o| o.map_err(|e| json!(e)));
                        self.diag(json!({ "type": "conflicting_submit", "outcome": outcome }));
                    }
                }
                _ => {}
            }
        }
        Ok(None)
    }

    fn continue_run(&mut self) -> Result<Option<Exit>, HostError> {
        let request_id = format!("{}:{SUBMIT_COMMAND}", self.frozen.attempt_id);
        let Some(outcome) = self.call("runtime.continue", json!({ "requestId": request_id }))?
        else {
            return Ok(Some(Exit::DriverLost));
        };
        match outcome {
            Ok(_) => {
                if self.state().phase == "created" {
                    self.set_phase("running", "submission_admitted")?;
                }
                Ok(None)
            }
            Err(error) => {
                self.diag(json!({ "type": "continue_refused", "error": json!(error) }));
                self.set_phase("needs_attention", &error.category)?;
                Ok(Some(Exit::NeedsAttention))
            }
        }
    }

    fn session(&mut self) -> Result<Exit, HostError> {
        self.spawn()?;
        if let Some(exit) = self.handshake()? {
            return Ok(exit);
        }
        if self.faults.fires("host.send_stale_frames") {
            self.probe_stale_frames()?;
        }
        if let Some(exit) = self.reconcile_outbox()? {
            return Ok(exit);
        }
        if self.state().phase == "needs_attention" {
            if !self.faults.is_set("host.resume_when_blocked") {
                // A blocked mission stays blocked. Nothing is resumed.
                return Ok(Exit::NeedsAttention);
            }
            // Test-only stand-in for an operator's decision to resume. An
            // uncertain effect is not cleared by it: the mission stays
            // blocked and the experiment observes what a resume is told.
            // Nor is a ledger that lost records it had acted on.
            if !self.state().has_uncertain_effect() && !self.state().in_doubt() {
                self.set_phase("running", "operator_resume")?;
            }
        }
        if self.state().phase == "cancelling" {
            // A stop recorded by an earlier generation is delivered before
            // any work.
            let command_id = self
                .state()
                .commands
                .iter()
                .find(|c| c.kind == "cancel")
                .map(|c| c.command_id.clone());
            if let Some(command_id) = command_id {
                self.send_abort(&command_id)?;
            }
        } else if let Some(exit) = self.continue_run()? {
            return Ok(exit);
        }
        self.serve()
    }

    /// Serve the driver until the mission is terminal or blocked, or the
    /// driver is lost.
    fn serve(&mut self) -> Result<Exit, HostError> {
        let forced = self.faults.is_set("host.resume_when_blocked");
        loop {
            self.poll_control()?;
            if self.state().phase == "cancelling" {
                self.try_confirm_cancelled()?;
                let timed_out = self
                    .abort_deadline
                    .is_some_and(|deadline| Instant::now() > deadline);
                let settled = self
                    .state()
                    .abort
                    .as_ref()
                    .is_some_and(|a| a.state == "settled");
                if self.state().phase == "cancelling" && timed_out && !settled {
                    self.escalate_abort()?;
                }
            }
            match self.state().phase.as_str() {
                "completed" => return Ok(Exit::Completed),
                "cancelled" => return Ok(Exit::Cancelled),
                "needs_attention" if self.in_flight.is_empty() => {
                    // Under the forced-resume fault the blocked run is still
                    // served, to observe what its replay is answered with.
                    let observed = self.state().observations.iter().any(|o| {
                        o["generation"] == self.binding.generation
                            && o["kind"] != "invalid_tool_call"
                    });
                    if !forced || observed || self.driver_gone {
                        return Ok(Exit::NeedsAttention);
                    }
                }
                _ => {}
            }
            if self.driver_gone && self.in_flight.is_empty() && self.state().phase != "cancelling" {
                // An effect that was applying when the driver died was
                // finished and its receipt committed before this point.
                return Ok(Exit::DriverLost);
            }
            if self.driver_gone && self.state().phase == "cancelling" && self.in_flight.is_empty() {
                let settled = self
                    .state()
                    .abort
                    .as_ref()
                    .is_some_and(|a| a.state == "settled");
                if !settled {
                    self.escalate_abort()?;
                    continue;
                }
            }
            self.pump(Duration::from_millis(20))?;
        }
    }

    /// Ask the driver to close and reap it; kill it if it does not exit.
    fn close_driver(&mut self) -> Result<(), HostError> {
        if self.child.is_none() {
            return Ok(());
        }
        if !self.driver_gone {
            let binding = self.binding.clone();
            self.request("runtime.close", Some(binding), json!({}));
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while !self.driver_gone && Instant::now() < deadline {
            self.pump(Duration::from_millis(20))?;
        }
        if !self.driver_gone {
            self.kill_driver("did not exit after close");
        } else {
            self.reap("closed");
        }
        Ok(())
    }
}

fn provider_error(error: &Value) -> WireError {
    let detail = error.to_string();
    // A reply cut short may have been processed and billed: uncertain.
    if error["kind"] == "truncated" {
        WireError::uncertain("provider_error", detail)
    } else {
        WireError::rejected("provider_error", detail)
    }
}

fn exit_for(state: &State) -> Exit {
    match state.phase.as_str() {
        "completed" => Exit::Completed,
        "cancelled" => Exit::Cancelled,
        _ => Exit::NeedsAttention,
    }
}

/// Run the Host for one generation over the state directory `dir`.
pub fn run(dir: &Path, driver_path: &Path) -> Result<(Exit, Value), HostError> {
    let mut host = Host::open(dir, driver_path)?;
    host.recover()?;
    let exit = if host.state().terminal() {
        exit_for(host.state())
    } else if host.state().in_doubt() && !host.faults.is_set("host.resume_when_blocked") {
        // The ledger lost records this Host had acted on. No driver is
        // started and nothing is replayed.
        Exit::NeedsAttention
    } else {
        let exit = host.session()?;
        // No driver process outlives its host run.
        host.close_driver()?;
        exit
    };
    host.refuse_unrecorded_cancel()?;
    let mut summary = host.state().summary();
    summary["exit"] = json!(exit.name());
    summary["ledger"] = json!({ "records": host.ledger.seq(), "head": host.ledger.head(), "tailFoundOnOpen": host.ledger.found.name() });
    Ok((exit, summary))
}

/// The command id of the operator cancel waiting in the control directory.
fn pending_cancel(dir: &Path) -> Option<String> {
    let bytes = std::fs::read(dir.join("control").join("cancel.json")).ok()?;
    let request: Value = serde_json::from_slice(&bytes).ok()?;
    Some(
        request["commandId"]
            .as_str()
            .unwrap_or("c-cancel-1")
            .to_owned(),
    )
}

/// Why a mission in `phase` cannot be cancelled, if it cannot.
fn cancel_refusal(phase: &str) -> Option<&'static str> {
    match phase {
        "needs_attention" => Some(
            "the mission is blocked; a blocked mission is not resumed and not cancelled by this stand-in",
        ),
        "completed" => Some("the mission is completed; there is nothing to cancel"),
        "cancelled" => Some("the mission is already cancelled"),
        _ => None,
    }
}

/// What `rig-host cancel` did.
pub enum CancelRequest {
    /// Written to the control directory. A running Host records it at its
    /// next poll; otherwise the next run does. `phase` is the phase read
    /// when the request was written.
    Requested { phase: String },
    /// Not written: the mission is blocked or over, so no Host run would
    /// record it.
    Refused { phase: String, detail: String },
}

/// Write an operator cancel into the control directory of `dir`, where the
/// running host picks it up. A mission that is blocked or over is not
/// cancelled: the request is refused here, and nothing is written, because
/// no Host run would ever record it.
pub fn request_cancel(dir: &Path, command_id: &str) -> Result<CancelRequest, HostError> {
    let replayed = crate::ledger::replay(&ledger_dir(dir))?;
    let phase = replayed.state.phase.clone();
    // A lost ledger tail blocks the mission at the next run, before any
    // driver is started: a cancel written now would not be recorded either.
    let lost = matches!(replayed.tail, Tail::Lost { .. })
        .then_some("the ledger tail is lost; the next run blocks the mission and starts no driver");
    if let Some(detail) = cancel_refusal(&phase).or(lost) {
        return Ok(CancelRequest::Refused {
            phase,
            detail: detail.to_owned(),
        });
    }
    let body = json!({ "commandId": command_id, "actor": "operator" });
    fsio::write_atomic(
        &dir.join("control").join("cancel.json"),
        body.to_string().as_bytes(),
    )?;
    Ok(CancelRequest::Requested { phase })
}
