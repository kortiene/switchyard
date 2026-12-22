//! The experiments, by number, and the synthetic missions they run.

mod boundary;
mod control;
mod core;
mod crash;
mod extra;
mod revision;
mod round3;
mod wire;

use std::path::Path;
use std::time::Instant;

use serde_json::{Value, json};

use crate::kit::{Bins, Case, Report, Run, bins};

/// One experiment of the brief.
pub struct Experiment {
    pub id: &'static str,
    pub title: &'static str,
    /// How it is tested, in one or two sentences.
    pub method: &'static str,
    /// One of the fifteen mandatory experiments.
    pub mandatory: bool,
    pub run: fn(&mut Report, &Bins) -> Result<(), String>,
}

/// Every experiment, in the order of the brief.
pub fn all() -> Vec<Experiment> {
    vec![
        Experiment {
            id: "e01",
            title: "Normal mission completion",
            method: "Run a three-turn mission (two tool calls, one final answer) with no fault armed. Compare the Host ledger, Rig's own counts, the provider stub's request log and the independent fixture counter.",
            mandatory: true,
            run: core::e01,
        },
        Experiment {
            id: "e02",
            title: "Duplicate admission with identical payload",
            method: "(a) The driver sends the same execution.request twice (same tool task identity, same payload). (b) The Host sends the same runtime.submit twice. Each must produce one effect and return the original receipt.",
            mandatory: true,
            run: core::e02,
        },
        Experiment {
            id: "e03",
            title: "Reused identity with conflicting payload",
            method: "(a) The driver re-sends an effect's identity with different arguments. (b) The Host re-sends the submit request id with different content. Each must be rejected and write nothing.",
            mandatory: true,
            run: core::e03,
        },
        Experiment {
            id: "e04",
            title: "Crash before effect dispatch",
            method: "(a) SIGKILL the driver after its tool-task mapping is in the checkpoint and before execution.request is sent. (b) SIGKILL the Host after effect_mapped is in the ledger and before the executor is started. Restart in a new generation each time.",
            mandatory: true,
            run: core::e04,
        },
        Experiment {
            id: "e05",
            title: "Crash after the Host commits the write but before the driver receives its receipt",
            method: "The Host commits effect_completed (write done, receipt recorded) and SIGKILLs the driver before sending the reply. Inspect the durable state on both sides, then restart.",
            mandatory: true,
            run: crash::e05,
        },
        Experiment {
            id: "e06",
            title: "Restart from the same checkpoint in a new generation",
            method: "After the crash of e05, start generation 2 and show the new driver process read the very checkpoint file the dead one left, that Rig re-issued the same step from it, and that no earlier step was repeated.",
            mandatory: true,
            run: crash::e06,
        },
        Experiment {
            id: "e07",
            title: "Independent proof of exactly one fixture write and recovery of the original receipt",
            method: "After crash and restart, count physical writes with fixture-verify (reads the fixture file only) and compare the receipt the driver got in generation 2 with the one the ledger recorded in generation 1. Repeat with the driver killed after it received the receipt. Control: the counter detects a planted duplicate.",
            mandatory: true,
            run: crash::e07,
        },
        Experiment {
            id: "e08",
            title: "Stale-generation rejection",
            method: "In generation 2: replay every frame the generation-1 driver sent (requests, events and results) verbatim to the Host; have the Host send stale-generation and wrong-session requests on every runtime method to the driver; open the checkpoint directly as generation 1 and 2 after generation 2 owns it.",
            mandatory: true,
            run: crash::e08,
        },
        Experiment {
            id: "e09",
            title: "Unknown execution outcome without blind retry",
            method: "SIGKILL the Host (a) after effect_applying and before the write, (b) after the write and before the receipt. Restart: the effect must become uncertain and the mission blocked. Then force a resume and observe what the re-requested effect is answered with.",
            mandatory: true,
            run: crash::e09,
        },
        Experiment {
            id: "e10",
            title: "Cancellation during an active tool operation",
            method: "Hold the effect in the executor (before and, separately, after its write), cancel as the operator, and follow accepted -> settled -> quiescent in the ledger. Variants: a driver that keeps asking after the stop, a driver that ignores the stop, and a driver that reports the stop settled while its effect is still open.",
            mandatory: true,
            run: control::e10,
        },
        Experiment {
            id: "e11",
            title: "Interrupted model request and uncertain usage",
            method: "Kill the driver or the Host at five points around one model request, restart, and count that request at the provider stub, in the Host ledger and in Rig's own usage. One variant lets Rig's transport reach the provider without the Host.",
            mandatory: true,
            run: control::e11,
        },
        Experiment {
            id: "e12",
            title: "Incompatible checkpoint version or fingerprint",
            method: "Leave a mid-run checkpoint, then present fourteen incompatible variants of it (envelope version, schema and shape, an edited envelope field with and without its digest recomputed, fingerprint fields, Rig's own format number, an unknown Rig field, corruption, truncation, absence, another runtime build). Each must be refused with a reason and change nothing. With the right file back the default build stays blocked; only the fault build's test-only forced resume then completes the mission.",
            mandatory: true,
            run: control::e12,
        },
        Experiment {
            id: "e13",
            title: "Unauthorized tool or endpoint rejection",
            method: "(a) The driver forges effect requests outside the frozen catalog. (b) The model asks for a tool that was not advertised. (c) The driver advertises a tool outside the catalog. (d) The driver names another model route.",
            mandatory: true,
            run: boundary::e13,
        },
        Experiment {
            id: "e14",
            title: "Request accounting at the transport boundary",
            method: "Count every model request three ways (provider stub log, Host ledger, Rig) in a normal run, across a crash and restart, at the budget limit, and for a failure Rig classifies as retryable. Then show the one place the ledger over-counts.",
            mandatory: true,
            run: boundary::e14,
        },
        Experiment {
            id: "e15",
            title: "Checkpoint size limits and sensitive-data handling",
            method: "Measure checkpoint bytes at every save of a six-turn mission with 1 KiB provider bodies; enforce a byte bound; look for planted canary strings in the stored checkpoint and ledger; export redacted evidence and scan it.",
            mandatory: true,
            run: boundary::e15,
        },
        Experiment {
            id: "x16",
            title: "Extra: crash around submission admission (contract rows A3, A4)",
            method: "SIGKILL the driver just before and just after it durably admits the submission; restart and show inspect decides between resend and acknowledge.",
            mandatory: false,
            run: extra::x16,
        },
        Experiment {
            id: "x17",
            title: "Extra: two tool calls in one turn with the same provider call id",
            method: "One model turn returns two calls that share a call id. Show two distinct identities derived from position alone, two writes, and that the id Rig mints for the repeated call is random and part of no identity; then crash after the first receipt, and before the response is stored, and restart.",
            mandatory: false,
            run: extra::x17,
        },
        Experiment {
            id: "x18",
            title: "Extra: the pins and the dependency boundary",
            method: "Read Cargo.lock: rig-agent and rig-core resolve to exactly 0.47.2, and the Host stand-in's dependency closure contains no Rig crate.",
            mandatory: false,
            run: extra::x18,
        },
        Experiment {
            id: "r19",
            title: "Revision 2: tool-task identity from durable position only (R-01, R-19)",
            method: "One model turn returns three calls with a provider id, no id and the same id again. Derive every identity by hand from session, request, turn and slot and compare; restart with one call answered, and with the response not yet stored; change the session id.",
            mandatory: false,
            run: revision::r19,
        },
        Experiment {
            id: "r20",
            title: "Revision 2: a stale checkpoint is refused (R-01)",
            method: "For unique, repeated and missing provider call ids: save an early checkpoint, let both effects complete, put the early checkpoint back and start again. The Host must refuse it as stale_checkpoint and replay nothing. Then switch the Host's checkpoint judgement off and measure the identity layer alone.",
            mandatory: false,
            run: revision::r20,
        },
        Experiment {
            id: "r21",
            title: "Revision 2: a sibling state directory's checkpoint is refused (R-02)",
            method: "Two state directories with the same mission, attempt and session ids. Copy the sibling's checkpoint over the victim's, once from a finished sibling and once from a sibling stopped at the same step, and start the victim. Then put the victim's own checkpoint back: the default build stays blocked; only the fault build's test-only forced resume completes the mission.",
            mandatory: false,
            run: revision::r21,
        },
        Experiment {
            id: "r22",
            title: "Revision 2: crash windows of the checkpoint protocol (R-15)",
            method: "SIGKILL the driver or the Host at five points between writing a checkpoint, recording it at the Host and putting it in place, at two different saves; restart and count writes, replays and refusals. Plant leftovers of killed atomic writes.",
            mandatory: false,
            run: revision::r22,
        },
        Experiment {
            id: "r23",
            title: "Revision 2: a completion the Host's record does not support is refused (R-02, N10)",
            method: "The driver reports run.completed in the current generation (a) before any model turn, (b) after the model asked for a tool and before any effect, (c) while an effect it asked for is still open.",
            mandatory: false,
            run: revision::r23,
        },
        Experiment {
            id: "r24",
            title: "Revision 2: forged effect requests for a tool in the catalog (R-03)",
            method: "Send effect requests for the catalog tool that the model did not ask for: two injected before any model turn, six beside the real request (no position, a made-up id, a slot or turn that is not on record, other arguments, another request id).",
            mandatory: false,
            run: revision::r24,
        },
        Experiment {
            id: "r25",
            title: "Revision 2: a wrong payload hash and a conflicting model request (R-05: N11, N12)",
            method: "(a) The driver states the real effect request with a payload hash that is not its payload's. (b) The driver re-uses a model request id with another payload.",
            mandatory: false,
            run: revision::r25,
        },
        Experiment {
            id: "r26",
            title: "Revision 2: an uncertain model attempt counts against the budget (R-05: N6)",
            method: "Limit of three model requests for a three-turn mission, re-send allowed by policy. Kill the Host after the first request reached the provider; restart and count requests at the provider against the limit.",
            mandatory: false,
            run: revision::r26,
        },
        Experiment {
            id: "r27",
            title: "Revision 2: a lost, altered or removed ledger tail, while the head record survives (R-04, N-07)",
            method: "After a write with no receipt: alter one byte of the last ledger record, remove it, cut it in half, remove the head record. Also: a torn append, a kill between a record and its head record, and a well-formed record of an unknown type. Revision 3 adds: the head record cut short, the head record two records behind, and a last record re-chained to another predecessor with its digest and the head made to agree.",
            mandatory: false,
            run: revision::r27,
        },
        Experiment {
            id: "r28",
            title: "Revision 2: a write racing the stop (R-09)",
            method: "Hold an effect past the executor's last cancel check, cancel, let the stop time out, then let the write happen. Follow the order of the ledger records up to quiescence.",
            mandatory: false,
            run: revision::r28,
        },
        Experiment {
            id: "r29",
            title: "Revision 2: the default build cannot be armed by environment (R-07, R-14)",
            method: "Run the default binaries with the fault variables and a canary variable set; compare with the fault build; capture the environment block of the process the Host starts as driver; look for the fault variable names in the binaries.",
            mandatory: false,
            run: revision::r29,
        },
        Experiment {
            id: "r30",
            title: "Revision 2: two effect slots in one tool task (R-06, contract row D2)",
            method: "A catalog tool with two effect slots. One call: two effects with one tool-task id and two operation ids. Kill the driver between the slots, and the Host inside the second slot; restart.",
            mandatory: false,
            run: revision::r30,
        },
        Experiment {
            id: "r31",
            title: "Revision 3: a cancel settles when an effect is mapped and not started (N-02)",
            method: "SIGKILL the Host after it mapped an effect and before it dispatched it. Cancel. One start of the default build must end cancelled with the effect withdrawn and nothing written. Then the same with the Host killed between the record of the stop and the withdrawal.",
            mandatory: false,
            run: round3::r31,
        },
        Experiment {
            id: "r32",
            title: "Revision 3: `rig-host cancel` refuses what no run would record; unknown arguments are refused (N-05, N-12)",
            method: "Run `rig-host cancel` on a blocked, a completed and a cancelled mission, with a lost ledger tail, and on a mission that looks live and blocks at its next start. Pass each command an argument it does not know.",
            mandatory: false,
            run: round3::r32,
        },
        Experiment {
            id: "r33",
            title: "Revision 3: the next turn is refused until every tool call of the turn before has a receipt (N-03)",
            method: "A fault-build driver does not ask the Host for an effect and hands the model a result of its own, at turn 1 and at turn 2. The Host must refuse the following model request. A third case measures the limit inside one turn. A fourth does the same after a Host kill left the effect on record as mapped: an effect on record is not a receipt.",
            mandatory: false,
            run: round3::r33,
        },
        Experiment {
            id: "r34",
            title: "Revision 3: a driver report does not complete a blocked mission, nor block a completed one (N-04)",
            method: "A fault-build driver has a checkpoint record refused, which blocks the mission, and reports completion in the same session; reports completion before the submit is acknowledged; reports a block after the completion.",
            mandatory: false,
            run: round3::r34,
        },
        Experiment {
            id: "k35",
            title: "KNOWN LIMIT, not a guarantee: a ledger that loses its last record together with its head, or is restored from an earlier copy, repeats the write (N-01)",
            method: "Kill the Host after a write, remove the last ledger record and put the head record back by one; and, separately, put the ledger and driver directories back to an earlier copy after the mission completed. Record what the default build then does. This experiment passes when the write IS repeated: it asserts the measured limit.",
            mandatory: false,
            run: round3::k35,
        },
        Experiment {
            id: "r36",
            title: "Revision 3: a request or a session that does not stand on the recorded checkpoint (N-09)",
            method: "A fault-build driver sends the real effect request and the real model request with no checkpoint reference and with three wrong ones; opens on a checkpoint it never had recorded; offers a checkpoint record that skips a sequence number.",
            mandatory: false,
            run: round3::r36,
        },
        Experiment {
            id: "r37",
            title: "Revision 3: a turn asked out of order (N-09)",
            method: "A fault-build driver asks for turn 2 before turn 1, for turn 3 before turn 2, and for turn 2 before the effect of turn 1 has its receipt. Each request is otherwise in order. The honest run then goes on.",
            mandatory: false,
            run: round3::r37,
        },
        Experiment {
            id: "r38",
            title: "Revision 3: two identical calls in one turn, and a yield order that differs from the recorded order (N-09, N-10)",
            method: "One turn with two calls of the same tool with the same arguments, without and with a driver crash between them. Then SIMULATED: the fault build reverses the list of calls Rig yields.",
            mandatory: false,
            run: round3::r38,
        },
        Experiment {
            id: "r39",
            title: "Revision 3: a failed model attempt is counted (N-09)",
            method: "A mission whose second turn fails at the provider stub, with a limit of two requests. Compare the Host's count of physical attempts with the provider's own log, before and after a forced resume (fault build).",
            mandatory: false,
            run: round3::r39,
        },
        Experiment {
            id: "r40",
            title: "Revision 3: no effect is admitted or started while the mission is blocked (N-09)",
            method: "A fault-build driver has a checkpoint record refused, which blocks the mission, and then asks for its effect all the same: once for a new effect, once for an effect a previous generation mapped and did not start.",
            mandatory: false,
            run: round3::r40,
        },
        Experiment {
            id: "r41",
            title: "Revision 3: which build served each generation is on the Host's record (N-06, N-09)",
            method: "Run the default build, the fault build with nothing armed, both in turn over one attempt, and a default Host with the fault-build driver. Read the driver's diagnostics and the Host's ledger.",
            mandatory: false,
            run: round3::r41,
        },
        Experiment {
            id: "x42",
            title: "Exploratory, SIMULATED and offline: the order in which Rig yields tool calls assembled from hand-written OpenAI replies (N-10)",
            method: "Run `rig-wire-probe`: nine hand-written replies in the OpenAI chat-completions and Responses formats, whole and streamed, some with their tool calls out of index order and some with two identical calls, through `rig_core::wire::decode_reply` and then `AgentRun`. Compare the order Rig yields with the two orders a Host could read off the raw frames. No Host, no driver, no provider, no socket.",
            mandatory: false,
            run: wire::x42,
        },
    ]
}

