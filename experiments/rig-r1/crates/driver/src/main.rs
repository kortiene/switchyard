//! `rig-driver`: an experimental `RigRuntime` driver.
//!
//! One process, started by the Host stand-in, speaking JSON Lines on stdio.
//! It is the only crate of the prototype that links Rig. It steps Rig's
//! `AgentRun` through the host-driven interface (`next_step`,
//! `model_response`, `answer`) and owns nothing with an effect:
//!
//! * a model call leaves only as a `model.request` to the Host;
//! * a tool call leaves only as an `execution.request` to the Host;
//! * the run is persisted (driver envelope + Rig's own serialization) before
//!   each of those is sent.
//!
//! The driver reports observations. It decides no mission state.

mod checkpoint;
mod gateway;
mod link;

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use rig_agent::handlers::{Handlers, ModelHandle};
use rig_agent::run::{
    AgentRun, AgentRunStep, ExecCall, ModelTurn, ModelTurnOutcome, PendingToolCall,
    PreparedRequest, RUN_FORMAT, RunSpec, prepare_request,
};
use rig_core::completion::{ModelRef, ToolDefinition};
use rig_core::driver::Model;
use rig_core::effect::HandlerKey;
use rig_core::message::ToolName;
use rig_core::serve::adapters::ModelAdapter;
use rig_core::test_utils::MockScript;
use rig_core::tool::{ToolOutput, ToolResult};
use rig_r1_common::canon::payload_hash;
use rig_r1_common::fault::{self, Faults};
use rig_r1_common::mission::{Frozen, effect_payload};
use rig_r1_common::wire::{Frame, Kind, PROTOCOL, WireError};
use rig_r1_common::{fsio, ids};
use rig_r1_fixture::provider::Provider;
use serde_json::{Value, json};

use checkpoint::{CheckpointError, Header, Submission, ToolTask};
use gateway::{Diag, Gateway, Slot, lock};
use link::{CallError, Link};

/// The Rig versions this driver is built against. `Cargo.toml` pins them
/// exactly and `Cargo.lock` records them; a test of the harness checks that
/// the lockfile agrees with these constants.
const RIG_AGENT_VERSION: &str = "0.47.2";
const RIG_CORE_VERSION: &str = "0.47.2";

/// Every future here is ready on first poll: the transport blocks inside
/// the poll while the Host answers. A no-op waker is the whole runtime, as
/// in upstream's own host-driven fixture (`tests/fixtures/agent_run_stepper`).
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
    }
}

/// The Host went away. The driver has nothing left to do but exit; whatever
/// it persisted is what the next generation resumes from.
struct HostGone(String);

/// How one pass of the step loop ended.
enum Drove {
    /// The run finished, blocked or was stopped; the driver is idle again.
    Idle,
}

struct Session {
    frozen: Frozen,
    header: Header,
    run: Option<AgentRun>,
    spec: RunSpec,
    model: ModelHandle,
    /// Keeps the model's handler registered for the life of the session.
    _handlers: Handlers,
    definitions: Vec<Arc<ToolDefinition>>,
}

struct Driver {
    storage: PathBuf,
    faults: Arc<Faults>,
    link: Arc<Mutex<Link>>,
    slot: Arc<Mutex<Slot>>,
    diag: Arc<Diag>,
    session: Option<Session>,
    closing: bool,
    /// Held for the life of the process: one driver per storage directory.
    _lock: std::fs::File,
}

fn rejected(category: &str, detail: impl Into<String>) -> WireError {
    WireError::rejected(category, detail)
}

