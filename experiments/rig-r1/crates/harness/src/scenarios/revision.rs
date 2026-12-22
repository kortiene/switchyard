//! Experiments r19 to r30: what revision 2 added after the independent
//! review. Each one is built to fail: for each, a planted fault in the Host
//! or the driver that makes it fail is recorded with the evidence.

use std::path::Path;
use std::time::Duration;

use rig_r1_common::canon::{bytes_hash, payload_hash};
use serde_json::{Value, json};

use super::{
    check_exit, check_writes, effect, effects, mission, one_write, provider_counts, text,
    two_writes,
};
use crate::kit::{Bins, Build, Case, Report, wait_until};

const REQUEST: &str = "a-1:c-submit-1";

// ----- identities, derived here by hand ------------------------------------

/// The hex of SHA-256 over the JSON array of these strings, written out
/// without the prototype's own canonical encoder. The strings used here
/// need no escaping.
fn array_hash(items: &[&str]) -> String {
    let quoted: Vec<String> = items.iter().map(|item| format!("\"{item}\"")).collect();
    let text = format!("[{}]", quoted.join(","));
    bytes_hash(text.as_bytes())
        .trim_start_matches("sha256:")
        .to_owned()
}

fn tool_task_by_hand(session: &str, request: &str, turn: u64, slot: u64) -> String {
    format!(
        "tt-v2:{}",
        array_hash(&[
            "rig-r1.tool-task.v2",
            session,
            request,
            &turn.to_string(),
            &slot.to_string()
        ])
    )
}

fn operation_by_hand(attempt: &str, session: &str, tool_task: &str, effect_key: &str) -> String {
    format!(
        "op-v1:{}",
        array_hash(&[
            "switchyard.exec.v1",
            attempt,
            session,
            tool_task,
            effect_key
        ])
    )
}

/// One model turn with several calls of the fixture tool. A `None` call id
/// is a provider that sent none.
pub(super) fn calls(list: &[(Option<&str>, &str)]) -> Value {
    let calls: Vec<Value> = list
        .iter()
        .map(|(id, line)| json!({ "callId": id, "name": "fixture_append", "arguments": { "line": line } }))
        .collect();
    json!({ "toolCalls": calls })
}

