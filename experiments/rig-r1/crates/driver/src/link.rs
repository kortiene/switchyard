//! The driver's end of the wire, and the stop the Host may deliver on it at
//! any time.
//!
//! The driver is single-threaded and synchronous. While it waits for the
//! reply to a request of its own (a model request, an effect request) it
//! still reads every frame: a `runtime.abort` or `runtime.inspect` that
//! arrives in the meantime is answered at once, before the awaited reply.
//! A stop is never stuck behind a tool call.

use std::io::{BufReader, Stdin, Stdout};
use std::path::PathBuf;
use std::sync::Arc;

use rig_r1_common::fault::Faults;
use rig_r1_common::fsio;
use rig_r1_common::wire::{Binding, Frame, Kind, WireError, read_frame, write_frame, write_line};
use serde_json::{Value, json};

/// Why a call to the Host produced no result.
#[derive(Debug)]
pub enum CallError {
    /// The Host answered with a typed error.
    Wire(WireError),
    /// The connection ended: the Host is gone.
    Closed(String),
}

/// The driver's connection to the Host.
pub struct Link {
    reader: BufReader<Stdin>,
    writer: Stdout,
    next: u64,
    storage: PathBuf,
    faults: Arc<Faults>,
    /// Set by `runtime.open`. Every later frame must carry exactly this.
    pub binding: Option<Binding>,
    /// The stop the Host delivered, as persisted in `stop.json`.
    pub stop: Option<Value>,
    /// What `runtime.inspect` answers while the driver is busy.
    pub snapshot: Value,
    /// Host frames that arrived mid-call and are for the idle loop.
    pub deferred: Vec<Frame>,
}

impl Link {
    pub fn new(storage: PathBuf, faults: Arc<Faults>) -> Self {
        Self {
            reader: BufReader::new(std::io::stdin()),
            writer: std::io::stdout(),
            next: 0,
            storage,
            faults,
            binding: None,
            stop: None,
            snapshot: Value::Null,
            deferred: Vec::new(),
        }
    }

