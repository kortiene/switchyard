//! Experiments 10–12: cancellation, interrupted model requests, and
//! incompatible checkpoints.

use std::time::Duration;

use serde_json::{Value, json};

use super::core::count_requests;
use super::{call, check_exit, check_writes, effect, mission, one_write, provider_counts, text};
use crate::kit::{Bins, Case, Report, wait_until};

const HOLD_BEFORE: &str = "host.effect.hold_before_apply";
const HOLD_AFTER: &str = "host.effect.hold_after_apply";

/// Whether the ledger's first records of these types appear in this order.
fn in_order(case: &Case, kinds: &[&str]) -> (bool, Value) {
    let seqs: Vec<Option<u64>> = kinds
        .iter()
        .map(|kind| case.seq_of(kind, |_| true))
        .collect();
    let ordered = seqs.iter().all(Option::is_some) && seqs.windows(2).all(|pair| pair[0] < pair[1]);
    let detail = kinds
        .iter()
        .zip(&seqs)
        .map(|(kind, seq)| json!([kind, seq]))
        .collect::<Vec<_>>();
    (ordered, json!(detail))
}

pub fn e10(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let limit = Duration::from_secs(20);

    // (a) Cancel while the effect is in the executor and has not written.
    let a = Case::new(r, bins, "cancel-before-the-write")?;
    a.init(&one_write())?;
    let running = a.spawn(&format!("{HOLD_BEFORE}=gate"), "")?;
    r.eq(
        "a: the effect is in the executor, held before its write",
        a.wait_marker(HOLD_BEFORE, limit),
        true,
    );
    r.eq(
        "a: the ledger says applying",
        &effect(&a.status()?, 0)["state"],
        "applying",
    );
    check_writes(r, "a before the cancel", &a, 0)?;
    a.cancel()?;
    let run = a.finish(running, Duration::from_secs(30))?;
    check_exit(r, "a", &run, 11, "cancelled");
    let status = a.status()?;
    r.eq("a: mission phase", &status["phase"], "cancelled");
    r.eq(
        "a: the effect settled as not_applied, with a reason",
        &effect(&status, 0)["state"],
        "not_applied",
    );
    r.observe("a_effect_reason", &effect(&status, 0)["reason"]);
    let (ordered, detail) = in_order(
        &a,
        &[
            "abort_sent",
            "abort_accepted",
            "abort_settled",
            "quiescence_proven",
        ],
    );
    r.check(
        "a: ledger order: stop sent < accepted < stop settled < quiescence proven",
        ordered,
        detail,
    );
    // The Host withdraws its own executor's effect on the operator's cancel;
    // that races with the driver's acceptance and may land on either side.
    let (ordered, detail) = in_order(
        &a,
        &["abort_sent", "effect_not_applied", "quiescence_proven"],
    );
    r.check(
        "a: ledger order: stop sent < effect settled < quiescence proven",
        ordered,
        detail,
    );
    let quiescence = a
        .records("quiescence_proven")
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    r.eq(
        "a: quiescence was proven by the Host with the driver process reaped",
        &quiescence["driverExited"],
        true,
    );
    r.eq("a: and with no open effect", &quiescence["openEffects"], 0);
    let cancelled_at = a.seq_of("phase", |body| body["phase"] == "cancelled");
    r.check(
        "a: `cancelled` was recorded only after quiescence was proven",
        cancelled_at > a.seq_of("quiescence_proven", |_| true),
        json!(cancelled_at),
    );
    let checkpoint = a.checkpoint().ok_or("no checkpoint")?;
    r.eq(
        "a: the driver's envelope says cancelled",
        &checkpoint.header["status"],
        "cancelled",
    );
    let stop: Value = serde_json::from_slice(
        &std::fs::read(a.state.join("driver/stop.json")).unwrap_or_default(),
    )
    .unwrap_or(Value::Null);
    r.eq(
        "a: the driver's durable stop record is settled",
        &stop["state"],
        "settled",
    );
    let rig_state = checkpoint.run["state"]
        .as_object()
        .and_then(|state| state.keys().next().cloned())
        .or_else(|| checkpoint.run["state"].as_str().map(str::to_owned));
    r.observe("a_rig_run_state_after_cancel", json!(rig_state));
    r.check(
        "a: Rig's own run state has no cancelled state: it is still mid-run",
        rig_state.as_deref() == Some("ExecutingTools"),
        json!(rig_state),
    );
    std::thread::sleep(Duration::from_millis(300));
    check_writes(r, "a 300 ms after the cancel was confirmed", &a, 0)?;

    // Terminal for the Host: another run starts nothing.
    let again = a.run("", "")?;
    check_exit(
        r,
        "a run 2 on the cancelled mission",
        &again,
        11,
        "cancelled",
    );
    r.eq(
        "a: run 2 started no driver",
        a.state.join("host/frames-gen2.jsonl").exists(),
        false,
    );
    // Terminal for the driver too: even asked directly, it does not continue.
    let (frozen, digest) = a.frozen();
    let mut driver = a.direct_driver("")?;
    driver.call("runtime.hello", None, json!({}))?;
    let binding = a.binding(3);
    let opened = driver.call(
        "runtime.open",
        Some(&binding),
        json!({ "requireExisting": true, "frozen": frozen, "frozenDigest": digest }),
    )?;
    r.eq(
        "a: a later generation can still open the cancelled checkpoint",
        opened["error"].is_null(),
        true,
    );
    let resumed = driver.call(
        "runtime.continue",
        Some(&binding),
        json!({ "requestId": "a-1:c-submit-1" }),
    )?;
    r.eq(
        "a: asked to continue, the driver refuses with",
        &resumed["error"]["category"],
        "stopping",
    );
    driver.close()?;
    check_writes(r, "a after the refused continue", &a, 0)?;

    // (b) Cancel after the write, before its receipt is committed.
    let b = Case::new(r, bins, "cancel-after-the-write")?;
    b.init(&one_write())?;
    let running = b.spawn(&format!("{HOLD_AFTER}=gate"), "")?;
    r.eq(
        "b: the effect wrote and is held before the Host learns of it",
        b.wait_marker(HOLD_AFTER, limit),
        true,
    );
    check_writes(r, "b before the cancel", &b, 1)?;
    b.cancel()?;
    let accepted = wait_until(limit, || !b.records("abort_accepted").is_empty());
    r.eq(
        "b: the driver accepted the stop while the effect was still open",
        accepted,
        true,
    );
    r.eq(
        "b: at that moment the effect is still applying",
        &effect(&b.status()?, 0)["state"],
        "applying",
    );
    r.eq(
        "b: and the Host has not claimed quiescence",
        b.records("quiescence_proven").len(),
        0usize,
    );
    r.eq(
        "b: nor a settled stop",
        b.records("abort_settled").len(),
        0usize,
    );
    check_writes(r, "b when the stop was accepted", &b, 1)?;
    b.release(HOLD_AFTER)?;
    let run = b.finish(running, Duration::from_secs(30))?;
    check_exit(r, "b", &run, 11, "cancelled");
    let status = b.status()?;
    r.eq(
        "b: the effect that had written settled as completed, with its receipt",
        &effect(&status, 0)["state"],
        "completed",
    );
    let (ordered, detail) = in_order(
        &b,
        &[
            "abort_sent",
            "abort_accepted",
            "effect_completed",
            "abort_settled",
            "quiescence_proven",
        ],
    );
    r.check("b: ledger order: stop sent < accepted < receipt committed < stop settled < quiescence proven", ordered, detail);
    let fixture = check_writes(r, "b after the cancel was confirmed", &b, 1)?;
    r.eq(
        "b: the receipt names the line physically there",
        &effect(&status, 0)["receipt"]["result"]["lineDigest"],
        &fixture["lineDigests"][0],
    );
    r.eq(
        "b: the driver stored the receipt before it settled the stop",
        &b.checkpoint().ok_or("no checkpoint")?.header["toolTasks"]["1:0"]["state"],
        "answered",
    );
    r.eq(
        "b: no model request followed the cancel",
        b.provider_requests()?,
        1u64,
    );

    // (c) A driver that keeps asking after it accepted the stop.
    let c = Case::new(r, bins, "requests-after-the-stop")?;
    c.init(&one_write())?;
    let running = c.spawn(
        &format!("{HOLD_BEFORE}=gate"),
        "driver.late_request_after_abort",
    )?;
    r.eq(
        "c: the effect is held before its write",
        c.wait_marker(HOLD_BEFORE, limit),
        true,
    );
    c.cancel()?;
    let run = c.finish(running, Duration::from_secs(30))?;
    check_exit(r, "c", &run, 11, "cancelled");
    let late = c.driver_diag("late_request");
    r.eq(
        "c: the driver asked for an effect and a model request after accepting the stop",
        late.len(),
        2usize,
    );
    r.check(
        "c: the Host refused both with `stopping`",
        late.len() == 2 && late.iter().all(|record| record["outcome"] == "stopping"),
        json!(late),
    );
    r.eq(
        "c: the Host recorded both refusals",
        c.host_diag("refused_while_stopping").len() >= 2,
        true,
    );
    r.eq(
        "c: no effect was created for the late request",
        c.records("effect_mapped").len(),
        1usize,
    );
    check_writes(r, "c", &c, 0)?;
    r.eq(
        "c: the provider stub saw no request after the stop",
        c.provider_requests()?,
        1u64,
    );

    // (d) A driver that ignores the stop.
    let d = Case::new(r, bins, "driver-ignores-the-stop")?;
    let mut ignoring = one_write();
    ignoring["limits"]["abortDeadlineMs"] = json!(600);
    d.init(&ignoring)?;
    let running = d.spawn(&format!("{HOLD_BEFORE}=gate"), "driver.ignore_abort")?;
    r.eq(
        "d: the effect is held before its write",
        d.wait_marker(HOLD_BEFORE, limit),
        true,
    );
    d.cancel()?;
    let run = d.finish(running, Duration::from_secs(30))?;
    check_exit(r, "d", &run, 10, "needs attention");
    let status = d.status()?;
    r.eq(
        "d: mission phase is not `cancelled`",
        &status["phase"],
        "needs_attention",
    );
    r.eq(
        "d: because of",
        &status["phaseReason"],
        "cancellation_timeout",
    );
    r.eq(
        "d: the stop was never accepted",
        d.records("abort_accepted").len(),
        0usize,
    );
    r.eq(
        "d: the Host recorded the timeout",
        &d.records("abort_timeout")
            .into_iter()
            .next()
            .unwrap_or(Value::Null)["category"],
        "cancellation_timeout",
    );
    let exited = d
        .host_diag("driver_exited")
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    r.eq(
        "d: the Host killed the driver (signal 9)",
        exited["status"]
            .as_str()
            .unwrap_or_default()
            .contains("signal: 9"),
        true,
    );
    r.eq(
        "d: the held effect was withdrawn by the Host's executor",
        &effect(&status, 0)["state"],
        "not_applied",
    );
    check_writes(r, "d", &d, 0)?;
    // (e) A driver that claims it has settled while its effect is still open.
    let e = Case::new(r, bins, "driver-claims-settled-early")?;
    e.init(&one_write())?;
    let running = e.spawn(&format!("{HOLD_AFTER}=gate"), "driver.claim_settled_early")?;
    r.eq(
        "e: the effect wrote and is held before the Host learns of it",
        e.wait_marker(HOLD_AFTER, limit),
        true,
    );
    e.cancel()?;
    let claimed = wait_until(limit, || !e.records("abort_settled").is_empty());
    r.eq(
        "e: the Host recorded the driver's claim that the stop is settled",
        claimed,
        true,
    );
    // Longer than the three seconds the Host waits for a driver to close: a
    // Host that took the driver's word would have confirmed by now.
    std::thread::sleep(Duration::from_millis(3500));
    let status = e.status()?;
    r.eq(
        "e: 3.5 s later the mission is still cancelling, not cancelled",
        &status["phase"],
        "cancelling",
    );
    r.eq(
        "e: because the Host's own effect is still open",
        &effect(&status, 0)["state"],
        "applying",
    );
    r.eq(
        "e: and the Host has proven no quiescence",
        e.records("quiescence_proven").len(),
        0usize,
    );
    e.release(HOLD_AFTER)?;
    let run = e.finish(running, Duration::from_secs(30))?;
    check_exit(r, "e", &run, 11, "cancelled");
    let (ordered, detail) = in_order(
        &e,
        &[
            "abort_accepted",
            "abort_settled",
            "effect_completed",
            "quiescence_proven",
        ],
    );
    r.check("e: ledger order: driver's settled claim < the Host's receipt for the open effect < quiescence proven", ordered, detail);
    check_writes(r, "e", &e, 1)?;

    r.limit("A stop is cooperative for the driver and for the executor thread of this Host stand-in. There is no confined process tree here to signal, so the contract's process-group and scope quiescence proof is not exercised.");
    r.limit("An effect that is past its write cannot be cancelled; it settles with its receipt (case b).");
    r.limit("Rig's AgentRun has no cancel operation or cancelled state. Cancellation is recorded by the driver's envelope and stop file and by the Host ledger; Rig's state would step again if asked.");
    Ok(())
}

