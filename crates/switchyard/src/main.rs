mod cli;

use std::path::Path;
#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use cli::{Cli, Command, MissionCommand, RuntimeSelection};
use serde_json::{Value, json};
use switchyard_core::{
    AdmitRequest, CommandBody, CommandKind, CommandOrigin, CreateMission, EffectProof, Error, Host,
    Phase, PlanSource, SuccessorChanges, write_export_exclusive,
};

/// SIGINT and SIGTERM in this process. The handler records the stop on the
/// shared flag the bridge read polls, then the waiting command admits
/// `cancel` and uses the existing confined stop proof.
#[cfg(any(
    test,
    all(
        feature = "pi-contract",
        feature = "linux-execution",
        target_os = "linux"
    )
))]
extern "C" fn on_operator_stop(_: libc::c_int) {
    STOP_SEEN.store(true, std::sync::atomic::Ordering::SeqCst);
    switchyard_core::request_operator_stop();
    // The next Ctrl-C uses the default disposition and ends the process.
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_DFL);
        libc::signal(libc::SIGTERM, libc::SIG_DFL);
    }
}

#[cfg(any(
    test,
    all(
        feature = "pi-contract",
        feature = "linux-execution",
        target_os = "linux"
    )
))]
fn arm_operator_stop() {
    STOP_ARMED.store(true, std::sync::atomic::Ordering::SeqCst);
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_operator_stop as *const () as usize;
        action.sa_flags = 0;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(libc::SIGINT, &action, std::ptr::null_mut());
        libc::sigaction(libc::SIGTERM, &action, std::ptr::null_mut());
    }
}

/// This process installed the stop handler at some point.
#[cfg(any(
    test,
    all(
        feature = "pi-contract",
        feature = "linux-execution",
        target_os = "linux"
    )
))]
static STOP_ARMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Give Ctrl-C and SIGTERM back their default disposition, when this process
/// armed them. A stop that arrives afterwards ends the process. With the
/// handler still installed it would be caught with nothing left to act on it.
#[cfg(any(
    test,
    all(
        feature = "pi-contract",
        feature = "linux-execution",
        target_os = "linux"
    )
))]
fn disarm_operator_stop() {
    if !STOP_ARMED.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_DFL);
        libc::signal(libc::SIGTERM, libc::SIG_DFL);
    }
}

/// The operator pressed Ctrl-C in this process. The core flag makes bridge
/// reads return, and the stop path clears it again before it asks Pi
/// anything. This one is never cleared, so a stop the core flag no longer
/// shows is still seen here.
static STOP_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// This process has acted on the stop: it tried to admit and deliver cancel.
static STOP_HANDLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A stop was seen and nothing has acted on it yet.
fn operator_stop_unhandled() -> bool {
    use std::sync::atomic::Ordering;
    (STOP_SEEN.load(Ordering::SeqCst) || switchyard_core::operator_stop_requested())
        && !STOP_HANDLED.load(Ordering::SeqCst)
}

/// Arm Ctrl-C before the first call that can open a confined bridge. Other
/// runtimes and builds keep the default disposition.
fn arm_for_confined(runtime: RuntimeSelection) {
    #[cfg(all(
        feature = "pi-contract",
        feature = "linux-execution",
        target_os = "linux"
    ))]
    if runtime == RuntimeSelection::ConfinedPi {
        arm_operator_stop();
    }
    let _ = runtime;
}

/// Act on a stop the operator requested: admit cancel as the operator and
/// deliver it under the confined stop proof.
///
/// Anything short of `cancelled` is an error, so the command exits non-zero
/// and says that the mission still needs `mission recover`. `during` names
/// what was interrupted.
fn cancel_on_operator_stop(
    host: &mut Host,
    mission: &str,
    during: &str,
) -> switchyard_core::Result<switchyard_core::MissionSnapshot> {
    STOP_HANDLED.store(true, std::sync::atomic::Ordering::SeqCst);
    match host.interrupt_operator(mission) {
        Ok(snapshot) if snapshot.phase == Phase::Cancelled => Ok(snapshot),
        Ok(snapshot) => Err(Error::guard(format!(
            "operator stop was requested during {during} and cancel was not confirmed: the mission is {}; run `mission recover`",
            snapshot.phase
        ))),
        Err(error) => Err(error.with_context(format!(
            "operator stop was requested during {during} and cancel was not confirmed; run `mission recover`"
        ))),
    }
}

/// The stop arrived before the operator's command was admitted. Cancel is
/// delivered and the command is not applied, which is reported as an error.
fn stopped_before_admission(host: &mut Host, mission: &str) -> Error {
    match cancel_on_operator_stop(host, mission, "the dispatch before admission") {
        Ok(_) => Error::guard(
            "operator stop was requested before the command was admitted; the command was not applied and the mission was cancelled",
        ),
        Err(error) => error,
    }
}

/// What this process knows about Ctrl-C when it is about to exit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopAtExit {
    /// No stop was seen.
    None,
    /// A stop was seen and this process acted on it: it admitted cancel and
    /// tried to deliver it.
    Handled,
    /// A stop was seen and nothing acted on it.
    Unhandled,
}

fn stop_at_exit() -> StopAtExit {
    if STOP_HANDLED.load(std::sync::atomic::Ordering::SeqCst) {
        StopAtExit::Handled
    } else if operator_stop_unhandled() {
        StopAtExit::Unhandled
    } else {
        StopAtExit::None
    }
}

/// How the process ends: its exit code, and the body for stderr if any.
#[derive(Debug)]
struct Exit {
    code: u8,
    error: Option<Value>,
}

/// The end of the command, on either result.
///
/// `run` has returned and dropped its host, which stops an open bridge under
/// proof and can take a while. The handler is still installed during that,
/// so a stop that arrived there, or after the last check in `run`, was
/// caught and nothing acted on it. A result is printed first. Then `disarm`
/// restores the default disposition, and only then is the stop read, so a
/// stop that arrives after this read ends the process and is not swallowed.
/// This happens on both results. A failed command used to skip both steps:
/// a stop during its cleanup was caught, and the exit said nothing about it.
///
/// An error is reported as it is. `operatorStop` is added to it when a stop
/// was seen, and says whether a cancel was attempted for it.
///
/// Exit 3: the workspace remains blocked; inspect `dispatched` and the
/// receipt. Exit 0 is success, `--persist-only` included. Exit 2 is
/// rejection or failure and does not prove that admission did not occur.
fn finish(
    result: switchyard_core::Result<Value>,
    print: impl FnOnce(&Value),
    disarm: impl FnOnce(),
    stop: impl FnOnce() -> StopAtExit,
) -> Exit {
    if let Ok(value) = &result {
        print(value);
    }
    disarm();
    let stop = stop();
    match result {
        // The result above stands, and the exit says that no cancel was
        // admitted for that stop.
        Ok(_) if stop == StopAtExit::Unhandled => Exit {
            code: 2,
            error: Some(json!({
                "ok": false,
                "error": {
                    "category": "guard_failed",
                    "message": "operator stop arrived after the command finished; no cancel was admitted for it",
                }
            })),
        },
        Ok(value) => Exit {
            code: if value.get("workspaceError").is_some() {
                3
            } else {
                0
            },
            error: None,
        },
        Err(error) => {
            let mut body = json!({
                "ok": false,
                "error": {
                    "category": error.category(),
                    "message": error.to_string(),
                }
            });
            match stop {
                StopAtExit::None => {}
                StopAtExit::Handled => {
                    body["operatorStop"] = json!({
                        "cancelAttempted": true,
                        "message": "operator stop was acted on: cancel was admitted or its admission was tried; the error says whether it was confirmed",
                    });
                }
                StopAtExit::Unhandled => {
                    body["operatorStop"] = json!({
                        "cancelAttempted": false,
                        "message": "operator stop arrived after the command failed; no cancel was admitted for it",
                    });
                }
            }
            Exit {
                code: 2,
                error: Some(body),
            }
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let exit = finish(
        run(cli),
        |value| println!("{value}"),
        || {
            #[cfg(all(
                feature = "pi-contract",
                feature = "linux-execution",
                target_os = "linux"
            ))]
            disarm_operator_stop();
        },
        stop_at_exit,
    );
    if let Some(body) = &exit.error {
        eprintln!("{body}");
    }
    ExitCode::from(exit.code)
}

