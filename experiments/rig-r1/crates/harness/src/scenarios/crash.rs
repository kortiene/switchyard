//! Experiments 5–9: the crash proof, stale generations and unknown outcomes.

use serde_json::{Value, json};

use super::core::count_requests;
use super::{check_exit, check_writes, effect, effects, one_write, provider_counts, two_writes};
use crate::kit::{Bins, Case, Report, Run};

/// The fault that commits the receipt and kills the driver before replying.
const COMMIT_THEN_KILL_DRIVER: &str = "host.effect.after_receipt_commit.kill_driver";

/// Generation 1 of the crash every experiment here starts from: the Host
/// has written the fixture line and committed the receipt for the first
/// tool call; the driver is SIGKILLed before the reply is sent.
fn crashed(r: &Report, bins: &Bins, name: &str) -> Result<(Case, Run), String> {
    let case = Case::new(r, bins, name)?;
    case.init(&two_writes())?;
    let run = case.run(COMMIT_THEN_KILL_DRIVER, "")?;
    Ok((case, run))
}

pub fn e05(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let (case, run) = crashed(r, bins, "commit-then-driver-killed")?;
    check_exit(r, "run 1", &run, 12, "driver lost");
    r.eq(
        "the Host reached the point after its receipt commit",
        case.marker(COMMIT_THEN_KILL_DRIVER),
        true,
    );
    let exited = case
        .host_diag("driver_exited")
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    r.eq(
        "the driver process was killed by signal 9",
        exited["status"]
            .as_str()
            .unwrap_or_default()
            .contains("signal: 9"),
        true,
    );

    // Host side: the write happened and its receipt is durable.
    let status = case.status()?;
    let effect = effects(&status).into_iter().next().unwrap_or(Value::Null);
    r.eq(
        "Host ledger: the effect is completed",
        &effect["state"],
        "completed",
    );
    r.eq(
        "Host ledger: the receipt was applied in generation 1",
        &effect["receipt"]["appliedGeneration"],
        1,
    );
    check_writes(r, "after the crash", &case, 1)?;

    // Driver side: it never learned.
    let replies = case
        .frames(1, "out")
        .into_iter()
        .filter(|frame| frame["kind"] == "response" && frame["method"] == "execution.request")
        .count();
    r.eq(
        "the Host sent no reply to execution.request before the kill",
        replies,
        0usize,
    );
    r.eq(
        "the driver recorded no receipt (its diagnostics)",
        case.driver_diag("effect_receipt").len(),
        0usize,
    );
    let checkpoint = case.checkpoint().ok_or("no checkpoint")?;
    r.eq(
        "driver checkpoint: the tool task is still pending",
        &checkpoint.header["toolTasks"]["1:0"]["state"],
        "pending",
    );
    r.eq(
        "driver checkpoint: no receipt digest",
        &checkpoint.header["toolTasks"]["1:0"]["receipts"],
        json!({}),
    );
    r.eq(
        "driver checkpoint: same identity the Host recorded",
        &checkpoint.header["toolTasks"]["1:0"]["toolTaskId"],
        &effect["toolTaskId"],
    );
    r.eq("the mission is not terminal", &status["phase"], "running");
    r.observe("ledgerRecordsAtCrash", case.ledger().len());
    r.observe("receiptDigestGeneration1", &effect["receiptDigest"]);

    // The restart ends the mission with nothing lost and nothing doubled.
    let run = case.run("", "")?;
    check_exit(r, "run 2", &run, 0, "completed");
    r.eq("run 2 is generation 2", &run.summary["generation"], 2);
    check_writes(r, "after restart", &case, 2)?;
    r.eq(
        "each model turn reached the provider stub once",
        provider_counts(&case)?.1,
        vec![1u64, 1, 1],
    );
    r.limit("The kill is of the driver process. The Host survives and commits; experiment 9 kills the Host itself around the write.");
    Ok(())
}

