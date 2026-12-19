//! Frozen §3.4 runtime budgets. Written once at `start_planning`.
//!
//! Nothing here rewrites a freeze. A different limit is a successor attempt.
//! Exhaustion is `detect_uncertainty` / `runtime_budget_exhausted`, then
//! `needs_attention`. This module does not admit `request_verification`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;

use crate::domain::Phase;

/// Set from the CLI signal handler. The bridge read polls this so Ctrl-C is
/// observed while a tool call is still in flight, before the foreground wait
/// loop starts. An atomic store is async-signal-safe.
static OPERATOR_STOP: AtomicBool = AtomicBool::new(false);

pub fn request_operator_stop() {
    OPERATOR_STOP.store(true, Ordering::SeqCst);
}

pub fn operator_stop_requested() -> bool {
    OPERATOR_STOP.load(Ordering::SeqCst)
}

pub fn clear_operator_stop() {
    OPERATOR_STOP.store(false, Ordering::SeqCst);
}

/// CLI default. Frozen from the attempt; a later change is a successor.
pub const DEFAULT_MAX_PLAN_REVISIONS: u32 = 2;
/// CLI default. Frozen from the attempt; a later change is a successor.
pub const DEFAULT_MAX_REPAIRS: u32 = 1;
/// Per bridge generation. The conformance 60s watchdog stays on direct opens.
pub const BRIDGE_WALL_SECONDS: u64 = 20 * 60;
/// Attempt budget. What it counts is [`attempt_wall_charge`].
pub const ATTEMPT_WALL_SECONDS: u64 = 45 * 60;
/// Frozen per-mission model-request cap.
///
/// Owner: "40 requests is the frozen per-mission cap". The host splice
/// enforces it as a connection allowance: [`model_connection_allowance`].
pub const MAX_MODEL_REQUESTS: u64 = 40;
pub const MAX_REQUEST_BYTES: u64 = 256 * 1024;
pub const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
pub const BRIDGE_CPU_SECONDS: u64 = 120;

/// What the 45-minute attempt wall counts. This is the only switch.
///
/// Confirmed by the owner for #218: "yes, #218's 45-min attempt wall counts
/// only bridge-alive time and excludes mission verify".
///
/// `false`: charge only time the bridge is alive outside host `mission verify`.
/// With `maxRepairs` 1 there can be two verifies, each with the frozen 1800s
/// verifier deadline, and that time is not charged. `true` would add verifier
/// time as well.
pub const ATTEMPT_WALL_COUNTS_VERIFIER: bool = false;

/// Time charged to the frozen attempt wall.
///
/// `bridge_outside_verify` is time the bridge was up and the host was not
/// inside `mission verify`. `verifier` is host `mission verify` time,
/// including the frozen 1800s runs. The switch is
/// [`ATTEMPT_WALL_COUNTS_VERIFIER`].
pub fn attempt_wall_charge(bridge_outside_verify: Duration, verifier: Duration) -> Duration {
    if ATTEMPT_WALL_COUNTS_VERIFIER {
        bridge_outside_verify.saturating_add(verifier)
    } else {
        bridge_outside_verify
    }
}

/// Clock for [`attempt_wall_charge`]. Verify pauses the bridge charge so a
/// verifier run is not runtime time unless the switch says to add it back.
#[derive(Clone, Debug, Default)]
pub struct AttemptClock {
    bridge_charged: Duration,
    verifier: Duration,
    bridge_since: Option<std::time::Instant>,
    bridge_up: bool,
    verify_started: Option<std::time::Instant>,
    #[cfg_attr(
        not(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        )),
        allow(dead_code)
    )]
    restored: bool,
}

