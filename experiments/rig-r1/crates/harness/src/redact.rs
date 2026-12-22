//! Redaction of stored evidence.
//!
//! The checkpoint and the ledger hold conversation content, tool arguments
//! and provider response bodies. Evidence that leaves the state directory is
//! redacted by default-deny: every string is replaced by its digest and
//! length unless it is, as a whole, an identifier this prototype derives, or
//! it stands under one of a short list of structural keys and is itself
//! shaped like an identifier. Keys, numbers, booleans and structure are
//! kept, so the redacted evidence still shows what happened and can still be
//! matched against the raw files by digest.
//!
//! A key name or a prefix alone keeps nothing: a sentence under `type`, or a
//! string that merely starts with `sha256:`, is redacted like any other.

use std::path::Path;

use rig_r1_common::canon::bytes_hash;
use serde_json::{Map, Value, json};

/// Keys whose string values name a state, a kind or an identity. A value
/// under one of them is kept only if it is shaped like an identifier.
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
    "at",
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
    "stateId",
    "runStatus",
    "topology",
    "probe",
    "driverState",
    "role",
];

/// Whether `text` is shaped like an identifier: at most 96 characters, each
/// an ASCII letter, a digit or one of `_ . : -`. No space, no slash, no
/// quote: prose and paths are not identifiers.
fn identifier(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 96
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b':' | b'-'))
}

/// Whether `text` is, as a whole, an identifier or digest this prototype
/// derives: a prefix followed by exactly the form that prefix has.
fn derived(text: &str) -> bool {
    let hex = |rest: &str| {
        rest.len() == 64
            && rest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    };
    let counter = |rest: &str| {
        !rest.is_empty() && rest.len() <= 12 && rest.bytes().all(|b| b.is_ascii_digit())
    };
    for prefix in ["sha256:", "op-v1:", "tt-v2:", "mr-v1:"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            return hex(rest);
        }
    }
    for prefix in ["host:", "driver:", "harness:"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            return counter(rest);
        }
    }
    false
}

/// The redacted form of one JSON value.
pub fn redact(value: &Value) -> Value {
    walk(value, false)
}

fn walk(value: &Value, structural: bool) -> Value {
    match value {
        Value::String(text) => {
            if derived(text) || (structural && identifier(text)) {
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
            "modelRequestId": format!("mr-v1:{}", "ab".repeat(32)),
            "response": { "choice": [{ "type": "text", "text": "a private answer" }], "usage": { "inputTokens": 3 } },
        });
        let text = redact(&value).to_string();
        assert!(!text.contains("a private answer"));
        assert!(text.contains("model_answered"));
        assert!(text.contains(&format!("mr-v1:{}", "ab".repeat(32))));
        assert!(text.contains("\"inputTokens\":3"));
        assert!(text.contains("\"bytes\":16"));
    }

    #[test]
    fn a_key_name_or_a_prefix_alone_keeps_nothing() {
        let value = json!({
            "type": "a private sentence under a structural key",
            "role": "path/like/content",
            "tool": "fixture_append",
            "id": "an id that is not a wire id",
            "wire": "host:42",
            "notAnId": "host:rm -rf /",
            "digest": format!("sha256:{}", "0f".repeat(32)),
            "notADigest": "sha256:a private string behind a digest prefix",
            "identity": format!("tt-v2:{}", "c0".repeat(32)),
            "oldIdentity": "tt-v1:anything",
        });
        let text = redact(&value).to_string();
        for private in [
            "private",
            "path/like/content",
            "not a wire id",
            "rm -rf",
            "tt-v1:anything",
        ] {
            assert!(!text.contains(private), "{private} survived in {text}");
        }
        for kept in ["fixture_append", "\"host:42\"", "sha256:0f0f", "tt-v2:c0c0"] {
            assert!(text.contains(kept), "{kept} was redacted in {text}");
        }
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