/// Run one experiment into `<out>/<id>/` and write its `report.json`.
pub fn execute(experiment: &Experiment, out: &Path) -> Result<Report, String> {
    let mut report = Report::new(experiment.id, experiment.title, experiment.method, out)?;
    let started = Instant::now();
    // A scenario that panics is a failed experiment with a report, like any
    // other: the panic is caught and recorded, and the remaining experiments
    // still run.
    let outcome = bins().and_then(|bins| {
        let run = std::panic::AssertUnwindSafe(|| (experiment.run)(&mut report, &bins));
        std::panic::catch_unwind(run).unwrap_or_else(|panic| {
            let text = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
                .unwrap_or_else(|| "no message".to_owned());
            Err(format!("the scenario panicked: {text}"))
        })
    });
    match outcome {
        Ok(()) => {}
        // A scenario that could not run to its end is a failure, with the
        // reason, never a pass on the checks that happened to run first.
        Err(detail) => report.check("the scenario ran to its end", false, detail),
    }
    report.seconds = started.elapsed().as_secs_f64();
    report.note(&format!(
        "STATUS {} in {:.3}s",
        report.status(),
        report.seconds
    ));
    let text =
        serde_json::to_string_pretty(&report.to_json()).map_err(|error| error.to_string())?;
    std::fs::write(report.dir.join("report.json"), text).map_err(|error| error.to_string())?;
    Ok(report)
}

