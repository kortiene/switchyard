//! One test per experiment. Each runs the real `rig-host` and `rig-driver`
//! processes; run them with `--test-threads=1`.
//!
//! ```text
//! cargo test --locked -p rig-r1-harness --test experiments -- --test-threads=1
//! cargo test --locked -p rig-r1-harness --test experiments e07 -- --test-threads=1
//! ```

use std::path::Path;

use rig_r1_harness::scenarios::execute_id;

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
