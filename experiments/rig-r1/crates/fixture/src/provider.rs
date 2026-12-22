//! The deterministic stub model. SIMULATED: there is no provider, no
//! endpoint, no key and no socket anywhere in this prototype.
//!
//! The stub stands where a provider's HTTP endpoint would stand: behind the
//! Host's model gateway (or, in the driver-local topology one experiment
//! measures, behind the driver's own transport). Every request that
//! physically reaches it appends one
//! line to its own request log before it answers. That log is the provider
//! side's independent count of requests received, in the same sense as the
//! fixture's write count: it is written by this module alone, never consults
//! the ledger, and is counted by `fixture-verify`.
//!
//! The answer is a pure function of the script and the turn, so the same
//! request always gets the same reply.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The scripted provider and its request log.
pub struct Provider {
    script: Value,
    log: PathBuf,
}

/// What the provider did with one physical request.
pub enum Reply {
    /// A whole response: `choice`, `usage`, `raw`.
    Answer(Value),
    /// The provider or its transport failed. `retryable` is what a real
    /// transport would report; nothing here acts on it.
    Failure {
        kind: String,
        message: String,
        retryable: bool,
    },
}

impl Provider {
    /// The provider of the state directory `dir`.
    pub fn open(dir: &Path) -> std::io::Result<Self> {
        let script = std::fs::read(dir.join("provider").join("script.json"))?;
        let script = serde_json::from_slice(&script)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        Ok(Self {
            script,
            log: Self::log_path(dir),
        })
    }

    /// Where the provider counts the requests it received.
    pub fn log_path(dir: &Path) -> PathBuf {
        dir.join("provider").join("requests.log")
    }

    /// Count the request as received. This is the physical send: it happens
    /// before any answer exists, as a real request leaves before its reply.
    pub fn receive(&self, model_request_id: &str, attempt: u64, turn: u64) -> std::io::Result<()> {
        let line = json!({
            "modelRequestId": model_request_id,
            "physicalAttempt": attempt,
            "turn": turn,
        });
        crate::append(&self.log, &line.to_string())?;
        Ok(())
    }

    /// The scripted reply for `turn` (one-based).
    pub fn answer(&self, turn: u64) -> Reply {
        let index = turn.saturating_sub(1) as usize;
        let Some(step) = self.script["turns"].get(index) else {
            return Reply::Failure {
                kind: "provider".to_owned(),
                message: format!("the script has no turn {turn}"),
                retryable: false,
            };
        };
        if let Some(error) = step.get("error") {
            return Reply::Failure {
                kind: error["kind"].as_str().unwrap_or("provider").to_owned(),
                message: error["message"]
                    .as_str()
                    .unwrap_or("scripted failure")
                    .to_owned(),
                retryable: error["retryable"].as_bool().unwrap_or(false),
            };
        }
        let mut choice = Vec::new();
        if let Some(text) = step["text"].as_str() {
            choice.push(json!({ "type": "text", "text": text }));
        }
        for call in step["toolCalls"].as_array().into_iter().flatten() {
            choice.push(json!({
                "type": "toolCall",
                "callId": call["callId"],
                "name": call["name"],
                "arguments": call["arguments"],
            }));
        }
        let mut raw = json!({ "provider": "stub", "responseId": format!("resp-turn-{turn}") });
        if let Some(extra) = step.get("raw").and_then(Value::as_object) {
            for (key, value) in extra {
                raw[key] = value.clone();
            }
        }
        Reply::Answer(json!({
            "choice": choice,
            "usage": {
                "inputTokens": step["usage"]["inputTokens"].as_u64().unwrap_or(10),
                "outputTokens": step["usage"]["outputTokens"].as_u64().unwrap_or(5),
            },
            "raw": raw,
        }))
    }
}
