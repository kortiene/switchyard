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

/// Launch `prlimit --cpu` used when the freeze has no `bridgeCpuSeconds`.
///
/// Pre-#218 ledgers keep this bound. Direct session opens have no freeze
/// and keep it too.
pub const LEGACY_BRIDGE_CPU_RLIMIT_SECONDS: u64 = 10;

/// CPU seconds the launch rlimit sits above a frozen `bridgeCpuSeconds`.
///
/// The host records `runtime_budget_exhausted` from cgroup `cpu.stat` once
/// usage passes the freeze. The rlimit is a per-process backstop against a
/// runaway bridge, and it sits above that freeze so the host records the
/// typed budget outcome before the kernel ends a busy process. Ten CPU
/// seconds is well above the host poll interval.
pub const BRIDGE_CPU_RLIMIT_GRACE_SECONDS: u64 = 10;

/// Per-process CPU rlimit for one confined bridge launch.
///
/// A missing freeze keeps [`LEGACY_BRIDGE_CPU_RLIMIT_SECONDS`]. A present
/// freeze raises the rlimit to that many seconds plus
/// [`BRIDGE_CPU_RLIMIT_GRACE_SECONDS`], so a successor that raises
/// `bridgeCpuSeconds` is not capped by the old fixed 10s bound.
pub fn bridge_cpu_rlimit_seconds(frozen: Option<Duration>) -> u64 {
    match frozen {
        Some(cap) => cap
            .as_secs()
            .saturating_add(BRIDGE_CPU_RLIMIT_GRACE_SECONDS),
        None => LEGACY_BRIDGE_CPU_RLIMIT_SECONDS,
    }
}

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

    /// Does nothing when no verify interval is open. `verify_mission` ends
    /// the interval on every return, also when it refused before one began,
    /// and the running bridge interval must not be restarted then.
    pub(crate) fn end_verify(&mut self) {
        let Some(start) = self.verify_started.take() else {
            return;
        };
        self.verifier = self.verifier.saturating_add(start.elapsed());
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
    /// exclusion test, the attempt-wall exhaustion tests, and the
    /// confinement probe.
    #[cfg(any(test, feature = "test-fixtures"))]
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
    pub(crate) fn advance_for_test(&mut self, step: Duration) {
        if self.verify_started.is_some() {
            self.verifier = self.verifier.saturating_add(step);
        } else if self.bridge_up {
            self.bridge_charged = self.bridge_charged.saturating_add(step);
        }
    }
}

/// Wall time of one bridge generation, for the frozen bridge wall.
///
/// It runs from the open to the moment the bridge is stopped and then holds
/// that value. A session object outlives its bridge (a paused or settled
/// mission keeps it), and time after the stop is not bridge time.
// Used by the confined session and by the timer test. The default library
// target does not open a bridge.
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
#[derive(Clone, Copy, Debug)]
pub struct GenerationTimer {
    opened: std::time::Instant,
    stopped: Option<std::time::Instant>,
    /// Time a test added while the bridge was up.
    added: Duration,
}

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
impl GenerationTimer {
    pub fn start() -> Self {
        Self {
            opened: std::time::Instant::now(),
            stopped: None,
            added: Duration::ZERO,
        }
    }

    /// The bridge is going down. Only the first call counts.
    pub fn stop(&mut self) {
        if self.stopped.is_none() {
            self.stopped = Some(std::time::Instant::now());
        }
    }

    pub fn stopped(&self) -> bool {
        self.stopped.is_some()
    }

    pub fn elapsed(&self) -> Duration {
        self.elapsed_at(std::time::Instant::now())
    }

    fn elapsed_at(&self, now: std::time::Instant) -> Duration {
        self.stopped
            .unwrap_or(now)
            .saturating_duration_since(self.opened)
            .saturating_add(self.added)
    }

