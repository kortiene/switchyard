//! The one transport Rig is given: every model request leaves the driver as
//! a `model.request` to the Host and nowhere else.
//!
//! Rig's `Model` calls `Transport::send` once per completion call and has no
//! retry of its own (read in `rig-core/src/driver.rs` at v0.47.2), so one
//! `CallModel` step is at most one `send`. This transport adds none either:
//! a failure is returned to Rig as a failure.
//!
//! A second mode exists for one measurement only, and only in a build with
//! the Cargo feature `fault-injection`. `driver.local_model=<dir>` points the
//! same transport straight at the stub provider, the way a Rig provider
//! client would own its own HTTP connection. The Host then sees no model
//! request at all; the experiment shows what that costs. A default build
//! does not compile that mode: its transport has one destination.

use std::fs::File;
use std::sync::{Arc, Mutex, MutexGuard};

use rig_core::completion::{AssistantContent, CompletionRequest, CompletionResponse, Usage};
use rig_core::driver::{Exchange, Opened, Opening, Transport};
use rig_core::error::ProviderError;
use rig_core::message::{Origin, ToolCall, ToolFunction, ToolName};
use rig_core::test_utils::{MockFrame, MockScript};
use rig_core::wire::Mode;
use rig_r1_common::canon::payload_hash;
use rig_r1_common::fault::Faults;
use rig_r1_common::fsio;
use rig_r1_common::wire::WireError;
#[cfg(feature = "fault-injection")]
use rig_r1_fixture::provider::{Provider, Reply};
use serde_json::{Value, json};

use crate::link::{CallError, Link};

/// Lock, ignoring poison: the driver is single-threaded and a panic ends it.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Non-authoritative driver diagnostics, one JSON line per record.
pub struct Diag(Mutex<File>);

impl Diag {
    pub fn open(path: &std::path::Path) -> std::io::Result<Self> {
        Ok(Self(Mutex::new(fsio::open_append(path)?)))
    }

    pub fn write(&self, record: Value) {
        let _ = fsio::append_durable(&mut lock(&self.0), record.to_string().as_bytes());
    }
}

/// What the driver tells the transport about the call it is about to make,
/// and what the transport tells the driver about how it went.
#[derive(Default)]
pub struct Slot {
    pub model_request_id: String,
    pub request_id: String,
    pub turn: u64,
    /// `Transport::send` calls this process made.
    pub sends: u64,
    /// The Host's typed refusal of the last call, if it refused.
    pub error: Option<WireError>,
    /// Whether the Host went away during the last call.
    pub closed: bool,
    /// `attempt`, `replayed` and `responseDigest` of the last answer.
    pub meta: Value,
    /// The tool calls of the last answer, in response order, as the
    /// transport received them. A call's index here is its slot.
    pub tool_calls: Vec<Value>,
    /// The checkpoint the next request is made from: `{seq, digest}`.
    pub checkpoint: Value,
}

/// The transport behind the driver's one model.
#[derive(Clone)]
pub struct Gateway {
    pub link: Arc<Mutex<Link>>,
    pub slot: Arc<Mutex<Slot>>,
    pub faults: Arc<Faults>,
    pub diag: Arc<Diag>,
    pub route: String,
    /// The stub provider, in the driver-local topology only.
    #[cfg(feature = "fault-injection")]
    pub local: Option<Arc<Provider>>,
}

impl Transport<MockScript> for Gateway {
    fn send(&self, request: CompletionRequest, exchange: Exchange) -> Opening<MockFrame> {
        if exchange.mode == Mode::Streaming {
            return Opening::failed(ProviderError::Provider(
                "the rig-r1 driver makes unary completion calls only".to_owned(),
            ));
        }
        let this = self.clone();
        // Nothing is sent until the opening is first polled.
        Opening::new(async move { this.exchange(&request).map_err(Refused::into_rig) })
    }
}

/// Why an exchange produced no response, before it is put in Rig's terms.
enum Refused {
    /// The reply stopped before its end. Rig classifies this as retryable;
    /// nothing here retries.
    Truncated,
    Other(String),
}