impl AttemptClock {
    // Used by the confined host and by the attempt-wall test. The default
    // library target does not open a bridge.
    #[cfg_attr(
        not(any(
            test,
            all(
                feature = "pi-contract",
                feature = "linux-execution",
                target_os = "linux"
            )
        )),
        allow(dead_code)
    )]
    pub(crate) fn bridge_up(&mut self) {
        if self.bridge_up {
            return;
        }
        self.bridge_up = true;
        if self.verify_started.is_none() {
            self.bridge_since = Some(std::time::Instant::now());
        }
    }

    #[cfg_attr(
        not(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        )),
        allow(dead_code)
    )]
    pub(crate) fn bridge_down(&mut self) {
        self.fold_bridge();
        self.bridge_up = false;
    }

    pub(crate) fn begin_verify(&mut self) {
        if self.verify_started.is_some() {
            return;
        }
        self.fold_bridge();
        self.verify_started = Some(std::time::Instant::now());
    }

    pub(crate) fn end_verify(&mut self) {
        if let Some(start) = self.verify_started.take() {
            self.verifier = self.verifier.saturating_add(start.elapsed());
        }
        if self.bridge_up {
            self.bridge_since = Some(std::time::Instant::now());
        }
    }

    /// Components stored across reopen. Not the charged total: the switch is
    /// applied when the wall is checked, so flipping it does not rewrite history.
    pub(crate) fn components(&mut self) -> (Duration, Duration) {
        self.fold_bridge();
        if self.bridge_up && self.verify_started.is_none() {
            self.bridge_since = Some(std::time::Instant::now());
        }
        (self.bridge_charged, self.verifier)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn charge(&mut self) -> Duration {
        let (bridge, verifier) = self.components();
        attempt_wall_charge(bridge, verifier)
    }

    #[cfg_attr(
        not(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        )),
        allow(dead_code)
    )]
    pub(crate) fn restore(&mut self, lifecycle: &Value) {
        if self.restored {
            return;
        }
        self.restored = true;
        if let Some(ms) = lifecycle.get("attemptBridgeMs").and_then(Value::as_u64) {
            self.bridge_charged = Duration::from_millis(ms);
        }
        if let Some(ms) = lifecycle.get("attemptVerifierMs").and_then(Value::as_u64) {
            self.verifier = Duration::from_millis(ms);
        }
    }

    #[cfg(test)]
    pub(crate) fn mark_restored(&mut self) {
        self.restored = true;
    }

    fn fold_bridge(&mut self) {
        if let Some(start) = self.bridge_since.take() {
            self.bridge_charged = self.bridge_charged.saturating_add(start.elapsed());
        }
    }

    /// Move the active timer forward without sleeping. Used by the verify
    /// exclusion test and the attempt-wall exhaustion test.
    #[cfg(test)]
    pub(crate) fn advance_for_test(&mut self, step: Duration) {
        if self.verify_started.is_some() {
            self.verifier = self.verifier.saturating_add(step);
        } else if self.bridge_up {
            self.bridge_charged = self.bridge_charged.saturating_add(step);
        }
    }
}

/// Budgets read back from a frozen document.
///
/// A missing key is absent, not an error. Absence is the pre-#218 ledger.
/// The walls and the CPU cap are then not enforced. The model-request cap is
/// the opposite: without it [`model_connection_allowance`] is 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrozenBudgets {
    pub bridge_wall: Option<Duration>,
    pub attempt_wall: Option<Duration>,
    pub max_model_requests: Option<u64>,
    pub bridge_cpu: Option<Duration>,
}

impl FrozenBudgets {
    /// Never fails because a budget key is missing.
    pub(crate) fn parse(document: &Value) -> Self {
        let limits = document.get("executionLimits");
        Self {
            bridge_wall: seconds(limits, "bridgeWallSeconds"),
            attempt_wall: seconds(limits, "attemptWallSeconds"),
            max_model_requests: number(limits, "maxModelRequests"),
            bridge_cpu: seconds(limits, "bridgeCpuSeconds"),
        }
    }

