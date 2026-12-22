//! `rig-wire-probe`: SIMULATED and offline. Exploratory, for experiment x42.
//!
//! The prototype numbers a tool call by its position in the model response
//! (turn, slot) and shows on Rig's scripted wire that Rig yields the calls of
//! a turn in that order. On a real provider wire Rig assembles the response
//! itself, and for some wires it does not keep the order of arrival. This
//! probe asks one narrow question: for a handful of hand-written replies in
//! the two OpenAI formats, in which order does Rig 0.47.2 yield the tool
//! calls, and would a Host that numbers the calls of the raw reply (by
//! arrival, or by the provider's index) number them the same way?
//!
//! What it is: hand-written frames, fed through Rig's own public
//! `rig_core::wire::decode_reply` (the wire's decoder, reassembler and fold,
//! "with no transport"), then handed to an `AgentRun` through the
//! host-driven interface the driver uses. No socket is opened, nothing is
//! sent, no client or TLS feature is enabled, and no key is read: the
//! configuration below holds a placeholder string and a base URL that names
//! no host, and neither is used because no request leaves this process.
//!
//! What it is not: evidence from a real provider. The frames are what the
//! author believes the formats look like; no provider produced them. It is
//! a separate binary and is not part of `rig-driver`: the driver under test
//! refers to none of the code this file pulls in.

#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::sync::Arc;

use rig_agent::run::{
    AgentRun, AgentRunStep, ModelTurn, ModelTurnOutcome, PendingToolCall, PreparedRequest, RunSpec,
    prepare_request,
};
use rig_core::completion::{
    AssistantContent, CompletionRequest, CompletionResponse, ProviderCapabilities, ToolDefinition,
};
use rig_core::message::ToolName;
use rig_core::providers::openai::responses_api::wire::Responses;
use rig_core::providers::openai::wire::{Chat, OpenAIConfig};
use rig_core::wire::{Mode, WireFrame, decode_reply};
use serde_json::{Value, json};

/// A placeholder where the configuration type wants a credential. It is not
/// one, and nothing is sent.
const NO_KEY: &str = "offline-fixture-not-a-key";
/// A base URL that names no host (`.invalid` never resolves, RFC 2606).
const NO_HOST: &str = "http://offline.invalid/v1";
const MODEL: &str = "fixture-model";
const TOOL: &str = "fixture_append";

/// One hand-written reply.
struct Case {
    name: &'static str,
    wire: &'static str,
    mode: Mode,
    what: &'static str,
    frames: Vec<Value>,
    /// A sentinel text frame after the JSON frames, where the format has one.
    sentinel: Option<&'static str>,
}

fn chat_call(index: Option<u64>, id: &str, arguments: &str) -> Value {
    let mut call = json!({
        "id": id, "type": "function",
        "function": { "name": TOOL, "arguments": arguments },
    });
    if let Some(index) = index {
        call["index"] = json!(index);
    }
    call
}

fn chat_chunk(delta: Value, finish: Option<&str>) -> Value {
    json!({
        "id": "chatcmpl-fixture", "object": "chat.completion.chunk", "model": MODEL,
        "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
    })
}