pub fn e06(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let (case, run) = crashed(r, bins, "restart-from-checkpoint")?;
    check_exit(r, "run 1", &run, 12, "driver lost");
    let left = case.checkpoint().ok_or("no checkpoint")?;
    let first_pid = case
        .records("session_opened")
        .into_iter()
        .next()
        .unwrap_or(Value::Null)["driverPid"]
        .clone();
    let first_task = first_request(&case, 1, "execution.request")["params"]["toolTaskId"].clone();
    r.eq(
        "checkpoint left by generation 1: last generation",
        &left.header["lastGeneration"],
        1,
    );
    r.observe(
        "checkpointLeftByGeneration1",
        json!({ "digest": left.digest, "bytes": left.bytes, "seq": left.header["seq"] }),
    );

    let run = case.run("", "")?;
    check_exit(r, "run 2", &run, 0, "completed");
    let read = case
        .driver_diag("checkpoint_read")
        .into_iter()
        .find(|record| record["generation"] == 0 && record["offeredGeneration"] == 2)
        .unwrap_or(Value::Null);
    r.eq(
        "generation 2 read the exact file generation 1 left (sha256 of the file)",
        &read["fileDigest"],
        left.digest.as_str(),
    );
    r.eq(
        "the file it read was last opened by generation 1",
        &read["lastGeneration"],
        1,
    );
    let opened = case
        .records("session_opened")
        .into_iter()
        .find(|record| record["generation"] == 2)
        .unwrap_or(Value::Null);
    r.eq(
        "the session was resumed, not created",
        &opened["created"],
        false,
    );
    r.check(
        "generation 2 is another driver process",
        opened["driverPid"] != first_pid && !opened["driverPid"].is_null(),
        json!({ "generation1": first_pid, "generation2": opened["driverPid"] }),
    );

    // Rig resumed inside the run: it re-issued the step it was on.
    let resumed = case
        .driver_diag("checkpoint_saved")
        .into_iter()
        .find(|record| record["generation"] == 2 && record["step"] == "open")
        .unwrap_or(Value::Null);
    r.eq(
        "Rig's deserialized run already holds one completion call",
        &resumed["modelCalls"],
        1,
    );
    r.eq("Rig's deserialized run is on turn 1", &resumed["turn"], 1);
    r.eq(
        "first request of generation 2 is the same tool call",
        &first_request(&case, 2, "execution.request")["params"]["toolTaskId"],
        &first_task,
    );
    let turns: Vec<Value> = case
        .frames(2, "in")
        .iter()
        .filter(|frame| frame["kind"] == "request" && frame["method"] == "model.request")
        .map(|frame| frame["params"]["turn"].clone())
        .collect();
    r.eq(
        "model turns requested in generation 2 (turn 1 is not repeated)",
        turns,
        vec![json!(2), json!(3)],
    );
    let status = case.status()?;
    r.eq(
        "no model request was replayed from the ledger",
        &status["model"]["replays"],
        0,
    );
    r.eq(
        "each model turn reached the provider stub once",
        provider_counts(&case)?.1,
        vec![1u64, 1, 1],
    );
    let after = case.checkpoint().ok_or("no checkpoint")?;
    r.eq(
        "checkpoint now fenced at generation 2",
        &after.header["lastGeneration"],
        2,
    );
    r.eq("run finished", &after.header["status"], "done");
    check_writes(r, "after restart", &case, 2)?;
    r.observe(
        "answerToTheCheckpointQuestion",
        "Rig 0.47.2's AgentRun was restored by serde from the bytes the dead process stored; no model turn was re-run to rebuild it.",
    );
    r.limit("Same Rig version on both sides of the restart. Resuming across Rig versions was not tested here; experiment 12 shows a different format number is refused.");
    Ok(())
}

