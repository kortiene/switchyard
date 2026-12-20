//! Host-owned, credential-free transport. Sessions never escape into callers.
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::confined_pi::{ConfinedPiConfig, ConfinedPiSession};
use crate::execution::RuntimeBinding;
use crate::{Error, Result};

pub(crate) struct ConfinedRuntime {
    pub(crate) config: ConfinedPiConfig,
    pub(crate) fixture: String,
    /// `busy-once` is a stop-admission fixture, not a production runtime name.
    allow_test_fixtures: bool,
    /// Digest of `config.runtime` at host open. Session launch must still match it.
    pub(crate) runtime_digest: String,
    pub(crate) sessions: BTreeMap<String, ConfinedPiSession>,
    /// Session ids proven stopped and removed in this owner generation.
    /// A later call must not launch a replacement at the same generation.
    released: BTreeSet<String>,
    /// Pending work, as `(session id, request id)`, that a live bridge was
    /// asked about in this owner generation and had no record of. An entry is
    /// dropped before that request is sent. Not persisted: the next generation
    /// asks its own bridge.
    absent_work: BTreeSet<(String, String)>,
    /// Request ids of stops that Pi cannot hold a record of. Two ways in.
    /// This process admitted the stop and has not tried to send it: the row
    /// did not exist before, so no other process can have sent it either. Or
    /// a live bridge was asked about the stop in this owner generation and
    /// had no record of it. An entry is dropped before an abort for that
    /// request is sent, and is not added again in this process after that.
    /// Not persisted: the next generation asks its own bridge.
    unsent_stops: BTreeSet<String>,
    /// Requests, as `(session id, request id)`, that this process started to
    /// send. Pi may hold such a request even when the call failed or was
    /// abandoned, and may still be working on it. Never dropped.
    sent: BTreeSet<(String, String)>,
    /// The confinement probe asks for Ctrl-C to arrive while the next bridge
    /// is opening. Taken by that open.
    #[cfg(feature = "test-fixtures")]
    interrupt_next_open: bool,
    /// The confinement probe runs this just before the next abort frame is
    /// sent, to queue an abort and an inspect on one bridge. Taken by that
    /// send.
    #[cfg(feature = "test-fixtures")]
    pub(crate) before_next_abort: Option<Box<dyn FnOnce() + Send>>,
    /// The confinement probe asks for Ctrl-C to arrive at one of the points
    /// in [`CtrlCPoint`], which no signal can be timed into. Taken there.
    #[cfg(feature = "test-fixtures")]
    interrupt_at: Option<CtrlCPoint>,
    /// The confinement probe lets this much bridge time pass just before the
    /// next work-bearing send is measured: the time the history check and
    /// the lookups before a send can take. Taken by that measurement.
    #[cfg(feature = "test-fixtures")]
    time_before_next_work: Option<std::time::Duration>,
    /// The confinement probe asks for the inspect after the next open, the
    /// one about the previous generation's turn, to name a request id no
    /// host frame can carry. The bridge refuses to send that frame, so the
    /// inspect fails for a reason of its own. Taken by that inspect.
    #[cfg(feature = "test-fixtures")]
    oversize_turn_inspect: bool,
}

/// Where the confinement probe can make Ctrl-C arrive inside this host.
#[cfg(feature = "test-fixtures")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CtrlCPoint {
    /// The bridge has opened and is in the session map. The inspect that
    /// asks it about the previous generation's turn has not been sent.
    AfterOpen,
    /// The settle has stopped and proved the bridge and made its last
    /// check. The verification fact has not reached its admission boundary.
    BeforeSettleFact,
    /// The history check of a dispatch has returned. Its result has not
    /// been classified.
    AfterHistoryCheck,
}

impl ConfinedRuntime {
    pub(crate) fn new(config: ConfinedPiConfig, fixture: &str) -> Result<Self> {
        Self::build(config, fixture, cfg!(test))
    }