    /// The next frame from the Host, or `None` when it closed the stream.
    pub fn read(&mut self) -> Result<Option<Frame>, String> {
        match read_frame(&mut self.reader) {
            Ok(Some((frame, _))) => Ok(Some(frame)),
            Ok(None) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn send(&mut self, frame: &Frame) -> Result<(), String> {
        write_frame(&mut self.writer, frame)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    pub fn reply(&mut self, to: &Frame, outcome: Result<Value, WireError>) {
        // Before the session is bound the answer echoes the binding it was
        // asked under, so the Host can tell whose answer it is.
        let binding = self.binding.clone().or_else(|| to.binding.clone());
        let frame = Frame::response(to, binding, outcome);
        let _ = self.send(&frame);
    }

    fn id(&mut self) -> String {
        self.next += 1;
        format!("driver:{}", self.next)
    }

    /// Report an observation. The Host decides what, if anything, it means.
    pub fn event(&mut self, method: &str, params: Value) {
        let frame = Frame::event(self.id(), method, self.binding.clone(), params);
        let _ = self.send(&frame);
    }

    /// Why `frame` is not for this session, if it is not: a superseded
    /// generation first, then any other difference in the binding. Checked
    /// before the frame is read any further.
    pub fn check_binding(&self, frame: &Frame) -> Result<(), WireError> {
        let Some(ours) = &self.binding else {
            return Err(WireError::rejected(
                "handshake_required",
                "no session is open",
            ));
        };
        match &frame.binding {
            None => Err(WireError::rejected(
                "binding_mismatch",
                "the frame carries no binding",
            )),
            Some(theirs) if theirs.generation != ours.generation => Err(WireError::rejected(
                "stale_generation",
                format!(
                    "frame is for generation {}, the session is generation {}",
                    theirs.generation, ours.generation
                ),
            )),
            Some(theirs) if theirs != ours => Err(WireError::rejected(
                "binding_mismatch",
                "the frame names another mission, attempt or session",
            )),
            Some(_) => Ok(()),
        }
    }

    fn stop_path(&self) -> PathBuf {
        self.storage.join("stop.json")
    }

    /// Load a stop an earlier process accepted.
    pub fn load_stop(&mut self) {
        self.stop = std::fs::read(self.stop_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    }

    /// Whether a stop is accepted and the run must not go on.
    pub fn stop_requested(&self) -> bool {
        self.stop.is_some()
    }

    /// Record a stop durably, then answer. `Accepted` means the request is
    /// durably delivered; it is not settlement.
    pub fn accept_stop(&mut self, params: &Value) -> Result<Value, WireError> {
        let command_id = params["commandId"].as_str().unwrap_or_default();
        let payload_hash = params["payloadHash"].as_str().unwrap_or_default();
        if let Some(stop) = &self.stop {
            if stop["commandId"] != command_id {
                return Err(WireError::rejected(
                    "stopping",
                    "another stop is already recorded",
                ));
            }
            if stop["payloadHash"] != payload_hash {
                return Err(WireError::rejected(
                    "command_conflict",
                    "this stop command is bound to a different payload",
                ));
            }
            return Ok(stop.clone());
        }
        let stop =
            json!({ "commandId": command_id, "payloadHash": payload_hash, "state": "accepted" });
        self.write_stop(&stop)?;
        Ok(stop)
    }

    fn write_stop(&mut self, stop: &Value) -> Result<(), WireError> {
        fsio::write_atomic(&self.stop_path(), stop.to_string().as_bytes())
            .map_err(|error| WireError::uncertain("storage_failed", error.to_string()))?;
        self.stop = Some(stop.clone());
        Ok(())
    }

    /// Mark the accepted stop settled, durably.
    pub fn settle_stop(&mut self) -> Result<(), WireError> {
        let Some(mut stop) = self.stop.clone() else {
            return Ok(());
        };
        stop["state"] = json!("settled");
        self.write_stop(&stop)
    }

    /// Answer a Host request that arrived while the driver is in a call.
    fn serve_inline(&mut self, frame: Frame) {
        if let Err(error) = self.check_binding(&frame) {
            self.reply(&frame, Err(error));
            return;
        }
        match frame.method() {
            "runtime.abort" => {
                if self.faults.is_set("driver.ignore_abort") {
                    // An uncooperative runtime: the stop is neither recorded
                    // nor answered.
                    return;
                }
                let outcome = self.accept_stop(frame.params.as_ref().unwrap_or(&Value::Null));
                let accepted = outcome.as_ref().ok().cloned();
                self.reply(&frame, outcome);
                if let Some(stop) =
                    accepted.filter(|_| self.faults.is_set("driver.claim_settled_early"))
                {
                    // A runtime that says it has settled while a tool call
                    // of its own is still open at the Host.
                    self.event(
                        "abort.settled",
                        json!({ "commandId": stop["commandId"], "runStatus": "cancelled", "claimedEarly": true }),
                    );
                }
            }
            "runtime.inspect" => {
                let snapshot = self.snapshot.clone();
                self.reply(&frame, Ok(snapshot));
            }
            // Everything else waits for the idle loop.
            _ => self.deferred.push(frame),
        }
    }

    /// Ask the Host and wait for its answer, serving what the Host asks in
    /// the meantime.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, CallError> {
        let frame = Frame::request(self.id(), method, self.binding.clone(), params);
        self.send(&frame).map_err(CallError::Closed)?;
        self.await_response(&frame.id)
    }

    /// Send a request without waiting for its answer. The caller waits with
    /// [`Link::await_response`].
    pub fn start(&mut self, method: &str, params: Value) -> Result<String, CallError> {
        let frame = Frame::request(self.id(), method, self.binding.clone(), params);
        self.send(&frame).map_err(CallError::Closed)?;
        Ok(frame.id)
    }

    /// Write an already encoded line verbatim.
    pub fn send_raw(&mut self, line: &str) -> Result<(), String> {
        write_line(&mut self.writer, line).map_err(|error| error.to_string())
    }

    /// Send an already encoded request line verbatim and wait for the
    /// response to the wire id it carries.
    pub fn call_raw(&mut self, line: &str, id: &str) -> Result<Value, CallError> {
        write_line(&mut self.writer, line).map_err(|error| CallError::Closed(error.to_string()))?;
        self.await_response(id)
    }

    pub fn await_response(&mut self, id: &str) -> Result<Value, CallError> {
        loop {
            let frame = match self.read() {
                Ok(Some(frame)) => frame,
                Ok(None) => return Err(CallError::Closed("the host closed the stream".to_owned())),
                Err(error) => return Err(CallError::Closed(error)),
            };
            match frame.kind {
                // A result is fenced like a request: only this session's.
                Kind::Response if frame.id == id && frame.binding == self.binding => {
                    return match frame.error {
                        Some(error) => Err(CallError::Wire(error)),
                        None => Ok(frame.result.unwrap_or(Value::Null)),
                    };
                }
                Kind::Request => self.serve_inline(frame),
                // A response to nothing this call sent, or a stray event.
                _ => {}
            }
        }
    }
}
