//! Experiments 1–4: completion, duplicate admission, conflicting payload,
//! crash before dispatch.

use serde_json::Value;

use super::{check_exit, check_writes, effects, one_write, provider_counts, two_writes};
use crate::kit::{Bins, Case, Report};

pub fn e01(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let case = Case::new(r, bins, "normal")?;
    case.init(&two_writes())?;
    let run = case.run("", "")?;
    check_exit(r, "run 1", &run, 0, "completed");
    r.eq("mission phase", &run.summary["phase"], "completed");
    r.eq("generation", &run.summary["generation"], 1);

    let fixture = check_writes(r, "after completion", &case, 2)?;
    let status = case.status()?;
    r.eq("ledger: effects", &status["effects"]["total"], 2);
    r.eq(
        "ledger: effects completed with a receipt",
        &status["effects"]["completed"],
        2,
    );
    // Each receipt names the digest of the line that is physically there.
    let receipt_lines: Vec<Value> = effects(&status)
        .iter()
        .map(|e| e["receipt"]["result"]["lineDigest"].clone())
        .collect();
    r.eq(
        "each receipt's line digest is a line of the fixture file",
        receipt_lines,
        &fixture["lineDigests"],
    );

    let (requests, per_id) = provider_counts(&case)?;
    r.eq("provider stub: requests received", requests, 3u64);
    r.eq(
        "provider stub: each model request id received once",
        per_id,
        vec![1u64, 1, 1],
    );
    r.eq(
        "ledger: logical model requests",
        &status["model"]["logicalRequests"],
        3,
    );
    r.eq(
        "ledger: physical model attempts",
        &status["model"]["physicalAttempts"],
        3,
    );
    r.eq(
        "ledger: answered model attempts",
        &status["model"]["answered"],
        3,
    );

    let done = &status["observations"][0];
    r.eq(
        "Rig: completion calls in the finished run",
        &done["modelCalls"],
        3,
    );
    r.eq(
        "driver: Transport::send calls",
        &done["transportSendsInThisProcess"],
        3,
    );
    r.eq(
        "Rig: usage input tokens (3 x 10)",
        &done["usage"]["inputTokens"],
        30,
    );
    r.eq(
        "Rig: usage output tokens (3 x 5)",
        &done["usage"]["outputTokens"],
        15,
    );
    r.eq(
        "Rig: final output",
        &done["output"],
        "done: two lines appended",
    );
    r.eq(
        "no driver process is left",
        case.live_drivers().len(),
        0usize,
    );
    let checkpoint = case.checkpoint().ok_or("no checkpoint")?;
    r.eq(
        "driver checkpoint status",
        &checkpoint.header["status"],
        "done",
    );
    r.observe("checkpointBytesAtDone", checkpoint.bytes);
    r.observe("ledgerRecords", case.ledger().len());
    r.observe("hostSeconds", run.seconds);

    // Running the Host again over a completed mission starts nothing.
    let again = case.run("", "")?;
    check_exit(r, "run 2 on the completed mission", &again, 0, "completed");
    r.eq(
        "run 2 started no driver",
        case.state.join("host/frames-gen2.jsonl").exists(),
        false,
    );
    check_writes(r, "after run 2", &case, 2)?;
    r.eq(
        "provider stub: requests after run 2",
        case.provider_requests()?,
        3u64,
    );
    r.limit("The effect is one append to a synthetic fixture file made by the Host stand-in itself, not a confined process and not Switchyard's execution path.");
    r.limit("The Host stand-in's ledger is a JSON Lines log, not Switchyard's SQLite ledger.");
    Ok(())
}

