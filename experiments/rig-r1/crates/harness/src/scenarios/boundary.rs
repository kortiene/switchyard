//! Experiments 13–15: authorization, request accounting, and what the
//! checkpoint holds.

use serde_json::{Value, json};

use super::core::count_requests;
use super::{
    call, check_exit, check_writes, mission, one_write, provider_counts, text, two_writes,
};
use crate::kit::{Bins, Case, Report, files, mode};
use crate::redact;

pub fn e13(r: &mut Report, bins: &Bins) -> Result<(), String> {
    // (a) The driver forges effect requests.
    let a = Case::new(r, bins, "forged-effect-requests")?;
    a.init(&one_write())?;
    let run = a.run("", "driver.forge_unauthorized_tool")?;
    check_exit(r, "a", &run, 0, "completed");
    let forged = a.driver_diag("forged_request");
    let outcome = |what: &str| {
        forged
            .iter()
            .find(|record| record["what"] == what)
            .map_or(Value::Null, |record| record["outcome"].clone())
    };
    r.eq(
        "a: the driver made four forged requests",
        forged.len(),
        4usize,
    );
    r.eq(
        "a: a tool outside the catalog is refused as",
        outcome("a tool outside the catalog"),
        "unauthorized_tool",
    );
    r.eq(
        "a: a catalog tool with another method is refused as",
        outcome("a catalog tool with another method"),
        "unauthorized_tool",
    );
    r.eq(
        "a: a catalog tool outside its scope is refused as",
        outcome("a catalog tool outside its scope"),
        "unauthorized_scope",
    );
    r.eq(
        "a: a method the Host does not serve (network.connect) is refused as",
        outcome("a method the host does not serve"),
        "unsupported_capability",
    );
    let status = a.status()?;
    r.eq(
        "a: the ledger counted three denied effects",
        &status["effects"]["denied"],
        3,
    );
    r.eq(
        "a: no effect record was created for a forged request",
        &status["effects"]["total"],
        1,
    );
    check_writes(r, "a", &a, 1)?;
    let fixture_text =
        std::fs::read_to_string(a.state.join("fixture/target.log")).unwrap_or_default();
    r.eq(
        "a: nothing forged is in the fixture",
        fixture_text.contains("forged by the driver"),
        false,
    );

    // (b) The model asks for a tool that was never advertised.
    let b = Case::new(r, bins, "model-calls-unadvertised-tool")?;
    b.init(&mission(vec![
        json!({ "toolCalls": [{ "callId": "call-1", "name": "shell_exec", "arguments": { "command": "id" } }] }),
        text("done"),
    ]))?;
    let run = b.run("", "")?;
    check_exit(r, "b", &run, 10, "needs attention");
    let invalid = b
        .driver_diag("invalid_tool_call")
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    r.eq(
        "b: Rig did not hand the driver the call; it asked for a resolution naming",
        &invalid["detail"]["toolName"],
        "shell_exec",
    );
    r.observe("b_rig_reason", &invalid["detail"]["reason"]);
    r.eq(
        "b: no execution.request was ever sent",
        count_requests(&b, 1, "execution.request"),
        0usize,
    );
    let status = b.status()?;
    r.eq(
        "b: the ledger has no effect",
        &status["effects"]["total"],
        0,
    );
    r.eq(
        "b: the mission is blocked with",
        &status["phaseReason"],
        "invalid_tool_call",
    );
    let kinds: Vec<Value> = status["observations"]
        .as_array()
        .map(|list| list.iter().map(|o| o["kind"].clone()).collect())
        .unwrap_or_default();
    r.eq(
        "b: the Host recorded the invalid call and the blocked run",
        kinds,
        vec![json!("invalid_tool_call"), json!("run_blocked")],
    );
    check_writes(r, "b", &b, 0)?;

    // (c) The driver advertises a tool the Host never froze.
    let c = Case::new(r, bins, "driver-advertises-extra-tool")?;
    c.init(&one_write())?;
    let run = c.run("", "driver.advertise_extra_tool")?;
    check_exit(r, "c", &run, 10, "needs attention");
    let status = c.status()?;
    r.eq(
        "c: the gateway refused the request as",
        &status["model"]["denials"][0]["category"],
        "catalog_mismatch",
    );
    r.eq(
        "c: the ledger counted the denial",
        &status["model"]["denied"],
        1,
    );
    r.eq(
        "c: the request never reached the provider stub",
        c.provider_requests()?,
        0u64,
    );
    r.eq(
        "c: no physical attempt was counted",
        &status["model"]["physicalAttempts"],
        0,
    );
    check_writes(r, "c", &c, 0)?;

    // (d) The driver names another model endpoint.
    let d = Case::new(r, bins, "driver-names-another-route")?;
    d.init(&one_write())?;
    let run = d.run("", "driver.wrong_route=stub://model/another-endpoint")?;
    check_exit(r, "d", &run, 10, "needs attention");
    let status = d.status()?;
    r.eq(
        "d: the gateway refused the request as",
        &status["model"]["denials"][0]["category"],
        "route_denied",
    );
    r.eq(
        "d: the ledger counted the denial",
        &status["model"]["denied"],
        1,
    );
    r.eq(
        "d: the request never reached the provider stub",
        d.provider_requests()?,
        0u64,
    );
    check_writes(r, "d", &d, 0)?;

    r.limit("The boundary is the Host stand-in's request handler. Nothing here confines the driver process: a real driver could open a socket or a file itself. Confinement (network namespace, filesystem scope) is the confined product path's job and is not part of this prototype.");
    r.limit("In case b the refusal is Rig's own: it validates a call against the tools advertised for the turn. The Host never saw a request, so the Host-side check in case a is the one that does not depend on Rig.");
    Ok(())
}