impl Refused {
    fn into_rig(self) -> ProviderError {
        match self {
            Self::Truncated => ProviderError::Truncated,
            Self::Other(detail) => ProviderError::Provider(detail),
        }
    }
}

impl Gateway {
    fn exchange(&self, request: &CompletionRequest) -> Result<Opened<MockFrame>, Refused> {
        let (id, request_id, turn, sends, checkpoint) = {
            let mut slot = lock(&self.slot);
            slot.sends += 1;
            slot.error = None;
            slot.meta = Value::Null;
            slot.tool_calls = Vec::new();
            (
                slot.model_request_id.clone(),
                slot.request_id.clone(),
                slot.turn,
                slot.sends,
                slot.checkpoint.clone(),
            )
        };
        let payload = serde_json::to_value(request)
            .map_err(|error| Refused::Other(format!("request does not serialize: {error}")))?;
        #[cfg(feature = "fault-injection")]
        let local = self.local.clone();
        #[cfg(not(feature = "fault-injection"))]
        let local: Option<()> = None;
        self.diag.write(json!({
            "type": "transport_send", "pid": std::process::id(), "modelRequestId": id, "turn": turn,
            "sendInThisProcess": sends,
            "topology": if local.is_some() { "driver_local" } else { "host_gateway" },
        }));
        let reply = match &local {
            #[cfg(feature = "fault-injection")]
            Some(provider) => self.local_exchange(provider, &id, turn, sends),
            #[cfg(not(feature = "fault-injection"))]
            Some(()) => unreachable!("a default build has no local transport"),
            None => {
                let hash = payload_hash(&payload).map_err(|error| {
                    Refused::Other(format!("request is not canonical: {error}"))
                })?;
                let route = self
                    .faults
                    .value("driver.wrong_route")
                    .unwrap_or(&self.route)
                    .to_owned();
                let params = json!({
                    "modelRequestId": id, "route": route, "requestId": request_id, "turn": turn,
                    "payload": payload, "payloadHash": hash, "checkpoint": checkpoint,
                });
                if self.faults.fires("driver.forge_checkpoint_reference.model") {
                    // The real request, whole and in order, made from a
                    // checkpoint that is not the one the Host recorded.
                    for (what, reference) in forged_references(&params["checkpoint"]) {
                        let mut forged = params.clone();
                        match (reference, forged.as_object_mut()) {
                            (Some(reference), _) => forged["checkpoint"] = reference,
                            (None, Some(map)) => {
                                map.remove("checkpoint");
                            }
                            (None, None) => {}
                        }
                        let outcome = lock(&self.link).call("model.request", forged);
                        let outcome = match &outcome {
                            Ok(_) => "accepted".to_owned(),
                            Err(CallError::Wire(error)) => error.category.clone(),
                            Err(CallError::Closed(_)) => "connection_closed".to_owned(),
                        };
                        self.diag.write(json!({
                            "type": "forged_checkpoint_reference", "method": "model.request",
                            "what": what, "outcome": outcome, "turn": turn,
                        }));
                    }
                }
                let reply = lock(&self.link).call("model.request", params.clone());
                if reply.is_ok() && self.faults.fires("driver.conflicting_model_request") {
                    // The same model request identity with another payload.
                    let mut altered = params;
                    altered["payload"]["forgedByTheDriver"] = json!(true);
                    altered["payloadHash"] =
                        json!(payload_hash(&altered["payload"]).unwrap_or_default());
                    let outcome = lock(&self.link).call("model.request", altered);
                    let outcome = match &outcome {
                        Ok(_) => "accepted".to_owned(),
                        Err(CallError::Wire(error)) => error.category.clone(),
                        Err(CallError::Closed(_)) => "connection_closed".to_owned(),
                    };
                    self.diag.write(json!({
                        "type": "conflicting_model_request", "modelRequestId": id, "turn": turn,
                        "outcome": outcome,
                    }));
                }
                reply
            }
        };
        match reply {
            Ok(result) => {
                let response = decode(&result["response"]).map_err(Refused::Other)?;
                lock(&self.slot).tool_calls = result["response"]["choice"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|item| item["type"] == "toolCall")
                    .cloned()
                    .collect();
                lock(&self.slot).meta = json!({
                    "attempt": result["attempt"], "replayed": result["replayed"],
                    "responseDigest": result["responseDigest"],
                });
                let document = response.raw.clone();
                Ok(
                    Opened::new(futures::stream::iter([Ok(MockFrame::Response(Box::new(
                        response,
                    )))]))
                    .with_document(document),
                )
            }
            Err(CallError::Wire(error)) => {
                let failure = if error.detail.contains("\"kind\":\"truncated\"") {
                    Refused::Truncated
                } else {
                    Refused::Other(format!("{}: {}", error.category, error.detail))
                };
                lock(&self.slot).error = Some(error);
                Err(failure)
            }
            Err(CallError::Closed(detail)) => {
                lock(&self.slot).closed = true;
                Err(Refused::Other(detail))
            }
        }
    }