pub fn e02(r: &mut Report, bins: &Bins) -> Result<(), String> {
    // (a) The same effect request, twice.
    let a = Case::new(r, bins, "duplicate-effect")?;
    a.init(&one_write())?;
    let run = a.run("", "driver.duplicate_execution_request")?;
    check_exit(r, "a", &run, 0, "completed");
    let duplicate = a.driver_diag("duplicate_execution_request");
    r.eq(
        "a: the driver sent the identical request a second time",
        duplicate.len(),
        1usize,
    );
    let duplicate = duplicate.first().cloned().unwrap_or(Value::Null);
    r.eq(
        "a: the second request was answered, not refused",
        &duplicate["outcome"],
        "accepted",
    );
    r.eq(
        "a: the second answer is marked as a replay",
        &duplicate["replayed"],
        true,
    );
    r.eq(
        "a: the second receipt digest equals the first",
        &duplicate["sameReceipt"],
        true,
    );
    let answers: Vec<Value> = a
        .frames(1, "out")
        .into_iter()
        .filter(|frame| {
            frame["kind"] == "response"
                && frame["method"] == "execution.request"
                && !frame["result"].is_null()
        })
        .collect();
    r.eq(
        "a: the Host answered execution.request twice",
        answers.len(),
        2usize,
    );
    r.check(
        "a: both answers carry the same receipt, field for field",
        answers.len() == 2 && answers[0]["result"]["receipt"] == answers[1]["result"]["receipt"],
        answers
            .first()
            .map_or(Value::Null, |frame| frame["result"]["receipt"].clone()),
    );
    check_writes(r, "a", &a, 1)?;
    let status = a.status()?;
    r.eq("a: ledger effects", &status["effects"]["total"], 1);
    r.eq("a: ledger effect replays", &status["effects"]["replays"], 1);
    r.eq(
        "a: the executor was started once (effect_applying records)",
        a.records("effect_applying").len(),
        1usize,
    );

    // (b) The same submission, twice.
    let b = Case::new(r, bins, "duplicate-submit")?;
    b.init(&one_write())?;
    let run = b.run("host.duplicate_submit", "")?;
    check_exit(r, "b", &run, 0, "completed");
    let first = b
        .records("command_acked")
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    let second = b
        .host_diag("duplicate_submit")
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    r.eq(
        "b: the second submit was answered, not refused",
        second["outcome"]["Ok"].is_object(),
        true,
    );
    r.eq(
        "b: the second answer says it is a duplicate",
        &second["outcome"]["Ok"]["duplicate"],
        true,
    );
    r.eq(
        "b: the second receipt equals the first, field for field",
        &second["outcome"]["Ok"]["receipt"],
        &first["receipt"]["receipt"],
    );
    r.eq(
        "b: receipt digests are equal",
        &second["outcome"]["Ok"]["receiptDigest"],
        &first["receipt"]["receiptDigest"],
    );
    let submits = b
        .frames(1, "out")
        .into_iter()
        .filter(|frame| frame["method"] == "runtime.submit" && frame["kind"] == "request")
        .count();
    r.eq("b: runtime.submit was sent twice", submits, 2usize);
    r.eq(
        "b: one run: provider stub received each turn once",
        provider_counts(&b)?.1,
        vec![1u64, 1],
    );
    check_writes(r, "b", &b, 1)?;
    r.limit("A duplicate that arrives while the first copy is still applying waits for the same result in the Host (code path exists); that timing was not exercised.");
    Ok(())
}

pub fn e03(r: &mut Report, bins: &Bins) -> Result<(), String> {
    // (a) An effect identity reused with other arguments.
    let a = Case::new(r, bins, "conflicting-effect")?;
    a.init(&one_write())?;
    let run = a.run("", "driver.conflicting_execution_request")?;
    check_exit(r, "a", &run, 0, "completed");
    let conflict = a
        .driver_diag("conflicting_execution_request")
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    r.eq(
        "a: the reused identity with another payload was refused as",
        &conflict["outcome"],
        "operation_conflict",
    );
    let status = a.status()?;
    r.eq(
        "a: ledger counted the conflict",
        &status["effects"]["conflictsRejected"],
        1,
    );
    r.eq(
        "a: ledger effects (no second effect was created)",
        &status["effects"]["total"],
        1,
    );
    let fixture = check_writes(r, "a", &a, 1)?;
    let text = std::fs::read_to_string(a.state.join("fixture/target.log")).unwrap_or_default();
    r.eq(
        "a: the conflicting line is not in the fixture",
        text.contains("a different line under the same identity"),
        false,
    );
    r.eq(
        "a: the original receipt still names the one line there",
        &effects(&status)[0]["receipt"]["result"]["lineDigest"],
        &fixture["lineDigests"][0],
    );
    r.eq(
        "a: the executor was started once",
        a.records("effect_applying").len(),
        1usize,
    );

    // (b) A submit request id reused with other content.
    let b = Case::new(r, bins, "conflicting-submit")?;
    b.init(&one_write())?;
    let before = "Append the synthetic lines to the fixture log, then report.";
    let run = b.run("host.conflicting_submit", "")?;
    check_exit(r, "b", &run, 0, "completed");
    let outcome = b
        .host_diag("conflicting_submit")
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    r.eq(
        "b: the reused request id with other content was refused as",
        &outcome["outcome"]["Err"]["category"],
        "command_conflict",
    );
    r.eq(
        "b: the refusal is a rejection, not an uncertain admission",
        &outcome["outcome"]["Err"]["admission"],
        "rejected",
    );
    let checkpoint = b.checkpoint().ok_or("no checkpoint")?;
    let acked = b
        .records("command_acked")
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    r.eq(
        "b: the admitted submission is still the original one",
        &checkpoint.header["submission"]["payloadHash"],
        &acked["receipt"]["receipt"]["payloadHash"],
    );
    r.eq(
        "b: Rig's run still holds the original prompt",
        checkpoint.run_line.contains(before),
        true,
    );
    r.eq(
        "b: Rig's run does not hold the conflicting prompt",
        checkpoint
            .run_line
            .contains("a different prompt under the same request id"),
        false,
    );
    check_writes(r, "b", &b, 1)?;
    Ok(())
}