/// From the dispatch before the admission to the admission itself.
///
/// The stop is read last, after `load` has read what the admission needs.
/// That read takes the database, and a stop that arrived during it was
/// missed when the check came before it: the command was then applied, and
/// cancelled afterwards. A stop seen here refuses the command, on every
/// path, also the ones with no dispatch before the admission.
///
/// `reconciled` is the result of that dispatch. Its error can be the bridge
/// read Ctrl-C abandoned, so a stop is reported in its place. The same
/// holds for an admission that fails while the stop is set: that is the
/// settle of `request_verification`, refused at its own boundary in the
/// core.
///
/// This check is the admission boundary of every other command. A stop
/// that arrives after it finds the command applied; the caller then cancels
/// and says so in its result.
fn admit_after_stop_check<C, S, T, E>(
    ctx: &mut C,
    reconciled: Result<(), E>,
    load: impl FnOnce(&mut C) -> Result<S, E>,
    stop_unhandled: impl Fn() -> bool,
    stopped: impl FnOnce(&mut C) -> E,
    admit: impl FnOnce(&mut C, S) -> Result<T, E>,
) -> Result<T, E> {
    let loaded = load(ctx);
    if stop_unhandled() {
        return Err(stopped(ctx));
    }
    reconciled?;
    let loaded = loaded?;
    match admit(ctx, loaded) {
        Err(_) if stop_unhandled() => Err(stopped(ctx)),
        result => result,
    }
}

/// The late side of the admission boundary. A stop that arrived after the
/// command was admitted cannot take the admission back: the command was
/// applied, and cancel was then admitted and confirmed. The result is still
/// `ok`, and this says what happened, so a caller does not read a cancelled
/// mission as the outcome of its command.
fn with_operator_stop(mut value: Value, stop_handled: bool) -> Value {
    if stop_handled {
        value["operatorStop"] = json!({
            "cancelAttempted": true,
            "commandApplied": true,
            "message": "operator stop arrived after the command was admitted; the command was applied and the mission was then cancelled",
        });
    }
    value
}