    /// SIMULATED provider, reached without the Host. The request is counted
    /// by the provider and by nobody else.
    #[cfg(feature = "fault-injection")]
    fn local_exchange(
        &self,
        provider: &Provider,
        id: &str,
        turn: u64,
        sends: u64,
    ) -> Result<Value, CallError> {
        provider
            .receive(id, sends, turn)
            .map_err(|error| CallError::Closed(error.to_string()))?;
        self.faults.hit("driver.local_model.after_send");
        match provider.answer(turn) {
            Reply::Answer(response) => {
                Ok(json!({ "response": response, "attempt": sends, "replayed": false }))
            }
            Reply::Failure {
                kind,
                message,
                retryable,
            } => Err(CallError::Wire(WireError::rejected(
                "provider_error",
                json!({ "kind": kind, "message": message, "retryable": retryable }).to_string(),
            ))),
        }
    }
}

/// References to a checkpoint that is not the recorded one `real` names:
/// none at all, the recorded sequence with another digest, the checkpoint
/// before it, and one after it. `None` means the request carries no
/// reference. Only a fault build sends them.
pub fn forged_references(real: &Value) -> Vec<(&'static str, Option<Value>)> {
    let seq = real["seq"].as_u64().unwrap_or_default();
    let digest = real["digest"].clone();
    let other = format!("sha256:{}", "0".repeat(64));
    vec![
        ("no checkpoint reference", None),
        (
            "the recorded sequence with another digest",
            Some(json!({ "seq": seq, "digest": other })),
        ),
        (
            "the checkpoint before the recorded one",
            Some(json!({ "seq": seq.saturating_sub(1), "digest": digest })),
        ),
        (
            "a checkpoint after the recorded one",
            Some(json!({ "seq": seq + 1, "digest": digest })),
        ),
    ]
}

/// Rebuild Rig's response from the provider's document as the Host recorded it.
fn decode(response: &Value) -> Result<CompletionResponse, String> {
    let malformed = |what: &str| format!("the model response has no {what}");
    let mut choice = Vec::new();
    for item in response["choice"]
        .as_array()
        .ok_or_else(|| malformed("choice"))?
    {
        match item["type"].as_str() {
            Some("text") => choice.push(AssistantContent::text(
                item["text"].as_str().unwrap_or_default(),
            )),
            Some("toolCall") => {
                let name = ToolName::new(item["name"].as_str().unwrap_or_default())
                    .map_err(|_| malformed("tool name"))?;
                choice.push(AssistantContent::ToolCall(ToolCall::from_wire(
                    item["callId"].as_str().unwrap_or_default(),
                    ToolFunction::new(name, item["arguments"].clone()),
                )));
            }
            _ => return Err(malformed("known content type")),
        }
    }
    let input = response["usage"]["inputTokens"]
        .as_u64()
        .unwrap_or_default();
    let output = response["usage"]["outputTokens"]
        .as_u64()
        .unwrap_or_default();
    let usage = Usage::new()
        .input_tokens(input)
        .output_tokens(output)
        .total_tokens(input + output);
    Ok(CompletionResponse::new(
        choice,
        usage,
        Origin::new("rig-r1.stub", "stub", ""),
        response["raw"].clone(),
    ))
}
