//! One test per experiment. Each runs the real `rig-host` and `rig-driver`
//! processes; run them with `--test-threads=1`.
//!
//! ```text
//! cargo test --locked -p rig-r1-harness --test experiments -- --test-threads=1
//! cargo test --locked -p rig-r1-harness --test experiments e07 -- --test-threads=1
//! ```

use std::path::Path;

use rig_r1_harness::kit::{Bins, Report};
use rig_r1_harness::scenarios::{Experiment, execute_id, run_all};

fn run(id: &str) {
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("rig-r1-experiments");
    let report = execute_id(id, &out).unwrap_or_else(|error| panic!("{id}: {error}"));
    assert!(
        report.status() == "PASS",
        "{id} {} is {}:\n  {}\n  log: {}",
        report.title,
        report.status(),
        report.failures().join("\n  "),
        report.log_path().display()
    );
}

#[test]
fn e01_normal_mission_completion() {
    run("e01");
}

#[test]
fn e02_duplicate_admission_with_identical_payload() {
    run("e02");
}

#[test]
fn e03_reused_identity_with_conflicting_payload() {
    run("e03");
}

#[test]
fn e04_crash_before_effect_dispatch() {
    run("e04");
}

#[test]
fn e05_crash_after_host_commit_before_driver_receipt() {
    run("e05");
}

#[test]
fn e06_restart_from_the_same_checkpoint_in_a_new_generation() {
    run("e06");
}

#[test]
fn e07_exactly_one_fixture_write_and_original_receipt() {
    run("e07");
}

#[test]
fn e08_stale_generation_rejection() {
    run("e08");
}

#[test]
fn e09_unknown_execution_outcome_without_blind_retry() {
    run("e09");
}

#[test]
fn e10_cancellation_during_an_active_tool_operation() {
    run("e10");
}

#[test]
fn e11_interrupted_model_request_and_uncertain_usage() {
    run("e11");
}

#[test]
fn e12_incompatible_checkpoint_version_or_fingerprint() {
    run("e12");
}

#[test]
fn e13_unauthorized_tool_or_endpoint_rejection() {
    run("e13");
}

#[test]
fn e14_request_accounting_at_the_transport_boundary() {
    run("e14");
}

#[test]
fn e15_checkpoint_size_limits_and_sensitive_data() {
    run("e15");
}

#[test]
fn x16_extra_crash_around_submission_admission() {
    run("x16");
}

#[test]
fn x17_extra_two_calls_with_the_same_call_id() {
    run("x17");
}

#[test]
fn x18_extra_pins_and_dependency_boundary() {
    run("x18");
}

#[test]
fn r19_identity_from_durable_position_only() {
    run("r19");
}

#[test]
fn r20_a_stale_checkpoint_is_refused() {
    run("r20");
}

#[test]
fn r21_a_sibling_checkpoint_is_refused() {
    run("r21");
}

#[test]
fn r22_crash_windows_of_the_checkpoint_protocol() {
    run("r22");
}

#[test]
fn r23_an_unsupported_completion_is_refused() {
    run("r23");
}

#[test]
fn r24_forged_requests_for_a_catalog_tool() {
    run("r24");
}

#[test]
fn r25_wrong_payload_hash_and_conflicting_model_request() {
    run("r25");
}

#[test]
fn r26_an_uncertain_attempt_counts_against_the_budget() {
    run("r26");
}

#[test]
fn r27_a_lost_altered_or_removed_ledger_tail() {
    run("r27");
}

#[test]
fn r28_a_write_racing_the_stop() {
    run("r28");
}

#[test]
fn r29_the_default_build_cannot_be_armed_by_environment() {
    run("r29");
}

#[test]
fn r30_two_effect_slots_in_one_tool_task() {
    run("r30");
}

#[test]
fn r31_a_cancel_settles_with_an_effect_mapped_and_not_started() {
    run("r31");
}

#[test]
fn r32_cancel_refuses_what_no_run_would_record() {
    run("r32");
}