fn run(cli: Cli) -> switchyard_core::Result<Value> {
    let runtime = cli.runtime.unwrap_or(RuntimeSelection::Fake);
    // Flags only. Opening the host first would take the owner lock and
    // create the database. Same shape as the empty-acceptance refusal.
    // `--model-address` is not parsed and not resolved. Cancel and teardown
    // use this same entry, so they do not look up a name or read a credential.
    if cli.model_address.is_some() {
        return Err(Error::ModelAddressNotAllowed);
    }
    let model_endpoint = model_endpoint_from_flag(runtime, cli.model_endpoint.as_deref())?;
    match cli.command {
        Command::Mission { action } => match action {
            MissionCommand::AbandonExecution {
                db,
                mission,
                attempt,
                session,
                operation_id,
                payload_hash,
                expected_revision,
                command_id,
                actor,
                rationale,
            } => {
                let mut host = open_host(&db, runtime, model_endpoint.as_ref())?;
                let audit =
                    host.resolve_fake_execution(&switchyard_core::ExecutionResolutionRequest {
                        command_id,
                        binding: switchyard_core::RuntimeBinding {
                            mission_id: mission.clone(),
                            attempt_id: attempt,
                            session_id: session,
                            generation: host.generation(),
                        },
                        operation_id,
                        payload_hash,
                        expected_revision,
                        actor,
                        rationale,
                        decision: switchyard_core::ExecutionResolutionDecision::Abandon,
                    })?;
                Ok(
                    json!({"ok":true, "resolution":audit, "executionBlockRetained":true,
                    "nextSteps":"The execution block remains. On abandonment the mission stays in needs_attention. You can request cancel, but unresolved effects prevent cancellation from completing. Lifting this effect's block requires mission supersede-execution with fresh Host evidence (#125); the outcome stays unknown.",
                    "mission":host.snapshot(&mission)?.to_json()}),
                )
            }
            MissionCommand::SupersedeExecution {
                db,
                mission,
                attempt,
                session,
                operation_id,
                payload_hash,
                abandonment_command_id,
                abandonment_request_hash,
                expected_revision,
                command_id,
                actor,
                rationale,
            } => {
                let mut host = open_host(&db, runtime, model_endpoint.as_ref())?;
                let audit =
                    host.supersede_execution(&switchyard_core::ExecutionSupersessionRequest {
                        command_id,
                        binding: switchyard_core::RuntimeBinding {
                            mission_id: mission.clone(),
                            attempt_id: attempt,
                            session_id: session,
                            generation: host.generation(),
                        },
                        operation_id,
                        payload_hash,
                        abandonment_command_id,
                        abandonment_request_hash,
                        expected_revision,
                        actor,
                        rationale,
                    })?;
                let snapshot = host.snapshot(&mission)?;
                Ok(json!({
                    "ok": true,
                    "supersession": audit,
                    "outcomeKnown": false,
                    "executionBlocked": snapshot.execution_blocked,
                    "nextSteps": "The effect stays uncertain and the outcome stays unknown. The workspace digest is on the supersession. This command covers only the simulated journal; a Linux row stays blocked on a default build. Other unresolved effects still block pause, cancel, and recovery.",
                    "mission": snapshot.to_json()
                }))
            }
            MissionCommand::Workspace {
                db,
                mission,
                attempt,
                root,
            } => {
                let mut host = open_host(&db, runtime, model_endpoint.as_ref())?;
                let workspace = host.prepare_workspace(&mission, &attempt, &root)?;
                Ok(json!({"ok": true, "workspace": workspace.to_json()}))
            }
            MissionCommand::Write {
                db,
                mission,
                attempt,
                path,
                from,
                actor,
            } => {
                let mut host = open_host(&db, runtime, model_endpoint.as_ref())?;
                let write = host.operator_write(&mission, &attempt, &path, &from, &actor)?;
                Ok(json!({
                    "ok": true,
                    "write": {
                        "path": write.path,
                        "bytes": write.bytes,
                        "sha256": write.sha256,
                        "authoredBy": "operator",
                        "actor": write.actor,
                        "workspacePath": write.workspace_path,
                        "baseSha": write.base_sha,
                    },
                    "mission": host.snapshot(&mission)?.to_json(),
                }))
            }
            MissionCommand::Create {
                db,
                repo,
                issue,
                issue_title,
                objective,
                acceptance,
                actor,
                max_repairs,
                max_plan_revisions,
                admit,
                persist_only,
                payload,
                verifier,
                plan_source,
            } => {
                // This refusal uses only the flag. Opening the host first would
                // take the owner lock and bump host_owner.generation.
                if acceptance.trim().is_empty() {
                    return Err(Error::guard("acceptance criteria is required"));
                }
                let mut host = open_host(&db, runtime, model_endpoint.as_ref())?;
                let snapshot = host.create_mission_with_plan_source(
                    CreateMission {
                        repo,
                        issue_number: issue,
                        issue_title,
                        objective,
                        acceptance,
                        actor: actor.clone(),
                        max_repairs,
                        max_plan_revisions,
                    },
                    verifier,
                    PlanSource::parse(&plan_source)?,
                )?;
                let schedule_scenario = runtime == RuntimeSelection::ConfinedPi
                    && !persist_only
                    && admit.as_deref() == Some("approve_plan");
                if let Some(kind) = admit {
                    let body = command_body(
                        &kind,
                        &serde_json::from_str(&payload).map_err(|error| {
                            Error::guard(format!("payload is not JSON: {error}"))
                        })?,
                    )?;
                    host.admit(AdmitRequest {
                        command_id: None,
                        mission_id: snapshot.mission_id.clone(),
                        attempt_id: Some(snapshot.attempt_id.clone()),
                        expected_revision: snapshot.revision,
                        actor,
                        origin: CommandOrigin::Operator,
                        body,
                    })?;
                    if !persist_only {
                        // This dispatch opens the bridge. A dispatch error
                        // that Ctrl-C caused is the abandoned bridge read;
                        // the stop is handled below or by the wait.
                        arm_for_confined(runtime);
                        let dispatched = host.dispatch_pending(&snapshot.mission_id);
                        if !operator_stop_unhandled() {
                            dispatched?;
                        }
                        if ctrl_c_during_dispatch_admits_cancel(
                            operator_stop_unhandled(),
                            schedule_scenario,
                        ) {
                            cancel_on_operator_stop(&mut host, &snapshot.mission_id, "dispatch")?;
                        }
                    }
                }
                let mut created =
                    json!({"ok": true, "mission": host.snapshot(&snapshot.mission_id)?.to_json()});
                if schedule_scenario {
                    created["composedScenario"] =
                        json!(settle_confined(&mut host, &snapshot.mission_id, true)?);
                    created["mission"] = host.snapshot(&snapshot.mission_id)?.to_json();
                }
                // `--admit` applied its command before the dispatch that
                // Ctrl-C can interrupt, so a stop here is always late.
                Ok(with_operator_stop(
                    created,
                    STOP_HANDLED.load(std::sync::atomic::Ordering::SeqCst),
                ))
            }
            MissionCommand::Status { db, mission } => {
                let snapshots = Host::inspect(&db, mission.as_deref())?;
                Ok(json!({
                    "ok": true,
                    "readOnly": true,
                    "missions": snapshots.iter().map(|snapshot| snapshot.to_json()).collect::<Vec<_>>(),
                }))
            }
            MissionCommand::Export { db, mission, out } => {
                let document = Host::export_document(&db, &mission, env!("CARGO_PKG_VERSION"))?;
                let Some(path) = out else {
                    return Ok(document);
                };
                let text = format!("{document}\n");
                let written = write_export_exclusive(&path, text.as_bytes())?;
                Ok(json!({
                    "ok": true,
                    "out": path.display().to_string(),
                    "bytes": written.bytes,
                    "sha256": written.sha256,
                }))
            }
            MissionCommand::Command {
                db,
                mission,
                kind,
                expected_revision,
                attempt,
                command_id,
                actor,
                payload,
                persist_only,
            } => {
                let mut host = open_host(&db, runtime, model_endpoint.as_ref())?;
                let body = command_body(
                    &kind,
                    &serde_json::from_str(&payload)
                        .map_err(|error| Error::guard(format!("payload is not JSON: {error}")))?,
                )?;
                let is_stop = matches!(body, CommandBody::Pause | CommandBody::Cancel);
                let approve_plan = matches!(body, CommandBody::ApprovePlan { .. });
                let repair = matches!(
                    body,
                    CommandBody::AuthorizeBoundedRepair { .. } | CommandBody::RequestChanges { .. }
                );
                // Reconcile once per invocation. `--persist-only` skips that
                // and both dispatches, so it cannot create a worktree.
                // Isolated workspace failures still allow admission and stop
                // delivery. Never drain earlier work before admitting a stop.
                // An unresolved Linux effect makes recover return
                // `execution_blocked` before a stop can be admitted. That block
                // is what pause and cancel clear, so only that error continues.
                // A ready workspace is still reconciled. An uncertain one is
                // still reported.
                let workspace_error = if persist_only {
                    None
                } else {
                    match host.recover_workspace(&mission) {
                        Ok(_) => None,
                        Err(error) if error.is_isolated_workspace_failure() => Some(error),
                        Err(error)
                            if is_stop && matches!(error, Error::ExecutionBlocked { .. }) =>
                        {
                            None
                        }
                        Err(error) => return Err(error),
                    }
                };
                // Every call below can open a confined bridge: the dispatch
                // before admission, a `request_verification` admission (its
                // settle stops the bridge under proof), and the dispatch
                // after it. Ctrl-C is armed before the first of them. With
                // the default disposition it would end the process with the
                // bridge up and its connection count unwritten.
                // `--persist-only` skips both dispatches and not the settle.
                let settles = matches!(body, CommandBody::RequestVerification { .. });
                if !persist_only || settles {
                    arm_for_confined(runtime);
                }
                let reconciled = if !persist_only && !is_stop && workspace_error.is_none() {
                    host.dispatch_reconciled(&mission).map(|_| ())
                } else {
                    Ok(())
                };
                // The stop is read on every path, also the ones with no
                // dispatch before the admission, and after the snapshot the
                // admission needs: a stop that arrived since arming refuses
                // the command instead of applying it and then cancelling.
                let admitted = admit_after_stop_check(
                    &mut host,
                    reconciled,
                    |host| host.snapshot(&mission),
                    operator_stop_unhandled,
                    |host| stopped_before_admission(host, &mission),
                    |host, current| {
                        host.admit(AdmitRequest {
                            command_id,
                            mission_id: mission.clone(),
                            attempt_id: attempt.or(Some(current.attempt_id)),
                            expected_revision,
                            actor,
                            origin: CommandOrigin::Operator,
                            body,
                        })
                    },
                )?;
                if !persist_only {
                    // A dispatch error that Ctrl-C caused is the abandoned
                    // bridge read. The stop is handled below.
                    if is_stop || workspace_error.is_some() {
                        let delivered = host.dispatch_stops(&mission).map_err(|stop_error| {
                            if let Some(error) = &workspace_error {
                                stop_error.with_context(format!(
                                    "workspace reconciliation also failed: {error}"
                                ))
                            } else {
                                stop_error
                            }
                        });
                        if !operator_stop_unhandled() {
                            delivered?;
                        }
                    } else if let Err(error) = host.dispatch_reconciled(&mission)
                        && !operator_stop_unhandled()
                    {
                        return Err(error);
                    }
                }
                let enters_wait = runtime == RuntimeSelection::ConfinedPi
                    && (approve_plan || repair)
                    && !persist_only
                    && workspace_error.is_none();
                // A command that does not enter the foreground wait would
                // otherwise print ok and exit 0 with no cancel admitted.
                if ctrl_c_during_dispatch_admits_cancel(operator_stop_unhandled(), enters_wait) {
                    cancel_on_operator_stop(&mut host, &mission, "dispatch")?;
                }
                let scenario = if enters_wait {
                    Some(settle_confined(&mut host, &mission, approve_plan)?)
                } else {
                    None
                };
                // A stop this process acted on after the admission: every
                // stop before it returned above, and a cancel that was not
                // confirmed is an error.
                let stopped_after_admission =
                    STOP_HANDLED.load(std::sync::atomic::Ordering::SeqCst);
                let snapshot = host.snapshot(&mission)?;
                let command = snapshot
                    .commands
                    .iter()
                    .find(|c| c.id == admitted.command_id)
                    .ok_or(Error::NotFound)?;
                let command_state = command.state.clone();
                let dispatched = command.receipt_id.is_some();
                if let Some(error) = workspace_error {
                    let mission_json = snapshot.to_json();
                    let revision = mission_json["revision"].clone();
                    return Ok(with_scenario(
                        with_operator_stop(
                            json!({
                                "ok": true,
                                "dispatched": dispatched,
                                "idempotent": admitted.idempotent,
                                "commandId": admitted.command_id,
                                "requestId": admitted.request_id,
                                "payloadHash": admitted.payload_hash,
                                "commandState": command_state,
                                "revision": revision,
                                "workspaceError": {
                                    "category": error.category(),
                                    "message": error.to_string(),
                                },
                                "mission": mission_json,
                            }),
                            stopped_after_admission,
                        ),
                        scenario,
                    ));
                }
                Ok(with_scenario(
                    with_operator_stop(
                        json!({
                            "ok": true,
                            "dispatched": dispatched,
                            "idempotent": admitted.idempotent,
                            "commandId": admitted.command_id,
                            "requestId": admitted.request_id,
                            "payloadHash": admitted.payload_hash,
                            "commandState": command_state,
                            "mission": snapshot.to_json(),
                        }),
                        stopped_after_admission,
                    ),
                    scenario,
                ))
            }
            MissionCommand::Recover { db, mission } => {
                let mut host = open_host(&db, runtime, model_endpoint.as_ref())?;
                // Recover opens the bridge and can send pending work, so
                // Ctrl-C here cancels as it does in `mission command`.
                arm_for_confined(runtime);
                let recovered = host.recover(&mission);
                if operator_stop_unhandled() {
                    let stopped = cancel_on_operator_stop(&mut host, &mission, "recover")?;
                    return Ok(json!({"ok": true, "mission": stopped.to_json()}));
                }
                let snapshot = recovered?;
                Ok(json!({"ok": true, "mission": snapshot.to_json()}))
            }
            MissionCommand::Notify {
                db,
                mission,
                json_body,
            } => {
                let mut host = open_host(&db, runtime, model_endpoint.as_ref())?;
                let value: Value = serde_json::from_str(&json_body)
                    .map_err(|error| Error::guard(format!("notification is not JSON: {error}")))?;
                let outcome = host.apply_notification_json(&mission, &value)?;
                Ok(json!({
                    "ok": true,
                    "phase": outcome.phase().as_str(),
                    "revision": outcome.revision(),
                    "mission": host.snapshot(&mission)?.to_json(),
                }))
            }
            MissionCommand::Plan {
                db,
                mission,
                file,
                quiescent,
            } => {
                let mut host = open_host(&db, runtime, model_endpoint.as_ref())?;
                let outcome = host.apply_plan_file(&mission, &file, quiescent)?;
                Ok(json!({
                    "ok": true,
                    "phase": outcome.phase().as_str(),
                    "revision": outcome.revision(),
                    "mission": host.snapshot(&mission)?.to_json(),
                }))
            }
            MissionCommand::Lock { db } => {
                let host = open_host(&db, runtime, model_endpoint.as_ref())?;
                println!(
                    "{}",
                    json!({
                        "ok": true,
                        "holding": true,
                        "generation": host.generation(),
                    })
                );
                let _ = std::io::Write::flush(&mut std::io::stdout());
                let mut ignored = String::new();
                let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut ignored);
                Ok(json!({"ok": true, "released": true, "generation": host.generation()}))
            }
            MissionCommand::Successor {
                db,
                mission,
                actor,
                objective,
                acceptance,
                max_repairs,
                max_plan_revisions,
                verifier,
                plan_source,
            } => {
                // An acceptance override is CLI input. Refuse it before the
                // host open bumps host_owner.generation. Omitting the flag
                // still copies the source, inside the host.
                let acceptance = acceptance_override(&acceptance)?;
                let mut host = open_host(&db, runtime, model_endpoint.as_ref())?;
                let snapshot = host.create_successor_with(
                    &mission,
                    &actor,
                    &SuccessorChanges {
                        objective,
                        acceptance,
                        max_repairs,
                        max_plan_revisions,
                        verifier_json: verifier,
                        plan_source: match plan_source {
                            Some(value) => Some(PlanSource::parse(&value)?),
                            None => None,
                        },
                    },
                )?;
                Ok(json!({"ok": true, "mission": snapshot.to_json()}))
            }
            MissionCommand::Verify { db, mission } => {
                let mut host = open_host(&db, runtime, model_endpoint.as_ref())?;
                let (snapshot, outcome) = host.verify_mission(&mission)?;
                Ok(json!({
                    "ok": true,
                    "outcome": outcome,
                    "mission": snapshot.to_json(),
                }))
            }
            MissionCommand::Content {
                db,
                mission,
                digest,
                expected_revision,
                actor,
            } => {
                let mut host = open_host(&db, runtime, model_endpoint.as_ref())?;
                let snapshot =
                    host.note_content_digest(&mission, expected_revision, &digest, &actor)?;
                Ok(json!({"ok": true, "mission": snapshot.to_json()}))
            }
        },
    }
}