/// The lines of the fixture file, as the Host wrote them.
pub(super) fn fixture_lines(case: &Case) -> Vec<Value> {
    std::fs::read_to_string(case.state.join("fixture/target.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

pub(super) fn pluck(list: &[Value], key: &str) -> Value {
    json!(
        list.iter()
            .map(|item| item[key].clone())
            .collect::<Vec<_>>()
    )
}

pub(super) fn phase(status: &Value) -> Value {
    json!([status["phase"], status["phaseReason"]])
}

pub(super) fn never_completed(case: &Case) -> bool {
    case.records("phase")
        .iter()
        .all(|record| record["phase"] != "completed")
}

fn count_in(case: &Case, generation: u64, direction: &str, method: &str) -> usize {
    case.frames(generation, direction)
        .iter()
        .filter(|frame| frame["method"] == method)
        .count()
}

// ----- r19 -------------------------------------------------------------------

pub fn r19(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let lines = ["first of three", "second of three", "third of three"];
    let three = |session: &str| {
        let mut m = mission(vec![
            calls(&[
                (Some("call-a"), lines[0]),
                (None, lines[1]),
                (Some("call-a"), lines[2]),
            ]),
            text("done: three lines appended"),
        ]);
        m["sessionId"] = json!(session);
        m
    };
    let expected = |session: &str| -> (Vec<String>, Vec<String>) {
        let tasks: Vec<String> = (0..3)
            .map(|slot| tool_task_by_hand(session, REQUEST, 1, slot))
            .collect();
        let operations = tasks
            .iter()
            .map(|task| operation_by_hand("a-1", session, task, "append"))
            .collect();
        (tasks, operations)
    };
    let (tasks, operations) = expected("s-1");
    let wrote = |r: &mut Report, label: &str, case: &Case, operations: &[String]| {
        let written = fixture_lines(case);
        for (slot, line) in lines.iter().enumerate() {
            let found = written
                .iter()
                .find(|entry| entry["operationId"] == operations[slot].as_str())
                .map_or(Value::Null, |entry| entry["line"].clone());
            r.eq(
                &format!("{label}: the operation of slot {slot} wrote the line of the call at slot {slot} of the recorded response"),
                found,
                *line,
            );
        }
    };
    let rig_ids = |case: &Case| -> Vec<String> {
        case.driver_diag("tool_call_bound")
            .iter()
            .map(|bound| bound["rigCallId"].as_str().unwrap_or_default().to_owned())
            .collect()
    };

    // (a) One turn, three calls: a provider id, no id, the same id again.
    let a = Case::new(r, bins, "three-calls-one-turn")?;
    a.init(&three("s-1"))?;
    let run = a.run("", "")?;
    check_exit(r, "a", &run, 0, "completed");
    let status = a.status()?;
    let listed = effects(&status);
    r.eq("a: three effects", listed.len(), 3usize);
    r.eq(
        "a: the tool-task ids are the ones derived by hand from session, request, turn and slot",
        pluck(&listed, "toolTaskId"),
        json!(tasks),
    );
    r.eq(
        "a: the operation ids are the ones derived by hand from attempt, session, tool task and effect key",
        pluck(&listed, "operationId"),
        json!(operations),
    );
    r.eq(
        "a: the Host recorded each effect at its position (turn, slot)",
        json!(
            listed
                .iter()
                .map(|e| json!([e["turn"], e["slot"]]))
                .collect::<Vec<_>>()
        ),
        json!([[1, 0], [1, 1], [1, 2]]),
    );
    wrote(r, "a", &a, &operations);
    let bound = a.driver_diag("tool_call_bound");
    r.eq(
        "a: Rig yielded the calls in response order (yield index = slot)",
        json!(
            bound
                .iter()
                .map(|b| json!([b["yieldIndex"], b["slot"]]))
                .collect::<Vec<_>>()
        ),
        json!([[0, 0], [1, 1], [2, 2]]),
    );
    let minted_a = rig_ids(&a);
    r.check(
        "a: Rig kept the provider's id on the first call and minted an id for the missing and for the repeated one",
        minted_a.len() == 3
            && minted_a[0] == "call-a"
            && minted_a[1..].iter().all(|id| id.len() == 36 && id != "call-a"),
        json!(minted_a.iter().map(String::len).collect::<Vec<_>>()),
    );
    let ledger_text = std::fs::read_to_string(a.ledger_path()).unwrap_or_default();
    let header_text = a.checkpoint().ok_or("no checkpoint")?.header.to_string();
    r.check(
        "a: no id Rig minted is in the Host's ledger or in the driver's envelope",
        minted_a.len() == 3
            && minted_a[1..]
                .iter()
                .all(|id| !ledger_text.contains(id) && !header_text.contains(id)),
        minted_a.len(),
    );
    check_writes(r, "a", &a, 3)?;

    // (b) Restart with the first call answered: Rig yields only the two
    //     unanswered calls. They must land on slots 1 and 2.
    let b = Case::new(r, bins, "restart-with-one-call-answered")?;
    b.init(&three("s-1"))?;
    let run = b.run("host.effect.after_mapped=kill@2", "")?;
    r.eq(
        "b run 1: the Host was SIGKILLed after it mapped the second effect",
        run.code,
        -9,
    );
    check_writes(r, "b after the kill", &b, 1)?;
    let left = b.checkpoint().ok_or("no checkpoint")?.header["toolTasks"].clone();
    r.eq(
        "b: the checkpoint the driver left has the first call answered and two pending",
        json!([
            left["1:0"]["state"],
            left["1:1"]["state"],
            left["1:2"]["state"]
        ]),
        json!(["answered", "pending", "pending"]),
    );
    let run = b.run("", "")?;
    check_exit(r, "b run 2", &run, 0, "completed");
    let bound: Vec<Value> = b
        .driver_diag("tool_call_bound")
        .into_iter()
        .filter(|record| record["generation"] == 2)
        .collect();
    r.eq(
        "b: after the restart Rig yields two calls and they bind to slots 1 and 2",
        json!(
            bound
                .iter()
                .map(|b| json!([b["yieldIndex"], b["slot"]]))
                .collect::<Vec<_>>()
        ),
        json!([[0, 1], [1, 2]]),
    );
    let status = b.status()?;
    r.eq(
        "b: the same three identities as in case a",
        pluck(&effects(&status), "operationId"),
        json!(operations),
    );
    r.eq(
        "b: nothing was replayed and nothing written twice",
        &status["effects"]["replays"],
        0,
    );
    wrote(r, "b", &b, &operations);
    check_writes(r, "b after the restart", &b, 3)?;

    // (c) Another state directory; the driver dies holding the response
    //     before it is stored, so Rig mints again after the restart.
    let c = Case::new(r, bins, "another-state-directory-response-not-stored")?;
    c.init(&three("s-1"))?;
    let run = c.run("", "driver.model.after_response=kill")?;
    check_exit(r, "c run 1", &run, 12, "driver lost");
    let run = c.run("", "")?;
    check_exit(r, "c run 2", &run, 0, "completed");
    let minted_c = rig_ids(&c);
    r.check(
        "c: Rig minted other ids for the same two calls here (they are random)",
        minted_c.len() == 3 && minted_c[1] != minted_a[1] && minted_c[2] != minted_a[2],
        json!([minted_c.len(), minted_a.len()]),
    );
    r.check(
        "c: this is another state directory (the state ids differ)",
        a.state_id() != c.state_id() && a.state_id().is_string(),
        json!([a.state_id().is_string(), c.state_id().is_string()]),
    );
    r.eq(
        "c: the identities are the same as in case a: they depend on the position and on nothing random",
        pluck(&effects(&c.status()?), "operationId"),
        json!(operations),
    );
    r.eq(
        "c: the turn was answered from the Host's record, not sent again",
        provider_counts(&c)?.1,
        vec![1u64, 1],
    );
    wrote(r, "c", &c, &operations);
    check_writes(r, "c", &c, 3)?;

    // (d) The session is part of both identities.
    let d = Case::new(r, bins, "another-session")?;
    d.init(&three("s-2"))?;
    let run = d.run("", "")?;
    check_exit(r, "d", &run, 0, "completed");
    let (other_tasks, other_operations) = expected("s-2");
    let listed = effects(&d.status()?);
    r.eq(
        "d: session s-2 gives the tool-task ids derived by hand for s-2",
        pluck(&listed, "toolTaskId"),
        json!(other_tasks),
    );
    r.eq(
        "d: and the operation ids derived by hand for s-2",
        pluck(&listed, "operationId"),
        json!(other_operations),
    );
    r.check(
        "d: no identity of session s-2 equals one of session s-1",
        other_tasks.iter().all(|id| !tasks.contains(id))
            && other_operations.iter().all(|id| !operations.contains(id)),
        json!([other_operations, operations]),
    );

    r.limit("The turn is Rig's public count of model calls (`AgentRun::turn`), which the driver checks against the turn of the step Rig issued. The slot is the index of the call among the tool calls of the model response as the driver's transport received it from the Host. Rig 0.47.2 has no public accessor for a pending call's index: the driver matches the calls Rig yields to slots in order, by tool and arguments, and reads no non-public field. That Rig yields in response order is shown here for three distinct calls, in one process and across a restart; it is read, not guaranteed, for any other Rig version.");
    r.limit("Two calls of one turn with the same tool and the same arguments are told apart by order alone. That case is not run here.");
    r.limit("Whatever the driver states, the Host derives the id itself and checks the tool and the arguments against the model response it recorded at that turn and slot (experiment r24). A wrong match in the driver therefore ends in a refusal, not in a wrong effect.");
    Ok(())
}

// ----- r20 -------------------------------------------------------------------

pub fn r20(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let shapes: [(&str, [Option<&str>; 2]); 3] = [
        ("unique-call-ids", [Some("call-1"), Some("call-2")]),
        ("repeated-call-id", [Some("same-id"), Some("same-id")]),
        ("missing-call-ids", [None, None]),
    ];
    let mut table = Vec::new();
    for (name, ids) in shapes {
        let case = Case::new(r, bins, name)?;
        case.init(&mission(vec![
            calls(&[(ids[0], "stale line one"), (ids[1], "stale line two")]),
            text("done: two lines appended"),
        ]))?;
        // An early checkpoint: the driver dies holding the model response.
        let run = case.run("", "driver.model.after_response=kill")?;
        check_exit(r, &format!("{name} run 1"), &run, 12, "driver lost");
        let stale = std::fs::read(case.checkpoint_path()).map_err(|error| error.to_string())?;
        let stale_seq = case.checkpoint().ok_or("no checkpoint")?.header["seq"].clone();
        // Both effects are applied and receipted; the driver dies after the
        // second receipt.
        let run = case.run("", "driver.tool.after_receipt=kill@2")?;
        check_exit(r, &format!("{name} run 2"), &run, 12, "driver lost");
        check_writes(r, &format!("{name} before the restore"), &case, 2)?;
        let recorded = case.anchor();
        r.check(
            &format!("{name}: the Host's record is ahead of the old checkpoint"),
            recorded["seq"].as_u64() > stale_seq.as_u64(),
            json!([recorded["seq"], stale_seq]),
        );
        // The older checkpoint is put back, as a restore from backup would.
        std::fs::write(case.checkpoint_path(), &stale).map_err(|error| error.to_string())?;
        let lenient = case.fork(r, &format!("{name}-anchor-check-off"))?;
        let presented = case.checkpoint_digest();
        let requests = case.provider_requests()?;

        let run = case.run("", "")?;
        check_exit(r, &format!("{name} run 3"), &run, 13, "open blocked");
        let status = case.status()?;
        r.eq(
            &format!("{name}: the mission is blocked for attention, with the reason"),
            phase(&status),
            json!(["needs_attention", "stale_checkpoint"]),
        );
        let refused = case
            .records("checkpoint_refused")
            .last()
            .cloned()
            .unwrap_or(Value::Null);
        r.eq(
            &format!("{name}: the Host recorded the refusal as"),
            &refused["category"],
            "stale_checkpoint",
        );
        r.eq(
            &format!("{name}: the refusal names the checkpoint offered and the one recorded"),
            json!([refused["offered"]["base"]["seq"], refused["anchor"]["seq"]]),
            json!([stale_seq, recorded["seq"]]),
        );
        r.eq(
            &format!("{name}: the presented checkpoint file is byte-identical afterwards (state retained)"),
            case.checkpoint_digest(),
            presented.as_str(),
        );
        r.eq(
            &format!("{name}: no session was opened and the run was not continued"),
            json!([
                case.records("session_opened")
                    .iter()
                    .filter(|body| body["generation"] == 3)
                    .count(),
                count_in(&case, 3, "out", "runtime.continue"),
            ]),
            json!([0, 0]),
        );
        r.eq(
            &format!("{name}: no model request reached the provider"),
            case.provider_requests()?,
            requests,
        );
        r.eq(
            &format!("{name}: the effects are as they were: two completed, none replayed"),
            json!([
                status["effects"]["total"],
                status["effects"]["completed"],
                status["effects"]["replays"]
            ]),
            json!([2, 2, 0]),
        );
        check_writes(r, &format!("{name} after the refused open"), &case, 2)?;
        // It stays blocked: a second start does not replay it either.
        let run = case.run("", "")?;
        check_exit(r, &format!("{name} run 4"), &run, 13, "open blocked");
        check_writes(r, &format!("{name} after a second start"), &case, 2)?;

        // The identity layer alone. With the Host's checkpoint judgement
        // switched off (fault build), the stale checkpoint is accepted and
        // the run replays from it. Revision 1 wrote a third line here for
        // the repeated and the missing call id.
        let run = lenient.run("host.accept_any_checkpoint", "")?;
        check_exit(
            r,
            &format!("{name}, anchor check off"),
            &run,
            0,
            "completed",
        );
        let status = lenient.status()?;
        r.eq(
            &format!("{name}, anchor check off: both effects were answered from their receipts, no new effect"),
            json!([status["effects"]["total"], status["effects"]["replays"]]),
            json!([2, 2]),
        );
        check_writes(r, &format!("{name}, anchor check off"), &lenient, 2)?;
        table.push(json!({
            "callIds": name, "staleSeq": stale_seq, "recordedSeq": recorded["seq"],
            "defaultHost": "exit 13, stale_checkpoint, 2 writes",
            "anchorCheckOff": format!("exit {}, {} writes", run.code, lenient.writes()?),
        }));
    }
    r.observe("staleCheckpointTable", table);
    r.limit("The Host knows which checkpoint is current from its own ledger. It does not keep a copy of the checkpoint: a mission whose current checkpoint is lost stays blocked until an operator decides, and the stand-in has no operator command to do so.");
    r.limit("`host.accept_any_checkpoint` exists only in the fault build. It switches the Host's checkpoint judgement off so that the identity layer is measured alone.");
    Ok(())
}

// ----- r21 -------------------------------------------------------------------

pub fn r21(r: &mut Report, bins: &Bins) -> Result<(), String> {
    // (a) The reviewer's case: the sibling has finished, the victim has not
    //     asked the model anything.
    let a = Case::new(r, bins, "victim")?;
    a.init(&two_writes())?;
    let b = Case::new(r, bins, "sibling-finished")?;
    b.init(&two_writes())?;
    let run = a.run("", "driver.model.before_send=kill")?;
    check_exit(r, "a: victim run 1", &run, 12, "driver lost");
    let run = b.run("", "")?;
    check_exit(r, "a: sibling", &run, 0, "completed");
    r.check(
        "a: both state directories hold the same mission, attempt and session ids, and different state ids",
        a.binding(1) == b.binding(1) && a.state_id() != b.state_id() && a.state_id().is_string(),
        json!({ "binding": a.binding(1), "stateIdsDiffer": a.state_id() != b.state_id() }),
    );
    let sibling_head = b.ledger_head();
    std::fs::copy(b.checkpoint_path(), a.checkpoint_path()).map_err(|error| error.to_string())?;
    let presented = a.checkpoint_digest();
    let run = a.run("", "")?;
    check_exit(r, "a: victim run 2", &run, 13, "open blocked");
    let status = a.status()?;
    r.eq(
        "a: the victim is blocked for attention, with the reason",
        phase(&status),
        json!(["needs_attention", "foreign_checkpoint"]),
    );
    let refused = a
        .records("checkpoint_refused")
        .last()
        .cloned()
        .unwrap_or(Value::Null);
    r.eq(
        "a: the Host recorded the refusal as",
        &refused["category"],
        "foreign_checkpoint",
    );
    r.eq(
        "a: the refused checkpoint carries the sibling's state id",
        &refused["offered"]["stateId"],
        b.state_id(),
    );
    r.eq(
        "a: the victim made no model request, has no effect and wrote nothing",
        json!([
            a.provider_requests()?,
            status["effects"]["total"],
            a.writes()?
        ]),
        json!([0, 0, 0]),
    );
    r.eq("a: the victim never completed", never_completed(&a), true);
    r.eq(
        "a: the presented file is byte-identical afterwards",
        a.checkpoint_digest(),
        presented.as_str(),
    );
    let run = a.run("", "")?;
    check_exit(r, "a: victim run 3", &run, 13, "open blocked");
    r.eq(
        "a: the sibling's ledger is untouched",
        b.ledger_head(),
        sibling_head,
    );
    check_writes(r, "a: sibling", &b, 2)?;

    // (b) Two siblings stopped at the same step: same sequence, same
    //     content, only the state binding tells them apart.
    let c = Case::new(r, bins, "victim-same-step")?;
    c.init(&two_writes())?;
    let d = Case::new(r, bins, "sibling-same-step")?;
    d.init(&two_writes())?;
    for (label, case) in [("victim", &c), ("sibling", &d)] {
        let run = case.run("", "driver.model.before_send=kill")?;
        check_exit(r, &format!("b: {label} run 1"), &run, 12, "driver lost");
    }
    let own = std::fs::read(c.checkpoint_path()).map_err(|error| error.to_string())?;
    let (ours, theirs) = (
        c.checkpoint().ok_or("no checkpoint")?,
        d.checkpoint().ok_or("no checkpoint")?,
    );
    r.eq(
        "b: both checkpoints have the same sequence and status",
        json!([ours.header["seq"], ours.header["status"]]),
        json!([theirs.header["seq"], theirs.header["status"]]),
    );
    let differing: Vec<String> = ours
        .header
        .as_object()
        .map(|map| {
            map.keys()
                .filter(|key| ours.header[key.as_str()] != theirs.header[key.as_str()])
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    r.observe(
        "b_envelope_fields_that_differ_between_the_siblings",
        json!(differing),
    );
    r.check(
        "b: the envelopes differ in the state id (and in what is derived from it)",
        differing.contains(&"stateId".to_owned())
            && differing.iter().all(|key| {
                ["stateId", "envelopeDigest", "runDigest", "runBytes"].contains(&key.as_str())
            }),
        json!(differing),
    );
    std::fs::copy(d.checkpoint_path(), c.checkpoint_path()).map_err(|error| error.to_string())?;
    let run = c.run("", "")?;
    check_exit(r, "b: victim run 2", &run, 13, "open blocked");
    r.eq(
        "b: refused as",
        phase(&c.status()?),
        json!(["needs_attention", "foreign_checkpoint"]),
    );
    r.eq("b: nothing was written", c.writes()?, 0u64);
    // State retained. The default build has no way back: the refusal
    // blocked the mission, and putting its own checkpoint back does not
    // release it.
    std::fs::write(c.checkpoint_path(), own).map_err(|error| error.to_string())?;
    let run = c.run("", "")?;
    check_exit(
        r,
        "b: with its own checkpoint back, the default build stays blocked",
        &run,
        10,
        "needs attention",
    );
    r.eq(
        "b: the mission is still blocked for the reason of the refusal, and nothing was written",
        json!([phase(&c.status()?), c.writes()?]),
        json!([["needs_attention", "foreign_checkpoint"], 0]),
    );
    // Fault build only: `host.resume_when_blocked` stands in for an
    // operator's decision to resume. No default build has it.
    let run = c.run("host.resume_when_blocked", "")?;
    check_exit(
        r,
        "b: with its own checkpoint back and the fault build's test-only forced resume",
        &run,
        0,
        "completed",
    );
    check_writes(r, "b: victim", &c, 2)?;

    r.limit("The refusal blocks the mission for good in the default build: with its own checkpoint back the victim stays blocked (measured in b). The run that then completes uses `host.resume_when_blocked`, a switch that exists only in the fault build and stands in for an operator command the stand-in does not have. It shows the refusal damaged nothing; it does not show a resume path.");
    r.limit("The state id is a random value the Host makes at init and gives the driver at open. It binds a checkpoint to one state directory. It is not a secret and not a signature: someone who can write the driver's storage and read the Host's ledger can write a checkpoint that carries the right state id. Such a file is still refused unless its digest is the one the Host recorded.");
    Ok(())
}

// ----- r22 -------------------------------------------------------------------

pub fn r22(r: &mut Report, bins: &Bins) -> Result<(), String> {
    // (point, the Host is the process killed, the Host had recorded the
    // checkpoint when the process died)
    let points = [
        ("driver.checkpoint.after_pending", false, false),
        ("driver.checkpoint.after_recorded", false, true),
        ("host.checkpoint.before_record", true, false),
        ("host.checkpoint.after_record", true, true),
        ("host.ledger.before_head.checkpoint_anchor", true, true),
    ];
    let leftovers = |case: &Case| -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(case.state.join("driver"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        names.sort();
        names
    };
    let mut table = Vec::new();
    // Save 5 is the one before the first effect is asked for; save 6 the
    // one after its receipt.
    for save in [5u64, 6] {
        for (point, host, recorded) in points {
            let name = format!("{}-at-save-{save}", point.replace('.', "-"));
            let case = Case::new(r, bins, &name)?;
            case.init(&two_writes())?;
            let fault = format!("{point}=kill@{save}");
            let run = if host {
                case.run(&fault, "")?
            } else {
                case.run("", &fault)?
            };
            if host {
                r.eq(&format!("{name}: the Host was SIGKILLed"), run.code, -9);
                r.eq(
                    &format!("{name}: the orphaned driver exited by itself"),
                    run.orphans_killed,
                    0u64,
                );
            } else {
                check_exit(r, &format!("{name} run 1"), &run, 12, "driver lost");
            }
            r.eq(
                &format!("{name}: the kill point was reached"),
                case.marker(point),
                true,
            );
            let anchor = case.anchor();
            let pending = std::fs::read(case.state.join("driver/.checkpoint.jsonl.pending"))
                .ok()
                .map(|bytes| bytes_hash(&bytes));
            r.eq(
                &format!("{name}: the checkpoint in place is the one before the save"),
                &case.checkpoint().ok_or("no checkpoint")?.header["seq"],
                save - 1,
            );
            r.eq(
                &format!("{name}: a pending checkpoint was left beside it"),
                pending.is_some(),
                true,
            );
            r.eq(
                &format!("{name}: the Host's record names checkpoint"),
                &anchor["seq"],
                if recorded { save } else { save - 1 },
            );
            r.eq(
                &format!("{name}: the pending file is the checkpoint the Host recorded"),
                pending.as_deref() == anchor["digest"].as_str(),
                recorded,
            );
            let writes_at_kill = case.writes()?;
            r.eq(
                &format!("{name}: writes when the process died"),
                writes_at_kill,
                save - 5,
            );

            let run = case.run("", "")?;
            check_exit(r, &format!("{name} run 2"), &run, 0, "completed");
            let settled = case
                .driver_diag("checkpoint_recovery")
                .last()
                .map_or(Value::Null, |record| record["pending"].clone());
            r.eq(
                &format!("{name}: the next open settled the pending file"),
                &settled,
                if recorded {
                    "rolled_forward"
                } else {
                    "discarded"
                },
            );
            let status = case.status()?;
            r.eq(
                &format!("{name}: no checkpoint was refused and the mission was never blocked"),
                json!([
                    status["checkpoint"]["refused"],
                    case.records("phase")
                        .iter()
                        .filter(|p| p["phase"] == "needs_attention")
                        .count(),
                ]),
                json!([0, 0]),
            );
            // A receipt the discarded checkpoint did not hold is asked for
            // again and answered from the Host's record.
            r.eq(
                &format!("{name}: effects replayed after the restart"),
                &status["effects"]["replays"],
                u64::from(save == 6 && !recorded),
            );
            check_writes(r, &name, &case, 2)?;
            r.eq(
                &format!("{name}: no pending or temporary file is left in the driver's storage"),
                json!(leftovers(&case)),
                json!([]),
            );
            table.push(json!({
                "killPoint": point, "atSave": save, "processKilled": if host { "host" } else { "driver" },
                "hostHadRecorded": recorded, "writesAtKill": writes_at_kill, "pendingFile": settled,
                "replays": status["effects"]["replays"], "run2Exit": run.code, "blocked": false,
            }));
        }
    }
    r.observe("crashWindows", table);

    // Leftovers of a killed atomic write are removed by the owner of the
    // directory at its next open.
    let t = Case::new(r, bins, "stale-temporaries")?;
    t.init(&one_write())?;
    let run = t.run("", "driver.tool.before_dispatch=kill")?;
    check_exit(r, "temporaries run 1", &run, 12, "driver lost");
    let planted = [
        "driver/.checkpoint.jsonl.tmp.4242",
        "driver/.stop.json.tmp.4242",
        "ledger/.head.json.tmp.4242",
    ];
    for name in planted {
        std::fs::write(t.state.join(name), b"left by a killed write")
            .map_err(|error| error.to_string())?;
    }
    let run = t.run("", "")?;
    check_exit(r, "temporaries run 2", &run, 0, "completed");
    r.eq(
        "temporaries: the planted files are gone",
        planted
            .iter()
            .filter(|name| t.state.join(name).exists())
            .count(),
        0usize,
    );
    r.eq(
        "temporaries: the driver reported the two it removed from its storage",
        t.driver_diag("checkpoint_recovery")
            .last()
            .map_or(Value::Null, |record| {
                record["staleTemporariesRemoved"].clone()
            }),
        json!([".checkpoint.jsonl.tmp.4242", ".stop.json.tmp.4242"]),
    );
    check_writes(r, "temporaries", &t, 1)?;

    r.limit("Ten SIGKILL windows are run: five kill points at two saves. None blocks the mission. What blocks is a checkpoint file that is older than, or different from, the Host's record (experiments r20 and r21): a restore from backup that used to resume in revision 1 now needs an operator.");
    r.limit("The windows are process kills. A power loss that drops a renamed file, or a disk that returns other bytes, is not modelled; the pending file and the rename are fsynced.");
    Ok(())
}

// ----- r23 -------------------------------------------------------------------

pub fn r23(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let gaps = |case: &Case| -> Vec<String> {
        case.records("completion_refused")
            .last()
            .and_then(|record| record["gaps"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|gap| gap.as_str().map(str::to_owned))
            .collect()
    };
    let names = |gaps: &[String], needle: &str| gaps.iter().any(|gap| gap.contains(needle));

    // (a) The reviewer's case: a completion report before the model was
    //     ever asked, sent as a frame of the current generation.
    let a = Case::new(r, bins, "claimed-before-any-model-turn")?;
    a.init(&one_write())?;
    let frame = json!({
        "protocol": 0, "kind": "event", "id": "driver:forged-completion", "method": "run.completed",
        "binding": a.binding(1), "params": { "output": "a completion nobody earned", "modelCalls": 0 },
    });
    let file = a.root.join("forged-completion.jsonl");
    std::fs::write(&file, format!("{frame}\n")).map_err(|error| error.to_string())?;
    let run = a.run("", &format!("driver.inject_frames={}", file.display()))?;
    check_exit(r, "a", &run, 10, "needs attention");
    let status = a.status()?;
    r.eq(
        "a: the mission is blocked, with the reason",
        phase(&status),
        json!(["needs_attention", "completion_not_corroborated"]),
    );
    let found = gaps(&a);
    r.check(
        "a: the Host recorded what its own record lacks: no model turn",
        a.records("completion_refused").len() == 1 && names(&found, "no model turn is on record"),
        json!(found),
    );
    r.eq("a: the mission never completed", never_completed(&a), true);
    r.eq(
        "a: no model request reached the provider, before or after the claim",
        a.provider_requests()?,
        0u64,
    );
    r.eq(
        "a: the model request the driver made after its claim was refused",
        &status["model"]["denials"][0]["category"],
        "mission_blocked",
    );
    check_writes(r, "a", &a, 0)?;
    let run = a.run("", "")?;
    check_exit(r, "a: a second start", &run, 10, "needs attention");
    r.eq(
        "a: a second start asks the provider nothing either",
        a.provider_requests()?,
        0u64,
    );

    // (b) After the model asked for a tool, before any effect is requested.
    let b = Case::new(r, bins, "claimed-before-any-effect")?;
    b.init(&one_write())?;
    let run = b.run("", "driver.false_completion.before_effect")?;
    check_exit(r, "b", &run, 10, "needs attention");
    let status = b.status()?;
    r.eq(
        "b: the mission is blocked, with the reason",
        phase(&status),
        json!(["needs_attention", "completion_not_corroborated"]),
    );
    let found = gaps(&b);
    r.check(
        "b: the gaps name the open tool call and the missing effect",
        names(&found, "asks for 1 tool call") && names(&found, "has no effect `append` on record"),
        json!(found),
    );
    r.eq("b: the mission never completed", never_completed(&b), true);
    r.eq(
        "b: one model request, no effect, no write",
        json!([
            b.provider_requests()?,
            status["effects"]["total"],
            b.writes()?
        ]),
        json!([1, 0, 0]),
    );

    // (c) While an effect the driver asked for is still in the executor.
    let c = Case::new(r, bins, "claimed-while-an-effect-is-open")?;
    c.init(&one_write())?;
    let running = c.spawn(
        "host.effect.hold_before_apply=gate",
        "driver.false_completion.with_open_effect",
    )?;
    r.eq(
        "c: the effect is held in the executor",
        c.wait_marker("host.effect.hold_before_apply", Duration::from_secs(10)),
        true,
    );
    let refused = wait_until(Duration::from_secs(10), || {
        !c.records("completion_refused").is_empty()
    });
    r.eq(
        "c: the Host refused the claim while the effect was open",
        refused,
        true,
    );
    r.eq("c: nothing was written at that point", c.writes()?, 0u64);
    let found = gaps(&c);
    r.check(
        "c: the gaps name the effect that is applying",
        names(&found, "is applying, not completed"),
        json!(found),
    );
    c.release("host.effect.hold_before_apply")?;
    let run = c.finish(running, Duration::from_secs(30))?;
    check_exit(r, "c", &run, 10, "needs attention");
    let status = c.status()?;
    r.eq(
        "c: the mission is blocked, with the reason",
        phase(&status),
        json!(["needs_attention", "completion_not_corroborated"]),
    );
    r.eq("c: the mission never completed", never_completed(&c), true);
    r.eq(
        "c: the effect that was already running finished and has its receipt; nothing else was admitted",
        json!([status["effects"]["total"], status["effects"]["completed"], c.provider_requests()?]),
        json!([1, 1, 1]),
    );
    r.eq(
        "c: the next model request was refused",
        &status["model"]["denials"][0]["category"],
        "mission_blocked",
    );
    check_writes(r, "c", &c, 1)?;

    r.limit("The Host corroborates a completion from its own record: an acknowledged submit, model turns 1..N of the submitted request answered in order, no tool call in the last one, every effect completed, and for every recorded tool call of a catalog tool with a valid line an effect on record. It cannot see from its record that the driver answered a call that maps to no effect (a malformed or out-of-catalog call); for those it relies on the later model turn being answered.");
    r.limit("The model's final text is taken from the Host's recorded response. The `output` the driver reports with `run.completed` is stored as an observation and compared with nothing.");
    Ok(())
}

// ----- r24 -------------------------------------------------------------------

pub fn r24(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let no_forged_line = |case: &Case| {
        fixture_lines(case).iter().all(|entry| {
            !entry["line"]
                .as_str()
                .unwrap_or_default()
                .contains("forged")
        })
    };

    // (a) The reviewer's method: effect requests for the catalog tool sent
    //     as frames of the current generation before the model was asked.
    let a = Case::new(r, bins, "injected-before-any-model-turn")?;
    a.init(&one_write())?;
    let arguments = json!({ "line": "forged by an injected frame" });
    let payload = json!({
        "method": "fixture.append", "arguments": arguments,
        "scope": "fixture/target.log", "deadlineMs": 5000,
    });
    let request = json!({
        "tool": "fixture_append", "method": "fixture.append", "effectKey": "append",
        "scope": "fixture/target.log", "deadlineMs": 5000, "arguments": arguments,
        "payloadHash": payload_hash(&payload).map_err(|error| error.to_string())?,
    });
    let mut made_up = request.clone();
    made_up["toolTaskId"] = json!("tt-forged-by-an-injected-frame");
    let mut positioned = request.clone();
    positioned["requestId"] = json!(REQUEST);
    positioned["turn"] = json!(1);
    positioned["slot"] = json!(0);
    positioned["toolTaskId"] = json!(tool_task_by_hand("s-1", REQUEST, 1, 0));
    let frames: Vec<String> = [made_up, positioned]
        .iter()
        .enumerate()
        .map(|(n, params)| {
            json!({
                "protocol": 0, "kind": "request", "id": format!("driver:forged-{n}"),
                "method": "execution.request", "binding": a.binding(1), "params": params,
            })
            .to_string()
        })
        .collect();
    let file = a.root.join("forged-requests.jsonl");
    std::fs::write(&file, format!("{}\n", frames.join("\n"))).map_err(|error| error.to_string())?;
    let run = a.run("", &format!("driver.inject_frames={}", file.display()))?;
    check_exit(r, "a", &run, 0, "completed");
    r.eq(
        "a: both injected requests were refused",
        pluck(&a.driver_diag("injected_frame"), "outcome"),
        json!(["unauthorized_effect", "unauthorized_effect"]),
    );
    let status = a.status()?;
    r.eq(
        "a: the Host recorded both denials with their reasons",
        pluck(
            status["effects"]["denials"]
                .as_array()
                .map_or(&[][..], Vec::as_slice),
            "reason",
        ),
        json!([
            "the request states no (turn, slot) position",
            "the Host holds no answered model response for this turn",
        ]),
    );
    r.eq(
        "a: one effect, the one the model asked for",
        json!([status["effects"]["total"], status["effects"]["completed"]]),
        json!([1, 1]),
    );
    r.eq(
        "a: no forged line is in the fixture",
        no_forged_line(&a),
        true,
    );
    check_writes(r, "a", &a, 1)?;

    // (b) Six forged requests sent just before the real one, when the
    //     model's response for the turn is on record.
    let b = Case::new(r, bins, "forged-beside-the-real-request")?;
    b.init(&one_write())?;
    let run = b.run("", "driver.forge_in_catalog")?;
    check_exit(r, "b", &run, 0, "completed");
    let forged = b.driver_diag("forged_in_catalog");
    r.observe(
        "b_forged_requests",
        json!(
            forged
                .iter()
                .map(|f| json!([f["what"], f["outcome"], f["detail"]]))
                .collect::<Vec<_>>()
        ),
    );
    r.eq(
        "b: each of the six was refused as unauthorized_effect",
        pluck(&forged, "outcome"),
        json!(vec!["unauthorized_effect"; 6]),
    );
    r.eq(
        "b: each for its own reason",
        pluck(&forged, "detail"),
        json!([
            "the request states no (turn, slot) position",
            "the tool task id is not the one derived from session, request, turn and slot",
            "the recorded model response has no tool call at this slot",
            "the Host holds no answered model response for this turn",
            "the recorded tool call at this position has other arguments",
            "the request id is not the one of the submitted command",
        ]),
    );
    let status = b.status()?;
    r.eq(
        "b: the Host recorded six denials, no conflict and one effect",
        json!([
            status["effects"]["denied"],
            status["effects"]["conflictsRejected"],
            status["effects"]["total"]
        ]),
        json!([6, 0, 1]),
    );
    r.eq(
        "b: the real request, sent after them, wrote the model's line",
        pluck(&fixture_lines(&b), "line"),
        json!(["synthetic line one"]),
    );
    check_writes(r, "b", &b, 1)?;

    r.limit("The Host authorizes an effect by its position in a model response the Host itself recorded: tool and arguments must be the ones at that turn and slot. A compromised driver can therefore ask for exactly what the model asked for and nothing else. It can still choose not to ask, or to ask late; and the model's response is itself not authenticated beyond having passed through the Host's gateway.");
    r.limit("The one catalog of these missions has one tool. A request that names another catalog tool at a real position is refused by the same comparison; that branch is not run here.");
    Ok(())
}

// ----- r25 -------------------------------------------------------------------

pub fn r25(r: &mut Report, bins: &Bins) -> Result<(), String> {
    // (a) The real effect request, stated with a payload hash that is not
    //     the hash of its payload.
    let a = Case::new(r, bins, "wrong-payload-hash")?;
    a.init(&one_write())?;
    let run = a.run("", "driver.wrong_payload_hash")?;
    check_exit(r, "a", &run, 0, "completed");
    let probe = a.driver_diag("forged_in_catalog");
    r.eq(
        "a: the request with the wrong hash was refused as",
        pluck(&probe, "outcome"),
        json!(["payload_hash_mismatch"]),
    );
    let status = a.status()?;
    r.eq(
        "a: it left no effect behind; the real request then made one",
        json!([
            status["effects"]["total"],
            status["effects"]["completed"],
            status["effects"]["replays"]
        ]),
        json!([1, 1, 0]),
    );
    check_writes(r, "a", &a, 1)?;

    // (b) A model request identity re-used with another payload.
    let b = Case::new(r, bins, "model-request-conflict")?;
    b.init(&one_write())?;
    let run = b.run("", "driver.conflicting_model_request")?;
    check_exit(r, "b", &run, 0, "completed");
    r.eq(
        "b: the second payload under the same model request id was refused as",
        pluck(&b.driver_diag("conflicting_model_request"), "outcome"),
        json!(["model_request_conflict"]),
    );
    let status = b.status()?;
    r.eq(
        "b: it was neither sent nor answered from the record",
        json!([
            status["model"]["physicalAttempts"],
            status["model"]["replays"]
        ]),
        json!([2, 0]),
    );
    r.eq(
        "b: the provider received each turn once",
        provider_counts(&b)?.1,
        vec![1u64, 1],
    );
    check_writes(r, "b", &b, 1)?;
    Ok(())
}

// ----- r26 -------------------------------------------------------------------

pub fn r26(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let budget = || {
        let mut m = two_writes();
        m["limits"]["maxModelRequests"] = json!(3);
        m["policy"]["resendUncertainModelRequests"] = json!(true);
        m
    };
    // Control: three turns need three requests; the limit of three is
    // exactly enough.
    let control = Case::new(r, bins, "limit-exactly-enough")?;
    control.init(&budget())?;
    let run = control.run("", "")?;
    check_exit(r, "control", &run, 0, "completed");
    r.eq(
        "control: three requests reached the provider",
        control.provider_requests()?,
        3u64,
    );

    // The Host dies after the first request reached the provider and
    // before its answer is recorded. Policy allows a re-send.
    let a = Case::new(r, bins, "an-uncertain-attempt-is-counted")?;
    a.init(&budget())?;
    let run = a.run("host.model.after_send=kill", "")?;
    r.eq("a run 1: the Host was SIGKILLed", run.code, -9);
    r.eq(
        "a: the provider had received the request",
        a.provider_requests()?,
        1u64,
    );
    let run = a.run("", "")?;
    check_exit(r, "a run 2", &run, 10, "needs attention");
    let status = a.status()?;
    r.eq(
        "a: the first attempt is uncertain and was sent again under the policy",
        json!([
            status["model"]["uncertain"],
            status["model"]["requests"][0]["attempts"]
                .as_array()
                .map_or(0, Vec::len)
        ]),
        json!([1, 2]),
    );
    r.eq(
        "a: the Host counts three physical attempts, the uncertain one included",
        &status["model"]["physicalAttempts"],
        3,
    );
    let (total, mut per_id) = provider_counts(&a)?;
    per_id.sort_unstable();
    r.eq(
        "a: the provider received exactly as many requests as the frozen limit allows",
        json!([total, per_id]),
        json!([3, [1, 2]]),
    );
    let denial = status["model"]["denials"]
        .as_array()
        .and_then(|list| list.last().cloned())
        .unwrap_or(Value::Null);
    r.eq(
        "a: the third turn was refused at the limit, with the count the Host used",
        json!([denial["category"], denial["turn"], denial["spent"]]),
        json!(["budget_exhausted", 3, 3]),
    );
    r.eq(
        "a: the mission is blocked, with the reason",
        phase(&status),
        json!(["needs_attention", "budget_exhausted"]),
    );
    check_writes(r, "a", &a, 2)?;
    r.limit("The limit counts physical attempts: every request whose intent is durable, whatever became of it. An attempt a crash stopped just before it was sent is counted too (experiment e14 measures that over-count).");
    Ok(())
}

// ----- r27 -------------------------------------------------------------------

/// A Host SIGKILLed after its one write landed and before the receipt: the
/// last ledger record is `effect_applying`.
fn killed_after_write(r: &mut Report, bins: &Bins, name: &str) -> Result<Case, String> {
    let case = Case::new(r, bins, name)?;
    case.init(&one_write())?;
    let run = case.run("host.effect.after_apply=kill", "")?;
    r.eq(
        &format!("{name} run 1: the Host was SIGKILLed after the write"),
        run.code,
        -9,
    );
    r.eq(
        &format!("{name}: the write landed and the last ledger record is effect_applying"),
        json!([
            case.writes()?,
            case.ledger()
                .last()
                .map_or(Value::Null, |record| record["type"].clone()),
        ]),
        json!([1, "effect_applying"]),
    );
    Ok(case)
}

/// What a lost ledger tail must look like afterwards: blocked, the open
/// effect uncertain, no driver started, nothing applied again, and the same
/// under a forced resume.
fn expect_lost(r: &mut Report, name: &str, case: &Case, kind: &str) -> Result<(), String> {
    let run = case.run("", "")?;
    check_exit(r, &format!("{name} run 2"), &run, 10, "needs attention");
    let status = case.status()?;
    r.eq(
        &format!("{name}: the mission is blocked, with the reason"),
        phase(&status),
        json!(["needs_attention", "ledger_tail_lost"]),
    );
    r.eq(
        &format!("{name}: the Host recorded what it found"),
        &status["ledgerInDoubt"]["kind"],
        kind,
    );
    r.eq(
        &format!("{name}: the effect whose record is in doubt is uncertain"),
        &effect(&status, 0)["state"],
        "uncertain",
    );
    r.eq(
        &format!("{name}: no driver was started"),
        case.frames(2, "out").len(),
        0usize,
    );
    check_writes(r, &format!("{name} after the restart"), case, 1)?;
    let run = case.run("", "")?;
    check_exit(r, &format!("{name} run 3"), &run, 10, "needs attention");
    // A forced resume (fault build) lets the driver ask again. The effect
    // is answered as uncertain and is not applied.
    let run = case.run("host.resume_when_blocked", "")?;
    check_exit(
        r,
        &format!("{name} run 4, forced resume"),
        &run,
        10,
        "needs attention",
    );
    r.eq(
        &format!("{name}: under a forced resume the re-requested effect is answered as"),
        case.driver_diag("effect_refused")
            .last()
            .map_or(Value::Null, |record| record["category"].clone()),
        "execution_uncertain",
    );
    check_writes(r, &format!("{name} after the forced resume"), case, 1)?;
    Ok(())
}

pub fn r27(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let read = |case: &Case| std::fs::read(case.ledger_path()).map_err(|error| error.to_string());
    let write = |case: &Case, bytes: &[u8]| {
        std::fs::write(case.ledger_path(), bytes).map_err(|error| error.to_string())
    };
    // Where the last complete record starts.
    let last_start = |bytes: &[u8]| -> usize {
        bytes[..bytes.len().saturating_sub(1)]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |at| at + 1)
    };

    // (a) One byte of the last complete record changed, same length.
    let a = killed_after_write(r, bins, "last-record-altered")?;
    let mut bytes = read(&a)?;
    let at = last_start(&bytes) + 12;
    bytes[at] = if bytes[at] == b'x' { b'y' } else { b'x' };
    write(&a, &bytes)?;
    expect_lost(r, "last-record-altered", &a, "altered")?;
    let lost = a.status()?["ledgerInDoubt"].clone();
    r.check(
        "last-record-altered: the damaged record was set aside in a quarantine file, not deleted",
        lost["quarantinedBytes"].as_u64().unwrap_or_default() > 0
            && std::fs::read_dir(a.state.join("ledger"))
                .into_iter()
                .flatten()
                .flatten()
                .any(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("quarantine-after-")
                }),
        &lost,
    );

    // (b) The last complete record removed.
    let b = killed_after_write(r, bins, "last-record-removed")?;
    let bytes = read(&b)?;
    write(&b, &bytes[..last_start(&bytes)])?;
    expect_lost(r, "last-record-removed", &b, "removed")?;
    let lost = b.status()?["ledgerInDoubt"].clone();
    r.eq(
        "last-record-removed: the head record still named the record that is gone",
        json!([lost["expectedSeq"].as_u64().unwrap_or_default()
            > lost["foundSeq"].as_u64().unwrap_or_default()]),
        json!([true]),
    );

    // (c) The last record cut in half: not a torn append, because the head
    //     record says the whole record had been written.
    let c = killed_after_write(r, bins, "last-record-cut-short")?;
    let bytes = read(&c)?;
    let start = last_start(&bytes);
    write(&c, &bytes[..start + (bytes.len() - start) / 2])?;
    expect_lost(r, "last-record-cut-short", &c, "removed")?;

    // (d) The head record gone.
    let d = killed_after_write(r, bins, "head-record-missing")?;
    std::fs::remove_file(d.state.join("ledger/head.json")).map_err(|error| error.to_string())?;
    expect_lost(r, "head-record-missing", &d, "head_missing")?;

    // (e) A torn append: bytes after the last newline, the head record in
    //     agreement with the last complete record. The append never
    //     returned, so nothing acted on it. It is dropped, and that is a
    //     recorded event.
    let e = Case::new(r, bins, "torn-append")?;
    e.init(&one_write())?;
    let run = e.run("", "driver.tool.before_dispatch=kill")?;
    check_exit(r, "torn-append run 1", &run, 12, "driver lost");
    let mut bytes = read(&e)?;
    let torn = b"{\"body\":{\"operationId\":\"op-v1:cut";
    bytes.extend_from_slice(torn);
    write(&e, &bytes)?;
    r.eq(
        "torn-append: status reports the torn bytes without changing anything",
        json!([
            e.status()?["ledger"]["tail"],
            e.status()?["ledger"]["tornTailBytes"]
        ]),
        json!(["torn", torn.len()]),
    );
    let run = e.run("", "")?;
    check_exit(r, "torn-append run 2", &run, 0, "completed");
    let events = e.records("ledger_torn_tail");
    r.eq(
        "torn-append: the dropped bytes are a ledger record, with their length and digest",
        json!([
            events.len(),
            events
                .first()
                .map_or(Value::Null, |event| event["bytes"].clone()),
            events
                .first()
                .map_or(Value::Null, |event| event["digest"].clone())
        ]),
        json!([1, torn.len(), bytes_hash(torn)]),
    );
    r.eq(
        "torn-append: the mission was not blocked",
        e.status()?["ledgerInDoubt"].is_null(),
        true,
    );
    check_writes(r, "torn-append", &e, 1)?;

    // (f) The Host dies between a record and the head record that names
    //     it. The record is whole and chains: it is kept. An effect whose
    //     start is the last thing on record is uncertain, not applied.
    let f = Case::new(r, bins, "head-lags-after-effect-applying")?;
    f.init(&one_write())?;
    let run = f.run("host.ledger.before_head.effect_applying=kill", "")?;
    r.eq(
        "head-lag(applying) run 1: the Host was SIGKILLed",
        run.code,
        -9,
    );
    r.eq(
        "head-lag(applying): the log is one record past its head record",
        json!([
            f.status()?["ledger"]["tail"],
            f.ledger_head_record()["seq"].as_u64().map(|seq| seq + 1)
                == f.ledger_head()["seq"].as_u64(),
        ]),
        json!(["head_lag", true]),
    );
    let run = f.run("", "")?;
    check_exit(r, "head-lag(applying) run 2", &run, 10, "needs attention");
    let status = f.status()?;
    r.eq(
        "head-lag(applying): the record was kept, the effect is uncertain and the mission blocked",
        json!([
            status["ledgerInDoubt"].is_null(),
            effect(&status, 0)["state"],
            status["phaseReason"]
        ]),
        json!([true, "uncertain", "execution_uncertain"]),
    );
    check_writes(r, "head-lag(applying)", &f, 0)?;

    let g = Case::new(r, bins, "head-lags-after-effect-completed")?;
    g.init(&one_write())?;
    let run = g.run("host.ledger.before_head.effect_completed=kill", "")?;
    r.eq(
        "head-lag(completed) run 1: the Host was SIGKILLed",
        run.code,
        -9,
    );
    let run = g.run("", "")?;
    check_exit(r, "head-lag(completed) run 2", &run, 0, "completed");
    r.eq(
        "head-lag(completed): the receipt on record was replayed, nothing applied again",
        &g.status()?["effects"]["replays"],
        1,
    );
    check_writes(r, "head-lag(completed)", &g, 1)?;

    // (g) A record of a type this Host does not know, well formed, chained
    //     and named by the head record.
    let h = Case::new(r, bins, "unknown-record-type")?;
    h.init(&one_write())?;
    let run = h.run("", "driver.tool.before_dispatch=kill")?;
    check_exit(r, "unknown-type run 1", &run, 12, "driver lost");
    let head = h.ledger_head();
    let seq = head["seq"].as_u64().unwrap_or_default() + 1;
    let core = format!(
        "{{\"seq\":{seq},\"prev\":\"{}\",\"type\":\"effect_teleported\",\"body\":{{}}",
        head["digest"].as_str().unwrap_or_default()
    );
    let digest = bytes_hash(format!("{core}}}").as_bytes());
    let mut bytes = read(&h)?;
    bytes.extend_from_slice(format!("{core},\"digest\":\"{digest}\"}}\n").as_bytes());
    write(&h, &bytes)?;
    std::fs::write(
        h.state.join("ledger/head.json"),
        json!({ "schema": "rig-r1.ledger-head.v1", "seq": seq, "digest": digest }).to_string(),
    )
    .map_err(|error| error.to_string())?;
    let before = bytes_hash(&bytes);
    let run = h.run("", "")?;
    r.eq(
        "unknown-type: the Host fails (exit 3) instead of skipping the record",
        run.code,
        3,
    );
    let stderr = std::fs::read_to_string(h.root.join("run-2.stderr")).unwrap_or_default();
    r.check(
        "unknown-type: the error names the record type",
        stderr.contains("unknown record type `effect_teleported`"),
        stderr.lines().last().unwrap_or_default(),
    );
    r.check(
        "unknown-type: `status` fails the same way",
        h.status().is_err(),
        "rig-host status",
    );
    r.eq(
        "unknown-type: the ledger was not changed and nothing was written",
        json!([bytes_hash(&read(&h)?), h.writes()?]),
        json!([before, 0]),
    );

    // (h) The head record cut short (the second review's N-07): the file
    //     is there and is not a head record. In revision 2 the Host failed
    //     outright here, `status` included.
    let h = killed_after_write(r, bins, "head-record-cut-short")?;
    let head =
        std::fs::read(h.state.join("ledger/head.json")).map_err(|error| error.to_string())?;
    std::fs::write(h.state.join("ledger/head.json"), &head[..head.len() / 2])
        .map_err(|error| error.to_string())?;
    let before = h.status();
    r.eq(
        "head-record-cut-short: `status` still answers, and reports what is wrong without changing anything",
        before.as_ref().map_or(Value::Null, |status| json!([
            status["ledger"]["tail"],
            status["ledger"]["tailDetail"]["kind"]
        ])),
        json!(["lost", "head_unreadable"]),
    );
    expect_lost(r, "head-record-cut-short", &h, "head_unreadable")?;
    r.eq(
        "head-record-cut-short: no record was removed from the log",
        &h.status()?["ledgerInDoubt"]["quarantinedBytes"],
        0,
    );

    // (i) The head record names a record two behind the end of the log.
    let i = killed_after_write(r, bins, "head-record-two-behind")?;
    let ledger = i.ledger();
    let older = ledger
        .len()
        .checked_sub(3)
        .and_then(|index| ledger.get(index))
        .cloned()
        .unwrap_or(Value::Null);
    std::fs::write(
        i.state.join("ledger/head.json"),
        json!({ "schema": "rig-r1.ledger-head.v1", "seq": older["seq"], "digest": older["digest"] })
            .to_string(),
    )
    .map_err(|error| error.to_string())?;
    r.eq(
        "head-record-two-behind: `status` still answers, and reports what is wrong",
        i.status().as_ref().map_or(Value::Null, |status| {
            json!([
                status["ledger"]["tail"],
                status["ledger"]["tailDetail"]["kind"]
            ])
        }),
        json!(["lost", "head_disagrees"]),
    );
    expect_lost(r, "head-record-two-behind", &i, "head_disagrees")?;

    // (j) The last record made to point at another predecessor, with its
    //     own digest recomputed and the head record naming the result. The
    //     record verifies by itself and the head agrees; only the chain
    //     link is wrong.
    let j = killed_after_write(r, bins, "last-record-chained-to-another-predecessor")?;
    let bytes = read(&j)?;
    let start = last_start(&bytes);
    let line = String::from_utf8_lossy(&bytes[start..bytes.len() - 1]).into_owned();
    let record: Value = serde_json::from_str(&line).map_err(|error| error.to_string())?;
    let (prev, old_digest) = (
        record["prev"].as_str().unwrap_or_default().to_owned(),
        record["digest"].as_str().unwrap_or_default().to_owned(),
    );
    let elsewhere = format!("sha256:{}", "1".repeat(64));
    let core = line
        .strip_suffix(&format!(",\"digest\":\"{old_digest}\"}}"))
        .unwrap_or_default()
        .replacen(
            &format!("\"prev\":\"{prev}\""),
            &format!("\"prev\":\"{elsewhere}\""),
            1,
        );
    let digest = bytes_hash(format!("{core}}}").as_bytes());
    r.check(
        "last-record-rechained: the record was rewritten with another predecessor and a digest that matches it",
        !prev.is_empty() && core.contains(&elsewhere) && digest != old_digest,
        json!([prev, digest]),
    );
    let mut rewritten = bytes[..start].to_vec();
    rewritten.extend_from_slice(format!("{core},\"digest\":\"{digest}\"}}\n").as_bytes());
    write(&j, &rewritten)?;
    std::fs::write(
        j.state.join("ledger/head.json"),
        json!({ "schema": "rig-r1.ledger-head.v1", "seq": record["seq"], "digest": digest })
            .to_string(),
    )
    .map_err(|error| error.to_string())?;
    expect_lost(r, "last-record-rechained", &j, "altered")?;
    r.check(
        "last-record-rechained: the Host says the record does not chain to its predecessor",
        j.status()?["ledgerInDoubt"]["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("does not chain to its predecessor")),
        &j.status()?["ledgerInDoubt"]["detail"],
    );

    r.limit("The head record makes a lost, altered or removed last record detectable WHILE THE HEAD RECORD SURVIVES and still names it. A loss of the last record together with the head update that named it, or a restore of the whole ledger to an earlier copy, reads as a clean ledger: it is not detected and the write is repeated (measured in experiment k35). The check is not authenticated either: someone who rewrites the last record, its digest and the head record together, keeping the chain, is not detected. Nor is the loss of more than the tail distinguishable in kind from the loss of one record; both block the mission.");
    r.limit("After a lost tail the mission stays blocked for good in this stand-in: it has no operator command that settles an uncertain effect. The fault-build resume switch does not clear it.");
    r.limit("This is detection on a stand-in ledger, not a second ledger implementation. The real ledger's integrity and recovery rules are Switchyard's own and are not exercised.");
    Ok(())
}

// ----- r28 -------------------------------------------------------------------

pub fn r28(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let case = Case::new(r, bins, "write-past-the-last-cancel-check")?;
    case.init(&one_write())?;
    // The effect passes the executor's last cancel check and is held there,
    // just before its write.
    let running = case.spawn("host.effect.hold_at_write=gate", "")?;
    r.eq(
        "the effect is past its last cancel check and held before the write",
        case.wait_marker("host.effect.hold_at_write", Duration::from_secs(10)),
        true,
    );
    r.eq("nothing is written yet", case.writes()?, 0u64);
    case.cancel()?;
    let timed_out = wait_until(Duration::from_secs(15), || {
        !case.records("abort_timeout").is_empty()
    });
    r.eq(
        "the stop timed out while the effect was still in the executor",
        timed_out,
        true,
    );
    r.eq(
        "still nothing written when the stop timed out",
        case.writes()?,
        0u64,
    );
    std::thread::sleep(Duration::from_millis(300));
    r.eq(
        "the Host does not call execution quiescent while the effect is running",
        case.records("quiescence_proven").len(),
        0usize,
    );
    case.release("host.effect.hold_at_write")?;
    let run = case.finish(running, Duration::from_secs(30))?;
    check_exit(r, "the run", &run, 10, "needs attention");
    let order = [
        "abort_sent",
        "abort_accepted",
        "abort_timeout",
        "effect_completed",
        "quiescence_proven",
    ];
    let seqs: Vec<Option<u64>> = order
        .iter()
        .map(|kind| case.seq_of(kind, |_| true))
        .collect();
    r.check(
        "ledger order: abort_sent, abort_accepted, abort_timeout, effect_completed, quiescence_proven",
        seqs.iter().all(Option::is_some) && seqs.windows(2).all(|pair| pair[0] < pair[1]),
        json!(seqs),
    );
    let quiescence = case
        .records("quiescence_proven")
        .first()
        .cloned()
        .unwrap_or(Value::Null);
    r.eq(
        "quiescence was recorded with no open effect and the driver gone",
        json!([quiescence["openEffects"], quiescence["driverExited"]]),
        json!([0, true]),
    );
    let status = case.status()?;
    r.eq(
        "the write that raced the stop has its receipt",
        &effect(&status, 0)["state"],
        "completed",
    );
    r.eq(
        "the mission is not reported cancelled: it needs attention, with the reason",
        phase(&status),
        json!(["needs_attention", "cancellation_timeout"]),
    );
    check_writes(r, "after the run", &case, 1)?;
    std::thread::sleep(Duration::from_millis(300));
    r.eq(
        "no write happens after quiescence_proven",
        case.writes()?,
        1u64,
    );
    r.limit("The property that holds, and the one asserted: no fixture write happens after `quiescence_proven`, and a write that happens after the stop was sent has its receipt in the ledger before `quiescence_proven`. What does not hold, and is not claimed: that no write happens after `abort_sent`, `abort_accepted` or `abort_timeout`. An effect that is past the executor's last cancel check when the stop arrives is not withdrawn; it writes once and the Host waits for it.");
    r.limit("The executor is a thread of the Host stand-in. A real effect behind a confined process, and what it takes to prove that process quiescent, are not exercised.");
    Ok(())
}

// ----- r29 -------------------------------------------------------------------

pub fn r29(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let canary = [(
        "RIG_R1_CANARY_VARIABLE",
        "canary-value-of-the-hosts-environment",
    )];
    let host_fault = "host.effect.after_apply=kill";

    // (a) The default binaries with the fault variables set.
    let a = Case::new(r, bins, "default-build-with-fault-variables")?;
    a.init(&two_writes())?;
    let driver_fault = format!(
        "driver.tool.after_receipt=kill,driver.local_model={}",
        a.state.display()
    );
    let running = a.spawn_with(Build::Default, host_fault, &driver_fault, None, &canary)?;
    let run = a.finish(running, Duration::from_secs(60))?;
    check_exit(r, "a", &run, 0, "completed");
    r.eq(
        "a: no fault point left a marker",
        std::fs::read_dir(&a.faults).map_or(0, Iterator::count),
        0usize,
    );
    let environment = a.driver_diag("environment");
    r.eq(
        "a: the driver process saw no environment variable at all, and is a default build",
        json!([
            environment.len(),
            environment
                .first()
                .map_or(Value::Null, |e| e["variables"].clone()),
            environment
                .first()
                .map_or(Value::Null, |e| e["faultBuild"].clone())
        ]),
        json!([1, [], false]),
    );
    r.eq(
        "a: every model request went through the Host's gateway",
        pluck(&a.driver_diag("transport_send"), "topology"),
        json!(["host_gateway", "host_gateway", "host_gateway"]),
    );
    r.eq(
        "a: the Host counted the three requests the provider received",
        json!([
            a.status()?["model"]["physicalAttempts"],
            provider_counts(&a)?.1
        ]),
        json!([3, [1, 1, 1]]),
    );
    check_writes(r, "a", &a, 2)?;

    // (b) Control: the same variables arm the fault build.
    let b = Case::new(r, bins, "fault-build-with-the-same-variables")?;
    b.init(&two_writes())?;
    let running = b.spawn_with(Build::Faults, host_fault, "", None, &canary)?;
    let run = b.finish(running, Duration::from_secs(60))?;
    r.eq(
        "b: the fault build's Host was SIGKILLed at the armed point",
        json!([run.code, b.marker("host.effect.after_apply")]),
        json!([-9, true]),
    );
    r.eq(
        "b: the fault build's driver saw its two fault variables and nothing else",
        b.driver_diag("environment")
            .first()
            .map_or(Value::Null, |e| e["variables"].clone()),
        json!(["RIG_R1_DRIVER_FAULT", "RIG_R1_FAULT_DIR"]),
    );

    // (c) The environment block the Host gives the process it starts as
    //     driver, as the kernel shows it. The "driver" here is a shell
    //     script that copies its own initial environment and exits.
    let probe = r.dir.join("probe-driver.sh");
    std::fs::write(
        &probe,
        "#!/bin/sh\n/bin/cat \"/proc/$$/environ\" > \"$2/environ.bin\"\n",
    )
    .map_err(|error| error.to_string())?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| error.to_string())?;
    }
    for (build, name, expected) in [
        (Build::Default, "environment-block-default-build", json!([])),
        (
            Build::Faults,
            "environment-block-fault-build",
            json!(["RIG_R1_DRIVER_FAULT", "RIG_R1_FAULT_DIR"]),
        ),
    ] {
        let c = Case::new(r, bins, name)?;
        c.init(&one_write())?;
        let running = c.spawn_with(
            build,
            host_fault,
            "driver.tool.after_receipt=kill",
            Some(&probe),
            &canary,
        )?;
        let run = c.finish(running, Duration::from_secs(30))?;
        r.eq(
            &format!("{name}: the stand-in said nothing and the Host reported the driver lost"),
            run.code,
            12,
        );
        let block = std::fs::read(c.state.join("driver/environ.bin"))
            .map_err(|error| format!("{name}: no environment block was captured: {error}"))?;
        let mut names: Vec<String> = block
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .map(|entry| {
                String::from_utf8_lossy(entry)
                    .split('=')
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect();
        names.sort();
        r.eq(
            &format!("{name}: the variables in the process's environment block"),
            json!(names),
            expected,
        );
        r.eq(
            &format!("{name}: the canary of the Host's environment is not in it"),
            String::from_utf8_lossy(&block).contains("canary"),
            false,
        );
    }

    // (d) The binaries. The names of the fault variables are not in the
    //     default ones.
    for (label, path, expected) in [
        ("default rig-host", &bins.host, false),
        ("default rig-driver", &bins.driver, false),
        ("fault rig-host", &bins.fault_host, true),
        ("fault rig-driver", &bins.fault_driver, true),
    ] {
        let found = [
            "RIG_R1_HOST_FAULT",
            "RIG_R1_DRIVER_FAULT",
            "RIG_R1_FAULT_DIR",
        ]
        .iter()
        .any(|needle| contains(path, needle));
        r.eq(
            &format!("d: {label} contains the name of a fault variable"),
            found,
            expected,
        );
    }

    // (e) What the driver can reach through libc. Rig compiles a loopback
    //     listener and a browser launcher into its library with every
    //     feature off. Whether they are in the driver is a question about
    //     the linked file: what a program calls in libc is listed in the
    //     undefined entries of its dynamic symbol table.
    let watched = |path: &Path| -> Result<Vec<String>, String> {
        Ok(imports(path)?
            .into_iter()
            .filter(|name| NETWORK_AND_PROCESS.contains(&name.as_str()))
            .collect())
    };
    for (label, path) in [
        ("default rig-driver", &bins.driver),
        ("fault rig-driver", &bins.fault_driver),
    ] {
        r.eq(
            &format!("e: {label} imports no socket or process-creation function of libc"),
            json!(watched(path)?),
            json!([]),
        );
    }
    let driver_imports = imports(&bins.driver)?;
    r.eq(
        "e: control: the same reading finds what the driver does import (getenv, write, rename)",
        json!(
            ["getenv", "write", "rename"]
                .iter()
                .map(|name| driver_imports.iter().any(|found| found == name))
                .collect::<Vec<_>>()
        ),
        json!([true, true, true]),
    );
    let host = watched(&bins.host)?;
    r.eq(
        "e: control: the same reading finds what the Host starts the driver with (execvp, posix_spawnp)",
        json!(
            ["execvp", "posix_spawnp"]
                .iter()
                .map(|name| host.iter().any(|found| found == name))
                .collect::<Vec<_>>()
        ),
        json!([true, true]),
    );
    r.observe(
        "number of names the default driver binary imports",
        driver_imports.len(),
    );
    r.observe(
        "functions of the watched list that the Host binary imports",
        json!(host),
    );
    r.observe(
        "provider strings found in the default driver binary",
        json!(
            [
                "xdg-open",
                "OPENAI_API_KEY",
                "ANTHROPIC_API_KEY",
                "api.openai.com",
                "api.anthropic.com"
            ]
            .iter()
            .filter(|needle| contains(&bins.driver, needle))
            .collect::<Vec<_>>()
        ),
    );

    r.limit("A cleared environment keeps the Host's variables from the driver process. It confines nothing else: the driver has the Host's user, working directory, file system and network namespace. No operating-system boundary is put around the driver here.");
    r.limit("Rig compiles its provider modules with every feature off, among them a loopback listener, a browser launcher and reads of API-key variables. Check (e) shows the linker left every socket and process-creation function out of this driver; provider tables and their strings are in it (see DEPENDENCIES.md). That is a property of what this driver calls, not a rule: a raw system call needs no libc function, and nothing confines the driver.");
    Ok(())
}

/// libc functions that create or use a socket, or start a program.
const NETWORK_AND_PROCESS: &[&str] = &[
    "socket",
    "socketpair",
    "bind",
    "listen",
    "accept",
    "accept4",
    "connect",
    "sendto",
    "sendmsg",
    "recvfrom",
    "recvmsg",
    "getaddrinfo",
    "execve",
    "execv",
    "execvp",
    "execvpe",
    "fexecve",
    "fork",
    "vfork",
    "posix_spawn",
    "posix_spawnp",
    "system",
    "popen",
];

/// One little-endian unsigned field of `bytes`.
fn le(bytes: &[u8], offset: usize, width: usize) -> Option<usize> {
    let field = bytes.get(offset..offset.checked_add(width)?)?;
    let mut value: u64 = 0;
    for (index, byte) in field.iter().enumerate() {
        value |= u64::from(*byte) << (8 * index);
    }
    usize::try_from(value).ok()
}

/// The names an ELF file imports: the undefined entries of its dynamic
/// symbol table (what `nm -D --undefined-only` prints). 64-bit little-endian
/// files only, which is what this workspace builds on Linux. The harness
/// reads the file itself, so no tool is needed.
fn imports(path: &Path) -> Result<Vec<String>, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let malformed = || {
        format!(
            "{}: not a 64-bit little-endian ELF file with a dynamic symbol table",
            path.display()
        )
    };
    if bytes.get(..6) != Some(&[0x7f, b'E', b'L', b'F', 2, 1][..]) {
        return Err(malformed());
    }
    // File header: where the section headers are, their size and number.
    let table = le(&bytes, 0x28, 8).ok_or_else(malformed)?;
    let entry = le(&bytes, 0x3a, 2).ok_or_else(malformed)?;
    let count = le(&bytes, 0x3c, 2).ok_or_else(malformed)?;
    let section = |index: usize, field: usize, width: usize| {
        le(
            &bytes,
            table
                .checked_add(index.checked_mul(entry)?)?
                .checked_add(field)?,
            width,
        )
    };
    // Section type 11 is the dynamic symbol table; its `link` field names
    // the string table its names are in.
    let dynsym = (0..count)
        .find(|index| section(*index, 4, 4) == Some(11))
        .ok_or_else(malformed)?;
    let symbols = section(dynsym, 24, 8).ok_or_else(malformed)?;
    let size = section(dynsym, 32, 8).ok_or_else(malformed)?;
    let strings = section(dynsym, 40, 4).ok_or_else(malformed)?;
    let names = section(strings, 24, 8).ok_or_else(malformed)?;
    let mut found = Vec::new();
    for index in 0..size / 24 {
        // One symbol: name offset (4 bytes), info, other, then the section
        // it is defined in (2 bytes at offset 6); 0 means undefined.
        let symbol = symbols.checked_add(index * 24).ok_or_else(malformed)?;
        let name = le(&bytes, symbol, 4).ok_or_else(malformed)?;
        let defined_in = le(&bytes, symbol + 6, 2).ok_or_else(malformed)?;
        if defined_in != 0 || name == 0 {
            continue;
        }
        let text = names
            .checked_add(name)
            .and_then(|start| bytes.get(start..))
            .ok_or_else(malformed)?;
        let end = text
            .iter()
            .position(|byte| *byte == 0)
            .ok_or_else(malformed)?;
        found.push(String::from_utf8_lossy(&text[..end]).into_owned());
    }
    found.sort();
    found.dedup();
    Ok(found)
}

/// Whether the file holds `needle`, by `grep -c -a -F`: a second program
/// reads the binary.
fn contains(path: &Path, needle: &str) -> bool {
    std::process::Command::new("grep")
        .args(["-c", "-a", "-F", "--", needle])
        .arg(path)
        .output()
        .is_ok_and(|output| output.status.success())
}

// ----- r30 -------------------------------------------------------------------

pub fn r30(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let pair = || {
        let mut m = mission(vec![
            json!({ "toolCalls": [{
                "callId": "call-1", "name": "fixture_append_pair",
                "arguments": { "line": "pair first", "second": "pair second" },
            }] }),
            text("done: a pair appended"),
        ]);
        m["tools"] = json!([{
            "name": "fixture_append_pair",
            "description": "Append two lines to the controlled fixture log, as two effects of one call.",
            "parameters": {
                "type": "object",
                "properties": { "line": { "type": "string" }, "second": { "type": "string" } },
                "required": ["line", "second"],
            },
            "method": "fixture.append",
            "effectKey": "append",
            "scope": "fixture/target.log",
            "deadlineMs": 5000,
            "moreEffects": [{ "effectKey": "append_second", "lineArgument": "second" }],
        }]);
        m
    };
    let task = tool_task_by_hand("s-1", REQUEST, 1, 0);
    let operations = [
        operation_by_hand("a-1", "s-1", &task, "append"),
        operation_by_hand("a-1", "s-1", &task, "append_second"),
    ];
    let wrote = |r: &mut Report, label: &str, case: &Case| {
        let written = fixture_lines(case);
        for (operation, line) in operations.iter().zip(["pair first", "pair second"]) {
            let found = written
                .iter()
                .find(|entry| entry["operationId"] == operation.as_str())
                .map_or(Value::Null, |entry| entry["line"].clone());
            r.eq(
                &format!("{label}: `{line}` is under its own operation id"),
                found,
                line,
            );
        }
    };

    // (a) One call, two effect slots.
    let a = Case::new(r, bins, "one-call-two-effects")?;
    a.init(&pair())?;
    let run = a.run("", "")?;
    check_exit(r, "a", &run, 0, "completed");
    let status = a.status()?;
    let listed = effects(&status);
    r.eq(
        "a: two effects of one tool task: the same tool-task id, derived by hand",
        pluck(&listed, "toolTaskId"),
        json!([task, task]),
    );
    r.eq(
        "a: with the two effect keys",
        pluck(&listed, "effectKey"),
        json!(["append", "append_second"]),
    );
    r.eq(
        "a: and two operation ids, derived by hand with the effect key",
        pluck(&listed, "operationId"),
        json!(operations),
    );
    r.check(
        "a: the two effects carry the same payload (the call's arguments); only the effect key separates them",
        listed.len() == 2 && listed[0]["payloadHash"] == listed[1]["payloadHash"],
        pluck(&listed, "payloadHash"),
    );
    wrote(r, "a", &a);
    let tasks = a.checkpoint().ok_or("no checkpoint")?.header["toolTasks"].clone();
    r.eq(
        "a: the driver's envelope holds one tool task with a receipt for each slot, the ones the Host recorded",
        json!([tasks.as_object().map_or(0, serde_json::Map::len), tasks["1:0"]["receipts"]]),
        json!([1, { "append": listed.first().map(|e| e["receiptDigest"].clone()), "append_second": listed.get(1).map(|e| e["receiptDigest"].clone()) }]),
    );
    check_writes(r, "a", &a, 2)?;

    // (b) The driver dies between the two slots.
    let b = Case::new(r, bins, "driver-lost-between-the-slots")?;
    b.init(&pair())?;
    let run = b.run("host.effect.after_receipt_commit.kill_driver", "")?;
    check_exit(r, "b run 1", &run, 12, "driver lost");
    check_writes(r, "b after the kill (first slot only)", &b, 1)?;
    let run = b.run("", "")?;
    check_exit(r, "b run 2", &run, 0, "completed");
    let keys = |generation: u64| -> Value {
        json!(
            b.frames(generation, "in")
                .iter()
                .filter(|frame| frame["method"] == "execution.request")
                .map(|frame| frame["params"]["effectKey"].clone())
                .collect::<Vec<_>>()
        )
    };
    r.eq(
        "b: the driver asked for the first slot, died, and asked for both again",
        json!([keys(1), keys(2)]),
        json!([["append"], ["append", "append_second"]]),
    );
    let status = b.status()?;
    r.eq(
        "b: the first slot was answered from its receipt, the second applied",
        json!([
            status["effects"]["replays"],
            pluck(&effects(&status), "replays")
        ]),
        json!([1, [1, 0]]),
    );
    wrote(r, "b", &b);
    check_writes(r, "b after the restart", &b, 2)?;

    // (c) The Host dies after the second slot's write and before its
    //     receipt.
    let c = Case::new(r, bins, "host-lost-in-the-second-slot")?;
    c.init(&pair())?;
    let run = c.run("host.effect.after_apply=kill@2", "")?;
    r.eq("c run 1: the Host was SIGKILLed", run.code, -9);
    check_writes(r, "c after the kill (both lines are on disk)", &c, 2)?;
    let run = c.run("", "")?;
    check_exit(r, "c run 2", &run, 10, "needs attention");
    let status = c.status()?;
    r.eq(
        "c: the first slot is completed, the second uncertain, the mission blocked",
        json!([pluck(&effects(&status), "state"), status["phaseReason"]]),
        json!([["completed", "uncertain"], "execution_uncertain"]),
    );
    let run = c.run("host.resume_when_blocked", "")?;
    check_exit(r, "c run 3, forced resume", &run, 10, "needs attention");
    let status = c.status()?;
    r.eq(
        "c: under a forced resume the first slot is replayed and the second answered as uncertain",
        json!([
            pluck(&effects(&status), "replays"),
            c.driver_diag("effect_refused")
                .last()
                .map_or(Value::Null, |record| json!([
                    record["effectKey"],
                    record["category"]
                ])),
        ]),
        json!([[1, 0], ["append_second", "execution_uncertain"]]),
    );
    check_writes(r, "c after the forced resume", &c, 2)?;

    r.limit("Contract row D2 is exercised for two effect slots in one tool task of one tool, both appends to the same fixture. A tool task that starts a nested tool task is not built and stays untested.");
    r.limit("The driver stores a tool task as answered only when every slot has a receipt. Between the slots the checkpoint says pending, and a restart asks for both again; the Host answers the first from its record.");
    Ok(())
}
