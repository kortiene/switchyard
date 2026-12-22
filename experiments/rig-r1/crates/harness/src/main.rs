//! `rig-experiments`: run the experiments and write machine-readable results.
//!
//! ```text
//! rig-experiments --out DIR [--only e05,e06,e07] [--list]
//! ```
//!
//! Writes `DIR/results.json`, and per experiment `DIR/<id>/report.json`,
//! `DIR/<id>/experiment.log` and the state directories of its cases. Exits 0
//! only if every experiment that ran passed.

use std::path::PathBuf;
use std::process::ExitCode;

use rig_r1_harness::scenarios::{all, execute};
use serde_json::{Value, json};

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
    let started = std::time::Instant::now();
    let mut reports: Vec<Value> = Vec::new();
    let mut counts = std::collections::BTreeMap::<&'static str, u64>::new();
    for experiment in all() {
        if only
            .as_ref()
            .is_some_and(|only| !only.iter().any(|id| id == experiment.id))
        {
            continue;
        }
        let report = match execute(&experiment, &out) {
            Ok(report) => report,
            Err(error) => {
                eprintln!("rig-experiments: {}: {error}", experiment.id);
                return ExitCode::from(3);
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
    let text = serde_json::to_string_pretty(&results).unwrap_or_default();
    if let Err(error) = std::fs::write(out.join("results.json"), text) {
        eprintln!("rig-experiments: cannot write results.json: {error}");
        return ExitCode::from(3);
    }
    println!(
        "summary: {} in {:.2}s -> {}",
        json!(counts),
        started.elapsed().as_secs_f64(),
        out.join("results.json").display()
    );
    if all_passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