/// Parsed endpoint once `pi-contract` and `linux-execution` are both enabled.
/// Other builds keep the flag checks and refuse the runtime before launch.
#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
type CliModelEndpoint = switchyard_core::ModelEndpoint;
#[cfg(not(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
)))]
type CliModelEndpoint = ();

fn open_host(
    db: &Path,
    runtime: RuntimeSelection,
    model_endpoint: Option<&CliModelEndpoint>,
) -> switchyard_core::Result<Host> {
    match runtime {
        RuntimeSelection::Fake => Host::open(db).map_err(suggest_confined_runtime),
        RuntimeSelection::ConfinedPi => open_confined(db, model_endpoint.cloned()),
    }
}

fn suggest_confined_runtime(error: Error) -> Error {
    if error.to_string().contains("no adapter replacement") {
        error.with_context(
            "pass --runtime confined-pi to reopen a confined ledger; FakeRuntime cannot replace it",
        )
    } else {
        error
    }
}

#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
fn open_confined(
    db: &Path,
    model_endpoint: Option<switchyard_core::ModelEndpoint>,
) -> switchyard_core::Result<Host> {
    use switchyard_core::{ConfinedPiConfig, LinuxExecutionConfig};

    // The endpoint was parsed from `--model-endpoint` before this open.
    // Unset keeps default-deny egress and the `s3-acceptance` faux provider.
    // Set selects `product`: one provider over the model socket, no faux.
    let pi_runtime = env_path("SWITCHYARD_PI_RUNTIME")?;
    let bubblewrap = env_path("SWITCHYARD_BWRAP")?;
    let cgroup_root = env_path("SWITCHYARD_CGROUP_ROOT")?;
    let node = env_path("SWITCHYARD_PI_NODE")?;
    let launcher = env_path("SWITCHYARD_BRIDGE_LAUNCHER")?;
    let policy = env_path("SWITCHYARD_BRIDGE_POLICY")?;
    let helper = env_path("SWITCHYARD_EXECUTION_HELPER")?;
    let root = bridge_root(db)?;
    // No endpoint: `s3-acceptance` (the faux provider). An endpoint: `product`.
    // Egress stays denied when the flag is omitted. No credential file is read.
    let fixture = if model_endpoint.is_some() {
        "product"
    } else {
        "s3-acceptance"
    };
    Host::open_confined_pi(
        db,
        ConfinedPiConfig {
            root,
            cgroup_root: cgroup_root.clone(),
            runtime: pi_runtime,
            node,
            bubblewrap: bubblewrap.clone(),
            launcher,
            policy,
            model_endpoint,
        },
        LinuxExecutionConfig {
            cgroup_root,
            bubblewrap,
            helper,
            crash_at: None,
            probe_request: None,
            fail_launch: false,
        },
        confined_fixture(fixture)?.as_str(),
    )
}

/// `default` is the fixture the flags select: `product` with a model
/// endpoint, the composed `s3-acceptance` replay without one. Tests may set
/// `SWITCHYARD_CONFINED_FIXTURE` to another allowlisted fixture so the
/// foreground wait stays open. An unset variable keeps `default`. Any other
/// value is refused, and so is any value on an endpoint mission.
#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
fn confined_fixture(default: &'static str) -> switchyard_core::Result<String> {
    choose_confined_fixture(
        default,
        std::env::var("SWITCHYARD_CONFINED_FIXTURE").ok().as_deref(),
    )
}

/// The override names a faux-provider fixture. `product` is the one fixture
/// that talks to the model socket, so the override never replaces it and is
/// never dropped silently: the two together are refused.
#[cfg(any(
    test,
    all(
        feature = "pi-contract",
        feature = "linux-execution",
        target_os = "linux"
    )
))]
fn choose_confined_fixture(
    default: &'static str,
    requested: Option<&str>,
) -> switchyard_core::Result<String> {
    match requested {
        None => Ok(default.into()),
        Some(_) if default == "product" => Err(switchyard_core::Error::guard(
            "SWITCHYARD_CONFINED_FIXTURE cannot be combined with --model-endpoint; unset it to run the product fixture",
        )),
        Some(value)
            if matches!(
                value,
                "answer"
                    | "file-write"
                    | "process-fast"
                    | "process-hold"
                    | "process-cancel"
                    | "tools"
                    | "s3-acceptance"
            ) =>
        {
            Ok(value.into())
        }
        Some(value) => Err(switchyard_core::Error::guard(format!(
            "SWITCHYARD_CONFINED_FIXTURE={value} is not a CLI fixture"
        ))),
    }
}

#[cfg(not(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
)))]
fn open_confined(db: &Path, model_endpoint: Option<()>) -> switchyard_core::Result<Host> {
    let _ = (db, model_endpoint);
    Err(Error::guard(
        "confined Pi runtime requires Linux with the pi-contract and linux-execution build; refusing to fall back to FakeRuntime",
    ))
}

#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
fn env_path(key: &str) -> switchyard_core::Result<PathBuf> {
    let value = std::env::var(key).map_err(|_| {
        Error::guard(format!(
            "confined Pi runtime requires {key}; refusing to fall back to FakeRuntime"
        ))
    })?;
    let path = PathBuf::from(&value);
    if !path.is_absolute() || !path.exists() {
        return Err(Error::guard(format!(
            "confined Pi runtime requires {key} to be an existing absolute path; refusing to fall back to FakeRuntime"
        )));
    }
    Ok(path)
}

/// `--model-endpoint` is a `String`, so clap rejects a non-Unicode argument
/// before `run`. There is no `OsString` branch and this function never sees
/// those bytes.
fn model_endpoint_from_flag(
    runtime: RuntimeSelection,
    value: Option<&str>,
) -> switchyard_core::Result<Option<CliModelEndpoint>> {
    let Some(value) = value else {
        return Ok(None);
    };
    if runtime != RuntimeSelection::ConfinedPi {
        return Err(Error::model_endpoint_not_allowed(
            "--model-endpoint is valid only with --runtime confined-pi",
        ));
    }
    // Scheme only. The rest of an https URL is not read into the error.
    if matches!(value.split_once("://"), Some(("https", _))) {
        return Err(Error::model_endpoint_not_allowed(
            "HTTPS model endpoints require a TLS client; only credential-free HTTP routes are supported",
        ));
    }
    if !endpoint_authority_is_loopback(value) {
        return Err(Error::model_endpoint_not_allowed(
            "--model-endpoint accepts only a loopback IP literal in 127.0.0.0/8 or ::1, with or without a port; hostnames and other addresses are refused without a DNS lookup",
        ));
    }
    // Path is not normalised. Empty, `/`, `/v1/`, any other path, and any
    // query or fragment are refused here, before open_host. Way out: use
    // `http://<ip>:<port>/v1`.
    if !endpoint_path_is_exactly_v1(value) {
        return Err(Error::model_endpoint_not_allowed(
            "--model-endpoint path must be /v1 with no query or fragment; use http://<ip>:<port>/v1",
        ));
    }
    if !endpoint_port_is_valid(value) {
        return Err(Error::model_endpoint_not_allowed(
            "model endpoint must be one http URL without credentials",
        ));
    }
    if !endpoint_host_is_loopback_literal(value) {
        return Err(Error::model_endpoint_not_allowed(
            "--model-endpoint accepts only a loopback IP literal in 127.0.0.0/8 or ::1, with or without a port; hostnames and other addresses are refused without a DNS lookup",
        ));
    }
    Ok(Some(parse_pinned_loopback(value)?))
}