pub fn e11(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let two = || {
        mission(vec![
            call("call-1", "synthetic line one"),
            text("done: one line appended"),
        ])
    };
    let first_turn = |case: &Case| -> Value {
        case.status()
            .map(|status| status["model"]["requests"][0].clone())
            .unwrap_or(Value::Null)
    };

    // (a) The driver dies before the request leaves it.
    let a = Case::new(r, bins, "driver-killed-before-send")?;
    a.init(&two())?;
    let run = a.run("", "driver.model.before_send=kill")?;
    check_exit(r, "a run 1", &run, 12, "driver lost");
    r.eq(
        "a: nothing reached the Host (model records in the ledger)",
        a.records("model_intent").len(),
        0usize,
    );
    r.eq(
        "a: nothing reached the provider stub",
        a.provider_requests()?,
        0u64,
    );
    let run = a.run("", "")?;
    check_exit(r, "a run 2", &run, 0, "completed");
    r.eq(
        "a: after restart each turn reached the provider stub once",
        provider_counts(&a)?.1,
        vec![1u64, 1],
    );

    // (b) The Host has the answer; the driver dies before it arrives.
    let b = Case::new(r, bins, "driver-killed-before-the-answer-arrives")?;
    b.init(&two())?;
    let run = b.run("host.model.after_answer_commit.kill_driver", "")?;
    check_exit(r, "b run 1", &run, 12, "driver lost");
    r.eq(
        "b: the ledger holds the answered request",
        &first_turn(&b)["attempts"][0]["state"],
        "answered",
    );
    r.eq(
        "b: the provider stub received it once",
        b.provider_requests()?,
        1u64,
    );
    let left = b.checkpoint().ok_or("no checkpoint")?;
    r.eq(
        "b: Rig's stored run has no completion call for it",
        left.run["completion_calls"].as_array().map_or(0, Vec::len),
        0usize,
    );
    r.observe("b_rig_usage_in_checkpoint_after_crash", &left.run["usage"]);
    let run = b.run("", "")?;
    check_exit(r, "b run 2", &run, 0, "completed");
    let status = b.status()?;
    r.eq(
        "b: Rig re-issued the same request (same identity, same payload)",
        &status["model"]["logicalRequests"],
        2,
    );
    r.eq(
        "b: the Host answered it from its record",
        &status["model"]["replays"],
        1,
    );
    r.eq(
        "b: the provider stub still received each turn once",
        provider_counts(&b)?.1,
        vec![1u64, 1],
    );
    r.eq(
        "b: ledger physical attempts",
        &status["model"]["physicalAttempts"],
        2,
    );
    r.eq(
        "b: Rig's final usage counts each turn once (2 x 10 input tokens)",
        &status["observations"][0]["usage"]["inputTokens"],
        20,
    );

    // (c) The driver has the answer in memory and dies before storing it.
    let c = Case::new(r, bins, "driver-killed-holding-the-answer")?;
    c.init(&two())?;
    let run = c.run("", "driver.model.after_response=kill")?;
    check_exit(r, "c run 1", &run, 12, "driver lost");
    let run = c.run("", "")?;
    check_exit(r, "c run 2", &run, 0, "completed");
    r.eq(
        "c: the Host answered the re-issued request from its record",
        &c.status()?["model"]["replays"],
        1,
    );
    r.eq(
        "c: the provider stub received each turn once",
        provider_counts(&c)?.1,
        vec![1u64, 1],
    );

    // (d) The Host dies after the request reached the provider.
    for (label, name, resend) in [
        ("d", "host-killed-after-send", false),
        ("e", "host-killed-after-send-resend-allowed", true),
    ] {
        let case = Case::new(r, bins, name)?;
        let mut frozen = two();
        frozen["policy"]["resendUncertainModelRequests"] = json!(resend);
        case.init(&frozen)?;
        let run = case.run("host.model.after_send=kill", "")?;
        r.eq(
            &format!("{label} run 1: the Host was killed by SIGKILL after the send"),
            run.code,
            -9,
        );
        r.eq(
            &format!("{label}: the provider stub received the request"),
            case.provider_requests()?,
            1u64,
        );
        r.eq(
            &format!("{label}: the ledger holds an intent and no outcome"),
            &first_turn(&case)["attempts"][0]["state"],
            "intent",
        );
        let run = case.run("", "")?;
        let status = case.status()?;
        r.eq(
            &format!("{label}: recovery marked the attempt uncertain"),
            &status["model"]["requests"][0]["attempts"][0]["state"],
            "uncertain",
        );
        if resend {
            check_exit(
                r,
                "e run 2 (policy: resend uncertain requests)",
                &run,
                0,
                "completed",
            );
            r.eq(
                "e: the same request reached the provider stub twice",
                provider_counts(&case)?.1,
                vec![2u64, 1],
            );
            r.eq(
                "e: the ledger counts three physical attempts for two logical requests",
                &status["model"]["physicalAttempts"],
                3,
            );
            r.eq(
                "e: Rig's usage counts the request once",
                &status["observations"][0]["usage"]["inputTokens"],
                20,
            );
            r.observe("e_usage_gap", "provider stub received 3 requests; Rig usage reports 2 calls; the ledger reports 3 physical attempts, 1 of them with unknown usage");
        } else {
            check_exit(
                r,
                "d run 2 (policy: do not resend)",
                &run,
                10,
                "needs attention",
            );
            r.eq(
                "d: the mission is blocked with",
                &status["phaseReason"],
                "model_request_uncertain",
            );
            r.eq(
                "d: the request was not sent again",
                case.provider_requests()?,
                1u64,
            );
            r.eq(
                "d: the driver did ask again (Rig re-issued the step)",
                count_requests(&case, 2, "model.request"),
                1usize,
            );
        }
    }

    // (f) Rig's transport reaches the provider without the Host.
    let f = Case::new(r, bins, "transport-owned-by-the-driver")?;
    f.init(&two())?;
    let local = format!("driver.local_model={}", f.state.display());
    let run = f.run("", &format!("{local},driver.local_model.after_send=kill"))?;
    check_exit(r, "f run 1", &run, 12, "driver lost");
    r.eq(
        "f: the provider stub received the request",
        f.provider_requests()?,
        1u64,
    );
    r.eq(
        "f: the Host ledger has no model record at all",
        f.records("model_intent").len(),
        0usize,
    );
    let run = f.run("", &local)?;
    // Revision 2. In revision 1 this run completed: the Host executed the
    // effect of a model response it had never seen. The Host now checks
    // every effect request against its own record of the model response at
    // that turn and slot, finds none, and refuses.
    check_exit(r, "f run 2", &run, 10, "needs attention");
    r.eq(
        "f: Rig re-issued and the driver's transport sent the first request again",
        provider_counts(&f)?.1,
        vec![2u64],
    );
    let status = f.status()?;
    r.eq(
        "f: the Host ledger still has no model record",
        &status["model"]["physicalAttempts"],
        0,
    );
    let rig = f.checkpoint().ok_or("no checkpoint")?.run;
    r.eq(
        "f: Rig's usage counts the request once (its own state in the checkpoint)",
        &rig["usage"]["input_tokens"],
        10,
    );
    r.eq(
        "f: Rig's own record holds one completion call for the two requests the provider received",
        rig["completion_calls"].as_array().map_or(0, Vec::len),
        1usize,
    );
    r.eq(
        "f: the Host refused the effect of a model response it never recorded",
        &status["effects"]["denials"][0]["category"],
        "unauthorized_effect",
    );
    r.eq(
        "f: the refusal names the reason",
        &status["effects"]["denials"][0]["reason"],
        "the Host holds no answered model response for this turn",
    );
    r.eq(
        "f: the mission is blocked for attention",
        json!([status["phase"], status["phaseReason"]]),
        json!(["needs_attention", "unauthorized_effect"]),
    );
    r.eq("f: no effect is on record", &status["effects"]["total"], 0);
    r.observe("f_gap", "provider stub received 2 requests for 1 logical turn; Host ledger counted 0; Rig usage reports 1 call. The run does not go on: the Host refuses an effect for a model response it never recorded");
    check_writes(r, "f", &f, 0)?;

    r.limit("Usage is unknown for every attempt that has an intent and no outcome. The provider stub answers instantly; a real provider's partial stream, timeout and billing behaviour are not modelled.");
    r.limit("Case f is the driver-local topology on purpose: it shows what Rig does when its own transport talks to a provider. The prototype's normal topology does not allow it, and the transport that does it is compiled only into the fault build.");
    r.limit("Rig documents that a re-issued attempt is not budgeted and that an attempt that never reached model_response is not in usage(); cases b, c, e and f measure exactly that.");
    Ok(())
}