    /// Accepts the production fixtures plus `busy-once`. In-crate tests compile
    /// this with `cfg(test)`. The confinement probe enables `test-fixtures`
    /// instead, because that crate builds this library without `cfg(test)`.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub(crate) fn new_for_harness(config: ConfinedPiConfig, fixture: &str) -> Result<Self> {
        Self::build(config, fixture, true)
    }

    fn build(config: ConfinedPiConfig, fixture: &str, test_fixtures: bool) -> Result<Self> {
        if !host_fixture_allowed(fixture, test_fixtures) {
            return Err(Error::guard("unsupported credential-free Host fixture"));
        }
        let runtime_digest = super::confined_pi::runtime_digest(&config.runtime)?;
        Ok(Self {
            config,
            fixture: fixture.into(),
            allow_test_fixtures: test_fixtures,
            runtime_digest,
            sessions: BTreeMap::new(),
            released: BTreeSet::new(),
            absent_work: BTreeSet::new(),
            unsent_stops: BTreeSet::new(),
            sent: BTreeSet::new(),
            #[cfg(feature = "test-fixtures")]
            interrupt_next_open: false,
            #[cfg(feature = "test-fixtures")]
            before_next_abort: None,
            #[cfg(feature = "test-fixtures")]
            interrupt_at: None,
            #[cfg(feature = "test-fixtures")]
            time_before_next_work: None,
            #[cfg(feature = "test-fixtures")]
            oversize_turn_inspect: false,
        })
    }

    pub(crate) fn allow_test_fixtures(&self) -> bool {
        self.allow_test_fixtures
    }

    /// `true` for the composed S3 acceptance replay.
    ///
    /// That fixture answers from a faux provider. With an endpoint, its model
    /// socket carries one connection per generation, from the acceptance
    /// probe, and the accepted scenario needs that connection in the
    /// generation reopened after SIGKILL too. A mission allowance is 0 there,
    /// so this fixture keeps #229's per-generation allowance. Every other
    /// fixture gets the mission allowance. The CLI never opens this fixture
    /// with an endpoint: an endpoint selects `product`, and the fixture
    /// override is refused next to one.
    pub(crate) fn conformance_egress(&self) -> bool {
        self.fixture == "s3-acceptance"
    }

    pub(crate) fn open_bindings(&self) -> Vec<RuntimeBinding> {
        self.sessions
            .values()
            .map(|session| session.binding().clone())
            .collect()
    }

    pub(crate) fn is_released(&self, session_id: &str) -> bool {
        self.released.contains(session_id)
    }

    pub(crate) fn mark_released(&mut self, session_id: &str) {
        self.released.insert(session_id.to_string());
    }

    /// Pi cannot hold a record of this stop: this process admitted it and
    /// has sent nothing for it, or a live bridge was just asked and had none.
    ///
    /// Does nothing once this process started to send an abort for the stop.
    /// Pi may commit that abort after it answered "no record", so the stop
    /// stays pending for an owner that sent nothing.
    pub(crate) fn note_stop_unsent(&mut self, request_id: &str) {
        if self.sent.iter().any(|(_, sent)| sent == request_id) {
            return;
        }
        self.unsent_stops.insert(request_id.to_string());
    }

    /// An abort for this stop is about to be sent. Pi may accept it even when
    /// the call fails, so "never sent" stops holding here.
    pub(crate) fn forget_stop_unsent(&mut self, request_id: &str) {
        self.unsent_stops.remove(request_id);
    }

    /// Pi cannot hold a record of this stop. See [`Self::note_stop_unsent`].
    /// Only such a stop may be acknowledged with the host marker.
    pub(crate) fn stop_never_sent(&self, request_id: &str) -> bool {
        self.unsent_stops.contains(request_id)
    }

    #[cfg(feature = "test-fixtures")]
    pub(crate) fn interrupt_next_open(&mut self) {
        self.interrupt_next_open = true;
    }

    #[cfg(feature = "test-fixtures")]
    pub(crate) fn take_interrupt_next_open(&mut self) -> bool {
        std::mem::take(&mut self.interrupt_next_open)
    }

    #[cfg(feature = "test-fixtures")]
    pub(crate) fn interrupt_at(&mut self, point: CtrlCPoint) {
        self.interrupt_at = Some(point);
    }

    /// `true` once, at the point the probe asked for.
    #[cfg(feature = "test-fixtures")]
    pub(crate) fn take_interrupt_at(&mut self, point: CtrlCPoint) -> bool {
        if self.interrupt_at == Some(point) {
            self.interrupt_at = None;
            return true;
        }
        false
    }

    #[cfg(feature = "test-fixtures")]
    pub(crate) fn pass_time_before_next_work(&mut self, step: std::time::Duration) {
        self.time_before_next_work = Some(step);
    }

    #[cfg(feature = "test-fixtures")]
    pub(crate) fn take_time_before_next_work(&mut self) -> Option<std::time::Duration> {
        self.time_before_next_work.take()
    }

    #[cfg(feature = "test-fixtures")]
    pub(crate) fn oversize_turn_inspect(&mut self) {
        self.oversize_turn_inspect = true;
    }

    /// A request id one byte longer than a host frame, once, when the probe
    /// asked for it.
    #[cfg(feature = "test-fixtures")]
    pub(crate) fn take_oversized_turn_inspect_id(&mut self) -> Option<String> {
        std::mem::take(&mut self.oversize_turn_inspect)
            .then(|| "r".repeat(super::pi_bridge::max_frame() + 1))
    }

    /// A send of this request is about to start on this session.
    pub(crate) fn note_send_began(&mut self, session_id: &str, request_id: &str) {
        self.sent
            .insert((session_id.to_string(), request_id.to_string()));
    }

    /// This process started to send this request on this session. Pi may
    /// still be working on it, so "no record yet" is not "never will have".
    pub(crate) fn send_began(&self, session_id: &str, request_id: &str) -> bool {
        self.sent
            .contains(&(session_id.to_string(), request_id.to_string()))
    }

    /// Pi was asked while the bridge was live and has no record of this request.
    pub(crate) fn note_work_absent(&mut self, session_id: &str, request_id: &str) {
        self.absent_work
            .insert((session_id.to_string(), request_id.to_string()));
    }

    /// A send of this request is about to start. Pi may accept it even when
    /// the call fails, so an earlier absence no longer holds.
    pub(crate) fn forget_work_absent(&mut self, session_id: &str, request_id: &str) {
        self.absent_work
            .remove(&(session_id.to_string(), request_id.to_string()));
    }

    /// Pi had no record of this request when last asked, and nothing was sent since.
    pub(crate) fn work_observed_absent(&self, session_id: &str, request_id: &str) -> bool {
        self.absent_work
            .contains(&(session_id.to_string(), request_id.to_string()))
    }

    pub(crate) fn configuration(&self) -> Value {
        json!({"adapter":"pi-confined-v1", "credentials":"none",
            "network":super::confined_pi::egress_network(&self.config),
            "fixture":self.fixture, "root":self.config.root, "runtime":self.config.runtime,
            "runtimeRoot":self.runtime_digest, "cgroupRoot":self.config.cgroup_root,
            "node":self.config.node, "bubblewrap":self.config.bubblewrap,
            "launcher":self.config.launcher, "policy":self.config.policy,
            "fingerprint":super::pi_bridge::adapter_fingerprint()})
    }
}