/// True only for the exact path `/v1`, with no query and no fragment.
/// `/`, `/v1/`, an empty path, and every other path are false. Nothing is rewritten.
fn endpoint_path_is_exactly_v1(input: &str) -> bool {
    let Some((_, rest)) = input.split_once("://") else {
        return false;
    };
    if rest.contains(['?', '#']) {
        return false;
    }
    match rest.split_once('/') {
        Some((_, path)) => path == "v1",
        None => false,
    }
}

/// Loopback check of the authority only, so a bad path can be refused without
/// calling it a hostname. The path, query, and fragment are not rewritten.
fn endpoint_authority_is_loopback(input: &str) -> bool {
    let Some((scheme, rest)) = input.split_once("://") else {
        return false;
    };
    if scheme != "http" {
        return false;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty()
        || authority.contains(['@', '\\', '%'])
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    endpoint_host_is_loopback_literal(&format!("http://{authority}/v1"))
}

/// True only for an `http` URL whose host is an IPv4 address in
/// `127.0.0.0/8` or the IPv6 address `::1`. `https` is not a loopback literal.
///
/// This never resolves a name. [`parse_pinned_loopback`] calls
/// `ModelEndpoint::parse` only after this returns true. That parser does call
/// `to_socket_addrs`, and only on the IP literal this function already
/// accepted, so the call does not look up a name.
fn endpoint_host_is_loopback_literal(input: &str) -> bool {
    let Some((scheme, rest)) = input.split_once("://") else {
        return false;
    };
    if scheme != "http" {
        return false;
    }
    // Userinfo, query, fragment, and escapes are not a loopback literal.
    // Rejecting them here avoids handing a non-literal to the resolver.
    if rest.contains(['@', '\\', '#', '?', '%'])
        || rest.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let authority = rest
        .split_once('/')
        .map(|(authority, _)| authority)
        .unwrap_or(rest);
    let host = if let Some(body) = authority.strip_prefix('[') {
        let Some((host, after)) = body.split_once(']') else {
            return false;
        };
        if !(after.is_empty() || after.starts_with(':')) {
            return false;
        }
        host
    } else if authority.matches(':').count() > 1 {
        return false;
    } else {
        match authority.rsplit_once(':') {
            Some((host, port))
                if !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()) =>
            {
                host
            }
            Some(_) => return false,
            None => authority,
        }
    };
    if host.is_empty() {
        return false;
    }
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        return ip.is_loopback();
    }
    host.parse::<std::net::Ipv6Addr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// Port rules shared with `parse_port` in
/// `switchyard-core`'s `execution/confined_pi/egress.rs`.
/// A missing port is the scheme default and is valid. This copy exists so the
/// ungated CLI can refuse a bad port before `ModelEndpoint::parse`. Keep the
/// two checks in step: empty, a leading zero, `0`, and anything outside `u16`
/// are rejected. No name is resolved here.
fn endpoint_port_is_valid(input: &str) -> bool {
    let Some((_, rest)) = input.split_once("://") else {
        return false;
    };
    let authority = rest
        .split_once('/')
        .map(|(authority, _)| authority)
        .unwrap_or(rest);
    let port = if let Some(body) = authority.strip_prefix('[') {
        let Some((_, after)) = body.split_once(']') else {
            return false;
        };
        if after.is_empty() {
            return true;
        }
        let Some(port) = after.strip_prefix(':') else {
            return false;
        };
        port
    } else {
        match authority.rsplit_once(':') {
            Some((_, port)) => port,
            None => return true,
        }
    };
    if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    if port.len() > 1 && port.starts_with('0') {
        return false;
    }
    matches!(port.parse::<u16>(), Ok(value) if value != 0)
}

/// Pins a loopback literal. Callers have already rejected every hostname.
#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
fn parse_pinned_loopback(value: &str) -> switchyard_core::Result<switchyard_core::ModelEndpoint> {
    // Keep the parser's detail. Do not wrap `error.to_string()`: a guard's
    // display already includes "guard failed", and the category is the
    // endpoint refusal either way.
    switchyard_core::ModelEndpoint::parse(value).map_err(|error| {
        Error::model_endpoint_not_allowed(
            error
                .refusal_detail()
                .unwrap_or("model endpoint must be one http URL without credentials"),
        )
    })
}

#[cfg(not(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
)))]
fn parse_pinned_loopback(value: &str) -> switchyard_core::Result<()> {
    // The shape is a loopback literal. This build has no `ModelEndpoint`;
    // `open_confined` refuses the runtime before launch.
    let _ = value;
    Ok(())
}

#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
fn bridge_root(db: &Path) -> switchyard_core::Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    let canonical_db = if db.exists() {
        std::fs::canonicalize(db).map_err(Error::storage)?
    } else {
        let parent = db
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if !parent.exists() {
            return Err(Error::guard(
                "database directory must already exist; the confined runtime does not create parent directories",
            ));
        }
        let name = db
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| Error::guard("database path has no UTF-8 file name"))?;
        std::fs::canonicalize(parent)
            .map_err(Error::storage)?
            .join(name)
    };
    let parent = canonical_db
        .parent()
        .ok_or_else(|| Error::guard("database path has no parent"))?;
    let name = canonical_db
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| Error::guard("database path has no UTF-8 file name"))?;
    let root = parent.join(format!("{name}.pi-bridge"));
    let owner = std::fs::metadata("/proc/self")
        .map_err(Error::storage)?
        .uid();
    match std::fs::symlink_metadata(&root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = std::fs::DirBuilder::new();
            builder.mode(0o700);
            builder.create(&root).map_err(Error::storage)?;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))
                .map_err(Error::storage)?;
        }
        Err(error) => return Err(Error::storage(error)),
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(Error::guard(
                    "confined Pi bridge root must be a real directory",
                ));
            }
            if meta.uid() != owner || meta.mode() & 0o7777 != 0o700 {
                return Err(Error::guard(
                    "confined Pi bridge root has an unexpected owner or mode; refusing to change it",
                ));
            }
        }
    }
    std::fs::canonicalize(&root).map_err(Error::storage)
}

/// Foreground wait after `approve_plan` or a repair has been admitted.
///
/// The old fixed 60s cap is the frozen bridge wall (20 minutes per
/// generation) and the attempt wall. SIGINT/SIGTERM admits `cancel` as the
/// operator and delivers it through [`Host::interrupt_operator`]; a cancel
/// that is not confirmed is an error and a non-zero exit. A missing effect
/// or a poll failure with no stop requested stays `"pending"`; that never
/// turns a committed command into `guard_failed`.
///
/// TODO(#217): the product fixture uses this same wait. There is no
/// product-mode flag; the frozen budgets are the gate.
#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
fn has_pending_runtime_work(snapshot: &switchyard_core::MissionSnapshot) -> bool {
    snapshot.commands.iter().any(|command| {
        command.state == "pending" && command.kind != "pause" && command.kind != "cancel"
    })
}

#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
fn latest_repair_state(snapshot: &switchyard_core::MissionSnapshot) -> Option<&str> {
    snapshot
        .commands
        .iter()
        .rev()
        .find(|command| {
            command.kind == "authorize_bounded_repair" || command.kind == "request_changes"
        })
        .map(|command| command.state.as_str())
}

/// The state of the approval the plan wait follows. This reads the latest
/// `approve_plan` of the mission, not the command this process admitted.
/// Where the wait runs they are the same command: a confined mission admits
/// one approval, a second is refused and leaves no command, and an approval
/// sent again is the stored one (the core test
/// `confined_mission_has_one_approval_for_the_plan_wait_to_read`). The
/// refusal recorded for a mission with no frozen inputs is an `approve_plan`
/// command too, and its admission returns an error before any wait.
#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
fn latest_approval_state(snapshot: &switchyard_core::MissionSnapshot) -> Option<&str> {
    snapshot
        .commands
        .iter()
        .rev()
        .find(|command| command.kind == "approve_plan")
        .map(|command| command.state.as_str())
}

/// Ctrl-C during a dispatch that will not enter the foreground wait must
/// admit cancel. The wait path admits it itself.
fn ctrl_c_during_dispatch_admits_cancel(
    stop_requested: bool,
    enters_foreground_wait: bool,
) -> bool {
    stop_requested && !enters_foreground_wait
}