pub fn e04(r: &mut Report, bins: &Bins) -> Result<(), String> {
    // (a) The driver dies with its mapping persisted and nothing sent.
    let a = Case::new(r, bins, "driver-killed-before-dispatch")?;
    a.init(&one_write())?;
    let run = a.run("", "driver.tool.before_dispatch=kill")?;
    check_exit(r, "a run 1", &run, 12, "driver lost");
    r.eq(
        "a: the driver reached the point and was SIGKILLed there",
        a.marker("driver.tool.before_dispatch"),
        true,
    );
    let exited = a
        .host_diag("driver_exited")
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    r.eq(
        "a: the Host reaped a driver killed by signal 9",
        exited["status"]
            .as_str()
            .unwrap_or_default()
            .contains("signal: 9"),
        true,
    );
    let checkpoint = a.checkpoint().ok_or("no checkpoint")?;
    let task = checkpoint.header["toolTasks"]["1:0"].clone();
    r.eq(
        "a: the tool-task mapping is in the checkpoint, pending",
        &task["state"],
        "pending",
    );
    r.eq(
        "a: the Host has no effect record (nothing was requested)",
        a.records("effect_mapped").len(),
        0usize,
    );
    r.eq(
        "a: execution.request frames sent in generation 1",
        count_requests(&a, 1, "execution.request"),
        0usize,
    );
    check_writes(r, "a after the crash", &a, 0)?;
    let run = a.run("", "")?;
    check_exit(r, "a run 2", &run, 0, "completed");
    r.eq("a: generation after restart", &run.summary["generation"], 2);
    let status = a.status()?;
    r.eq(
        "a: the effect was requested under the identity persisted before the crash",
        &effects(&status)[0]["toolTaskId"],
        &task["toolTaskId"],
    );
    r.eq(
        "a: the effect was mapped in generation 2",
        &effects(&status)[0]["mappedGeneration"],
        2,
    );
    check_writes(r, "a after restart", &a, 1)?;
    r.eq(
        "a: turn 1 was not asked of the model again",
        provider_counts(&a)?.1,
        vec![1u64, 1],
    );

    // (b) The Host dies with the mapping in its ledger and the executor not started.
    let b = Case::new(r, bins, "host-killed-after-mapping")?;
    b.init(&one_write())?;
    let run = b.run("host.effect.after_mapped=kill", "")?;
    r.eq("b run 1: the Host was killed by SIGKILL", run.code, -9);
    r.eq(
        "b: the Host reached the point",
        b.marker("host.effect.after_mapped"),
        true,
    );
    r.eq(
        "b: the orphaned driver exited by itself",
        run.orphans_killed,
        0u64,
    );
    let status = b.status()?;
    r.eq(
        "b: the ledger holds the mapping",
        &effects(&status)[0]["state"],
        "mapped",
    );
    r.eq(
        "b: the executor was never started (effect_applying records)",
        b.records("effect_applying").len(),
        0usize,
    );
    let operation = effects(&status)[0]["operationId"].clone();
    check_writes(r, "b after the crash", &b, 0)?;
    let run = b.run("", "")?;
    check_exit(r, "b run 2", &run, 0, "completed");
    let status = b.status()?;
    r.eq(
        "b: a mapped effect is not treated as uncertain on recovery",
        b.records("effect_uncertain").len(),
        0usize,
    );
    r.eq(
        "b: still one effect, the same operation id",
        &effects(&status)[0]["operationId"],
        &operation,
    );
    r.eq("b: ledger effects", &status["effects"]["total"], 1);
    r.eq("b: mapped once", b.records("effect_mapped").len(), 1usize);
    r.eq(
        "b: applied once",
        b.records("effect_applying").len(),
        1usize,
    );
    r.eq(
        "b: mapped in generation 1",
        &effects(&status)[0]["mappedGeneration"],
        1,
    );
    r.eq(
        "b: applied in generation 2",
        &effects(&status)[0]["receipt"]["appliedGeneration"],
        2,
    );
    let fixture = check_writes(r, "b after restart", &b, 1)?;
    r.eq(
        "b: the one line is under the original operation id",
        fixture["writesByKey"][operation.as_str().unwrap_or_default()].clone(),
        1,
    );
    r.limit("`mapped` is safe to dispatch after a crash only because this Host records a separate `applying` record immediately before it starts the executor. Switchyard's journal has `prepared`, which it treats as uncertain; `mapped` here is the state before that.");
    Ok(())
}

/// Requests of `method` the driver sent in `generation`.
pub fn count_requests(case: &Case, generation: u64, method: &str) -> usize {
    case.frames(generation, "in")
        .iter()
        .filter(|frame| frame["kind"] == "request" && frame["method"] == method)
        .count()
}