    /// As if `step` had passed. A stopped bridge does not age.
    #[cfg_attr(not(any(test, feature = "test-fixtures")), allow(dead_code))]
    pub fn pass_time_for_test(&mut self, step: Duration) {
        if self.stopped.is_none() {
            self.added = self.added.saturating_add(step);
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
    /// An earlier generation had a splice and left no count, or its record
    /// contradicts itself. Never cleared.
    pub unknown: bool,
    /// A work-bearing mission splice of an earlier generation refused a
    /// connection at its allowance. Never cleared: the frozen cap cannot be
    /// raised, so the attempt stays exhausted in every later generation.
    pub refused: bool,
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
    ///
    /// A record says in three places whether its generation had a splice:
    /// `modelEgressHistory.splice`, the endpoint in `configuration.egress`,
    /// and `proxyDirectory`. The three must agree, and a `modelEgress` count
    /// needs a splice. `modelEgressHistory.allowance` is what that splice
    /// was granted. It is present exactly when there is a splice, and a
    /// count must name the same allowance and read as `accepted <=
    /// allowance`. A record that breaks any of this is unknown.
    ///
    /// A splice granted 0 could not connect, so a generation that had one
    /// and left no count spliced nothing. Its total is carried forward only
    /// when the open sent no work (`modelEgressHistory.noWork`). A splice
    /// that could send work may have refused a connection, which is
    /// exhaustion, and with no count that cannot be told. It is unknown.
    ///
    /// A refusal is kept from any part of the record that still shows it.
    /// A count shows one only for a splice the mission cap decided
    /// ([`refusal_is_exhaustion`]).
    pub fn fold(previous: Option<&Value>) -> Self {
        let Some(previous) = previous else {
            return Self {
                accepted: 0,
                unknown: false,
                refused: false,
            };
        };
        let stored = &previous["modelEgressHistory"];
        let counts = previous.get("modelEgress");
        let no_work = stored["noWork"] == true;
        let refused = stored["refused"] == true
            || (refusal_is_exhaustion(previous)
                && counts.is_some_and(|counts| {
                    counts["reason"] == "runtime_budget_exhausted"
                        || counts["refused"].as_u64() != Some(0)
                }));
        let (Some(accepted), Some(unknown), Some(splice), Some(_)) = (
            stored["accepted"].as_u64(),
            stored["unknown"].as_bool(),
            stored["splice"].as_bool(),
            stored["refused"].as_bool(),
        ) else {
            return Self {
                accepted: 0,
                unknown: true,
                refused,
            };
        };
        let mut history = Self {
            accepted,
            unknown,
            refused,
        };
        let granted = stored["allowance"].as_u64();
        let endpoint = previous["configuration"]["egress"]["mode"] == "model-endpoint";
        let directory = previous["proxyDirectory"].is_string();
        if splice != endpoint
            || splice != directory
            || splice != granted.is_some()
            || (!splice && !stored["allowance"].is_null())
            || (counts.is_some() && !splice)
            || (no_work && granted != Some(0))
        {
            history.unknown = true;
        }
        match counts {
            Some(counts) => {
                let count = match (
                    counts["allowance"].as_u64(),
                    counts["accepted"].as_u64(),
                    counts["refused"].as_u64(),
                ) {
                    (Some(allowance), Some(count), Some(_))
                        if count <= allowance && Some(allowance) == granted =>
                    {
                        Some(count)
                    }
                    _ => None,
                };
                match count.and_then(|count| history.accepted.checked_add(count)) {
                    Some(total) => history.accepted = total,
                    None => history.unknown = true,
                }
            }
            None => {
                let had_splice = splice || endpoint || directory;
                let ran = previous["phase"] != "prepared";
                if had_splice && ran && !(no_work && granted == Some(0)) {
                    history.unknown = true;
                }
            }
        }
        history
    }

    /// The `modelEgressHistory` value for a new session record. `splice` is
    /// the allowance this generation's model splice was granted, or `None`
    /// with no splice. A generation with a splice owes a `modelEgress` count.
    pub fn record(&self, splice: Option<u32>) -> Value {
        serde_json::json!({
            "accepted": self.accepted,
            "unknown": self.unknown,
            "refused": self.refused,
            "splice": splice.is_some(),
            "allowance": splice,
        })
    }
}

/// Connections one bridge open may splice to the model endpoint.
///
/// The frozen per-mission cap minus every connection earlier generations
/// recorded. It is 0 when the attempt has no frozen cap, when an earlier
/// count is unknown, when an earlier splice refused a connection, when the
/// open sends no work ([`opens_without_work`]), and when the remainder does
/// not fit the splice's `u32`.
pub fn model_connection_allowance(
    frozen_cap: Option<u64>,
    history: EgressHistory,
    no_work: bool,
) -> u32 {
    if no_work || history.unknown || history.refused {
        return 0;
    }
    let Some(cap) = frozen_cap else {
        return 0;
    };
    u32::try_from(cap.saturating_sub(history.accepted)).unwrap_or(0)
}

/// `true` when a bridge opened while the mission is in `phase` sends no
/// work. The host opens it only to deliver a cancel or pause, to release it,
/// or to ask Pi about commands it has not acknowledged. Dispatch sends
/// nothing in `needs_attention` either. Such an open gets no model
/// connections, and a refusal on its splice is not exhaustion.
pub fn opens_without_work(phase: Phase) -> bool {
    phase.is_terminal()
        || matches!(
            phase,
            Phase::Cancelling | Phase::Pausing | Phase::Paused | Phase::NeedsAttention
        )
}

/// `true` when a refusal on the splice of this session record is a refusal
/// at the mission cap. An open that sends no work is granted 0 whatever the
/// cap has left, and the conformance splice (`"scope":"generation"`) has its
/// own allowance in each generation. A refusal on either says nothing about
/// the mission. A record without these marks is a work-bearing mission
/// splice.
fn refusal_is_exhaustion(record: &Value) -> bool {
    record["modelEgressHistory"]["noWork"] != true && record["modelEgress"]["scope"] != "generation"
}

/// `true` when a session record says a splice of this attempt refused a
/// connection at the mission cap. `stop` writes that reason with the final
/// count of its own generation. `modelEgressHistory.refused` carries a
/// refusal of an earlier generation into every later record.
pub fn model_egress_exhausted(lifecycle: &Value) -> bool {
    (lifecycle["modelEgress"]["reason"] == "runtime_budget_exhausted"
        && refusal_is_exhaustion(lifecycle))
        || lifecycle["modelEgressHistory"]["refused"] == true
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

    /// A verify that is refused before it starts still calls `end_verify`.
    /// With no interval open that call used to restart the running bridge
    /// interval, so the bridge time since the last fold was never charged.
    #[test]
    fn end_verify_without_begin_keeps_the_running_bridge_time() {
        let running = Duration::from_secs(2);
        let mut clock = AttemptClock::default();
        clock.bridge_up();
        clock.bridge_since = std::time::Instant::now().checked_sub(running);
        assert!(clock.bridge_since.is_some());
        clock.end_verify();
        assert!(clock.charge() >= running, "{:?}", clock.charge());
        // With the bridge down it starts nothing either.
        let mut down = AttemptClock::default();
        down.end_verify();
        assert_eq!(down.bridge_since, None);
        assert_eq!(down.charge(), Duration::ZERO);
    }

    /// A session object stays in the host after its bridge stops. Time that
    /// passes afterwards used to count toward the bridge wall, so a paused
    /// or settled mission aged into a false exhaustion.
    #[test]
    fn generation_timer_stops_with_the_bridge() {
        let mut timer = GenerationTimer::start();
        let opened = timer.opened;
        let later = |seconds| opened + Duration::from_secs(seconds);
        assert_eq!(timer.elapsed_at(later(600)), Duration::from_secs(600));
        assert!(!timer.stopped());
        timer.stopped = Some(later(700));
        assert!(timer.stopped());
        // Twenty-one minutes after the open, eleven of them after the stop.
        assert_eq!(timer.elapsed_at(later(1260)), Duration::from_secs(700));
        let wall = Duration::from_secs(BRIDGE_WALL_SECONDS);
        assert!(timer.elapsed_at(later(1260)) < wall);
        // A second stop does not move the first.
        timer.stop();
        assert_eq!(timer.stopped, Some(later(700)));
        timer.pass_time_for_test(Duration::from_secs(3600));
        assert_eq!(timer.elapsed_at(later(9000)), Duration::from_secs(700));

        let mut live = GenerationTimer::start();
        let opened = live.opened;
        live.pass_time_for_test(wall + Duration::from_secs(1));
        assert!(live.elapsed_at(opened) > wall);
        live.stop();
        let at_stop = live.elapsed();
        assert!(at_stop > wall, "time the bridge was up is still counted");
        live.pass_time_for_test(Duration::from_secs(3600));
        assert_eq!(live.elapsed(), at_stop);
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
        assert_eq!(LEGACY_BRIDGE_CPU_RLIMIT_SECONDS, 10);
        assert_eq!(BRIDGE_CPU_RLIMIT_GRACE_SECONDS, 10);
    }

    #[test]
    fn bridge_cpu_rlimit_stays_above_the_frozen_budget() {
        assert_eq!(bridge_cpu_rlimit_seconds(None), 10);
        assert_eq!(
            bridge_cpu_rlimit_seconds(Some(Duration::from_secs(BRIDGE_CPU_SECONDS))),
            BRIDGE_CPU_SECONDS + BRIDGE_CPU_RLIMIT_GRACE_SECONDS
        );
        // A successor that raises the freeze is not capped by the old 10s bound.
        assert_eq!(
            bridge_cpu_rlimit_seconds(Some(Duration::from_secs(300))),
            300 + BRIDGE_CPU_RLIMIT_GRACE_SECONDS
        );
        assert!(
            bridge_cpu_rlimit_seconds(Some(Duration::from_secs(12)))
                > LEGACY_BRIDGE_CPU_RLIMIT_SECONDS
        );
        assert!(
            bridge_cpu_rlimit_seconds(Some(Duration::from_secs(BRIDGE_CPU_SECONDS)))
                > BRIDGE_CPU_SECONDS
        );
    }

    /// The product launch path must not keep the leftover `--cpu=10:10`.
    /// The Linux execution helper is a different sandbox and keeps its own
    /// 10s bound.
    #[test]
    fn confined_bridge_launch_takes_the_cpu_rlimit_from_the_open() {
        let policy = include_str!("execution/confined_pi/policy.rs");
        assert!(
            !policy.contains("--cpu=10:10"),
            "product bridge launch still hardcodes the 10s CPU rlimit"
        );
        assert!(policy.contains("cpu_rlimit_seconds"));
        let helper = include_str!("linux_execution/helper.rs");
        assert!(
            helper.contains("--cpu=10:10"),
            "linux execution helper CPU rlimit should stay on its own path"
        );
    }

    /// Source text, on purpose. The property is that the stop path never
    /// resolves a name, opens a socket, or reads a credential. A behaviour
    /// test would have to observe that none of those happened inside the
    /// host process, which the test harness cannot see. What the stop path
    /// does do (stop under proof, hold the confirmation back on a blocked
    /// effect, admit no verification) is covered by the confined tests in
    /// `pi_host_dispatch`.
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
        assert_local(cancel);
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
        EgressHistory {
            accepted,
            unknown,
            refused: false,
        }
    }

    fn refused(accepted: u64, unknown: bool) -> EgressHistory {
        EgressHistory {
            accepted,
            unknown,
            refused: true,
        }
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
    /// unacknowledged work on a paused or terminal mission, get 0. So does an
    /// open in `needs_attention`, where dispatch sends nothing. Every phase
    /// that can send work gets the frozen remainder.
    #[test]
    fn allowance_follows_the_phase_the_bridge_was_opened_in() {
        for phase in Phase::all() {
            let no_work = matches!(
                phase,
                Phase::Pausing
                    | Phase::Paused
                    | Phase::Cancelling
                    | Phase::NeedsAttention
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

    /// A session record as `open_required` writes it. With `splice` the
    /// generation has an endpoint, a proxy directory, and an allowance of 40.
    fn generation(history: EgressHistory, splice: bool, phase: &str) -> Value {
        granted(history, splice.then_some(40), phase)
    }

    fn granted(history: EgressHistory, splice: Option<u32>, phase: &str) -> Value {
        let mut record = serde_json::json!({
            "version": 1,
            "generation": 3,
            "phase": phase,
            "configuration": {"egress": {"mode": "denied"}},
            "modelEgressHistory": history.record(splice),
        });
        if splice.is_some() {
            record["configuration"]["egress"] = serde_json::json!({
                "mode": "model-endpoint", "url": "http://127.0.0.1:9/v1", "pinned": "127.0.0.1:9",
            });
            record["proxyDirectory"] =
                serde_json::json!("/tmp/sy-0123456789abcdef0123456789abcdef");
        }
        record
    }

    fn counted(mut record: Value, accepted: u64) -> Value {
        record["modelEgress"] = serde_json::json!({
            "allowance": 40, "accepted": accepted, "refused": 0, "scope": "mission",
        });
        record
    }

    /// The record of an open that sends no work, as `launch` marks it.
    fn no_work(mut record: Value) -> Value {
        record["modelEgressHistory"]["noWork"] = serde_json::json!(true);
        record
    }

    /// The count `stop` writes for a splice that was granted 0 and refused.
    fn refused_at_zero(mut record: Value, scope: &str) -> Value {
        record["modelEgress"] = serde_json::json!({
            "allowance": 0, "accepted": 0, "refused": 2, "scope": scope,
            "reason": "runtime_budget_exhausted",
        });
        record
    }

    /// A stop, pause or ask-only open is granted 0 for as long as it lives,
    /// and its splice refuses whatever Pi still tries. That says nothing
    /// about the mission cap. It used to be kept as a refusal of the
    /// attempt, which left every later generation with allowance 0. So did a
    /// refusal on the conformance splice, which has its own allowance in
    /// each generation.
    #[test]
    fn a_refusal_is_exhaustion_only_on_a_work_bearing_mission_splice() {
        let closed = refused_at_zero(
            no_work(granted(history(7, false), Some(0), "stopped")),
            "mission",
        );
        assert!(!model_egress_exhausted(&closed));
        let next = EgressHistory::fold(Some(&closed));
        assert_eq!(next, history(7, false));
        assert_eq!(model_connection_allowance(Some(40), next, false), 33);

        let mut conformance = counted(generation(history(0, false), true, "stopped"), 40);
        conformance["modelEgress"]["scope"] = serde_json::json!("generation");
        conformance["modelEgress"]["refused"] = serde_json::json!(1);
        conformance["modelEgress"]["reason"] = serde_json::json!("runtime_budget_exhausted");
        assert!(!model_egress_exhausted(&conformance));
        assert_eq!(EgressHistory::fold(Some(&conformance)), history(40, false));

        // The same count on a splice that could send work is exhaustion: it
        // was granted 0 because the cap was spent.
        let spent = refused_at_zero(granted(history(40, false), Some(0), "stopped"), "mission");
        assert!(model_egress_exhausted(&spent));
        assert_eq!(EgressHistory::fold(Some(&spent)), refused(40, false));
        // A scope that cannot be read is not the conformance scope.
        let unreadable = refused_at_zero(granted(history(40, false), Some(0), "stopped"), "");
        assert!(model_egress_exhausted(&unreadable));
        assert!(EgressHistory::fold(Some(&unreadable)).refused);

        // An earlier refusal stays through an open that sends no work.
        let later = refused_at_zero(
            no_work(granted(refused(40, false), Some(0), "stopped")),
            "mission",
        );
        assert!(model_egress_exhausted(&later));
        assert_eq!(EgressHistory::fold(Some(&later)), refused(40, false));

        // An open that sends no work is granted 0. Any other grant under
        // that mark contradicts it.
        let odd = counted(no_work(generation(history(7, false), true, "stopped")), 1);
        assert_eq!(EgressHistory::fold(Some(&odd)), history(8, true));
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

    /// A splice granted 0 refuses every connection. A generation that had
    /// one and was killed before `stop` spliced nothing, so the total it
    /// carried is still exact. This is the open that only cancels, pauses,
    /// or asks Pi.
    #[test]
    fn history_keeps_the_count_when_a_killed_splice_was_granted_nothing() {
        for phase in ["released", "opened", "stopped", "uncertain"] {
            let killed = no_work(granted(history(5, false), Some(0), phase));
            assert_eq!(
                EgressHistory::fold(Some(&killed)),
                history(5, false),
                "{phase}"
            );
            // A splice that could send work and was granted 0 may have
            // refused a connection, and that refusal is exhaustion. With no
            // count it cannot be told from one that refused nothing. Its
            // total used to be carried forward as well, which dropped the
            // refusal.
            let working = granted(history(5, false), Some(0), phase);
            assert_eq!(
                EgressHistory::fold(Some(&working)),
                history(5, true),
                "{phase}"
            );
        }
        // One connection of allowance is enough to owe a count.
        let killed = granted(history(5, false), Some(1), "opened");
        assert_eq!(EgressHistory::fold(Some(&killed)), history(5, true));
        // An earlier unknown stays unknown.
        let killed = no_work(granted(history(5, true), Some(0), "opened"));
        assert_eq!(EgressHistory::fold(Some(&killed)), history(5, true));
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
        assert_eq!(EgressHistory::fold(Some(&interim)), history(0, true));
        for damaged in [
            serde_json::json!({"accepted": "5", "unknown": false, "refused": false, "splice": true, "allowance": 40}),
            serde_json::json!({"accepted": -1, "unknown": false, "refused": false, "splice": true, "allowance": 40}),
            serde_json::json!({"accepted": 5, "unknown": "no", "refused": false, "splice": true, "allowance": 40}),
            serde_json::json!({"accepted": 5, "unknown": false, "refused": false, "allowance": 40}),
            serde_json::json!({"accepted": 5, "unknown": false, "splice": true, "allowance": 40}),
            serde_json::json!({"accepted": 5, "unknown": false, "refused": 0, "splice": true, "allowance": 40}),
            serde_json::json!([5, false, false, true, 40]),
            Value::Null,
        ] {
            let mut record = generation(history(5, false), true, "stopped");
            record["modelEgressHistory"] = damaged;
            assert!(EgressHistory::fold(Some(&record)).unknown, "{record}");
        }
        for count in [
            serde_json::json!({"allowance": 40, "refused": 0}),
            serde_json::json!({"allowance": 40, "accepted": "7", "refused": 0}),
            serde_json::json!({"allowance": 40, "accepted": -7, "refused": 0}),
            serde_json::json!({"allowance": 40, "accepted": 7}),
            serde_json::json!({"accepted": 7, "refused": 0}),
            // More spliced than the splice allowed.
            serde_json::json!({"allowance": 40, "accepted": 41, "refused": 0}),
            // Not the allowance this generation was granted.
            serde_json::json!({"allowance": 80, "accepted": 7, "refused": 0}),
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

    /// The record names its splice in the history, in the endpoint
    /// configuration, and in the proxy directory. A record where those
    /// disagree is not evidence that nothing was spliced. The first case is
    /// the one that used to read as a clean zero: an opened generation with
    /// an endpoint and a proxy directory whose history says "no splice".
    #[test]
    fn history_is_unknown_when_the_record_contradicts_itself_about_the_splice() {
        let mut says_no_splice = generation(history(0, false), true, "opened");
        says_no_splice["modelEgressHistory"] = history(0, false).record(None);
        let folded = EgressHistory::fold(Some(&says_no_splice));
        assert_eq!(folded, history(0, true), "{says_no_splice}");
        assert_eq!(model_connection_allowance(Some(40), folded, false), 0);

        let mut no_directory = generation(history(5, false), true, "stopped");
        no_directory
            .as_object_mut()
            .unwrap()
            .remove("proxyDirectory");
        let mut no_endpoint = generation(history(5, false), true, "stopped");
        no_endpoint["configuration"]["egress"] = serde_json::json!({"mode": "denied"});
        let mut no_configuration = generation(history(5, false), true, "stopped");
        no_configuration
            .as_object_mut()
            .unwrap()
            .remove("configuration");
        let mut stray_directory = generation(history(5, false), false, "stopped");
        stray_directory["proxyDirectory"] = serde_json::json!("/tmp/sy-x");
        let mut stray_endpoint = generation(history(5, false), false, "stopped");
        stray_endpoint["configuration"]["egress"]["mode"] = serde_json::json!("model-endpoint");
        let stray_count = counted(generation(history(5, false), false, "stopped"), 0);
        let mut no_allowance = generation(history(5, false), true, "stopped");
        no_allowance["modelEgressHistory"]["allowance"] = Value::Null;
        let mut stray_allowance = generation(history(5, false), false, "stopped");
        stray_allowance["modelEgressHistory"]["allowance"] = serde_json::json!(0);
        for (name, record) in [
            ("no proxy directory", no_directory),
            ("no endpoint", no_endpoint),
            ("no configuration", no_configuration),
            ("proxy directory without a splice", stray_directory),
            ("endpoint without a splice", stray_endpoint),
            ("count without a splice", stray_count),
            ("splice without an allowance", no_allowance),
            ("allowance without a splice", stray_allowance),
        ] {
            // With and without a count: the count does not repair the record.
            assert!(
                EgressHistory::fold(Some(&record)).unknown,
                "{name}: {record}"
            );
            let with_count = counted(record, 1);
            assert!(
                EgressHistory::fold(Some(&with_count)).unknown,
                "{name}: {with_count}"
            );
        }
        // Even `"prepared"` does not excuse a contradiction.
        let mut prepared = generation(history(5, false), true, "prepared");
        prepared["modelEgressHistory"] = history(5, false).record(None);
        assert!(EgressHistory::fold(Some(&prepared)).unknown);
    }

    /// A refused connection is evidence the next generation must still see.
    /// The record it was written to is replaced at the next open.
    #[test]
    fn history_keeps_a_refusal_in_every_later_generation() {
        let mut exhausted = counted(generation(history(0, false), true, "stopped"), 40);
        exhausted["modelEgress"]["refused"] = serde_json::json!(3);
        exhausted["modelEgress"]["reason"] = serde_json::json!("runtime_budget_exhausted");
        // Refused connections were never spliced, so the total is 40.
        let second_open = EgressHistory::fold(Some(&exhausted));
        assert_eq!(second_open, refused(40, false));
        // The second generation refuses nothing itself. The flag stays.
        let mut second = granted(second_open, Some(0), "stopped");
        second["modelEgress"] = serde_json::json!({
            "allowance": 0, "accepted": 0, "refused": 0, "scope": "mission",
        });
        assert!(
            !second["modelEgress"]
                .as_object()
                .unwrap()
                .contains_key("reason")
        );
        let third_open = EgressHistory::fold(Some(&second));
        assert_eq!(third_open, refused(40, false));
        // Through a generation with no splice, one that was killed, and one
        // that never ran.
        for record in [
            generation(third_open, false, "stopped"),
            generation(third_open, true, "opened"),
            generation(third_open, true, "prepared"),
        ] {
            assert!(EgressHistory::fold(Some(&record)).refused, "{record}");
        }
        // Either mark alone is enough.
        let mut count_only = counted(generation(history(0, false), true, "stopped"), 40);
        count_only["modelEgress"]["refused"] = serde_json::json!(1);
        assert!(EgressHistory::fold(Some(&count_only)).refused);
        let mut reason_only = counted(generation(history(0, false), true, "stopped"), 40);
        reason_only["modelEgress"]["reason"] = serde_json::json!("runtime_budget_exhausted");
        assert!(EgressHistory::fold(Some(&reason_only)).refused);
        // A count whose `refused` cannot be read is not "none refused".
        let mut unreadable = counted(generation(history(0, false), true, "stopped"), 40);
        unreadable["modelEgress"]["refused"] = serde_json::json!("0");
        assert_eq!(EgressHistory::fold(Some(&unreadable)), refused(0, true));
        // A history that cannot be read still passes a refusal on.
        let mut damaged = exhausted.clone();
        damaged["modelEgressHistory"] = serde_json::json!({"accepted": "x"});
        assert_eq!(EgressHistory::fold(Some(&damaged)), refused(0, true));
        let mut flag_only = generation(history(0, false), true, "stopped");
        flag_only["modelEgressHistory"] = serde_json::json!({"refused": true});
        assert_eq!(EgressHistory::fold(Some(&flag_only)), refused(0, true));
    }

    #[test]
    fn allowance_after_a_refusal_is_zero() {
        // A refusal on a splice that was granted 0 leaves the total below
        // the cap. The attempt is exhausted all the same.
        assert_eq!(
            model_connection_allowance(Some(40), refused(3, false), false),
            0
        );
        assert_eq!(
            model_connection_allowance(Some(40), refused(40, false), false),
            0
        );
        assert_eq!(
            model_connection_allowance(Some(40), history(3, false), false),
            37
        );
    }

    #[test]
    fn exhaustion_is_read_from_the_recorded_reason() {
        let open = counted(generation(history(0, false), true, "stopped"), 40);
        assert!(!model_egress_exhausted(&open));
        let mut exhausted = open.clone();
        exhausted["modelEgress"]["refused"] = serde_json::json!(1);
        exhausted["modelEgress"]["reason"] = serde_json::json!("runtime_budget_exhausted");
        assert!(model_egress_exhausted(&exhausted));
        assert!(!model_egress_exhausted(&Value::Null));
        assert!(!model_egress_exhausted(&generation(
            history(0, false),
            false,
            "stopped"
        )));
    }

    /// The generation after a refusal has no refusal of its own. Its record
    /// reads as exhausted from the first write, before any bridge call.
    #[test]
    fn exhaustion_is_read_from_an_earlier_generations_refusal() {
        for phase in ["prepared", "released", "opened", "stopped"] {
            let later = granted(refused(40, false), Some(0), phase);
            assert!(model_egress_exhausted(&later), "{phase}");
        }
        let mut counted_later = granted(refused(40, false), Some(0), "stopped");
        counted_later["modelEgress"] = serde_json::json!({
            "allowance": 0, "accepted": 0, "refused": 0, "scope": "mission",
        });
        assert!(model_egress_exhausted(&counted_later));
        let no_splice = generation(refused(40, false), false, "opened");
        assert!(model_egress_exhausted(&no_splice));
    }
}