/// The foreground wait loop.
///
/// `step` runs one poll and returns the outcome that ends the wait, if any.
/// `stop` is read before every step and again after it. A stop seen after a
/// step wins over whatever that step concluded: its poll error can be the
/// bridge read Ctrl-C abandoned, and an ordinary outcome would exit 0 with no
/// cancel admitted. `interrupt` then decides the result, and its error is
/// returned as it is.
#[cfg(any(
    test,
    all(
        feature = "pi-contract",
        feature = "linux-execution",
        target_os = "linux"
    )
))]
fn wait_for_outcome<H, E>(
    host: &mut H,
    stop: impl Fn() -> bool,
    mut step: impl FnMut(&mut H) -> Option<&'static str>,
    interrupt: impl FnOnce(&mut H) -> Result<&'static str, E>,
    pause: std::time::Duration,
) -> Result<&'static str, E> {
    loop {
        if stop() {
            return interrupt(host);
        }
        let outcome = step(host);
        if stop() {
            return interrupt(host);
        }
        if let Some(outcome) = outcome {
            return Ok(outcome);
        }
        std::thread::sleep(pause);
    }
}

/// One poll of the foreground wait. `Some` ends the wait.
#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
fn wait_step(
    host: &mut Host,
    mission: &str,
    require_composed: bool,
    budgets: Option<&switchyard_core::FrozenBudgets>,
    s3_acceptance: bool,
) -> Option<&'static str> {
    if host.poll_runtime(mission).is_err() {
        let exhausted = host.snapshot(mission).is_ok_and(|snapshot| {
            snapshot.attention_reason.as_deref() == Some("runtime_budget_exhausted")
        });
        return Some(if exhausted {
            "needs_attention"
        } else {
            "pending"
        });
    }
    if host.enforce_attempt_wall(mission).is_err() {
        return Some("needs_attention");
    }
    let Ok(snapshot) = host.snapshot(mission) else {
        return Some("pending");
    };
    if snapshot.attention_reason.as_deref() == Some("runtime_budget_exhausted") {
        return Some("needs_attention");
    }
    let value = snapshot.to_json();
    let idle = value["piHost"]["observation"]["runtimeIdle"] == true;
    let pending = has_pending_runtime_work(&snapshot);
    let failed_or_unanswered = value["piHost"]["observation"]["runFailure"].is_string();
    if require_composed {
        if let Some(outcome) = switchyard_core::approval_wait_outcome(
            latest_approval_state(&snapshot),
            s3_acceptance,
            idle,
            pending,
            composed_scenario_settled(&value),
            failed_or_unanswered,
        ) {
            return Some(outcome);
        }
    } else if let Some(outcome) = switchyard_core::repair_wait_outcome(
        idle,
        latest_repair_state(&snapshot),
        failed_or_unanswered,
    ) {
        return Some(outcome);
    }
    if let Some(wall) = budgets.and_then(|budgets| budgets.bridge_wall)
        && host
            .generation_over_bridge_wall(mission, wall)
            .unwrap_or(false)
    {
        let _ = host.exhaust_runtime_budget(mission);
        return Some("needs_attention");
    }
    None
}

fn settle_confined(
    host: &mut Host,
    mission: &str,
    require_composed: bool,
) -> switchyard_core::Result<&'static str> {
    #[cfg(all(
        feature = "pi-contract",
        feature = "linux-execution",
        target_os = "linux"
    ))]
    {
        // Both callers armed Ctrl-C before the dispatch that precedes this
        // wait. It is not armed again here: a stop that arrived in between
        // restored the default disposition, and arming after it would catch
        // the next Ctrl-C instead of letting it end the process.
        let budgets = host.frozen_budgets(mission).ok().flatten();
        let s3_acceptance = host.s3_acceptance_replay(mission);
        wait_for_outcome(
            host,
            operator_stop_unhandled,
            |host| {
                wait_step(
                    host,
                    mission,
                    require_composed,
                    budgets.as_ref(),
                    s3_acceptance,
                )
            },
            |host| {
                cancel_on_operator_stop(host, mission, "the foreground wait").map(|_| "cancelled")
            },
            std::time::Duration::from_millis(20),
        )
    }
    #[cfg(not(all(
        feature = "pi-contract",
        feature = "linux-execution",
        target_os = "linux"
    )))]
    {
        let _ = (host, mission, require_composed);
        Ok("pending")
    }
}

fn with_scenario(mut value: Value, scenario: Option<&str>) -> Value {
    if let Some(scenario) = scenario {
        value["composedScenario"] = json!(scenario);
    }
    value
}

#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
fn composed_scenario_settled(value: &Value) -> bool {
    let idle = value["piHost"]["observation"]["runtimeIdle"] == true;
    let effects = value["linuxExecutionEffects"].as_array();
    let has =
        |method: &str| effects.is_some_and(|rows| rows.iter().any(|row| row["method"] == method));
    idle && has("write_file") && has("exec_start") && has("exec_status")
}

fn acceptance_override(values: &[String]) -> switchyard_core::Result<Option<String>> {
    if values.is_empty() {
        return Ok(None);
    }
    let mut parts = Vec::with_capacity(values.len());
    for value in values {
        if let Some(path) = value.strip_prefix('@') {
            if path.is_empty() {
                return Err(Error::guard("acceptance file path is empty"));
            }
            let text = std::fs::read_to_string(path).map_err(|error| {
                Error::guard(format!("acceptance file {path} could not be read: {error}"))
            })?;
            let text = text
                .strip_suffix("\r\n")
                .or_else(|| text.strip_suffix('\n'))
                .unwrap_or(&text);
            push_acceptance(&mut parts, text)?;
        } else {
            push_acceptance(&mut parts, value)?;
        }
    }
    Ok(Some(parts.join("\n")))
}

fn push_acceptance(parts: &mut Vec<String>, text: &str) -> switchyard_core::Result<()> {
    if text.trim().is_empty() {
        return Err(Error::guard("acceptance criteria is required"));
    }
    parts.push(text.to_string());
    Ok(())
}

fn command_body(kind: &str, payload: &Value) -> switchyard_core::Result<CommandBody> {
    let kind: CommandKind = kind.parse()?;
    let text = |key: &str| -> switchyard_core::Result<String> {
        payload
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| Error::guard(format!("{kind} requires {key}")))
    };
    let flag = |key: &str| payload.get(key).and_then(Value::as_bool).unwrap_or(false);
    Ok(match kind {
        CommandKind::StartPlanning => CommandBody::StartPlanning,
        CommandKind::PlanCompleted => CommandBody::PlanCompleted {
            plan: text("plan")?,
            quiescent: flag("quiescent"),
        },
        CommandKind::RequestRevisedPlan => CommandBody::RequestRevisedPlan {
            feedback: text("feedback")?,
        },
        CommandKind::ApprovePlan => CommandBody::ApprovePlan {
            plan_digest: text("planDigest")?,
        },
        CommandKind::RequestVerification => CommandBody::RequestVerification {
            quiescent: flag("quiescent"),
        },
        CommandKind::CompletePass => CommandBody::CompletePass,
        CommandKind::AuthorizeBoundedRepair => CommandBody::AuthorizeBoundedRepair {
            rationale: text("rationale")?,
        },
        CommandKind::RequestChanges => CommandBody::RequestChanges {
            feedback: text("feedback")?,
            within_frozen: flag("withinFrozen"),
        },
        CommandKind::ApproveReview => CommandBody::ApproveReview {
            digest: text("digest")?,
            rationale: text("rationale")?,
        },
        CommandKind::Publish => CommandBody::Publish {
            target_branch: text("targetBranch")?,
            base_branch: text("baseBranch")?,
            authorized: flag("authorized"),
        },
        CommandKind::ReconcileDeliveryComplete => CommandBody::ReconcileDeliveryComplete {
            content_digest: text("contentDigest")?,
            commit_sha: text("commitSha")?,
            tree_sha: text("treeSha")?,
            pr_id: text("prId")?,
        },
        CommandKind::Reject => CommandBody::Reject {
            rationale: text("rationale")?,
        },
        CommandKind::Pause => CommandBody::Pause,
        CommandKind::ConfirmStopped => CommandBody::ConfirmStopped,
        CommandKind::Resume => CommandBody::Resume {
            authorized: flag("authorized"),
        },
        CommandKind::Cancel => CommandBody::Cancel,
        CommandKind::ConfirmCancelled => CommandBody::ConfirmCancelled,
        CommandKind::DiscoverPublicationCompleted => CommandBody::DiscoverPublicationCompleted {
            content_digest: text("contentDigest")?,
            commit_sha: text("commitSha")?,
            tree_sha: text("treeSha")?,
            pr_id: text("prId")?,
        },
        CommandKind::DetectUncertainty => CommandBody::DetectUncertainty {
            reason: text("reason")?.parse()?,
            content_digest: payload
                .get("contentDigest")
                .and_then(Value::as_str)
                .map(str::to_string),
        },
        CommandKind::ExplicitRecovery => CommandBody::ExplicitRecovery {
            expected_target: text("expectedTarget")?.parse::<Phase>()?,
            ownership_proven: flag("ownershipProven"),
            effects: text("effects")?.parse::<EffectProof>()?,
        },
        CommandKind::Steer => CommandBody::Steer {
            content: text("content")?,
        },
        CommandKind::Continue => CommandBody::Continue {
            activity: text("activity")?,
        },
    })
}