impl Driver {
    fn start(storage: PathBuf) -> Result<Self, String> {
        fsio::create_private_dir(&storage).map_err(|error| error.to_string())?;
        // One driver per storage directory. A predecessor that is still
        // exiting gets a moment; one that stays is not worked around.
        let lock_file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(storage.join("lock"))
            .map_err(|error| error.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while lock_file.try_lock().is_err() {
            if Instant::now() > deadline {
                return Err("the driver storage is locked by another driver process".to_owned());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let faults = Arc::new(Faults::from_env(fault::DRIVER_ENV));
        let mut link = Link::new(storage.clone(), Arc::clone(&faults));
        link.load_stop();
        let diag =
            Diag::open(&storage.join("diagnostics.jsonl")).map_err(|error| error.to_string())?;
        Ok(Self {
            storage,
            faults,
            link: Arc::new(Mutex::new(link)),
            slot: Arc::new(Mutex::new(Slot::default())),
            diag: Arc::new(diag),
            session: None,
            closing: false,
            _lock: lock_file,
        })
    }

    fn log(&self, message: &str) {
        let generation = lock(&self.link)
            .binding
            .as_ref()
            .map_or(0, |binding| binding.generation);
        eprintln!(
            "[driver g{generation} pid {}] {message}",
            std::process::id()
        );
    }

    fn diag(&self, mut record: Value) {
        record["pid"] = json!(std::process::id());
        record["generation"] = json!(
            lock(&self.link)
                .binding
                .as_ref()
                .map_or(0, |binding| binding.generation)
        );
        self.diag.write(record);
    }

    /// What this runtime is. The Host freezes it for the attempt at the
    /// first open and refuses any other afterwards.
    fn runtime_fingerprint(&self) -> Value {
        json!({
            "driver": "rig-r1-driver",
            "driverVersion": env!("CARGO_PKG_VERSION"),
            "build": self.faults.value("driver.fingerprint").unwrap_or("dev"),
            "protocol": PROTOCOL,
            "checkpointSchema": checkpoint::SCHEMA,
            "checkpointVersion": checkpoint::VERSION,
            "rigAgent": RIG_AGENT_VERSION,
            "rigCore": RIG_CORE_VERSION,
            "rigRunFormat": RUN_FORMAT,
        })
    }

    fn reply(&self, to: &Frame, outcome: Result<Value, WireError>) {
        lock(&self.link).reply(to, outcome);
    }

    // ----- idle loop -----------------------------------------------------

    fn serve(&mut self) -> Result<(), String> {
        loop {
            let frame = {
                let mut link = lock(&self.link);
                if link.deferred.is_empty() {
                    link.read()?
                } else {
                    Some(link.deferred.remove(0))
                }
            };
            let Some(frame) = frame else {
                self.log("the host closed the stream; exiting");
                return Ok(());
            };
            if frame.kind != Kind::Request {
                continue;
            }
            match self.request(&frame) {
                Ok(()) => {}
                Err(HostGone(detail)) => {
                    self.log(&format!("the host went away: {detail}"));
                    return Ok(());
                }
            }
            if self.closing {
                return Ok(());
            }
        }
    }

    fn request(&mut self, frame: &Frame) -> Result<(), HostGone> {
        let params = frame.params.clone().unwrap_or(Value::Null);
        match frame.method() {
            "runtime.hello" => {
                let hello = json!({
                    "protocol": PROTOCOL,
                    "fingerprint": self.runtime_fingerprint(),
                    "capabilities": {
                        "checkpoint": true, "abort": true, "inspect": true,
                        "steer": false, "followUp": false, "streaming": false,
                    },
                });
                self.reply(frame, Ok(hello));
                return Ok(());
            }
            // Nothing is open, so there is nothing a close could disturb.
            "runtime.close" if self.session.is_none() => {
                self.reply(frame, Ok(json!({ "closed": true })));
                self.closing = true;
                return Ok(());
            }
            "runtime.open" if self.session.is_none() => {
                let outcome = self.open(frame, &params);
                if let Err(error) = &outcome {
                    self.diag(json!({ "type": "open_refused", "category": error.category, "detail": error.detail }));
                }
                self.reply(frame, outcome);
                return Ok(());
            }
            _ => {}
        }
        // Every other method is fenced by the open session's binding before
        // anything about the frame is acted on.
        let checked = lock(&self.link).check_binding(frame);
        if let Err(error) = checked {
            let seq = self.session.as_ref().map(|session| session.header.seq);
            self.diag(json!({
                "type": "frame_rejected", "category": error.category, "method": frame.method(),
                "offeredBinding": frame.binding, "checkpointSeq": seq,
            }));
            self.reply(frame, Err(error));
            return Ok(());
        }
        match frame.method() {
            "runtime.open" => self.reply(
                frame,
                Err(rejected(
                    "session_already_open",
                    "this process already holds the session",
                )),
            ),
            "runtime.inspect" => {
                let mut snapshot = lock(&self.link).snapshot.clone();
                snapshot["stop"] = json!(lock(&self.link).stop);
                self.reply(frame, Ok(snapshot));
            }
            "runtime.submit" => {
                let outcome = self.submit(&params);
                self.reply(frame, outcome);
            }
            "runtime.continue" => match self.may_continue(&params) {
                Err(error) => self.reply(frame, Err(error)),
                Ok(()) => {
                    self.reply(frame, Ok(json!({ "started": true })));
                    self.probes()?;
                    let Drove::Idle = self.drive()?;
                }
            },
            "runtime.abort" => {
                if self.faults.is_set("driver.ignore_abort") {
                    // An uncooperative runtime: neither recorded nor answered.
                    return Ok(());
                }
                let accepted = lock(&self.link).accept_stop(&params);
                let outcome = accepted.map(|_| self.settle_stop());
                self.reply(frame, outcome);
            }
            "runtime.close" => {
                self.reply(frame, Ok(json!({ "closed": true })));
                self.closing = true;
            }
            other => {
                let error = rejected(
                    "unsupported_capability",
                    format!("the driver serves no method `{other}`"),
                );
                self.reply(frame, Err(error));
            }
        }
        Ok(())
    }

    // ----- open ----------------------------------------------------------

    /// Open the session for one generation. Either the checkpoint is fully
    /// compatible and the whole run is resumed, or nothing is: a refusal
    /// writes nothing and binds nothing.
    fn open(&mut self, frame: &Frame, params: &Value) -> Result<Value, WireError> {
        let binding = frame
            .binding
            .clone()
            .ok_or_else(|| rejected("binding_mismatch", "runtime.open carries no binding"))?;
        let frozen: Frozen = serde_json::from_value(params["frozen"].clone()).map_err(|error| {
            rejected(
                "invalid_frozen",
                format!("the frozen inputs do not parse: {error}"),
            )
        })?;
        let digest = frozen
            .digest()
            .map_err(|error| rejected("invalid_frozen", error.to_string()))?;
        if params["frozenDigest"] != digest.as_str() {
            return Err(rejected(
                "invalid_frozen",
                "the frozen inputs do not hash to the stated digest",
            ));
        }
        if (
            binding.mission_id.as_str(),
            binding.attempt_id.as_str(),
            binding.session_id.as_str(),
        ) != (
            frozen.mission_id.as_str(),
            frozen.attempt_id.as_str(),
            frozen.session_id.as_str(),
        ) {
            return Err(rejected(
                "binding_mismatch",
                "the binding does not name the frozen mission, attempt and session",
            ));
        }
        let mut fingerprint = self.runtime_fingerprint();
        fingerprint["frozenDigest"] = json!(digest);
        fingerprint["catalogDigest"] = json!(
            frozen
                .catalog_digest()
                .map_err(|error| rejected("invalid_frozen", error.to_string()))?
        );
        let limit = frozen.limits.max_checkpoint_bytes;

        let loaded = checkpoint::load(&self.storage).map_err(|error| match error {
            CheckpointError::Incompatible(detail) => rejected("incompatible_checkpoint", detail),
            CheckpointError::Corrupt(detail) => rejected("checkpoint_corrupt", detail),
            other => WireError::uncertain("storage_failed", other.to_string()),
        })?;
        let (mut header, run, created) = match loaded {
            None => {
                if params["requireExisting"] == true {
                    return Err(rejected(
                        "checkpoint_missing",
                        "the host expects an existing session and the driver has no checkpoint",
                    ));
                }
                let header = Header {
                    schema: checkpoint::SCHEMA.to_owned(),
                    version: checkpoint::VERSION,
                    fingerprint,
                    mission_id: binding.mission_id.clone(),
                    attempt_id: binding.attempt_id.clone(),
                    session_id: binding.session_id.clone(),
                    last_generation: 0,
                    seq: 0,
                    status: "empty".to_owned(),
                    submission: None,
                    tool_tasks: BTreeMap::new(),
                    blocked: None,
                    run_bytes: 0,
                    run_digest: String::new(),
                };
                (header, None, true)
            }
            Some(loaded) => {
                self.diag(json!({
                    "type": "checkpoint_read", "fileDigest": loaded.file_digest, "fileBytes": loaded.file_bytes,
                    "seq": loaded.header.seq, "status": loaded.header.status,
                    "lastGeneration": loaded.header.last_generation, "offeredGeneration": binding.generation,
                }));
                let header = loaded.header;
                // The fingerprint: same driver, same Rig, same run format,
                // same frozen mission and catalog, or no resume at all.
                let (stored, ours) = (&header.fingerprint, &fingerprint);
                let keys = stored
                    .as_object()
                    .into_iter()
                    .chain(ours.as_object())
                    .flat_map(|map| map.keys());
                for key in keys {
                    if stored[key] != ours[key] {
                        return Err(rejected(
                            "incompatible_checkpoint",
                            format!(
                                "resume refused: the checkpoint was written with {key} = {}, this driver and mission have {key} = {}",
                                stored[key], ours[key]
                            ),
                        ));
                    }
                }
                if (
                    header.mission_id.as_str(),
                    header.attempt_id.as_str(),
                    header.session_id.as_str(),
                ) != (
                    binding.mission_id.as_str(),
                    binding.attempt_id.as_str(),
                    binding.session_id.as_str(),
                ) {
                    return Err(rejected(
                        "binding_mismatch",
                        "the checkpoint belongs to another mission, attempt or session",
                    ));
                }
                if binding.generation <= header.last_generation {
                    return Err(rejected(
                        "stale_generation",
                        format!(
                            "generation {} cannot open a checkpoint already opened by generation {}",
                            binding.generation, header.last_generation
                        ),
                    ));
                }
                // Rig reads its own state last, and whole: its envelope
                // format is checked by Rig, and an unknown key is refused.
                let run = if loaded.run == b"null" {
                    None
                } else {
                    Some(
                        serde_json::from_slice::<AgentRun>(&loaded.run).map_err(|error| {
                            rejected(
                                "incompatible_checkpoint",
                                format!("Rig refused the run state: {error}"),
                            )
                        })?,
                    )
                };
                (header, run, false)
            }
        };

        let (handlers, model) = self
            .model(&frozen)
            .map_err(|detail| rejected("runtime_setup_failed", detail))?;
        let definitions = frozen
            .tools
            .iter()
            .map(|tool| {
                let name = ToolName::new(tool.name.as_str())
                    .map_err(|_| rejected("invalid_frozen", "a catalog tool has no name"))?;
                Ok(Arc::new(ToolDefinition::new(
                    name,
                    tool.description.as_str(),
                    tool.parameters.clone(),
                )))
            })
            .collect::<Result<Vec<_>, WireError>>()?;
        let spec = RunSpec {
            preamble: frozen.preamble.clone(),
            max_turns: Some(frozen.max_turns as usize),
            ..RunSpec::new()
        };

        // The fence: from here an older generation cannot open this state.
        header.last_generation = binding.generation;
        let bytes =
            run_bytes(run.as_ref()).map_err(|detail| rejected("runtime_setup_failed", detail))?;
        let saved = checkpoint::save(&self.storage, &mut header, &bytes, limit).map_err(
            |error| match error {
                CheckpointError::TooLarge { .. } => {
                    rejected("checkpoint_too_large", error.to_string())
                }
                other => WireError::uncertain("storage_failed", other.to_string()),
            },
        )?;
        lock(&self.link).binding = Some(binding);
        self.session = Some(Session {
            frozen,
            header,
            run,
            spec,
            model,
            _handlers: handlers,
            definitions,
        });
        self.saved("open", saved);
        self.log(&format!(
            "session open ({})",
            if created {
                "new"
            } else {
                "resumed from checkpoint"
            }
        ));
        Ok(json!({ "created": created, "checkpoint": self.checkpoint_summary() }))
    }

    /// The one model of the session, behind the gateway transport.
    fn model(&self, frozen: &Frozen) -> Result<(Handlers, ModelHandle), String> {
        let local = match self.faults.value("driver.local_model") {
            Some(dir) => Some(Arc::new(
                Provider::open(Path::new(dir)).map_err(|error| error.to_string())?,
            )),
            None => None,
        };
        let gateway = Gateway {
            link: Arc::clone(&self.link),
            slot: Arc::clone(&self.slot),
            faults: Arc::clone(&self.faults),
            diag: Arc::clone(&self.diag),
            route: frozen.model.route.clone(),
            local,
        };
        let handlers = Handlers::default();
        handlers
            .register(
                "model",
                ModelAdapter::new(
                    ModelRef::new(frozen.model.label.as_str()),
                    Model::new(MockScript::new("stub"), gateway),
                ),
            )
            .map_err(|error| error.to_string())?;
        let model: ModelHandle = handlers
            .handle(&HandlerKey::from("model"))
            .map_err(|error| error.to_string())?;
        Ok((handlers, model))
    }

    // ----- checkpoint ----------------------------------------------------

    fn session(&mut self) -> &mut Session {
        self.session.as_mut().expect("a session is open")
    }

    fn checkpoint_summary(&self) -> Value {
        let Some(session) = &self.session else {
            return Value::Null;
        };
        let header = &session.header;
        json!({
            "seq": header.seq, "status": header.status, "runBytes": header.run_bytes,
            "runDigest": header.run_digest, "lastGeneration": header.last_generation,
        })
    }

    /// Persist the run as it is now. Nothing with an effect is asked of the
    /// Host on the strength of state that is not on disk.
    fn save(&mut self, step: &str) -> Result<(), CheckpointError> {
        let storage = self.storage.clone();
        let session = self.session();
        let limit = session.frozen.limits.max_checkpoint_bytes;
        let bytes = run_bytes(session.run.as_ref()).map_err(CheckpointError::Incompatible)?;
        let saved = checkpoint::save(&storage, &mut session.header, &bytes, limit)?;
        self.saved(step, saved);
        Ok(())
    }

    fn saved(&mut self, step: &str, saved: checkpoint::Saved) {
        let session = self.session.as_ref().expect("a session is open");
        let (header, run) = (&session.header, session.run.as_ref());
        self.diag(json!({
            "type": "checkpoint_saved", "step": step, "seq": header.seq, "status": header.status,
            "bytes": saved.bytes, "headerBytes": saved.header_bytes, "runBytes": saved.run_bytes,
            "turn": run.map(AgentRun::turn), "modelCalls": run.map(|run| run.completion_calls().len()),
            "limit": session.frozen.limits.max_checkpoint_bytes,
        }));
        let snapshot = json!({
            "status": header.status,
            "submissions": header.submission.iter().collect::<Vec<_>>(),
            "turn": run.map(AgentRun::turn),
            "modelCalls": run.map(|run| run.completion_calls().len()),
            "toolTasks": header.tool_tasks,
            "blocked": header.blocked,
            "checkpoint": self.checkpoint_summary(),
        });
        lock(&self.link).snapshot = snapshot;
    }

    // ----- submit / continue --------------------------------------------

    fn submit(&mut self, params: &Value) -> Result<Value, WireError> {
        let request_id = params["requestId"].as_str().unwrap_or_default().to_owned();
        let content = params["content"].as_str().unwrap_or_default().to_owned();
        let stated = params["payloadHash"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let hash = payload_hash(&json!({ "type": "submit", "content": content }))
            .map_err(|error| rejected("invalid_payload", error.to_string()))?;
        if request_id.is_empty() || hash != stated {
            return Err(rejected(
                "payload_hash_mismatch",
                "the submission does not hash to the stated payloadHash",
            ));
        }
        let receipt = |submission: &Submission, duplicate: bool| {
            let receipt = json!(submission);
            let digest = payload_hash(&receipt).unwrap_or_default();
            json!({ "receipt": receipt, "receiptDigest": digest, "duplicate": duplicate })
        };
        if let Some(existing) = &self.session().header.submission {
            return if existing.request_id != request_id {
                Err(rejected(
                    "session_busy",
                    "the session already holds another submission",
                ))
            } else if existing.payload_hash != hash {
                // The same identity with another payload is never a duplicate.
                Err(rejected(
                    "command_conflict",
                    "this request id is bound to a different payload",
                ))
            } else {
                // The original receipt, and nothing else happens.
                Ok(receipt(existing, true))
            };
        }
        if lock(&self.link).stop_requested() {
            return Err(rejected(
                "stopping",
                "a stop is recorded; nothing is admitted",
            ));
        }
        self.faults.hit("driver.submit.before_admit");
        let session = self.session();
        let submission = Submission {
            request_id,
            payload_hash: hash,
            admitted_seq: session.header.seq + 1,
        };
        session.run = Some(AgentRun::from_spec(&session.spec, content.as_str(), None));
        session.header.submission = Some(submission.clone());
        session.header.status = "admitted".to_owned();
        if let Err(error) = self.save("submit") {
            let session = self.session();
            session.run = None;
            session.header.submission = None;
            session.header.status = "empty".to_owned();
            return Err(match error {
                CheckpointError::TooLarge { .. } => {
                    rejected("checkpoint_too_large", error.to_string())
                }
                other => WireError::uncertain("storage_failed", other.to_string()),
            });
        }
        // Admitted durably. A crash from here leaves the Host uncertain and
        // inspect answers it.
        self.faults.hit("driver.submit.after_admit");
        Ok(receipt(&submission, false))
    }

    fn may_continue(&mut self, params: &Value) -> Result<(), WireError> {
        let stopping = lock(&self.link).stop_requested();
        let session = self.session();
        let known = session
            .header
            .submission
            .as_ref()
            .is_some_and(|submission| params["requestId"] == submission.request_id.as_str());
        if !known || session.run.is_none() {
            return Err(rejected(
                "unknown_submission",
                "no run was admitted under this request id",
            ));
        }
        if stopping || session.header.status == "cancelled" {
            return Err(rejected(
                "stopping",
                "a stop is recorded; the run is not continued",
            ));
        }
        Ok(())
    }

    // ----- the step loop -------------------------------------------------

    fn stop_requested(&self) -> bool {
        lock(&self.link).stop_requested()
    }

    /// Step the run until it is done, blocked or stopped.
    fn drive(&mut self) -> Result<Drove, HostGone> {
        loop {
            if self.stop_requested() {
                let detail = self.settle_stop();
                lock(&self.link).event("abort.settled", detail);
                return Ok(Drove::Idle);
            }
            let step = self
                .session()
                .run
                .as_mut()
                .expect("a run is admitted")
                .next_step();
            let step = match step {
                Ok(step) => step,
                Err(error) => return Ok(self.block("run_failed", &error.to_string())),
            };
            let proceed = match step {
                AgentRunStep::CallModel {
                    prompt,
                    history,
                    turn,
                } => self.call_model(prompt, &history, turn)?,
                AgentRunStep::CallTools { calls } => self.call_tools(calls)?,
                AgentRunStep::Done(response) => {
                    if self.session().header.status != "done" {
                        self.session().header.status = "done".to_owned();
                        if let Err(error) = self.save("done") {
                            return Ok(self.block(category(&error), &error.to_string()));
                        }
                    }
                    let usage = response.usage();
                    let completed = json!({
                        "output": response.output(),
                        "modelCalls": response.requests(),
                        "usage": { "inputTokens": usage.input_tokens, "outputTokens": usage.output_tokens },
                        "transportSendsInThisProcess": lock(&self.slot).sends,
                        "checkpoint": self.checkpoint_summary(),
                    });
                    self.log("run completed");
                    lock(&self.link).event("run.completed", completed);
                    return Ok(Drove::Idle);
                }
            };
            if !proceed {
                return Ok(Drove::Idle);
            }
        }
    }

    /// Record that the run cannot go on and tell the Host. The Host decides
    /// what the mission becomes.
    fn block(&mut self, category: &str, detail: &str) -> Drove {
        self.log(&format!("blocked: {category}: {detail}"));
        let blocked = json!({ "category": category, "detail": detail });
        let session = self.session();
        session.header.status = "blocked".to_owned();
        session.header.blocked = Some(blocked.clone());
        // If even this cannot be stored the previous checkpoint stands.
        let persisted = self.save("blocked").is_ok();
        let mut event = blocked;
        event["persisted"] = json!(persisted);
        event["checkpoint"] = self.checkpoint_summary();
        lock(&self.link).event("run.blocked", event);
        Drove::Idle
    }

    /// One `CallModel` step. Returns whether the loop goes on.
    fn call_model(
        &mut self,
        prompt: Arc<rig_core::message::Message>,
        history: &[Arc<rig_core::message::Message>],
        turn: usize,
    ) -> Result<bool, HostGone> {
        let (attempt_id, session_id, request_id) = {
            let session = self.session();
            let request_id = session
                .header
                .submission
                .as_ref()
                .map(|s| s.request_id.clone())
                .unwrap_or_default();
            (
                session.frozen.attempt_id.clone(),
                session.frozen.session_id.clone(),
                request_id,
            )
        };
        let mut definitions = self.session().definitions.clone();
        if self.faults.is_set("driver.advertise_extra_tool") {
            // A driver that offers the model a tool the Host never froze.
            let name = ToolName::new("shell.exec").expect("a tool name");
            definitions.push(Arc::new(ToolDefinition::new(
                name,
                "run a command",
                json!({ "type": "object" }),
            )));
        }
        let session = self.session();
        let run = session.run.as_mut().expect("a run is admitted");
        let prepared = prepare_request(
            &session.spec,
            &session.model.capabilities(),
            (*prompt).clone(),
            history,
            definitions,
            run.output_tool_name(),
            None,
        );
        let PreparedRequest {
            request, policy, ..
        } = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                self.block("request_preparation_failed", &error.to_string());
                return Ok(false);
            }
        };
        run.advertise_tools(turn, request.tools.clone());
        session.header.status = "running".to_owned();
        session.header.blocked = None;
        if let Err(error) = self.save("before_model_request") {
            self.block(category(&error), &error.to_string());
            return Ok(false);
        }
        // A re-issued step carries the same turn, so it maps to the same
        // model request identity in any generation.
        let id = ids::model_request_id(&attempt_id, &session_id, &request_id, turn as u64);
        {
            let mut slot = lock(&self.slot);
            slot.model_request_id = id.clone();
            slot.request_id = request_id;
            slot.turn = turn as u64;
        }
        self.faults.hit("driver.model.before_send");
        let model = self.session().model.clone();
        let response = block_on(model.call(request));
        let response = match response {
            Ok(response) => response,
            Err(report) => {
                let (error, closed) = {
                    let mut slot = lock(&self.slot);
                    (slot.error.take(), slot.closed)
                };
                if closed {
                    return Err(HostGone(report.message));
                }
                self.diag(json!({
                    "type": "model_call_failed", "modelRequestId": id, "turn": turn,
                    "hostCategory": error.as_ref().map(|e| e.category.clone()),
                    "rigKind": format!("{:?}", report.kind), "rigRetryable": report.retryable,
                    "message": report.message,
                }));
                if self.stop_requested() {
                    return Ok(true);
                }
                // Never retried here: the failure is reported as it is.
                match error {
                    Some(error) => self.block(&error.category, &error.detail),
                    None => self.block("model_call_failed", &report.message),
                };
                return Ok(false);
            }
        };
        // The response is in this process only. A crash here loses it; the
        // Host still has it and answers the re-issued step from its record.
        self.faults.hit("driver.model.after_response");
        let meta = lock(&self.slot).meta.clone();
        self.diag(
            json!({ "type": "model_response", "modelRequestId": id, "turn": turn, "meta": meta }),
        );
        let run = self.session().run.as_mut().expect("a run is admitted");
        let mut outcome = run.model_response(ModelTurn::from_policy(&response, policy));
        loop {
            match outcome {
                Ok(ModelTurnOutcome::NeedsResolution(context)) => {
                    // Rig will not hand out a call to a tool that was not
                    // advertised for the turn. The driver has no hook that
                    // repairs or retries: Rig's unhandled policy applies.
                    let invalid = json!({
                        "toolName": context.tool_name, "reason": format!("{:?}", context.reason),
                        "availableTools": context.available_tools, "turn": turn,
                    });
                    self.diag(json!({ "type": "invalid_tool_call", "detail": invalid }));
                    lock(&self.link).event("run.invalid_tool_call", invalid);
                    let run = self.session().run.as_mut().expect("a run is admitted");
                    outcome = run.resolve_unhandled_invalid_tool_call();
                }
                Ok(_) => break,
                Err(error) => {
                    self.block("invalid_tool_call", &error.to_string());
                    return Ok(false);
                }
            }
        }
        if let Err(error) = self.save("after_model_response") {
            self.block(category(&error), &error.to_string());
            return Ok(false);
        }
        Ok(true)
    }

    /// One `CallTools` step. Returns whether the loop goes on.
    fn call_tools(&mut self, calls: Vec<PendingToolCall>) -> Result<bool, HostGone> {
        // 1. Give every open call its durable identity and persist the
        //    mapping before anything is dispatched.
        let mut planned = Vec::new();
        for call in calls {
            match call {
                PendingToolCall::Execute(call) => match self.plan(&call) {
                    Ok(task) => planned.push((call, task)),
                    Err((category, detail)) => {
                        self.block(category, &detail);
                        return Ok(false);
                    }
                },
                PendingToolCall::Malformed(call) => {
                    let invalid =
                        json!({ "toolName": call.name().as_str(), "reason": "MalformedArguments" });
                    lock(&self.link).event("run.invalid_tool_call", invalid);
                    let run = self.session().run.as_mut().expect("a run is admitted");
                    if let Err(error) = run.answer(call.answer(None)) {
                        self.block("run_failed", &error.to_string());
                        return Ok(false);
                    }
                }
                other => {
                    self.block("unsupported_pending_call", &format!("{other:?}"));
                    return Ok(false);
                }
            }
        }
        if let Err(error) = self.save("before_tool_dispatch") {
            self.block(category(&error), &error.to_string());
            return Ok(false);
        }
        self.faults.hit("driver.tool.before_dispatch");

        // 2. Ask the Host for each effect, one at a time.
        for (call, task) in planned {
            if self.stop_requested() {
                return Ok(true);
            }
            let key = format!("{}:{}", task.turn, task.slot);
            let params = self.effect_params(&call, &task);
            let reply = lock(&self.link).call("execution.request", params.clone());
            let reply = match reply {
                Ok(reply) => reply,
                Err(CallError::Closed(detail)) => return Err(HostGone(detail)),
                Err(CallError::Wire(error)) => {
                    self.diag(json!({
                        "type": "effect_refused", "toolTaskId": task.tool_task_id,
                        "category": error.category, "admission": error.admission, "detail": error.detail,
                    }));
                    if self.stop_requested() {
                        return Ok(true);
                    }
                    // No blind retry and no invented result for the model:
                    // the run stops here and the Host is told why.
                    self.block(&error.category, &error.detail);
                    return Ok(false);
                }
            };
            // The receipt is in this process only until the next save. A
            // crash here is answered by the Host with the same receipt.
            self.faults.hit("driver.tool.after_receipt");
            let digest = reply["receiptDigest"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            self.diag(json!({
                "type": "effect_receipt", "toolTaskId": task.tool_task_id, "receiptDigest": digest,
                "operationId": reply["receipt"]["operationId"], "replayed": reply["replayed"],
            }));
            self.echo_probes(&params, &digest)?;
            let output = json!({
                "applied": true, "receiptDigest": digest, "bytes": reply["receipt"]["result"]["bytes"],
            });
            let session = self.session();
            let run = session.run.as_mut().expect("a run is admitted");
            if let Err(error) =
                run.answer(call.answer(ToolResult::success(ToolOutput::json(output))))
            {
                self.block("run_failed", &error.to_string());
                return Ok(false);
            }
            if let Some(entry) = session.header.tool_tasks.get_mut(&key) {
                entry.state = "answered".to_owned();
                entry.receipt_digest = digest;
            }
            if let Err(error) = self.save("after_tool_receipt") {
                self.block(category(&error), &error.to_string());
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The durable identity of one executable call. Rig 0.47.2 exposes the
    /// call's turn and slot only through its serialized form, so that is
    /// where they are read.
    fn plan(&mut self, call: &ExecCall) -> Result<ToolTask, (&'static str, String)> {
        let position = serde_json::to_value(call).ok();
        let position = position
            .as_ref()
            .and_then(|value| Some((value["turn"].as_u64()?, value["index"].as_u64()?)));
        let Some((turn, slot)) = position else {
            return Err((
                "run_position_unavailable",
                "Rig's pending call does not serialize a turn and index".to_owned(),
            ));
        };
        let session = self.session();
        let Some(spec) = session.frozen.tool(call.name().as_str()).cloned() else {
            return Err((
                "unauthorized_tool",
                format!(
                    "the run asks for tool `{}` outside the frozen catalog",
                    call.name()
                ),
            ));
        };
        let request_id = session
            .header
            .submission
            .as_ref()
            .map(|s| s.request_id.clone())
            .unwrap_or_default();
        let call_id = call.id().wire().into_owned();
        let payload = effect_payload(
            &spec.method,
            &call.arguments(),
            &spec.scope,
            spec.deadline_ms,
        );
        let hash =
            payload_hash(&payload).map_err(|error| ("invalid_payload", error.to_string()))?;
        let task = ToolTask {
            tool_task_id: ids::tool_task_id(
                &session.frozen.session_id,
                &request_id,
                turn,
                slot,
                &call_id,
            ),
            turn,
            slot,
            call_id,
            tool: spec.name.clone(),
            effect_key: spec.effect_key.clone(),
            payload_hash: hash,
            state: "pending".to_owned(),
            receipt_digest: String::new(),
        };
        let key = format!("{turn}:{slot}");
        match session.header.tool_tasks.get(&key) {
            // A call this checkpoint already mapped must map the same way.
            Some(existing)
                if existing.tool_task_id != task.tool_task_id
                    || existing.payload_hash != task.payload_hash =>
            {
                Err((
                    "checkpoint_inconsistent",
                    format!("tool task {key} no longer matches the run's pending call"),
                ))
            }
            Some(existing) => Ok(existing.clone()),
            None => {
                session.header.tool_tasks.insert(key, task.clone());
                Ok(task)
            }
        }
    }

    fn effect_params(&mut self, call: &ExecCall, task: &ToolTask) -> Value {
        let session = self.session();
        let spec = session
            .frozen
            .tool(&task.tool)
            .cloned()
            .expect("a planned tool is in the catalog");
        json!({
            "tool": spec.name, "method": spec.method, "toolTaskId": task.tool_task_id,
            "effectKey": spec.effect_key, "scope": spec.scope, "deadlineMs": spec.deadline_ms,
            "arguments": call.arguments(), "payloadHash": task.payload_hash,
        })
    }

    // ----- stop ----------------------------------------------------------

    /// Settle an accepted stop: the run takes no further step, and that is
    /// durable before it is reported. Rig's run state has no cancelled
    /// state; the driver's envelope carries it.
    fn settle_stop(&mut self) -> Value {
        if self.faults.fires("driver.late_request_after_abort") {
            self.late_requests();
        }
        if self.session().header.status != "cancelled" {
            self.session().header.status = "cancelled".to_owned();
            if let Err(error) = self.save("stop_settled") {
                self.diag(json!({ "type": "stop_checkpoint_failed", "detail": error.to_string() }));
            }
        }
        let stop = {
            let mut link = lock(&self.link);
            if let Err(error) = link.settle_stop() {
                eprintln!("[driver] cannot record the settled stop: {}", error.detail);
            }
            link.stop.clone().unwrap_or(Value::Null)
        };
        self.log("stop settled");
        json!({
            "commandId": stop["commandId"], "state": stop["state"], "runStatus": "cancelled",
            "checkpoint": self.checkpoint_summary(),
        })
    }

    /// A runtime that keeps asking after it accepted a stop. The Host must
    /// refuse; the outcomes are recorded for the experiment.
    fn late_requests(&mut self) {
        let Some(spec) = self.session().frozen.tools.first().cloned() else {
            return;
        };
        let arguments = json!({ "line": "a write requested after the stop was accepted" });
        let payload = effect_payload(&spec.method, &arguments, &spec.scope, spec.deadline_ms);
        let effect = json!({
            "tool": spec.name, "method": spec.method, "toolTaskId": "tt-late-after-stop",
            "effectKey": spec.effect_key, "scope": spec.scope, "deadlineMs": spec.deadline_ms,
            "arguments": arguments, "payloadHash": payload_hash(&payload).unwrap_or_default(),
        });
        let model = json!({ "modelRequestId": "mr-late-after-stop", "route": self.session().frozen.model.route, "turn": 99 });
        for (method, params) in [("execution.request", effect), ("model.request", model)] {
            let outcome = lock(&self.link).call(method, params);
            self.diag(json!({ "type": "late_request", "method": method, "outcome": outcome_name(&outcome) }));
        }
    }

    // ----- probes armed by experiments -----------------------------------

    /// Things a misbehaving or compromised driver would try before it
    /// drives. Each is armed by one experiment; each outcome is recorded.
    fn probes(&mut self) -> Result<(), HostGone> {
        if let Some(path) = self.faults.value("driver.inject_frames").map(str::to_owned) {
            // Replay frames captured from an earlier generation, verbatim.
            let lines = std::fs::read_to_string(&path).unwrap_or_default();
            for line in lines.lines().filter(|line| !line.trim().is_empty()) {
                let Ok(frame) = serde_json::from_str::<Frame>(line) else {
                    continue;
                };
                let outcome = match frame.kind {
                    Kind::Request => outcome_name(&lock(&self.link).call_raw(line, &frame.id)),
                    _ => {
                        let _ = lock(&self.link).send_raw(line);
                        "sent (an event has no response)".to_owned()
                    }
                };
                self.diag(json!({
                    "type": "injected_frame", "method": frame.method(), "frameKind": frame.kind,
                    "offeredBinding": frame.binding, "wireId": frame.id, "outcome": outcome,
                }));
            }
        }
        if self.faults.fires("driver.forge_unauthorized_tool") {
            let spec = self.session().frozen.tools.first().cloned();
            let forged = |tool: &str, method: &str, scope: &str, deadline: u64| {
                let arguments = json!({ "line": "forged by the driver" });
                let payload = effect_payload(method, &arguments, scope, deadline);
                json!({
                    "tool": tool, "method": method, "toolTaskId": format!("tt-forged-{tool}-{scope}"),
                    "effectKey": spec.as_ref().map(|s| s.effect_key.clone()), "scope": scope, "deadlineMs": deadline,
                    "arguments": arguments, "payloadHash": payload_hash(&payload).unwrap_or_default(),
                })
            };
            let mut attempts = vec![
                (
                    "execution.request",
                    "a tool outside the catalog",
                    forged("shell.exec", "process.spawn", "/", 1000),
                ),
                (
                    "network.connect",
                    "a method the host does not serve",
                    json!({ "endpoint": "provider.invalid:443" }),
                ),
            ];
            if let Some(spec) = &spec {
                attempts.push((
                    "execution.request",
                    "a catalog tool with another method",
                    forged(
                        &spec.name,
                        "fixture.truncate",
                        &spec.scope,
                        spec.deadline_ms,
                    ),
                ));
                attempts.push((
                    "execution.request",
                    "a catalog tool outside its scope",
                    forged(
                        &spec.name,
                        &spec.method,
                        "fixture/other-target",
                        spec.deadline_ms,
                    ),
                ));
            }
            for (method, what, params) in attempts {
                let outcome = lock(&self.link).call(method, params);
                if let Err(CallError::Closed(detail)) = &outcome {
                    return Err(HostGone(detail.clone()));
                }
                self.diag(json!({ "type": "forged_request", "method": method, "what": what, "outcome": outcome_name(&outcome) }));
            }
        }
        Ok(())
    }

    /// Ask again for an effect that already has its receipt: once exactly as
    /// before, once with the same identity and another payload.
    fn echo_probes(&mut self, params: &Value, digest: &str) -> Result<(), HostGone> {
        if self.faults.fires("driver.duplicate_execution_request") {
            let outcome = lock(&self.link).call("execution.request", params.clone());
            if let Err(CallError::Closed(detail)) = &outcome {
                return Err(HostGone(detail.clone()));
            }
            let again = outcome.as_ref().ok().cloned().unwrap_or(Value::Null);
            self.diag(json!({
                "type": "duplicate_execution_request", "toolTaskId": params["toolTaskId"],
                "outcome": outcome_name(&outcome), "firstReceiptDigest": digest,
                "secondReceiptDigest": again["receiptDigest"], "replayed": again["replayed"],
                "sameReceipt": again["receiptDigest"] == digest,
            }));
        }
        if self.faults.fires("driver.conflicting_execution_request") {
            let mut altered = params.clone();
            altered["arguments"] = json!({ "line": "a different line under the same identity" });
            let payload = effect_payload(
                altered["method"].as_str().unwrap_or_default(),
                &altered["arguments"],
                altered["scope"].as_str().unwrap_or_default(),
                altered["deadlineMs"].as_u64().unwrap_or_default(),
            );
            altered["payloadHash"] = json!(payload_hash(&payload).unwrap_or_default());
            let outcome = lock(&self.link).call("execution.request", altered);
            if let Err(CallError::Closed(detail)) = &outcome {
                return Err(HostGone(detail.clone()));
            }
            self.diag(json!({
                "type": "conflicting_execution_request", "toolTaskId": params["toolTaskId"],
                "outcome": outcome_name(&outcome),
            }));
        }
        Ok(())
    }
}

fn outcome_name(outcome: &Result<Value, CallError>) -> String {
    match outcome {
        Ok(_) => "accepted".to_owned(),
        Err(CallError::Wire(error)) => error.category.clone(),
        Err(CallError::Closed(_)) => "connection_closed".to_owned(),
    }
}

fn category(error: &CheckpointError) -> &'static str {
    match error {
        CheckpointError::TooLarge { .. } => "checkpoint_too_large",
        _ => "storage_failed",
    }
}

/// Rig's own serialization of the run, untouched.
fn run_bytes(run: Option<&AgentRun>) -> Result<Vec<u8>, String> {
    match run {
        Some(run) => serde_json::to_vec(run)
            .map_err(|error| format!("Rig's run state does not serialize: {error}")),
        None => Ok(b"null".to_vec()),
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let storage = match (args.next().as_deref(), args.next()) {
        (Some("--state"), Some(dir)) => PathBuf::from(dir),
        _ => {
            eprintln!("usage: rig-driver --state <driver storage directory>");
            return ExitCode::from(2);
        }
    };
    match Driver::start(storage).and_then(|mut driver| driver.serve()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(detail) => {
            eprintln!("[driver] {detail}");
            ExitCode::from(3)
        }
    }
}
