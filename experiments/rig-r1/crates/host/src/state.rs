//! The Host's state, folded from the ledger. The same fold runs when a record
//! is appended and when the log is replayed after a restart, so the state
//! after recovery is by construction the state the records describe.

use serde::Serialize;
use serde_json::{Value, json};

/// One operator or mission command in the outbox.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Command {
    pub command_id: String,
    pub kind: String,
    pub request_id: String,
    pub payload: Value,
    pub payload_hash: String,
    /// `pending`, `acked` or `rejected`.
    pub state: String,
    pub receipt: Value,
    pub recorded_seq: u64,
}

/// One physical attempt of a model request.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelAttempt {
    pub attempt: u64,
    /// `intent` (sent or about to be, outcome not recorded), `answered`,
    /// `failed` or `uncertain`.
    pub state: String,
    pub generation: u64,
    pub usage: Value,
    pub response: Value,
    pub response_digest: String,
    pub error: Value,
}

/// One logical model request: one `CallModel` step of the run.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRequest {
    pub model_request_id: String,
    /// The submission the run was started for.
    pub request_id: String,
    pub turn: u64,
    pub route: String,
    pub payload_hash: String,
    pub attempts: Vec<ModelAttempt>,
    pub replays: u64,
}

/// One effect, keyed by its stable operation id.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Effect {
    pub operation_id: String,
    pub tool_task_id: String,
    /// The position the Host verified against its recorded model response.
    pub turn: u64,
    pub slot: u64,
    pub effect_key: String,
    pub method: String,
    pub payload_hash: String,
    pub payload: Value,
    /// The one line this effect appends.
    pub line: String,
    /// `mapped` (identity and payload durable, provably not started),
    /// `applying` (the executor was told to start; outcome not recorded),
    /// `completed`, `not_applied` or `uncertain`.
    pub state: String,
    pub receipt: Value,
    pub receipt_digest: String,
    pub reason: String,
    pub mapped_generation: u64,
    pub replays: u64,
}

/// The stop the operator asked for.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Abort {
    pub command_id: String,
    /// `sent`, `accepted`, `settled` or `timed_out`.
    pub state: String,
    pub detail: Value,
}

/// The driver checkpoint the Host last recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Anchor {
    pub seq: u64,
    /// `sha256:<hex>` of the whole checkpoint file.
    pub digest: String,
    pub generation: u64,
}

/// Everything the Host knows, derived from the ledger alone.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub frozen: Value,
    pub frozen_digest: String,
    /// A random value made at `init`. A checkpoint that carries another one
    /// belongs to another state directory.
    pub state_id: String,
    /// The newest checkpoint the Host recorded, if any.
    pub anchor: Option<Anchor>,
    pub checkpoint_refusals: Vec<Value>,
    pub completion_refusals: Vec<Value>,
    /// Repairs of the ledger's own tail (`ledger_torn_tail`).
    pub ledger_events: Vec<Value>,
    /// The newest `ledger_tail_lost` record, or null. Never cleared: once
    /// records the Host acted on are gone, the ledger cannot vouch for what
    /// happened.
    pub ledger_in_doubt: Value,
    pub phase: String,
    pub phase_reason: String,
    pub generation: u64,
    pub runtime_fingerprint: Value,
    pub session_initialized: bool,
    pub commands: Vec<Command>,
    pub model: Vec<ModelRequest>,
    pub model_denials: Vec<Value>,
    pub effects: Vec<Effect>,
    pub effect_denials: Vec<Value>,
    pub effect_conflicts: u64,
    pub observations: Vec<Value>,
    pub abort: Option<Abort>,
    pub quiescence: Value,
    pub open_blocks: Vec<Value>,
    /// Operator cancels the Host found and did not record as a command,
    /// each with the phase that made it refuse.
    pub cancel_refusals: Vec<Value>,
    /// Which build served each generation: `{generation, hostFaultBuild,
    /// driverFaultBuild}`. The Host's flag is its own; the driver's is what
    /// the driver said in its hello.
    pub builds: Vec<Value>,
}

fn text(body: &Value, key: &str) -> String {
    body[key].as_str().unwrap_or_default().to_owned()
}