#[cfg(test)]
mod operator_stop_tests {
    use super::{arm_operator_stop, wait_for_outcome};
    use clap::Parser;
    use std::cell::Cell;
    use std::time::Duration;

    /// What one scripted wait saw. `stop_after` is the step during which
    /// Ctrl-C arrives; the stop is visible from the end of that step on.
    struct Wait {
        steps: u32,
        interrupts: u32,
    }

    fn scripted_wait(
        stop_after: Option<u32>,
        outcome_at: u32,
        outcome: &'static str,
        interrupt: Result<&'static str, &'static str>,
    ) -> (Result<&'static str, &'static str>, Wait) {
        let stopped = Cell::new(false);
        let mut wait = Wait {
            steps: 0,
            interrupts: 0,
        };
        let result = wait_for_outcome(
            &mut wait,
            || stopped.get(),
            |wait| {
                wait.steps += 1;
                if stop_after == Some(wait.steps) {
                    stopped.set(true);
                }
                (wait.steps == outcome_at).then_some(outcome)
            },
            |wait| {
                wait.interrupts += 1;
                interrupt
            },
            Duration::ZERO,
        );
        (result, wait)
    }

    /// Ctrl-C lands while a poll is waiting for the bridge. The read is
    /// abandoned and the poll fails, which on its own reads as `pending`.
    /// The loop used to return that and exit 0 with no cancel admitted.
    #[test]
    fn a_stop_during_a_poll_is_handled_before_the_poll_error_is_read() {
        let (result, wait) = scripted_wait(Some(3), 3, "pending", Ok("cancelled"));
        assert_eq!(result, Ok("cancelled"));
        assert_eq!((wait.steps, wait.interrupts), (3, 1));
    }

    /// The same for every ordinary outcome a step can reach while the stop
    /// arrives: the stop is acted on, the outcome is not returned.
    #[test]
    fn a_stop_during_a_step_wins_over_an_ordinary_outcome() {
        for outcome in ["approved", "needs_attention", "pending", "completed"] {
            let (result, wait) = scripted_wait(Some(1), 1, outcome, Ok("cancelled"));
            assert_eq!(result, Ok("cancelled"), "{outcome}");
            assert_eq!(wait.interrupts, 1, "{outcome}");
        }
    }

    /// A stop that arrived before the wait began is acted on before any poll.
    #[test]
    fn a_stop_before_the_first_step_runs_no_step() {
        let stopped = Cell::new(true);
        let mut steps = 0_u32;
        let result: Result<&str, &str> = wait_for_outcome(
            &mut steps,
            || stopped.get(),
            |steps| {
                *steps += 1;
                None
            },
            |_| Ok("cancelled"),
            Duration::ZERO,
        );
        assert_eq!(result, Ok("cancelled"));
        assert_eq!(steps, 0);
    }

    /// A cancel that was not confirmed is the interrupt's error. It is not
    /// folded into `pending`.
    #[test]
    fn a_failed_cancel_is_returned_as_an_error() {
        let (result, wait) = scripted_wait(Some(2), 9, "approved", Err("cancel was not confirmed"));
        assert_eq!(result, Err("cancel was not confirmed"));
        assert_eq!((wait.steps, wait.interrupts), (2, 1));
    }

    /// No stop: the loop runs until a step has an outcome and never
    /// interrupts.
    #[test]
    fn a_wait_with_no_stop_returns_the_step_outcome() {
        let (result, wait) = scripted_wait(None, 4, "approved", Err("unused"));
        assert_eq!(result, Ok("approved"));
        assert_eq!((wait.steps, wait.interrupts), (4, 0));
    }

    /// What one scripted admission saw. `stop_during` names the step during
    /// which Ctrl-C arrives; the stop is visible from the end of that step.
    #[derive(Default)]
    struct Admission {
        loads: u32,
        admissions: u32,
        cancels: u32,
    }

    fn scripted_admission(
        stop_during: Option<&'static str>,
        reconciled: Result<(), &'static str>,
        admit: Result<&'static str, &'static str>,
    ) -> (Result<&'static str, &'static str>, Admission) {
        let stopped = Cell::new(stop_during == Some("dispatch"));
        let mut seen = Admission::default();
        let result = super::admit_after_stop_check(
            &mut seen,
            reconciled,
            |seen: &mut Admission| {
                seen.loads += 1;
                if stop_during == Some("load") {
                    stopped.set(true);
                }
                Ok(())
            },
            || stopped.get(),
            |seen: &mut Admission| {
                seen.cancels += 1;
                "stopped before admission"
            },
            |seen: &mut Admission, ()| {
                seen.admissions += 1;
                if stop_during == Some("admit") {
                    stopped.set(true);
                }
                admit
            },
        );
        (result, seen)
    }

    /// Ctrl-C lands while the snapshot the admission needs is read. The
    /// stop used to be read before that, so the command was admitted and
    /// cancelled afterwards. It is refused now and never applied.
    #[test]
    fn a_stop_during_the_snapshot_read_refuses_the_admission() {
        let (result, seen) = scripted_admission(Some("load"), Ok(()), Ok("admitted"));
        assert_eq!(result, Err("stopped before admission"));
        assert_eq!((seen.admissions, seen.cancels), (0, 1));
    }

    /// A stop command, a `--persist-only` settle and a failed workspace
    /// reconciliation dispatch nothing before the admission. A stop that
    /// arrived since arming is still read there, and refuses the command.
    #[test]
    fn a_stop_refuses_the_admission_on_a_path_that_dispatched_nothing() {
        let (result, seen) = scripted_admission(Some("dispatch"), Ok(()), Ok("admitted"));
        assert_eq!(result, Err("stopped before admission"));
        assert_eq!((seen.admissions, seen.cancels), (0, 1));
    }

    /// A dispatch error that Ctrl-C caused is the abandoned bridge read.
    /// The stop is reported, not that error, and nothing is admitted.
    #[test]
    fn a_stop_wins_over_the_error_of_the_dispatch_before_admission() {
        let (result, seen) = scripted_admission(
            Some("dispatch"),
            Err("bridge read abandoned"),
            Ok("admitted"),
        );
        assert_eq!(result, Err("stopped before admission"));
        assert_eq!((seen.admissions, seen.cancels), (0, 1));
    }

    /// The settle of `request_verification` runs inside the admission and
    /// refuses its fact when the stop is set. That is still a stop before
    /// the admission, and cancel follows.
    #[test]
    fn an_admission_that_fails_while_the_stop_is_set_reports_the_stop() {
        let (result, seen) =
            scripted_admission(Some("admit"), Ok(()), Err("verification was not admitted"));
        assert_eq!(result, Err("stopped before admission"));
        assert_eq!((seen.admissions, seen.cancels), (1, 1));
    }

    /// A stop that arrives after the boundary finds the command applied. The
    /// admission stands; the caller cancels and says so in its result.
    #[test]
    fn a_stop_after_the_admission_does_not_take_it_back() {
        let (result, seen) = scripted_admission(Some("admit"), Ok(()), Ok("admitted"));
        assert_eq!(result, Ok("admitted"));
        assert_eq!((seen.admissions, seen.cancels), (1, 0));
    }

    /// No stop: a dispatch error is returned and nothing is admitted, an
    /// admission error is returned as it is, and a command is admitted once.
    #[test]
    fn without_a_stop_the_admission_follows_its_own_results() {
        let (result, seen) = scripted_admission(None, Err("dispatch failed"), Ok("admitted"));
        assert_eq!(result, Err("dispatch failed"));
        assert_eq!((seen.admissions, seen.cancels), (0, 0));
        let (result, seen) = scripted_admission(None, Ok(()), Err("stale revision"));
        assert_eq!(result, Err("stale revision"));
        assert_eq!((seen.admissions, seen.cancels), (1, 0));
        let (result, seen) = scripted_admission(None, Ok(()), Ok("admitted"));
        assert_eq!(result, Ok("admitted"));
        assert_eq!((seen.loads, seen.admissions, seen.cancels), (1, 1, 0));
    }