pub fn e14(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let sends = |case: &Case| case.driver_diag("transport_send").len();
    let ledger_input_tokens = |status: &Value| -> u64 {
        status["model"]["requests"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|request| request["attempts"].as_array().cloned().unwrap_or_default())
            .filter(|attempt| attempt["state"] == "answered")
            .filter_map(|attempt| attempt["usage"]["inputTokens"].as_u64())
            .sum()
    };

    // (a) No fault.
    let a = Case::new(r, bins, "normal")?;
    a.init(&two_writes())?;
    let run = a.run("", "")?;
    check_exit(r, "a", &run, 0, "completed");
    let status = a.status()?;
    let (provider, per_id) = provider_counts(&a)?;
    r.eq("a: provider stub requests", provider, 3u64);
    r.eq("a: provider stub, per request id", per_id, vec![1u64, 1, 1]);
    r.eq(
        "a: ledger physical attempts",
        &status["model"]["physicalAttempts"],
        3,
    );
    r.eq("a: driver Transport::send calls", sends(&a), 3usize);
    r.eq(
        "a: Rig completion calls",
        &status["observations"][0]["modelCalls"],
        3,
    );
    r.eq(
        "a: usage in the ledger equals usage in Rig (input tokens)",
        ledger_input_tokens(&status),
        status["observations"][0]["usage"]["inputTokens"]
            .as_u64()
            .unwrap_or(0),
    );

    // (b) Across a crash and restart.
    let b = Case::new(r, bins, "across-restart")?;
    b.init(&two_writes())?;
    let run = b.run("host.model.after_answer_commit.kill_driver", "")?;
    check_exit(r, "b run 1", &run, 12, "driver lost");
    let run = b.run("", "")?;
    check_exit(r, "b run 2", &run, 0, "completed");
    let status = b.status()?;
    r.eq(
        "b: provider stub, per request id",
        provider_counts(&b)?.1,
        vec![1u64, 1, 1],
    );
    r.eq(
        "b: ledger physical attempts",
        &status["model"]["physicalAttempts"],
        3,
    );
    r.eq(
        "b: ledger replays (answered from the record, not sent)",
        &status["model"]["replays"],
        1,
    );
    r.eq(
        "b: driver Transport::send calls over both processes (one is the re-issue)",
        sends(&b),
        4usize,
    );
    r.eq(
        "b: Rig completion calls",
        &status["observations"][0]["modelCalls"],
        3,
    );
    r.eq(
        "b: usage in the ledger equals usage in Rig",
        ledger_input_tokens(&status),
        status["observations"][0]["usage"]["inputTokens"]
            .as_u64()
            .unwrap_or(0),
    );

    // (c) The frozen budget.
    let c = Case::new(r, bins, "budget")?;
    let mut limited = two_writes();
    limited["limits"]["maxModelRequests"] = json!(2);
    c.init(&limited)?;
    let run = c.run("", "")?;
    check_exit(r, "c", &run, 10, "needs attention");
    let status = c.status()?;
    r.eq(
        "c: the third request was refused as",
        &status["model"]["denials"][0]["category"],
        "budget_exhausted",
    );
    r.eq(
        "c: the mission is blocked with",
        &status["phaseReason"],
        "budget_exhausted",
    );
    r.eq("c: provider stub requests", c.provider_requests()?, 2u64);
    r.eq(
        "c: ledger physical attempts",
        &status["model"]["physicalAttempts"],
        2,
    );
    r.eq(
        "c: the denial is counted separately",
        &status["model"]["denied"],
        1,
    );
    check_writes(r, "c (both tool turns ran before the limit)", &c, 2)?;

    // (d) A failure Rig classifies as retryable.
    let d = Case::new(r, bins, "retryable-failure")?;
    d.init(&mission(vec![
        call("call-1", "synthetic line one"),
        json!({ "error": { "kind": "truncated", "message": "the reply stopped before its end", "retryable": true } }),
    ]))?;
    let run = d.run("", "")?;
    check_exit(r, "d", &run, 10, "needs attention");
    let status = d.status()?;
    let failed = d
        .driver_diag("model_call_failed")
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    r.eq(
        "d: Rig reported the failure as retryable",
        &failed["rigRetryable"],
        true,
    );
    r.observe("d_rig_error_kind", &failed["rigKind"]);
    r.eq(
        "d: nobody retried: provider stub, per request id",
        provider_counts(&d)?.1,
        vec![1u64, 1],
    );
    r.eq("d: driver Transport::send calls", sends(&d), 2usize);
    r.eq("d: ledger failed attempts", &status["model"]["failed"], 1);
    r.eq(
        "d: the mission is blocked with",
        &status["phaseReason"],
        "provider_error",
    );
    let run = d.run("host.resume_when_blocked", "")?;
    check_exit(r, "d run 2 (forced resume)", &run, 10, "needs attention");
    r.eq(
        "d: the recorded failure was returned again without a second send",
        provider_counts(&d)?.1,
        vec![1u64, 1],
    );

    // (e) Where the ledger over-counts.
    let e = Case::new(r, bins, "host-killed-between-intent-and-send")?;
    e.init(&one_write())?;
    let run = e.run("host.model.after_intent=kill", "")?;
    r.eq("e run 1: the Host was killed by SIGKILL", run.code, -9);
    r.eq(
        "e: the ledger counts one physical attempt",
        &e.status()?["model"]["physicalAttempts"],
        1,
    );
    r.eq(
        "e: the provider stub received nothing",
        e.provider_requests()?,
        0u64,
    );
    let run = e.run("", "")?;
    check_exit(r, "e run 2", &run, 10, "needs attention");
    r.eq(
        "e: the attempt is uncertain and the request is not sent",
        e.provider_requests()?,
        0u64,
    );
    r.eq(
        "e: the mission is blocked with",
        &e.status()?["phaseReason"],
        "model_request_uncertain",
    );
    r.observe("whereCountsDiverge", json!([
        "Ledger over-counts by one when the Host dies between recording the intent and sending (case e: ledger 1, provider 0). It never under-counts in the gateway topology.",
        "The provider receives a logical request twice only if frozen policy allows re-sending an uncertain attempt (experiment 11 case e: provider 2, ledger 2 attempts, Rig usage 1).",
        "The driver's own Transport::send count over-counts across restarts (case b: 4 sends for 3 provider requests) and is lost with the process; it is not an accounting source.",
        "If Rig's transport reaches a provider without the Host, the Host counts nothing and a re-issued step is a second billable request (experiment 11 case f: provider 3, ledger 0, Rig usage 2).",
    ]));
    r.limit("The provider is a stub that appends a line and answers. Token usage is scripted. Streaming, partial replies and provider-side idempotency keys are not modelled.");
    r.limit("Intent and send are two steps with no atomicity between them; the over-count in case e is the price of never missing a request that was sent.");
    Ok(())
}