fn chat_usage() -> Value {
    json!({
        "id": "chatcmpl-fixture", "object": "chat.completion.chunk", "model": MODEL,
        "choices": [],
        "usage": { "prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5 },
    })
}

fn chat_whole(content: Value, calls: Vec<Value>) -> Value {
    json!({
        "id": "chatcmpl-fixture", "object": "chat.completion", "model": MODEL,
        "choices": [{
            "index": 0, "finish_reason": "tool_calls",
            "message": { "role": "assistant", "content": content, "tool_calls": calls },
        }],
        "usage": { "prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5 },
    })
}

fn responses_item(id: &str, arguments: &str, done: bool) -> Value {
    json!({
        "type": "function_call", "id": format!("fc_{id}"), "call_id": id, "name": TOOL,
        "arguments": if done { arguments } else { "" },
        "status": if done { "completed" } else { "in_progress" },
    })
}

/// The events of one streamed function call at `index`.
fn responses_call(index: u64, id: &str, arguments: &str) -> Vec<Value> {
    vec![
        json!({ "type": "response.output_item.added", "output_index": index, "item": responses_item(id, arguments, false) }),
        json!({ "type": "response.function_call_arguments.delta", "output_index": index, "item_id": format!("fc_{id}"), "delta": arguments }),
        json!({ "type": "response.output_item.done", "output_index": index, "item": responses_item(id, arguments, true) }),
    ]
}

fn responses_body(output: Vec<Value>) -> Value {
    json!({
        "id": "resp_fixture", "object": "response", "model": MODEL, "status": "completed",
        "output": output,
        "usage": { "input_tokens": 3, "output_tokens": 2, "total_tokens": 5 },
    })
}

fn cases() -> Vec<Case> {
    let one = r#"{"line":"one"}"#;
    let two = r#"{"line":"two"}"#;
    let same = r#"{"line":"same"}"#;
    let created = json!({ "type": "response.created", "response": { "id": "resp_fixture", "model": MODEL, "status": "in_progress" } });
    let completed = |output: Vec<Value>| json!({ "type": "response.completed", "response": responses_body(output) });
    vec![
        Case {
            name: "chat-unary-two-calls",
            wire: "openai-chat",
            mode: Mode::Unary,
            what: "one chat.completion body; tool_calls lists call_A then call_B, no index field",
            frames: vec![chat_whole(
                Value::Null,
                vec![
                    chat_call(None, "call_A", one),
                    chat_call(None, "call_B", two),
                ],
            )],
            sentinel: None,
        },
        Case {
            name: "chat-unary-text-then-two-calls",
            wire: "openai-chat",
            mode: Mode::Unary,
            what: "one chat.completion body with answer text and then call_A, call_B: is Rig's index counted over the calls or over every block?",
            frames: vec![chat_whole(
                json!("I will append two lines."),
                vec![
                    chat_call(None, "call_A", one),
                    chat_call(None, "call_B", two),
                ],
            )],
            sentinel: None,
        },
        Case {
            name: "chat-stream-in-index-order",
            wire: "openai-chat",
            mode: Mode::Streaming,
            what: "chunks: index 0 (call_A) opens first, then index 1 (call_B)",
            frames: vec![
                chat_chunk(
                    json!({ "role": "assistant", "tool_calls": [chat_call(Some(0), "call_A", one)] }),
                    None,
                ),
                chat_chunk(
                    json!({ "tool_calls": [chat_call(Some(1), "call_B", two)] }),
                    None,
                ),
                chat_chunk(json!({}), Some("tool_calls")),
                chat_usage(),
            ],
            sentinel: Some("[DONE]"),
        },
        Case {
            name: "chat-stream-out-of-index-order",
            wire: "openai-chat",
            mode: Mode::Streaming,
            what: "chunks: index 1 (call_B) opens first, then index 0 (call_A)",
            frames: vec![
                chat_chunk(
                    json!({ "role": "assistant", "tool_calls": [chat_call(Some(1), "call_B", two)] }),
                    None,
                ),
                chat_chunk(
                    json!({ "tool_calls": [chat_call(Some(0), "call_A", one)] }),
                    None,
                ),
                chat_chunk(json!({}), Some("tool_calls")),
                chat_usage(),
            ],
            sentinel: Some("[DONE]"),
        },
        Case {
            name: "chat-stream-interleaved-fragments",
            wire: "openai-chat",
            mode: Mode::Streaming,
            what: "chunks: index 1 (call_B) opens with half its arguments, index 0 (call_A) opens, then the rest of index 1",
            frames: vec![
                chat_chunk(
                    json!({ "role": "assistant", "tool_calls": [chat_call(Some(1), "call_B", r#"{"line":"#)] }),
                    None,
                ),
                chat_chunk(
                    json!({ "tool_calls": [chat_call(Some(0), "call_A", one)] }),
                    None,
                ),
                chat_chunk(
                    json!({ "tool_calls": [{ "index": 1, "function": { "arguments": r#""two"}"# } }] }),
                    None,
                ),
                chat_chunk(json!({}), Some("tool_calls")),
                chat_usage(),
            ],
            sentinel: Some("[DONE]"),
        },
        Case {
            name: "chat-stream-identical-calls-out-of-index-order",
            wire: "openai-chat",
            mode: Mode::Streaming,
            what: "two calls with the same tool and the same arguments; index 1 (call_B) opens first",
            frames: vec![
                chat_chunk(
                    json!({ "role": "assistant", "tool_calls": [chat_call(Some(1), "call_B", same)] }),
                    None,
                ),
                chat_chunk(
                    json!({ "tool_calls": [chat_call(Some(0), "call_A", same)] }),
                    None,
                ),
                chat_chunk(json!({}), Some("tool_calls")),
                chat_usage(),
            ],
            sentinel: Some("[DONE]"),
        },
        Case {
            name: "responses-unary-two-calls",
            wire: "openai-responses",
            mode: Mode::Unary,
            what: "one response body; output lists call_A then call_B",
            frames: vec![responses_body(vec![
                responses_item("call_A", one, true),
                responses_item("call_B", two, true),
            ])],
            sentinel: None,
        },
        Case {
            name: "responses-stream-out-of-index-order",
            wire: "openai-responses",
            mode: Mode::Streaming,
            what: "events: output_index 1 (call_B) is added and done first, then output_index 0 (call_A); the terminal lists call_A, call_B",
            frames: [
                vec![created.clone()],
                responses_call(1, "call_B", two),
                responses_call(0, "call_A", one),
                vec![completed(vec![
                    responses_item("call_A", one, true),
                    responses_item("call_B", two, true),
                ])],
            ]
            .concat(),
            sentinel: None,
        },
        Case {
            name: "responses-stream-identical-calls-out-of-index-order",
            wire: "openai-responses",
            mode: Mode::Streaming,
            what: "two calls with the same tool and the same arguments; output_index 1 (call_B) arrives first",
            frames: [
                vec![created],
                responses_call(1, "call_B", same),
                responses_call(0, "call_A", same),
                vec![completed(vec![
                    responses_item("call_A", same, true),
                    responses_item("call_B", same, true),
                ])],
            ]
            .concat(),
            sentinel: None,
        },
    ]
}

/// How a Host that sees only the raw frames could number the calls, without
/// Rig: `arrival` is the order in which each call first appears, `byIndex`
/// the order of the provider's own index (`index` in a chat chunk,
/// `output_index` in a Responses event, the array position in a whole body).
fn raw_orders(case: &Case) -> (Vec<String>, Vec<String>) {
    // (provider index, call id), in order of first appearance.
    let mut seen: Vec<(u64, String)> = Vec::new();
    let mut note = |index: u64, id: Option<&str>| {
        if !seen.iter().any(|(known, _)| *known == index) {
            seen.push((index, id.unwrap_or("?").to_owned()));
        }
    };
    for frame in &case.frames {
        if case.wire == "openai-chat" {
            for key in ["delta", "message"] {
                let calls = frame["choices"][0][key]["tool_calls"].as_array();
                for (position, call) in calls.into_iter().flatten().enumerate() {
                    note(
                        call["index"].as_u64().unwrap_or(position as u64),
                        call["id"].as_str(),
                    );
                }
            }
        } else if frame["type"] == "response.output_item.added" {
            note(
                frame["output_index"].as_u64().unwrap_or(0),
                frame["item"]["call_id"].as_str(),
            );
        } else if frame["object"] == "response" {
            for (position, item) in frame["output"].as_array().into_iter().flatten().enumerate() {
                note(position as u64, item["call_id"].as_str());
            }
        }
    }
    let arrival = seen.iter().map(|(_, id)| id.clone()).collect();
    seen.sort_by_key(|(index, _)| *index);
    (arrival, seen.into_iter().map(|(_, id)| id).collect())
}

fn frames_of(case: &Case) -> Vec<WireFrame> {
    let mut frames: Vec<WireFrame> = case
        .frames
        .iter()
        .map(|frame| match case.mode {
            // A whole body arrives as bytes, a stream as the text of one event each.
            Mode::Unary => WireFrame::Bytes(frame.to_string().into_bytes()),
            Mode::Streaming => WireFrame::Text(frame.to_string()),
        })
        .collect();
    frames.extend(case.sentinel.map(|text| WireFrame::Text(text.to_owned())));
    frames
}

/// Rig's own assembly of the reply, with no transport.
fn assemble(case: &Case, request: &CompletionRequest) -> Result<CompletionResponse, String> {
    let config = OpenAIConfig::new(NO_KEY).with_base_url(NO_HOST);
    let frames = frames_of(case);
    match case.wire {
        "openai-chat" => decode_reply(&Chat::new(config, MODEL), request, case.mode, frames),
        _ => decode_reply(&Responses::new(config, MODEL), request, case.mode, frames),
    }
    .map_err(|error| format!("decode_reply: {error}"))
}

fn run_case(case: &Case) -> Result<Value, String> {
    let spec = RunSpec {
        max_turns: Some(4),
        ..RunSpec::new()
    };
    let name = ToolName::new(TOOL).map_err(|_| "a tool name".to_owned())?;
    let definitions = vec![Arc::new(ToolDefinition::new(
        name,
        "Append one line to the controlled fixture log.",
        json!({ "type": "object", "properties": { "line": { "type": "string" } }, "required": ["line"] }),
    ))];
    let mut run = AgentRun::from_spec(&spec, "Append the synthetic lines.", None);
    let AgentRunStep::CallModel {
        prompt,
        history,
        turn,
    } = run.next_step().map_err(|error| error.to_string())?
    else {
        return Err("the run did not start with a model call".to_owned());
    };
    let PreparedRequest {
        request, policy, ..
    } = prepare_request(
        &spec,
        &ProviderCapabilities::default(),
        (*prompt).clone(),
        &history,
        definitions,
        run.output_tool_name(),
        None,
    )
    .map_err(|error| error.to_string())?;
    run.advertise_tools(turn, request.tools.clone());

    let response = assemble(case, &request)?;
    // The tool calls of the response Rig assembled, in the order it holds them.
    let assembled: Vec<Value> = response
        .choice
        .iter()
        .filter_map(|content| match content {
            AssistantContent::ToolCall(call) => Some(json!({
                "callId": call.id.wire(),
                "tool": call.function.name.as_str(),
                "arguments": call.function.arguments_value(),
            })),
            _ => None,
        })
        .collect();

    // The host-driven interface, as the driver uses it.
    match run.model_response(ModelTurn::from_policy(&response, policy)) {
        Ok(ModelTurnOutcome::NeedsResolution(context)) => {
            return Err(format!(
                "Rig wants an invalid tool call resolved: {:?}",
                context.reason
            ));
        }
        Ok(_) => {}
        Err(error) => return Err(format!("model_response: {error}")),
    }
    let AgentRunStep::CallTools { calls } = run.next_step().map_err(|error| error.to_string())?
    else {
        return Err("the run did not yield tool calls".to_owned());
    };
    let yielded: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(position, call)| match call {
            PendingToolCall::Execute(call) => {
                // `turn` and `index` have no accessor in Rig 0.47.2. They
                // are read here from Rig's own serialization of the call,
                // which is not a documented interface.
                let serialized = serde_json::to_value(call).unwrap_or(Value::Null);
                json!({
                    "yieldPosition": position,
                    "callId": call.id().wire(),
                    "tool": call.name().as_str(),
                    "arguments": call.arguments(),
                    "rigTurn": serialized["turn"], "rigIndex": serialized["index"],
                })
            }
            other => json!({ "yieldPosition": position, "unexpected": format!("{other:?}") }),
        })
        .collect();
    let ids = |calls: &[Value]| -> Vec<Value> {
        calls.iter().map(|call| call["callId"].clone()).collect()
    };
    let (arrival, by_index) = raw_orders(case);
    Ok(json!({
        "rawArrivalOrder": arrival, "rawIndexOrder": by_index,
        "assembledOrder": ids(&assembled), "yieldedOrder": ids(&yielded),
        "assembledBlocks": response.choice.len(),
        "assembled": assembled, "yielded": yielded, "turn": turn,
    }))
}

fn main() -> ExitCode {
    let mut out = Vec::new();
    for case in cases() {
        let mut entry = json!({
            "name": case.name, "wire": case.wire, "what": case.what,
            "mode": match case.mode { Mode::Unary => "unary", Mode::Streaming => "streaming" },
            "frames": case.frames.len() + usize::from(case.sentinel.is_some()),
        });
        match run_case(&case) {
            Ok(Value::Object(result)) => {
                for (key, value) in result {
                    entry[key] = value;
                }
            }
            Ok(_) => {}
            Err(error) => entry["error"] = json!(error),
        }
        out.push(entry);
    }
    let document = json!({
        "schema": "rig-r1.wire-probe.v1",
        "simulated": true,
        "note": "hand-written frames through rig_core::wire::decode_reply and AgentRun; no provider, no socket",
        "rig": "0.47.2",
        "cases": out,
    });
    println!("{document:#}");
    ExitCode::SUCCESS
}