impl State {
    /// Fold one record. A record type this Host does not know is an error:
    /// a ledger that holds one was written by something else, or damaged,
    /// and is not acted on.
    pub fn apply(&mut self, seq: u64, kind: &str, body: &Value) -> Result<(), String> {
        match kind {
            "ledger_created" => {}
            "ledger_torn_tail" => self.ledger_events.push(body.clone()),
            "ledger_tail_lost" => self.ledger_in_doubt = body.clone(),
            "mission_created" => {
                self.frozen = body["frozen"].clone();
                self.frozen_digest = text(body, "frozenDigest");
                self.state_id = text(body, "stateId");
                self.phase = "created".to_owned();
            }
            "checkpoint_anchor" => {
                self.anchor = Some(Anchor {
                    seq: body["seq"].as_u64().unwrap_or_default(),
                    digest: text(body, "digest"),
                    generation: self.generation,
                });
            }
            "checkpoint_refused" => self.checkpoint_refusals.push(body.clone()),
            "completion_refused" => self.completion_refusals.push(body.clone()),
            "generation_started" => {
                self.generation = body["generation"].as_u64().unwrap_or_default();
                self.builds.push(json!({
                    "generation": self.generation,
                    "hostFaultBuild": body["faultBuild"],
                    "driverFaultBuild": Value::Null,
                }));
            }
            "runtime_frozen" => self.runtime_fingerprint = body["fingerprint"].clone(),
            "open_blocked" => self.open_blocks.push(body.clone()),
            "cancel_refused" => self.cancel_refusals.push(body.clone()),
            "session_opened" => {
                self.session_initialized = true;
                if let Some(build) = self.builds.last_mut() {
                    build["driverFaultBuild"] = body["driverFaultBuild"].clone();
                }
            }
            "phase" => {
                self.phase = text(body, "phase");
                self.phase_reason = text(body, "reason");
            }
            "command_recorded" => self.commands.push(Command {
                command_id: text(body, "commandId"),
                kind: text(body, "kind"),
                request_id: text(body, "requestId"),
                payload: body["payload"].clone(),
                payload_hash: text(body, "payloadHash"),
                state: "pending".to_owned(),
                receipt: Value::Null,
                recorded_seq: seq,
            }),
            "command_acked" | "command_rejected" => {
                let id = text(body, "commandId");
                if let Some(command) = self.commands.iter_mut().find(|c| c.command_id == id) {
                    command.state = if kind == "command_acked" {
                        "acked".to_owned()
                    } else {
                        "rejected".to_owned()
                    };
                    command.receipt = body.clone();
                }
            }
            "model_intent" => {
                let id = text(body, "modelRequestId");
                let attempt = ModelAttempt {
                    attempt: body["attempt"].as_u64().unwrap_or_default(),
                    state: "intent".to_owned(),
                    generation: self.generation,
                    usage: Value::Null,
                    response: Value::Null,
                    response_digest: String::new(),
                    error: Value::Null,
                };
                match self.model.iter_mut().find(|r| r.model_request_id == id) {
                    Some(request) => request.attempts.push(attempt),
                    None => self.model.push(ModelRequest {
                        model_request_id: id,
                        request_id: text(body, "requestId"),
                        turn: body["turn"].as_u64().unwrap_or_default(),
                        route: text(body, "route"),
                        payload_hash: text(body, "payloadHash"),
                        attempts: vec![attempt],
                        replays: 0,
                    }),
                }
            }
            "model_answered" | "model_failed" | "model_uncertain" => {
                let id = text(body, "modelRequestId");
                let number = body["attempt"].as_u64().unwrap_or_default();
                let attempt = self
                    .model
                    .iter_mut()
                    .find(|r| r.model_request_id == id)
                    .and_then(|r| r.attempts.iter_mut().find(|a| a.attempt == number));
                if let Some(attempt) = attempt {
                    match kind {
                        "model_answered" => {
                            attempt.state = "answered".to_owned();
                            attempt.usage = body["usage"].clone();
                            attempt.response = body["response"].clone();
                            attempt.response_digest = text(body, "responseDigest");
                        }
                        "model_failed" => {
                            attempt.state = "failed".to_owned();
                            attempt.error = body["error"].clone();
                        }
                        _ => attempt.state = "uncertain".to_owned(),
                    }
                }
            }
            "model_replayed" => {
                let id = text(body, "modelRequestId");
                if let Some(request) = self.model.iter_mut().find(|r| r.model_request_id == id) {
                    request.replays += 1;
                }
            }
            "model_denied" => self.model_denials.push(body.clone()),
            "effect_mapped" => self.effects.push(Effect {
                operation_id: text(body, "operationId"),
                tool_task_id: text(body, "toolTaskId"),
                turn: body["turn"].as_u64().unwrap_or_default(),
                slot: body["slot"].as_u64().unwrap_or_default(),
                effect_key: text(body, "effectKey"),
                method: text(body, "method"),
                payload_hash: text(body, "payloadHash"),
                payload: body["payload"].clone(),
                line: text(body, "line"),
                state: "mapped".to_owned(),
                receipt: Value::Null,
                receipt_digest: String::new(),
                reason: String::new(),
                mapped_generation: self.generation,
                replays: 0,
            }),
            "effect_applying" | "effect_completed" | "effect_not_applied" | "effect_uncertain"
            | "effect_replayed" => {
                let id = text(body, "operationId");
                if let Some(effect) = self.effects.iter_mut().find(|e| e.operation_id == id) {
                    match kind {
                        "effect_applying" => effect.state = "applying".to_owned(),
                        "effect_completed" => {
                            effect.state = "completed".to_owned();
                            effect.receipt = body["receipt"].clone();
                            effect.receipt_digest = text(body, "receiptDigest");
                        }
                        "effect_not_applied" => {
                            effect.state = "not_applied".to_owned();
                            effect.reason = text(body, "reason");
                        }
                        "effect_uncertain" => {
                            effect.state = "uncertain".to_owned();
                            effect.reason = text(body, "reason");
                        }
                        _ => effect.replays += 1,
                    }
                }
            }
            "effect_conflict" => self.effect_conflicts += 1,
            "effect_denied" => self.effect_denials.push(body.clone()),
            "observation" => self.observations.push(body.clone()),
            "abort_sent" | "abort_accepted" | "abort_settled" | "abort_timeout" => {
                let state = match kind {
                    "abort_sent" => "sent",
                    "abort_accepted" => "accepted",
                    "abort_settled" => "settled",
                    _ => "timed_out",
                };
                // A stop that settled stays settled if a late acceptance of
                // the same command is recorded after it.
                let settled = self.abort.as_ref().is_some_and(|a| a.state == "settled");
                if !(settled && kind == "abort_accepted") {
                    self.abort = Some(Abort {
                        command_id: text(body, "commandId"),
                        state: state.to_owned(),
                        detail: body.clone(),
                    });
                }
            }
            "quiescence_proven" => self.quiescence = body.clone(),
            other => return Err(format!("unknown record type `{other}`")),
        }
        Ok(())
    }