#[test]
fn r33_the_next_turn_waits_for_the_receipts_of_the_turn_before() {
    run("r33");
}

#[test]
fn r34_a_driver_report_does_not_move_a_blocked_or_completed_mission() {
    run("r34");
}

/// Passes when the stand-in repeats a write: it records a limit, and is
/// not a guarantee.
#[test]
fn k35_known_limit_a_rolled_back_ledger_repeats_the_write() {
    run("k35");
}

#[test]
fn r36_requests_and_sessions_off_the_recorded_checkpoint() {
    run("r36");
}

#[test]
fn r37_a_turn_asked_out_of_order() {
    run("r37");
}

#[test]
fn r38_two_identical_calls_and_a_differing_yield_order() {
    run("r38");
}

#[test]
fn r39_a_failed_model_attempt_is_counted() {
    run("r39");
}

#[test]
fn r40_no_effect_while_the_mission_is_blocked() {
    run("r40");
}

#[test]
fn r41_the_build_of_each_generation_is_on_record() {
    run("r41");
}

/// Exploratory, SIMULATED and offline: hand-written replies, not a real wire.
#[test]
fn x42_simulated_the_order_rig_yields_calls_from_hand_written_replies() {
    run("x42");
}

// ----- the harness itself --------------------------------------------------

fn passes(report: &mut Report, _: &Bins) -> Result<(), String> {
    report.eq("one is one", 1u64, 1u64);
    Ok(())
}

fn panics(report: &mut Report, _: &Bins) -> Result<(), String> {
    report.eq("a check that ran before the panic", 1u64, 1u64);
    let nothing: Vec<u64> = Vec::new();
    // What revision 1 did on an unexpected state: index a list that is
    // shorter than the scenario assumed.
    let index = report.checks.len() + 2;
    report.eq("never reached", nothing[index], 0u64);
    Ok(())
}

fn gives_up(_: &mut Report, _: &Bins) -> Result<(), String> {
    Err("the scenario could not go on".to_owned())
}

/// A scenario that panics, and one that returns an error, are FAIL entries
/// in `results.json`; the run goes on to the next experiment and reports
/// that not everything passed.
#[test]
fn a_panicking_scenario_is_a_fail_with_results() {
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("rig-r1-harness-self-test");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).expect("the output directory");
    let experiment = |id, run| Experiment {
        id,
        title: "harness self-test",
        method: "none",
        mandatory: false,
        run,
    };
    let list = [
        experiment("t1", panics),
        experiment("t2", gives_up),
        experiment("t3", passes),
    ];
    let all_passed = run_all(&list, &out).expect("results.json is written");
    assert!(!all_passed, "a panic and an error must not count as a pass");
    let results: serde_json::Value = serde_json::from_slice(
        &std::fs::read(out.join("results.json")).expect("results.json exists"),
    )
    .expect("results.json parses");
    assert_eq!(results["allPassed"], false);
    assert_eq!(results["summary"]["FAIL"], 2);
    assert_eq!(results["summary"]["PASS"], 1);
    let status = |index: usize| results["experiments"][index]["status"].clone();
    assert_eq!([status(0), status(1), status(2)], ["FAIL", "FAIL", "PASS"]);
    let failed: Vec<String> = results["experiments"][0]["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .filter(|check| check["ok"] == false)
        .map(|check| format!("{}: {}", check["name"], check["detail"]))
        .collect();
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(
        failed[0].contains("the scenario ran to its end")
            && failed[0].contains("the scenario panicked"),
        "{failed:?}"
    );
    assert_eq!(results["experiments"][0]["checksPassed"], 1);
    assert!(
        results["experiments"][1]["checks"][0]["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("could not go on")),
        "{}",
        results["experiments"][1]
    );
    for id in ["t1", "t2", "t3"] {
        assert!(
            out.join(id).join("report.json").is_file(),
            "{id} has a report"
        );
    }
}
