//! Durable identities.
//!
//! Every identity is derived from durable inputs only. None includes the
//! supervisor generation, a wire id, a process id, a timestamp or a retry
//! ordinal: those change at recovery, and using them would defeat
//! deduplication (`docs/rust-first/runtime-protocol.md`, "Stable execution
//! identity under tool replay").

use serde_json::{Value, json};

use crate::canon::{canonical, sha256_hex};

fn derive(prefix: &str, parts: Value) -> String {
    // Every component is a string, so the canonical form cannot fail.
    let text = canonical(&parts).unwrap_or_default();
    format!("{prefix}:{}", sha256_hex(text.as_bytes()))
}

/// The effect identity, exactly as Switchyard derives it for M1:
///
/// ```text
/// operationId = "op-v1:" + hex(SHA256(JCS([
///   "switchyard.exec.v1", attemptId, sessionId, toolTaskId, effectKey
/// ])))
/// ```
pub fn operation_id(
    attempt_id: &str,
    session_id: &str,
    tool_task_id: &str,
    effect_key: &str,
) -> String {
    derive(
        "op-v1",
        json!([
            "switchyard.exec.v1",
            attempt_id,
            session_id,
            tool_task_id,
            effect_key
        ]),
    )
}

/// The tool-task identity the Rig driver assigns to one pending call of one
/// model turn. Rig 0.47.2 has no durable task id of its own, so the owner is
/// the persisted run position: the submission that started the run, the
/// one-based model turn, the call's slot in that turn's batch, and the
/// provider's call id as accepted into the checkpoint.
pub fn tool_task_id(
    session_id: &str,
    request_id: &str,
    turn: u64,
    slot: u64,
    call_id: &str,
) -> String {
    derive(
        "tt-v1",
        json!([
            "rig-r1.tool-task.v1",
            session_id,
            request_id,
            turn.to_string(),
            slot.to_string(),
            call_id
        ]),
    )
}

/// The identity of one logical model request: one `CallModel` step of one
/// run. A step Rig re-issues after a restart carries the same turn, so it
/// maps to the same identity.
pub fn model_request_id(attempt_id: &str, session_id: &str, request_id: &str, turn: u64) -> String {
    derive(
        "mr-v1",
        json!([
            "rig-r1.model-request.v1",
            attempt_id,
            session_id,
            request_id,
            turn.to_string()
        ]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_are_stable_and_separate_their_components() {
        let a = operation_id("a-1", "s-1", "tt-v1:x", "fixture.append:v1");
        assert_eq!(
            a,
            operation_id("a-1", "s-1", "tt-v1:x", "fixture.append:v1")
        );
        assert!(a.starts_with("op-v1:") && a.len() == 6 + 64);
        // A delimiter inside a component cannot collide with a neighbour.
        assert_ne!(
            operation_id("a", "b,c", "t", "k"),
            operation_id("a,b", "c", "t", "k")
        );
        assert_ne!(
            tool_task_id("s", "r", 1, 0, "call-1"),
            tool_task_id("s", "r", 1, 1, "call-1"),
            "two calls of one turn that share a provider call id stay distinct"
        );
        assert_ne!(
            tool_task_id("s", "r", 1, 0, "call-1"),
            tool_task_id("s", "r", 2, 0, "call-1"),
            "a call id that repeats in a later turn stays distinct"
        );
        assert_ne!(
            model_request_id("a", "s", "r", 1),
            model_request_id("a", "s", "r", 2)
        );
    }
}