pub fn e07(r: &mut Report, bins: &Bins) -> Result<(), String> {
    // (a) The driver never received the receipt.
    let (a, run) = crashed(r, bins, "receipt-not-delivered")?;
    check_exit(r, "a run 1", &run, 12, "driver lost");
    let original = a
        .records("effect_completed")
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    let operation = original["operationId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let run = a.run("", "")?;
    check_exit(r, "a run 2", &run, 0, "completed");
    let fixture = check_writes(r, "a", &a, 2)?;
    r.eq(
        "a: lines in the fixture under the crashed operation id (independent counter)",
        &fixture["writesByKey"][operation.as_str()],
        1,
    );
    let recovered = a
        .driver_diag("effect_receipt")
        .into_iter()
        .find(|record| record["generation"] == 2)
        .unwrap_or(Value::Null);
    r.eq(
        "a: generation 2 asked for the same operation",
        &recovered["operationId"],
        operation.as_str(),
    );
    r.eq(
        "a: the receipt digest the driver got in generation 2 is the one committed in generation 1",
        &recovered["receiptDigest"],
        &original["receiptDigest"],
    );
    r.eq(
        "a: it was answered as a replay",
        &recovered["replayed"],
        true,
    );
    let reply = case_reply(&a, 2);
    r.eq(
        "a: the receipt delivered in generation 2 equals the committed one, field for field",
        &reply["result"]["receipt"],
        &original["receipt"],
    );
    r.eq(
        "a: it is the generation-1 receipt, not a new one",
        &reply["result"]["receipt"]["appliedGeneration"],
        1,
    );
    r.eq(
        "a: the receipt names the digest of the line physically in the fixture",
        &original["receipt"]["result"]["lineDigest"],
        &fixture["lineDigests"][0],
    );
    let applying = a
        .records("effect_applying")
        .iter()
        .filter(|body| body["operationId"] == operation.as_str())
        .count();
    r.eq(
        "a: the executor was started once for that operation",
        applying,
        1usize,
    );
    r.eq(
        "a: the Host recorded one replay",
        a.records("effect_replayed").len(),
        1usize,
    );
    let checkpoint = a.checkpoint().ok_or("no checkpoint")?;
    r.eq(
        "a: the driver checkpoint now holds the original receipt digest",
        &checkpoint.header["toolTasks"]["1:0"]["receipts"]["append"],
        &original["receiptDigest"],
    );

    // (b) The driver received the receipt and died before persisting it.
    let b = Case::new(r, bins, "receipt-delivered-not-persisted")?;
    b.init(&two_writes())?;
    let run = b.run("", "driver.tool.after_receipt=kill")?;
    check_exit(r, "b run 1", &run, 12, "driver lost");
    r.eq(
        "b: the driver was SIGKILLed holding the receipt",
        b.marker("driver.tool.after_receipt"),
        true,
    );
    let original = b
        .records("effect_completed")
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    r.eq(
        "b: the checkpoint the dead driver left does not hold it",
        &b.checkpoint().ok_or("no checkpoint")?.header["toolTasks"]["1:0"]["state"],
        "pending",
    );
    let run = b.run("", "")?;
    check_exit(r, "b run 2", &run, 0, "completed");
    let fixture = check_writes(r, "b", &b, 2)?;
    r.eq(
        "b: lines under the crashed operation id (independent counter)",
        &fixture["writesByKey"][original["operationId"].as_str().unwrap_or_default()],
        1,
    );
    r.eq(
        "b: the receipt delivered again is the committed one",
        &case_reply(&b, 2)["result"]["receipt"],
        &original["receipt"],
    );

    // Control: the counter is able to see a duplicate.
    let planted = a.root.join("fixture-with-planted-duplicate.log");
    let text = std::fs::read_to_string(a.state.join("fixture/target.log"))
        .map_err(|error| error.to_string())?;
    let first = text.lines().next().unwrap_or_default();
    std::fs::write(&planted, format!("{text}{first}\n")).map_err(|error| error.to_string())?;
    let (code, count) = a.verify_file(&planted, &["--expect-lines", "2"])?;
    r.eq(
        "control: the verifier exits 1 on a copy with one planted duplicate line",
        code,
        1,
    );
    r.eq(
        "control: it counts 3 physical lines",
        &count["physicalWrites"],
        3,
    );
    r.eq(
        "control: it counts 2 under the duplicated operation id",
        &count["writesByKey"][operation.as_str()],
        2,
    );
    // The duplicate alone, with no line count given, fails the verifier.
    let (code, alone) = a.verify_file(&planted, &[])?;
    r.eq(
        "control: the verifier exits 1 on the duplicated operation id alone (no expected line count given)",
        code,
        1,
    );
    r.eq(
        "control: it names the duplicated operation id and reports not ok",
        json!([alone["duplicatedKeys"], alone["ok"]]),
        json!([[operation.as_str()], false]),
    );
    let (code, _) = a.verify_file(&planted, &["--allow-duplicates"])?;
    r.eq(
        "control: only the explicit --allow-duplicates makes it exit 0 on that file",
        code,
        0,
    );
    let (code, real) = a.verify_file(&a.state.join("fixture/target.log"), &[])?;
    r.eq(
        "control: the real fixture passes the same verifier",
        json!([code, real["ok"]]),
        json!([0, true]),
    );

    r.limit("Exactly one write is shown for these kill points: the driver killed after the Host's receipt commit, and the driver killed after it received the receipt. It is not a general exactly-once guarantee: when the Host itself dies between starting the write and committing the receipt, the outcome is unknown (experiment 9).");
    r.limit("The fixture is an append-only file written by the Host stand-in in one write call followed by fsync. A real effect behind a confined process is not exercised.");
    r.limit("Durability was tested against SIGKILL of a process, not against power loss or a torn disk write.");
    Ok(())
}

/// The Host's reply to the first execution.request of `generation`.
fn case_reply(case: &Case, generation: u64) -> Value {
    case.frames(generation, "out")
        .into_iter()
        .find(|frame| frame["kind"] == "response" && frame["method"] == "execution.request")
        .unwrap_or(Value::Null)
}

fn first_request(case: &Case, generation: u64, method: &str) -> Value {
    case.frames(generation, "in")
        .into_iter()
        .find(|frame| frame["kind"] == "request" && frame["method"] == method)
        .unwrap_or(Value::Null)
}

pub fn e08(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let (case, run) = crashed(r, bins, "stale-frames")?;
    check_exit(r, "run 1", &run, 12, "driver lost");
    // Everything the generation-1 driver ever sent, byte for byte, plus two
    // events it never got to send: a completion and a settled stop claimed
    // under the old generation's binding.
    let mut stale = case.frame_lines(1, "in");
    for (method, params) in [
        (
            "run.completed",
            json!({ "output": "a completion claimed by generation 1", "modelCalls": 3 }),
        ),
        (
            "abort.settled",
            json!({ "commandId": "c-cancel-1", "runStatus": "cancelled" }),
        ),
    ] {
        let frame = json!({
            "protocol": 0, "kind": "event", "id": format!("driver:old-{method}"), "method": method,
            "binding": case.binding(1), "params": params,
        });
        stale.push(frame.to_string());
    }
    let stale_file = case.root.join("generation-1-driver-frames.jsonl");
    std::fs::write(&stale_file, stale.join("\n") + "\n").map_err(|error| error.to_string())?;
    let parsed: Vec<Value> = stale
        .iter()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let kinds = |kind: &str| parsed.iter().filter(|frame| frame["kind"] == kind).count();
    r.observe("generation1FramesReplayed", json!({ "requests": kinds("request"), "events": kinds("event"), "results": kinds("response") }));
    r.check(
        "the replay holds requests, results and events",
        kinds("request") >= 2 && kinds("response") >= 4 && kinds("event") == 2,
        stale.len(),
    );

    let run = case.run(
        "host.send_stale_frames",
        &format!("driver.inject_frames={}", stale_file.display()),
    )?;
    check_exit(r, "run 2", &run, 0, "completed");

    // Driver -> Host: old-generation frames.
    let injected = case.driver_diag("injected_frame");
    r.eq(
        "every generation-1 frame was replayed into generation 2",
        injected.len(),
        stale.len(),
    );
    let requests: Vec<&Value> = injected
        .iter()
        .filter(|record| record["frameKind"] == "request")
        .collect();
    r.check(
        "every replayed request was refused with stale_generation",
        !requests.is_empty()
            && requests
                .iter()
                .all(|record| record["outcome"] == "stale_generation"),
        requests
            .iter()
            .map(|record| json!([record["method"], record["outcome"]]))
            .collect::<Vec<_>>(),
    );
    let rejected: Vec<Value> = case
        .host_diag("frame_rejected")
        .into_iter()
        .filter(|record| record["generation"] == 2)
        .collect();
    r.eq(
        "the Host rejected every replayed frame (requests, events and results)",
        rejected.len(),
        stale.len(),
    );
    let unbound = rejected
        .iter()
        .filter(|record| record["offeredBinding"].is_null())
        .count();
    r.check(
        "bound frames were refused as stale_generation; the unbound hello result as binding_mismatch",
        rejected.iter().all(|record| {
            let expected = if record["offeredBinding"].is_null() { "binding_mismatch" } else { "stale_generation" };
            record["category"] == expected
        }) && unbound == 1,
        rejected.iter().map(|record| json!([record["frameKind"], record["method"], record["category"]])).collect::<Vec<_>>(),
    );
    let same = |key: &str| rejected.windows(2).all(|pair| pair[0][key] == pair[1][key]);
    r.check(
        "the Host's ledger head and folded state did not change across the whole replay",
        same("ledgerSeq") && same("ledgerHead") && same("stateDigest"),
        rejected.first().map_or(Value::Null, |record| json!({ "ledgerSeq": record["ledgerSeq"], "stateDigest": record["stateDigest"] })),
    );
    r.eq(
        "no effect was replayed for a stale request (the one replay is generation 2's own)",
        case.records("effect_replayed").len(),
        1usize,
    );
    let observations = case.records("observation");
    r.check(
        "the completion claimed by generation 1 was not recorded; the one observation is generation 2's own",
        observations.len() == 1 && observations[0]["generation"] == 2 && observations[0]["output"] == "done: two lines appended",
        observations.iter().map(|o| json!([o["kind"], o["generation"]])).collect::<Vec<_>>(),
    );
    r.eq(
        "the settled stop claimed by generation 1 was not recorded",
        case.records("abort_settled").len(),
        0usize,
    );
    r.eq(
        "no model request was replayed for a stale request",
        case.status()?["model"]["replays"].clone(),
        0,
    );

    // Host -> driver: stale generation and wrong session on every method.
    let probe = case
        .host_diag("stale_probe")
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    let probes = probe["probes"].as_array().cloned().unwrap_or_default();
    r.eq(
        "the Host probed the driver on six methods with two wrong bindings",
        probes.len(),
        12usize,
    );
    r.check(
        "the driver refused every probe: stale_generation for the old generation, binding_mismatch for another session",
        probes.iter().all(|probe| {
            let expected = if probe["probe"] == "stale_generation" { "stale_generation" } else { "binding_mismatch" };
            probe["accepted"] == false && probe["category"] == expected
        }),
        &probe["probes"],
    );
    r.eq(
        "the driver's inspected state was identical before and after the probes",
        &probe["driverStateUnchanged"],
        true,
    );
    let refused = case.driver_diag("frame_rejected");
    r.check(
        "the driver's checkpoint sequence did not move across the probes",
        refused.len() == 12
            && refused
                .windows(2)
                .all(|pair| pair[0]["checkpointSeq"] == pair[1]["checkpointSeq"]),
        refused
            .first()
            .map_or(Value::Null, |record| record["checkpointSeq"].clone()),
    );
    check_writes(r, "after generation 2", &case, 2)?;

    // On disk: once generation 2 owns the checkpoint, older or equal
    // generations cannot open it, even as a fresh process.
    let (frozen, digest) = case.frozen();
    let before = case.checkpoint_digest();
    for generation in [1u64, 2] {
        let mut driver = case.direct_driver("")?;
        driver.call("runtime.hello", None, json!({}))?;
        let params = json!({ "requireExisting": true, "frozen": frozen, "frozenDigest": digest });
        let response = driver.call("runtime.open", Some(&case.binding(generation)), params)?;
        r.eq(
            &format!("a new driver process opening as generation {generation} is refused"),
            &response["error"]["category"],
            "stale_generation",
        );
        driver.close()?;
    }
    r.eq(
        "the refused opens left the checkpoint file byte-identical",
        case.checkpoint_digest(),
        before,
    );
    r.limit("A stale result sent by the Host to the driver is fenced by the same binding check in the driver, but no experiment sends one.");
    r.limit("The driver talks to the Host over its own stdio pipe, so a superseded driver process has no channel to a newer Host. The replay above stands in for it: the same bytes, sent on the live channel.");
    Ok(())
}

pub fn e09(r: &mut Report, bins: &Bins) -> Result<(), String> {
    for (label, name, point, written) in [
        (
            "a",
            "host-killed-before-write",
            "host.effect.after_applying",
            0u64,
        ),
        (
            "b",
            "host-killed-after-write",
            "host.effect.after_apply",
            1u64,
        ),
    ] {
        let case = Case::new(r, bins, name)?;
        case.init(&one_write())?;
        let run = case.run(&format!("{point}=kill"), "")?;
        r.eq(
            &format!("{label} run 1: the Host was killed by SIGKILL at {point}"),
            run.code,
            -9,
        );
        r.eq(
            &format!("{label}: the Host reached the point"),
            case.marker(point),
            true,
        );
        r.eq(
            &format!("{label}: the orphaned driver exited by itself"),
            run.orphans_killed,
            0u64,
        );
        r.eq(
            &format!("{label}: the ledger's last word on the effect is `applying`"),
            &effect(&case.status()?, 0)["state"],
            "applying",
        );
        check_writes(
            r,
            &format!("{label} at the crash (what truly happened)"),
            &case,
            written,
        )?;

        // Recovery: the Host cannot tell which of the two cases it is in.
        let run = case.run("", "")?;
        check_exit(r, &format!("{label} run 2"), &run, 10, "needs attention");
        let status = case.status()?;
        r.eq(
            &format!("{label}: recovery marked the effect uncertain"),
            &effect(&status, 0)["state"],
            "uncertain",
        );
        r.eq(
            &format!("{label}: the mission is blocked"),
            &status["phase"],
            "needs_attention",
        );
        r.eq(
            &format!("{label}: because of"),
            &status["phaseReason"],
            "execution_uncertain",
        );
        r.eq(
            &format!(
                "{label}: the run was not continued (runtime.continue frames in generation 2)"
            ),
            count_out(&case, 2, "runtime.continue"),
            0usize,
        );
        r.eq(
            &format!("{label}: the executor was not started again"),
            case.records("effect_applying").len(),
            1usize,
        );
        check_writes(r, &format!("{label} after recovery"), &case, written)?;

        // An operator-forced resume: the same request comes back.
        let run = case.run("host.resume_when_blocked", "")?;
        check_exit(
            r,
            &format!("{label} run 3 (forced resume)"),
            &run,
            10,
            "needs attention",
        );
        r.eq(
            &format!("{label}: the driver asked for the same effect again"),
            count_requests(&case, 3, "execution.request"),
            1usize,
        );
        let refused = case
            .driver_diag("effect_refused")
            .into_iter()
            .find(|record| record["generation"] == 3)
            .unwrap_or(Value::Null);
        r.eq(
            &format!("{label}: the Host answered execution_uncertain"),
            &refused["category"],
            "execution_uncertain",
        );
        r.eq(
            &format!("{label}: as an uncertain admission, not a rejection"),
            &refused["admission"],
            "uncertain",
        );
        r.eq(
            &format!("{label}: the driver did not ask a second time"),
            case.driver_diag("effect_refused")
                .iter()
                .filter(|record| record["generation"] == 3)
                .count(),
            1usize,
        );
        let blocked = case
            .records("observation")
            .into_iter()
            .find(|record| record["kind"] == "run_blocked")
            .unwrap_or(Value::Null);
        r.eq(
            &format!("{label}: the run reported itself blocked with"),
            &blocked["category"],
            "execution_uncertain",
        );
        r.eq(
            &format!("{label}: the executor was still started only once"),
            case.records("effect_applying").len(),
            1usize,
        );
        r.eq(
            &format!("{label}: no further model request was made"),
            case.provider_requests()?,
            1u64,
        );
        check_writes(
            r,
            &format!("{label} after the forced resume"),
            &case,
            written,
        )?;
        r.observe(
            &format!("{label}_truth_vs_ledger"),
            json!({ "physicalWrites": written, "ledgerState": "uncertain" }),
        );
    }
    r.limit("The Host stand-in has no way to inspect the target. Both cases end `uncertain` although one wrote and one did not; resolving them needs an inspect of the effect's target (the contract's Known/Absent/Unknown), which this prototype does not implement.");
    r.limit("`host.resume_when_blocked` is a test-only override standing in for an operator decision; the product has no such switch.");
    Ok(())
}

fn count_out(case: &Case, generation: u64, method: &str) -> usize {
    case.frames(generation, "out")
        .iter()
        .filter(|frame| frame["kind"] == "request" && frame["method"] == method)
        .count()
}
