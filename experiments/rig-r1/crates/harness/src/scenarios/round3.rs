//! Experiments r31 to r41 and k35: what revision 3 added after the second
//! independent review. r31 to r34 go with a rule the review found missing
//! or broken, r36 to r41 reach rules that no experiment reached before, and
//! k35 records a limit: it asserts what the stand-in does, which is not
//! what a ledger should do, so that nobody reads the limit as covered.
//!
//! Where a driver has to misbehave, the fault build's driver does it at a
//! named point; the Host that judges it runs the same rules in both builds.

use std::time::Duration;

use serde_json::{Value, json};

use super::revision::{calls, fixture_lines, never_completed, phase, pluck};
use super::{
    check_exit, check_writes, effect, effects, mission, one_write, provider_counts, text,
    two_writes,
};
use crate::kit::{Bins, Build, Case, Report, copy_dir};

/// How long a run that must settle a stop may take. The missions' abort
/// deadline is two seconds; a Host that waits for ever is cut off here and
/// the experiment fails with the reason.
const SETTLES_WITHIN: Duration = Duration::from_secs(20);

/// The first ledger sequence number of a record of `kind` matching `pred`,
/// or zero.
fn seq(case: &Case, kind: &str, pred: impl Fn(&Value) -> bool) -> u64 {
    case.seq_of(kind, pred).unwrap_or(0)
}

fn any(_: &Value) -> bool {
    true
}

/// The `phase` values the ledger recorded, in order.
fn phases(case: &Case) -> Value {
    pluck(&case.records("phase"), "phase")
}

