//! Experiment x42: exploratory, SIMULATED and offline (second review, N-10).
//!
//! Every other experiment uses Rig's scripted wire, where the response is a
//! value and the calls of a turn come out in the order the value holds
//! them. A real provider wire is assembled by Rig from frames. This runs
//! `rig-wire-probe`, which feeds hand-written replies in the two OpenAI
//! formats through Rig's own decoders and through `AgentRun`, and asserts
//! what was measured about the order of the calls.
//!
//! It is not real-wire evidence: no provider produced the frames. It starts
//! no Host and no driver, and it tests no rule of the prototype.

use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::kit::{Bins, Report};

/// What a Host could read off the raw frames without Rig, against what Rig
/// yields: `[yielded == arrival order, yielded == provider index order]`.
fn agreement(case: &Value) -> Value {
    json!([
        case["yieldedOrder"] == case["rawArrivalOrder"],
        case["yieldedOrder"] == case["rawIndexOrder"],
    ])
}

pub fn x42(r: &mut Report, bins: &Bins) -> Result<(), String> {
    r.simulated = vec![
        "hand-written replies in the OpenAI chat-completions and Responses formats, as the author believes the formats look; no provider produced them".to_owned(),
        "the replies are fed to Rig 0.47.2's own decoders by `rig_core::wire::decode_reply`, which takes no transport; no socket, endpoint or key exists".to_owned(),
    ];
    // An empty environment: the probe is given nothing to read.
    let output = Command::new(&bins.wire_probe)
        .env_clear()
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("cannot run {}: {error}", bins.wire_probe.display()))?;
    std::fs::write(r.dir.join("wire-probe.json"), &output.stdout)
        .map_err(|error| error.to_string())?;
    std::fs::write(r.dir.join("wire-probe.stderr"), &output.stderr)
        .map_err(|error| error.to_string())?;
    r.note("$ env -i rig-wire-probe > wire-probe.json");
    r.eq(
        "the probe ran to its end with an empty environment and no input",
        json!(output.status.code()),
        json!(0),
    );
    let document: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("the probe did not print JSON: {error}"))?;
    r.eq(
        "the probe labels its own input as simulated",
        &document["simulated"],
        true,
    );
    let cases: Vec<Value> = document["cases"].as_array().cloned().unwrap_or_default();
    let named = |name: &str| -> Value {
        cases
            .iter()
            .find(|case| case["name"] == name)
            .cloned()
            .unwrap_or(Value::Null)
    };
    r.eq("replies probed", cases.len(), 9usize);
    r.eq(
        "every hand-written reply was accepted by Rig's own decoder and yielded tool calls",
        cases
            .iter()
            .filter(|case| !case["error"].is_null() || case["yielded"].as_array().is_none())
            .map(|case| json!([case["name"], case["error"]]))
            .collect::<Vec<_>>(),
        Vec::<Value>::new(),
    );

    // 1. In every reply: Rig yields the calls in the order of the response
    //    it assembled, and its own index of a call is the call's place
    //    among the tool calls of that response.
    for case in &cases {
        let name = case["name"].as_str().unwrap_or("?");
        let yielded: Vec<Value> = case["yielded"].as_array().cloned().unwrap_or_default();
        r.eq(
            &format!("{name}: Rig yields the calls in the order its assembled response holds them"),
            &case["yieldedOrder"],
            &case["assembledOrder"],
        );
        r.eq(
            &format!("{name}: Rig's own index of each yielded call (read from its serialization) is its place among the tool calls, and its turn is 1"),
            yielded
                .iter()
                .map(|call| json!([call["rigTurn"], call["rigIndex"]]))
                .collect::<Vec<_>>(),
            (0..yielded.len())
                .map(|index| json!([1, index]))
                .collect::<Vec<_>>(),
        );
        r.observe(
            name,
            json!({
                "mode": case["mode"], "frames": case["what"],
                "rawArrivalOrder": case["rawArrivalOrder"], "rawIndexOrder": case["rawIndexOrder"],
                "rigYields": case["yieldedOrder"],
                "yieldedArguments": yielded.iter().map(|call| call["arguments"].clone()).collect::<Vec<_>>(),
            }),
        );
    }
    let text_then_calls = named("chat-unary-text-then-two-calls");
    r.eq(
        "a text block before the calls takes no index: the response holds three blocks and the calls are numbered 0 and 1",
        json!([
            text_then_calls["assembledBlocks"],
            text_then_calls["yielded"][0]["rigIndex"],
            text_then_calls["yielded"][1]["rigIndex"]
        ]),
        json!([3, 0, 1]),
    );

    // 2. Where the frames arrive in the order of the provider's index, the
    //    two ways a Host could number the raw reply are the same, and Rig
    //    agrees with both.
    for name in [
        "chat-unary-two-calls",
        "chat-unary-text-then-two-calls",
        "chat-stream-in-index-order",
        "responses-unary-two-calls",
    ] {
        r.eq(
            &format!("{name}: [Rig agrees with arrival order, with provider index order]"),
            agreement(&named(name)),
            json!([true, true]),
        );
    }

    // 3. Chat completions, streamed out of index order: Rig keeps the order
    //    of arrival, not the provider's `index`.
    for name in [
        "chat-stream-out-of-index-order",
        "chat-stream-interleaved-fragments",
        "chat-stream-identical-calls-out-of-index-order",
    ] {
        r.eq(
            &format!("{name}: [Rig agrees with arrival order, with provider index order]"),
            agreement(&named(name)),
            json!([true, false]),
        );
    }
    r.eq(
        "chat, streamed out of index order: Rig yields call_B first, as slot 0, with call_B's arguments",
        json!([
            named("chat-stream-out-of-index-order")["yielded"][0]["callId"],
            named("chat-stream-out-of-index-order")["yielded"][0]["rigIndex"],
            named("chat-stream-out-of-index-order")["yielded"][0]["arguments"]
        ]),
        json!(["call_B", 0, { "line": "two" }]),
    );
    r.eq(
        "chat, fragments of two calls interleaved: each call still gets its own arguments whole",
        named("chat-stream-interleaved-fragments")["yielded"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|call| json!([call["callId"], call["arguments"]]))
            .collect::<Vec<_>>(),
        vec![
            json!(["call_B", { "line": "two" }]),
            json!(["call_A", { "line": "one" }]),
        ],
    );

    // 4. Responses, streamed out of index order: Rig orders by the
    //    provider's `output_index`, not by arrival.
    for name in [
        "responses-stream-out-of-index-order",
        "responses-stream-identical-calls-out-of-index-order",
    ] {
        r.eq(
            &format!("{name}: [Rig agrees with arrival order, with provider index order]"),
            agreement(&named(name)),
            json!([false, true]),
        );
    }

    // 5. Two identical calls: the provider's call id is all that tells them
    //    apart, and which one is slot 0 follows the wire's rule above.
    let chat_twins = named("chat-stream-identical-calls-out-of-index-order");
    let responses_twins = named("responses-stream-identical-calls-out-of-index-order");
    r.eq(
        "two identical calls, the same frames in both formats (index 1 first): slot 0 is call_B on the chat wire and call_A on the Responses wire",
        json!([
            chat_twins["yielded"][0]["callId"],
            responses_twins["yielded"][0]["callId"],
            chat_twins["yielded"][0]["arguments"] == chat_twins["yielded"][1]["arguments"],
        ]),
        json!(["call_B", "call_A", true]),
    );

    r.limit("SIMULATED and offline. This is not evidence from a real provider wire: the frames were written by hand, and a real provider may send shapes these do not have. It shows what Rig 0.47.2's own assembly code does with these nine replies, and nothing about any other.");
    r.limit("Measured here: Rig yields the calls of a turn in the order of the response it assembled. For OpenAI chat completions that is the order in which the calls first arrive, whatever their `index`; for the OpenAI Responses format it is the order of `output_index`, whatever the arrival. A Host that numbers slots from the raw reply would have to apply the same rule as Rig for each wire. One rule for both disagrees with Rig on one of them. No such Host exists here: the stand-in numbers the response its own gateway holds, on the scripted wire.");
    r.limit("What a disagreement would do was not run on a real wire. On the scripted wire, r38 shows the driver's side: with different calls in another order than recorded the driver blocks (`run_position_unavailable`); with two identical calls nothing tells them apart and the mission completes with the two identities exchanged.");
    r.limit("Rig 0.47.2 has no accessor for a pending call's turn and index. The probe reads them from Rig's serialization of the call, which is not a documented interface. The driver of this prototype does not do that: it matches the calls Rig yields to the recorded slots in order.");
    r.limit("Two formats, nine replies, one turn each. Other providers' wires, reasoning or image blocks between calls, a reply cut short, a retry and a resumed run were not probed. The probe is a separate binary and is not part of the driver under test; it links Rig's OpenAI decoders, which the driver does not refer to.");
    Ok(())
}