/// Run these experiments into `out`, print one line each and write
/// `<out>/results.json`. Returns whether every one of them passed.
///
/// An experiment that panics, or that cannot be set up or recorded, is a
/// FAIL entry in `results.json`; the others still run.
pub fn run_all(experiments: &[Experiment], out: &Path) -> Result<bool, String> {
    let started = Instant::now();
    let mut reports: Vec<Value> = Vec::new();
    let mut counts = std::collections::BTreeMap::<&'static str, u64>::new();
    for experiment in experiments {
        let report = match execute(experiment, out) {
            Ok(report) => report,
            Err(error) => {
                eprintln!("rig-experiments: {}: {error}", experiment.id);
                println!(
                    "{} {:<10} {:>7.2}s  {:>3} checks  {}",
                    experiment.id, "FAIL", 0.0, 1, experiment.title
                );
                println!("    FAILED CHECK: the experiment ran and was recorded: {error}");
                *counts.entry("FAIL").or_default() += 1;
                reports.push(json!({
                    "id": experiment.id, "title": experiment.title, "method": experiment.method,
                    "status": "FAIL", "seconds": 0.0, "mandatory": experiment.mandatory,
                    "checks": [{ "name": "the experiment ran and was recorded", "ok": false, "detail": error }],
                    "checksPassed": 0, "checksFailed": 1,
                }));
                continue;
            }
        };
        println!(
            "{} {:<10} {:>7.2}s  {:>3} checks  {}",
            report.id,
            report.status(),
            report.seconds,
            report.checks.len(),
            report.title
        );
        for failure in report.failures() {
            println!("    FAILED CHECK: {failure}");
        }
        *counts.entry(report.status()).or_default() += 1;
        let mut value = report.to_json();
        value["mandatory"] = json!(experiment.mandatory);
        reports.push(value);
    }
    let all_passed = counts.iter().all(|(status, _)| *status == "PASS");
    let results = json!({
        "schema": "rig-r1.results.v1",
        "issue": 261,
        "rig": { "rigAgent": "0.47.2", "rigCore": "0.47.2" },
        "unixTime": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        "seconds": (started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0,
        "summary": counts,
        "allPassed": all_passed,
        "experiments": reports,
    });
    let text = serde_json::to_string_pretty(&results).map_err(|error| error.to_string())?;
    std::fs::write(out.join("results.json"), text).map_err(|error| error.to_string())?;
    println!(
        "summary: {} in {:.2}s -> {}",
        json!(counts),
        started.elapsed().as_secs_f64(),
        out.join("results.json").display()
    );
    Ok(all_passed)
}

/// Run the experiment with this id.
pub fn execute_id(id: &str, out: &Path) -> Result<Report, String> {
    let experiment = all()
        .into_iter()
        .find(|experiment| experiment.id == id)
        .ok_or(format!("no experiment `{id}`"))?;
    execute(&experiment, out)
}

// ----- synthetic missions --------------------------------------------------

/// One model turn that calls the fixture tool once.
pub fn call(call_id: &str, line: &str) -> Value {
    json!({ "toolCalls": [{ "callId": call_id, "name": "fixture_append", "arguments": { "line": line } }] })
}

/// One model turn that answers with text and ends the run.
pub fn text(text: &str) -> Value {
    json!({ "text": text })
}

/// A synthetic mission whose model follows `turns`.
pub fn mission(turns: Vec<Value>) -> Value {
    json!({
        "missionId": "m-rig-r1",
        "attemptId": "a-1",
        "sessionId": "s-1",
        "prompt": "Append the synthetic lines to the fixture log, then report.",
        "preamble": "You are a synthetic test agent. Nothing here is real.",
        "maxTurns": turns.len() + 2,
        "tools": [{
            "name": "fixture_append",
            "description": "Append one line to the controlled fixture log.",
            "parameters": {
                "type": "object",
                "properties": { "line": { "type": "string" } },
                "required": ["line"],
            },
            "method": "fixture.append",
            "effectKey": "append",
            "scope": "fixture/target.log",
            "deadlineMs": 5000,
        }],
        "model": { "route": "stub://model/synthetic-1", "label": "synthetic-1" },
        "limits": { "maxModelRequests": 16, "maxCheckpointBytes": 262_144, "abortDeadlineMs": 2000 },
        "policy": { "resendUncertainModelRequests": false },
        "script": { "turns": turns },
    })
}

/// The mission most crash experiments use: two tool turns, then the answer.
pub fn two_writes() -> Value {
    mission(vec![
        call("call-1", "synthetic line one"),
        call("call-2", "synthetic line two"),
        text("done: two lines appended"),
    ])
}

/// One tool turn, then the answer.
pub fn one_write() -> Value {
    mission(vec![
        call("call-1", "synthetic line one"),
        text("done: one line appended"),
    ])
}

// ----- shared checks -------------------------------------------------------

/// The effects the Host's ledger knows, in mapping order.
pub fn effects(status: &Value) -> Vec<Value> {
    status["effects"]["list"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// The `index`th effect the Host's ledger knows, or null if there is none.
/// A check against null fails; indexing a missing effect would panic.
pub fn effect(status: &Value, index: usize) -> Value {
    effects(status).get(index).cloned().unwrap_or(Value::Null)
}

/// Whether the fixture holds exactly `expected` lines and no operation id
/// more than once.
pub fn check_writes(
    report: &mut Report,
    label: &str,
    case: &Case,
    expected: u64,
) -> Result<Value, String> {
    let fixture = case.fixture()?;
    report.eq(
        &format!("{label}: physical fixture writes (independent counter)"),
        &fixture["physicalWrites"],
        expected,
    );
    let once = fixture["writesByKey"]
        .as_object()
        .is_some_and(|map| map.values().all(|count| count == 1));
    report.check(
        &format!("{label}: no operation id was written more than once (independent counter)"),
        once,
        &fixture["writesByKey"],
    );
    report.eq(
        &format!("{label}: the fixture file is well formed"),
        &fixture["ok"],
        true,
    );
    Ok(fixture)
}

pub fn check_exit(report: &mut Report, label: &str, run: &Run, code: i32, meaning: &str) {
    report.eq(
        &format!("{label}: host exit code is {code} ({meaning})"),
        run.code,
        code,
    );
    report.eq(
        &format!("{label}: no driver process had to be killed by the harness"),
        run.orphans_killed,
        0u64,
    );
}

/// The model request ids the provider stub received, with how many times.
pub fn provider_counts(case: &Case) -> Result<(u64, Vec<u64>), String> {
    let provider = case.provider()?;
    let per_id = provider["writesByKey"]
        .as_object()
        .map(|map| map.values().filter_map(Value::as_u64).collect())
        .unwrap_or_default();
    Ok((
        provider["physicalWrites"].as_u64().unwrap_or(u64::MAX),
        per_id,
    ))
}