    /// The late side of the boundary says what happened. Without a stop the
    /// result is untouched.
    #[test]
    fn a_result_after_a_late_stop_says_the_command_was_applied_and_cancelled() {
        let result = serde_json::json!({"ok": true, "commandState": "acknowledged"});
        assert_eq!(super::with_operator_stop(result.clone(), false), result);
        let late = super::with_operator_stop(result, true);
        assert_eq!(late["ok"], true);
        assert_eq!(late["operatorStop"]["commandApplied"], true);
        assert_eq!(late["operatorStop"]["cancelAttempted"], true);
        let message = late["operatorStop"]["message"].as_str().unwrap();
        assert!(message.contains("was applied"), "{message}");
        assert!(message.contains("then cancelled"), "{message}");
    }

    /// One exit of the process, with what it printed and in which order.
    fn scripted_exit(
        result: switchyard_core::Result<serde_json::Value>,
        stop: super::StopAtExit,
    ) -> (super::Exit, Vec<&'static str>) {
        let order = std::cell::RefCell::new(Vec::new());
        let exit = super::finish(
            result,
            |_| order.borrow_mut().push("print"),
            || order.borrow_mut().push("disarm"),
            || {
                order.borrow_mut().push("read stop");
                stop
            },
        );
        (exit, order.into_inner())
    }

    /// A dispatch fails, and Ctrl-C arrives while the host is cleaned up or
    /// the error is reported. The handler caught it. The error exit used to
    /// skip the disarm and the last stop check, so the process printed only
    /// the first error and said nothing about the stop. It now restores the
    /// default disposition, reads the stop after that, keeps the error, and
    /// says that no cancel was attempted.
    #[test]
    fn a_stop_during_the_cleanup_of_a_failed_command_is_disarmed_and_reported() {
        let (exit, order) = scripted_exit(
            Err(switchyard_core::Error::guard("dispatch failed")),
            super::StopAtExit::Unhandled,
        );
        assert_eq!(order, ["disarm", "read stop"]);
        assert_eq!(exit.code, 2);
        let body = exit.error.unwrap();
        assert_eq!(body["ok"], false);
        assert_eq!(body["error"]["category"], "guard_failed");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(message.contains("dispatch failed"), "{message}");
        assert_eq!(body["operatorStop"]["cancelAttempted"], false);
        let stop = body["operatorStop"]["message"].as_str().unwrap();
        assert!(stop.contains("no cancel was admitted"), "{stop}");
    }

    /// An error after the stop was acted on says that a cancel was
    /// attempted. An error with no stop carries no stop report.
    #[test]
    fn the_error_exit_reports_whether_a_cancel_was_attempted() {
        let failed = || Err(switchyard_core::Error::guard("cancel was not confirmed"));
        let (exit, order) = scripted_exit(failed(), super::StopAtExit::Handled);
        assert_eq!(order, ["disarm", "read stop"]);
        assert_eq!(exit.code, 2);
        assert_eq!(exit.error.unwrap()["operatorStop"]["cancelAttempted"], true);
        let (exit, order) = scripted_exit(failed(), super::StopAtExit::None);
        assert_eq!(order, ["disarm", "read stop"]);
        assert_eq!(exit.code, 2);
        assert!(exit.error.unwrap().get("operatorStop").is_none());
    }

    /// The success exit is unchanged: the result is printed first, the
    /// default disposition is restored, and the stop is read last.
    #[test]
    fn the_success_exit_prints_then_disarms_then_reads_the_stop() {
        let ok = || Ok(serde_json::json!({"ok": true}));
        let (exit, order) = scripted_exit(ok(), super::StopAtExit::None);
        assert_eq!(order, ["print", "disarm", "read stop"]);
        assert_eq!(exit.code, 0);
        assert!(exit.error.is_none());
        // A stop the command acted on is in the result already.
        let (exit, _) = scripted_exit(ok(), super::StopAtExit::Handled);
        assert_eq!(exit.code, 0);
        assert!(exit.error.is_none());
        let (exit, order) = scripted_exit(ok(), super::StopAtExit::Unhandled);
        assert_eq!(order, ["print", "disarm", "read stop"]);
        assert_eq!(exit.code, 2);
        let body = exit.error.unwrap();
        let message = body["error"]["message"].as_str().unwrap();
        assert!(message.contains("no cancel was admitted"), "{message}");
        let blocked = Ok(serde_json::json!({"ok": true, "workspaceError": {}}));
        let (exit, _) = scripted_exit(blocked, super::StopAtExit::None);
        assert_eq!(exit.code, 3);
    }

    #[test]
    fn create_defaults_are_the_section_3_4_limits() {
        let cli = crate::cli::Cli::try_parse_from([
            "switchyard",
            "mission",
            "create",
            "--db",
            "mission.sqlite",
            "--repo",
            "repo",
            "--issue",
            "218",
            "--objective",
            "defaults",
            "--acceptance",
            "caps",
        ])
        .unwrap();
        let crate::cli::Command::Mission { action } = cli.command;
        let crate::cli::MissionCommand::Create {
            max_repairs,
            max_plan_revisions,
            ..
        } = action
        else {
            panic!("expected create");
        };
        assert_eq!(max_repairs, 1);
        assert_eq!(max_plan_revisions, 2);
        assert!(cli.runtime.is_none(), "FakeRuntime stays the default");
    }

    #[test]
    fn ctrl_c_outside_the_foreground_wait_admits_cancel() {
        assert!(super::ctrl_c_during_dispatch_admits_cancel(true, false));
        assert!(!super::ctrl_c_during_dispatch_admits_cancel(true, true));
        assert!(!super::ctrl_c_during_dispatch_admits_cancel(false, false));
    }

    /// The refusal `confined_fixture` returns for an unknown
    /// `SWITCHYARD_CONFINED_FIXTURE`. That function only reads the variable
    /// and calls this one, and it exists only in a build with both features,
    /// which no CI command runs the binary's unit tests with.
    #[test]
    fn unknown_confined_fixture_is_refused() {
        let error =
            super::choose_confined_fixture("s3-acceptance", Some("not-a-fixture")).unwrap_err();
        assert_eq!(error.category(), "guard_failed");
        assert!(error.to_string().contains("not a CLI fixture"), "{error}");
    }

    #[test]
    fn confined_fixture_follows_the_flags_when_no_override_is_set() {
        assert_eq!(
            super::choose_confined_fixture("s3-acceptance", None).unwrap(),
            "s3-acceptance"
        );
        assert_eq!(
            super::choose_confined_fixture("product", None).unwrap(),
            "product"
        );
    }

    #[test]
    fn confined_fixture_override_applies_only_without_a_model_endpoint() {
        assert_eq!(
            super::choose_confined_fixture("s3-acceptance", Some("process-hold")).unwrap(),
            "process-hold"
        );
        // `product` is not an override. It is selected by `--model-endpoint`.
        let error = super::choose_confined_fixture("s3-acceptance", Some("product")).unwrap_err();
        assert!(error.to_string().contains("not a CLI fixture"), "{error}");
        // An endpoint mission refuses every override, including the two
        // values that would otherwise be accepted or would name `product`.
        for value in ["process-hold", "s3-acceptance", "product", "not-a-fixture"] {
            let error = super::choose_confined_fixture("product", Some(value)).unwrap_err();
            assert_eq!(error.category(), "guard_failed", "{value}: {error}");
            assert!(
                error
                    .to_string()
                    .contains("cannot be combined with --model-endpoint"),
                "{value}: {error}"
            );
        }
    }

    #[test]
    fn sigint_sets_the_operator_stop_flag() {
        switchyard_core::clear_operator_stop();
        arm_operator_stop();
        unsafe {
            libc::raise(libc::SIGINT);
        }
        assert!(switchyard_core::operator_stop_requested());
        assert!(super::STOP_SEEN.load(std::sync::atomic::Ordering::SeqCst));
        let mut current: libc::sigaction = unsafe { std::mem::zeroed() };
        unsafe {
            libc::sigaction(libc::SIGINT, std::ptr::null(), &mut current);
        }
        assert_eq!(
            current.sa_sigaction,
            libc::SIG_DFL,
            "the first Ctrl-C restores the default disposition"
        );
        switchyard_core::clear_operator_stop();
        // The handler is installed again and no signal arrives. `main`
        // restores the default disposition before its last stop check.
        arm_operator_stop();
        unsafe {
            libc::sigaction(libc::SIGINT, std::ptr::null(), &mut current);
        }
        assert_ne!(current.sa_sigaction, libc::SIG_DFL);
        super::disarm_operator_stop();
        for signal in [libc::SIGINT, libc::SIGTERM] {
            unsafe {
                libc::sigaction(signal, std::ptr::null(), &mut current);
            }
            assert_eq!(current.sa_sigaction, libc::SIG_DFL, "{signal}");
        }
    }
}