/// The turns the provider stub received, in the order it received them.
fn provider_turns(case: &Case) -> Vec<u64> {
    std::fs::read_to_string(case.state.join("provider/requests.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|entry| entry["turn"].as_u64())
        .collect()
}

/// The newest diagnostic record of `kind` the driver wrote, or null.
fn last_diag(case: &Case, kind: &str) -> Value {
    case.driver_diag(kind)
        .last()
        .cloned()
        .unwrap_or(Value::Null)
}

/// The gaps of the newest refused completion.
fn refused_gaps(case: &Case) -> Vec<String> {
    case.records("completion_refused")
        .last()
        .and_then(|record| record["gaps"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|gap| gap.as_str().map(str::to_owned))
        .collect()
}

// ----- r31 -------------------------------------------------------------------

pub fn r31(r: &mut Report, bins: &Bins) -> Result<(), String> {
    // (a) The second review's case (N-02). The Host dies after it mapped
    //     the effect and before it dispatched it. The operator cancels. One
    //     start of the default build must settle the cancel.
    let a = Case::new(r, bins, "cancel-with-a-recovered-mapped-effect")?;
    a.init(&one_write())?;
    let run = a.run("host.effect.after_mapped=kill", "")?;
    r.eq(
        "a run 1: the Host was SIGKILLed after it mapped the effect",
        run.code,
        -9,
    );
    r.eq(
        "a: the effect is mapped, not started, and nothing was written",
        json!([effect(&a.status()?, 0)["state"], a.writes()?]),
        json!(["mapped", 0]),
    );
    a.cancel()?;
    let running = a.spawn("", "")?;
    let run = a.finish(running, SETTLES_WITHIN)?;
    check_exit(
        r,
        "a run 2 (default build, one start)",
        &run,
        11,
        "cancelled",
    );
    let status = a.status()?;
    r.eq(
        "a: the mission is cancelled, with the reason",
        phase(&status),
        json!(["cancelled", "stop_settled_and_execution_quiescent"]),
    );
    r.eq(
        "a: the mapped effect was withdrawn as not applied",
        json!([
            effect(&status, 0)["state"],
            effect(&status, 0)["reason"]
                .as_str()
                .unwrap_or_default()
                .contains("withdrawn")
        ]),
        json!(["not_applied", true]),
    );
    let cancel = seq(&a, "command_recorded", |body| body["kind"] == "cancel");
    let withdrawn = seq(&a, "effect_not_applied", any);
    let sent = seq(&a, "abort_sent", any);
    let settled = seq(&a, "abort_settled", any);
    let proven = seq(&a, "quiescence_proven", any);
    r.check(
        "a: the withdrawal is recorded with the stop, before the abort is sent, and quiescence is proven after the runtime settled",
        cancel > 0 && cancel < withdrawn && withdrawn < sent && sent < settled && settled < proven,
        json!({ "cancel": cancel, "withdrawn": withdrawn, "abortSent": sent, "abortSettled": settled, "quiescenceProven": proven }),
    );
    r.eq(
        "a: the Host's quiescence record counts no open effect and a reaped driver",
        json!([
            status["quiescence"]["openEffects"],
            status["quiescence"]["driverExited"]
        ]),
        json!([0, true]),
    );
    r.eq(
        "a: the provider was asked once, in run 1, and not again",
        a.provider_requests()?,
        1u64,
    );
    check_writes(r, "a", &a, 0)?;
    let run = a.run("", "")?;
    check_exit(r, "a run 3", &run, 11, "cancelled");
    r.eq(
        "a run 3: a cancelled mission starts no driver",
        a.frames(3, "out").len(),
        0usize,
    );

    // (b) The Host dies between the record of the stop and the withdrawal.
    //     The next generation finds a stop on record and an effect still
    //     mapped, and withdraws it while it recovers.
    let b = Case::new(r, bins, "host-killed-between-the-stop-and-the-withdrawal")?;
    b.init(&one_write())?;
    let run = b.run("host.effect.after_mapped=kill", "")?;
    r.eq("b run 1: the Host was SIGKILLed", run.code, -9);
    b.cancel()?;
    // The first phase record of this generation is `cancelling`.
    let run = b.run("host.ledger.before_head.phase=kill", "")?;
    r.eq(
        "b run 2: the Host was SIGKILLed right after it recorded the stop",
        run.code,
        -9,
    );
    let status = b.status()?;
    r.eq(
        "b: the stop is on record and the effect is still mapped",
        json!([status["phase"], effect(&status, 0)["state"]]),
        json!(["cancelling", "mapped"]),
    );
    let running = b.spawn("", "")?;
    let run = b.finish(running, SETTLES_WITHIN)?;
    check_exit(r, "b run 3 (default build)", &run, 11, "cancelled");
    let status = b.status()?;
    r.eq(
        "b: recovery withdrew the effect and the cancel settled",
        json!([status["phase"], effect(&status, 0)["state"]]),
        json!(["cancelled", "not_applied"]),
    );
    r.check(
        "b: the withdrawal is recorded before generation 3 sends its abort",
        seq(&b, "effect_not_applied", any) > 0
            && seq(&b, "effect_not_applied", any) < seq(&b, "abort_sent", any),
        json!([
            seq(&b, "effect_not_applied", any),
            seq(&b, "abort_sent", any)
        ]),
    );
    check_writes(r, "b", &b, 0)?;

    r.limit("A stop withdraws only an effect that is mapped and not dispatched: that it was never started is on record. An effect that is applying when the stop arrives is not withdrawn; it runs to its receipt (experiment r28) or, if the Host dies first, is uncertain (experiment e09).");
    r.limit("The stop is an operator cancel written to a control file and read by the Host's serve loop. That channel is this stand-in's; Switchyard's own command path is not exercised.");
    Ok(())
}

// ----- r32 -------------------------------------------------------------------

pub fn r32(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let cancel = |case: &Case, id: &str| -> Result<crate::kit::Cli, String> {
        case.host_cli(&["cancel", "--state", &case.state_arg(), "--command-id", id])
    };
    let cancel_commands = |case: &Case| -> usize {
        case.records("command_recorded")
            .iter()
            .filter(|record| record["kind"] == "cancel")
            .count()
    };

    // (a) A blocked mission. The second review found that `cancel` printed
    //     success here and that nothing was ever recorded (N-05).
    let a = Case::new(r, bins, "cancel-on-a-blocked-mission")?;
    a.init(&one_write())?;
    let run = a.run("", "driver.false_completion.before_effect")?;
    check_exit(r, "a run 1", &run, 10, "needs attention");
    let head = a.ledger_head();
    let out = cancel(&a, "c-cancel-1")?;
    r.eq(
        "a: `rig-host cancel` on a blocked mission is refused (exit 14)",
        json!([out.code, out.stdout["cancelRefused"], out.stdout["phase"]]),
        json!([14, "c-cancel-1", "needs_attention"]),
    );
    r.check(
        "a: the refusal says why, on stderr",
        out.stderr.contains("refused") && out.stderr.contains("blocked"),
        out.stderr.trim(),
    );
    r.eq(
        "a: nothing was written: no control file, the ledger unchanged",
        json!([a.cancel_pending(), a.ledger_head() == head]),
        json!([false, true]),
    );
    for start in [2, 3] {
        let run = a.run("", "")?;
        check_exit(r, &format!("a run {start}"), &run, 10, "needs attention");
    }
    r.eq(
        "a: after two more starts the mission is still blocked for its first reason and holds no cancel command",
        json!([phase(&a.status()?), cancel_commands(&a)]),
        json!([["needs_attention", "completion_not_corroborated"], 0]),
    );

    // (b) A completed mission, and (c) a cancelled one.
    let b = Case::new(r, bins, "cancel-on-a-completed-mission")?;
    b.init(&one_write())?;
    let run = b.run("", "")?;
    check_exit(r, "b run 1", &run, 0, "completed");
    let out = cancel(&b, "c-cancel-1")?;
    r.eq(
        "b: `rig-host cancel` on a completed mission is refused (exit 14)",
        json!([out.code, out.stdout["phase"], b.cancel_pending()]),
        json!([14, "completed", false]),
    );
    let c = Case::new(r, bins, "cancel-on-a-cancelled-mission")?;
    c.init(&one_write())?;
    let run = c.run("host.effect.after_mapped=kill", "")?;
    r.eq("c run 1: the Host was SIGKILLed", run.code, -9);
    let out = cancel(&c, "c-cancel-1")?;
    r.eq(
        "c: a cancel on a mission that is still live is written for the Host to record (exit 0)",
        json!([
            out.code,
            out.stdout["cancelRequested"],
            out.stdout["phaseWhenRequested"],
            c.cancel_pending()
        ]),
        json!([0, "c-cancel-1", "running", true]),
    );
    let running = c.spawn("", "")?;
    let run = c.finish(running, SETTLES_WITHIN)?;
    check_exit(r, "c run 2", &run, 11, "cancelled");
    let out = cancel(&c, "c-cancel-2")?;
    r.eq(
        "c: a second cancel, on the cancelled mission, is refused (exit 14)",
        json!([out.code, out.stdout["phase"], cancel_commands(&c)]),
        json!([14, "cancelled", 1]),
    );

    // (d) A cancel written while the mission looked live, which the next
    //     run cannot honour: the Host died inside an effect, so the next
    //     generation blocks the mission before it serves anything. The
    //     Host answers the waiting request with a recorded refusal.
    let d = Case::new(r, bins, "cancel-that-the-next-run-cannot-honour")?;
    d.init(&one_write())?;
    let run = d.run("host.effect.after_apply=kill", "")?;
    r.eq(
        "d run 1: the Host was SIGKILLed after the write",
        run.code,
        -9,
    );
    let out = cancel(&d, "c-cancel-1")?;
    r.eq(
        "d: the cancel is written (exit 0): the ledger shows a running mission",
        json!([out.code, out.stdout["phaseWhenRequested"]]),
        json!([0, "running"]),
    );
    let run = d.run("", "")?;
    check_exit(r, "d run 2", &run, 10, "needs attention");
    let status = d.status()?;
    let refusals = status["cancelRefusals"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    r.eq(
        "d: the mission is blocked and the cancel is on record as refused, with the phase that refused it",
        json!([
            phase(&status),
            refusals.len(),
            refusals.first().map_or(Value::Null, |x| x["commandId"].clone()),
            refusals.first().map_or(Value::Null, |x| x["phase"].clone()),
            refusals.first().map_or(Value::Null, |x| x["phaseReason"].clone()),
        ]),
        json!([
            ["needs_attention", "execution_uncertain"],
            1,
            "c-cancel-1",
            "needs_attention",
            "execution_uncertain"
        ]),
    );
    r.eq(
        "d: it was not recorded as a command and the mission was not cancelled",
        json!([cancel_commands(&d), status["abort"].is_null()]),
        json!([0, true]),
    );
    let run = d.run("", "")?;
    check_exit(r, "d run 3", &run, 10, "needs attention");
    r.eq(
        "d: the refusal is recorded once, not again on the next start",
        d.records("cancel_refused").len(),
        1usize,
    );
    // Fault build, test-only: the forced resume keeps serving a blocked
    // mission. The waiting cancel must not cancel it there either.
    let run = d.run("host.resume_when_blocked", "")?;
    check_exit(
        r,
        "d run 4 (fault build, forced resume)",
        &run,
        10,
        "needs attention",
    );
    r.eq(
        "d: served under a forced resume, the blocked mission is still not cancelled by the waiting request",
        json!([phase(&d.status()?), cancel_commands(&d)]),
        json!([["needs_attention", "execution_uncertain"], 0]),
    );
    check_writes(r, "d", &d, 1)?;

    // (e) A lost ledger tail: the next run would block before any driver.
    let e = Case::new(r, bins, "cancel-with-a-lost-ledger-tail")?;
    e.init(&one_write())?;
    let run = e.run("host.effect.after_apply=kill", "")?;
    r.eq("e run 1: the Host was SIGKILLed", run.code, -9);
    std::fs::remove_file(e.state.join("ledger/head.json")).map_err(|error| error.to_string())?;
    let out = cancel(&e, "c-cancel-1")?;
    r.check(
        "e: with the head record gone, `rig-host cancel` is refused (exit 14) and says the tail is lost",
        out.code == 14 && out.stderr.contains("ledger tail is lost") && !e.cancel_pending(),
        json!([out.code, out.stderr.trim()]),
    );

    // (f) Arguments the command does not know (N-12).
    let f = Case::new(r, bins, "unknown-arguments")?;
    f.init(&one_write())?;
    let head = f.ledger_head();
    let state = f.state_arg();
    let attempts: [(&str, Vec<&str>); 5] = [
        (
            "a misspelt option of `run`",
            vec!["run", "--state", &state, "--drivr", "/nonexistent"],
        ),
        (
            "an option of another command",
            vec!["status", "--state", &state, "--driver", "/nonexistent"],
        ),
        (
            "a stray word after `cancel`",
            vec!["cancel", "--state", &state, "now"],
        ),
        ("an option with no value", vec!["run", "--state"]),
        (
            "an unknown option of `init`",
            vec!["init", "--state", &state, "--force", "yes"],
        ),
    ];
    for (what, args) in attempts {
        let out = f.host_cli(&args)?;
        r.check(
            &format!("f: {what} is a usage error (exit 2) that names the argument"),
            out.code == 2 && out.stderr.contains("unknown argument"),
            json!([out.code, out.stderr.lines().next().unwrap_or_default()]),
        );
    }
    r.eq(
        "f: none of them started a run, wrote a cancel or touched the ledger",
        json!([
            f.ledger_head() == head,
            f.cancel_pending(),
            f.frames(1, "out").len()
        ]),
        json!([true, false, 0]),
    );
    let run = f.run("", "")?;
    check_exit(r, "f: the mission then runs", &run, 0, "completed");

    r.limit("The narrower of the two choices was made: a blocked mission is not cancellable, and `rig-host cancel` says so (exit 14) instead of printing success. The stand-in still has no command that releases a blocked mission: every refusal that blocks is permanent here.");
    r.limit("`rig-host cancel` reads the ledger and writes a control file; it does not talk to a running Host. A cancel written while the mission is live and found by a run that ends blocked or over is recorded as `cancel_refused`. A cancel written when no Host ever runs again stays an unread file: `status` does not show it.");
    Ok(())
}

// ----- r33 -------------------------------------------------------------------

pub fn r33(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let denial = |case: &Case| -> Value {
        case.records("model_denied")
            .last()
            .cloned()
            .unwrap_or(Value::Null)
    };

    // (a) The second review's case (N-03), with the driver itself as the
    //     culprit: it does not ask the Host for the effect of turn 1, hands
    //     the model a result of its own making and goes on to turn 2.
    let a = Case::new(r, bins, "invented-result-for-turn-1")?;
    a.init(&two_writes())?;
    let run = a.run("", "driver.invent_tool_result")?;
    check_exit(r, "a", &run, 10, "needs attention");
    r.eq(
        "a: the driver invented the result of the call at turn 1 slot 0",
        json!([
            a.driver_diag("invented_tool_result").len(),
            last_diag(&a, "invented_tool_result")["turn"],
            last_diag(&a, "invented_tool_result")["slot"]
        ]),
        json!([1, 1, 0]),
    );
    let refused = denial(&a);
    r.eq(
        "a: the Host refused turn 2: the tool call of turn 1 has no receipt on record",
        json!([refused["category"], refused["turn"]]),
        json!(["effects_unsettled", 2]),
    );
    r.check(
        "a: the refusal names the call and what is missing",
        refused["open"].as_array().is_some_and(|open| {
            open.len() == 1
                && open[0].as_str().is_some_and(|text| {
                    text.contains("turn 1 slot 0") && text.contains("has no effect `append`")
                })
        }),
        &refused["open"],
    );
    let status = a.status()?;
    r.eq(
        "a: the mission is blocked, with the reason",
        phase(&status),
        json!(["needs_attention", "effects_unsettled"]),
    );
    r.eq(
        "a: the provider was asked turn 1 and nothing after it",
        provider_turns(&a),
        vec![1u64],
    );
    r.eq(
        "a: no effect is on record and the mission never completed",
        json!([status["effects"]["total"], never_completed(&a)]),
        json!([0, true]),
    );
    check_writes(r, "a", &a, 0)?;
    let run = a.run("", "")?;
    check_exit(r, "a: a second start", &run, 10, "needs attention");
    r.eq(
        "a: a second start asks the provider nothing",
        provider_turns(&a),
        vec![1u64],
    );

    // (b) The same at the last tool turn: turn 1 is done properly, the
    //     result of turn 2 is invented, and the driver asks for the final
    //     answer.
    let b = Case::new(r, bins, "invented-result-for-turn-2")?;
    b.init(&two_writes())?;
    let run = b.run("", "driver.invent_tool_result=on@2")?;
    check_exit(r, "b", &run, 10, "needs attention");
    let refused = denial(&b);
    r.eq(
        "b: the Host refused turn 3 for the missing receipt of turn 2",
        json!([refused["category"], refused["turn"]]),
        json!(["effects_unsettled", 3]),
    );
    r.eq(
        "b: the provider was asked turns 1 and 2; the final answer was never requested",
        provider_turns(&b),
        vec![1u64, 2],
    );
    r.eq(
        "b: the line of turn 1 is the only line in the fixture",
        pluck(&fixture_lines(&b), "line"),
        json!(["synthetic line one"]),
    );
    r.eq("b: the mission never completed", never_completed(&b), true);
    check_writes(r, "b", &b, 1)?;

    // (c) LIMIT, measured. Inside one turn the Host does not order the
    //     effects: a driver that asks for slot 1 before slot 0, each at its
    //     right position, has both applied in the order it asked.
    let c = Case::new(r, bins, "limit-order-inside-one-turn")?;
    c.init(&mission(vec![
        calls(&[
            (Some("call-1"), "first call of the turn"),
            (Some("call-2"), "second call of the turn"),
        ]),
        text("done: two lines appended"),
    ]))?;
    let run = c.run("", "driver.dispatch_reversed")?;
    check_exit(r, "c", &run, 0, "completed");
    r.eq(
        "c: LIMIT (measured, not a guarantee): the two effects of the turn were applied in the order the driver asked, slot 1 first",
        json!([
            pluck(&fixture_lines(&c), "line"),
            pluck(&effects(&c.status()?), "slot")
        ]),
        json!([
            ["second call of the turn", "first call of the turn"],
            [1, 0]
        ]),
    );
    check_writes(r, "c", &c, 2)?;

    // (d) An effect on record is not a receipt. The Host is killed after
    //     it mapped the effect of turn 1 and before it started it. The next
    //     generation's driver does not ask for it again: it invents the
    //     result and asks for turn 2. The effect is on record, `mapped`.
    let d = Case::new(r, bins, "mapped-effect-then-invented-result")?;
    d.init(&two_writes())?;
    let run = d.run("host.effect.after_mapped=kill", "")?;
    r.eq(
        "d run 1: the Host was SIGKILLed after it mapped the effect of turn 1",
        json!([run.code, effect(&d.status()?, 0)["state"]]),
        json!([-9, "mapped"]),
    );
    let run = d.run("", "driver.invent_tool_result")?;
    check_exit(r, "d run 2", &run, 10, "needs attention");
    let refused = denial(&d);
    r.eq(
        "d: the Host refused turn 2 while the effect of turn 1 is mapped and has no receipt",
        json!([refused["category"], refused["turn"]]),
        json!(["effects_unsettled", 2]),
    );
    r.check(
        "d: the refusal says the effect is mapped, not completed",
        refused["open"].as_array().is_some_and(|open| {
            open.len() == 1
                && open[0].as_str().is_some_and(|text| {
                    text.contains("turn 1 slot 0") && text.contains("is mapped, not completed")
                })
        }),
        &refused["open"],
    );
    r.eq(
        "d: the provider was asked turn 1 and nothing after it; the effect is still mapped; the mission is blocked",
        json!([
            provider_turns(&d),
            effect(&d.status()?, 0)["state"],
            phase(&d.status()?)
        ]),
        json!([[1], "mapped", ["needs_attention", "effects_unsettled"]]),
    );
    check_writes(r, "d", &d, 0)?;

    r.limit("The rule is between turns: turn N+1 is admitted only when every tool call of turn N that maps to an effect has a completed effect on record. Inside one turn the Host applies effects in the order the driver asks for them (case c, measured).");
    r.limit("The Host checks that the receipt exists, not what the driver then tells the model. The tool results the driver puts into its next model request are hashed with that request and are not compared with the receipts (by reading: `model_request` in the Host). A driver can obtain the receipt and still hand the model another text.");
    r.limit("A tool call that maps to no effect (a tool outside the catalog, or arguments with no valid line) is not counted by this rule: the Host has nothing to wait for.");
    Ok(())
}

// ----- r34 -------------------------------------------------------------------

pub fn r34(r: &mut Report, bins: &Bins) -> Result<(), String> {
    // (a) The second review's case (N-04): the Host refuses a checkpoint
    //     record, which blocks the mission, and the driver reports
    //     completion in the same session. Every effect has its receipt, so
    //     the Host's record lacks nothing; only the block stands in the way.
    let a = Case::new(r, bins, "completion-claimed-after-a-block")?;
    a.init(&one_write())?;
    let run = a.run("", "driver.refused_checkpoint.before_completion")?;
    check_exit(r, "a", &run, 10, "needs attention");
    r.eq(
        "a: the Host refused the checkpoint record the driver offered",
        json!([
            last_diag(&a, "forged_checkpoint_record")["outcome"],
            a.records("checkpoint_refused")
                .last()
                .map_or(Value::Null, |record| record["at"].clone())
        ]),
        json!(["stale_checkpoint", "checkpoint.record"]),
    );
    r.eq(
        "a: the driver reported completion afterwards, and the Host has the report",
        a.status()?["observations"].as_array().map_or(0, |list| {
            list.iter().filter(|o| o["kind"] == "run_completed").count()
        }),
        1usize,
    );
    r.eq(
        "a: the phase went running, needs_attention and stopped there",
        phases(&a),
        json!(["running", "needs_attention"]),
    );
    r.eq(
        "a: the mission is blocked for the reason the Host blocked it",
        phase(&a.status()?),
        json!(["needs_attention", "stale_checkpoint"]),
    );
    let gaps = refused_gaps(&a);
    r.check(
        "a: the completion is on record as refused, because the mission is blocked",
        a.records("completion_refused").len() == 1
            && gaps.len() == 1
            && gaps[0].contains("the mission is blocked (stale_checkpoint)"),
        json!(gaps),
    );
    r.eq(
        "a: the record lacked nothing else: the one effect has its receipt",
        json!([
            a.status()?["effects"]["completed"],
            a.status()?["effects"]["total"]
        ]),
        json!([1, 1]),
    );
    check_writes(r, "a", &a, 1)?;
    let run = a.run("", "")?;
    check_exit(r, "a: a second start", &run, 10, "needs attention");
    r.eq("a: the mission never completed", never_completed(&a), true);

    // (b) A completion reported before the Host's submit is acknowledged.
    let b = Case::new(r, bins, "completion-claimed-before-the-submit")?;
    b.init(&one_write())?;
    let run = b.run("", "driver.false_completion.before_submit")?;
    check_exit(r, "b", &run, 10, "needs attention");
    let gaps = refused_gaps(&b);
    r.check(
        "b: the Host refused it and names both things its record lacks: the acknowledged submit and any model turn",
        gaps.iter().any(|gap| gap.contains("the submit command is not acknowledged"))
            && gaps.iter().any(|gap| gap.contains("no model turn is on record")),
        json!(gaps),
    );
    r.eq(
        "b: the mission is blocked, never completed, and nothing was asked or written",
        json!([
            phase(&b.status()?),
            never_completed(&b),
            b.provider_requests()?,
            b.writes()?
        ]),
        json!([
            ["needs_attention", "completion_not_corroborated"],
            true,
            0,
            0
        ]),
    );

    // (c) A block reported after the completion the Host accepted.
    let c = Case::new(r, bins, "block-claimed-after-completion")?;
    c.init(&one_write())?;
    let run = c.run("", "driver.blocked_after_completion")?;
    check_exit(r, "c", &run, 0, "completed");
    let status = c.status()?;
    r.eq(
        "c: the late report reached the Host and is on record as an observation",
        status["observations"].as_array().map_or(0, |list| {
            list.iter()
                .filter(|o| {
                    o["kind"] == "run_blocked" && o["category"] == "late_block_after_completion"
                })
                .count()
        }),
        1usize,
    );
    r.eq(
        "c: the mission stayed completed",
        json!([
            phase(&status),
            phases(&c).as_array().and_then(|list| list.last().cloned())
        ]),
        json!([
            ["completed", "run_completed_and_every_effect_has_a_receipt"],
            "completed"
        ]),
    );
    check_writes(r, "c", &c, 1)?;

    r.limit("What the Host checks before it records `completed`: the mission is not stopping, not blocked and not over; the submit is acknowledged; model turns 1..N of the submitted request are answered in order; the last one asks for no tool; every effect on record is completed; every recorded tool call that maps to an effect has that effect on record. That is all. It does not compare the output the driver reports with the last recorded answer, and it does not see what the driver told the model about each tool result.");
    r.limit("A blocked mission is not released by anything in this stand-in, so case (a) ends blocked although nothing is wrong with its effects. That is the price of the rule here; a real Host would need an operator decision at this point.");
    Ok(())
}

// ----- k35 -------------------------------------------------------------------

/// KNOWN LIMIT. This experiment passes when the stand-in repeats a write:
/// it records the measured behaviour so that the limit is not read as
/// covered. It is not a guarantee and must not be quoted as one.
pub fn k35(r: &mut Report, bins: &Bins) -> Result<(), String> {
    // (a) The last ledger record and the head update that named it are
    //     lost together (the second review's N-01). The log then ends
    //     exactly where the older head record says.
    let a = Case::new(r, bins, "last-record-and-its-head-lost-together")?;
    a.init(&one_write())?;
    let run = a.run("host.effect.after_apply=kill", "")?;
    r.eq(
        "a run 1: the Host was SIGKILLed after the write landed",
        run.code,
        -9,
    );
    let ledger = a.ledger();
    let last = ledger.last().cloned().unwrap_or(Value::Null);
    let before = ledger
        .len()
        .checked_sub(2)
        .and_then(|index| ledger.get(index))
        .cloned()
        .unwrap_or(Value::Null);
    r.eq(
        "a: one write is in the fixture and the last ledger record is effect_applying",
        json!([a.writes()?, last["type"]]),
        json!([1, "effect_applying"]),
    );
    // Remove the last record and put the head record back to the one
    // before it: what a lost last write of both files leaves.
    let bytes = std::fs::read(a.ledger_path()).map_err(|error| error.to_string())?;
    let cut = bytes[..bytes.len().saturating_sub(1)]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |at| at + 1);
    std::fs::write(a.ledger_path(), &bytes[..cut]).map_err(|error| error.to_string())?;
    std::fs::write(
        a.state.join("ledger/head.json"),
        json!({ "schema": "rig-r1.ledger-head.v1", "seq": before["seq"], "digest": before["digest"] })
            .to_string(),
    )
    .map_err(|error| error.to_string())?;
    r.eq(
        "a: LIMIT (measured): `status` reads the rolled-back ledger as clean, with the effect mapped",
        json!([
            a.status()?["ledger"]["tail"],
            effect(&a.status()?, 0)["state"]
        ]),
        json!(["clean", "mapped"]),
    );
    let run = a.run("", "")?;
    r.eq(
        "a: LIMIT (measured, not a guarantee): the default build exits 0 and reports the mission completed",
        json!([run.code, run.summary["phase"]]),
        json!([0, "completed"]),
    );
    let fixture = a.fixture()?;
    let most = fixture["writesByKey"]
        .as_object()
        .and_then(|map| map.values().filter_map(Value::as_u64).max())
        .unwrap_or(0);
    r.eq(
        "a: LIMIT (measured, not a guarantee): the fixture holds TWO writes under ONE operation id",
        json!([fixture["physicalWrites"], most, fixture["ok"]]),
        json!([2, 2, false]),
    );
    let status = a.status()?;
    r.eq(
        "a: LIMIT (measured): nothing in the Host's record shows it: no doubt, no refusal, one effect completed, no replay",
        json!([
            status["ledgerInDoubt"].is_null(),
            status["ledgerEvents"].as_array().map_or(0, Vec::len),
            status["effects"]["completed"],
            status["effects"]["uncertain"],
            status["effects"]["replays"]
        ]),
        json!([true, 0, 1, 0, 0]),
    );

    // (b) The ledger and the driver's storage are put back to an earlier
    //     consistent copy, as a restore from a backup would. The fixture
    //     and the provider are the outside world and keep what happened.
    let b = Case::new(r, bins, "directory-restored-from-an-earlier-copy")?;
    b.init(&one_write())?;
    let run = b.run("", "driver.tool.before_dispatch=kill")?;
    check_exit(r, "b run 1", &run, 12, "driver lost");
    let backup = b.root.join("backup");
    for part in ["ledger", "driver"] {
        copy_dir(&b.state.join(part), &backup.join(part)).map_err(|error| error.to_string())?;
    }
    let run = b.run("", "")?;
    check_exit(r, "b run 2", &run, 0, "completed");
    r.eq(
        "b: after run 2 the fixture holds one write",
        b.writes()?,
        1u64,
    );
    for part in ["ledger", "driver"] {
        std::fs::remove_dir_all(b.state.join(part)).map_err(|error| error.to_string())?;
        copy_dir(&backup.join(part), &b.state.join(part)).map_err(|error| error.to_string())?;
    }
    let run = b.run("", "")?;
    r.eq(
        "b: LIMIT (measured, not a guarantee): after the restore the default build completes the mission again",
        json!([run.code, run.summary["phase"]]),
        json!([0, "completed"]),
    );
    let fixture = b.fixture()?;
    let most = fixture["writesByKey"]
        .as_object()
        .and_then(|map| map.values().filter_map(Value::as_u64).max())
        .unwrap_or(0);
    r.eq(
        "b: LIMIT (measured, not a guarantee): the fixture holds TWO writes under ONE operation id",
        json!([fixture["physicalWrites"], most]),
        json!([2, 2]),
    );
    let (requests, mut per_id) = provider_counts(&b)?;
    per_id.sort_unstable();
    r.eq(
        "b: LIMIT (measured): the provider received the final turn twice; the Host's record counts it once",
        json!([requests, per_id, b.status()?["model"]["physicalAttempts"]]),
        json!([3, [1, 2], 2]),
    );
    r.eq(
        "b: LIMIT (measured): the restored ledger carries no doubt and no refusal",
        json!([
            b.status()?["ledgerInDoubt"].is_null(),
            b.status()?["checkpoint"]["refused"]
        ]),
        json!([true, 0]),
    );

    r.limit("KNOWN LIMIT, not a guarantee. The tail check compares the log with its head record. It detects a lost, altered or removed last record only while the head record still names it. When the last record and the head update are lost together, or the whole ledger is put back to an earlier consistent copy, the ledger reads as clean and an effect that had been started is applied again (measured above: two writes under one operation id).");
    r.limit("Avoiding this needs durability the stand-in does not have: a write that is not lost once acknowledged, or an effect target that refuses a repeated operation id. The fixture here has no such refusal by design, so that every repeat is visible. The requirement belongs to Switchyard's real ledger and its effect targets and was NOT tested here.");
    r.limit("Durability was exercised against SIGKILL only. No power loss, no file system that drops acknowledged writes, and no restore tooling was used; (a) and (b) edit the files by hand to produce the state such an event would leave.");
    Ok(())
}

// ----- r36 -------------------------------------------------------------------

pub fn r36(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let expected = json!([
        "checkpoint_mismatch",
        "checkpoint_mismatch",
        "stale_checkpoint",
        "checkpoint_mismatch"
    ]);
    let refusals_at = |case: &Case, method: &str| -> Vec<Value> {
        case.records("checkpoint_refused")
            .into_iter()
            .filter(|record| record["at"] == method)
            .collect()
    };

    // (a) The real effect request, whole and in order, made from a
    //     checkpoint that is not the recorded one: no reference, the right
    //     sequence with another digest, the checkpoint before, one after.
    let a = Case::new(r, bins, "effect-request-from-another-checkpoint")?;
    a.init(&one_write())?;
    let run = a.run("", "driver.forge_checkpoint_reference.effect")?;
    check_exit(r, "a", &run, 0, "completed");
    let forged = a.driver_diag("forged_checkpoint_reference");
    r.observe(
        "a_forged_effect_requests",
        json!(
            forged
                .iter()
                .map(|f| json!([f["what"], f["outcome"]]))
                .collect::<Vec<_>>()
        ),
    );
    r.eq(
        "a: each of the four effect requests was refused for its checkpoint reference",
        pluck(&forged, "outcome"),
        &expected,
    );
    r.eq(
        "a: the Host recorded the four refusals at execution.request, with the same categories",
        pluck(&refusals_at(&a, "execution.request"), "category"),
        &expected,
    );
    let status = a.status()?;
    r.eq(
        "a: none of them made an effect; the real request, sent after them, made the one effect",
        json!([
            status["effects"]["total"],
            status["effects"]["completed"],
            status["effects"]["replays"]
        ]),
        json!([1, 1, 0]),
    );
    check_writes(r, "a", &a, 1)?;

    // (b) The same for the model request of turn 1.
    let b = Case::new(r, bins, "model-request-from-another-checkpoint")?;
    b.init(&one_write())?;
    let run = b.run("", "driver.forge_checkpoint_reference.model")?;
    check_exit(r, "b", &run, 0, "completed");
    let forged = b.driver_diag("forged_checkpoint_reference");
    r.eq(
        "b: each of the four model requests was refused for its checkpoint reference",
        pluck(&forged, "outcome"),
        &expected,
    );
    r.eq(
        "b: the Host recorded the four refusals at model.request",
        pluck(&refusals_at(&b, "model.request"), "category"),
        &expected,
    );
    let (requests, per_id) = provider_counts(&b)?;
    r.eq(
        "b: none of them reached the provider or was answered from the record: two requests, one per turn, no replay",
        json!([requests, per_id, b.status()?["model"]["replays"]]),
        json!([2, [1, 1], 0]),
    );
    check_writes(r, "b", &b, 1)?;

    // (c) A driver that puts its opening checkpoint in place without asking
    //     the Host to record it, and reports it as the one it opened.
    let c = Case::new(r, bins, "opened-on-a-checkpoint-the-host-never-recorded")?;
    c.init(&one_write())?;
    let run = c.run("", "driver.tool.before_dispatch=kill")?;
    check_exit(r, "c run 1", &run, 12, "driver lost");
    let anchor = c.anchor();
    let opened_before = c.records("session_opened").len();
    let run = c.run("", "driver.open_without_record")?;
    check_exit(r, "c run 2", &run, 13, "open blocked");
    let refusal = c
        .records("checkpoint_refused")
        .last()
        .cloned()
        .unwrap_or(Value::Null);
    r.eq(
        "c: the Host refused the session at runtime.open: the driver opened on a checkpoint that is not the recorded one",
        json!([
            refusal["at"],
            refusal["category"],
            refusal["offered"]["seq"].as_u64() == anchor["seq"].as_u64().map(|seq| seq + 1)
        ]),
        json!(["runtime.open", "checkpoint_mismatch", true]),
    );
    r.eq(
        "c: no session was opened for that generation, the recorded checkpoint did not move, and nothing was asked or written",
        json!([
            c.records("session_opened").len() == opened_before,
            c.anchor() == anchor,
            c.provider_requests()?,
            c.writes()?
        ]),
        json!([true, true, 1, 0]),
    );
    r.eq(
        "c: the mission is blocked, with the reason",
        phase(&c.status()?),
        json!(["needs_attention", "checkpoint_mismatch"]),
    );

    // (d) A checkpoint record that builds on the recorded checkpoint and
    //     skips a sequence number.
    let d = Case::new(r, bins, "checkpoint-record-that-skips-ahead")?;
    d.init(&one_write())?;
    let run = d.run("", "driver.checkpoint_skips_ahead")?;
    check_exit(r, "d", &run, 10, "needs attention");
    let probe = last_diag(&d, "forged_checkpoint_record");
    let refusal = d
        .records("checkpoint_refused")
        .first()
        .cloned()
        .unwrap_or(Value::Null);
    r.eq(
        "d: the Host refused the record: it does not follow the recorded checkpoint",
        json!([
            probe["outcome"],
            refusal["category"],
            refusal["detail"]
                .as_str()
                .unwrap_or_default()
                .contains("does not follow")
        ]),
        json!(["checkpoint_mismatch", "checkpoint_mismatch", true]),
    );
    // The driver's own later saves are honest and are recorded; one of them
    // may carry the sequence number the made-up record claimed. What must
    // never be recorded is the made-up digest, and the save that follows
    // the refusal must build on the checkpoint the Host kept.
    let zeros = format!("sha256:{}", "0".repeat(64));
    let anchors = d.records("checkpoint_anchor");
    let kept = probe["recordedSeq"].as_u64().unwrap_or(u64::MAX);
    r.eq(
        "d: the made-up checkpoint was never recorded, the Host kept the checkpoint it had, and the mission is blocked",
        json!([
            anchors.iter().any(|anchor| anchor["digest"] == zeros.as_str()),
            anchors
                .iter()
                .find(|anchor| anchor["seq"].as_u64().is_some_and(|seq| seq > kept))
                .map_or(Value::Null, |anchor| json!([anchor["seq"], anchor["base"]["seq"]])),
            phase(&d.status()?)
        ]),
        json!([
            false,
            [kept + 1, kept],
            ["needs_attention", "checkpoint_mismatch"]
        ]),
    );
    r.eq(
        "d: nothing was asked of the provider and nothing was written",
        json!([d.provider_requests()?, d.writes()?]),
        json!([0, 0]),
    );

    r.limit("A refused reference changes nothing and does not block the mission: cases (a) and (b) complete, with the refusals on record. A refused checkpoint record (d) and a refused open (c) block it.");
    r.limit("The checkpoint digest is a SHA-256 over a file the driver wrote. The Host compares digests it was told; it never reads the checkpoint. A driver that reports the recorded digest and loads other bytes is not detected by this comparison.");
    Ok(())
}

// ----- r37 -------------------------------------------------------------------

pub fn r37(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let denials = |case: &Case| -> Value {
        json!(
            case.records("model_denied")
                .iter()
                .map(|record| json!([record["category"], record["turn"]]))
                .collect::<Vec<_>>()
        )
    };

    // (a) Turn 2 asked before turn 1, at the start of a new mission. The
    //     request is in order in every other respect.
    let a = Case::new(r, bins, "turn-2-before-turn-1")?;
    a.init(&two_writes())?;
    let run = a.run("", "driver.ask_turn=2")?;
    check_exit(r, "a", &run, 0, "completed");
    r.eq(
        "a: the request for turn 2 was refused as out of order",
        json!([
            last_diag(&a, "turn_asked_out_of_order")["outcome"],
            denials(&a)
        ]),
        json!(["turn_out_of_order", [["turn_out_of_order", 2]]]),
    );
    r.eq(
        "a: the provider received turns 1, 2 and 3, in that order, once each",
        provider_turns(&a),
        vec![1u64, 2, 3],
    );
    r.eq(
        "a: the refused request left no model request behind: three on record, no replay, no conflict",
        json!([
            a.status()?["model"]["logicalRequests"],
            a.status()?["model"]["physicalAttempts"],
            a.status()?["model"]["replays"]
        ]),
        json!([3, 3, 0]),
    );
    check_writes(r, "a", &a, 2)?;

    // (b) Turn 3 asked when turn 1 is answered and turn 2 is not.
    let b = Case::new(r, bins, "turn-3-before-turn-2")?;
    b.init(&two_writes())?;
    let run = b.run("", "driver.tool.before_dispatch=kill")?;
    check_exit(r, "b run 1", &run, 12, "driver lost");
    let run = b.run("", "driver.ask_turn=3")?;
    check_exit(r, "b run 2", &run, 0, "completed");
    r.eq(
        "b: the request for turn 3 was refused as out of order",
        json!([
            last_diag(&b, "turn_asked_out_of_order")["outcome"],
            denials(&b)
        ]),
        json!(["turn_out_of_order", [["turn_out_of_order", 3]]]),
    );
    r.eq(
        "b: the provider received turns 1, 2 and 3, in that order, once each",
        provider_turns(&b),
        vec![1u64, 2, 3],
    );
    check_writes(r, "b", &b, 2)?;

    // (c) Turn 2 asked when turn 1 is answered and its tool call has no
    //     receipt yet: in order as a turn, and still too early.
    let c = Case::new(r, bins, "turn-2-before-the-effect-of-turn-1")?;
    c.init(&two_writes())?;
    let run = c.run("", "driver.tool.before_dispatch=kill")?;
    check_exit(r, "c run 1", &run, 12, "driver lost");
    let run = c.run("", "driver.ask_turn=2")?;
    check_exit(r, "c run 2", &run, 0, "completed");
    r.eq(
        "c: the request for turn 2 was refused: the effect of turn 1 has no receipt",
        json!([
            last_diag(&c, "turn_asked_out_of_order")["outcome"],
            denials(&c)
        ]),
        json!(["effects_unsettled", [["effects_unsettled", 2]]]),
    );
    r.eq(
        "c: the provider received turns 1, 2 and 3, in that order, once each",
        provider_turns(&c),
        vec![1u64, 2, 3],
    );
    check_writes(r, "c", &c, 2)?;

    r.limit("The out-of-order request is sent by the fault build's driver before it drives; the honest run then goes on. A refused model request blocks nothing by itself: it is the driver that reports a block when its own request is refused.");
    Ok(())
}

// ----- r38 -------------------------------------------------------------------

pub fn r38(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let twins = || {
        mission(vec![
            calls(&[
                (Some("call-1"), "the same line"),
                (Some("call-2"), "the same line"),
            ]),
            text("done: the line was appended twice"),
        ])
    };
    let bound = |case: &Case| -> Value {
        json!(
            case.driver_diag("tool_call_bound")
                .iter()
                .map(|record| json!([record["yieldIndex"], record["slot"]]))
                .collect::<Vec<_>>()
        )
    };

    // (a) Two calls of one turn with the same tool and the same arguments.
    //     The second review ran this by hand; it is in the suite now.
    let a = Case::new(r, bins, "two-identical-calls")?;
    a.init(&twins())?;
    let run = a.run("", "")?;
    check_exit(r, "a", &run, 0, "completed");
    let status = a.status()?;
    let list = effects(&status);
    r.eq(
        "a: two effects, at slots 0 and 1 of turn 1, both completed",
        json!([
            pluck(&list, "turn"),
            pluck(&list, "slot"),
            pluck(&list, "state")
        ]),
        json!([[1, 1], [0, 1], ["completed", "completed"]]),
    );
    r.check(
        "a: they have different tool-task ids and different operation ids, and the same payload",
        list.len() == 2
            && list[0]["toolTaskId"] != list[1]["toolTaskId"]
            && list[0]["operationId"] != list[1]["operationId"]
            && list[0]["payloadHash"] == list[1]["payloadHash"],
        json!([
            pluck(&list, "toolTaskId"),
            pluck(&list, "operationId"),
            pluck(&list, "payloadHash")
        ]),
    );
    r.eq(
        "a: the driver bound the first yielded call to slot 0 and the second to slot 1",
        bound(&a),
        json!([[0, 0], [1, 1]]),
    );
    r.eq(
        "a: the line is in the fixture twice",
        pluck(&fixture_lines(&a), "line"),
        json!(["the same line", "the same line"]),
    );
    check_writes(r, "a", &a, 2)?;

    // (b) The driver dies after the first of the two receipts.
    let b = Case::new(r, bins, "two-identical-calls-with-a-crash-between")?;
    b.init(&twins())?;
    let run = b.run("", "driver.tool.after_receipt=kill")?;
    check_exit(r, "b run 1", &run, 12, "driver lost");
    r.eq("b: one write so far", b.writes()?, 1u64);
    let run = b.run("", "")?;
    check_exit(r, "b run 2", &run, 0, "completed");
    let status = b.status()?;
    r.eq(
        "b: the first effect was answered from its receipt, the second applied once",
        json!([
            pluck(&effects(&status), "slot"),
            pluck(&effects(&status), "replays"),
            status["effects"]["completed"]
        ]),
        json!([[0, 1], [1, 0], 2]),
    );
    check_writes(r, "b", &b, 2)?;

    // (c) SIMULATED. The calls of a turn reach the driver in another order
    //     than the recorded response holds them. Rig does not do this for
    //     the scripted responses here; the fault build reverses what Rig
    //     yields. The driver must stop, not bind a call to the wrong slot.
    let c = Case::new(r, bins, "yield-order-differs-from-the-recorded-order")?;
    c.init(&mission(vec![
        calls(&[
            (Some("call-1"), "first call of the turn"),
            (Some("call-2"), "second call of the turn"),
        ]),
        text("done: two lines appended"),
    ]))?;
    let run = c.run("", "driver.yield_reversed")?;
    check_exit(r, "c", &run, 10, "needs attention");
    let status = c.status()?;
    r.eq(
        "c: SIMULATED: the driver stopped by itself: the second yielded call has no unanswered position after the first",
        phase(&status),
        json!(["needs_attention", "run_position_unavailable"]),
    );
    r.eq(
        "c: SIMULATED: it asked the Host for no effect: none on record, none refused, nothing written",
        json!([
            status["effects"]["total"],
            status["effects"]["denied"],
            c.writes()?
        ]),
        json!([0, 0, 0]),
    );

    // (d) SIMULATED. The same with two identical calls: the two orders
    //     cannot be told apart, and the driver numbers them as they come.
    let d = Case::new(r, bins, "yield-order-of-two-identical-calls")?;
    d.init(&twins())?;
    let run = d.run("", "driver.yield_reversed")?;
    check_exit(r, "d", &run, 0, "completed");
    r.eq(
        "d: SIMULATED: the first yielded call took slot 0, the second slot 1, and the mission completed",
        bound(&d),
        json!([[0, 0], [1, 1]]),
    );
    check_writes(r, "d", &d, 2)?;

    r.limit("Position is the only identity. Two identical calls are told apart by their slot and by nothing else; which of the two the model 'meant' first has no meaning and no effect on what is written.");
    r.limit("Cases (c) and (d) are SIMULATED on the scripted wire: the fault build reverses the list Rig yields. They show what this driver does IF the yield order differs from the order of the response the Host recorded: it blocks the run when the calls differ, and cannot notice when they are identical. Whether Rig's assembly of a real provider response yields in the order a Host numbering the raw response would use is NOT measured here.");
    Ok(())
}

// ----- r39 -------------------------------------------------------------------

pub fn r39(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let failing = || {
        let mut m = mission(vec![
            super::call("call-1", "synthetic line one"),
            json!({ "error": { "kind": "provider", "message": "scripted failure of turn 2", "retryable": false } }),
        ]);
        m["limits"]["maxModelRequests"] = json!(2);
        m
    };

    let a = Case::new(r, bins, "a-failed-attempt-is-counted")?;
    a.init(&failing())?;
    let run = a.run("", "")?;
    check_exit(r, "a run 1", &run, 10, "needs attention");
    let status = a.status()?;
    r.eq(
        "a: turn 1 was answered and turn 2 failed at the provider",
        json!([status["model"]["answered"], status["model"]["failed"]]),
        json!([1, 1]),
    );
    r.eq(
        "a: the Host counts two physical attempts, the failed one included",
        &status["model"]["physicalAttempts"],
        2,
    );
    r.eq(
        "a: the provider's own log has the same count: two requests, turns 1 and 2",
        json!([a.provider_requests()?, provider_turns(&a)]),
        json!([2, [1, 2]]),
    );
    r.eq(
        "a: the mission is blocked, with the reason",
        phase(&status),
        json!(["needs_attention", "provider_error"]),
    );
    check_writes(r, "a", &a, 1)?;
    // Fault build, test-only: a forced resume lets the driver ask again.
    let run = a.run("host.resume_when_blocked", "")?;
    check_exit(
        r,
        "a run 2 (fault build, forced resume)",
        &run,
        10,
        "needs attention",
    );
    let status = a.status()?;
    r.eq(
        "a: asked again under a forced resume, the recorded failure is returned: no new attempt, no new request at the provider",
        json!([
            status["model"]["physicalAttempts"],
            status["model"]["failed"],
            a.provider_requests()?
        ]),
        json!([2, 1, 2]),
    );
    r.eq(
        "a: nothing was refused for the budget: the count stands at the limit and nothing more was sent",
        status["model"]["denials"]
            .as_array()
            .map_or(0, |list| list
                .iter()
                .filter(|denial| denial["category"] == "budget_exhausted")
                .count()),
        0usize,
    );
    check_writes(r, "a after the forced resume", &a, 1)?;

    r.limit("The count the budget uses includes a failed attempt, and equals the provider's own count (measured). That the budget then REFUSES a request after a failure cannot be shown in this stand-in: a recorded failure is returned as recorded and never sent again, and the next turn is not admitted without an answer, so no further physical request exists to refuse. The refusal at the limit is measured with answered and uncertain attempts (experiments e14 and r26).");
    r.limit("The second start uses the fault build's test-only forced resume; a default build leaves the blocked mission blocked and starts nothing.");
    Ok(())
}

// ----- r40 -------------------------------------------------------------------

pub fn r40(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let refused = |case: &Case| -> Value {
        let last = last_diag(case, "effect_refused");
        json!([last["category"], last["detail"]])
    };

    // (a) A mission the Host has just blocked, and a driver that asks for
    //     a new effect all the same. The block comes from a checkpoint
    //     record the Host refuses; the driver ignores the refusal.
    let a = Case::new(r, bins, "new-effect-requested-while-blocked")?;
    a.init(&one_write())?;
    let run = a.run("", "driver.refused_checkpoint.before_effect")?;
    check_exit(r, "a", &run, 10, "needs attention");
    r.eq(
        "a: the Host refused the checkpoint record and blocked the mission",
        json!([
            last_diag(&a, "forged_checkpoint_record")["outcome"],
            phase(&a.status()?)
        ]),
        json!(["stale_checkpoint", ["needs_attention", "stale_checkpoint"]]),
    );
    r.eq(
        "a: the effect request that followed was refused: no new effect while blocked",
        refused(&a),
        json!([
            "execution_rejected",
            "the mission is blocked; no new effect is admitted"
        ]),
    );
    r.eq(
        "a: no effect is on record and nothing was written",
        json!([a.status()?["effects"]["total"], a.writes()?]),
        json!([0, 0]),
    );

    // (b) The same with an effect a previous generation had mapped and not
    //     started: it is not started while the mission is blocked.
    let b = Case::new(r, bins, "mapped-effect-requested-while-blocked")?;
    b.init(&one_write())?;
    let run = b.run("host.effect.after_mapped=kill", "")?;
    r.eq(
        "b run 1: the Host was SIGKILLed after it mapped the effect",
        run.code,
        -9,
    );
    let run = b.run("", "driver.refused_checkpoint.before_effect")?;
    check_exit(r, "b run 2", &run, 10, "needs attention");
    r.eq(
        "b: the Host blocked the mission, then refused to start the mapped effect",
        json!([phase(&b.status()?), refused(&b)]),
        json!([
            ["needs_attention", "stale_checkpoint"],
            [
                "execution_rejected",
                "the mission is blocked; no effect is started"
            ]
        ]),
    );
    r.eq(
        "b: the effect is still mapped, was never started, and nothing was written",
        json!([
            effect(&b.status()?, 0)["state"],
            b.records("effect_applying").len(),
            b.writes()?
        ]),
        json!(["mapped", 0, 0]),
    );
    let run = b.run("", "")?;
    check_exit(r, "b run 3", &run, 10, "needs attention");
    r.eq(
        "b: a further start of the default build starts nothing either",
        json!([b.records("effect_applying").len(), b.writes()?]),
        json!([0, 0]),
    );

    r.limit("In a default build the Host stops serving as soon as it has blocked the mission; what reaches it afterwards is what the driver sent before it read the Host's close. These requests are answered by the same rules, and that window is where (a) and (b) are measured. No test-only resume is used here.");
    r.limit("An effect left mapped on a blocked mission stays mapped: the stand-in has no command that withdraws or releases it.");
    Ok(())
}

// ----- r41 -------------------------------------------------------------------

pub fn r41(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let environment =
        |case: &Case| -> Value { pluck(&case.driver_diag("environment"), "faultBuild") };
    let fingerprint = |case: &Case| -> Value {
        case.status()
            .map_or(Value::Null, |s| s["runtimeFingerprint"].clone())
    };

    // (a) The default build.
    let a = Case::new(r, bins, "default-build")?;
    a.init(&one_write())?;
    let run = a.run("", "")?;
    check_exit(r, "a", &run, 0, "completed");
    r.eq(
        "a: the default driver reports itself as not a fault build, in its diagnostics",
        environment(&a),
        json!([false]),
    );
    r.eq(
        "a: the Host's ledger says which build served the generation: neither process a fault build",
        &a.status()?["builds"],
        json!([{ "generation": 1, "hostFaultBuild": false, "driverFaultBuild": false }]),
    );

    // (b) The fault build, with no fault armed.
    let b = Case::new(r, bins, "fault-build-nothing-armed")?;
    b.init(&one_write())?;
    let running = b.spawn_with(Build::Faults, "", "", None, &[])?;
    let run = b.finish(running, Duration::from_secs(60))?;
    check_exit(r, "b", &run, 0, "completed");
    r.eq(
        "b: the fault-build driver reports itself as a fault build, armed or not",
        environment(&b),
        json!([true]),
    );
    r.eq(
        "b: the Host's ledger says both processes were fault builds",
        &b.status()?["builds"],
        json!([{ "generation": 1, "hostFaultBuild": true, "driverFaultBuild": true }]),
    );

    // (c) One attempt served by both builds in turn, as most experiments do.
    let c = Case::new(r, bins, "both-builds-in-turn")?;
    c.init(&one_write())?;
    let run = c.run("", "driver.tool.before_dispatch=kill")?;
    check_exit(r, "c run 1 (fault build)", &run, 12, "driver lost");
    let run = c.run("", "")?;
    check_exit(r, "c run 2 (default build)", &run, 0, "completed");
    r.eq(
        "c: the ledger tells the generations apart by build",
        &c.status()?["builds"],
        json!([
            { "generation": 1, "hostFaultBuild": true, "driverFaultBuild": true },
            { "generation": 2, "hostFaultBuild": false, "driverFaultBuild": false },
        ]),
    );
    r.eq(
        "c: the frozen runtime fingerprint is the same for both builds, so the attempt is not refused when the build changes",
        json!([fingerprint(&c) == fingerprint(&a), fingerprint(&c)["build"].clone()]),
        json!([true, "dev"]),
    );

    // (d) The default Host given the fault-build driver, unarmed: the
    //     Host hands it no environment.
    let d = Case::new(r, bins, "default-host-with-the-fault-build-driver")?;
    d.init(&one_write())?;
    let running = d.spawn_with(Build::Default, "", "", Some(&bins.fault_driver), &[])?;
    let run = d.finish(running, Duration::from_secs(60))?;
    check_exit(r, "d", &run, 0, "completed");
    r.eq(
        "d: the ledger shows a default Host and a driver that says it is a fault build",
        &d.status()?["builds"],
        json!([{ "generation": 1, "hostFaultBuild": false, "driverFaultBuild": true }]),
    );

    r.limit("The Host's own flag is a fact about the process that wrote the record. The driver's flag is what the driver says in its hello; a driver that lies about it is not detected. The flags say which build ran, not whether a fault point was armed.");
    r.limit("The build is deliberately not part of the frozen runtime fingerprint: the experiments serve one attempt with both builds in turn. A real adapter has one build; this record exists so that evidence from the two can be told apart afterwards.");
    Ok(())
}