    /// The newest `ledger_tail_lost` record, or null.
    pub fn last_tail_loss(&self) -> &Value {
        &self.ledger_in_doubt
    }

    /// Whether records the Host acted on were lost from the ledger.
    pub fn in_doubt(&self) -> bool {
        !self.ledger_in_doubt.is_null()
    }

    pub fn effect(&self, operation_id: &str) -> Option<&Effect> {
        self.effects.iter().find(|e| e.operation_id == operation_id)
    }

    pub fn model_request(&self, id: &str) -> Option<&ModelRequest> {
        self.model.iter().find(|r| r.model_request_id == id)
    }

    pub fn command(&self, id: &str) -> Option<&Command> {
        self.commands.iter().find(|c| c.command_id == id)
    }

    /// Physical model requests so far: every attempt whose intent is
    /// durable, whatever became of it. This is what the budget counts.
    pub fn physical_model_attempts(&self) -> u64 {
        self.model.iter().map(|r| r.attempts.len() as u64).sum()
    }

    /// Effects whose outcome is not settled.
    pub fn open_effects(&self) -> Vec<&Effect> {
        self.effects
            .iter()
            .filter(|e| e.state == "mapped" || e.state == "applying")
            .collect()
    }

    /// Whether an effect with an unknown outcome blocks the mission.
    pub fn has_uncertain_effect(&self) -> bool {
        self.effects.iter().any(|e| e.state == "uncertain")
    }