    /// `true` when a present cap is past the measurement.
    ///
    /// The attempt wall uses [`attempt_wall_charge`]. Model-request count and
    /// host RPC sizes are not enforced here.
    pub(crate) fn exceeded(&self, usage: &BudgetUsage) -> bool {
        let attempt = attempt_wall_charge(usage.bridge_outside_verify, usage.verifier);
        self.bridge_wall
            .is_some_and(|wall| usage.bridge_generation > wall)
            || self.attempt_wall.is_some_and(|wall| attempt > wall)
            || self.bridge_cpu.is_some_and(|cap| usage.bridge_cpu > cap)
    }
}

/// One observation of the counters. Zero means "not measured".
#[derive(Clone, Debug, Default)]
pub struct BudgetUsage {
    pub bridge_generation: Duration,
    pub bridge_outside_verify: Duration,
    pub verifier: Duration,
    pub bridge_cpu: Duration,
}

/// Model connections the earlier bridge generations of one attempt recorded.
///
/// A session record and its `pi_host_sessions` lifecycle row are overwritten
/// by every generation, so neither keeps one generation's count. Each open
/// reads the previous session record, adds that generation's
/// `modelEgress.accepted` to the running total, and writes the result into
/// the new record as `modelEgressHistory`. The lifecycle row is a copy of that
/// record and is never read for the allowance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EgressHistory {
    /// Connections spliced by every earlier generation that left a count.
    pub accepted: u64,
    /// An earlier generation had a splice and left no count. Never cleared.
    pub unknown: bool,
}

impl EgressHistory {
    /// History for the generation that replaces `previous`.
    ///
    /// No previous record is a first open: nothing was spliced. A previous
    /// record without a readable `modelEgressHistory` predates this field, so
    /// its total is unknown. A previous generation that had a splice and has
    /// no `modelEgress` was killed before `stop` could count, so its total is
    /// unknown as well. One exception: `"prepared"` is written before the
    /// launcher is released, so that bridge never ran and owes no count.
    pub fn fold(previous: Option<&Value>) -> Self {
        let Some(previous) = previous else {
            return Self {
                accepted: 0,
                unknown: false,
            };
        };
        let stored = &previous["modelEgressHistory"];
        let (Some(accepted), Some(unknown), Some(splice)) = (
            stored["accepted"].as_u64(),
            stored["unknown"].as_bool(),
            stored["splice"].as_bool(),
        ) else {
            return Self {
                accepted: 0,
                unknown: true,
            };
        };
        let mut history = Self { accepted, unknown };
        match previous.get("modelEgress") {
            Some(counts) => {
                match counts["accepted"]
                    .as_u64()
                    .and_then(|count| history.accepted.checked_add(count))
                {
                    Some(total) => history.accepted = total,
                    None => history.unknown = true,
                }
            }
            None => {
                if splice && previous["phase"] != "prepared" {
                    history.unknown = true;
                }
            }
        }
        history
    }

    /// The `modelEgressHistory` value for a new session record. `splice` says
    /// this generation has a model splice, so it owes a `modelEgress` count.
    pub fn record(&self, splice: bool) -> Value {
        serde_json::json!({
            "accepted": self.accepted,
            "unknown": self.unknown,
            "splice": splice,
        })
    }
}

/// Connections one bridge open may splice to the model endpoint.
///
/// The frozen per-mission cap minus every connection earlier generations
/// recorded. It is 0 when the attempt has no frozen cap, when an earlier
/// count is unknown, when the open sends no work
/// ([`opens_without_work`]), and when the remainder does not fit the
/// splice's `u32`.
pub fn model_connection_allowance(
    frozen_cap: Option<u64>,
    history: EgressHistory,
    no_work: bool,
) -> u32 {
    if no_work || history.unknown {
        return 0;
    }
    let Some(cap) = frozen_cap else {
        return 0;
    };
    u32::try_from(cap.saturating_sub(history.accepted)).unwrap_or(0)
}

/// `true` when a bridge opened while the mission is in `phase` sends no
/// work. The host opens it only to deliver a cancel or pause, to release it,
/// or to ask Pi about commands it has not acknowledged. Such an open gets no
/// model connections.
pub fn opens_without_work(phase: Phase) -> bool {
    phase.is_terminal() || matches!(phase, Phase::Cancelling | Phase::Pausing | Phase::Paused)
}