pub fn e12(r: &mut Report, bins: &Bins) -> Result<(), String> {
    // A real mid-run checkpoint: one completion call stored, one tool task
    // mapped, nothing dispatched.
    let base = Case::new(r, bins, "mid-run")?;
    base.init(&one_write())?;
    let run = base.run("", "driver.tool.before_dispatch=kill")?;
    check_exit(r, "setup", &run, 12, "driver lost");
    let good = base.checkpoint().ok_or("no checkpoint")?;
    r.eq(
        "setup: Rig's stored envelope format",
        &good.run["format"],
        7,
    );
    r.eq(
        "setup: the driver's envelope version",
        &good.header["version"],
        2,
    );
    r.observe(
        "checkpointEnvelopeKeys",
        good.header
            .as_object()
            .map(|map| map.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default(),
    );
    r.observe("checkpointFingerprint", &good.header["fingerprint"]);

    type Tamper = fn(&Case) -> Result<(), String>;
    let variants: Vec<(&str, &str, &str, Tamper)> = vec![
        (
            "envelope-version-3",
            "incompatible_checkpoint",
            "version 3",
            |case| {
                let c = case.checkpoint().ok_or("no checkpoint")?;
                let mut h = c.header;
                h["version"] = json!(3);
                case.write_checkpoint(h, &c.run_line, false)
            },
        ),
        // An envelope field edited in place: the envelope's own digest no
        // longer matches (revision 1 accepted this edit).
        (
            "envelope-field-edited",
            "checkpoint_corrupt",
            "does not match its own digest",
            |case| {
                let c = case.checkpoint().ok_or("no checkpoint")?;
                let mut h = c.header;
                h["lastGeneration"] = json!(0);
                case.write_checkpoint_raw(&h, &c.run_line)
            },
        ),
        // The same edit with the envelope's digest recomputed: the driver's
        // own checks pass, and the Host refuses a checkpoint that is not the
        // one it recorded.
        (
            "envelope-field-edited-and-resealed",
            "checkpoint_mismatch",
            "not the recorded checkpoint",
            |case| {
                let c = case.checkpoint().ok_or("no checkpoint")?;
                let mut h = c.header;
                h["lastGeneration"] = json!(0);
                case.write_checkpoint(h, &c.run_line, false)
            },
        ),
        (
            "envelope-other-schema",
            "incompatible_checkpoint",
            "rig-r1.checkpoint.v0",
            |case| {
                let c = case.checkpoint().ok_or("no checkpoint")?;
                let mut h = c.header;
                h["schema"] = json!("rig-r1.checkpoint.v0");
                case.write_checkpoint(h, &c.run_line, false)
            },
        ),
        (
            "envelope-unknown-field",
            "incompatible_checkpoint",
            "unknown field",
            |case| {
                let c = case.checkpoint().ok_or("no checkpoint")?;
                let mut h = c.header;
                h["addedByALaterDriver"] = json!(true);
                case.write_checkpoint(h, &c.run_line, false)
            },
        ),
        (
            "fingerprint-other-rig-agent",
            "incompatible_checkpoint",
            "rigAgent",
            |case| {
                let c = case.checkpoint().ok_or("no checkpoint")?;
                let mut h = c.header;
                h["fingerprint"]["rigAgent"] = json!("0.48.0");
                case.write_checkpoint(h, &c.run_line, false)
            },
        ),
        (
            "fingerprint-other-run-format",
            "incompatible_checkpoint",
            "rigRunFormat",
            |case| {
                let c = case.checkpoint().ok_or("no checkpoint")?;
                let mut h = c.header;
                h["fingerprint"]["rigRunFormat"] = json!(8);
                case.write_checkpoint(h, &c.run_line, false)
            },
        ),
        (
            "fingerprint-other-frozen-mission",
            "incompatible_checkpoint",
            "frozenDigest",
            |case| {
                let c = case.checkpoint().ok_or("no checkpoint")?;
                let mut h = c.header;
                h["fingerprint"]["frozenDigest"] = json!(
                    "sha256:0000000000000000000000000000000000000000000000000000000000000000"
                );
                case.write_checkpoint(h, &c.run_line, false)
            },
        ),
        (
            "rig-format-8",
            "incompatible_checkpoint",
            "the run is format 8, this rig reads format 7",
            |case| {
                let c = case.checkpoint().ok_or("no checkpoint")?;
                let mut run = c.run;
                run["format"] = json!(8);
                case.write_checkpoint(c.header, &run.to_string(), true)
            },
        ),
        (
            "rig-unknown-field",
            "incompatible_checkpoint",
            "unknown field",
            |case| {
                let c = case.checkpoint().ok_or("no checkpoint")?;
                let mut run = c.run;
                run["added_by_a_later_rig"] = json!(1);
                case.write_checkpoint(c.header, &run.to_string(), true)
            },
        ),
        (
            "run-state-altered",
            "checkpoint_corrupt",
            "does not match the digest",
            |case| {
                let c = case.checkpoint().ok_or("no checkpoint")?;
                let altered = c
                    .run_line
                    .replacen("synthetic line one", "synthetic line 0ne", 1);
                case.write_checkpoint(c.header, &altered, false)
            },
        ),
        ("file-truncated", "checkpoint_corrupt", "corrupt", |case| {
            let bytes = std::fs::read(case.checkpoint_path()).map_err(|error| error.to_string())?;
            std::fs::write(case.checkpoint_path(), &bytes[..bytes.len() * 2 / 3])
                .map_err(|error| error.to_string())
        }),
        (
            "file-missing",
            "checkpoint_missing",
            "no checkpoint",
            |case| std::fs::remove_file(case.checkpoint_path()).map_err(|error| error.to_string()),
        ),
    ];
    let mut reasons = Vec::new();
    for (name, category, needle, tamper) in variants {
        let case = base.fork(r, name)?;
        tamper(&case)?;
        let presented = case.checkpoint_digest();
        let records = case.ledger().len();
        let run = case.run("", "")?;
        check_exit(r, name, &run, 13, "open blocked");
        let blocked = case
            .records("open_blocked")
            .into_iter()
            .next()
            .unwrap_or(Value::Null);
        r.eq(
            &format!("{name}: refused as"),
            &blocked["category"],
            category,
        );
        let detail = blocked["detail"].as_str().unwrap_or_default().to_owned();
        r.check(
            &format!("{name}: the reason names the cause (`{needle}`)"),
            detail.contains(needle),
            detail.as_str(),
        );
        r.eq(
            &format!("{name}: the presented checkpoint file is byte-identical afterwards"),
            case.checkpoint_digest(),
            presented,
        );
        r.eq(
            &format!("{name}: no session was opened in generation 2"),
            case.records("session_opened")
                .iter()
                .filter(|body| body["generation"] == 2)
                .count(),
            0usize,
        );
        r.eq(
            &format!("{name}: the run was not continued"),
            case.frames(2, "out")
                .iter()
                .filter(|frame| frame["method"] == "runtime.continue")
                .count(),
            0usize,
        );
        r.eq(
            &format!("{name}: the mission is blocked, state retained"),
            &case.status()?["phase"],
            "needs_attention",
        );
        r.eq(
            &format!("{name}: no model request was made"),
            case.provider_requests()?,
            1u64,
        );
        r.eq(&format!("{name}: no write was made"), case.writes()?, 0u64);
        r.check(
            &format!("{name}: the ledger only gained the refusal"),
            case.records("effect_mapped").is_empty() && case.ledger().len() > records,
            case.ledger().len() - records,
        );
        reasons.push(json!({ "variant": name, "category": category, "reason": detail }));
    }
    r.observe("refusalReasons", reasons);

    // Another runtime build: refused by the Host before the checkpoint is read.
    let other = base.fork(r, "another-runtime-build")?;
    let presented = other.checkpoint_digest();
    let run = other.run("", "driver.fingerprint=another-build")?;
    check_exit(r, "another-runtime-build", &run, 13, "open blocked");
    let blocked = other
        .records("open_blocked")
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    r.eq(
        "another-runtime-build: refused by the Host as",
        &blocked["category"],
        "incompatible_runtime",
    );
    r.eq(
        "another-runtime-build: runtime.open was never sent",
        other
            .frames(2, "out")
            .iter()
            .filter(|frame| frame["method"] == "runtime.open")
            .count(),
        0usize,
    );
    r.eq(
        "another-runtime-build: the checkpoint file is byte-identical",
        other.checkpoint_digest(),
        presented,
    );
    r.eq(
        "another-runtime-build: no write was made",
        other.writes()?,
        0u64,
    );

    // Controls: the untouched checkpoint resumes; a refusal damaged nothing.
    let control = base.fork(r, "control-untouched")?;
    let run = control.run("", "")?;
    check_exit(r, "control: the untouched checkpoint", &run, 0, "completed");
    check_writes(r, "control", &control, 1)?;
    let restored = base.fork(r, "control-restored-after-refusal")?;
    let original = std::fs::read(restored.checkpoint_path()).map_err(|error| error.to_string())?;
    let c = restored.checkpoint().ok_or("no checkpoint")?;
    let mut run_value = c.run;
    run_value["format"] = json!(8);
    restored.write_checkpoint(c.header, &run_value.to_string(), true)?;
    let run = restored.run("", "")?;
    check_exit(r, "restored: refused first", &run, 13, "open blocked");
    std::fs::write(restored.checkpoint_path(), original).map_err(|error| error.to_string())?;
    // The default build has no way back: the refusal blocked the mission,
    // and putting the right file back does not release it.
    let run = restored.run("", "")?;
    check_exit(
        r,
        "restored: with the original file back, the default build stays blocked",
        &run,
        10,
        "needs attention",
    );
    r.eq(
        "restored: the mission is still blocked for the reason of the refusal, and nothing was written",
        json!([
            restored.status()?["phase"],
            restored.status()?["phaseReason"],
            restored.writes()?
        ]),
        json!(["needs_attention", "incompatible_checkpoint", 0]),
    );
    // Fault build only: `host.resume_when_blocked` stands in for an
    // operator's decision to resume. No default build has it.
    let run = restored.run("host.resume_when_blocked", "")?;
    check_exit(
        r,
        "restored: with the original file back and the fault build's test-only forced resume",
        &run,
        0,
        "completed",
    );
    check_writes(r, "restored", &restored, 1)?;

    r.limit("A refusal blocks the mission for good in the default build: with the right checkpoint back in place the mission stays blocked (measured above). The run that then completes uses `host.resume_when_blocked`, a switch that exists only in the fault build and stands in for an operator command the stand-in does not have. It shows the refusal damaged nothing; it does not show a resume path.");
    r.limit("The envelope's digest and the Host's record of the checkpoint digest detect a change to the file. Neither is authenticated: someone who can rewrite both the driver's storage and the Host's ledger directory can replace both consistently.");
    r.limit("No real second Rig version was built. `format 8` and an unknown key are planted in the stored bytes; Rig 0.47.2's own deserializer does the refusing.");
    r.limit("Rig checks only its format number. Two Rig versions that share format 7 but differ in meaning would not be told apart by Rig; the driver's fingerprint (exact crate versions) is what refuses them.");
    Ok(())
}