pub(crate) fn production_host_fixture(fixture: &str) -> bool {
    matches!(
        fixture,
        "answer"
            | "file-write"
            | "process-fast"
            | "process-hold"
            | "process-cancel"
            | "tools"
            | "s3-acceptance"
            | "product"
            | "ignore-abort"
    )
}

fn host_fixture_allowed(fixture: &str, test_fixtures: bool) -> bool {
    production_host_fixture(fixture)
        || (test_fixtures && crate::execution::is_busy_once_fixture(fixture))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A stop admitted on Ctrl-C counts as never sent until an abort for it
    /// is about to be sent. No other stop is ever in that state.
    #[test]
    fn confined_pi_stop_admitted_on_ctrl_c_is_never_sent_until_a_send_begins() {
        let path = || PathBuf::from("/uninstalled-conformance-fixture");
        let tmp = tempfile::tempdir().unwrap();
        let runtime = super::super::confined_pi::fixture_runtime(tmp.path(), "inert");
        let config = ConfinedPiConfig {
            root: path(),
            cgroup_root: path(),
            runtime,
            node: path(),
            bubblewrap: path(),
            launcher: path(),
            policy: path(),
            model_endpoint: None,
        };
        let mut runtime = ConfinedRuntime::new(config, "product").unwrap();
        assert!(!runtime.stop_never_sent("attempt:cancel"));
        runtime.note_stop_unsent("attempt:cancel");
        assert!(runtime.stop_never_sent("attempt:cancel"));
        assert!(!runtime.stop_never_sent("attempt:pause"));
        runtime.forget_stop_unsent("attempt:pause");
        assert!(runtime.stop_never_sent("attempt:cancel"));
        runtime.forget_stop_unsent("attempt:cancel");
        assert!(!runtime.stop_never_sent("attempt:cancel"));
        // A live bridge that had no record of a stop puts it back.
        runtime.note_stop_unsent("attempt:pause");
        assert!(runtime.stop_never_sent("attempt:pause"));
        // Not once an abort for it began in this process. Pi answers an
        // inspect from a snapshot taken before a concurrent abort commits,
        // so "no record" right after a send is not "never will have". That
        // answer used to put the stop back, and the host then wrote
        // `delivered: false` for an abort Pi held.
        runtime.forget_stop_unsent("attempt:cancel");
        runtime.note_send_began("session", "attempt:cancel");
        runtime.note_stop_unsent("attempt:cancel");
        assert!(!runtime.stop_never_sent("attempt:cancel"));
    }

    /// A request this process started to send stays "sent" for the rest of
    /// the owner generation, on that session only.
    #[test]
    fn confined_pi_a_send_that_began_is_remembered_for_the_generation() {
        let path = || PathBuf::from("/uninstalled-conformance-fixture");
        let tmp = tempfile::tempdir().unwrap();
        let runtime = super::super::confined_pi::fixture_runtime(tmp.path(), "inert");
        let config = ConfinedPiConfig {
            root: path(),
            cgroup_root: path(),
            runtime,
            node: path(),
            bubblewrap: path(),
            launcher: path(),
            policy: path(),
            model_endpoint: None,
        };
        let mut runtime = ConfinedRuntime::new(config, "product").unwrap();
        assert!(!runtime.send_began("session", "attempt:continue"));
        runtime.note_send_began("session", "attempt:continue");
        assert!(runtime.send_began("session", "attempt:continue"));
        assert!(!runtime.send_began("other-session", "attempt:continue"));
        assert!(!runtime.send_began("session", "attempt:steer"));
        // Being observed absent later does not undo the send.
        runtime.note_work_absent("session", "attempt:continue");
        runtime.forget_work_absent("session", "attempt:continue");
        assert!(runtime.send_began("session", "attempt:continue"));
    }

    #[test]
    fn confined_pi_host_acceptance_fixture_is_explicit_inert_and_credential_free() {
        let path = || PathBuf::from("/uninstalled-conformance-fixture");
        let tmp = tempfile::tempdir().unwrap();
        let runtime = super::super::confined_pi::fixture_runtime(tmp.path(), "inert");
        let config = ConfinedPiConfig {
            root: path(),
            cgroup_root: path(),
            runtime,
            node: path(),
            bubblewrap: path(),
            launcher: path(),
            policy: path(),
            model_endpoint: None,
        };
        assert!(production_host_fixture("product"));
        assert!(!production_host_fixture("busy-once"));
        assert!(host_fixture_allowed("busy-once", true));
        assert!(!host_fixture_allowed("busy-once", false));
        assert!(!production_host_fixture("slow-stream"));
        assert!(host_fixture_allowed("slow-stream", true));
        assert!(!host_fixture_allowed("slow-stream", false));
        assert!(!production_host_fixture("write-then-hold"));
        assert!(host_fixture_allowed("write-then-hold", true));
        assert!(!host_fixture_allowed("write-then-hold", false));
        for fixture in ["s3-acceptance", "busy-once"] {
            let runtime = if fixture == "busy-once" {
                ConfinedRuntime::new_for_harness(config.clone(), fixture).unwrap()
            } else {
                ConfinedRuntime::new(config.clone(), fixture).unwrap()
            };
            // Only the composed replay keeps the per-generation allowance.
            assert_eq!(runtime.conformance_egress(), fixture == "s3-acceptance");
            assert!(runtime.sessions.is_empty());
            assert!(runtime.config.model_endpoint.is_none());
            let saved = runtime.configuration();
            assert_eq!(saved["fixture"], fixture);
            assert_eq!(saved["credentials"], "none");
            assert_eq!(saved["network"], "denied");
            assert_eq!(
                saved["runtime"].as_str(),
                Some(config.runtime.to_str().unwrap())
            );
            assert!(
                saved["runtimeRoot"]
                    .as_str()
                    .is_some_and(|digest| digest.starts_with("sha256:")),
                "{saved}"
            );
        }
        for mission in [
            "product",
            "answer",
            "tools",
            "file-write",
            "process-fast",
            "process-hold",
            "process-cancel",
            "ignore-abort",
        ] {
            let runtime = ConfinedRuntime::new(config.clone(), mission).unwrap();
            assert!(!runtime.conformance_egress(), "{mission}");
        }
        for harness in ["slow-stream", "write-then-hold"] {
            let runtime = ConfinedRuntime::new_for_harness(config.clone(), harness).unwrap();
            assert!(!runtime.conformance_egress(), "{harness}");
        }
        for forbidden in ["live", "https://model.example/v1", "../repo/extension"] {
            assert!(ConfinedRuntime::new(config.clone(), forbidden).is_err());
        }
    }
}