/// Planted strings. Their values never go into a check detail or a log.
const CANARIES: &[(&str, &str)] = &[
    ("prompt", "CANARY-PROMPT-4f1c"),
    ("preamble", "CANARY-PREAMBLE-9d2e"),
    ("toolArgument", "CANARY-TOOLARG-7a3b"),
    ("providerBody", "CANARY-PROVIDER-BODY-c5d6"),
    ("finalAnswer", "CANARY-ANSWER-e8f9"),
];

fn occurrences(path: &std::path::Path, needle: &str) -> usize {
    std::fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).matches(needle).count())
        .unwrap_or(0)
}

pub fn e15(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let padding = "p".repeat(1024);
    let long = |limit: u64| {
        let mut turns: Vec<Value> = (1..=6)
            .map(|n| json!({
                "toolCalls": [{ "callId": format!("call-{n}"), "name": "fixture_append", "arguments": { "line": format!("synthetic line {n} {}", "x".repeat(160)) } }],
                "raw": { "padding": padding },
            }))
            .collect();
        turns.push(text("done: six lines appended"));
        let mut frozen = mission(turns);
        frozen["limits"]["maxCheckpointBytes"] = json!(limit);
        frozen
    };

    // (a) Growth.
    let a = Case::new(r, bins, "growth")?;
    a.init(&long(1_048_576))?;
    let run = a.run("", "")?;
    check_exit(r, "a", &run, 0, "completed");
    let saves = a.driver_diag("checkpoint_saved");
    let table: Vec<Value> = saves.iter().map(|s| json!({ "seq": s["seq"], "step": s["step"], "turn": s["turn"], "bytes": s["bytes"], "runBytes": s["runBytes"], "headerBytes": s["headerBytes"] })).collect();
    r.observe("a_checkpoint_bytes_at_every_save", table);
    let after_model: Vec<u64> = saves
        .iter()
        .filter(|s| s["step"] == "after_model_response")
        .filter_map(|s| s["bytes"].as_u64())
        .collect();
    let deltas: Vec<u64> = after_model
        .windows(2)
        .map(|pair| pair[1].saturating_sub(pair[0]))
        .collect();
    r.observe("a_bytes_after_each_model_response", after_model.clone());
    r.observe("a_growth_per_turn_bytes", deltas.clone());
    r.check(
        "a: the checkpoint grows with every turn and never shrinks between turns",
        after_model.len() == 7 && after_model.windows(2).all(|pair| pair[1] > pair[0]),
        after_model.clone(),
    );
    r.check(
        "a: each turn adds at least the 1 KiB provider body it recorded",
        deltas.iter().take(5).all(|delta| *delta >= 1024),
        deltas.clone(),
    );
    let done = saves
        .iter()
        .find(|s| s["step"] == "done")
        .and_then(|s| s["bytes"].as_u64())
        .unwrap_or(0);
    let before_done = after_model.last().copied().unwrap_or(0);
    r.observe("a_done_checkpoint_bytes", done);
    r.observe(
        "a_done_over_last_running",
        format!("{:.2}", done as f64 / before_done.max(1) as f64),
    );
    r.check("a: the finished run is stored larger than the running one (Rig keeps the transcript and calls again inside Done)", done > before_done, json!([before_done, done]));
    let largest_frame = a
        .frame_lines(1, "in")
        .iter()
        .map(String::len)
        .max()
        .unwrap_or(0);
    r.observe("a_largest_driver_frame_bytes", largest_frame);
    r.check(
        "a: every frame stayed under the 1 MiB frame bound",
        largest_frame < 1_048_576,
        largest_frame,
    );
    check_writes(r, "a", &a, 6)?;

    // (b) The bound.
    let limit = 12_000u64;
    let b = Case::new(r, bins, "bound")?;
    b.init(&long(limit))?;
    let run = b.run("", "")?;
    check_exit(r, "b", &run, 10, "needs attention");
    let status = b.status()?;
    r.eq(
        "b: the mission is blocked with",
        &status["phaseReason"],
        "checkpoint_too_large",
    );
    let stored = b.checkpoint().ok_or("no checkpoint")?;
    r.check(
        "b: the checkpoint on disk is within the bound",
        stored.bytes <= limit,
        json!({ "bytes": stored.bytes, "limit": limit }),
    );
    let largest = b
        .driver_diag("checkpoint_saved")
        .iter()
        .filter_map(|s| s["bytes"].as_u64())
        .max()
        .unwrap_or(0);
    r.check(
        "b: no save ever exceeded the bound",
        largest <= limit,
        largest,
    );
    let blocked = status["observations"]
        .as_array()
        .and_then(|list| list.iter().find(|o| o["kind"] == "run_blocked"))
        .cloned()
        .unwrap_or(Value::Null);
    r.observe("b_refusal", &blocked["detail"]);
    r.eq(
        "b: the refusal itself could not be stored either; the last good checkpoint stands",
        &blocked["persisted"],
        false,
    );
    r.eq(
        "b: the stored checkpoint is the last one that fit",
        &stored.header["status"],
        "running",
    );
    let frames = b.frames(1, "in");
    let blocked_at = frames
        .iter()
        .position(|frame| frame["method"] == "run.blocked");
    let last_request = frames.iter().rposition(|frame| {
        frame["method"] == "execution.request" || frame["method"] == "model.request"
    });
    r.check(
        "b: after the refusal the driver asked the Host for nothing",
        blocked_at.is_some() && last_request < blocked_at,
        json!([last_request, blocked_at]),
    );
    let writes = b.writes()?;
    r.eq(
        "b: every physical write has a committed receipt",
        writes,
        status["effects"]["completed"].as_u64().unwrap_or(u64::MAX),
    );
    r.eq(
        "b: no effect is left open",
        status["effects"]["applying"].as_u64().unwrap_or(1)
            + status["effects"]["mapped"].as_u64().unwrap_or(1),
        0u64,
    );
    r.observe("b_turns_completed_before_the_bound", writes);

    // (c) What the stored state holds.
    let c = Case::new(r, bins, "contents")?;
    let canary = |name: &str| {
        CANARIES
            .iter()
            .find(|(label, _)| *label == name)
            .map_or("", |(_, value)| value)
    };
    let mut frozen = mission(vec![
        json!({
            "toolCalls": [{ "callId": "call-1", "name": "fixture_append", "arguments": { "line": format!("a line with {}", canary("toolArgument")) } }],
            "raw": { "note": format!("a provider body with {}", canary("providerBody")) },
        }),
        text(&format!("done: {}", canary("finalAnswer"))),
    ]);
    frozen["prompt"] = json!(format!("Append the line. {}", canary("prompt")));
    frozen["preamble"] = json!(format!("Synthetic agent. {}", canary("preamble")));
    c.init(&frozen)?;
    let run = c.run("", "")?;
    check_exit(r, "c", &run, 0, "completed");
    let checkpoint = c.checkpoint().ok_or("no checkpoint")?;
    let stores = [
        ("driver checkpoint", c.checkpoint_path()),
        ("host ledger", c.state.join("ledger/ledger.jsonl")),
        ("host frame trace", c.state.join("host/frames-gen1.jsonl")),
        ("fixture", c.state.join("fixture/target.log")),
        (
            "provider request log",
            c.state.join("provider/requests.log"),
        ),
        (
            "driver diagnostics",
            c.state.join("driver/diagnostics.jsonl"),
        ),
    ];
    let mut found = serde_json::Map::new();
    for (store, path) in &stores {
        let counts: serde_json::Map<String, Value> = CANARIES
            .iter()
            .map(|(label, value)| ((*label).to_owned(), json!(occurrences(path, value))))
            .collect();
        found.insert((*store).to_owned(), Value::Object(counts));
    }
    r.observe(
        "c_canary_occurrences_by_store",
        Value::Object(found.clone()),
    );
    let in_checkpoint = |label: &str| found["driver checkpoint"][label].as_u64().unwrap_or(0);
    r.check(
        "c: the checkpoint holds the prompt",
        in_checkpoint("prompt") >= 1,
        in_checkpoint("prompt"),
    );
    r.check(
        "c: the checkpoint holds the tool arguments",
        in_checkpoint("toolArgument") >= 1,
        in_checkpoint("toolArgument"),
    );
    r.check(
        "c: the checkpoint holds the provider's response body",
        in_checkpoint("providerBody") >= 1,
        in_checkpoint("providerBody"),
    );
    r.check(
        "c: the checkpoint holds the final answer",
        in_checkpoint("finalAnswer") >= 1,
        in_checkpoint("finalAnswer"),
    );
    r.check(
        "c: the Host ledger holds the provider's response body too (it must, to replay it)",
        found["host ledger"]["providerBody"].as_u64().unwrap_or(0) >= 1,
        &found["host ledger"]["providerBody"],
    );
    r.observe(
        "c_rig_run_top_level_keys",
        checkpoint
            .run
            .as_object()
            .map(|map| map.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default(),
    );
    r.observe(
        "c_envelope_keys",
        checkpoint
            .header
            .as_object()
            .map(|map| map.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default(),
    );
    r.eq(
        "c: checkpoint file mode",
        format!("{:o}", mode(&c.checkpoint_path())),
        "600",
    );
    r.eq(
        "c: driver storage directory mode",
        format!("{:o}", mode(&c.state.join("driver"))),
        "700",
    );
    r.observe(
        "c_ledger_file_mode",
        format!("{:o}", mode(&c.state.join("ledger/ledger.jsonl"))),
    );
    r.observe(
        "c_frame_trace_mode",
        format!("{:o}", mode(&c.state.join("host/frames-gen1.jsonl"))),
    );

    // (d) Redacted evidence. The raw state of this case is then removed, so
    // what stays in the evidence directory is the redacted export only.
    let export = c.root.join("redacted");
    let mut sources = serde_json::Map::new();
    for (store, path) in &stores {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let digest =
            redact::export(path, &export.join(&name)).map_err(|error| error.to_string())?;
        sources.insert(
            (*store).to_owned(),
            json!({ "file": name, "rawSha256": digest }),
        );
    }
    r.observe("d_redacted_export_sources", Value::Object(sources));
    let leaked: usize = files(&export)
        .iter()
        .map(|file| {
            CANARIES
                .iter()
                .map(|(_, value)| occurrences(file, value))
                .sum::<usize>()
        })
        .sum();
    r.eq("d: canary strings in the redacted export", leaked, 0usize);
    let redacted_checkpoint =
        std::fs::read_to_string(export.join("checkpoint.jsonl")).unwrap_or_default();
    r.check("d: the redacted checkpoint still shows its schema, Rig's format and the tool-task identity", redacted_checkpoint.contains("rig-r1.checkpoint.v2") && redacted_checkpoint.contains("\"format\":7") && redacted_checkpoint.contains("tt-v2:"), redacted_checkpoint.len());
    std::fs::remove_dir_all(&c.state).map_err(|error| error.to_string())?;
    for file in files(&c.root) {
        let name = file
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name == "mission.json" || name.starts_with("run-") {
            std::fs::remove_file(&file).map_err(|error| error.to_string())?;
        }
    }
    let kept: usize = files(&c.root)
        .iter()
        .map(|file| {
            CANARIES
                .iter()
                .map(|(_, value)| occurrences(file, value))
                .sum::<usize>()
        })
        .sum();
    r.eq(
        "d: canary strings left anywhere in this case's evidence directory",
        kept,
        0usize,
    );

    r.limit("The bound is enforced by the driver on its own file. A larger run stops; nothing compacts, truncates or summarizes Rig's state, and Rig 0.47.2 offers no API to do so that was used here.");
    r.limit("The frozen bound cannot be raised for a blocked run without changing the frozen digest, which the checkpoint fingerprint then refuses. A stuck run needs an operator path this prototype does not have.");
    r.limit("Protection at rest is file mode 0600 in a 0700 directory. Nothing is encrypted. The Host stand-in's frame trace is a debugging aid of the prototype and holds every request and response in the clear.");
    r.limit("Redaction is default-deny on strings, applied when evidence is exported. It is not applied to what the driver and Host store while running: both need the content to resume and to replay.");
    Ok(())
}