/// `true` when a session record says the splice refused a connection at its
/// allowance. `stop` writes that reason with the final count.
pub fn model_egress_exhausted(lifecycle: &Value) -> bool {
    lifecycle["modelEgress"]["reason"] == "runtime_budget_exhausted"
}

fn seconds(limits: Option<&Value>, key: &str) -> Option<Duration> {
    number(limits, key).map(Duration::from_secs)
}

fn number(limits: Option<&Value>, key: &str) -> Option<u64> {
    limits
        .and_then(|value| value.get(key))
        .and_then(Value::as_u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attempt_wall_excludes_mission_verify() {
        const {
            assert!(!ATTEMPT_WALL_COUNTS_VERIFIER);
        }
        let bridge = Duration::from_secs(20 * 60);
        // maxRepairs 1 allows the original verify and one repair verify.
        // Each keeps the frozen 1800s verifier deadline: 60 minutes.
        let verifier = Duration::from_secs(1800 * 2);
        let charged = attempt_wall_charge(bridge, verifier);
        assert_eq!(charged, bridge);
        assert!(charged < Duration::from_secs(ATTEMPT_WALL_SECONDS));
        assert!(bridge + verifier > Duration::from_secs(ATTEMPT_WALL_SECONDS));
    }

    #[test]
    fn verify_interval_is_not_bridge_time() {
        let mut clock = AttemptClock::default();
        clock.bridge_up();
        clock.advance_for_test(Duration::from_secs(20 * 60));
        clock.begin_verify();
        clock.advance_for_test(Duration::from_secs(1800 * 2));
        clock.end_verify();
        let charged = clock.charge();
        // A few milliseconds of real bridge time may sit beside the advanced
        // 20 minutes. The two 1800s verifier deadlines must not be in it.
        assert!(charged >= Duration::from_secs(20 * 60));
        assert!(charged < Duration::from_secs(20 * 60 + 5), "{charged:?}");
        assert!(clock.verifier >= Duration::from_secs(1800 * 2));
        assert!(charged < Duration::from_secs(ATTEMPT_WALL_SECONDS));
    }

    #[test]
    fn section_3_4_numbers_are_the_frozen_caps() {
        assert_eq!(DEFAULT_MAX_PLAN_REVISIONS, 2);
        assert_eq!(DEFAULT_MAX_REPAIRS, 1);
        assert_eq!(BRIDGE_WALL_SECONDS, 1200);
        assert_eq!(ATTEMPT_WALL_SECONDS, 2700);
        assert_eq!(MAX_MODEL_REQUESTS, 40);
        assert_eq!(MAX_REQUEST_BYTES, 256 * 1024);
        assert_eq!(MAX_RESPONSE_BYTES, 1024 * 1024);
        assert_eq!(BRIDGE_CPU_SECONDS, 120);
    }

    #[test]
    fn stop_and_rekill_do_not_resolve_dns_or_open_a_credential_file() {
        let session = include_str!("execution/confined_pi/mod.rs");
        let stop = slice_fn(session, "pub fn stop(", "pub fn stderr_tail");
        assert!(
            stop.contains("rekill_and_prove"),
            "stop must prove the cgroup through rekill_and_prove"
        );
        assert_local(stop);
        let cgroup = include_str!("linux_execution/cgroup.rs");
        let rekill = slice_fn(
            cgroup,
            "pub(crate) fn rekill_and_prove",
            "pub(crate) fn kill_and_prove",
        );
        assert_local(rekill);
        let dispatch = include_str!("service/pi_dispatch.rs");
        let cancel = slice_fn(dispatch, "fn dispatch_confined_stops", "fn poll_confined");
        assert!(cancel.contains(".stop()"));
        assert!(cancel.contains("reconcile_execution"));
        assert!(cancel.contains("ops_blocked"));
        assert!(
            !cancel.contains("RequestVerification"),
            "cancel must not admit verification"
        );
        assert_local(cancel);
    }

    /// The settle path reads the splice count after the stop and before the
    /// only `RequestVerification` it can admit. The confined tests that run
    /// this path need Linux x86_64; this check runs everywhere.
    #[test]
    fn settle_reads_the_splice_count_before_it_admits_verification() {
        let dispatch = include_str!("service/pi_dispatch.rs");
        let settle = without_comments(slice_fn(
            dispatch,
            "fn settle_confined_under_proof",
            "fn confined_egress_exhausted",
        ));
        let stop = settle.find("abort_stop_and_prove").expect("settle stops");
        let check = settle
            .find("confined_egress_exhausted")
            .expect("settle reads the splice count");
        let raise = settle
            .find("exhaust_runtime_budget")
            .expect("settle records the exhaustion");
        let refuse = settle
            .find("Error::RuntimeBudgetExhausted")
            .expect("settle returns the exhaustion");
        let admit = settle
            .find("RequestVerification { quiescent: true }")
            .expect("settle admits the host fact");
        assert_eq!(
            settle.matches("RequestVerification {").count(),
            1,
            "one admission site"
        );
        assert!(stop < check && check < raise && raise < refuse && refuse < admit);
        // Every bridge call raises the same exhaustion, the poll included.
        let call = without_comments(slice_fn(
            dispatch,
            "fn confined_call",
            "fn confined_inspect",
        ));
        assert!(call.contains("model_egress_exhausted"));
        assert!(call.contains("exhaust_runtime_budget"));
        assert!(!call.contains("RequestVerification"));
    }

    /// The live stop path writes the host marker in one place: after the
    /// proof, and only for the stops it collected as never sent. Every other
    /// stop is read from Pi before the bridge is stopped. A stop that is
    /// still pending holds back the confirm fact. The confined tests that run
    /// this path need Linux x86_64; this check runs everywhere.
    #[test]
    fn ctrl_c_stop_path_marks_only_the_stops_that_were_never_sent() {
        let dispatch = include_str!("service/pi_dispatch.rs");
        let stops = without_comments(slice_fn(
            dispatch,
            "fn dispatch_confined_stops",
            "fn settle_unproven_bridge_for_test",
        ));
        let from = stops
            .find("let interrupted = crate::operator_stop_requested()")
            .expect("the live path reads the flag");
        let live = &stops[from..];
        let position = |needle: &str| {
            live.find(needle)
                .unwrap_or_else(|| panic!("missing {needle}"))
        };
        let never_sent = position("stop_never_sent");
        let receipt = position("confined_stop_receipt");
        let stop = position(".stop()");
        let proven = position("proof[\"proven\"] == true");
        let marked = position("for command in never_sent");
        let marker = position("host_settle_acknowledgement");
        let pending = position("let stop_pending");
        let confirm = position("CommandBody::ConfirmCancelled");
        assert!(never_sent < receipt && receipt < stop && stop < proven);
        assert!(proven < marked && marked < marker && marker < pending && pending < confirm);
        assert_eq!(live.matches("host_settle_acknowledgement").count(), 1);
        assert!(live.contains("_ if stop_pending => None"));
        // The one send in this function drops the "never sent" entry first.
        let forget = stops.find("forget_stop_unsent").expect("send forgets");
        let send = stops.find("confined_send").expect("the abort send");
        assert!(forget < send);
        assert_eq!(stops.matches("confined_send").count(), 1);
    }

    fn slice_fn<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
        let from = source
            .find(start)
            .unwrap_or_else(|| panic!("missing {start}"));
        let rest = &source[from..];
        let to = rest.find(end).unwrap_or_else(|| panic!("missing {end}"));
        &rest[..to]
    }

    /// Code only. A comment may name what the code must not do. A `//`
    /// inside a string literal is code, so the rest of that line is kept.
    fn without_comments(body: &str) -> String {
        body.lines()
            .map(code_of_line)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn code_of_line(line: &str) -> &str {
        let bytes = line.as_bytes();
        let mut in_string = false;
        let mut index = 0;
        while index < bytes.len() {
            match bytes[index] {
                b'\\' if in_string => index += 1,
                b'"' => in_string = !in_string,
                b'/' if !in_string && bytes.get(index + 1) == Some(&b'/') => {
                    return &line[..index];
                }
                _ => {}
            }
            index += 1;
        }
        line
    }

    fn assert_local(body: &str) {
        let code = without_comments(body);
        assert!(!code.contains("to_socket_addrs"), "{code}");
        assert!(!code.contains("getaddrinfo"), "{code}");
        assert!(!code.contains("credential"), "{code}");
        assert!(!code.contains("TcpStream"), "{code}");
    }

    #[test]
    fn source_check_reads_code_and_skips_comments() {
        let code = without_comments(
            "let a = 1; // never a credential file\n/// no TcpStream here\nlet b = 2;",
        );
        assert_eq!(code, "let a = 1; \n\nlet b = 2;");
        assert_local("stop(); // reads no credential and opens no TcpStream");
        // A URL in a string does not start a comment.
        assert_eq!(
            code_of_line(r#"let url = "http://host"; connect(url); // note"#),
            r#"let url = "http://host"; connect(url); "#
        );
        assert_eq!(
            code_of_line(r#"let quote = "a \" // b"; done();"#),
            r#"let quote = "a \" // b"; done();"#
        );
    }

    #[test]
    #[should_panic]
    fn source_check_still_fails_on_code() {
        assert_local("let stream = TcpStream::connect(address); // comment");
    }

    #[test]
    #[should_panic]
    fn source_check_still_fails_after_a_url_string() {
        assert_local(r#"let url = "http://host"; TcpStream::connect(url);"#);
    }

    fn history(accepted: u64, unknown: bool) -> EgressHistory {
        EgressHistory { accepted, unknown }
    }

    #[test]
    fn allowance_is_the_frozen_cap_minus_recorded_connections() {
        assert_eq!(
            model_connection_allowance(Some(40), history(0, false), false),
            40
        );
        assert_eq!(
            model_connection_allowance(Some(40), history(12, false), false),
            28
        );
        assert_eq!(
            model_connection_allowance(Some(40), history(39, false), false),
            1
        );
        assert_eq!(
            model_connection_allowance(Some(40), history(40, false), false),
            0
        );
        // More recorded than the cap saturates. It does not wrap.
        assert_eq!(
            model_connection_allowance(Some(40), history(41, false), false),
            0
        );
        assert_eq!(
            model_connection_allowance(Some(40), history(u64::MAX, false), false),
            0
        );
        // A frozen cap of 0 is a cap, not an absent one.
        assert_eq!(
            model_connection_allowance(Some(0), history(0, false), false),
            0
        );
    }

    #[test]
    fn allowance_that_overflows_the_splice_counter_is_zero() {
        let limit = u64::from(u32::MAX);
        assert_eq!(
            model_connection_allowance(Some(limit), history(0, false), false),
            u32::MAX
        );
        assert_eq!(
            model_connection_allowance(Some(limit + 1), history(0, false), false),
            0
        );
        assert_eq!(
            model_connection_allowance(Some(u64::MAX), history(0, false), false),
            0
        );
        // The remainder is what must fit, not the cap.
        assert_eq!(
            model_connection_allowance(Some(limit + 5), history(5, false), false),
            u32::MAX
        );
    }

    #[test]
    fn allowance_without_a_frozen_budget_is_zero() {
        assert_eq!(
            model_connection_allowance(None, history(0, false), false),
            0
        );
        // A pre-#218 freeze has no budget keys.
        let old = FrozenBudgets::parse(&serde_json::json!({
            "executionLimits": {"maxPlanRevisions": 2, "maxRepairs": 1}
        }));
        assert_eq!(old.max_model_requests, None);
        assert_eq!(
            model_connection_allowance(old.max_model_requests, history(0, false), false),
            0
        );
        let frozen = FrozenBudgets::parse(&serde_json::json!({
            "executionLimits": {"maxModelRequests": MAX_MODEL_REQUESTS}
        }));
        assert_eq!(
            model_connection_allowance(frozen.max_model_requests, history(0, false), false),
            40
        );
    }

    #[test]
    fn allowance_with_an_unknown_count_is_zero() {
        assert_eq!(
            model_connection_allowance(Some(40), history(0, true), false),
            0
        );
        assert_eq!(
            model_connection_allowance(Some(40), history(3, true), false),
            0
        );
    }

    #[test]
    fn allowance_for_an_open_that_sends_no_work_is_zero() {
        assert_eq!(
            model_connection_allowance(Some(40), history(0, false), true),
            0
        );
        assert_eq!(model_connection_allowance(None, history(0, false), true), 0);
        assert_eq!(
            model_connection_allowance(Some(40), history(0, true), true),
            0
        );
    }

    /// Cancel-only and pause-only opens, and an open that only asks Pi about
    /// unacknowledged work on a paused or terminal mission, get 0. Every
    /// phase that can send work gets the frozen remainder.
    #[test]
    fn allowance_follows_the_phase_the_bridge_was_opened_in() {
        for phase in Phase::all() {
            let no_work = matches!(
                phase,
                Phase::Pausing
                    | Phase::Paused
                    | Phase::Cancelling
                    | Phase::Published
                    | Phase::Rejected
                    | Phase::Cancelled
            );
            assert_eq!(opens_without_work(phase), no_work, "{phase}");
            assert_eq!(
                model_connection_allowance(Some(40), history(7, false), opens_without_work(phase)),
                if no_work { 0 } else { 33 },
                "{phase}"
            );
        }
    }

    fn generation(history: EgressHistory, splice: bool, phase: &str) -> Value {
        serde_json::json!({
            "version": 1,
            "generation": 3,
            "phase": phase,
            "modelEgressHistory": history.record(splice),
        })
    }

    fn counted(mut record: Value, accepted: u64) -> Value {
        record["modelEgress"] = serde_json::json!({
            "allowance": 40, "accepted": accepted, "refused": 0, "scope": "mission",
        });
        record
    }

    #[test]
    fn history_of_a_first_open_is_empty() {
        assert_eq!(EgressHistory::fold(None), history(0, false));
    }

    #[test]
    fn history_adds_the_count_stop_recorded() {
        for phase in ["stopped", "uncertain", "opened", "released"] {
            let previous = counted(generation(history(5, false), true, phase), 7);
            assert_eq!(
                EgressHistory::fold(Some(&previous)),
                history(12, false),
                "{phase}"
            );
        }
        // A generation that used nothing still closes its count.
        let idle = counted(generation(history(5, false), true, "stopped"), 0);
        assert_eq!(EgressHistory::fold(Some(&idle)), history(5, false));
        // Refused connections were never spliced.
        let mut refused = counted(generation(history(0, false), true, "stopped"), 40);
        refused["modelEgress"]["refused"] = serde_json::json!(3);
        refused["modelEgress"]["reason"] = serde_json::json!("runtime_budget_exhausted");
        assert_eq!(EgressHistory::fold(Some(&refused)), history(40, false));
    }

    #[test]
    fn history_survives_two_generations_through_the_overwritten_record() {
        let first = counted(generation(EgressHistory::fold(None), true, "stopped"), 9);
        let second_open = EgressHistory::fold(Some(&first));
        assert_eq!(second_open, history(9, false));
        let second = counted(generation(second_open, true, "uncertain"), 4);
        let third_open = EgressHistory::fold(Some(&second));
        assert_eq!(third_open, history(13, false));
        assert_eq!(model_connection_allowance(Some(40), third_open, false), 27);
    }

    #[test]
    fn history_is_unknown_after_a_generation_that_left_no_count() {
        for phase in ["released", "opened", "stopped", "uncertain"] {
            let killed = generation(history(5, false), true, phase);
            assert_eq!(
                EgressHistory::fold(Some(&killed)),
                history(5, true),
                "{phase}"
            );
        }
    }

    #[test]
    fn history_keeps_the_count_when_the_bridge_was_never_released() {
        // `"prepared"` is on disk until `"released"` replaces it, and the
        // launcher is released only after that write.
        let prepared = generation(history(5, false), true, "prepared");
        assert_eq!(EgressHistory::fold(Some(&prepared)), history(5, false));
    }

    #[test]
    fn history_without_a_splice_owes_no_count() {
        for phase in ["prepared", "released", "opened", "stopped", "uncertain"] {
            let denied = generation(history(5, false), false, phase);
            assert_eq!(
                EgressHistory::fold(Some(&denied)),
                history(5, false),
                "{phase}"
            );
        }
    }

    #[test]
    fn history_unknown_is_never_cleared() {
        let counted_later = counted(generation(history(5, true), true, "stopped"), 2);
        let next = EgressHistory::fold(Some(&counted_later));
        assert_eq!(next, history(7, true));
        let prepared = generation(next, true, "prepared");
        assert!(EgressHistory::fold(Some(&prepared)).unknown);
        let denied = generation(next, false, "stopped");
        assert!(EgressHistory::fold(Some(&denied)).unknown);
        assert_eq!(model_connection_allowance(Some(40), next, false), 0);
    }

    #[test]
    fn history_is_unknown_when_the_previous_record_cannot_be_read() {
        let absent = serde_json::json!({"version": 1, "generation": 2, "phase": "stopped"});
        assert_eq!(EgressHistory::fold(Some(&absent)), history(0, true));
        // #229 records carry a generation count and no history.
        let interim = serde_json::json!({
            "phase": "stopped",
            "modelEgress": {"allowance": 40, "accepted": 2, "refused": 0, "scope": "generation"},
        });
        assert!(EgressHistory::fold(Some(&interim)).unknown);
        for damaged in [
            serde_json::json!({"accepted": "5", "unknown": false, "splice": true}),
            serde_json::json!({"accepted": -1, "unknown": false, "splice": true}),
            serde_json::json!({"accepted": 5, "unknown": "no", "splice": true}),
            serde_json::json!({"accepted": 5, "unknown": false}),
            serde_json::json!([5, false, true]),
            Value::Null,
        ] {
            let record = serde_json::json!({"phase": "stopped", "modelEgressHistory": damaged});
            assert!(EgressHistory::fold(Some(&record)).unknown, "{record}");
        }
        for count in [
            serde_json::json!({"allowance": 40, "refused": 0}),
            serde_json::json!({"accepted": "7"}),
            serde_json::json!({"accepted": -7}),
            Value::Null,
        ] {
            let mut record = generation(history(5, false), true, "stopped");
            record["modelEgress"] = count;
            assert!(EgressHistory::fold(Some(&record)).unknown, "{record}");
        }
        // A total that no longer fits is not a smaller total.
        let overflow = counted(generation(history(u64::MAX, false), true, "stopped"), 1);
        assert!(EgressHistory::fold(Some(&overflow)).unknown);
    }

    #[test]
    fn exhaustion_is_read_from_the_recorded_reason() {
        let open = counted(generation(history(0, false), true, "stopped"), 40);
        assert!(!model_egress_exhausted(&open));
        let mut refused = open.clone();
        refused["modelEgress"]["refused"] = serde_json::json!(1);
        refused["modelEgress"]["reason"] = serde_json::json!("runtime_budget_exhausted");
        assert!(model_egress_exhausted(&refused));
        assert!(!model_egress_exhausted(&Value::Null));
        assert!(!model_egress_exhausted(&generation(
            history(0, false),
            false,
            "stopped"
        )));
    }
}