    /// Whether the operator's stop is recorded and not yet finished.
    pub fn stopping(&self) -> bool {
        self.phase == "cancelling" || self.phase == "cancelled"
    }

    pub fn terminal(&self) -> bool {
        self.phase == "completed" || self.phase == "cancelled"
    }

    /// The summary `rig-host status` prints and the harness asserts on.
    pub fn summary(&self) -> Value {
        let attempts = |state: &str| -> u64 {
            self.model
                .iter()
                .flat_map(|r| r.attempts.iter())
                .filter(|a| a.state == state)
                .count() as u64
        };
        let effects = |state: &str| -> u64 {
            self.effects.iter().filter(|e| e.state == state).count() as u64
        };
        let mut summary = json!({
            "phase": self.phase,
            "phaseReason": self.phase_reason,
            "generation": self.generation,
            "sessionInitialized": self.session_initialized,
            "frozenDigest": self.frozen_digest,
            "stateId": self.state_id,
            "checkpoint": {
                "anchor": self.anchor,
                "refused": self.checkpoint_refusals.len(),
                "refusals": self.checkpoint_refusals,
            },
            "completionRefusals": self.completion_refusals,
            "ledgerInDoubt": self.ledger_in_doubt,
            "ledgerEvents": self.ledger_events,
            "runtimeFingerprint": self.runtime_fingerprint,
            "openBlocks": self.open_blocks,
            "commands": self.commands.iter().map(|c| json!({
                "commandId": c.command_id, "kind": c.kind, "requestId": c.request_id,
                "payloadHash": c.payload_hash, "state": c.state,
            })).collect::<Vec<_>>(),
            "model": {
                "logicalRequests": self.model.len(),
                "physicalAttempts": self.physical_model_attempts(),
                "answered": attempts("answered"),
                "failed": attempts("failed"),
                "uncertain": attempts("uncertain"),
                "intentOnly": attempts("intent"),
                "replays": self.model.iter().map(|r| r.replays).sum::<u64>(),
                "denied": self.model_denials.len(),
                "denials": self.model_denials,
                "requests": self.model.iter().map(|r| json!({
                    "modelRequestId": r.model_request_id, "requestId": r.request_id,
                    "turn": r.turn, "route": r.route,
                    "payloadHash": r.payload_hash, "replays": r.replays,
                    "attempts": r.attempts.iter().map(|a| json!({
                        "attempt": a.attempt, "state": a.state, "generation": a.generation,
                        "usage": a.usage, "responseDigest": a.response_digest, "error": a.error,
                    })).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            },
            "effects": {
                "total": self.effects.len(),
                "mapped": effects("mapped"),
                "applying": effects("applying"),
                "completed": effects("completed"),
                "notApplied": effects("not_applied"),
                "uncertain": effects("uncertain"),
                "replays": self.effects.iter().map(|e| e.replays).sum::<u64>(),
                "conflictsRejected": self.effect_conflicts,
                "denied": self.effect_denials.len(),
                "denials": self.effect_denials,
                "list": self.effects.iter().map(|e| json!({
                    "operationId": e.operation_id, "toolTaskId": e.tool_task_id,
                    "turn": e.turn, "slot": e.slot,
                    "effectKey": e.effect_key, "method": e.method,
                    "payloadHash": e.payload_hash, "state": e.state, "reason": e.reason,
                    "receiptDigest": e.receipt_digest, "receipt": e.receipt,
                    "mappedGeneration": e.mapped_generation, "replays": e.replays,
                })).collect::<Vec<_>>(),
            },
            "observations": self.observations,
            "abort": self.abort,
            "quiescence": self.quiescence,
        });
        // Set outside the literal above, which is as deep as `json!` goes
        // without a raised recursion limit.
        summary["cancelRefusals"] = json!(self.cancel_refusals);
        summary["builds"] = json!(self.builds);
        summary
    }
}
