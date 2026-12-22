//! `rig-host`: the Host stand-in of the Rig R1 prototype.
//!
//! ```text
//! rig-host init   --state DIR --mission FILE
//! rig-host run    --state DIR [--driver PATH]
//! rig-host status --state DIR
//! rig-host cancel --state DIR [--command-id ID]
//! ```
//!
//! `run` exits 0 when the mission completed, 10 when it needs attention, 11
//! when it is cancelled, 12 when the driver process was lost (run again to
//! recover in a new generation) and 13 when the session could not be opened
//! compatibly. `cancel` exits 0 when the request was written for a Host run
//! to record, and 14 when it was refused and nothing was written: the
//! mission is blocked or over, and no Host run would record it. An argument
//! the command does not know is a usage error (exit 2), not ignored. Any
//! other code is a failure of the host itself.

use std::path::PathBuf;
use std::process::ExitCode;

use rig_r1_host::runtime;

fn option(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1))
        .cloned()
}

/// The first argument after the command that is not one of its options
/// with a value. Each option takes exactly one value.
fn unknown_argument(args: &[String], known: &[&str]) -> Option<String> {
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        if !known.contains(&arg.as_str()) {
            return Some(arg.clone());
        }
        if rest.next().is_none() {
            return Some(format!("{arg} (it needs a value)"));
        }
    }
    None
}

/// `rig-host cancel` wrote nothing: the mission is blocked or over.
const CANCEL_REFUSED: u8 = 14;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or_default();
    let known: &[&str] = match command {
        "init" => &["--state", "--mission"],
        "run" => &["--state", "--driver"],
        "cancel" => &["--state", "--command-id"],
        _ => &["--state"],
    };
    if let Some(unknown) = unknown_argument(&args, known) {
        eprintln!("rig-host {command}: unknown argument `{unknown}`");
        eprintln!("usage: rig-host <init|run|status|cancel> --state DIR [...]");
        return ExitCode::from(2);
    }
    let Some(state) = option(&args, "--state").map(PathBuf::from) else {
        eprintln!("usage: rig-host <init|run|status|cancel> --state DIR [...]");
        return ExitCode::from(2);
    };
    let outcome = match command {
        "init" => match option(&args, "--mission") {
            Some(mission) => runtime::init(&state, &PathBuf::from(mission)).map(|v| (0, v)),
            None => {
                eprintln!("rig-host init needs --mission FILE");
                return ExitCode::from(2);
            }
        },
        "run" => {
            let driver = option(&args, "--driver")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    std::env::current_exe()
                        .ok()
                        .and_then(|exe| exe.parent().map(|dir| dir.join("rig-driver")))
                        .unwrap_or_else(|| PathBuf::from("rig-driver"))
                });
            runtime::run(&state, &driver).map(|(exit, summary)| (exit.code(), summary))
        }
        "status" => runtime::status(&state).map(|v| (0, v)),
        "cancel" => {
            let command_id =
                option(&args, "--command-id").unwrap_or_else(|| "c-cancel-1".to_owned());
            runtime::request_cancel(&state, &command_id).map(|outcome| match outcome {
                runtime::CancelRequest::Requested { phase } => (
                    0,
                    serde_json::json!({ "cancelRequested": command_id, "phaseWhenRequested": phase }),
                ),
                runtime::CancelRequest::Refused { phase, detail } => {
                    eprintln!("rig-host cancel: refused: {detail}");
                    (
                        CANCEL_REFUSED,
                        serde_json::json!({ "cancelRefused": command_id, "phase": phase, "detail": detail }),
                    )
                }
            })
        }
        other => {
            eprintln!("rig-host: unknown command `{other}`");
            return ExitCode::from(2);
        }
    };
    match outcome {
        Ok((code, value)) => {
            println!("{value}");
            ExitCode::from(code)
        }
        Err(error) => {
            eprintln!("rig-host: {error}");
            ExitCode::from(3)
        }
    }
}
