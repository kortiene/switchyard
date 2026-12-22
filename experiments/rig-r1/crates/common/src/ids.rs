//! Durable identities.
//!
//! Every identity here is derived from inputs the Host can check against its
//! own ledger: the attempt, the session, the submission's request id, a
//! model turn, a slot in that turn's recorded response, an effect key. None
//! includes the supervisor generation, a wire id, a process id, a timestamp,
//! a retry ordinal, or any value the agent library mints in memory (Rig's
//! call ids among them): those change at recovery, and using them would
//! defeat deduplication (`docs/rust-first/runtime-protocol.md`, "Stable
//! execution identity under tool replay").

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

/// The tool-task identity of one tool call of one model turn: the session,
/// the submission that started the run, the one-based model turn, and the
/// call's slot among the tool calls of that turn's response, in response
/// order.
///
/// Nothing else goes in. In particular the provider's call id does not: a
/// provider may repeat one or send none, and Rig 0.47.2 then replaces it
/// with a random id that exists only in its run state. The Host derives
/// this identity itself and checks the position against the model response
/// it recorded for that turn.
pub fn tool_task_id(session_id: &str, request_id: &str, turn: u64, slot: u64) -> String {
    derive(
        "tt-v2",
        json!([
            "rig-r1.tool-task.v2",
            session_id,
            request_id,
            turn.to_string(),
            slot.to_string()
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
        let a = operation_id("a-1", "s-1", "tt-v2:x", "fixture.append:v1");
        assert_eq!(
            a,
            operation_id("a-1", "s-1", "tt-v2:x", "fixture.append:v1")
        );
        assert!(a.starts_with("op-v1:") && a.len() == 6 + 64);
        // A delimiter inside a component cannot collide with a neighbour.
        assert_ne!(
            operation_id("a", "b,c", "t", "k"),
            operation_id("a,b", "c", "t", "k")
        );
        assert_ne!(
            operation_id("a", "s-1", "t", "k"),
            operation_id("a", "s-2", "t", "k"),
            "the session is part of the effect identity"
        );
        assert_ne!(
            operation_id("a", "s", "t", "first"),
            operation_id("a", "s", "t", "second"),
            "two effects of one tool task stay distinct"
        );
        assert_ne!(
            tool_task_id("s", "r", 1, 0),
            tool_task_id("s", "r", 1, 1),
            "two calls of one turn stay distinct by slot alone"
        );
        assert_ne!(
            tool_task_id("s", "r", 1, 0),
            tool_task_id("s", "r", 2, 0),
            "the same slot of a later turn stays distinct"
        );
        // Computed here from the documented text, not by `derive`.
        let by_hand =
            crate::canon::sha256_hex(br#"["rig-r1.tool-task.v2","s-1","a-1:c-submit-1","1","0"]"#);
        assert_eq!(
            tool_task_id("s-1", "a-1:c-submit-1", 1, 0),
            format!("tt-v2:{by_hand}"),
            "the identity is the hash of the documented array and nothing else"
        );
        assert_ne!(
            model_request_id("a", "s", "r", 1),
            model_request_id("a", "s", "r", 2)
        );
    }
}
