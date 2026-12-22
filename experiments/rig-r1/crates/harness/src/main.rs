//! `rig-experiments`: run the experiments and write machine-readable results.
//!
//! ```text
//! rig-experiments --out DIR [--only e05,e06,e07] [--list]
//! ```
//!
//! Writes `DIR/results.json`, and per experiment `DIR/<id>/report.json`,
//! `DIR/<id>/experiment.log` and the state directories of its cases. Exits 0
//! only if every experiment that ran passed, 1 if one did not (a scenario
//! that panics or cannot be set up is one that did not), 2 on a usage error
//! and 3 only if `results.json` itself cannot be written.

use std::path::PathBuf;
use std::process::ExitCode;

use rig_r1_harness::scenarios::{all, run_all};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let option = |name: &str| {
        args.iter()
            .position(|arg| arg == name)
            .and_then(|index| args.get(index + 1))
            .cloned()
    };
    if args.iter().any(|arg| arg == "--list") {
        for experiment in all() {
            println!(
                "{}\t{}\t{}",
                experiment.id,
                if experiment.mandatory {
                    "mandatory"
                } else {
                    "extra"
                },
                experiment.title
            );
        }
        return ExitCode::SUCCESS;
    }
    let Some(out) = option("--out").map(PathBuf::from) else {
        eprintln!("usage: rig-experiments --out DIR [--only id,id] [--list]");
        return ExitCode::from(2);
    };
    let only: Option<Vec<String>> =
        option("--only").map(|list| list.split(',').map(str::to_owned).collect());
    if let Err(error) = std::fs::create_dir_all(&out) {
        eprintln!("rig-experiments: {}: {error}", out.display());
        return ExitCode::from(2);
    }
    let chosen: Vec<_> = all()
        .into_iter()
        .filter(|experiment| {
            only.as_ref()
                .is_none_or(|only| only.iter().any(|id| id == experiment.id))
        })
        .collect();
    match run_all(&chosen, &out) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("rig-experiments: cannot write results.json: {error}");
            ExitCode::from(3)
        }
    }
}
