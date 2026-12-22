//! Redaction of stored evidence.
//!
//! The checkpoint and the ledger hold conversation content, tool arguments
//! and provider response bodies. Evidence that leaves the state directory is
//! redacted by default-deny: every string is replaced by its digest and
//! length unless its key is one of a short list of structural keys or its
//! value is an identifier this prototype derives. Keys, numbers, booleans
//! and structure are kept, so the redacted evidence still shows what
//! happened and can still be matched against the raw files by digest.

use std::path::Path;

use rig_r1_common::canon::bytes_hash;
use serde_json::{Map, Value, json};

/// Keys whose string values name a state, a kind or an identity and never
/// carry content.
const STRUCTURAL: &[&str] = &[
    "type",
    "kind",
    "method",
    "state",
    "status",
    "phase",
    "category",
    "schema",
    "step",
    "dir",
    "admission",
    "tool",
    "effectKey",
    "via",
    "by",
    "after",
    "driver",
    "build",
    "driverVersion",
    "rigAgent",
    "rigCore",
    "checkpointSchema",
    "commandId",
    "requestId",
    "missionId",
    "attemptId",
    "sessionId",
    "id",
    "prev",
    "runStatus",
    "topology",
    "probe",
    "driverState",
    "role",
];

/// Prefixes of identifiers and digests this prototype derives itself.
const DERIVED: &[&str] = &[
    "sha256:", "op-v1:", "tt-v1:", "mr-v1:", "host:", "driver:", "harness:",
];

/// The redacted form of one JSON value.
pub fn redact(value: &Value) -> Value {
    walk(value, false)
}

fn walk(value: &Value, structural: bool) -> Value {
    match value {
        Value::String(text) => {
            if structural || DERIVED.iter().any(|prefix| text.starts_with(prefix)) {
                value.clone()
            } else {
                json!({ "redacted": bytes_hash(text.as_bytes()), "bytes": text.len() })
            }
        }
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| walk(item, structural)).collect())
        }
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, item) in map {
                // A frame trace stores each frame as a JSON string: open it
                // so the frame is redacted, not hidden.
                let opened = match (key.as_str(), item) {
                    ("line", Value::String(text)) => serde_json::from_str::<Value>(text)
                        .ok()
                        .filter(Value::is_object),
                    _ => None,
                };
                let item = match &opened {
                    Some(frame) => walk(frame, false),
                    None => walk(item, STRUCTURAL.contains(&key.as_str())),
                };
                out.insert(key.clone(), item);
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Write the redacted form of a JSON Lines file. A line that is not JSON is
/// replaced by its digest. Returns the digest of the raw file, so the export
/// names exactly what it was made from.
pub fn export(from: &Path, to: &Path) -> std::io::Result<String> {
    let raw = std::fs::read(from)?;
    let mut out = String::new();
    for line in String::from_utf8_lossy(&raw).lines() {
        let redacted = match serde_json::from_str::<Value>(line) {
            Ok(value) => redact(&value),
            Err(_) => json!({ "redacted": bytes_hash(line.as_bytes()), "bytes": line.len() }),
        };
        out.push_str(&redacted.to_string());
        out.push('\n');
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(to, out)?;
    Ok(bytes_hash(&raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_is_replaced_and_structure_is_kept() {
        let value = json!({
            "type": "model_answered",
            "modelRequestId": "mr-v1:abc",
            "response": { "choice": [{ "type": "text", "text": "a private answer" }], "usage": { "inputTokens": 3 } },
        });
        let text = redact(&value).to_string();
        assert!(!text.contains("a private answer"));
        assert!(text.contains("model_answered"));
        assert!(text.contains("mr-v1:abc"));
        assert!(text.contains("\"inputTokens\":3"));
        assert!(text.contains("\"bytes\":16"));
    }

    #[test]
    fn a_frame_stored_as_a_string_is_opened_and_redacted() {
        let frame = json!({ "kind": "request", "method": "runtime.submit", "params": { "content": "a private prompt" } });
        let record = json!({ "dir": "out", "line": frame.to_string() });
        let text = redact(&record).to_string();
        assert!(!text.contains("a private prompt"));
        assert!(text.contains("runtime.submit"));
    }
}
