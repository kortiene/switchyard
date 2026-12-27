use super::*;

#[allow(dead_code)]
pub(super) enum VerifierLaunch {
    /// No verdict. `detail` is `toolchain_unavailable` or `dependencies_unavailable`.
    Unavailable {
        detail: Option<String>,
    },
    Ran(VerifierRun),
}

pub(super) struct VerifierRun {
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub stdout: String,
    pub stderr: String,
    pub stdout_sha256: String,
    pub stderr_sha256: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub timed_out: bool,
    pub toolchain_identity: Option<String>,
    pub signaled: bool,
    pub oom_killed: bool,
    pub limit_killed: bool,
    pub result_unreadable: bool,
    pub script_status_missing: bool,
    /// Allowlisted `/etc` paths that existed on the host before the sandbox spawn.
    pub etc_binds: Vec<String>,
    /// Sandbox path `cc` could not resolve. The profile is not widened to cover it.
    pub linker_missing: Option<String>,
    /// `prlimit --cpu` seconds. At least twice the deadline window unless a test overrides it.
    pub cpu_backstop_seconds: u64,
}

impl Host {
    pub(super) fn reconcile_linux_mode(
        &mut self,
        mission_id: &str,
        settle_verifier: bool,
    ) -> Result<()> {
        self.hold_unknown_execution_kinds(mission_id)?;
        #[cfg(all(feature = "linux-execution", target_os = "linux"))]
        if self.linux.is_some() {
            return self.reconcile_linux_os(mission_id, settle_verifier);
        }
        let _ = settle_verifier;
        self.note_unproven_linux(mission_id)
    }

    /// Unknown `kind` values are quarantined and never settled or skipped.
    fn hold_unknown_execution_kinds(&mut self, mission_id: &str) -> Result<()> {
        use crate::persistence::linux_execution::{
            ExecutionKind, blocking_linux_state, execution_kind,
        };
        let effects = self.store.linux_mission_effects(mission_id)?;
        for (id, effect) in effects {
            if !blocking_linux_state(&effect.state) {
                continue;
            }
            if execution_kind(&effect.request_json) == ExecutionKind::Unknown
                && effect.state != "uncertain"
            {
                self.store.quarantine_linux(&id)?;
            }
        }
        Ok(())
    }

    pub(super) fn run_host_verifier(
        &mut self,
        mission: &crate::domain::MissionRecord,
        tree: &std::path::Path,
        verifier: &serde_json::Value,
    ) -> Result<VerifierLaunch> {
        #[cfg(all(feature = "linux-execution", target_os = "linux"))]
        if self.linux.is_some() {
            return self.run_host_verifier_os(mission, tree, verifier);
        }
        let _ = (mission, tree, verifier);
        Ok(VerifierLaunch::Unavailable { detail: None })
    }

    pub(super) fn terminate_linux_writers(&mut self, mission_id: &str) -> Result<()> {
        #[cfg(all(feature = "linux-execution", target_os = "linux"))]
        {
            self.terminate_linux_writers_os(mission_id)?;
        }
        let _ = mission_id;
        Ok(())
    }

    fn note_unproven_linux(&mut self, mission_id: &str) -> Result<()> {
        if !self.store.linux_execution_blocked(mission_id)? {
            return Ok(());
        }
        let mission = self.store.load_mission(mission_id)?;
        self.flag_linux_attention(&mission)
    }

    fn flag_linux_attention(&mut self, mission: &crate::domain::MissionRecord) -> Result<()> {
        let preserving_stop = self.runtime.linux_ledger().preserves_admitted_stop
            && matches!(mission.phase, Phase::Pausing | Phase::Cancelling);
        if !mission.phase.is_terminal() && !preserving_stop {
            self.uncertainty(mission, crate::domain::AttentionReason::ExecutionUncertain)?;
        }
        Ok(())
    }

    /// Mission-wide Linux quiescence for a supersession. Settled and already
    /// superseded effects are not killed again. Every other Linux effect,
    /// including the one being superseded, is re-proven empty. A default build
    /// cannot do that and refuses.
    ///
    /// Re-killing a sibling is not a cross-host kill. [`crate::execution::OwnerLock`]
    /// holds an exclusive `flock` on `{db}.owner.lock` for this Host's whole
    /// lifetime (`execution/owner.rs`). `Host::open` fails with
    /// `second_active_owner` while that lock is held, so no other live process
    /// can own a supervisor for this ledger. `mission_supervisor_live` still
    /// refuses when *this* Host has the supervisor in memory. A sibling left
    /// `entered` or `running` in the ledger belongs to a dead owner; proving
    /// that leaf empty is the quiescence check.
    pub(super) fn fresh_linux_quiescence(
        &self,
        mission_id: &str,
        target_is_linux: bool,
        target_id: &str,
    ) -> Result<Value> {
        let effects = self.store.linux_mission_effects(mission_id)?;
        let mut pending = Vec::new();
        for (id, effect) in effects {
            let settled = matches!(effect.state.as_str(), "completed" | "not_applied");
            let already = self.store.operation_superseded(&id)?;
            let target = target_is_linux && id == target_id;
            if target || (!settled && !already) {
                pending.push((id, effect));
            }
        }
        if pending.is_empty() {
            return Ok(json!({
                "source": "synchronous_in_process_no_workers",
                "exclusiveHost": true,
                "worktreeMutatedBySimulatedEffect": false,
                "linux": []
            }));
        }
        self.prove_pending_linux(mission_id, target_is_linux, &pending)
    }

    pub(super) fn linux_supervisor_blocks(&self, mission_id: &str) -> Result<()> {
        #[cfg(all(feature = "linux-execution", target_os = "linux"))]
        if self.linux.is_some() && self.mission_supervisor_live(mission_id)? {
            return Err(Error::guard(
                "linux supersession refused: this host still has a live supervisor for the mission",
            ));
        }
        let _ = mission_id;
        Ok(())
    }

    fn prove_pending_linux(
        &self,
        mission_id: &str,
        target_is_linux: bool,
        pending: &[(
            String,
            crate::persistence::linux_execution::LinuxEffectRecord,
        )],
    ) -> Result<Value> {
        #[cfg(all(feature = "linux-execution", target_os = "linux"))]
        if self.linux.is_some() {
            return self.prove_effects_for_supersede(mission_id, pending);
        }
        let _ = mission_id;
        if !target_is_linux {
            let ids = pending
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(Error::guard(format!(
                "simulated supersession refused: unsettled linux effect {ids} must be settled or re-proven empty, and this default build cannot prove that cgroup; the simulated effect stays blocked"
            )));
        }
        Err(Error::guard(LINUX_SUPERSEDE_GUIDANCE))
    }
}

pub(super) const LINUX_SUPERSEDE_GUIDANCE: &str = "linux supersession requires the delegated cgroup backend to prove fresh quiescence; the default FakeRuntime build and mission supersede-execution cannot supply that proof, so the linux effect stays uncertain and blocked";

#[cfg(all(feature = "linux-execution", target_os = "linux"))]
mod os {
    use super::*;
    use crate::linux_execution::cgroup::{self, CgroupIdentity, Quiescence};
    use crate::linux_execution::{
        LinuxExecutionConfig, LinuxExecutionOutcome, LinuxExecutionRequest, LinuxOperation,
        MAX_DEADLINE_MS,
    };
    use crate::persistence::linux_execution::{StoredCgroup, quiescence_document};
    use crate::{ExecutionResolutionDecision, ExecutionResolutionRequest};
    use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::fd::OwnedFd;
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::mpsc::{self, Receiver};
    use std::time::Duration;

    pub(in crate::service) struct LinuxSession {
        config: LinuxExecutionConfig,
        active: std::collections::BTreeMap<String, ActiveExec>,
        /// Writers the confined stop path took off `active` itself, still
        /// supervised, and has not settled yet, each with what the stop kept
        /// of it. Nothing else is entered here. A writer that left `active`
        /// any other way has an outcome this process does not know, and a
        /// stop never writes it a receipt.
        ///
        /// An entry leads to a receipt once the writer's leaf is proved
        /// empty, and `stopped_writer_receipt` decides which. After the pass
        /// that took the writer, two cases still reach it. The second proof
        /// of the same pass succeeds. Or the pass returned an error before
        /// the row was settled, and the next stop in this process runs with
        /// no reconcile in between. A pass whose second proof is unproven
        /// too quarantines the row on the spot, and so does a reconcile that
        /// reaches the row first. No later pass writes a receipt for a
        /// quarantined row.
        #[cfg(feature = "pi-contract")]
        stopping: std::collections::BTreeMap<String, TakenWriter>,
    }

    /// What a mission stop or a `process.cancel` keeps of a writer it took off
    /// the supervisor: the scratch directory its supervisor writes
    /// `result.json` into, and the leaf it ran in.
    struct TakenWriter {
        scratch: PathBuf,
        cgroup: CgroupIdentity,
    }

    struct ActiveExec {
        child: Child,
        stdin: Option<ChildStdin>,
        lines: Receiver<String>,
        pidfd: OwnedFd,
        scratch: PathBuf,
        cgroup: CgroupIdentity,
    }

    impl Drop for ActiveExec {
        fn drop(&mut self) {
            // EOF makes the supervisor reap the launcher before it proves the
            // leaf empty. Proving first would accept `populated 0` while the
            // launcher can still join.
            self.stdin.take();
            let started = std::time::Instant::now();
            loop {
                match self.child.try_wait() {
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) if started.elapsed() > Duration::from_secs(2) => {
                        // The pidfd was opened before the pid could be recycled.
                        let _ = pidfd_send_signal(&self.pidfd, Signal::KILL);
                        let _ = self.child.try_wait();
                        break;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
            let _ = cgroup::kill_and_prove(&self.cgroup, Duration::from_secs(2));
        }
    }

    fn cancelled_writer_receipt(id: &str, payload_hash: &str) -> serde_json::Value {
        json!({
            "operationId": id,
            "payloadHash": payload_hash,
            "simulated": false,
            "backend": crate::linux_execution::BUBBLEWRAP_BACKEND,
            "disposition": "cancelled",
            "result": {"disposition": "cancelled"},
        })
    }

    /// The receipt of a writer that a mission stop or a `process.cancel`
    /// took, decided from what its supervisor left. The caller has killed the
    /// writer and proved its leaf empty before it asks.
    ///
    /// A readable `result.json` gives the captured receipt, built as
    /// `poll_active` builds it: the writer's own account of how it ended,
    /// which is `cancelled` when the stop is what ended it. `cancelled` is
    /// written here only when there is no readable result, which is a
    /// missing file and a file that does not parse. The helper writes the
    /// file in place, so one it had not finished writing does not parse.
    ///
    /// The flag says the receipt is the captured one.
    fn stopped_writer_receipt(
        id: &str,
        payload_hash: &str,
        taken: &TakenWriter,
    ) -> (serde_json::Value, bool) {
        let left = fs::read_to_string(taken.scratch.join("result.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
        match left {
            Some(result) => (
                captured_receipt(id, payload_hash, &result, &taken.cgroup),
                true,
            ),
            None => (cancelled_writer_receipt(id, payload_hash), false),
        }
    }

    impl LinuxSession {
        fn new(config: LinuxExecutionConfig) -> Self {
            Self {
                config,
                active: std::collections::BTreeMap::new(),
                #[cfg(feature = "pi-contract")]
                stopping: std::collections::BTreeMap::new(),
            }
        }
    }

    impl Host {
        pub fn enable_linux_execution(&mut self, config: LinuxExecutionConfig) -> Result<()> {
            if !self.runtime.linux_ledger().admits_effects {
                return Err(Error::guard(
                    "linux execution requires an adapter that admits Linux effects",
                ));
            }
            require_bwrap(&config.bubblewrap)?;
            if !config.helper.is_file() {
                return Err(Error::guard(
                    "linux execution helper is missing; refusing an unconfined fallback",
                ));
            }
            let root = cgroup::validate_delegation(&config.cgroup_root)?;
            let mut config = config;
            config.cgroup_root = root;
            self.linux = Some(LinuxSession::new(config));
            Ok(())
        }

        #[cfg(feature = "pi-contract")]
        pub(in crate::service) fn linux_operation_live(&self, id: &str) -> bool {
            self.linux
                .as_ref()
                .is_some_and(|s| s.active.contains_key(id))
        }

        /// Every blocking row is a writer this generation still supervises.
        /// An uncertain or unsupervised row makes this false.
        #[cfg(feature = "pi-contract")]
        pub(in crate::service) fn confined_supervised_writers_only(
            &self,
            mission_id: &str,
        ) -> Result<bool> {
            let views = self.store.linux_views(mission_id)?;
            let blocking: Vec<_> = views
                .iter()
                .filter(|view| {
                    !view.superseded
                        && matches!(
                            view.state.as_str(),
                            "prepared" | "entered" | "running" | "uncertain"
                        )
                })
                .collect();
            if blocking.is_empty() {
                return Ok(false);
            }
            Ok(blocking.iter().all(|view| {
                view.method == "exec_start"
                    && view.entered
                    && matches!(view.state.as_str(), "entered" | "running")
                    && view.started_generation == self.generation()
                    && self.linux_operation_live(&view.operation_id)
            }))
        }

        pub fn execute_linux_operation(
            &mut self,
            request: &LinuxExecutionRequest,
        ) -> Result<LinuxExecutionOutcome> {
            self.accept_runtime_binding(&request.binding, &request.binding.mission_id)?;
            let id = request.operation_id()?;
            let hash = request.payload_hash()?;
            if let Some(existing) = self.store.linux_effect(&id)? {
                return self.replay_linux(request, existing);
            }
            request.validate()?;
            self.authorize_new(request)?;
            if let Err(error) = self.launch_linux(request) {
                return Err(self.fail_linux(request, error));
            }
            let effect = self.store.linux_effect(&id)?.ok_or(Error::NotFound)?;
            Ok(outcome(&id, &hash, &effect))
        }

        pub fn resolve_linux_execution(
            &mut self,
            request: &ExecutionResolutionRequest,
        ) -> Result<serde_json::Value> {
            self.accept_runtime_binding(&request.binding, &request.binding.mission_id)?;
            if self.linux.is_none() {
                return Err(Error::guard(
                    "linux resolution requires the delegated cgroup backend to be enabled",
                ));
            }
            for (value, limit) in [
                (&request.command_id, 1024usize),
                (&request.actor, 1024),
                (&request.rationale, 8192),
            ] {
                if value.trim().is_empty() || value.len() > limit {
                    return Err(Error::guard(
                        "resolution requires bounded nonempty command ID, actor and rationale",
                    ));
                }
            }
            if let Some(audit) = self.store.replay_linux_resolution(request)? {
                return Ok(audit);
            }
            let mission = self.store.load_mission(&request.binding.mission_id)?;
            if mission.phase.is_terminal() {
                return Err(Error::TerminalImmutable {
                    phase: mission.phase.to_string(),
                });
            }
            if request.expected_revision != mission.revision {
                return Err(Error::StaleRevision {
                    expected: request.expected_revision,
                    actual: mission.revision,
                });
            }
            if mission.phase != Phase::NeedsAttention {
                return Err(Error::guard(
                    "inspect and reconcile the mission into needs_attention before resolving an effect",
                ));
            }
            let effect = self
                .store
                .linux_effect(&request.operation_id)?
                .ok_or(Error::NotFound)?;
            if effect.mission_id != request.binding.mission_id
                || effect.attempt_id != request.binding.attempt_id
                || effect.session_id != request.binding.session_id
            {
                return Err(Error::BindingMismatch {
                    detail: "resolution does not match effect ownership".into(),
                });
            }
            if effect.payload_hash != request.payload_hash {
                return Err(Error::OperationConflict {
                    operation_id: request.operation_id.clone(),
                });
            }
            if self
                .store
                .linux_resolution_for(&request.operation_id)?
                .is_some()
                || self
                    .store
                    .execution_resolution_for(&request.operation_id)?
                    .is_some()
            {
                return Err(Error::guard(
                    "effect already has an immutable operator decision; replay its command ID",
                ));
            }
            if self
                .linux
                .as_ref()
                .is_some_and(|session| session.active.contains_key(&request.operation_id))
            {
                return Err(Error::guard(
                    "linux effect still has a live supervisor; cancel it and prove the cgroup is empty first",
                ));
            }
            let quiescence = self.inspect_effect(&effect, false)?;
            let proven = quiescence
                .get("proven")
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            let receipt = effect
                .receipt_json
                .as_ref()
                .and_then(|text| serde_json::from_str(text).ok());
            let no_entry =
                effect.released_at.is_none() && effect.entered_at.is_none() && receipt.is_none();
            match request.decision {
                ExecutionResolutionDecision::NotApplied if no_entry && proven => {}
                ExecutionResolutionDecision::Completed
                    if receipt.is_some()
                        && proven
                        && receipt.as_ref().is_some_and(|value: &serde_json::Value| {
                            value.get("operationId").and_then(serde_json::Value::as_str)
                                == Some(request.operation_id.as_str())
                                && value.get("payloadHash").and_then(serde_json::Value::as_str)
                                    == Some(request.payload_hash.as_str())
                        }) => {}
                ExecutionResolutionDecision::Abandon
                    if proven && !(no_entry || receipt.is_some()) => {}
                ExecutionResolutionDecision::Abandon
                    if proven && effect.entered_at.is_some() && receipt.is_none() => {}
                ExecutionResolutionDecision::Abandon if no_entry && proven => {
                    return Err(Error::guard(
                        "Host-observed evidence shows the effect was not applied; resolve that outcome instead of abandoning it",
                    ));
                }
                ExecutionResolutionDecision::Abandon if receipt.is_some() && proven => {
                    return Err(Error::guard(
                        "Host-observed evidence is available; resolve the proven outcome instead of abandoning it",
                    ));
                }
                _ => {
                    return Err(Error::guard(
                        "matching durable linux evidence is unavailable or the cgroup is not quiescent; outcome remains uncertain",
                    ));
                }
            }
            self.store
                .resolve_linux(request, receipt.as_ref(), &quiescence)
        }

        fn settle_supervised_effect(
            &mut self,
            id: &str,
            effect: &crate::persistence::linux_execution::LinuxEffectRecord,
            proof: &Value,
        ) -> Result<bool> {
            #[cfg(feature = "pi-contract")]
            {
                self.reconcile_confined_effect(id, effect, proof)
            }
            #[cfg(not(feature = "pi-contract"))]
            {
                // Unreachable today. Only Confined supervises live effects, and
                // that variant exists only with pi-contract.
                let _ = (id, effect, proof);
                Err(Error::guard(
                    "linux ledger profile requires a confined session",
                ))
            }
        }

        pub(super) fn reconcile_linux_os(
            &mut self,
            mission_id: &str,
            settle_verifier: bool,
        ) -> Result<()> {
            let views = self.store.linux_views(mission_id)?;
            for view in &views {
                if self.runtime.linux_ledger().supervises_live_effects {
                    self.poll_active(&view.operation_id)?;
                }
            }
            for view in views {
                if !blocking(&view.state) {
                    continue;
                }
                if self
                    .linux
                    .as_ref()
                    .is_some_and(|session| session.active.contains_key(&view.operation_id))
                {
                    continue;
                }
                let Some(effect) = self.store.linux_effect(&view.operation_id)? else {
                    continue;
                };
                // `poll_active` may have completed this row from the snapshot
                // taken above. Completing it again is not a new effect.
                if matches!(effect.state.as_str(), "completed" | "not_applied") {
                    continue;
                }
                match crate::persistence::linux_execution::execution_kind(&effect.request_json) {
                    crate::persistence::linux_execution::ExecutionKind::Unknown => {
                        if effect.state != "uncertain" {
                            self.store.quarantine_linux(&view.operation_id)?;
                        }
                        continue;
                    }
                    crate::persistence::linux_execution::ExecutionKind::Verifier => {
                        reconcile_verifier_effect(
                            self,
                            &view.operation_id,
                            &effect,
                            settle_verifier,
                        )?;
                        continue;
                    }
                    crate::persistence::linux_execution::ExecutionKind::Writer => {}
                }
                if let Ok(quiescence) = self.prove_unsupervised_writer(&effect) {
                    self.store
                        .save_linux_quiescence(&view.operation_id, &quiescence)?;
                    if self.runtime.linux_ledger().supervises_live_effects
                        && self.settle_supervised_effect(
                            &view.operation_id,
                            &effect,
                            &quiescence,
                        )?
                    {
                        continue;
                    }
                }
                if orphaned_without_receipt(&effect) {
                    self.store.quarantine_linux(&view.operation_id)?;
                }
            }
            let unsettled = self.store.linux_views(mission_id)?;
            let abandoned = unsettled.iter().any(|v| {
                blocking(&v.state)
                    && !v.superseded
                    && !self
                        .linux
                        .as_ref()
                        .is_some_and(|s| s.active.contains_key(&v.operation_id))
            });
            if self.store.linux_execution_blocked(mission_id)?
                && (!self.runtime.linux_ledger().supervises_live_effects || abandoned)
            {
                let mission = self.store.load_mission(mission_id)?;
                self.flag_linux_attention(&mission)?;
            }
            Ok(())
        }

        /// Stop every writer of this mission the supervisor holds.
        ///
        /// Each writer is polled first. One whose supervisor had already
        /// exited or announced its result is not taken: with a readable
        /// result it keeps the receipt the poll captured, and without one it
        /// is left to `settle_unsupervised_writer`, which quarantines it with
        /// no receipt. Only a writer still supervised at that poll is taken
        /// and killed.
        ///
        /// The receipt of a writer the stop took is decided after the kill
        /// and the proof, from the result its supervisor left
        /// (`stopped_writer_receipt`). So a writer that had written its
        /// result and not announced it yet, and one that finishes between
        /// the poll and the kill, get the receipt of that result. A writer
        /// the stop ended gets its supervisor's own `cancelled` result, and
        /// the bare `cancelled` receipt when the supervisor left none.
        ///
        /// What is left open:
        ///
        /// - The result is read once. Dropping the supervisor entry closes
        ///   its stdin, waits two seconds for it to exit and then kills it. A
        ///   supervisor killed there before it finished writing leaves no
        ///   readable result, and the writer is recorded as `cancelled`
        ///   whatever its workload had done.
        /// - A stop can kill the launcher after its workload ended and before
        ///   Bubblewrap reported that end. The supervisor then writes
        ///   `cancelled` with no exit code. An end that Bubblewrap did report
        ///   keeps its own result, however late the supervisor looks.
        #[cfg(feature = "pi-contract")]
        pub(in crate::service) fn stop_confined_linux_writers(
            &mut self,
            mission_id: &str,
        ) -> Result<()> {
            let ids: Vec<String> = self
                .linux
                .as_ref()
                .map(|s| s.active.keys().cloned().collect())
                .unwrap_or_default();
            for id in ids {
                let effect = self.store.linux_effect(&id)?.ok_or(Error::NotFound)?;
                if effect.mission_id != mission_id {
                    continue;
                }
                if effect.started_generation != self.generation() {
                    return Err(Error::guard("stale supervised process"));
                }
                self.poll_active(&id)?;
                let session = self.linux.as_mut().expect("active Linux session");
                let Some(taken) = session.active.remove(&id) else {
                    // It had finished. The stop did not take it.
                    continue;
                };
                // Until its receipt is written this writer is one the stop
                // path took, which is what a retry in this process reads. The
                // entry keeps where its supervisor leaves the result.
                session.stopping.insert(
                    id.clone(),
                    TakenWriter {
                        scratch: taken.scratch.clone(),
                        cgroup: taken.cgroup.clone(),
                    },
                );
                // This closes the supervisor's stdin and waits for it. The
                // result is read after that, and after the proof.
                drop(taken);
                let proof = self.prove_effect(&effect)?;
                self.store.save_linux_quiescence(&id, &proof)?;
                if proof["proven"] == true
                    && effect.entered_at.is_some()
                    && effect.receipt_json.is_none()
                {
                    self.record_stopped_writer(&id, &effect.payload_hash, &proof)?;
                }
            }
            // A host killed between admitting a stop and delivering it is not
            // in `active`. The writer can still be populated. Prove that leaf
            // here, before confirmation, so the pending Continue is not resumed
            // and Pause/Cancel is not confirmed over a live descendant.
            self.settle_unsupervised_writer(mission_id)?;
            Ok(())
        }

        /// Settle every entered `exec_start` this host is not supervising.
        ///
        /// Only a writer row is settled here, in any state and whoever
        /// launched it. A verifier row belongs to the reconcile. A row of
        /// unknown kind is never interpreted, so it is not killed, proved,
        /// completed or excused: the reconcile quarantines it and it blocks
        /// the stop.
        ///
        /// A row that is still `entered` or `running` was not quarantined: a
        /// stop reached it before any reconcile did. Its leaf is killed and
        /// proved either way. The same can hold for a row of another writer
        /// method and for a start that was released and never reported entry.
        /// While the mission is cancelling those are quarantined here, as the
        /// reconcile after this would do, so that the pass that proves their
        /// leaf empty is also the one that can confirm. A pause leaves them to
        /// the reconcile.
        ///
        /// A receipt is written for one writer only: the one the stop path
        /// of this process took off the supervisor itself while it was still
        /// supervised (`LinuxSession::stopping`), and whose row that pass did
        /// not settle. The receipt is decided here as it is in the pass that
        /// proves at once, from the result the writer left
        /// (`stopped_writer_receipt`): the captured receipt when that result
        /// is readable, and `cancelled` when there is none, since the stop
        /// held the writer as live and killed its leaf. Two cases reach
        /// this. The first proof of the pass was unproven and the proof
        /// here, in the same pass, succeeds. Or an earlier pass returned an
        /// error before it settled the row, and no reconcile ran before this
        /// one. When the proof here is unproven as well, the row is
        /// quarantined at once, and no later pass writes it a receipt.
        ///
        /// Every other writer has an outcome this process does not know, and
        /// no receipt is written for it. That is a writer of an
        /// earlier generation, which this process never saw. It is also a
        /// writer of this generation that left the supervisor some other way:
        /// its child exited and left no readable result, or its bridge exited
        /// inside a call and the supervisor dropped it. Any of them may have
        /// finished before the kill. The row is quarantined with the proof
        /// stored on it, and from there it is the quarantined row described
        /// next: a cancellation settles over it in this pass, a pause stays
        /// blocked.
        ///
        /// A quarantined row is different. Its owner died without capturing
        /// an outcome, and the writer may have finished before anything
        /// stopped it. That row is never completed here and gets no receipt:
        /// a proof that its leaf is empty now says nothing about what the
        /// writer did. A cancellation only needs nothing left running, so
        /// while the mission is cancelling the leaf is killed and proved, the
        /// proof is stored on the row, and the row is noted for
        /// [`Host::cancel_blocked`]. The row stays `uncertain`. A pause leaves
        /// it untouched and stays blocked by it. This holds for every
        /// quarantined writer row: a `write_file`, and a start that was
        /// released and never reported entry. A row with no recorded leaf is
        /// unproven and keeps blocking.
        #[cfg(feature = "pi-contract")]
        fn settle_unsupervised_writer(&mut self, mission_id: &str) -> Result<()> {
            let cancelling =
                self.store.load_mission(mission_id)?.phase == crate::domain::Phase::Cancelling;
            let views = self.store.linux_views(mission_id)?;
            // The cancel gate reads only what this pass proves.
            for view in &views {
                self.cancel_quiescent.remove(&view.operation_id);
            }
            for view in views {
                // The mission bridge leaf is a different cgroup and is not
                // this proof. Each writer is proved by `rekill_and_prove` of
                // its own leaf.
                //
                // Only an entered `exec_start` is completed here. A
                // quarantined row of any writer method is only proved, for a
                // cancellation, whether or not it reached its sandbox
                // (`rekill_writer_leaf`).
                let mut quarantined = view.state == "uncertain";
                let entered_start = view.method == "exec_start" && view.entered;
                if view.receipt_retained
                    || view.superseded
                    || !blocking(&view.state)
                    || (!quarantined && !entered_start && !cancelling)
                {
                    continue;
                }
                if self
                    .linux
                    .as_ref()
                    .is_some_and(|session| session.active.contains_key(&view.operation_id))
                {
                    continue;
                }
                let effect = self
                    .store
                    .linux_effect(&view.operation_id)?
                    .ok_or(Error::NotFound)?;
                // An intent that was never released ran nothing. The reconcile
                // settles it.
                if effect.mission_id != mission_id
                    || (!quarantined && !orphaned_without_receipt(&effect))
                    || effect.receipt_json.is_some()
                {
                    continue;
                }
                // A verifier row and a row of unknown kind stay blocking,
                // from either branch below.
                use crate::persistence::linux_execution::{ExecutionKind, execution_kind};
                if execution_kind(&effect.request_json) != ExecutionKind::Writer {
                    continue;
                }
                if !quarantined && !entered_start {
                    self.store.quarantine_linux(&view.operation_id)?;
                    quarantined = true;
                }
                if quarantined {
                    if cancelling {
                        let proof = self.rekill_writer_leaf(&effect)?;
                        self.store
                            .save_linux_quiescence(&view.operation_id, &proof)?;
                        if proof["proven"] == true {
                            self.cancel_quiescent.insert(view.operation_id.clone());
                        }
                    }
                    continue;
                }
                let proof = self.rekill_writer_leaf(&effect)?;
                if proof["proven"] != true {
                    // Missing or mismatched identity never reaches cgroup.kill.
                    // Quarantine instead of failing Pause/Cancel permanently.
                    self.store.quarantine_linux(&view.operation_id)?;
                    let mission = self.store.load_mission(mission_id)?;
                    self.uncertainty(&mission, crate::domain::AttentionReason::ExecutionUncertain)?;
                    continue;
                }
                self.store
                    .save_linux_quiescence(&view.operation_id, &proof)?;
                let stop_took_it = effect.started_generation == self.generation()
                    && self
                        .linux
                        .as_ref()
                        .is_some_and(|session| session.stopping.contains_key(&view.operation_id));
                if stop_took_it {
                    self.record_stopped_writer(&view.operation_id, &effect.payload_hash, &proof)?;
                } else {
                    // The stop path did not take this writer off the
                    // supervisor. An earlier owner launched it and died, or
                    // this process dropped it without an outcome. It may
                    // have finished before this kill. It is quarantined,
                    // like the reconcile would have done, with its leaf
                    // proved empty.
                    self.store.quarantine_linux(&view.operation_id)?;
                    if cancelling {
                        self.cancel_quiescent.insert(view.operation_id.clone());
                    }
                }
            }
            Ok(())
        }

        /// Write the receipt of a writer the stop took, whose leaf `proof`
        /// shows empty, and forget the writer. The entry stays in `stopping`
        /// when the write fails, so a retry decides the receipt again.
        #[cfg(feature = "pi-contract")]
        fn record_stopped_writer(
            &mut self,
            id: &str,
            payload_hash: &str,
            proof: &serde_json::Value,
        ) -> Result<()> {
            let taken = self
                .linux
                .as_ref()
                .and_then(|session| session.stopping.get(id))
                .ok_or_else(|| Error::guard("the stop did not take this writer"))?;
            let scratch = taken.scratch.clone();
            let (receipt, captured) = stopped_writer_receipt(id, payload_hash, taken);
            self.complete_start_cancelled(id, payload_hash, &receipt, proof)?;
            self.forget_stopping(id);
            if captured {
                // The receipt holds the result now, as after a poll.
                let _ = fs::remove_dir_all(&scratch);
            }
            Ok(())
        }

        #[cfg(feature = "pi-contract")]
        fn forget_stopping(&mut self, id: &str) {
            if let Some(session) = self.linux.as_mut() {
                session.stopping.remove(id);
            }
        }

        pub(super) fn terminate_linux_writers_os(&mut self, mission_id: &str) -> Result<()> {
            let ids: Vec<String> = self
                .linux
                .as_ref()
                .map(|session| session.active.keys().cloned().collect())
                .unwrap_or_default();
            let mut doomed = Vec::new();
            for id in ids {
                if self
                    .store
                    .linux_effect(&id)?
                    .is_some_and(|effect| effect.mission_id == mission_id)
                {
                    doomed.push(id);
                }
            }
            if let Some(session) = self.linux.as_mut() {
                for id in doomed {
                    session.active.remove(&id);
                }
            }
            Ok(())
        }

        fn replay_linux(
            &mut self,
            request: &LinuxExecutionRequest,
            effect: crate::persistence::linux_execution::LinuxEffectRecord,
        ) -> Result<LinuxExecutionOutcome> {
            if effect.mission_id != request.binding.mission_id
                || effect.attempt_id != request.binding.attempt_id
                || effect.session_id != request.binding.session_id
            {
                return Err(Error::BindingMismatch {
                    detail: "effect binding mismatch".into(),
                });
            }
            let hash = request.payload_hash()?;
            if effect.payload_hash != hash {
                return Err(Error::OperationConflict {
                    operation_id: request.operation_id()?,
                });
            }
            let id = request.operation_id()?;
            if self.store.operation_superseded(&id)? {
                return Err(Error::ExecutionUncertain { operation_id: id });
            }
            if effect.state == "completed" {
                return Ok(outcome(&id, &hash, &effect));
            }
            if effect.state == "not_applied" {
                return Err(not_applied_error(&effect, &id));
            }
            if self
                .linux
                .as_ref()
                .is_some_and(|session| session.active.contains_key(&id))
            {
                self.poll_active(&id)?;
                let effect = self.store.linux_effect(&id)?.ok_or(Error::NotFound)?;
                if effect.state == "running" || effect.state == "entered" {
                    return Ok(outcome(&id, &hash, &effect));
                }
                if effect.state == "completed" {
                    return Ok(outcome(&id, &hash, &effect));
                }
            }
            // A restarted or finished intent is never launched again.
            //
            // The proof follows the rule of the reconcile. A writer that an
            // earlier host released and that never reported entry has an
            // empty leaf also while that host's supervisor has still to
            // start its launcher, and this request can arrive in that time.
            // So the stored supervisor has to be gone before the empty leaf
            // is stored as proven. Until it is, the answer is the same
            // `execution_uncertain` over an unproven `supervisor_alive`, and
            // it comes after the wait of up to five seconds.
            let quiescence = self.prove_unsupervised_writer(&effect)?;
            let proven = quiescence
                .get("proven")
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            if effect.released_at.is_none()
                && effect.entered_at.is_none()
                && effect.receipt_json.is_none()
                && proven
            {
                self.store.linux_not_applied(request, &quiescence)?;
                return Err(Error::ExecutionNotApplied { operation_id: id });
            }
            if let Some(text) = effect.receipt_json.clone() {
                let receipt: serde_json::Value =
                    serde_json::from_str(&text).map_err(Error::storage)?;
                if proven {
                    self.store.complete_linux(request, &receipt, &quiescence)?;
                    let effect = self.store.linux_effect(&id)?.ok_or(Error::NotFound)?;
                    return Ok(outcome(&id, &hash, &effect));
                }
            }
            let _ = self.store.save_linux_quiescence(&id, &quiescence);
            self.store.quarantine_linux(&id)?;
            let mission = self.store.load_mission(&request.binding.mission_id)?;
            if !mission.phase.is_terminal() {
                self.uncertainty(&mission, crate::domain::AttentionReason::ExecutionUncertain)?;
            }
            Err(Error::ExecutionUncertain { operation_id: id })
        }

        fn planning_tool_effect(operation: &LinuxOperation) -> crate::execution::ToolEffect {
            match operation {
                LinuxOperation::ReadFile { .. }
                | LinuxOperation::ReadFileRange { .. }
                | LinuxOperation::ListDirectory { .. } => crate::execution::ToolEffect::Read,
                LinuxOperation::WriteFile { .. }
                | LinuxOperation::EditFile { .. }
                | LinuxOperation::ExecStart { .. }
                // Status and cancel return before this function. ExecCancel is
                // a write-class effect, so a direct call does not treat it as a read.
                | LinuxOperation::ExecCancel { .. } => crate::execution::ToolEffect::Write,
                LinuxOperation::ExecStatus { .. } => crate::execution::ToolEffect::Read,
            }
        }

        pub(in crate::service) fn authorize_new(
            &self,
            request: &LinuxExecutionRequest,
        ) -> Result<()> {
            let mission = self.store.load_mission(&request.binding.mission_id)?;
            let except = match &request.operation {
                LinuxOperation::ExecStatus {
                    start_operation_id, ..
                }
                | LinuxOperation::ExecCancel {
                    start_operation_id, ..
                } => Some(start_operation_id.as_str()),
                _ => None,
            };
            if self.blocked_by_others(&mission.id, except)? {
                return Err(Error::ExecutionBlocked {
                    mission_id: mission.id,
                    detail: "unresolved execution effects; this request was not attempted".into(),
                });
            }
            if self.store.generic_ops_blocked(&mission.id)? {
                return Err(Error::ExecutionBlocked {
                    mission_id: mission.id,
                    detail: "unresolved generic S1 operations; this request was not attempted"
                        .into(),
                });
            }
            let status_or_cancel = matches!(
                request.operation,
                LinuxOperation::ExecStatus { .. } | LinuxOperation::ExecCancel { .. }
            );
            if status_or_cancel {
                if !matches!(mission.phase, Phase::Implementing | Phase::NeedsAttention) {
                    return Err(Error::guard(
                        "linux status and cancel require an implementing or needs_attention mission",
                    ));
                }
            } else if mission.phase == Phase::Planning {
                self.runtime
                    .admit_planning_tool(Self::planning_tool_effect(&request.operation))?;
                return Err(Error::guard(
                    "new linux execution requires an implementing mission",
                ));
            } else if mission.phase != Phase::Implementing {
                return Err(Error::guard(
                    "new linux execution requires an implementing mission",
                ));
            }
            self.ensure_deadline(request)?;
            Ok(())
        }

        fn blocked_by_others(&self, mission: &str, except: Option<&str>) -> Result<bool> {
            let simulated = self
                .store
                .execution_views(mission)?
                .into_iter()
                .any(|view| {
                    matches!(view.state.as_str(), "prepared" | "uncertain") && !view.superseded
                });
            let linux = self.store.linux_views(mission)?.into_iter().any(|view| {
                blocking(&view.state)
                    && !view.superseded
                    && Some(view.operation_id.as_str()) != except
            });
            Ok(simulated || linux)
        }

        fn launch_linux(&mut self, request: &LinuxExecutionRequest) -> Result<()> {
            match &request.operation {
                LinuxOperation::ExecStatus {
                    start_operation_id,
                    start_payload_hash,
                } => self.linux_status(request, start_operation_id, start_payload_hash),
                LinuxOperation::ExecCancel {
                    start_operation_id,
                    start_payload_hash,
                } => self.linux_cancel(request, start_operation_id, start_payload_hash),
                _ => self.launch_workload(request),
            }
        }

        fn linux_status(
            &mut self,
            request: &LinuxExecutionRequest,
            start_id: &str,
            start_hash: &str,
        ) -> Result<()> {
            let start = self.matching_start(request, start_id, start_hash)?;
            self.poll_active(start_id)?;
            let mut start = self.store.linux_effect(start_id)?.unwrap_or(start);
            // No supervisor is tracked for this start: the Host restarted, or
            // poll_active already dropped a finished child whose result.json
            // was missing or unparseable and wrote no receipt. Record that
            // uncertainty. Status only observes; it must not kill.
            let supervised = self
                .linux
                .as_ref()
                .is_some_and(|session| session.active.contains_key(start_id));
            if !supervised && blocking(&start.state) && orphaned_without_receipt(&start) {
                self.store.quarantine_linux(start_id)?;
                let mission = self.store.load_mission(&start.mission_id)?;
                self.flag_linux_attention(&mission)?;
                start = self.store.linux_effect(start_id)?.ok_or(Error::NotFound)?;
            }
            let quiescence = self
                .inspect_effect(&start, false)
                .unwrap_or_else(|_| quiescence_document(false, "unproven", None, "", None));
            self.store.prepare_linux(request, None)?;
            self.barrier("prepared");
            let receipt = observation_receipt(request, &start, &quiescence);
            let observation =
                quiescence_document(true, "no_workload", Some(0), "status observation", None);
            self.store.complete_linux(request, &receipt, &observation)?;
            self.barrier("completed");
            Ok(())
        }

        /// `process.cancel`. The receipt of the start is decided as a mission
        /// stop decides it (`stop_confined_linux_writers`): a process that had
        /// finished keeps its own result, and `cancelled` is written only for
        /// one this cancel took while it was supervised and that left no
        /// result. The receipt of the cancel itself says that the leaf is
        /// empty, and not how the process ended.
        fn linux_cancel(
            &mut self,
            request: &LinuxExecutionRequest,
            start_id: &str,
            start_hash: &str,
        ) -> Result<()> {
            let start = self.matching_start(request, start_id, start_hash)?;
            if self.store.linux_resolution_for(start_id)?.is_some() {
                return Err(Error::guard(
                    "abandoned linux effect is final; cancel cannot complete it",
                ));
            }
            self.store.prepare_linux(request, None)?;
            self.barrier("prepared");
            // A process that had already finished is not one this cancel
            // ends. The poll captures its own result.
            self.poll_active(start_id)?;
            let taken = self
                .linux
                .as_mut()
                .and_then(|session| session.active.remove(start_id))
                .map(|active| TakenWriter {
                    // Dropping the entry, at the end of this closure, closes
                    // the supervisor's stdin and waits for it.
                    scratch: active.scratch.clone(),
                    cgroup: active.cgroup.clone(),
                });
            let quiescence = self.prove_cancelled_start(&start)?;
            if quiescence
                .get("proven")
                .and_then(serde_json::Value::as_bool)
                != Some(true)
            {
                return Err(Error::guard(
                    "cancel could not prove the start cgroup is empty; the effect stays uncertain",
                ));
            }
            let start = self.store.linux_effect(start_id)?.ok_or(Error::NotFound)?;
            // The start request is not this cancel request. Settle it by id.
            if let Some(retained) = &start.receipt_json {
                // The poll captured the result while something the process had
                // started was still running, so it could not settle the row.
                // The leaf is proved empty now. A row of an earlier generation
                // is left to the reconcile.
                if start.state != "completed" && start.started_generation == self.generation() {
                    let receipt = serde_json::from_str(retained).map_err(Error::storage)?;
                    self.complete_start_cancelled(start_id, start_hash, &receipt, &quiescence)?;
                }
            } else if let Some(taken) = taken.filter(|_| start.entered_at.is_some()) {
                self.store.save_linux_quiescence(start_id, &quiescence)?;
                let (receipt, captured) = stopped_writer_receipt(start_id, start_hash, &taken);
                self.complete_start_cancelled(start_id, start_hash, &receipt, &quiescence)?;
                if captured {
                    // The receipt holds the result now, as after a poll.
                    let _ = fs::remove_dir_all(&taken.scratch);
                }
            } else if blocking(&start.state) && orphaned_without_receipt(&start) {
                // This cancel did not take the process off a supervisor: it
                // had finished and left no readable result, or an earlier
                // owner launched it. It may have ended before the kill, so it
                // gets no receipt. The row is quarantined, as a status does.
                self.store.save_linux_quiescence(start_id, &quiescence)?;
                self.store.quarantine_linux(start_id)?;
                let mission = self.store.load_mission(&start.mission_id)?;
                self.flag_linux_attention(&mission)?;
            }
            let receipt = json!({
                "operationId": request.operation_id()?,
                "payloadHash": request.payload_hash()?,
                "simulated": false,
                "backend": crate::linux_execution::BUBBLEWRAP_BACKEND,
                "disposition": "cancelled",
                "startOperationId": start_id,
            });
            let observation = quiescence_document(true, "populated 0", Some(0), "cancel", None);
            self.store.complete_linux(request, &receipt, &observation)?;
            self.barrier("completed");
            Ok(())
        }

        /// Kill and prove the leaf of the start a `process.cancel` names.
        ///
        /// The leaf of a start that was released and never reported entry
        /// can be empty because nothing is in it yet: its supervisor starts
        /// the launcher only after it reads GO. The order is the one
        /// `rekill_writer_leaf` has on the mission stop path. What is in the
        /// leaf is killed first, and that is no proof. The stored supervisor
        /// then has to be gone, and the proof is made after that: the
        /// supervisor is what places the launcher in the leaf, and the
        /// launcher dies with it (`helper::join`), so nothing enters the
        /// leaf once the supervisor is gone. The supervisor is not
        /// signalled.
        ///
        /// The two proofs here are `prove_effect`, which writes `cgroup.kill`
        /// only when the leaf reads populated. `rekill_writer_leaf` writes
        /// it every time. The result is the same: a kill written to a leaf
        /// that reads empty ends nothing, and nothing enters afterwards.
        ///
        /// The wait for the supervisor is up to five seconds, and it is a
        /// wait this path did not have. A supervisor that is still there
        /// after it leaves the leaf unproven, with the reason
        /// `supervisor_alive`, and the host refuses the cancel like any
        /// cancel over an unproven leaf: no receipt, the cancel row
        /// `not_applied`, the start row as it was and still blocking. That
        /// replaces a receipt which said the leaf was empty while a process
        /// could still start in it.
        ///
        /// A confined agent is not expected to receive that refusal, and
        /// nothing here guarantees that it does not. The bridge waits five
        /// seconds for the answer to one forwarded effect (`deadlineMs` in
        /// `runtime/pi-source/pins.json`, the timer in `transport.ts`) and
        /// then exits. It arms that timer before it sends the request, and
        /// this wait begins after the host has read the request and lasts
        /// five seconds as well. So the refusal cannot be written before the
        /// bridge's deadline is due, and which of the two comes first is
        /// left to two timers of the same length. Measured on one machine,
        /// each half on its own: the host wrote the refusal 13 to 17 ms
        /// after its five seconds, and the bridge's transport took an answer
        /// up to its deadline and none from 5 ms after it. That is a margin
        /// of about 8 to 17 ms, not a bound.
        ///
        /// When the bridge is gone first, the host records the lost bridge
        /// as `execution_uncertain`, and on a confined ledger the attempt
        /// ends by cancel and a successor. When the refusal arrives first,
        /// the bridge's transport reports the cancel as rejected. No test
        /// runs either case with a bridge, and no test fixes the length of
        /// this wait: the tests of this path pass with a wait of zero and
        /// with a wait of one second. Whether the wait should be clearly
        /// shorter or clearly longer than the bridge's deadline is not
        /// decided here.
        ///
        /// A supervisor that ends within the wait lets the cancel complete
        /// on a true proof. The refusal is final for its effect key: the
        /// same cancel sent again is answered from the stored row, and only
        /// a cancel with a new key is proved again.
        ///
        /// The supervisor of a start this host took off its own list ended
        /// when that entry was dropped, so there is no wait for it. A row
        /// migrated from a ledger older than v8 names no supervisor, and its
        /// empty leaf is the proof, as before.
        fn prove_cancelled_start(
            &self,
            start: &crate::persistence::linux_execution::LinuxEffectRecord,
        ) -> Result<serde_json::Value> {
            let proof = self.prove_effect(start)?;
            if start.released_at.is_some()
                && start.entered_at.is_none()
                && let (Some(pid), Some(started)) = (start.launcher_pid, &start.launcher_start)
            {
                if !supervisor_gone(pid, started, Duration::from_secs(5)) {
                    return Ok(quiescence_document(
                        false,
                        "supervisor_alive",
                        None,
                        "",
                        None,
                    ));
                }
                return self.prove_effect(start);
            }
            Ok(proof)
        }

        /// The proof the reconcile stores for a writer row this host does not
        /// supervise. The replay of a request (`replay_linux`) stores the
        /// same proof for the row it finds.
        ///
        /// A writer that an earlier host released and that never reported
        /// entry has an empty leaf also while that host's supervisor has
        /// still to start its launcher. That needs no stalled supervisor:
        /// the supervisor of a host that died after it wrote GO is inside
        /// the start of its launcher for some milliseconds. The reconcile of
        /// the next host used to read the leaf in that time and store
        /// `populated 0` as proven, and the launcher entered the leaf after
        /// that. The rule is the one `rekill_writer_leaf` has on the mission
        /// stop path and `prove_cancelled_start` has for a `process.cancel`,
        /// and this calls the second: what is in the leaf is killed, the
        /// stored supervisor has to be gone, and the proof is made after
        /// that.
        ///
        /// The wait for the supervisor is the same five seconds, and the
        /// reconcile did not have it. A supervisor whose host died ends by
        /// itself, so the reconcile ordinarily waits for that end and stores
        /// a proof that holds. One that is still there after the wait
        /// leaves the stored proof unproven, with the reason
        /// `supervisor_alive`. The row is quarantined and blocks as it did
        /// before. Every reconcile proves an unsettled row again, so every
        /// reconcile waits again for as long as that supervisor lives.
        ///
        /// An entered row, a row that was never released and a row that
        /// names no supervisor are proved as they were.
        ///
        /// Before `supervisor_alive` is returned, the leaf is killed once
        /// more. The kill before the wait found it empty, and a supervisor
        /// that started its launcher during the wait and now reads its
        /// output is alive over a running workload. That kill claims no
        /// proof: what is returned is the unproven document, because the
        /// supervisor can still start a launcher. It is what the next
        /// reconcile does first, made here so that the workload does not
        /// run on until then. The kill returns when the leaf reads empty,
        /// within the five seconds of any proof, and neither its result nor
        /// its failure is used.
        fn prove_unsupervised_writer(
            &self,
            effect: &crate::persistence::linux_execution::LinuxEffectRecord,
        ) -> Result<serde_json::Value> {
            let proof = self.prove_cancelled_start(effect)?;
            if proof.get("reason").and_then(serde_json::Value::as_str) == Some("supervisor_alive") {
                let _ = self.prove_effect(effect);
            }
            Ok(proof)
        }

        fn complete_start_cancelled(
            &mut self,
            start_id: &str,
            start_hash: &str,
            receipt: &serde_json::Value,
            quiescence: &serde_json::Value,
        ) -> Result<()> {
            let effect = self.store.linux_effect(start_id)?.ok_or(Error::NotFound)?;
            if effect.payload_hash != start_hash {
                return Err(Error::OperationConflict {
                    operation_id: start_id.to_string(),
                });
            }
            if effect.state == "completed" {
                return Ok(());
            }
            self.store.finish_linux_identity(
                start_id,
                start_hash,
                effect.started_generation,
                &effect.mission_id,
                &effect.attempt_id,
                &effect.session_id,
                receipt,
                quiescence,
            )
        }

        fn launch_workload(&mut self, request: &LinuxExecutionRequest) -> Result<()> {
            let session = self.linux.as_ref().ok_or_else(|| {
                Error::guard("linux execution backend is not enabled on this host")
            })?;
            let config = session.config.clone();
            // A new owner must re-verify the worktree before the first launch.
            // This is refused earlier when a real writer is still unresolved.
            self.recover_workspace(&request.binding.mission_id)?;
            let workspace = self.ready_workspace_path(&request.binding.mission_id)?;
            cgroup::git_file_is_regular(&workspace)?;
            let id = request.operation_id()?;
            let leaf = cgroup::create_leaf(&config.cgroup_root, &cgroup::leaf_name(&id)?)?;
            if !cgroup::within_root(&config.cgroup_root, &leaf.path) {
                return Err(Error::guard("cgroup leaf escaped the delegated root"));
            }
            let stored = StoredCgroup {
                path: leaf.path.display().to_string(),
                dev: i64::try_from(leaf.dev)
                    .map_err(|_| Error::guard("cgroup device id does not fit"))?,
                ino: i64::try_from(leaf.ino)
                    .map_err(|_| Error::guard("cgroup inode does not fit"))?,
                boot_id: leaf.boot_id.clone(),
            };
            self.store.prepare_linux(request, Some(&stored))?;
            self.barrier("prepared");
            self.accept_runtime_binding(&request.binding, &request.binding.mission_id)?;
            if request.deadline_ms <= crate::domain::now_ms() {
                let quiescence = prove_identity(&leaf)?;
                if quiescence
                    .get("proven")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
                {
                    self.store.linux_not_applied(request, &quiescence)?;
                }
                return Err(Error::ExecutionDeadlineExceeded { operation_id: id });
            }
            let scratch = scratch_dir()?;
            write_launch_files(&scratch, &config, request)?;
            cgroup::git_file_is_regular(&workspace)?;
            let mut active = spawn_supervisor(&config, &leaf, &workspace, &scratch, request)?;
            let ready = wait_line(&active.lines, Duration::from_secs(10))?;
            if ready != "READY" {
                return Err(Error::guard(format!(
                    "linux supervisor was not ready: {ready}"
                )));
            }
            self.barrier("ready");
            self.accept_runtime_binding(&request.binding, &request.binding.mission_id)?;
            let start = start_time(active.child.id())?;
            self.store
                .mark_linux_released(request, active.child.id(), &start)?;
            self.barrier("released");
            let stdin = active
                .stdin
                .as_mut()
                .ok_or_else(|| Error::guard("missing supervisor stdin"))?;
            writeln!(stdin, "GO").map_err(Error::storage)?;
            stdin.flush().map_err(Error::storage)?;
            self.barrier("go");
            let exec = matches!(request.operation, LinuxOperation::ExecStart { .. });
            let mut saw_entered = false;
            loop {
                let line = wait_line(&active.lines, remaining(request)?)?;
                match line.as_str() {
                    "ENTERED" if !saw_entered => {
                        let start = start_time(active.child.id())?;
                        self.accept_runtime_binding(&request.binding, &request.binding.mission_id)?;
                        self.store
                            .mark_linux_entered(request, active.child.id(), &start)?;
                        self.barrier("entered");
                        saw_entered = true;
                    }
                    "STARTED" if exec => {
                        if !saw_entered {
                            return Err(Error::guard(
                                "linux workload reported STARTED before entry",
                            ));
                        }
                        // A fast command can finish in the same breath as STARTED.
                        if active
                            .lines
                            .recv_timeout(Duration::from_millis(500))
                            .ok()
                            .as_deref()
                            == Some("DONE")
                        {
                            self.note_late_entry(request, &active, &scratch, saw_entered)?;
                            drop(active);
                            self.finish_sync(request, &leaf, &scratch)?;
                            return Ok(());
                        }
                        self.store.mark_linux_running(request)?;
                        self.barrier("running");
                        self.linux
                            .as_mut()
                            .ok_or_else(|| Error::guard("linux backend disappeared"))?
                            .active
                            .insert(id, active);
                        return Ok(());
                    }
                    "DONE" => {
                        self.note_late_entry(request, &active, &scratch, saw_entered)?;
                        drop(active);
                        self.finish_sync(request, &leaf, &scratch)?;
                        return Ok(());
                    }
                    other => {
                        return Err(Error::guard(format!("linux supervisor reported {other}")));
                    }
                }
            }
        }

        fn finish_sync(
            &mut self,
            request: &LinuxExecutionRequest,
            leaf: &CgroupIdentity,
            scratch: &Path,
        ) -> Result<()> {
            let result: serde_json::Value = serde_json::from_str(
                &fs::read_to_string(scratch.join("result.json")).map_err(Error::storage)?,
            )
            .map_err(Error::storage)?;
            let proved = cgroup::kill_and_prove(leaf, Duration::from_secs(5))?;
            let quiescence = quiescence_value(&proved, leaf);
            let id = request.operation_id()?;
            let effect = self.store.linux_effect(&id)?.ok_or(Error::NotFound)?;
            let workload_entered = result
                .get("workloadEntered")
                .and_then(serde_json::Value::as_bool)
                .ok_or_else(|| Error::guard("linux result is missing explicit entry evidence"))?;
            // No Bubblewrap child-pid and an empty leaf: the workload never started.
            if effect.entered_at.is_none() && !workload_entered {
                if proved.proven && effect.receipt_json.is_none() {
                    self.store.linux_launch_not_applied(request, &quiescence)?;
                    return Err(Error::ExecutionNotApplied { operation_id: id });
                }
                self.store.quarantine_linux(&id)?;
                let mission = self.store.load_mission(&request.binding.mission_id)?;
                if !mission.phase.is_terminal() {
                    self.uncertainty(&mission, crate::domain::AttentionReason::ExecutionUncertain)?;
                }
                return Err(Error::guard(
                    "linux launch failed without an empty-cgroup proof; outcome remains uncertain",
                ));
            }
            if effect.entered_at.is_none() && workload_entered {
                self.store.quarantine_linux(&id)?;
                return Err(Error::guard(
                    "linux workload entered but the entry marker was not recorded",
                ));
            }
            // A failed read/list still has a conclusive, non-mutating outcome.
            // Keep its error/truncation in the receipt without quarantining
            // the mission. Missing results still fail closed above.
            let read_only = matches!(
                request.operation,
                LinuxOperation::ReadFile { .. }
                    | LinuxOperation::ReadFileRange { .. }
                    | LinuxOperation::ListDirectory { .. }
            );
            let settle = read_only
                || result.get("settle").and_then(serde_json::Value::as_bool) == Some(true);
            if !settle {
                self.store.quarantine_linux(&id)?;
                let mission = self.store.load_mission(&request.binding.mission_id)?;
                if !mission.phase.is_terminal() {
                    self.uncertainty(&mission, crate::domain::AttentionReason::ExecutionUncertain)?;
                }
                return Err(Error::guard(
                    "linux helper reported failure; the effect stays uncertain and was not completed",
                ));
            }
            let receipt = host_receipt(request, &result, leaf);
            self.barrier("result");
            self.accept_runtime_binding(&request.binding, &request.binding.mission_id)?;
            self.store.save_linux_receipt(request, &receipt)?;
            self.barrier("receipt");
            if !proved.proven {
                self.store.save_linux_quiescence(&id, &quiescence)?;
                return Err(Error::guard(format!(
                    "workload result was captured but cgroup quiescence is {}",
                    proved.reason
                )));
            }
            self.accept_runtime_binding(&request.binding, &request.binding.mission_id)?;
            self.store.complete_linux(request, &receipt, &quiescence)?;
            let _ = fs::remove_dir_all(scratch);
            self.barrier("completed");
            Ok(())
        }

        fn note_late_entry(
            &mut self,
            request: &LinuxExecutionRequest,
            active: &ActiveExec,
            scratch: &Path,
            saw_entered: bool,
        ) -> Result<()> {
            if saw_entered {
                return Ok(());
            }
            let entered = fs::read_to_string(scratch.join("result.json"))
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                .and_then(|value| value.get("workloadEntered").and_then(|bit| bit.as_bool()))
                == Some(true);
            if !entered {
                return Ok(());
            }
            let start = start_time(active.child.id())?;
            self.store
                .mark_linux_entered(request, active.child.id(), &start)?;
            self.barrier("entered");
            Ok(())
        }

        fn matching_start(
            &self,
            request: &LinuxExecutionRequest,
            start_id: &str,
            start_hash: &str,
        ) -> Result<crate::persistence::linux_execution::LinuxEffectRecord> {
            let start = self.store.linux_effect(start_id)?.ok_or(Error::NotFound)?;
            let intent: Value =
                serde_json::from_str(&start.request_json).map_err(Error::storage)?;
            if intent["operation"]["method"] != "exec_start"
                || self.store.operation_superseded(start_id)?
            {
                return Err(Error::guard(
                    "status/cancel requires a non-superseded process start",
                ));
            }
            if start.mission_id != request.binding.mission_id
                || start.attempt_id != request.binding.attempt_id
                || start.session_id != request.binding.session_id
                || start.payload_hash != start_hash
            {
                return Err(Error::BindingMismatch {
                    detail: "status/cancel does not match the start effect".into(),
                });
            }
            Ok(start)
        }

        fn ready_workspace_path(&mut self, mission_id: &str) -> Result<PathBuf> {
            let mission = self.store.load_mission(mission_id)?;
            self.store.require_workspace_ready(&mission.attempt.id)?;
            let workspace = self
                .store
                .load_workspace(&mission.attempt.id)?
                .ok_or_else(|| Error::guard("linux execution requires an owned workspace"))?;
            if workspace.view.state != "ready" {
                return Err(Error::guard("linux execution requires a ready workspace"));
            }
            let path = PathBuf::from(&workspace.view.path);
            cgroup::git_file_is_regular(&path)?;
            fs::canonicalize(&path).map_err(Error::storage)
        }

        fn prove_effect(
            &self,
            effect: &crate::persistence::linux_execution::LinuxEffectRecord,
        ) -> Result<serde_json::Value> {
            self.inspect_effect(effect, true)
        }

        /// Fresh proof of this writer's own leaf. The same `rekill_and_prove`
        /// the mission bridge uses. A missing or mismatched leaf is unproven;
        /// the bridge stop is not evidence that this cgroup is empty.
        ///
        /// The leaf of a writer that never reported entry can be empty because
        /// nothing is in it yet: its supervisor starts the launcher only after
        /// it reads GO. So that supervisor has to be gone first. The launcher
        /// is then in the leaf or it never runs, since it dies with its
        /// supervisor and does not enter the leaf by itself (`helper::join`).
        /// A supervisor whose host died ends by itself, unless something in
        /// the leaf still holds the output it reads. So the leaf is killed
        /// first, and that kill is no proof: the proof is made after the
        /// supervisor is gone. The supervisor is not signalled. One that is
        /// still there leaves the row unproven. The release stores the
        /// supervisor with the marker, so only a row migrated from a ledger
        /// older than v8 names none. Its empty leaf is the proof, as before.
        ///
        /// Only the confined stop path calls this, and that path is
        /// `pi-contract`.
        #[cfg(feature = "pi-contract")]
        fn rekill_writer_leaf(
            &self,
            effect: &crate::persistence::linux_execution::LinuxEffectRecord,
        ) -> Result<serde_json::Value> {
            let unproven = |reason: &str| {
                Ok(crate::persistence::linux_execution::quiescence_document(
                    false, reason, None, "", None,
                ))
            };
            let Some(path) = effect.cgroup_path.as_deref() else {
                return unproven("missing");
            };
            let (Some(dev), Some(ino), Some(boot)) = (
                effect.cgroup_dev,
                effect.cgroup_ino,
                effect.boot_id.as_deref(),
            ) else {
                return unproven("missing");
            };
            let Ok(dev) = u64::try_from(dev) else {
                return unproven("missing");
            };
            let Ok(ino) = u64::try_from(ino) else {
                return unproven("missing");
            };
            let root = self
                .linux
                .as_ref()
                .ok_or_else(|| Error::guard("linux backend is not enabled"))?
                .config
                .cgroup_root
                .clone();
            let leaf = PathBuf::from(path);
            if !cgroup::within_root(&root, &leaf) {
                return unproven("mismatched");
            }
            let identity = CgroupIdentity {
                path: leaf,
                dev,
                ino,
                boot_id: boot.to_string(),
            };
            if effect.released_at.is_some()
                && effect.entered_at.is_none()
                && let (Some(pid), Some(start)) = (effect.launcher_pid, &effect.launcher_start)
            {
                cgroup::rekill_and_prove(&identity, Duration::from_secs(5))?;
                if !supervisor_gone(pid, start, Duration::from_secs(5)) {
                    return unproven("supervisor_alive");
                }
            }
            let proved = cgroup::rekill_and_prove(&identity, Duration::from_secs(5))?;
            Ok(quiescence_value(&proved, &identity))
        }

        fn inspect_effect(
            &self,
            effect: &crate::persistence::linux_execution::LinuxEffectRecord,
            kill: bool,
        ) -> Result<serde_json::Value> {
            let Some(path) = effect.cgroup_path.as_deref() else {
                return Ok(quiescence_document(
                    effect.entered_at.is_none(),
                    if effect.entered_at.is_none() {
                        "no_workload"
                    } else {
                        "missing"
                    },
                    if effect.entered_at.is_none() {
                        Some(0)
                    } else {
                        None
                    },
                    "",
                    None,
                ));
            };
            let (dev, ino, boot) = match (
                effect.cgroup_dev,
                effect.cgroup_ino,
                effect.boot_id.as_deref(),
            ) {
                (Some(dev), Some(ino), Some(boot)) => (dev, ino, boot),
                _ => return Ok(quiescence_document(false, "missing", None, "", None)),
            };
            let root = self
                .linux
                .as_ref()
                .ok_or_else(|| Error::guard("linux backend is not enabled"))?
                .config
                .cgroup_root
                .clone();
            let leaf = PathBuf::from(path);
            if !cgroup::within_root(&root, &leaf) {
                return Ok(quiescence_document(false, "mismatched", None, "", None));
            }
            let identity = CgroupIdentity {
                path: leaf,
                dev: u64::try_from(dev)
                    .map_err(|_| Error::guard("cgroup device id is negative"))?,
                ino: u64::try_from(ino).map_err(|_| Error::guard("cgroup inode is negative"))?,
                boot_id: boot.to_string(),
            };
            let proved = if kill {
                cgroup::kill_and_prove(&identity, Duration::from_secs(5))?
            } else {
                cgroup::observe(&identity)?
            };
            Ok(quiescence_value(&proved, &identity))
        }

        fn poll_active(&mut self, id: &str) -> Result<()> {
            let polled = {
                let Some(session) = self.linux.as_mut() else {
                    return Ok(());
                };
                let Some(active) = session.active.get_mut(id) else {
                    return Ok(());
                };
                let mut done = active.child.try_wait().map_err(Error::storage)?.is_some();
                while let Ok(line) = active.lines.try_recv() {
                    if line == "DONE" {
                        done = true;
                    }
                }
                if !done {
                    return Ok(());
                }
                let scratch = active.scratch.clone();
                let cgroup = CgroupIdentity {
                    path: active.cgroup.path.clone(),
                    dev: active.cgroup.dev,
                    ino: active.cgroup.ino,
                    boot_id: active.cgroup.boot_id.clone(),
                };
                session.active.remove(id);
                (scratch, cgroup)
            };
            let Ok(text) = fs::read_to_string(polled.0.join("result.json")) else {
                return Ok(());
            };
            let Ok(result) = serde_json::from_str::<serde_json::Value>(&text) else {
                return Ok(());
            };
            let Some(effect) = self.store.linux_effect(id)? else {
                return Ok(());
            };
            if effect.receipt_json.is_some() || effect.state == "completed" {
                return Ok(());
            }
            let receipt = captured_receipt(id, &effect.payload_hash, &result, &polled.1);
            let quiescence = quiescence_value(
                &cgroup::observe(&polled.1).unwrap_or(Quiescence {
                    proven: false,
                    reason: "unproven".into(),
                    populated: None,
                    events: String::new(),
                    pids_max: 0,
                    oom_kill: 0,
                }),
                &polled.1,
            );
            if quiescence
                .get("proven")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            {
                self.store.finish_linux_identity(
                    id,
                    &effect.payload_hash,
                    effect.started_generation,
                    &effect.mission_id,
                    &effect.attempt_id,
                    &effect.session_id,
                    &receipt,
                    &quiescence,
                )?;
            } else {
                self.store
                    .remember_linux_receipt(id, &effect.payload_hash, &receipt)?;
                self.store.save_linux_quiescence(id, &quiescence)?;
            }
            let _ = fs::remove_dir_all(&polled.0);
            Ok(())
        }

        fn ensure_deadline(&self, request: &LinuxExecutionRequest) -> Result<()> {
            let left = request.deadline_ms.saturating_sub(crate::domain::now_ms());
            if left <= 0 {
                return Err(Error::ExecutionDeadlineExceeded {
                    operation_id: request.operation_id()?,
                });
            }
            if left > MAX_DEADLINE_MS {
                return Err(Error::guard("linux operation deadline exceeds 60 seconds"));
            }
            Ok(())
        }

        fn fail_linux(&mut self, request: &LinuxExecutionRequest, original: Error) -> Error {
            let reconcile = (|| -> Result<()> {
                self.accept_runtime_binding(&request.binding, &request.binding.mission_id)?;
                let id = request.operation_id()?;
                let Some(effect) = self.store.linux_effect(&id)? else {
                    return Ok(());
                };
                if effect.state == "completed" || effect.state == "not_applied" {
                    return Ok(());
                }
                if effect.released_at.is_none()
                    && effect.entered_at.is_none()
                    && let Ok(quiescence) = self.prove_effect(&effect)
                    && quiescence
                        .get("proven")
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
                    && effect.receipt_json.is_none()
                {
                    self.store.linux_not_applied(request, &quiescence)?;
                    return Ok(());
                }
                self.store.quarantine_linux(&id)?;
                let mission = self.store.load_mission(&request.binding.mission_id)?;
                if !mission.phase.is_terminal() {
                    self.uncertainty(&mission, crate::domain::AttentionReason::ExecutionUncertain)?;
                }
                Ok(())
            })();
            match reconcile {
                Ok(()) => original,
                Err(error) => {
                    original.with_context(format!("could not record linux uncertainty: {error}"))
                }
            }
        }

        pub(in crate::service) fn barrier(&self, stage: &str) {
            let crash = self
                .linux
                .as_ref()
                .and_then(|session| session.config.crash_at.as_deref());
            if crash == Some(stage) {
                println!("AT-{stage}");
                let _ = std::io::Write::flush(&mut std::io::stdout());
                loop {
                    std::thread::sleep(Duration::from_secs(30));
                }
            }
        }

        pub(super) fn prove_effects_for_supersede(
            &self,
            mission_id: &str,
            pending: &[(
                String,
                crate::persistence::linux_execution::LinuxEffectRecord,
            )],
        ) -> Result<serde_json::Value> {
            if self.mission_supervisor_live(mission_id)? {
                return Err(Error::guard(
                    "linux supersession refused: this host still has a live supervisor for the mission",
                ));
            }
            // OwnerLock excludes a second live Host; see fresh_linux_quiescence.
            let mut proofs = Vec::new();
            for (id, effect) in pending {
                let doc = self
                    .fresh_leaf(effect)
                    .map_err(|error| attach_kill_evidence(error, &proofs))?;
                if !crate::persistence::linux_execution::fresh_quiescence_is_empty(&doc) {
                    let reason = doc
                        .get("reason")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("unproven");
                    let refusal = if reason == "outside_root" {
                        format!(
                            "linux supersession refused: cgroup path for {id} is outside the delegated root"
                        )
                    } else {
                        format!(
                            "linux supersession refused: cgroup for {id} is {reason} and not populated 0; stored abandonment quiescence is not reused"
                        )
                    };
                    let error = Error::guard(format!("{refusal}; kill evidence {doc}"));
                    return Err(attach_kill_evidence(error, &proofs));
                }
                proofs.push(json!({"operationId": id, "quiescence": doc}));
            }
            Ok(json!({
                "source": "fresh_cgroup_kill",
                "reusedAbandonmentQuiescence": false,
                "effects": proofs
            }))
        }

        pub(super) fn mission_supervisor_live(&self, mission_id: &str) -> Result<bool> {
            let Some(session) = self.linux.as_ref() else {
                return Ok(false);
            };
            for id in session.active.keys() {
                match self.store.linux_effect(id)? {
                    Some(effect) if effect.mission_id == mission_id => return Ok(true),
                    Some(_) => {}
                    None => return Ok(true),
                }
            }
            Ok(false)
        }

        fn fresh_leaf(
            &self,
            effect: &crate::persistence::linux_execution::LinuxEffectRecord,
        ) -> Result<serde_json::Value> {
            let Some(path) = effect.cgroup_path.as_deref() else {
                return Ok(quiescence_document(
                    effect.entered_at.is_none(),
                    if effect.entered_at.is_none() {
                        "no_workload"
                    } else {
                        "missing"
                    },
                    if effect.entered_at.is_none() {
                        Some(0)
                    } else {
                        None
                    },
                    "",
                    None,
                ));
            };
            let (dev, ino, boot) = match (
                effect.cgroup_dev,
                effect.cgroup_ino,
                effect.boot_id.as_deref(),
            ) {
                (Some(dev), Some(ino), Some(boot)) => (dev, ino, boot),
                _ => return Ok(quiescence_document(false, "missing", None, "", None)),
            };
            let root = self
                .linux
                .as_ref()
                .ok_or_else(|| Error::guard("linux backend is not enabled"))?
                .config
                .cgroup_root
                .clone();
            let leaf = PathBuf::from(path);
            if leaf.exists() && !cgroup::within_root(&root, &leaf) {
                return Ok(quiescence_document(false, "outside_root", None, "", None));
            }
            let identity = CgroupIdentity {
                path: leaf,
                dev: u64::try_from(dev)
                    .map_err(|_| Error::guard("cgroup device id is negative"))?,
                ino: u64::try_from(ino).map_err(|_| Error::guard("cgroup inode is negative"))?,
                boot_id: boot.to_string(),
            };
            let proved = cgroup::rekill_and_prove(&identity, Duration::from_secs(5))?;
            Ok(quiescence_value(&proved, &identity))
        }

        pub(super) fn run_host_verifier_os(
            &mut self,
            mission: &crate::domain::MissionRecord,
            tree: &Path,
            verifier: &serde_json::Value,
        ) -> Result<super::VerifierLaunch> {
            drive_host_verifier(self, mission, tree, verifier)
        }
    }

    fn attach_kill_evidence(error: Error, proofs: &[serde_json::Value]) -> Error {
        if proofs.is_empty() {
            return error;
        }
        error.with_context(format!(
            "supersession already re-killed other leaves: {}",
            serde_json::Value::Array(proofs.to_vec())
        ))
    }

    fn outcome(
        id: &str,
        hash: &str,
        effect: &crate::persistence::linux_execution::LinuxEffectRecord,
    ) -> LinuxExecutionOutcome {
        LinuxExecutionOutcome {
            operation_id: id.to_string(),
            payload_hash: hash.to_string(),
            state: effect.state.clone(),
            receipt: effect
                .receipt_json
                .as_deref()
                .and_then(|text| serde_json::from_str(text).ok()),
        }
    }

    fn not_applied_error(
        effect: &crate::persistence::linux_execution::LinuxEffectRecord,
        id: &str,
    ) -> Error {
        if effect
            .quiescence_json
            .as_deref()
            .is_some_and(|text| text.contains("deadline"))
        {
            Error::ExecutionDeadlineExceeded {
                operation_id: id.to_string(),
            }
        } else {
            Error::ExecutionNotApplied {
                operation_id: id.to_string(),
            }
        }
    }

    fn blocking(state: &str) -> bool {
        matches!(state, "prepared" | "entered" | "running" | "uncertain")
    }

    /// Entered or released, and still missing a final receipt. Callers also
    /// require a blocking state and no live supervisor.
    fn orphaned_without_receipt(
        effect: &crate::persistence::linux_execution::LinuxEffectRecord,
    ) -> bool {
        (effect.released_at.is_some() || effect.entered_at.is_some())
            && effect.receipt_json.is_none()
    }

    fn prove_identity(leaf: &CgroupIdentity) -> Result<serde_json::Value> {
        let proved = cgroup::kill_and_prove(leaf, Duration::from_secs(2))?;
        Ok(quiescence_value(&proved, leaf))
    }

    fn quiescence_value(proved: &Quiescence, leaf: &CgroupIdentity) -> serde_json::Value {
        quiescence_document(
            proved.proven,
            &proved.reason,
            proved.populated,
            &proved.events,
            Some((
                leaf.path.to_str().unwrap_or(""),
                i64::try_from(leaf.dev).unwrap_or(0),
                i64::try_from(leaf.ino).unwrap_or(0),
                leaf.boot_id.as_str(),
            )),
        )
    }

    fn host_receipt(
        request: &LinuxExecutionRequest,
        result: &serde_json::Value,
        leaf: &CgroupIdentity,
    ) -> serde_json::Value {
        host_receipt_parts(request, result, leaf)
    }

    fn host_receipt_parts(
        request: &LinuxExecutionRequest,
        result: &serde_json::Value,
        leaf: &CgroupIdentity,
    ) -> serde_json::Value {
        json!({
            "operationId": request.operation_id().ok(),
            "payloadHash": request.payload_hash().ok(),
            "simulated": false,
            "backend": crate::linux_execution::BUBBLEWRAP_BACKEND,
            "disposition": result.get("disposition").and_then(serde_json::Value::as_str).unwrap_or("runtime_failure"),
            "result": result,
            "cgroup": {
                "path": leaf.path,
                "device": leaf.dev,
                "inode": leaf.ino,
                "bootId": leaf.boot_id,
            }
        })
    }

    fn observation_receipt(
        request: &LinuxExecutionRequest,
        start: &crate::persistence::linux_execution::LinuxEffectRecord,
        quiescence: &serde_json::Value,
    ) -> serde_json::Value {
        json!({
            "operationId": request.operation_id().ok(),
            "payloadHash": request.payload_hash().ok(),
            "simulated": false,
            "backend": crate::linux_execution::BUBBLEWRAP_BACKEND,
            "disposition": "observation",
            "startOperationId": match &request.operation {
                LinuxOperation::ExecStatus { start_operation_id, .. }
                | LinuxOperation::ExecCancel { start_operation_id, .. } => start_operation_id,
                _ => "",
            },
            "startState": start.state,
            "startEntered": start.entered_at.is_some(),
            "startReceiptRetained": start.receipt_json.is_some(),
            "startResult": start.receipt_json.as_deref().and_then(process_result),
            "quiescence": quiescence,
        })
    }

    // Keep an observation safely below the 64 KiB bridge frame even when
    // both streams contain control characters that expand during JSON encoding.
    fn process_result(text: &str) -> Option<Value> {
        let receipt: Value = serde_json::from_str(text).ok()?;
        let result = &receipt["result"];
        let bounded = |key: &str| {
            let value = result[key].as_str().unwrap_or("");
            let mut end = value.len().min(2048);
            while !value.is_char_boundary(end) {
                end -= 1;
            }
            (value[..end].to_string(), end < value.len())
        };
        let (stdout, stdout_cut) = bounded("stdout");
        let (stderr, stderr_cut) = bounded("stderr");
        Some(json!({"receiptHash": payload_hash(&receipt).ok()?,
            "disposition":receipt["disposition"], "exitCode":result["exitCode"],
            "stdout":stdout, "stderr":stderr,
            "stdoutTruncated":stdout_cut || result["stdoutTruncated"] == true,
            "stderrTruncated":stderr_cut || result["stderrTruncated"] == true}))
    }

    #[test]
    fn pi_linux_process_observation_bounds_utf8_and_json_expansion() {
        let receipt = json!({"disposition":"exited","result":{"exitCode":3,
            "stdout": "é".repeat(4000), "stderr": "\u{0}".repeat(4000)}});
        let result = process_result(&receipt.to_string()).unwrap();
        assert_eq!(result["stdout"].as_str().unwrap().len(), 2048);
        assert_eq!(result["stderr"].as_str().unwrap().len(), 2048);
        assert_eq!(result["stdoutTruncated"], true);
        assert_eq!(result["stderrTruncated"], true);
        assert_eq!(result["receiptHash"], payload_hash(&receipt).unwrap());
        assert!(serde_json::to_vec(&result).unwrap().len() < 32 * 1024);
    }

    #[test]
    fn pi_linux_status_refuses_a_file_write_start() {
        assert_status_or_cancel_refused(false, false);
    }

    #[test]
    fn pi_linux_cancel_refuses_a_file_write_start() {
        assert_status_or_cancel_refused(true, false);
    }

    #[test]
    fn pi_linux_status_refuses_a_superseded_start() {
        assert_status_or_cancel_refused(false, true);
    }

    #[test]
    fn pi_linux_cancel_refuses_a_superseded_start() {
        assert_status_or_cancel_refused(true, true);
    }

    /// Status and cancel must refuse a file write or a superseded start before
    /// any cgroup kill or a new effect row. The leaf is populated so a cancel
    /// that skipped the `matching_start` guard would write `cgroup.kill`.
    #[cfg(test)]
    fn assert_status_or_cancel_refused(cancel: bool, superseded: bool) {
        use std::os::unix::fs::MetadataExt;

        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir(&repo).unwrap();
        for args in [
            &["init", "--initial-branch=main"][..],
            &["config", "user.email", "test@example.com"],
            &["config", "user.name", "Test"],
            &["commit", "--allow-empty", "-m", "base"],
        ] {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let db = dir.path().join("mission.sqlite");
        let mut host = Host::open(&db).unwrap();
        let created = host
            .create_mission(CreateMission {
                repo,
                issue_number: 97,
                issue_title: "process guard".into(),
                objective: "refuse".into(),
                acceptance: "no kill".into(),
                actor: "operator".into(),
                max_repairs: 1,
                max_plan_revisions: 1,
            })
            .unwrap();
        let workspaces = dir.path().join("workspaces");
        fs::create_dir(&workspaces).unwrap();
        host.prepare_workspace(&created.mission_id, &created.attempt_id, &workspaces)
            .unwrap();
        let admit = |host: &mut Host, body: crate::CommandBody| {
            let revision = host.snapshot(&created.mission_id).unwrap().revision;
            host.admit(AdmitRequest {
                command_id: None,
                mission_id: created.mission_id.clone(),
                attempt_id: None,
                expected_revision: revision,
                actor: "operator".into(),
                origin: CommandOrigin::Operator,
                body,
            })
            .unwrap();
        };
        admit(&mut host, crate::CommandBody::StartPlanning);
        host.dispatch_pending(&created.mission_id).unwrap();
        host.apply_notification(
            &created.mission_id,
            RuntimeNotification::PlanCompleted {
                plan: "plan".into(),
                quiescent: true,
            },
        )
        .unwrap();
        let digest = host
            .snapshot(&created.mission_id)
            .unwrap()
            .plan_digest
            .unwrap();
        admit(
            &mut host,
            crate::CommandBody::ApprovePlan {
                plan_digest: digest,
            },
        );
        let mission = host.store.load_mission(&created.mission_id).unwrap();
        assert_eq!(mission.phase, Phase::Implementing);
        let binding = host.binding(&mission);

        let root = dir.path().join("cgroup");
        let leaf = root.join("leaf");
        fs::create_dir_all(&leaf).unwrap();
        fs::write(leaf.join("cgroup.events"), "populated 1\n").unwrap();
        let leaf = fs::canonicalize(&leaf).unwrap();
        let meta = fs::metadata(&leaf).unwrap();
        let boot_id = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
        let start_id = "op-v1:guard-target";
        let start_hash = "sha256:guard-target";
        let operation = if superseded {
            json!({"method":"exec_start","argv":["/bin/echo","hello"]})
        } else {
            json!({"method":"write_file","path":"out.txt","content":"once"})
        };
        let scope = if superseded {
            crate::linux_execution::EXEC_START_SCOPE
        } else {
            crate::linux_execution::WRITE_SCOPE
        };
        let request_json = json!({
            "operation": operation,
            "scope": scope,
            "deadlineMs": 1,
            "toolTaskId": "task",
            "effectKey": "target"
        });
        let inserted = rusqlite::Connection::open(&db)
            .unwrap()
            .execute(
                "INSERT INTO linux_execution_effects(
                    operation_id, mission_id, attempt_id, session_id, payload_hash, request_json,
                    started_generation, state, cgroup_path, cgroup_dev, cgroup_ino, boot_id,
                    entered_at, created_at
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,'running',?8,?9,?10,?11,1,1)",
                rusqlite::params![
                    start_id,
                    binding.mission_id,
                    binding.attempt_id,
                    binding.session_id,
                    start_hash,
                    request_json.to_string(),
                    i64::try_from(binding.generation).unwrap(),
                    leaf.to_str().unwrap(),
                    i64::try_from(meta.dev()).unwrap(),
                    i64::try_from(meta.ino()).unwrap(),
                    boot_id.trim(),
                ],
            )
            .unwrap();
        assert_eq!(inserted, 1);
        if superseded {
            let inserted = rusqlite::Connection::open(&db)
                .unwrap()
                .execute(
                    "INSERT INTO execution_supersessions(
                        command_id, operation_id, journal, abandonment_command_id,
                        request_hash, audit_json
                     ) VALUES ('supersede-target', ?1, 'linux', 'abandon-target', 'sha256:supersede', '{}')",
                    [start_id],
                )
                .unwrap();
            assert_eq!(inserted, 1);
        }
        assert_eq!(
            host.store.operation_superseded(start_id).unwrap(),
            superseded
        );
        let recorded = host
            .store
            .linux_views(&binding.mission_id)
            .unwrap()
            .into_iter()
            .find(|view| view.operation_id == start_id)
            .unwrap();
        assert_eq!(
            recorded.method,
            if superseded {
                "exec_start"
            } else {
                "write_file"
            }
        );
        assert_eq!(recorded.superseded, superseded);
        assert_eq!(recorded.state, "running");

        // The guard returns before this root is used. It is installed so a
        // removed guard would kill this populated leaf instead of refusing.
        host.linux = Some(LinuxSession::new(LinuxExecutionConfig {
            cgroup_root: fs::canonicalize(&root).unwrap(),
            bubblewrap: PathBuf::from("/nonexistent-bwrap"),
            helper: PathBuf::from("/nonexistent-helper"),
            crash_at: None,
            probe_request: None,
            fail_launch: false,
        }));
        let probe = if cancel {
            LinuxOperation::ExecCancel {
                start_operation_id: start_id.to_string(),
                start_payload_hash: start_hash.to_string(),
            }
        } else {
            LinuxOperation::ExecStatus {
                start_operation_id: start_id.to_string(),
                start_payload_hash: start_hash.to_string(),
            }
        };
        let request = LinuxExecutionRequest {
            binding,
            tool_task_id: "task".into(),
            effect_key: if cancel { "cancel" } else { "status" }.into(),
            capability_scope: probe.scope().into(),
            deadline_ms: crate::domain::now_ms() + 5_000,
            operation: probe,
        };
        let probe_id = request.operation_id().unwrap();
        let error = host.execute_linux_operation(&request).unwrap_err();
        assert_eq!(error.category(), "guard_failed", "{error}");
        assert!(
            error
                .to_string()
                .contains("status/cancel requires a non-superseded process start"),
            "{error}"
        );
        assert!(host.store.linux_effect(&probe_id).unwrap().is_none());
        let start = host.store.linux_effect(start_id).unwrap().unwrap();
        assert_eq!(start.state, "running");
        assert!(start.receipt_json.is_none());
        assert!(start.quiescence_json.is_none());
        assert!(!leaf.join("cgroup.kill").exists());
        assert_eq!(
            fs::read_to_string(leaf.join("cgroup.events")).unwrap(),
            "populated 1\n"
        );
        let mut names = fs::read_dir(&leaf)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, vec!["cgroup.events".to_string()]);
    }

    #[cfg(feature = "pi-contract")]
    #[test]
    fn pi_linux_fresh_status_quarantines_orphan_without_rewriting_history() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("mission.sqlite");
        let (mut host, binding) = implementing_process_host(dir.path());

        let operation = LinuxOperation::ExecStart {
            argv: vec!["/bin/true".into()],
        };
        let start = LinuxExecutionRequest {
            binding: binding.clone(),
            tool_task_id: "start".into(),
            effect_key: "start".into(),
            capability_scope: operation.scope().into(),
            deadline_ms: crate::domain::now_ms() + 5000,
            operation,
        };
        let start_id = start.operation_id().unwrap();
        // Ledger transition only: release and entry are committed without a
        // cgroup identity. The confined suite covers the live cgroup path.
        record_running_without_cgroup(&mut host, &start);
        let operation = LinuxOperation::ExecStatus {
            start_operation_id: start_id.clone(),
            start_payload_hash: start.payload_hash().unwrap(),
        };
        let historical = LinuxExecutionRequest {
            binding: binding.clone(),
            tool_task_id: "observer".into(),
            effect_key: "before".into(),
            capability_scope: operation.scope().into(),
            deadline_ms: start.deadline_ms,
            operation,
        };
        let row = host.store.linux_effect(&start_id).unwrap().unwrap();
        let receipt = observation_receipt(&historical, &row, &json!({"proven":false}));
        host.store.prepare_linux(&historical, None).unwrap();
        host.store
            .complete_linux(&historical, &receipt, &json!({"proven":true}))
            .unwrap();
        drop(host);

        let mut host = Host::open(&db).unwrap();
        let mut binding = binding;
        binding.generation = host.generation();
        // Deliberately unusable executables: status must never relaunch or kill.
        host.linux = Some(LinuxSession::new(LinuxExecutionConfig {
            cgroup_root: dir.path().into(),
            bubblewrap: "/nonexistent-bwrap".into(),
            helper: "/nonexistent-helper".into(),
            crash_at: None,
            probe_request: None,
            fail_launch: false,
        }));
        let payload = json!({"method":"process.status","startOperationId":start_id,
            "startPayloadHash":start.payload_hash().unwrap(),"capability":"workspace-process","deadlinePolicy":"attempt-bound"});
        let frame = |key: &str| {
            json!({"operationId":operation_id(&binding.attempt_id,&binding.session_id,"observer",key).unwrap(),
            "taskId":"observer","effectKey":key,"payloadHash":payload_hash(&payload).unwrap(),"payload":payload})
        };
        // Historical replay alone must neither reconcile the target nor change its receipt.
        assert_eq!(
            host.execute_pi_linux_process(&binding, &frame("before"), 0),
            crate::PiEffectOutcome::Completed(receipt.clone())
        );
        assert_eq!(
            host.store.linux_effect(&start_id).unwrap().unwrap().state,
            "running"
        );
        for key in ["after", "later"] {
            let out = host.execute_pi_linux_process(
                &binding,
                &frame(key),
                crate::domain::now_ms() + 5000,
            );
            let crate::PiEffectOutcome::Completed(observed) = out else {
                panic!("{out:?}")
            };
            assert_eq!(observed["startState"], "uncertain");
            assert_eq!(observed["startReceiptRetained"], false);
            assert_eq!(observed["startResult"], Value::Null);
            assert_eq!(observed["quiescence"]["proven"], false);
        }
        let snapshot = host.snapshot(&binding.mission_id).unwrap();
        assert_eq!(snapshot.phase, Phase::NeedsAttention);
        assert!(snapshot.execution_blocked);
        assert_eq!(
            host.execute_pi_linux_process(&binding, &frame("before"), 0),
            crate::PiEffectOutcome::Completed(receipt)
        );
    }

    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_same_host_status_quarantines_finished_child_without_result() {
        for case in ["missing", "unparseable"] {
            let dir = tempfile::tempdir().unwrap();
            let (mut host, binding) = implementing_process_host(dir.path());
            let operation = LinuxOperation::ExecStart {
                argv: vec!["/bin/true".into()],
            };
            let start = LinuxExecutionRequest {
                binding: binding.clone(),
                tool_task_id: "start".into(),
                effect_key: case.into(),
                capability_scope: operation.scope().into(),
                deadline_ms: crate::domain::now_ms() + 5000,
                operation,
            };
            let start_id = start.operation_id().unwrap();
            // Ledger transition only, same as the restart test. This case keeps
            // the Host and drops a finished child with no readable result.
            record_running_without_cgroup(&mut host, &start);
            host.linux = Some(LinuxSession::new(LinuxExecutionConfig {
                cgroup_root: dir.path().into(),
                bubblewrap: "/nonexistent-bwrap".into(),
                helper: "/nonexistent-helper".into(),
                crash_at: None,
                probe_request: None,
                fail_launch: false,
            }));
            let scratch = dir.path().join("scratch");
            fs::create_dir(&scratch).unwrap();
            if case == "unparseable" {
                fs::write(scratch.join("result.json"), b"{").unwrap();
            }
            host.linux
                .as_mut()
                .unwrap()
                .active
                .insert(start_id.clone(), exited_active(scratch));
            assert!(host.linux_operation_live(&start_id), "{case}");
            let payload = json!({"method":"process.status","startOperationId":start_id,
                "startPayloadHash":start.payload_hash().unwrap(),"capability":"workspace-process","deadlinePolicy":"attempt-bound"});
            let frame = |key: &str| {
                json!({"operationId":operation_id(&binding.attempt_id,&binding.session_id,"observer",key).unwrap(),
                "taskId":"observer","effectKey":key,"payloadHash":payload_hash(&payload).unwrap(),"payload":payload})
            };
            for key in ["after-exit", "later"] {
                let out = host.execute_pi_linux_process(
                    &binding,
                    &frame(key),
                    crate::domain::now_ms() + 5000,
                );
                let crate::PiEffectOutcome::Completed(observed) = out else {
                    panic!("{case}: {out:?}")
                };
                assert_eq!(observed["startState"], "uncertain", "{case}");
                assert_eq!(observed["startReceiptRetained"], false, "{case}");
                assert_eq!(observed["startResult"], Value::Null, "{case}");
            }
            let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
            assert_eq!(effect.state, "uncertain", "{case}");
            assert!(effect.receipt_json.is_none(), "{case}");
            assert!(!host.linux_operation_live(&start_id), "{case}");
            let snapshot = host.snapshot(&binding.mission_id).unwrap();
            assert_eq!(snapshot.phase, Phase::NeedsAttention, "{case}");
            assert!(snapshot.execution_blocked, "{case}");
        }
    }

    /// A writer finished with a readable result and nothing polled its
    /// supervisor before a stop reached it. The stop used to take it as
    /// running and record it as `cancelled` over the result it had left.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_stop_keeps_the_captured_receipt_of_a_writer_that_had_finished() {
        let dir = tempfile::tempdir().unwrap();
        let (mut host, mission, start_id, leaf) = host_with_started_writer(dir.path(), "finished");
        let scratch = dir.path().join("scratch");
        fs::create_dir(&scratch).unwrap();
        fs::write(
            scratch.join("result.json"),
            br#"{"disposition":"exited","exitCode":0}"#,
        )
        .unwrap();
        let mut finished = exited_active(scratch);
        finished.cgroup = leaf;
        let session = host.linux.as_mut().unwrap();
        session.active.insert(start_id.clone(), finished);

        host.stop_confined_linux_writers(&mission).unwrap();

        let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
        assert_eq!(effect.state, "completed");
        let receipt: Value = serde_json::from_str(effect.receipt_json.as_deref().unwrap()).unwrap();
        assert_eq!(receipt["disposition"], "exited", "{receipt}");
        assert_eq!(receipt["result"]["exitCode"], 0, "{receipt}");
        assert!(
            !host
                .linux
                .as_ref()
                .unwrap()
                .stopping
                .contains_key(&start_id)
        );
    }

    /// The same writer without a readable result. Nothing says what it did,
    /// so the stop writes no receipt: the row is quarantined with its leaf
    /// proved empty. It used to be recorded as `cancelled`.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_stop_quarantines_a_finished_writer_that_left_no_result() {
        for case in ["missing", "unparseable"] {
            let dir = tempfile::tempdir().unwrap();
            let (mut host, mission, start_id, leaf) = host_with_started_writer(dir.path(), case);
            let scratch = dir.path().join("scratch");
            fs::create_dir(&scratch).unwrap();
            if case == "unparseable" {
                fs::write(scratch.join("result.json"), b"{").unwrap();
            }
            let mut finished = exited_active(scratch);
            finished.cgroup = leaf;
            let session = host.linux.as_mut().unwrap();
            session.active.insert(start_id.clone(), finished);

            host.stop_confined_linux_writers(&mission).unwrap();

            let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
            assert_eq!(effect.state, "uncertain", "{case}");
            assert!(effect.receipt_json.is_none(), "{case}");
            let proof: Value =
                serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap();
            assert_eq!(proof["proven"], true, "{case}: {proof}");
            assert!(
                !host
                    .linux
                    .as_ref()
                    .unwrap()
                    .stopping
                    .contains_key(&start_id),
                "{case}"
            );
        }
    }

    /// The one route to the `cancelled` receipt of
    /// `settle_unsupervised_writer` this fixture can drive: the stop takes a
    /// running writer, which leaves no result, the pass fails before the row
    /// is settled, and the next pass in this process, with no reconcile in
    /// between, proves the leaf and records the cancellation.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_stop_retried_after_a_pass_that_failed_early_records_the_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let (mut host, mission, start_id, leaf) = host_with_started_writer(dir.path(), "retried");
        let scratch = dir.path().join("scratch");
        fs::create_dir(&scratch).unwrap();
        let session = host.linux.as_mut().unwrap();
        session
            .active
            .insert(start_id.clone(), running_active(scratch));
        // The proof of the first pass cannot read the leaf.
        fs::remove_file(leaf.path.join("cgroup.events")).unwrap();

        let error = host.stop_confined_linux_writers(&mission).unwrap_err();
        assert!(
            error.to_string().contains("cannot read cgroup.events"),
            "{error}"
        );
        let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
        assert_eq!(effect.state, "running");
        assert!(effect.receipt_json.is_none());
        assert!(
            host.linux
                .as_ref()
                .unwrap()
                .stopping
                .contains_key(&start_id)
        );

        fs::write(leaf.path.join("cgroup.events"), "populated 0\n").unwrap();
        host.stop_confined_linux_writers(&mission).unwrap();

        let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
        assert_eq!(effect.state, "completed");
        let receipt: Value = serde_json::from_str(effect.receipt_json.as_deref().unwrap()).unwrap();
        assert_eq!(receipt["disposition"], "cancelled", "{receipt}");
        assert!(
            !host
                .linux
                .as_ref()
                .unwrap()
                .stopping
                .contains_key(&start_id)
        );
    }

    /// #244. The helper writes `result.json` and only then prints `DONE`.
    /// In between, its supervisor is alive and has announced nothing, so the
    /// poll leaves the writer and the stop takes it. The stop used to record
    /// it as `cancelled` over the result it had written. For a writer that
    /// time is short: the cargo home scratch directory the helper removes
    /// between the two steps exists only for a verifier run.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_stop_records_the_result_a_live_supervisor_wrote_before_done() {
        let dir = tempfile::tempdir().unwrap();
        let (mut host, mission, start_id, leaf) =
            host_with_started_writer(dir.path(), "unannounced");
        let scratch = dir.path().join("scratch");
        fs::create_dir(&scratch).unwrap();
        let result = json!({"disposition": "exited", "exitCode": 0, "stdout": "done\n"});
        fs::write(scratch.join("result.json"), result.to_string()).unwrap();
        let mut unannounced = running_active(scratch.clone());
        unannounced.cgroup = leaf.clone();
        let session = host.linux.as_mut().unwrap();
        session.active.insert(start_id.clone(), unannounced);
        // A poll does not capture it: the supervisor is alive and no `DONE`
        // has arrived.
        host.poll_active(&start_id).unwrap();
        assert!(host.linux.as_ref().unwrap().active.contains_key(&start_id));
        let before = host.store.linux_effect(&start_id).unwrap().unwrap();
        assert_eq!(before.state, "running");
        assert!(before.receipt_json.is_none());

        host.stop_confined_linux_writers(&mission).unwrap();

        let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
        assert_eq!(effect.state, "completed");
        let receipt: Value = serde_json::from_str(effect.receipt_json.as_deref().unwrap()).unwrap();
        assert_eq!(receipt["disposition"], "exited", "{receipt}");
        // It is the receipt a poll would have captured.
        assert_eq!(
            receipt,
            captured_receipt(&start_id, &effect.payload_hash, &result, &leaf)
        );
        let proof: Value =
            serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap();
        assert_eq!(proof["proven"], true, "{proof}");
        let session = host.linux.as_ref().unwrap();
        assert!(!session.active.contains_key(&start_id));
        assert!(!session.stopping.contains_key(&start_id));
        // As after a poll, the scratch directory goes once the receipt
        // holds the result.
        assert!(!scratch.exists());
    }

    /// The other side of #244. A writer the stop ends, whose supervisor
    /// leaves no result, is still recorded as `cancelled`.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_stop_records_cancelled_for_a_running_writer_that_left_no_result() {
        let dir = tempfile::tempdir().unwrap();
        let (mut host, mission, start_id, leaf) = host_with_started_writer(dir.path(), "killed");
        let scratch = dir.path().join("scratch");
        fs::create_dir(&scratch).unwrap();
        let mut running = running_active(scratch.clone());
        running.cgroup = leaf;
        let session = host.linux.as_mut().unwrap();
        session.active.insert(start_id.clone(), running);

        host.stop_confined_linux_writers(&mission).unwrap();

        let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
        assert_eq!(effect.state, "completed");
        let receipt: Value = serde_json::from_str(effect.receipt_json.as_deref().unwrap()).unwrap();
        assert_eq!(
            receipt,
            cancelled_writer_receipt(&start_id, &effect.payload_hash)
        );
        let proof: Value =
            serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap();
        assert_eq!(proof["proven"], true, "{proof}");
        assert!(
            !host
                .linux
                .as_ref()
                .unwrap()
                .stopping
                .contains_key(&start_id)
        );
    }

    /// The helper writes `result.json` in place and not by a rename, so a
    /// supervisor killed while it writes leaves an empty file or the start
    /// of the document. Neither parses, and both count as no result: the
    /// writer is recorded as `cancelled`, and nothing is read out of the
    /// part that was written.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_stop_treats_a_partly_written_result_as_no_result() {
        let whole = json!({"disposition": "exited", "exitCode": 0, "stdout": "done\n"}).to_string();
        for (case, written) in [
            ("empty", 0),
            ("one byte", 1),
            ("half", whole.len() / 2),
            ("all but the last byte", whole.len() - 1),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (mut host, mission, start_id, leaf) = host_with_started_writer(dir.path(), case);
            let scratch = dir.path().join("scratch");
            fs::create_dir(&scratch).unwrap();
            fs::write(scratch.join("result.json"), &whole.as_bytes()[..written]).unwrap();
            let mut running = running_active(scratch.clone());
            running.cgroup = leaf;
            let session = host.linux.as_mut().unwrap();
            session.active.insert(start_id.clone(), running);

            host.stop_confined_linux_writers(&mission).unwrap();

            let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
            assert_eq!(effect.state, "completed", "{case}");
            let receipt: Value =
                serde_json::from_str(effect.receipt_json.as_deref().unwrap()).unwrap();
            assert_eq!(
                receipt,
                cancelled_writer_receipt(&start_id, &effect.payload_hash),
                "{case}"
            );
            assert!(
                !host
                    .linux
                    .as_ref()
                    .unwrap()
                    .stopping
                    .contains_key(&start_id),
                "{case}"
            );
        }
    }

    /// The result is read after the kill, not at the poll. The supervisor
    /// here writes its result only once its stdin is closed, which is what
    /// taking it off the supervisor does. That is the helper when the stop
    /// ends the workload: it reports `cancelled` itself, with the output so
    /// far. It is also a writer that finishes between the poll and the
    /// kill. Each gets the receipt of the result it wrote.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_stop_reads_the_result_the_supervisor_writes_once_it_is_stopped() {
        for (case, result) in [
            (
                "the stop ended it",
                json!({"disposition": "cancelled", "exitCode": null, "stdout": "so far\n"}),
            ),
            (
                "it finished after the poll",
                json!({"disposition": "exited", "exitCode": 0, "stdout": "done\n"}),
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (mut host, mission, start_id, leaf) = host_with_started_writer(dir.path(), case);
            let scratch = dir.path().join("scratch");
            fs::create_dir(&scratch).unwrap();
            let mut writer = writes_result_when_stopped(scratch.clone(), &result.to_string());
            writer.cgroup = leaf.clone();
            let session = host.linux.as_mut().unwrap();
            session.active.insert(start_id.clone(), writer);
            assert!(!scratch.join("result.json").exists(), "{case}");

            host.stop_confined_linux_writers(&mission).unwrap();

            let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
            assert_eq!(effect.state, "completed", "{case}");
            let receipt: Value =
                serde_json::from_str(effect.receipt_json.as_deref().unwrap()).unwrap();
            assert_eq!(
                receipt,
                captured_receipt(&start_id, &effect.payload_hash, &result, &leaf),
                "{case}"
            );
            assert_eq!(receipt["disposition"], result["disposition"], "{case}");
            assert!(
                !host
                    .linux
                    .as_ref()
                    .unwrap()
                    .stopping
                    .contains_key(&start_id),
                "{case}"
            );
        }
    }

    /// The retried pass decides the receipt as the first one would have.
    /// The stop takes a writer that had written its result and not
    /// announced it, the pass fails before the row is settled, and the next
    /// pass records that result. It used to record `cancelled`.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_stop_retried_after_a_pass_that_failed_early_records_the_result_the_writer_left() {
        let dir = tempfile::tempdir().unwrap();
        let (mut host, mission, start_id, leaf) = host_with_started_writer(dir.path(), "retried");
        let scratch = dir.path().join("scratch");
        fs::create_dir(&scratch).unwrap();
        let result = json!({"disposition": "exited", "exitCode": 0});
        fs::write(scratch.join("result.json"), result.to_string()).unwrap();
        let mut unannounced = running_active(scratch.clone());
        unannounced.cgroup = leaf.clone();
        let session = host.linux.as_mut().unwrap();
        session.active.insert(start_id.clone(), unannounced);
        // The proof of the first pass cannot read the leaf.
        fs::remove_file(leaf.path.join("cgroup.events")).unwrap();

        let error = host.stop_confined_linux_writers(&mission).unwrap_err();
        assert!(
            error.to_string().contains("cannot read cgroup.events"),
            "{error}"
        );
        let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
        assert_eq!(effect.state, "running");
        assert!(effect.receipt_json.is_none());
        assert!(
            host.linux
                .as_ref()
                .unwrap()
                .stopping
                .contains_key(&start_id)
        );
        // Nothing was decided yet, so the result is still there to read.
        assert!(scratch.join("result.json").exists());

        fs::write(leaf.path.join("cgroup.events"), "populated 0\n").unwrap();
        host.stop_confined_linux_writers(&mission).unwrap();

        let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
        assert_eq!(effect.state, "completed");
        let receipt: Value = serde_json::from_str(effect.receipt_json.as_deref().unwrap()).unwrap();
        assert_eq!(
            receipt,
            captured_receipt(&start_id, &effect.payload_hash, &result, &leaf)
        );
        assert!(
            !host
                .linux
                .as_ref()
                .unwrap()
                .stopping
                .contains_key(&start_id)
        );
    }

    /// A receipt is written only under a proof that the leaf is empty, and
    /// that holds for a captured receipt as it does for `cancelled`. The
    /// writer here had written its result and not announced it, so the stop
    /// takes it. Its leaf cannot be proved: it is gone, or another directory
    /// stands at its path. Neither proof of the pass is `proven`, so the
    /// result is not made a receipt. The row is quarantined, the result stays
    /// where the supervisor left it, and the row blocks a pause and a cancel.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_stop_writes_no_receipt_while_the_leaf_is_not_proved_empty() {
        for case in ["gone", "replaced"] {
            let dir = tempfile::tempdir().unwrap();
            let (mut host, mission, start_id, leaf) = host_with_started_writer(dir.path(), case);
            let scratch = dir.path().join("scratch");
            fs::create_dir(&scratch).unwrap();
            let result = json!({"disposition": "exited", "exitCode": 0, "stdout": "done\n"});
            fs::write(scratch.join("result.json"), result.to_string()).unwrap();
            let mut unannounced = running_active(scratch.clone());
            unannounced.cgroup = leaf.clone();
            let session = host.linux.as_mut().unwrap();
            session.active.insert(start_id.clone(), unannounced);
            if case == "gone" {
                fs::remove_dir_all(&leaf.path).unwrap();
            } else {
                // The recorded leaf still exists under another name, so the
                // directory made at its path is a different one.
                fs::rename(&leaf.path, dir.path().join("moved-leaf")).unwrap();
                fs::create_dir(&leaf.path).unwrap();
                fs::write(leaf.path.join("cgroup.events"), "populated 0\n").unwrap();
            }

            host.stop_confined_linux_writers(&mission).unwrap();

            let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
            assert_eq!(effect.state, "uncertain", "{case}");
            assert!(effect.receipt_json.is_none(), "{case}");
            let proof: Value =
                serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap();
            assert_eq!(proof["proven"], false, "{case}: {proof}");
            assert!(
                !host.linux.as_ref().unwrap().active.contains_key(&start_id),
                "{case}"
            );
            // Nothing was decided, so nothing was read out of the result.
            assert_eq!(
                fs::read_to_string(scratch.join("result.json")).unwrap(),
                result.to_string(),
                "{case}"
            );
            // The row holds a pause back, and a cancel as well: this pass
            // proved nothing about its leaf.
            assert!(host.store.ops_blocked(&mission).unwrap(), "{case}");
            assert!(host.cancel_blocked(&mission).unwrap(), "{case}");
            assert!(!host.cancel_quiescent.contains(&start_id), "{case}");
        }
    }

    /// The entry stays in `stopping` when the write of the receipt fails,
    /// and the scratch directory stays with it, so the retry decides the
    /// receipt again from the same result. The leaf is proved empty in the
    /// first pass here, and the ledger refuses the write. The two earlier
    /// retry tests fail at the proof, before a receipt is decided.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_stop_whose_receipt_write_fails_decides_the_receipt_again_on_the_retry() {
        for case in ["it left a result", "it left none"] {
            let left_a_result = case == "it left a result";
            let dir = tempfile::tempdir().unwrap();
            let (mut host, mission, start_id, leaf) = host_with_started_writer(dir.path(), case);
            let scratch = dir.path().join("scratch");
            fs::create_dir(&scratch).unwrap();
            let result = json!({"disposition": "exited", "exitCode": 0, "stdout": "done\n"});
            if left_a_result {
                fs::write(scratch.join("result.json"), result.to_string()).unwrap();
            }
            let mut writer = running_active(scratch.clone());
            writer.cgroup = leaf.clone();
            let session = host.linux.as_mut().unwrap();
            session.active.insert(start_id.clone(), writer);
            let ledger = rusqlite::Connection::open(dir.path().join("mission.sqlite")).unwrap();
            ledger
                .execute_batch(
                    "CREATE TRIGGER refuse_receipt BEFORE UPDATE OF state ON linux_execution_effects
                     WHEN NEW.state='completed'
                     BEGIN SELECT RAISE(ABORT, 'injected receipt write failure'); END;",
                )
                .unwrap();

            let error = host.stop_confined_linux_writers(&mission).unwrap_err();
            assert_eq!(error.category(), "storage_failed", "{case}: {error}");
            let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
            assert_eq!(effect.state, "running", "{case}");
            assert!(effect.receipt_json.is_none(), "{case}");
            // The leaf was proved before the write was tried.
            let proof: Value =
                serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap();
            assert_eq!(proof["proven"], true, "{case}: {proof}");
            assert!(
                host.linux
                    .as_ref()
                    .unwrap()
                    .stopping
                    .contains_key(&start_id),
                "{case}"
            );
            // What the writer left is still there for the retry to read.
            assert_eq!(
                scratch.join("result.json").exists(),
                left_a_result,
                "{case}"
            );

            ledger.execute_batch("DROP TRIGGER refuse_receipt").unwrap();
            host.stop_confined_linux_writers(&mission).unwrap();

            let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
            assert_eq!(effect.state, "completed", "{case}");
            let receipt: Value =
                serde_json::from_str(effect.receipt_json.as_deref().unwrap()).unwrap();
            let expected = if left_a_result {
                captured_receipt(&start_id, &effect.payload_hash, &result, &leaf)
            } else {
                cancelled_writer_receipt(&start_id, &effect.payload_hash)
            };
            assert_eq!(receipt, expected, "{case}");
            assert!(
                !host
                    .linux
                    .as_ref()
                    .unwrap()
                    .stopping
                    .contains_key(&start_id),
                "{case}"
            );
            if left_a_result {
                assert!(!scratch.exists(), "{case}");
            }
        }
    }

    /// No proper prefix of a result document is a result. The helper writes
    /// the document in place as one compact JSON object, so its last byte is
    /// the closing brace and a reader can meet any shorter length. The test
    /// above sends four lengths through a whole stop. This one reads every
    /// length with the reader the stop uses. The document has the fields the
    /// helper writes. Its output holds what would end the document early for
    /// a reader that took less than the whole file: a quote and a brace, a
    /// backslash before them, a whole object, an object inside the document,
    /// and characters longer than one byte.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_stop_takes_no_proper_prefix_of_a_result_as_a_result() {
        let dir = tempfile::tempdir().unwrap();
        let taken = TakenWriter {
            scratch: dir.path().to_path_buf(),
            cgroup: CgroupIdentity {
                path: dir.path().join("leaf"),
                dev: 1,
                ino: 1,
                boot_id: "test-boot".into(),
            },
        };
        let result = json!({
            "disposition": "exited",
            "exitCode": 0,
            "stdout": "done \"} {\"disposition\":\"exited\"} \\\"}\n\u{e9}\u{4e16}\u{1f512}",
            "stderr": "",
            "stdoutTruncated": false,
            "stderrTruncated": false,
            "helper": {"ok": true, "disposition": "written"},
            "workloadEntered": true,
            "settle": true,
            "pidsMaxEvents": 0,
            "oomKills": 0,
            "quiescenceProven": true,
            "quiescenceReason": "populated 0",
        });
        // As the helper's `write_result` serializes it.
        let whole = serde_json::to_string(&result).unwrap();
        assert!(whole.ends_with('}'), "{whole}");
        let file = dir.path().join("result.json");
        let bare = cancelled_writer_receipt("op", "hash");

        // No file at all.
        assert_eq!(
            stopped_writer_receipt("op", "hash", &taken),
            (bare.clone(), false)
        );
        for written in 0..whole.len() {
            fs::write(&file, &whole.as_bytes()[..written]).unwrap();
            assert_eq!(
                stopped_writer_receipt("op", "hash", &taken),
                (bare.clone(), false),
                "{written} of {} bytes",
                whole.len()
            );
        }
        // Only the whole document is a result.
        fs::write(&file, &whole).unwrap();
        assert_eq!(
            stopped_writer_receipt("op", "hash", &taken),
            (captured_receipt("op", "hash", &result, &taken.cgroup), true)
        );
    }

    /// #242. The host died with a writer row nobody had quarantined, and the
    /// next process cancels at once, with no reconcile before it. The pass
    /// that proves the leaf empty also lets the cancel confirm. The row is
    /// quarantined and gets no receipt: the writer may have finished. A
    /// `write_file` that had entered, and a start that was released and never
    /// reported entry, used to need a second pass.
    ///
    /// The two calls are those `dispatch_confined_stops` makes, in its order.
    /// `sigkill_windows` covers the whole cancel against the real bridge.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_first_cancel_after_a_host_death_settles_over_any_released_writer() {
        for case in [
            "entered start",
            "released start",
            "entered write",
            "released write",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (mut host, mission, id, leaf) = reopened_over_a_writer(dir.path(), case);
            admit_as_operator(&mut host, &mission, crate::CommandBody::Cancel);

            host.stop_confined_linux_writers(&mission).unwrap();
            assert!(leaf.path.join("cgroup.kill").exists(), "{case}");
            host.reconcile_execution(&mission).unwrap();

            assert!(!host.cancel_blocked(&mission).unwrap(), "{case}");
            let effect = host.store.linux_effect(&id).unwrap().unwrap();
            assert_eq!(effect.state, "uncertain", "{case}");
            assert!(effect.receipt_json.is_none(), "{case}");
            let proof: Value =
                serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap();
            assert_eq!(proof["proven"], true, "{case}: {proof}");
            // Everything but the cancel gate still reads it as unresolved.
            assert!(host.store.ops_blocked(&mission).unwrap(), "{case}");
        }
    }

    /// The other side of #242. The same rows keep a pause blocked, since a
    /// paused mission can be resumed. A cancel is still held by a row whose
    /// leaf cannot be proved, and the mission stays in `cancelling`. An
    /// intent that was never released is left to the reconcile, which
    /// settles it as not applied.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_first_stop_after_a_host_death_excuses_only_a_proved_cancel() {
        for case in ["released start", "entered write"] {
            let dir = tempfile::tempdir().unwrap();
            let (mut host, mission, id, _) = reopened_over_a_writer(dir.path(), case);
            admit_as_operator(&mut host, &mission, crate::CommandBody::Pause);
            host.stop_confined_linux_writers(&mission).unwrap();
            host.reconcile_execution(&mission).unwrap();
            let effect = host.store.linux_effect(&id).unwrap().unwrap();
            assert_eq!(effect.state, "uncertain", "{case}");
            assert!(effect.receipt_json.is_none(), "{case}");
            assert!(host.store.ops_blocked(&mission).unwrap(), "{case}");
            assert!(!host.cancel_quiescent.contains(&id), "{case}");

            let dir = tempfile::tempdir().unwrap();
            let (mut host, mission, id, leaf) = reopened_over_a_writer(dir.path(), case);
            fs::remove_dir_all(&leaf.path).unwrap();
            admit_as_operator(&mut host, &mission, crate::CommandBody::Cancel);
            host.stop_confined_linux_writers(&mission).unwrap();
            assert_eq!(
                host.store.load_mission(&mission).unwrap().phase,
                Phase::Cancelling,
                "{case}"
            );
            let effect = host.store.linux_effect(&id).unwrap().unwrap();
            assert_eq!(effect.state, "uncertain", "{case}");
            assert!(effect.receipt_json.is_none(), "{case}");
            assert!(host.cancel_blocked(&mission).unwrap(), "{case}");
        }

        let dir = tempfile::tempdir().unwrap();
        let (mut host, mission, id, _) = reopened_over_a_writer(dir.path(), "prepared start");
        admit_as_operator(&mut host, &mission, crate::CommandBody::Cancel);
        host.stop_confined_linux_writers(&mission).unwrap();
        let effect = host.store.linux_effect(&id).unwrap().unwrap();
        assert_eq!(effect.state, "prepared");
        assert!(!host.cancel_quiescent.contains(&id));
    }

    /// The leaf of a writer that never reported entry is empty also while its
    /// supervisor has still to read GO and start it. The cancel does not
    /// confirm over that leaf until the supervisor is gone.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_cancel_waits_for_the_supervisor_of_a_writer_that_never_entered() {
        let dir = tempfile::tempdir().unwrap();
        let (mut host, mission, id, _) = reopened_over_a_writer(dir.path(), "released start");
        // Stands in for a supervisor that has not come to its GO.
        let mut supervisor = Command::new("sleep").arg("60").spawn().unwrap();
        let start = start_time(supervisor.id()).unwrap();
        rusqlite::Connection::open(dir.path().join("mission.sqlite"))
            .unwrap()
            .execute(
                "UPDATE linux_execution_effects SET launcher_pid=?1, launcher_start=?2",
                rusqlite::params![supervisor.id(), start],
            )
            .unwrap();
        admit_as_operator(&mut host, &mission, crate::CommandBody::Cancel);

        host.stop_confined_linux_writers(&mission).unwrap();
        host.reconcile_execution(&mission).unwrap();
        assert!(host.cancel_blocked(&mission).unwrap());
        assert_eq!(
            host.store.load_mission(&mission).unwrap().phase,
            Phase::Cancelling
        );

        // It ends while the next cancel waits for it, and that one settles.
        let end = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            supervisor.kill().unwrap();
            supervisor.wait().unwrap();
        });
        host.stop_confined_linux_writers(&mission).unwrap();
        host.reconcile_execution(&mission).unwrap();
        end.join().unwrap();
        assert!(!host.cancel_blocked(&mission).unwrap());
        let effect = host.store.linux_effect(&id).unwrap().unwrap();
        assert_eq!(effect.state, "uncertain");
        assert!(effect.receipt_json.is_none());
    }

    /// A supervisor can be left waiting for the output of something in the
    /// leaf after its launcher is dead. Only the kill of the leaf ends it, so
    /// the pass that waits for the supervisor makes that kill first.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_first_cancel_ends_a_supervisor_that_waits_for_its_leaf() {
        let dir = tempfile::tempdir().unwrap();
        let (mut host, mission, id, leaf) = reopened_over_a_writer(dir.path(), "released start");
        assert!(!leaf.path.join("cgroup.kill").exists());
        let mut supervisor = Command::new("sh")
            .args(["-c", "while [ ! -e \"$0\" ]; do sleep 0.01; done"])
            .arg(leaf.path.join("cgroup.kill"))
            .spawn()
            .unwrap();
        let start = start_time(supervisor.id()).unwrap();
        rusqlite::Connection::open(dir.path().join("mission.sqlite"))
            .unwrap()
            .execute(
                "UPDATE linux_execution_effects SET launcher_pid=?1, launcher_start=?2",
                rusqlite::params![supervisor.id(), start],
            )
            .unwrap();
        admit_as_operator(&mut host, &mission, crate::CommandBody::Cancel);
        host.stop_confined_linux_writers(&mission).unwrap();
        host.reconcile_execution(&mission).unwrap();
        let blocked = host.cancel_blocked(&mission).unwrap();
        let _ = supervisor.kill();
        supervisor.wait().unwrap();
        assert!(!blocked);
        let effect = host.store.linux_effect(&id).unwrap().unwrap();
        assert_eq!(effect.state, "uncertain");
        assert!(effect.receipt_json.is_none());
    }

    /// A row migrated from a ledger older than v8 is marked released and names
    /// no supervisor. There is nothing to wait for, and the empty leaf is the
    /// proof, or its mission could never be cancelled.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_cancel_settles_over_a_migrated_row_that_names_no_supervisor() {
        let dir = tempfile::tempdir().unwrap();
        let (mut host, mission, id, leaf) = reopened_over_a_writer(dir.path(), "released start");
        rusqlite::Connection::open(dir.path().join("mission.sqlite"))
            .unwrap()
            .execute(
                "UPDATE linux_execution_effects SET launcher_pid=NULL, launcher_start=NULL",
                [],
            )
            .unwrap();
        admit_as_operator(&mut host, &mission, crate::CommandBody::Cancel);
        host.stop_confined_linux_writers(&mission).unwrap();
        host.reconcile_execution(&mission).unwrap();
        assert!(leaf.path.join("cgroup.kill").exists());
        assert!(!host.cancel_blocked(&mission).unwrap());
        let effect = host.store.linux_effect(&id).unwrap().unwrap();
        assert_eq!(effect.state, "uncertain");
        assert!(effect.receipt_json.is_none());
    }

    /// A verifier row is not a writer. The first cancel leaves it to the
    /// reconcile and is blocked by it.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_first_cancel_does_not_excuse_a_verifier_row() {
        let dir = tempfile::tempdir().unwrap();
        let (mut host, mission, id, _) = reopened_over_a_writer(dir.path(), "entered start");
        rusqlite::Connection::open(dir.path().join("mission.sqlite"))
            .unwrap()
            .execute(
                "UPDATE linux_execution_effects
                 SET request_json=json_set(request_json, '$.kind', 'verifier')",
                [],
            )
            .unwrap();
        admit_as_operator(&mut host, &mission, crate::CommandBody::Cancel);
        host.stop_confined_linux_writers(&mission).unwrap();
        let effect = host.store.linux_effect(&id).unwrap().unwrap();
        assert_eq!(effect.state, "entered");
        assert!(!host.cancel_quiescent.contains(&id));
        host.reconcile_execution(&mission).unwrap();
        assert!(host.cancel_blocked(&mission).unwrap());
    }

    /// The next owner of a ledger whose host died with one verifier row that
    /// was released and had not reported entry. `supervisor` is what the
    /// release stored, a pid and its start time, or nothing for a row
    /// migrated from a ledger older than v8.
    #[cfg(all(test, feature = "pi-contract"))]
    fn reopened_over_a_released_verifier(
        dir: &Path,
        supervisor: Option<(u32, String)>,
    ) -> (Host, String, String, CgroupIdentity) {
        let (host, mission, id, leaf) = reopened_over_a_writer(dir, "released start");
        let (pid, start) = supervisor.unzip();
        rusqlite::Connection::open(dir.join("mission.sqlite"))
            .unwrap()
            .execute(
                "UPDATE linux_execution_effects
                 SET request_json=json_set(request_json, '$.kind', 'verifier'),
                     launcher_pid=?1, launcher_start=?2",
                rusqlite::params![pid, start],
            )
            .unwrap();
        (host, mission, id, leaf)
    }

    /// #256. The leaf of a verifier that was released and never reported
    /// entry is empty also while its supervisor has still to read GO and
    /// start it. The reconcile used to record such a row as `not_applied` on
    /// that empty leaf. It now waits for the supervisor, as the stop path
    /// does for a writer: while the supervisor is there the row is
    /// quarantined with an unproven leaf, and once it is gone the row
    /// settles.
    ///
    /// The mission's phase is asserted after the first reconcile only, and
    /// it shows little here: this ledger is the default runtime's, on which
    /// any prepared row puts the mission in `needs_attention` before the
    /// Linux reconcile runs (`reconcile_execution_mode`). That a confined
    /// mission stays in `needs_attention` once the row settles is not
    /// asserted by this test or by another.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_reconcile_waits_for_the_supervisor_of_a_verifier_that_never_entered() {
        let dir = tempfile::tempdir().unwrap();
        // Stands in for a supervisor that has not come to its GO.
        let mut supervisor = Command::new("sleep").arg("60").spawn().unwrap();
        let named = (supervisor.id(), start_time(supervisor.id()).unwrap());
        let (mut host, mission, id, _) = reopened_over_a_released_verifier(dir.path(), Some(named));

        host.reconcile_execution(&mission).unwrap();
        let effect = host.store.linux_effect(&id).unwrap().unwrap();
        let proof: Value =
            serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap();
        assert_eq!(effect.state, "uncertain", "{proof}");
        assert!(effect.receipt_json.is_none());
        assert_eq!(proof["proven"], false, "{proof}");
        assert_eq!(proof["reason"], "supervisor_alive", "{proof}");
        assert!(host.store.ops_blocked(&mission).unwrap());
        // As for any verifier leaf that is not proved empty, the mission
        // needs attention and stays blocked.
        let snapshot = host.snapshot(&mission).unwrap();
        assert_eq!(snapshot.phase, Phase::NeedsAttention);
        assert_eq!(
            snapshot.attention_reason.as_deref(),
            Some("execution_uncertain")
        );
        assert!(snapshot.execution_blocked);

        // It ends while the next reconcile waits for it, and that one settles.
        let end = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            supervisor.kill().unwrap();
            supervisor.wait().unwrap();
        });
        host.reconcile_execution(&mission).unwrap();
        end.join().unwrap();
        let effect = host.store.linux_effect(&id).unwrap().unwrap();
        assert_eq!(effect.state, "not_applied");
        assert!(effect.receipt_json.is_none());
        let proof: Value =
            serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap();
        assert_eq!(proof["proven"], true, "{proof}");
    }

    /// #256, the proof after the wait. While the reconcile waits for the
    /// supervisor of a verifier that never reported entry, that supervisor
    /// can put its launcher in the leaf and end: the supervisor of a dead
    /// host ends at its entry announcement, before it stops what it started.
    /// The proof made on the empty leaf before the wait is stale then. So
    /// the reconcile proves again once the supervisor is gone, and that
    /// proof kills what the supervisor left. Only then is the row recorded
    /// as `not_applied`. This test fails when the proof made before the wait
    /// is returned in its place.
    ///
    /// The leaf is a real cgroup, because the kill has to be the kernel's.
    /// So the test needs a delegated cgroup (`SWITCHYARD_CGROUP_ROOT`) and
    /// fails without one, as the Linux execution suite does.
    ///
    /// No sleep orders it. A process enters the leaf only after the
    /// reconcile has been seen to read the leaf's `cgroup.events` (an
    /// inotify event on that file), and the stand-in supervisor is ended
    /// after that. Had anything been in the leaf before that read,
    /// `pids.peak` would not be 0. If the read is never seen, nothing enters
    /// the leaf, the stand-in stays and the row is left unproven, which
    /// fails the test.
    ///
    /// By reading, the reconcile reads the leaf once before it waits. Were
    /// it to read it twice, the second read would find the process, and this
    /// test would no longer tell the two proofs apart.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_reconcile_proves_a_verifier_again_after_the_supervisor_it_waited_for_is_gone() {
        use rustix::fs::inotify;
        use std::io::Read;
        use std::os::unix::process::ExitStatusExt;
        use std::sync::atomic::{AtomicBool, Ordering};

        /// Ends what the test started and removes the leaf, also when an
        /// assertion fails.
        struct Leaf {
            path: PathBuf,
            process: Child,
        }
        impl Drop for Leaf {
            fn drop(&mut self) {
                let _ = self.process.kill();
                let _ = self.process.wait();
                let _ = fs::write(self.path.join("cgroup.kill"), "1\n");
                for _ in 0..200 {
                    if fs::remove_dir(&self.path).is_ok() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        let populated = |events: &str| -> Option<String> {
            events
                .lines()
                .find_map(|line| line.strip_prefix("populated ").map(str::to_string))
        };

        let root = std::env::var("SWITCHYARD_CGROUP_ROOT")
            .expect("SWITCHYARD_CGROUP_ROOT is required: this test kills a real cgroup leaf");
        let root = fs::canonicalize(root).unwrap();
        let dir = tempfile::tempdir().unwrap();
        // Stands in for a supervisor that has not come to its GO.
        let mut supervisor = Command::new("sleep").arg("60").spawn().unwrap();
        let named = (supervisor.id(), start_time(supervisor.id()).unwrap());
        let (mut host, mission, id, _) = reopened_over_a_released_verifier(dir.path(), Some(named));
        let config = LinuxExecutionConfig {
            cgroup_root: root.clone(),
            ..host.linux.as_ref().unwrap().config.clone()
        };
        host.linux = Some(LinuxSession::new(config));
        let name = format!("t256-{}-{}", std::process::id(), crate::domain::now_ms());
        let identity = cgroup::create_leaf(&root, &name).unwrap();
        let mut leaf = Leaf {
            path: identity.path.clone(),
            // Not in the leaf yet.
            process: Command::new("sleep").arg("60").spawn().unwrap(),
        };
        rusqlite::Connection::open(dir.path().join("mission.sqlite"))
            .unwrap()
            .execute(
                "UPDATE linux_execution_effects
                 SET cgroup_path=?1, cgroup_dev=?2, cgroup_ino=?3, boot_id=?4",
                rusqlite::params![
                    identity.path.to_str().unwrap(),
                    i64::try_from(identity.dev).unwrap(),
                    i64::try_from(identity.ino).unwrap(),
                    identity.boot_id
                ],
            )
            .unwrap();

        let watch = inotify::init(inotify::CreateFlags::CLOEXEC).unwrap();
        inotify::add_watch(
            &watch,
            identity.path.join("cgroup.events"),
            inotify::WatchFlags::CLOSE_NOWRITE,
        )
        .unwrap();
        let mut watch = fs::File::from(watch);
        let returned = std::sync::Arc::new(AtomicBool::new(false));
        let (path, over, entering) = (identity.path.clone(), returned.clone(), leaf.process.id());
        // What the supervisor of a dead host does once it has read GO, from
        // the reconcile's first read of the leaf on: it puts a process in
        // the leaf and ends.
        let supervisor_acts = std::thread::spawn(move || {
            let mut event = [0u8; 64];
            let seen = watch.read(&mut event).unwrap();
            assert_ne!(seen, 0, "the watch on the leaf ended");
            if over.load(Ordering::SeqCst) {
                let _ = supervisor.kill();
                let _ = supervisor.wait();
                return None;
            }
            let peak = fs::read_to_string(path.join("pids.peak")).unwrap();
            fs::write(path.join("cgroup.procs"), entering.to_string()).unwrap();
            supervisor.kill().unwrap();
            supervisor.wait().unwrap();
            Some(peak)
        });

        host.reconcile_execution(&mission).unwrap();
        returned.store(true, Ordering::SeqCst);
        // The leaf as the reconcile left it. This read also wakes the thread
        // above, should it never have seen one.
        let events = fs::read_to_string(identity.path.join("cgroup.events")).unwrap();
        let procs = fs::read_to_string(identity.path.join("cgroup.procs")).unwrap();
        let effect = host.store.linux_effect(&id).unwrap().unwrap();
        let peak = supervisor_acts.join().unwrap().expect(
            "the reconcile returned and was never seen to read the leaf, so nothing entered it",
        );
        assert_eq!(
            peak.trim(),
            "0",
            "a process was in the leaf before the reconcile first read it"
        );
        assert_eq!(
            (populated(&events).as_deref(), procs.as_str()),
            (Some("0"), ""),
            "the reconcile returned over a process in the leaf, on a proof made before \
             the supervisor was gone, and left the row {}",
            effect.state
        );
        // The process did enter the leaf, and the kernel killed it there.
        let peak = fs::read_to_string(identity.path.join("pids.peak")).unwrap();
        assert_ne!(peak.trim(), "0", "nothing entered the leaf");
        let status = leaf.process.wait().unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL), "{status:?}");

        assert_eq!(effect.state, "not_applied");
        assert!(effect.receipt_json.is_none());
        let proof: Value =
            serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap();
        assert_eq!(
            (proof["proven"].as_bool(), proof["populated"].as_u64()),
            (Some(true), Some(0)),
            "{proof}"
        );
    }

    /// The same row whose supervisor is gone settles on the first reconcile,
    /// as it did. So does a row migrated from a ledger older than v8, which
    /// names no supervisor: there is nothing to wait for.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_reconcile_settles_a_released_verifier_with_no_supervisor_left() {
        for case in ["its supervisor has ended", "it names no supervisor"] {
            let dir = tempfile::tempdir().unwrap();
            let named = (case == "its supervisor has ended").then(|| {
                let mut ended = Command::new("sleep").arg("60").spawn().unwrap();
                let named = (ended.id(), start_time(ended.id()).unwrap());
                ended.kill().unwrap();
                ended.wait().unwrap();
                named
            });
            let (mut host, mission, id, _) = reopened_over_a_released_verifier(dir.path(), named);

            let started = std::time::Instant::now();
            host.reconcile_execution(&mission).unwrap();
            assert!(started.elapsed() < Duration::from_secs(4), "{case}");
            let effect = host.store.linux_effect(&id).unwrap().unwrap();
            assert_eq!(effect.state, "not_applied", "{case}");
            assert!(effect.receipt_json.is_none(), "{case}");
            let proof: Value =
                serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap();
            assert_eq!(proof["proven"], true, "{case}: {proof}");
        }
    }

    /// A process an agent cancels keeps its own end when it had one (#246).
    /// `finished` had exited and nothing had polled it. `unannounced` had
    /// written its result and not said so. `ended late` writes its result
    /// once its supervisor is told to stop. Each was recorded as a bare
    /// `cancelled`.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_process_cancel_keeps_the_result_a_process_left() {
        for case in ["finished", "unannounced", "ended late"] {
            let dir = tempfile::tempdir().unwrap();
            let (mut host, mission, start_id, leaf) = host_with_started_writer(dir.path(), case);
            let scratch = dir.path().join("scratch");
            fs::create_dir(&scratch).unwrap();
            let result = json!({"disposition": "exited", "exitCode": 0, "stdout": "done\n"});
            if case != "ended late" {
                fs::write(scratch.join("result.json"), result.to_string()).unwrap();
            }
            let mut process = match case {
                "finished" => exited_active(scratch.clone()),
                "unannounced" => running_active(scratch.clone()),
                _ => writes_result_when_stopped(scratch.clone(), &result.to_string()),
            };
            process.cgroup = leaf.clone();
            let session = host.linux.as_mut().unwrap();
            session.active.insert(start_id.clone(), process);

            cancel_process(&mut host, &start_id, case);

            let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
            assert_eq!(effect.state, "completed", "{case}");
            let receipt: Value =
                serde_json::from_str(effect.receipt_json.as_deref().unwrap()).unwrap();
            assert_eq!(
                receipt,
                captured_receipt(&start_id, &effect.payload_hash, &result, &leaf),
                "{case}"
            );
            let proof: Value =
                serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap();
            assert_eq!(proof["proven"], true, "{case}: {proof}");
            assert!(!scratch.exists(), "{case}");
            assert!(!host.store.ops_blocked(&mission).unwrap(), "{case}");
        }
    }

    /// The process had exited and something it had started was still running.
    /// The poll keeps its result and cannot settle the row. The cancel kills
    /// what is left, and the row is settled with that result.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_process_cancel_settles_a_finished_process_that_left_descendants() {
        let dir = tempfile::tempdir().unwrap();
        let (mut host, mission, start_id, leaf) = host_with_started_writer(dir.path(), "left");
        let scratch = dir.path().join("scratch");
        fs::create_dir(&scratch).unwrap();
        let result = json!({"disposition": "exited", "exitCode": 3});
        fs::write(scratch.join("result.json"), result.to_string()).unwrap();
        let mut finished = exited_active(scratch);
        finished.cgroup = leaf.clone();
        let session = host.linux.as_mut().unwrap();
        session.active.insert(start_id.clone(), finished);
        // The leaf empties when it is killed, as a cgroup does.
        fs::write(leaf.path.join("cgroup.events"), "populated 1\n").unwrap();
        let path = leaf.path.clone();
        let kernel = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            while !path.join("cgroup.kill").exists() {
                assert!(std::time::Instant::now() < deadline, "no kill");
                std::thread::sleep(Duration::from_millis(1));
            }
            fs::write(path.join("cgroup.events"), "populated 0\n").unwrap();
        });

        cancel_process(&mut host, &start_id, "left");
        kernel.join().unwrap();

        let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
        assert_eq!(effect.state, "completed");
        let receipt: Value = serde_json::from_str(effect.receipt_json.as_deref().unwrap()).unwrap();
        assert_eq!(
            receipt,
            captured_receipt(&start_id, &effect.payload_hash, &result, &leaf)
        );
        let proof: Value =
            serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap();
        assert_eq!(proof["proven"], true, "{proof}");
        assert!(!host.store.ops_blocked(&mission).unwrap());
    }

    /// A process cancelled while it runs, whose supervisor leaves no result,
    /// is still `cancelled`.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_process_cancel_of_a_running_process_is_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let (mut host, _, start_id, leaf) = host_with_started_writer(dir.path(), "running");
        let scratch = dir.path().join("scratch");
        fs::create_dir(&scratch).unwrap();
        let mut running = running_active(scratch);
        running.cgroup = leaf;
        let session = host.linux.as_mut().unwrap();
        session.active.insert(start_id.clone(), running);

        cancel_process(&mut host, &start_id, "running");

        let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
        assert_eq!(effect.state, "completed");
        let receipt: Value = serde_json::from_str(effect.receipt_json.as_deref().unwrap()).unwrap();
        assert_eq!(
            receipt,
            cancelled_writer_receipt(&start_id, &effect.payload_hash)
        );
    }

    /// A process that ended with no readable result, and one an earlier owner
    /// launched, may have finished before the cancel. Neither is recorded as
    /// `cancelled`. The start is quarantined, as a status or a mission stop
    /// does it, and the cancel still reports that the leaf is empty.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_process_cancel_writes_no_receipt_for_an_end_it_does_not_know() {
        for case in ["missing", "unparseable", "earlier owner"] {
            let dir = tempfile::tempdir().unwrap();
            let (mut host, mission, start_id, leaf) = if case == "earlier owner" {
                reopened_over_a_writer(dir.path(), "entered start")
            } else {
                host_with_started_writer(dir.path(), case)
            };
            if case != "earlier owner" {
                let scratch = dir.path().join("scratch");
                fs::create_dir(&scratch).unwrap();
                if case == "unparseable" {
                    fs::write(scratch.join("result.json"), b"{").unwrap();
                }
                let mut finished = exited_active(scratch);
                finished.cgroup = leaf;
                let session = host.linux.as_mut().unwrap();
                session.active.insert(start_id.clone(), finished);
            }

            cancel_process(&mut host, &start_id, case);

            let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
            assert_eq!(effect.state, "uncertain", "{case}");
            assert!(effect.receipt_json.is_none(), "{case}");
            let proof: Value =
                serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap();
            assert_eq!(proof["proven"], true, "{case}: {proof}");
            let snapshot = host.snapshot(&mission).unwrap();
            assert_eq!(snapshot.phase, Phase::NeedsAttention, "{case}");
            assert!(snapshot.execution_blocked, "{case}");
        }
    }

    /// The agent's `process.cancel` of `start_id`, which has to report its
    /// own termination receipt.
    #[cfg(all(test, feature = "pi-contract"))]
    fn cancel_process(host: &mut Host, start_id: &str, case: &str) {
        let outcome = send_process_cancel(host, start_id, "cancel").0;
        let crate::PiEffectOutcome::Completed(receipt) = outcome else {
            panic!("{case}: {outcome:?}")
        };
        assert_eq!(receipt["disposition"], "cancelled", "{case}: {receipt}");
        assert_eq!(receipt["startOperationId"], start_id, "{case}: {receipt}");
        assert!(!host.linux_operation_live(start_id), "{case}");
    }

    /// #257. An earlier host launched the start and was killed after the
    /// release and before the entry. The leaf is empty also while the
    /// supervisor of that host has still to read GO and start the process, so
    /// `process.cancel` does not report an empty leaf until that supervisor is
    /// gone. It used to complete at once, with a receipt that says the leaf
    /// is empty.
    ///
    /// The cancel is refused like any cancel over an unproven leaf: it
    /// admitted nothing, and the start is left as it was. The refusal is
    /// final for its effect key. A cancel with a new key, sent once the
    /// supervisor is gone, completes. The start gets no receipt from it,
    /// since nobody saw how that launch ended.
    ///
    /// This calls the host with no bridge. A real bridge is expected to give
    /// up on the effect before the refusal is written, by a margin of
    /// milliseconds that nothing guarantees (`prove_cancelled_start`), so
    /// what a confined agent gets may not be what this test shows. The test
    /// does not fix the length of the wait either: it passes with a wait of
    /// zero and of one second, because its stand-in supervisor outlives
    /// both.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_process_cancel_waits_for_the_supervisor_of_a_start_that_never_entered() {
        let dir = tempfile::tempdir().unwrap();
        let (mut host, mission, start_id, _) = reopened_over_a_writer(dir.path(), "released start");
        // Stands in for a supervisor that has not come to its GO.
        let mut supervisor = Command::new("sleep").arg("60").spawn().unwrap();
        let start = start_time(supervisor.id()).unwrap();
        rusqlite::Connection::open(dir.path().join("mission.sqlite"))
            .unwrap()
            .execute(
                "UPDATE linux_execution_effects SET launcher_pid=?1, launcher_start=?2",
                rusqlite::params![supervisor.id(), start],
            )
            .unwrap();

        let (outcome, cancel_id) = send_process_cancel(&mut host, &start_id, "cancel");
        assert!(
            matches!(outcome, crate::PiEffectOutcome::Rejected),
            "{outcome:?}"
        );
        let cancel = host.store.linux_effect(&cancel_id).unwrap().unwrap();
        assert_eq!(cancel.state, "not_applied");
        assert!(cancel.receipt_json.is_none());
        let started = host.store.linux_effect(&start_id).unwrap().unwrap();
        assert_eq!(started.state, "prepared");
        assert!(started.released_at.is_some() && started.entered_at.is_none());
        assert!(started.receipt_json.is_none());
        assert!(host.store.ops_blocked(&mission).unwrap());

        supervisor.kill().unwrap();
        supervisor.wait().unwrap();
        // The same cancel is the same request. Its refusal is returned
        // again, and the leaf is not proved for it a second time.
        let (outcome, same) = send_process_cancel(&mut host, &start_id, "cancel");
        assert_eq!(same, cancel_id);
        assert!(
            matches!(outcome, crate::PiEffectOutcome::Rejected),
            "{outcome:?}"
        );
        let started = host.store.linux_effect(&start_id).unwrap().unwrap();
        assert_eq!(started.state, "prepared");
        let (outcome, _) = send_process_cancel(&mut host, &start_id, "cancel again");
        let crate::PiEffectOutcome::Completed(receipt) = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(receipt["disposition"], "cancelled", "{receipt}");
        assert_eq!(receipt["startOperationId"], start_id, "{receipt}");
        let started = host.store.linux_effect(&start_id).unwrap().unwrap();
        assert_eq!(started.state, "uncertain");
        assert!(started.receipt_json.is_none());
        let proof: Value =
            serde_json::from_str(started.quiescence_json.as_deref().unwrap()).unwrap();
        assert_eq!(proof["proven"], true, "{proof}");
    }

    /// The same start whose supervisor is gone is cancelled at once, as it
    /// was. So is a row migrated from a ledger older than v8, which names no
    /// supervisor: there is nothing to wait for.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_process_cancel_of_a_start_with_no_supervisor_left_completes_at_once() {
        for case in ["its supervisor has ended", "it names no supervisor"] {
            let dir = tempfile::tempdir().unwrap();
            // The fixture's row names a supervisor that no process is.
            let (mut host, mission, start_id, _) =
                reopened_over_a_writer(dir.path(), "released start");
            if case == "it names no supervisor" {
                rusqlite::Connection::open(dir.path().join("mission.sqlite"))
                    .unwrap()
                    .execute(
                        "UPDATE linux_execution_effects SET launcher_pid=NULL, launcher_start=NULL",
                        [],
                    )
                    .unwrap();
            }
            let began = std::time::Instant::now();
            cancel_process(&mut host, &start_id, case);
            assert!(began.elapsed() < Duration::from_secs(4), "{case}");
            let started = host.store.linux_effect(&start_id).unwrap().unwrap();
            assert_eq!(started.state, "uncertain", "{case}");
            assert!(started.receipt_json.is_none(), "{case}");
            assert_eq!(
                host.snapshot(&mission).unwrap().phase,
                Phase::NeedsAttention,
                "{case}"
            );
        }
    }

    /// The reconcile used to store `populated 0` as proven for a writer that
    /// an earlier host released and that never reported entry, at once and
    /// whatever its supervisor was doing. The leaf is empty also while that
    /// supervisor has still to start its launcher, and the launcher entered
    /// the leaf after the stored proof. The stored proof is now unproven
    /// until the supervisor is gone. The row is quarantined and blocks either
    /// way, as it did.
    ///
    /// The stop path made the same proof under #252, and the reconcile that
    /// follows it in `dispatch_confined_stops` then stored the early one over
    /// it. The last part runs those two calls.
    ///
    /// This does not fix the length of the wait: the stand-in supervisor
    /// outlives any. `linux_execution.rs` in the CLI tests runs the same
    /// reconcile over the real supervisor and a real leaf.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_reconcile_stores_no_proof_while_the_supervisor_of_a_released_writer_is_there() {
        let stored = |host: &Host, id: &str| -> Value {
            let effect = host.store.linux_effect(id).unwrap().unwrap();
            assert_eq!(effect.state, "uncertain");
            assert!(effect.receipt_json.is_none());
            serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap()
        };
        for case in ["released start", "released write"] {
            let dir = tempfile::tempdir().unwrap();
            let (mut host, mission, id, _) = reopened_over_a_writer(dir.path(), case);
            // Stands in for a supervisor that has not started its launcher.
            let mut supervisor = Command::new("sleep").arg("60").spawn().unwrap();
            let start = start_time(supervisor.id()).unwrap();
            rusqlite::Connection::open(dir.path().join("mission.sqlite"))
                .unwrap()
                .execute(
                    "UPDATE linux_execution_effects SET launcher_pid=?1, launcher_start=?2",
                    rusqlite::params![supervisor.id(), start],
                )
                .unwrap();

            host.reconcile_execution(&mission).unwrap();
            let proof = stored(&host, &id);
            assert_eq!(proof["proven"], false, "{case}: {proof}");
            assert_eq!(proof["reason"], "supervisor_alive", "{case}: {proof}");
            assert_eq!(
                host.snapshot(&mission).unwrap().phase,
                Phase::NeedsAttention,
                "{case}"
            );
            assert!(host.store.ops_blocked(&mission).unwrap(), "{case}");

            if case == "released start" {
                admit_as_operator(&mut host, &mission, crate::CommandBody::Cancel);
                host.stop_confined_linux_writers(&mission).unwrap();
                host.reconcile_execution(&mission).unwrap();
                assert!(host.cancel_blocked(&mission).unwrap());
                let proof = stored(&host, &id);
                assert_eq!(proof["proven"], false, "after a cancel: {proof}");
                assert_eq!(
                    proof["reason"], "supervisor_alive",
                    "after a cancel: {proof}"
                );
            }

            supervisor.kill().unwrap();
            supervisor.wait().unwrap();
            host.reconcile_execution(&mission).unwrap();
            let proof = stored(&host, &id);
            assert_eq!(proof["proven"], true, "{case}: {proof}");
            assert_eq!(proof["populated"], 0, "{case}: {proof}");
        }
    }

    /// The reconcile waits for nothing where no supervisor can still start
    /// the writer, and stores the proof it stored before: the supervisor the
    /// row names has ended, the row names none (a ledger older than v8), or
    /// the writer had entered, so its launcher was in the leaf that is
    /// killed.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_reconcile_proves_at_once_where_no_supervisor_can_start_the_writer() {
        for case in [
            "its supervisor has ended",
            "it names no supervisor",
            "it had entered",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let reached = if case == "it had entered" {
                "entered start"
            } else {
                "released start"
            };
            // The fixture's row names a supervisor that no process is.
            let (mut host, mission, id, _) = reopened_over_a_writer(dir.path(), reached);
            let ledger = rusqlite::Connection::open(dir.path().join("mission.sqlite")).unwrap();
            let mut supervisor = Command::new("sleep").arg("60").spawn().unwrap();
            if case == "it names no supervisor" {
                ledger
                    .execute(
                        "UPDATE linux_execution_effects SET launcher_pid=NULL, launcher_start=NULL",
                        [],
                    )
                    .unwrap();
            } else if case == "it had entered" {
                ledger
                    .execute(
                        "UPDATE linux_execution_effects SET launcher_pid=?1, launcher_start=?2",
                        rusqlite::params![supervisor.id(), start_time(supervisor.id()).unwrap()],
                    )
                    .unwrap();
            }
            let began = std::time::Instant::now();
            host.reconcile_execution(&mission).unwrap();
            let took = began.elapsed();
            supervisor.kill().unwrap();
            supervisor.wait().unwrap();
            assert!(took < Duration::from_secs(4), "{case}: {took:?}");
            let effect = host.store.linux_effect(&id).unwrap().unwrap();
            assert_eq!(effect.state, "uncertain", "{case}");
            assert!(effect.receipt_json.is_none(), "{case}");
            let proof: Value =
                serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap();
            assert_eq!(proof["proven"], true, "{case}: {proof}");
            assert_eq!(proof["populated"], 0, "{case}: {proof}");
        }
    }

    /// While the reconcile waits for the supervisor, that supervisor can put
    /// its launcher in the leaf and end. The proof the reconcile made on the
    /// empty leaf before the wait is then stale. So it proves again once the
    /// supervisor is gone, and that proof kills what the supervisor left.
    ///
    /// The supervisor of a dead host does leave its launcher running: it can
    /// end at its entry announcement, before it stops what it started.
    ///
    /// No sleep orders it. The leaf is filled, and the supervisor ended,
    /// only after the reconcile has been seen to read the leaf's
    /// `cgroup.events` (an inotify event on that file). Until then that file
    /// says `populated 0` and nothing has been killed, and the test asserts
    /// both. If that read is never seen, the leaf is never filled and the
    /// test fails.
    ///
    /// By reading, the reconcile reads the leaf once before it waits. Were
    /// it to read it twice, the second read would find the leaf filled, and
    /// this test would no longer tell the two proofs apart. It does not fix
    /// the length of the wait either: with a wait of zero its result depends
    /// on whether the supervisor has ended before the reconcile looks for it.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_reconcile_proves_again_after_the_supervisor_it_waited_for_is_gone() {
        use rustix::fs::inotify;
        use std::io::Read;
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let (mut host, mission, id, leaf) = reopened_over_a_writer(dir.path(), "released start");
        let mut supervisor = Command::new("sleep").arg("60").spawn().unwrap();
        let start = start_time(supervisor.id()).unwrap();
        rusqlite::Connection::open(dir.path().join("mission.sqlite"))
            .unwrap()
            .execute(
                "UPDATE linux_execution_effects SET launcher_pid=?1, launcher_start=?2",
                rusqlite::params![supervisor.id(), start],
            )
            .unwrap();
        assert!(!leaf.path.join("cgroup.kill").exists());
        let watch = inotify::init(inotify::CreateFlags::CLOEXEC).unwrap();
        inotify::add_watch(
            &watch,
            leaf.path.join("cgroup.events"),
            inotify::WatchFlags::CLOSE_NOWRITE,
        )
        .unwrap();
        let mut watch = fs::File::from(watch);
        let returned = std::sync::Arc::new(AtomicBool::new(false));
        let (path, over) = (leaf.path.clone(), returned.clone());
        // What the supervisor of a dead host does, from the reconcile's first
        // read of the leaf on: it fills the leaf and ends. The leaf empties
        // when it is killed, as a cgroup does.
        let leaf_and_supervisor = std::thread::spawn(move || {
            let mut event = [0u8; 64];
            let seen = watch.read(&mut event).unwrap();
            assert_ne!(seen, 0, "the watch on the leaf ended");
            if over.load(Ordering::SeqCst) {
                let _ = supervisor.kill();
                let _ = supervisor.wait();
                return None;
            }
            // The leaf as that first read found it.
            let first = (
                fs::read_to_string(path.join("cgroup.events")).unwrap(),
                path.join("cgroup.kill").exists(),
            );
            fs::write(path.join("cgroup.events"), "populated 1\n").unwrap();
            supervisor.kill().unwrap();
            supervisor.wait().unwrap();
            while !path.join("cgroup.kill").exists() {
                if over.load(Ordering::SeqCst) {
                    return Some(first);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            fs::write(path.join("cgroup.events"), "populated 0\n").unwrap();
            Some(first)
        });

        host.reconcile_execution(&mission).unwrap();
        returned.store(true, Ordering::SeqCst);
        // The leaf as the reconcile left it. This read also wakes the thread
        // above, should it never have seen one.
        let events = fs::read_to_string(leaf.path.join("cgroup.events")).unwrap();
        let first = leaf_and_supervisor.join().unwrap().expect(
            "the reconcile returned and was never seen to read the leaf, so the leaf was never filled",
        );
        assert_eq!(
            first,
            ("populated 0\n".to_string(), false),
            "the leaf was filled or killed before the reconcile first read it"
        );

        let effect = host.store.linux_effect(&id).unwrap().unwrap();
        assert_eq!(effect.state, "uncertain");
        let proof: Value =
            serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap();
        assert_eq!(proof["proven"], true, "{proof}");
        assert_eq!(proof["populated"], 0, "{proof}");
        assert_eq!(
            (leaf.path.join("cgroup.kill").exists(), events.as_str()),
            (true, "populated 0\n"),
            "the stored proof is the one made before the supervisor filled the leaf: {proof}"
        );
    }

    /// A supervisor that is still there after the wait can have put its
    /// launcher in the leaf during the wait: one whose workload is running
    /// stays alive, because it reads that workload's output before it stops
    /// it. The kill the reconcile made before the wait found the leaf empty.
    /// So the reconcile kills the leaf once more before it stores
    /// `supervisor_alive`, and returns over no process it has seen. The
    /// stored proof stays unproven: the supervisor can still start one.
    ///
    /// The leaf is a real cgroup, because the kill has to be the kernel's.
    /// So the test needs a delegated cgroup (`SWITCHYARD_CGROUP_ROOT`) and
    /// fails without one, as the Linux execution suite does.
    ///
    /// No sleep orders it. A process enters the leaf only after the
    /// reconcile has been seen to read the leaf's `cgroup.events` (an
    /// inotify event on that file). Had anything been in the leaf before
    /// that read, `pids.peak` would not be 0. If the read is never seen,
    /// nothing enters the leaf, which fails the test.
    ///
    /// By reading, the reconcile reads the leaf once before it waits. Were
    /// it to read it twice, the second read would find the process and the
    /// kill made before the wait would end it, and this test would no longer
    /// show the kill made after the wait.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_reconcile_kills_what_entered_the_leaf_before_it_stores_supervisor_alive() {
        use rustix::fs::inotify;
        use std::io::Read;
        use std::os::unix::process::ExitStatusExt;
        use std::sync::atomic::{AtomicBool, Ordering};

        /// Ends what the test started and removes the leaf, also when an
        /// assertion fails.
        struct Leaf {
            path: PathBuf,
            process: Child,
            supervisor: Child,
        }
        impl Drop for Leaf {
            fn drop(&mut self) {
                for child in [&mut self.process, &mut self.supervisor] {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                let _ = fs::write(self.path.join("cgroup.kill"), "1\n");
                for _ in 0..200 {
                    if fs::remove_dir(&self.path).is_ok() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        let populated = |events: &str| -> Option<String> {
            events
                .lines()
                .find_map(|line| line.strip_prefix("populated ").map(str::to_string))
        };

        let root = std::env::var("SWITCHYARD_CGROUP_ROOT")
            .expect("SWITCHYARD_CGROUP_ROOT is required: this test kills a real cgroup leaf");
        let root = fs::canonicalize(root).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (mut host, mission, id, _) = reopened_over_a_writer(dir.path(), "released start");
        let config = LinuxExecutionConfig {
            cgroup_root: root.clone(),
            ..host.linux.as_ref().unwrap().config.clone()
        };
        host.linux = Some(LinuxSession::new(config));
        let name = format!("tn2-{}-{}", std::process::id(), crate::domain::now_ms());
        let identity = cgroup::create_leaf(&root, &name).unwrap();
        let mut leaf = Leaf {
            path: identity.path.clone(),
            // Not in the leaf yet.
            process: Command::new("sleep").arg("60").spawn().unwrap(),
            // Stands in for a supervisor that outlives the wait.
            supervisor: Command::new("sleep").arg("60").spawn().unwrap(),
        };
        rusqlite::Connection::open(dir.path().join("mission.sqlite"))
            .unwrap()
            .execute(
                "UPDATE linux_execution_effects
                 SET cgroup_path=?1, cgroup_dev=?2, cgroup_ino=?3, boot_id=?4,
                     launcher_pid=?5, launcher_start=?6",
                rusqlite::params![
                    identity.path.to_str().unwrap(),
                    i64::try_from(identity.dev).unwrap(),
                    i64::try_from(identity.ino).unwrap(),
                    identity.boot_id,
                    leaf.supervisor.id(),
                    start_time(leaf.supervisor.id()).unwrap()
                ],
            )
            .unwrap();

        let watch = inotify::init(inotify::CreateFlags::CLOEXEC).unwrap();
        inotify::add_watch(
            &watch,
            identity.path.join("cgroup.events"),
            inotify::WatchFlags::CLOSE_NOWRITE,
        )
        .unwrap();
        let mut watch = fs::File::from(watch);
        let returned = std::sync::Arc::new(AtomicBool::new(false));
        let (path, over, entering) = (identity.path.clone(), returned.clone(), leaf.process.id());
        // What a supervisor does that reads its GO during the wait and then
        // stays to read the output of what it started, from the reconcile's
        // first read of the leaf on: it puts a process in the leaf.
        let supervisor_acts = std::thread::spawn(move || {
            let mut event = [0u8; 64];
            let seen = watch.read(&mut event).unwrap();
            assert_ne!(seen, 0, "the watch on the leaf ended");
            if over.load(Ordering::SeqCst) {
                return None;
            }
            let peak = fs::read_to_string(path.join("pids.peak")).unwrap();
            fs::write(path.join("cgroup.procs"), entering.to_string()).unwrap();
            Some(peak)
        });

        host.reconcile_execution(&mission).unwrap();
        returned.store(true, Ordering::SeqCst);
        // The leaf as the reconcile left it. This read also wakes the thread
        // above, should it never have seen one.
        let events = fs::read_to_string(identity.path.join("cgroup.events")).unwrap();
        let procs = fs::read_to_string(identity.path.join("cgroup.procs")).unwrap();
        let peak = supervisor_acts.join().unwrap().expect(
            "the reconcile returned and was never seen to read the leaf, so nothing entered it",
        );
        assert_eq!(
            peak.trim(),
            "0",
            "a process was in the leaf before the reconcile first read it"
        );
        // The supervisor is still there, and the stored record says so.
        assert!(
            leaf.supervisor.try_wait().unwrap().is_none(),
            "the stand-in supervisor ended"
        );
        let effect = host.store.linux_effect(&id).unwrap().unwrap();
        assert_eq!(effect.state, "uncertain");
        assert!(effect.receipt_json.is_none());
        let proof: Value =
            serde_json::from_str(effect.quiescence_json.as_deref().unwrap()).unwrap();
        assert_eq!(
            (proof["proven"].as_bool(), proof["reason"].as_str()),
            (Some(false), Some("supervisor_alive")),
            "{proof}"
        );
        // What entered the leaf during the wait was killed before that
        // record was returned.
        assert_eq!(
            (populated(&events).as_deref(), procs.as_str()),
            (Some("0"), ""),
            "the reconcile stored `supervisor_alive` and returned over a process in the \
             leaf that it had not killed"
        );
        let peak = fs::read_to_string(identity.path.join("pids.peak")).unwrap();
        assert_ne!(peak.trim(), "0", "nothing entered the leaf");
        let status = leaf.process.wait().unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL), "{status:?}");
    }

    /// One `process.cancel` of `start_id` as the agent sends it, and the id
    /// of that cancel. `key` is the effect key: the same key is the same
    /// request, whose stored outcome is returned again.
    #[cfg(all(test, feature = "pi-contract"))]
    fn send_process_cancel(
        host: &mut Host,
        start_id: &str,
        key: &str,
    ) -> (crate::PiEffectOutcome, String) {
        let start = host.store.linux_effect(start_id).unwrap().unwrap();
        let mission = host.store.load_mission(&start.mission_id).unwrap();
        let binding = host.binding(&mission);
        let payload = json!({"method": "process.cancel", "startOperationId": start_id,
            "startPayloadHash": start.payload_hash, "capability": "workspace-process",
            "deadlinePolicy": "attempt-bound"});
        let id = operation_id(&binding.attempt_id, &binding.session_id, "canceller", key).unwrap();
        let frame = json!({
            "operationId": id,
            "taskId": "canceller", "effectKey": key,
            "payloadHash": payload_hash(&payload).unwrap(), "payload": payload});
        let outcome =
            host.execute_pi_linux_process(&binding, &frame, crate::domain::now_ms() + 30_000);
        (outcome, id)
    }

    /// The next owner of a ledger whose host died with one writer row, in the
    /// state `case` names: how far the launch got, and which writer it was.
    /// Nothing has reconciled the row.
    #[cfg(all(test, feature = "pi-contract"))]
    fn reopened_over_a_writer(dir: &Path, case: &str) -> (Host, String, String, CgroupIdentity) {
        let (mut host, mission, start_id, leaf) = host_with_started_writer(dir, case);
        let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
        let config = host.linux.as_ref().unwrap().config.clone();
        let database = dir.join("mission.sqlite");
        // The fixture's own row makes room for the one of this case.
        rusqlite::Connection::open(&database)
            .unwrap()
            .execute("DELETE FROM linux_execution_effects", [])
            .unwrap();
        let (reached, writer) = case.split_once(' ').unwrap();
        let operation = if writer == "write" {
            LinuxOperation::WriteFile {
                path: "a".into(),
                content: "b".into(),
            }
        } else {
            LinuxOperation::ExecStart {
                argv: vec!["/bin/true".into()],
            }
        };
        let request = LinuxExecutionRequest {
            binding: RuntimeBinding {
                mission_id: effect.mission_id,
                attempt_id: effect.attempt_id,
                session_id: effect.session_id,
                generation: effect.started_generation,
            },
            tool_task_id: "writer".into(),
            effect_key: case.into(),
            capability_scope: operation.scope().into(),
            deadline_ms: crate::domain::now_ms() + 5000,
            operation,
        };
        let stored = StoredCgroup {
            path: leaf.path.display().to_string(),
            dev: i64::try_from(leaf.dev).unwrap(),
            ino: i64::try_from(leaf.ino).unwrap(),
            boot_id: leaf.boot_id.clone(),
        };
        host.store.prepare_linux(&request, Some(&stored)).unwrap();
        // Its supervisor is gone: no process has this start time.
        let start = "no such start";
        if reached != "prepared" {
            host.store.mark_linux_released(&request, 1, start).unwrap();
        }
        if reached == "entered" {
            host.store.mark_linux_entered(&request, 1, start).unwrap();
        }
        drop(host);
        let mut host = Host::open(&database).unwrap();
        host.linux = Some(LinuxSession::new(config));
        (host, mission, request.operation_id().unwrap(), leaf)
    }

    #[cfg(all(test, feature = "pi-contract"))]
    fn admit_as_operator(host: &mut Host, mission: &str, body: crate::CommandBody) {
        let expected_revision = host.snapshot(mission).unwrap().revision;
        host.admit(AdmitRequest {
            command_id: None,
            mission_id: mission.into(),
            attempt_id: None,
            expected_revision,
            actor: "operator".into(),
            origin: CommandOrigin::Operator,
            body,
        })
        .unwrap();
    }

    /// A Ctrl-C at a terminal is sent to its whole foreground group. The
    /// writer's supervisor has to outlive it, so that the stop path closes
    /// its stdin and the result it then writes becomes the receipt. It used
    /// to be in the host's group and died of the signal with no result.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_terminal_interrupt_leaves_the_supervisor_to_write_its_result() {
        use crate::execution::confined_pi::foreground_group::{self, Group};
        let Some(dir) = foreground_group::host_directory() else {
            let dir = tempfile::tempdir().unwrap();
            let mut group = Group::start(
                concat!(
                    module_path!(),
                    "::pi_linux_terminal_interrupt_leaves_the_supervisor_to_write_its_result"
                ),
                dir.path(),
            );
            assert_eq!(group.heard(), "HELD");
            group.interrupt();
            group.assert_host_passed();
            return;
        };
        let (mut host, mission, start_id, leaf) = host_with_started_writer(&dir, "terminal");
        let writer = supervised_stand_in(&host, &start_id, &leaf, &dir);
        foreground_group::assert_interruptible(writer.child.id());
        let session = host.linux.as_mut().unwrap();
        session.active.insert(start_id.clone(), writer);
        foreground_group::say("HELD");
        foreground_group::await_interrupt();

        host.stop_confined_linux_writers(&mission).unwrap();

        let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
        assert_eq!(effect.state, "completed");
        let receipt: Value = serde_json::from_str(effect.receipt_json.as_deref().unwrap()).unwrap();
        assert_eq!(receipt["disposition"], "cancelled", "{receipt}");
        assert_eq!(
            receipt["result"]["stdout"], "written by the supervisor",
            "the receipt is not the supervisor's: {receipt}"
        );
    }

    /// The writer ends by itself, and then the operator types Ctrl-C, before
    /// the supervisor has looked at either. The receipt has to be the
    /// writer's own result. This needs a supervisor that outlives the signal
    /// (#249), that names the end from the exit and not from the stop (#250),
    /// and a stop that reads what the supervisor wrote (#244).
    ///
    /// The supervisor is the real helper, which has to be built first.
    /// Bubblewrap and the leaf are SIMULATED: a script without isolation, and
    /// a directory of files. A fifo in place of `pids.events` holds the
    /// supervisor inside one turn until both events are there.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_terminal_interrupt_after_the_writer_ended_keeps_its_own_result() {
        use crate::execution::confined_pi::foreground_group::{self, Group, Process};
        use rustix::fs::{CWD, Mode, OFlags};
        use std::os::unix::fs::PermissionsExt;
        let Some(dir) = foreground_group::host_directory() else {
            for code in [0, 7] {
                let dir = tempfile::tempdir().unwrap();
                fs::write(dir.path().join("code"), code.to_string()).unwrap();
                let mut group = Group::start(
                    concat!(
                        module_path!(),
                        "::pi_linux_terminal_interrupt_after_the_writer_ended_keeps_its_own_result"
                    ),
                    dir.path(),
                );
                assert_eq!(group.heard(), "ENDED");
                group.interrupt();
                group.assert_host_passed();
            }
            return;
        };
        fn until(what: &str, mut ready: impl FnMut() -> bool) {
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            while !ready() {
                assert!(std::time::Instant::now() < deadline, "timed out: {what}");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let code: i64 = fs::read_to_string(dir.join("code"))
            .unwrap()
            .parse()
            .unwrap();
        let built = std::env::var_os("SWITCHYARD_EXECUTION_HELPER").map_or_else(
            || {
                let deps = std::env::current_exe().unwrap();
                deps.ancestors()
                    .nth(2)
                    .unwrap()
                    .join("switchyard-execution-helper")
            },
            PathBuf::from,
        );
        assert!(built.is_file(), "build {} first", built.display());
        let (mut host, mission, start_id, leaf) = host_with_started_writer(&dir, "ended");
        for (name, text) in [
            ("cgroup.procs", ""),
            ("pids.events", "max 0\n"),
            ("memory.events", "oom 0\noom_kill 0\n"),
        ] {
            fs::write(leaf.path.join(name), text).unwrap();
        }
        let script = |name: &str, text: String| {
            let path = dir.join(name);
            fs::write(&path, text).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            path
        };
        let config = &mut host.linux.as_mut().unwrap().config;
        config.helper = script(
            "helper",
            format!(
                "#!/usr/bin/python3 -I\n{}os.execv({built:?}, sys.argv)\n",
                foreground_group::DEFAULT_SIGINT
            ),
        );
        config.bubblewrap = script(
            "bwrap",
            r#"#!/bin/sh
if [ "$1" = --version ]; then echo 'bubblewrap 0.9.0'; exit 0; fi
while [ "$1" != -- ]; do shift; done
shift
printf '{ "child-pid": %s }\n' "$$" >&3
exec 3>&-
exec "$@"
"#
            .into(),
        );
        let config = config.clone();
        let scratch = dir.join("scratch");
        fs::create_dir(&scratch).unwrap();
        for fifo in ["go", "held"] {
            rustix::fs::mkfifoat(CWD, dir.join(fifo), Mode::RUSR | Mode::WUSR).unwrap();
        }
        let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
        let operation = LinuxOperation::ExecStart {
            argv: vec![
                "/bin/sh".into(),
                "-c".into(),
                format!(
                    "cd '{}' && echo run >> runs && read _ < go; echo done by itself; exit {code}",
                    dir.display()
                ),
            ],
        };
        let request = LinuxExecutionRequest {
            binding: RuntimeBinding {
                mission_id: effect.mission_id,
                attempt_id: effect.attempt_id,
                session_id: effect.session_id,
                generation: effect.started_generation,
            },
            tool_task_id: "start".into(),
            effect_key: "ended".into(),
            capability_scope: operation.scope().into(),
            deadline_ms: crate::domain::now_ms() + 120_000,
            operation,
        };
        let mut writer = spawn_supervisor(&config, &leaf, &dir, &scratch, &request).unwrap();
        let supervisor = writer.child.id();
        for (say, expected) in [("", "READY"), ("GO\n", "ENTERED"), ("", "STARTED")] {
            let _ = writer
                .stdin
                .as_mut()
                .unwrap()
                .write(say.as_bytes())
                .unwrap();
            let line = wait_line(&writer.lines, Duration::from_secs(20)).unwrap();
            assert_eq!(line, expected);
        }
        foreground_group::assert_interruptible(supervisor);

        // Hold the supervisor inside a turn, then let the workload end. The
        // file that replaces the fifo serves every later read.
        let pids_events = leaf.path.join("pids.events");
        let mut gate = None;
        fs::rename(dir.join("held"), &pids_events).unwrap();
        until("the supervisor to be held", || {
            let flags = OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
            gate = rustix::fs::open(&pids_events, flags, Mode::empty()).ok();
            gate.is_some()
        });
        fs::write(dir.join("clean"), "max 0\n").unwrap();
        fs::rename(dir.join("clean"), &pids_events).unwrap();
        let launcher = fs::read_to_string(leaf.path.join("cgroup.procs")).unwrap();
        fs::write(dir.join("go"), "\n").unwrap();
        let launcher_state = || {
            let stat = fs::read_to_string(format!("/proc/{}/stat", launcher.trim())).ok()?;
            stat.rsplit_once(") ")?.1.chars().next()
        };
        until("the workload to end", || launcher_state() == Some('Z'));
        let ends = Process::running(i32::try_from(supervisor).unwrap());
        host.linux
            .as_mut()
            .unwrap()
            .active
            .insert(start_id.clone(), writer);
        foreground_group::say("ENDED");
        foreground_group::await_interrupt();
        // The signal has been sent. The supervisor is held, so a signal that
        // reached it would have ended it by now or ends it here.
        let release = std::thread::spawn(move || {
            // Its stdin thread ends once it has seen the stop. The output
            // threads ended with the workload, so the held one is left.
            let tasks = format!("/proc/{supervisor}/task");
            until("the supervisor to see the stop", || {
                fs::read_dir(&tasks).map_or(true, |tasks| tasks.count() <= 1)
            });
            drop(gate);
        });

        host.stop_confined_linux_writers(&mission).unwrap();
        release.join().unwrap();

        let effect = host.store.linux_effect(&start_id).unwrap().unwrap();
        assert_eq!(effect.state, "completed");
        let receipt: Value = serde_json::from_str(effect.receipt_json.as_deref().unwrap()).unwrap();
        let result = &receipt["result"];
        let disposition = if code == 0 {
            "exited"
        } else {
            "runtime_failure"
        };
        assert_eq!(result["disposition"], disposition, "{receipt}");
        assert_eq!(result["exitCode"], code, "{receipt}");
        assert_eq!(result["stdout"], "done by itself\n", "{receipt}");
        assert_ne!(receipt["disposition"], "cancelled", "{receipt}");
        assert_eq!(fs::read_to_string(dir.join("runs")).unwrap(), "run\n");
        ends.assert_ends();
        assert_eq!(launcher_state(), None, "the launcher was not reaped");
    }

    /// A supervisor outside the host's group still ends with its host: the
    /// kill closes its stdin, and it stops as it does for a cancel.
    #[cfg(all(test, feature = "pi-contract"))]
    #[test]
    fn pi_linux_host_sigkill_ends_a_supervisor_the_terminal_does_not_reach() {
        use crate::execution::confined_pi::foreground_group::{self, Group, Process};
        let Some(dir) = foreground_group::host_directory() else {
            let dir = tempfile::tempdir().unwrap();
            let mut group = Group::start(
                concat!(
                    module_path!(),
                    "::pi_linux_host_sigkill_ends_a_supervisor_the_terminal_does_not_reach"
                ),
                dir.path(),
            );
            let supervisor = Process::running(group.heard().parse().unwrap());
            group.kill_host();
            supervisor.assert_ends();
            assert!(dir.path().join("scratch/result.json").is_file());
            return;
        };
        let (host, _, start_id, leaf) = host_with_started_writer(&dir, "killed");
        let writer = supervised_stand_in(&host, &start_id, &leaf, &dir);
        let pid = Pid::from_child(&writer.child);
        assert_eq!(
            rustix::process::getpgid(Some(pid)).unwrap(),
            pid,
            "the supervisor does not lead a process group of its own"
        );
        foreground_group::say(&writer.child.id().to_string());
        foreground_group::await_kill();
    }

    /// What `spawn_supervisor` starts, up to its STARTED, with a script in
    /// place of the helper. The script keeps to the helper's side of the
    /// protocol: when its stdin closes it writes a `cancelled` result.
    #[cfg(all(test, feature = "pi-contract"))]
    fn supervised_stand_in(
        host: &Host,
        start_id: &str,
        leaf: &CgroupIdentity,
        dir: &Path,
    ) -> ActiveExec {
        use crate::execution::confined_pi::foreground_group::DEFAULT_SIGINT;
        use std::os::unix::fs::PermissionsExt;
        let helper = dir.join("helper");
        fs::write(
            &helper,
            format!(
                r#"#!/usr/bin/python3 -I
{DEFAULT_SIGINT}
result = sys.argv[sys.argv.index("--result") + 1]
print("READY", flush=True)
assert sys.stdin.readline() == "GO\n"
print("ENTERED\nSTARTED", flush=True)
sys.stdin.read()
with open(result, "w") as file:
    file.write('{{"disposition":"cancelled","stdout":"written by the supervisor"}}')
"#
            ),
        )
        .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let scratch = dir.join("scratch");
        fs::create_dir(&scratch).unwrap();
        let mut config = host.linux.as_ref().unwrap().config.clone();
        config.helper = helper;
        let effect = host.store.linux_effect(start_id).unwrap().unwrap();
        let operation = LinuxOperation::ExecStart {
            argv: vec!["/bin/true".into()],
        };
        let request = LinuxExecutionRequest {
            binding: RuntimeBinding {
                mission_id: effect.mission_id,
                attempt_id: effect.attempt_id,
                session_id: effect.session_id,
                generation: effect.started_generation,
            },
            tool_task_id: "start".into(),
            effect_key: "stand-in".into(),
            capability_scope: operation.scope().into(),
            deadline_ms: crate::domain::now_ms() + 30_000,
            operation,
        };
        let mut writer = spawn_supervisor(&config, leaf, dir, &scratch, &request).unwrap();
        let line = |writer: &ActiveExec| wait_line(&writer.lines, Duration::from_secs(10));
        assert_eq!(line(&writer).unwrap(), "READY");
        writeln!(writer.stdin.as_mut().unwrap(), "GO").unwrap();
        assert_eq!(line(&writer).unwrap(), "ENTERED");
        assert_eq!(line(&writer).unwrap(), "STARTED");
        writer
    }

    /// A started writer row with a recorded leaf, and the session that
    /// supervises it. The leaf is a directory whose `cgroup.events` the test
    /// writes, so proving it needs no cgroup delegation.
    #[cfg(all(test, feature = "pi-contract"))]
    fn host_with_started_writer(dir: &Path, key: &str) -> (Host, String, String, CgroupIdentity) {
        use std::os::unix::fs::MetadataExt;
        let (mut host, binding) = implementing_process_host(dir);
        let root = fs::canonicalize(dir).unwrap();
        let path = root.join("leaf");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("cgroup.events"), "populated 0\n").unwrap();
        let meta = fs::metadata(&path).unwrap();
        let leaf = CgroupIdentity {
            path,
            dev: meta.dev(),
            ino: meta.ino(),
            boot_id: fs::read_to_string("/proc/sys/kernel/random/boot_id")
                .unwrap()
                .trim()
                .to_string(),
        };
        let operation = LinuxOperation::ExecStart {
            argv: vec!["/bin/true".into()],
        };
        let start = LinuxExecutionRequest {
            binding: binding.clone(),
            tool_task_id: "start".into(),
            effect_key: key.into(),
            capability_scope: operation.scope().into(),
            deadline_ms: crate::domain::now_ms() + 5000,
            operation,
        };
        let stored = StoredCgroup {
            path: leaf.path.display().to_string(),
            dev: i64::try_from(leaf.dev).unwrap(),
            ino: i64::try_from(leaf.ino).unwrap(),
            boot_id: leaf.boot_id.clone(),
        };
        host.store.prepare_linux(&start, Some(&stored)).unwrap();
        host.store.mark_linux_released(&start, 1, "1").unwrap();
        host.store.mark_linux_entered(&start, 1, "1").unwrap();
        host.store.mark_linux_running(&start).unwrap();
        host.linux = Some(LinuxSession::new(LinuxExecutionConfig {
            cgroup_root: root,
            bubblewrap: "/nonexistent-bwrap".into(),
            helper: "/nonexistent-helper".into(),
            crash_at: None,
            probe_request: None,
            fail_launch: false,
        }));
        (
            host,
            binding.mission_id,
            start.operation_id().unwrap(),
            leaf,
        )
    }

    /// Release and entry without a cgroup. Callers cover the ledger transition;
    /// the confined suite covers the live cgroup path.
    #[cfg(all(test, feature = "pi-contract"))]
    fn record_running_without_cgroup(host: &mut Host, start: &LinuxExecutionRequest) {
        host.store.prepare_linux(start, None).unwrap();
        host.store.mark_linux_released(start, 1, "1").unwrap();
        host.store.mark_linux_entered(start, 1, "1").unwrap();
        host.store.mark_linux_running(start).unwrap();
    }

    #[cfg(all(test, feature = "pi-contract"))]
    fn implementing_process_host(dir: &Path) -> (Host, RuntimeBinding) {
        let repo = dir.join("repo");
        fs::create_dir(&repo).unwrap();
        for args in [
            &["init", "--initial-branch=main"][..],
            &["config", "user.email", "test@example.com"],
            &["config", "user.name", "Test"],
            &["commit", "--allow-empty", "-m", "base"],
        ] {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let mut host = Host::open(&dir.join("mission.sqlite")).unwrap();
        let created = host
            .create_mission(CreateMission {
                repo,
                issue_number: 97,
                issue_title: "process guard".into(),
                objective: "refuse".into(),
                acceptance: "no kill".into(),
                actor: "operator".into(),
                max_repairs: 1,
                max_plan_revisions: 1,
            })
            .unwrap();
        let workspaces = dir.join("workspaces");
        fs::create_dir(&workspaces).unwrap();
        host.prepare_workspace(&created.mission_id, &created.attempt_id, &workspaces)
            .unwrap();
        let admit = |host: &mut Host, body: crate::CommandBody| {
            let revision = host.snapshot(&created.mission_id).unwrap().revision;
            host.admit(AdmitRequest {
                command_id: None,
                mission_id: created.mission_id.clone(),
                attempt_id: None,
                expected_revision: revision,
                actor: "operator".into(),
                origin: CommandOrigin::Operator,
                body,
            })
            .unwrap();
        };
        admit(&mut host, crate::CommandBody::StartPlanning);
        host.dispatch_pending(&created.mission_id).unwrap();
        host.apply_notification(
            &created.mission_id,
            RuntimeNotification::PlanCompleted {
                plan: "plan".into(),
                quiescent: true,
            },
        )
        .unwrap();
        let digest = host
            .snapshot(&created.mission_id)
            .unwrap()
            .plan_digest
            .unwrap();
        admit(
            &mut host,
            crate::CommandBody::ApprovePlan {
                plan_digest: digest,
            },
        );
        let mission = host.store.load_mission(&created.mission_id).unwrap();
        assert_eq!(mission.phase, Phase::Implementing);
        let binding = host.binding(&mission);
        (host, binding)
    }

    #[cfg(all(test, feature = "pi-contract"))]
    fn exited_active(scratch: PathBuf) -> ActiveExec {
        let mut child = Command::new("/bin/true")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let raw = i32::try_from(child.id()).unwrap();
        let pid = Pid::from_raw(raw).unwrap();
        let pidfd = pidfd_open(pid, PidfdFlags::empty()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            let zombie = fs::read_to_string(format!("/proc/{}/stat", child.id()))
                .ok()
                .and_then(|stat| {
                    stat.rsplit_once(") ")
                        .map(|(_, rest)| rest.starts_with('Z'))
                })
                .unwrap_or(false);
            if zombie {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let (tx, lines) = mpsc::channel();
        tx.send("DONE".to_string()).unwrap();
        let stdin = child.stdin.take();
        drop(child.stdout.take());
        ActiveExec {
            child,
            stdin,
            lines,
            pidfd,
            scratch: scratch.clone(),
            cgroup: CgroupIdentity {
                path: scratch.join("missing-leaf"),
                dev: 1,
                ino: 1,
                boot_id: "test-boot".into(),
            },
        }
    }

    /// A supervisor entry whose child is still running. `cat` reads until
    /// the entry is dropped, which closes its stdin.
    #[cfg(all(test, feature = "pi-contract"))]
    fn running_active(scratch: PathBuf) -> ActiveExec {
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
        let pidfd = pidfd_open(pid, PidfdFlags::empty()).unwrap();
        let (_, lines) = mpsc::channel();
        let stdin = child.stdin.take();
        ActiveExec {
            child,
            stdin,
            lines,
            pidfd,
            scratch: scratch.clone(),
            cgroup: CgroupIdentity {
                path: scratch.join("missing-leaf"),
                dev: 1,
                ino: 1,
                boot_id: "test-boot".into(),
            },
        }
    }

    /// A supervisor entry whose child waits for its stdin to close, as the
    /// helper does, and only then writes `result` as its `result.json`. It
    /// announces nothing.
    #[cfg(all(test, feature = "pi-contract"))]
    fn writes_result_when_stopped(scratch: PathBuf, result: &str) -> ActiveExec {
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg(r#"/bin/cat >/dev/null; printf '%s' "$2" >"$1/result.json""#)
            .arg("sh")
            .arg(&scratch)
            .arg(result)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
        let pidfd = pidfd_open(pid, PidfdFlags::empty()).unwrap();
        let (_, lines) = mpsc::channel();
        let stdin = child.stdin.take();
        ActiveExec {
            child,
            stdin,
            lines,
            pidfd,
            scratch: scratch.clone(),
            cgroup: CgroupIdentity {
                path: scratch.join("missing-leaf"),
                dev: 1,
                ino: 1,
                boot_id: "test-boot".into(),
            },
        }
    }

    fn captured_receipt(
        id: &str,
        hash: &str,
        result: &serde_json::Value,
        leaf: &CgroupIdentity,
    ) -> serde_json::Value {
        json!({
            "operationId": id,
            "payloadHash": hash,
            "simulated": false,
            "backend": crate::linux_execution::BUBBLEWRAP_BACKEND,
            "disposition": result.get("disposition").and_then(serde_json::Value::as_str).unwrap_or("runtime_failure"),
            "result": result,
            "cgroup": {
                "path": leaf.path,
                "device": leaf.dev,
                "inode": leaf.ino,
                "bootId": leaf.boot_id,
            }
        })
    }

    fn scratch_dir() -> Result<PathBuf> {
        let dir =
            std::env::temp_dir().join(format!("switchyard-linux-{}", crate::domain::new_id("run")));
        fs::create_dir(&dir).map_err(Error::storage)?;
        Ok(dir)
    }

    fn write_launch_files(
        scratch: &Path,
        config: &LinuxExecutionConfig,
        request: &LinuxExecutionRequest,
    ) -> Result<()> {
        fs::write(
            scratch.join("marker"),
            "Git administration is unavailable in this sandbox\n",
        )
        .map_err(Error::storage)?;
        let body = match &request.operation {
            LinuxOperation::ReadFile { path } => json!({"op":"read","path":path}),
            LinuxOperation::ReadFileRange {
                path,
                offset,
                length,
            } => {
                json!({"op":"range","path":path,"offset":offset,"length":length})
            }
            LinuxOperation::ListDirectory { path } => json!({"op":"list","path":path}),
            LinuxOperation::WriteFile { path, content } => {
                json!({"op":"write","path":path,"content":content})
            }
            LinuxOperation::EditFile { path, old, new } => {
                json!({"op":"edit","path":path,"old":old,"new":new})
            }
            LinuxOperation::ExecStart { argv } if argv.as_slice() == ["/helper", "probe"] => {
                config.probe_request.clone().unwrap_or_else(|| json!({}))
            }
            _ => json!({}),
        };
        fs::write(
            scratch.join("request.json"),
            serde_json::to_string(&body).map_err(Error::storage)?,
        )
        .map_err(Error::storage)?;
        fs::write(scratch.join("status.json"), b"").map_err(Error::storage)?;
        Ok(())
    }

    fn spawn_supervisor(
        config: &LinuxExecutionConfig,
        leaf: &CgroupIdentity,
        workspace: &Path,
        scratch: &Path,
        request: &LinuxExecutionRequest,
    ) -> Result<ActiveExec> {
        let mode = match &request.operation {
            LinuxOperation::ExecStart { argv } if argv.as_slice() == ["/helper", "probe"] => {
                "probe"
            }
            LinuxOperation::ExecStart { .. } => "exec",
            _ => "file",
        };
        let mut command = Command::new(&config.helper);
        command
            .arg("supervise")
            .arg("--cgroup")
            .arg(&leaf.path)
            .arg("--bwrap")
            .arg(&config.bubblewrap)
            .arg("--workspace")
            .arg(workspace)
            .arg("--marker")
            .arg(scratch.join("marker"))
            .arg("--status")
            .arg(scratch.join("status.json"))
            .arg("--mode")
            .arg(mode)
            .arg("--deadline-ms")
            .arg(request.deadline_ms.to_string())
            .arg("--helper")
            .arg(&config.helper)
            .arg("--request")
            .arg(scratch.join("request.json"))
            .arg("--result")
            .arg(scratch.join("result.json"));
        if config.fail_launch {
            command.arg("--fail-launch").arg("1");
        }
        if let LinuxOperation::ExecStart { argv } = &request.operation
            && mode == "exec"
        {
            command.arg("--");
            command.args(argv);
        }
        // A process group of its own, set before the exec. A Ctrl-C at a
        // terminal goes to the whole foreground group, and it is for the
        // host alone: the stop path closes this stdin, and the supervisor
        // then writes the writer's result. The launcher it starts inherits
        // the group. The host's death still ends it, by closing its stdin.
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|error| Error::guard(format!("cannot spawn linux supervisor: {error}")))?;
        let pid = Pid::from_raw(
            i32::try_from(child.id()).map_err(|_| Error::guard("supervisor pid does not fit"))?,
        )
        .ok_or_else(|| Error::guard("supervisor pid is zero"))?;
        let pidfd = pidfd_open(pid, PidfdFlags::empty()).map_err(|error| {
            Error::guard(format!(
                "cannot obtain a supervisor pidfd before the pid can be reused: {error}"
            ))
        })?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::guard("supervisor stdout is missing"))?;
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take();
        Ok(ActiveExec {
            child,
            stdin,
            lines,
            pidfd,
            scratch: scratch.to_path_buf(),
            cgroup: CgroupIdentity {
                path: leaf.path.clone(),
                dev: leaf.dev,
                ino: leaf.ino,
                boot_id: leaf.boot_id.clone(),
            },
        })
    }

    fn wait_line(lines: &Receiver<String>, timeout: Duration) -> Result<String> {
        lines
            .recv_timeout(timeout)
            .map_err(|_| Error::guard("linux supervisor timed out before reporting its next state"))
    }

    fn remaining(request: &LinuxExecutionRequest) -> Result<Duration> {
        let left = request.deadline_ms.saturating_sub(crate::domain::now_ms());
        if left <= 0 {
            return Err(Error::ExecutionDeadlineExceeded {
                operation_id: request.operation_id()?,
            });
        }
        Ok(Duration::from_millis(u64::try_from(left).unwrap_or(0)))
    }

    fn start_time(pid: u32) -> Result<String> {
        let raw = fs::read_to_string(format!("/proc/{pid}/stat")).map_err(Error::storage)?;
        let (_, rest) = raw
            .rsplit_once(") ")
            .ok_or_else(|| Error::guard("supervisor stat is unreadable"))?;
        let fields: Vec<_> = rest.split_whitespace().collect();
        fields
            .get(19)
            .map(|value| (*value).to_string())
            .ok_or_else(|| Error::guard("supervisor start time is missing"))
    }

    /// Wait until the process `pid` that started at `start` has ended. A zombie
    /// has. A process that cannot be read is not known to have ended.
    fn supervisor_gone(pid: u32, start: &str, wait: Duration) -> bool {
        let deadline = std::time::Instant::now() + wait;
        loop {
            match fs::read_to_string(format!("/proc/{pid}/stat")) {
                Ok(raw) => {
                    if let Some((_, rest)) = raw.rsplit_once(") ") {
                        let fields: Vec<_> = rest.split_whitespace().collect();
                        let ended = matches!(fields.first(), Some(&("Z" | "X")));
                        if ended || fields.get(19).is_some_and(|value| *value != start) {
                            return true;
                        }
                    }
                }
                // A process that ends while it is read gives ESRCH.
                Err(error)
                    if error.kind() == std::io::ErrorKind::NotFound
                        || error.raw_os_error() == Some(libc::ESRCH) =>
                {
                    return true;
                }
                Err(_) => {}
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn require_bwrap(path: &Path) -> Result<()> {
        let output = Command::new(path)
            .arg("--version")
            .env_clear()
            .output()
            .map_err(|error| Error::guard(format!("bubblewrap is unavailable: {error}")))?;
        if !output.status.success()
            || output.stdout != crate::linux_execution::bubblewrap_version_line().as_bytes()
        {
            return Err(Error::guard(format!(
                "reviewed linux backend requires bubblewrap {}; refusing a different supervisor",
                crate::linux_execution::BUBBLEWRAP_VERSION
            )));
        }
        Ok(())
    }

    /// Kill and prove the leaf of a verifier row.
    ///
    /// The leaf of a verifier that was released and never reported entry can
    /// be empty because nothing is in it yet: its supervisor starts the
    /// launcher only after it reads GO. The order is the one
    /// `rekill_writer_leaf` has for a writer. What is in the leaf is killed
    /// first, and that is no proof. The stored supervisor then has to be
    /// gone, and the proof is made after that: the supervisor is what places
    /// the launcher in the leaf, and the launcher dies with it
    /// (`helper::join`), so nothing enters the leaf once the supervisor is
    /// gone. The supervisor is not signalled.
    ///
    /// The two proofs here are `prove_effect`, which writes `cgroup.kill`
    /// only when the leaf reads populated. `rekill_writer_leaf` writes it
    /// every time. The result is the same: a kill written to a leaf that
    /// reads empty ends nothing, and nothing enters afterwards.
    ///
    /// The wait for the supervisor is up to five seconds, and it is a wait
    /// the reconcile did not have. Each reconcile pass blocks that long
    /// while the supervisor is there, and `mission recover` reconciles
    /// twice. A supervisor that is still there leaves the leaf unproven,
    /// with the reason `supervisor_alive`, and the row is quarantined. The
    /// row settles as `not_applied` on a later pass, once the supervisor is
    /// gone. The mission does not come back with it: the quarantine puts it
    /// in `needs_attention` with `execution_uncertain`, and on a confined
    /// ledger the way out of that is cancel and a successor.
    ///
    /// A row migrated from a ledger older than v8 names no supervisor, and
    /// its empty leaf is the proof, as before.
    fn prove_verifier_leaf(
        host: &Host,
        effect: &crate::persistence::linux_execution::LinuxEffectRecord,
    ) -> Result<serde_json::Value> {
        let proof = host.prove_effect(effect)?;
        if effect.released_at.is_some()
            && effect.entered_at.is_none()
            && let (Some(pid), Some(start)) = (effect.launcher_pid, &effect.launcher_start)
        {
            if !supervisor_gone(pid, start, Duration::from_secs(5)) {
                return Ok(quiescence_document(
                    false,
                    "supervisor_alive",
                    None,
                    "",
                    None,
                ));
            }
            return host.prove_effect(effect);
        }
        Ok(proof)
    }

    fn reconcile_verifier_effect(
        host: &mut Host,
        id: &str,
        effect: &crate::persistence::linux_execution::LinuxEffectRecord,
        settle_verifier: bool,
    ) -> Result<()> {
        // An abandoned in-flight run is marked uncertain on the first empty
        // proof so the next `mission verify` stays `execution_blocked`.
        // `mission recover` settles it once that proof is empty. A run that
        // never entered is `not_applied` on the first empty proof, and
        // `prove_verifier_leaf` says when the leaf of such a run is proved.
        let proof = match prove_verifier_leaf(host, effect) {
            Ok(proof) => proof,
            Err(_) => {
                if effect.state != "uncertain" {
                    host.store.quarantine_linux(id)?;
                }
                return Ok(());
            }
        };
        host.store.save_linux_quiescence(id, &proof)?;
        let proven = proof.get("proven").and_then(serde_json::Value::as_bool) == Some(true);
        if !proven {
            if effect.state != "uncertain" {
                host.store.quarantine_linux(id)?;
            }
            return Ok(());
        }
        if effect.entered_at.is_none() && effect.receipt_json.is_none() {
            host.store.verifier_not_applied(id, &proof)?;
            return Ok(());
        }
        if effect.state != "uncertain" && effect.receipt_json.is_none() {
            host.store.quarantine_linux(id)?;
            if !settle_verifier {
                return Ok(());
            }
        }
        let receipt = if let Some(text) = &effect.receipt_json {
            serde_json::from_str(text).map_err(Error::storage)?
        } else {
            json!({
                "operationId": id,
                "payloadHash": effect.payload_hash,
                "simulated": false,
                "backend": crate::linux_execution::BUBBLEWRAP_BACKEND,
                "disposition": "cancelled",
                "kind": "verifier",
            })
        };
        host.store.complete_verifier_effect(id, &receipt, &proof)
    }

    fn drive_host_verifier(
        host: &mut Host,
        mission: &crate::domain::MissionRecord,
        tree: &Path,
        verifier: &serde_json::Value,
    ) -> Result<super::VerifierLaunch> {
        let config = host
            .linux
            .as_ref()
            .ok_or_else(|| Error::guard("linux execution backend is not enabled on this host"))?
            .config
            .clone();
        if require_bwrap(&config.bubblewrap).is_err()
            || cgroup::validate_delegation(&config.cgroup_root).is_err()
        {
            return Ok(super::VerifierLaunch::Unavailable { detail: None });
        }
        let rustup_override = test_rustup_home(host);
        let layout = match toolchain_layout(tree, rustup_override.as_deref()) {
            Ok(layout) => layout,
            Err(error) if error.category() == "verifier_confinement_unavailable" => {
                return Ok(super::VerifierLaunch::Unavailable {
                    detail: Some("toolchain_unavailable".into()),
                });
            }
            Err(error) => return Err(error),
        };
        if cgroup::git_file_is_regular(tree).is_err() {
            return Ok(super::VerifierLaunch::Unavailable { detail: None });
        }
        let window_ms = verifier_window_ms(verifier, test_deadline_ms(host));
        let deadline_ms = crate::domain::now_ms().saturating_add(window_ms);
        let cpu_seconds = test_cpu_seconds(host).unwrap_or_else(|| {
            // At least twice the deadline window, so the deadline ends a normal
            // long run. A test may set a shorter backstop to force SIGXCPU.
            let window_seconds = u64::try_from((window_ms.max(1) + 999) / 1000).unwrap_or(1);
            window_seconds.saturating_mul(2)
        });
        let effect_key = format!("verify-{}-{}", mission.revision, crate::domain::now_ms());
        let operation_id = crate::execution::operation_id(
            &mission.attempt.id,
            &mission.attempt.session_id,
            "switchyard-host-verifier",
            &effect_key,
        )?;
        let request = json!({
            "argv": ["./scripts/rust-verify.sh"],
            "deadlineMs": deadline_ms,
            "kind": "verifier",
        });
        let request_json = crate::canonical::canonicalize(&request)?;
        let payload_hash = crate::canonical::payload_hash(&request)?;
        let identity = crate::persistence::linux_execution::LinuxEffectIdentity {
            operation_id: &operation_id,
            payload_hash: &payload_hash,
            generation: host.generation(),
            mission_id: &mission.id,
            attempt_id: &mission.attempt.id,
            session_id: &mission.attempt.session_id,
        };
        let leaf =
            cgroup::create_verifier_leaf(&config.cgroup_root, &cgroup::leaf_name(&operation_id)?)?;
        if !cgroup::within_root(&config.cgroup_root, &leaf.path) {
            discard_leaf(&leaf);
            return Err(Error::guard("cgroup leaf escaped the delegated root"));
        }
        let stored = StoredCgroup {
            path: leaf.path.display().to_string(),
            dev: i64::try_from(leaf.dev)
                .map_err(|_| Error::guard("cgroup device id does not fit"))?,
            ino: i64::try_from(leaf.ino).map_err(|_| Error::guard("cgroup inode does not fit"))?,
            boot_id: leaf.boot_id.clone(),
        };
        let prepared = if fail_prepare_requested(host) {
            Err(Error::guard("injected prepare failure"))
        } else {
            host.store
                .prepare_verifier_effect(&identity, &request_json, &stored)
        };
        if let Err(error) = prepared {
            discard_leaf(&leaf);
            return Err(error);
        }
        let toolchain_identity = match host_toolchain_identity(&layout.toolchain) {
            Ok(identity_hash) => identity_hash,
            Err(_) => {
                let _ = fail_verifier_launch(host, &operation_id);
                return Ok(super::VerifierLaunch::Unavailable {
                    detail: Some("toolchain_unavailable".into()),
                });
            }
        };
        if let Some(missing) = linker_gap(host, &layout.toolchain) {
            let _ = fail_verifier_launch(host, &operation_id);
            return Ok(super::VerifierLaunch::Unavailable {
                detail: Some(format!("toolchain_unavailable: {missing}")),
            });
        }
        let keep_target = test_target_dir(host).is_some();
        let target = match verifier_target(tree, test_target_dir(host).as_deref()) {
            Ok(target) => target,
            Err(error) => {
                fail_verifier_launch(host, &operation_id)?;
                return Err(error);
            }
        };
        let scratch = match scratch_dir() {
            Ok(scratch) => scratch,
            Err(error) => {
                fail_verifier_launch(host, &operation_id)?;
                if !keep_target {
                    let _ = fs::remove_dir_all(&target);
                }
                return Err(error);
            }
        };
        if let Err(error) = prepare_verifier_scratch(&scratch) {
            let _ = fail_verifier_launch(host, &operation_id);
            release_verifier_dirs(&target, &scratch, keep_target);
            return Err(error);
        }
        if let Err(reason) = run_preflight(
            host,
            &config,
            &layout,
            &leaf,
            tree,
            &scratch,
            &target,
            &operation_id,
        ) {
            let _ = fail_verifier_launch(host, &operation_id);
            release_verifier_dirs(&target, &scratch, keep_target);
            return Ok(super::VerifierLaunch::Unavailable {
                detail: Some(reason),
            });
        }
        let started = std::time::Instant::now();
        let driven = drive_verifier(
            host,
            &config,
            &layout,
            &leaf,
            &identity,
            tree,
            &scratch,
            &target,
            deadline_ms,
            cpu_seconds,
            started,
            &toolchain_identity,
        );
        release_verifier_dirs(&target, &scratch, keep_target);
        driven
    }

    fn release_verifier_dirs(target: &Path, scratch: &Path, keep_target: bool) {
        if !keep_target {
            let _ = fs::remove_dir_all(target);
        }
        let _ = fs::remove_dir_all(scratch);
    }

    fn fail_verifier_launch(host: &mut Host, operation_id: &str) -> Result<()> {
        let Some(effect) = host.store.linux_effect(operation_id)? else {
            return Ok(());
        };
        reconcile_verifier_effect(host, operation_id, &effect, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn drive_verifier(
        host: &mut Host,
        config: &LinuxExecutionConfig,
        layout: &ToolchainLayout,
        leaf: &CgroupIdentity,
        identity: &crate::persistence::linux_execution::LinuxEffectIdentity,
        tree: &Path,
        scratch: &Path,
        target: &Path,
        deadline_ms: i64,
        cpu_seconds: u64,
        started: std::time::Instant,
        toolchain_identity: &str,
    ) -> Result<super::VerifierLaunch> {
        let etc_present = crate::linux_execution::present_etc_binds(Path::new("/"));
        let etc_binds = CheckedEtcBinds {
            linker_missing: crate::linux_execution::unresolved_sandbox_cc(
                Path::new("/"),
                &layout.toolchain,
                &etc_present,
            ),
            present: etc_present,
        };
        let prelude = "exec ./scripts/rust-verify.sh\n";
        let mut proc = match spawn_verifier_supervisor(
            config,
            layout,
            leaf,
            tree,
            scratch,
            target,
            deadline_ms,
            cpu_seconds,
            prelude,
            omit_linker(host),
        ) {
            Ok(proc) => proc,
            Err(error) => {
                fail_verifier_launch(host, identity.operation_id)?;
                return Err(error);
            }
        };
        let ready = match wait_line(&proc.lines, Duration::from_secs(10)) {
            Ok(line) => line,
            Err(error) => {
                drop(proc);
                fail_verifier_launch(host, identity.operation_id)?;
                return Err(error);
            }
        };
        if ready != "READY" {
            drop(proc);
            fail_verifier_launch(host, identity.operation_id)?;
            return Err(Error::guard(format!(
                "verifier supervisor was not ready: {ready}"
            )));
        }
        let start = match start_time(proc.child.id()) {
            Ok(start) => start,
            Err(error) => {
                drop(proc);
                fail_verifier_launch(host, identity.operation_id)?;
                return Err(error);
            }
        };
        if let Err(error) = host
            .store
            .mark_verifier_released(identity, proc.child.id(), &start)
        {
            drop(proc);
            fail_verifier_launch(host, identity.operation_id)?;
            return Err(error);
        }
        if let Some(stdin) = proc.stdin.as_mut() {
            if let Err(error) = writeln!(stdin, "GO").and_then(|()| stdin.flush()) {
                drop(proc);
                fail_verifier_launch(host, identity.operation_id)?;
                return Err(Error::storage(error));
            }
        } else {
            drop(proc);
            fail_verifier_launch(host, identity.operation_id)?;
            return Err(Error::guard("missing verifier supervisor stdin"));
        }
        let mut saw_entered = false;
        let wait = Duration::from_millis(
            u64::try_from((deadline_ms - crate::domain::now_ms()).max(1) + 30_000)
                .unwrap_or(30_000),
        );
        loop {
            let line = match wait_line(&proc.lines, wait) {
                Ok(line) => line,
                Err(_) => {
                    drop(proc);
                    return host.finish_verifier_timeout(
                        identity,
                        target,
                        started,
                        &etc_binds,
                        toolchain_identity,
                        cpu_seconds,
                    );
                }
            };
            match line.as_str() {
                "ENTERED" if !saw_entered => {
                    let start = start_time(proc.child.id()).unwrap_or_else(|_| start.clone());
                    if let Err(error) = host
                        .store
                        .mark_verifier_entered(identity, proc.child.id(), &start)
                        .and_then(|()| host.store.mark_verifier_running(identity))
                    {
                        drop(proc);
                        let _ = fail_verifier_launch(host, identity.operation_id);
                        return Err(Error::ExecutionBlocked {
                            mission_id: identity.mission_id.to_string(),
                            detail: format!(
                                "verifier entry could not be recorded ({error}); mission recover"
                            ),
                        });
                    }
                    saw_entered = true;
                    host.barrier("verifier-running");
                }
                "DONE" => {
                    drop(proc);
                    return host.finish_verifier_result(
                        identity,
                        leaf,
                        scratch,
                        target,
                        started,
                        saw_entered,
                        &etc_binds,
                        toolchain_identity,
                        cpu_seconds,
                    );
                }
                "ENTERED" => {}
                other => {
                    drop(proc);
                    fail_verifier_launch(host, identity.operation_id)?;
                    return Err(Error::guard(format!(
                        "verifier supervisor reported {other}"
                    )));
                }
            }
        }
    }

    struct ToolchainLayout {
        cargo_home: PathBuf,
        rustup_home: PathBuf,
        toolchain: PathBuf,
    }

    fn toolchain_layout(
        workspace: &Path,
        rustup_override: Option<&Path>,
    ) -> Result<ToolchainLayout> {
        let text = crate::regular_file::read_regular_nofollow(
            &workspace.join("rust-toolchain.toml"),
            64 * 1024,
        )
        .map_err(|_| Error::VerifierConfinementUnavailable)?;
        let text = String::from_utf8(text).map_err(|_| Error::VerifierConfinementUnavailable)?;
        let channel = crate::linux_execution::toolchain_channel(&text)
            .ok_or(Error::VerifierConfinementUnavailable)?;
        let rustup_home = match rustup_override {
            Some(path) if path.is_dir() => path.to_path_buf(),
            Some(_) => return Err(Error::VerifierConfinementUnavailable),
            None => {
                env_dir("RUSTUP_HOME", ".rustup").ok_or(Error::VerifierConfinementUnavailable)?
            }
        };
        let cargo_home =
            env_dir("CARGO_HOME", ".cargo").ok_or(Error::VerifierConfinementUnavailable)?;
        let toolchain =
            find_toolchain(&rustup_home, channel).ok_or(Error::VerifierConfinementUnavailable)?;
        Ok(ToolchainLayout {
            cargo_home,
            rustup_home,
            toolchain,
        })
    }

    fn env_dir(key: &str, fallback: &str) -> Option<PathBuf> {
        if let Some(value) = std::env::var_os(key) {
            let path = PathBuf::from(value);
            return path.is_dir().then_some(path);
        }
        let home = std::env::var_os("HOME")?;
        let path = PathBuf::from(home).join(fallback);
        path.is_dir().then_some(path)
    }

    fn find_toolchain(rustup_home: &Path, channel: &str) -> Option<PathBuf> {
        let entries = fs::read_dir(rustup_home.join("toolchains")).ok()?;
        for entry in entries {
            let Ok(entry) = entry else {
                continue;
            };
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let matches = name == channel
                || name
                    .strip_prefix(channel)
                    .is_some_and(|rest| rest.starts_with('-'));
            if !matches {
                continue;
            }
            let path = entry.path();
            if fs::File::open(path.join("bin/rustc")).is_ok()
                && fs::File::open(path.join("bin/cargo")).is_ok()
            {
                return Some(path);
            }
        }
        None
    }

    fn verifier_window_ms(verifier: &serde_json::Value, override_ms: Option<i64>) -> i64 {
        if let Some(ms) = override_ms.filter(|ms| *ms > 0) {
            return ms;
        }
        let seconds = verifier
            .get("timeoutSeconds")
            .and_then(serde_json::Value::as_i64)
            .filter(|seconds| *seconds > 0)
            .unwrap_or(1800);
        seconds.saturating_mul(1000)
    }

    fn verifier_target(tree: &Path, forced: Option<&Path>) -> Result<PathBuf> {
        let path = if let Some(path) = forced {
            fs::create_dir_all(path).map_err(Error::storage)?;
            path.to_path_buf()
        } else {
            let path = std::env::temp_dir().join(format!(
                "switchyard-verify-target-{}",
                crate::domain::new_id("t")
            ));
            fs::create_dir(&path).map_err(Error::storage)?;
            path
        };
        let tree = fs::canonicalize(tree).map_err(Error::storage)?;
        let dir = fs::canonicalize(&path).map_err(Error::storage)?;
        if dir.starts_with(&tree) {
            return Err(Error::VerifierConfinementUnavailable);
        }
        Ok(dir)
    }

    fn test_cpu_seconds(host: &Host) -> Option<u64> {
        #[cfg(test)]
        {
            host.verifier_cpu_seconds
        }
        #[cfg(not(test))]
        {
            let _ = host;
            None
        }
    }

    fn test_deadline_ms(host: &Host) -> Option<i64> {
        #[cfg(test)]
        {
            host.verifier_deadline_ms
        }
        #[cfg(not(test))]
        {
            let _ = host;
            None
        }
    }

    fn test_rustup_home(host: &Host) -> Option<PathBuf> {
        #[cfg(test)]
        {
            host.verifier_rustup_home.clone()
        }
        #[cfg(not(test))]
        {
            let _ = host;
            None
        }
    }

    fn test_target_dir(host: &Host) -> Option<PathBuf> {
        #[cfg(test)]
        {
            host.verifier_target_dir.clone()
        }
        #[cfg(not(test))]
        {
            let _ = host;
            None
        }
    }

    struct VerifierProc {
        child: Child,
        stdin: Option<ChildStdin>,
        lines: Receiver<String>,
        pidfd: OwnedFd,
        cgroup: CgroupIdentity,
    }

    impl Drop for VerifierProc {
        fn drop(&mut self) {
            self.stdin.take();
            let started = std::time::Instant::now();
            loop {
                match self.child.try_wait() {
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) if started.elapsed() > Duration::from_secs(2) => {
                        let _ = pidfd_send_signal(&self.pidfd, Signal::KILL);
                        let _ = self.child.try_wait();
                        break;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
            let _ = cgroup::kill_and_prove(&self.cgroup, Duration::from_secs(2));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_verifier_supervisor(
        config: &LinuxExecutionConfig,
        layout: &ToolchainLayout,
        leaf: &CgroupIdentity,
        workspace: &Path,
        scratch: &Path,
        target: &Path,
        deadline_ms: i64,
        cpu_seconds: u64,
        prelude: &str,
        omit_linker: bool,
    ) -> Result<VerifierProc> {
        let mut command = Command::new(&config.helper);
        if omit_linker {
            command.env("SWITCHYARD_OMIT_LINKER", "1");
        } else {
            command.env_remove("SWITCHYARD_OMIT_LINKER");
        }
        command
            .arg("supervise")
            .arg("--cgroup")
            .arg(&leaf.path)
            .arg("--bwrap")
            .arg(&config.bubblewrap)
            .arg("--workspace")
            .arg(workspace)
            .arg("--marker")
            .arg(scratch.join("marker"))
            .arg("--status")
            .arg(scratch.join("status.json"))
            .arg("--mode")
            .arg("verifier")
            .arg("--deadline-ms")
            .arg(deadline_ms.to_string())
            .arg("--helper")
            .arg(&config.helper)
            .arg("--request")
            .arg(scratch.join("result.json"))
            .arg("--result")
            .arg(scratch.join("result.json"))
            .arg("--cargo-home")
            .arg(&layout.cargo_home)
            .arg("--rustup-home")
            .arg(&layout.rustup_home)
            .arg("--toolchain")
            .arg(&layout.toolchain)
            .arg("--target-dir")
            .arg(target)
            .arg("--cpu-seconds")
            .arg(cpu_seconds.to_string())
            .arg("--")
            .arg("/bin/sh")
            .arg("-c")
            .arg(prelude);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| Error::guard(format!("cannot spawn verifier supervisor: {error}")))?;
        let pid = Pid::from_raw(
            i32::try_from(child.id()).map_err(|_| Error::guard("supervisor pid does not fit"))?,
        )
        .ok_or_else(|| Error::guard("supervisor pid is zero"))?;
        let pidfd = pidfd_open(pid, PidfdFlags::empty()).map_err(|error| {
            Error::guard(format!(
                "cannot obtain a supervisor pidfd before the pid can be reused: {error}"
            ))
        })?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::guard("supervisor stdout is missing"))?;
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take();
        Ok(VerifierProc {
            child,
            stdin,
            lines,
            pidfd,
            cgroup: CgroupIdentity {
                path: leaf.path.clone(),
                dev: leaf.dev,
                ino: leaf.ino,
                boot_id: leaf.boot_id.clone(),
            },
        })
    }

    impl Host {
        fn finish_verifier_timeout(
            &mut self,
            identity: &crate::persistence::linux_execution::LinuxEffectIdentity,
            _target: &Path,
            started: std::time::Instant,
            etc_binds: &CheckedEtcBinds,
            toolchain_identity: &str,
            cpu_backstop_seconds: u64,
        ) -> Result<super::VerifierLaunch> {
            let effect = self
                .store
                .linux_effect(identity.operation_id)?
                .ok_or(Error::NotFound)?;
            let proof = self.prove_effect(&effect)?;
            let proven = proof.get("proven").and_then(serde_json::Value::as_bool) == Some(true);
            if !proven || effect.entered_at.is_none() {
                if effect.state != "uncertain" {
                    self.store.quarantine_linux(identity.operation_id)?;
                }
                if !proven {
                    return Err(Error::ExecutionBlocked {
                        mission_id: identity.mission_id.to_string(),
                        detail: "verifier cgroup was not proven empty".into(),
                    });
                }
                self.store
                    .verifier_not_applied(identity.operation_id, &proof)?;
                return Ok(super::VerifierLaunch::Unavailable { detail: None });
            }
            self.complete_verifier_capture(
                identity,
                &proof,
                "deadline",
                None,
                "",
                "",
                "",
                "",
                started,
                etc_binds,
                &RunFlags {
                    timed_out: true,
                    stdout_truncated: false,
                    stderr_truncated: false,
                    signaled: false,
                    oom_killed: false,
                    limit_killed: false,
                    result_unreadable: false,
                    script_status_missing: false,
                    toolchain_identity: Some(toolchain_identity.to_string()),
                    cpu_backstop_seconds,
                },
            )
        }

        #[allow(clippy::too_many_arguments)]
        fn finish_verifier_result(
            &mut self,
            identity: &crate::persistence::linux_execution::LinuxEffectIdentity,
            leaf: &CgroupIdentity,
            scratch: &Path,
            _target: &Path,
            started: std::time::Instant,
            saw_entered: bool,
            etc_binds: &CheckedEtcBinds,
            toolchain_identity: &str,
            cpu_backstop_seconds: u64,
        ) -> Result<super::VerifierLaunch> {
            #[cfg(test)]
            if let Some(plant) = self.verifier_result_plant.take() {
                plant_result(&scratch.join("result.json"), plant);
            }
            let parsed = read_verifier_result(&scratch.join("result.json"));
            let proved = cgroup::kill_and_prove(leaf, Duration::from_secs(5))?;
            let proof = quiescence_value(&proved, leaf);
            self.store
                .save_linux_quiescence(identity.operation_id, &proof)?;
            if !proved.proven {
                self.store.quarantine_linux(identity.operation_id)?;
                return Err(Error::ExecutionBlocked {
                    mission_id: identity.mission_id.to_string(),
                    detail: "verifier cgroup was not proven empty".into(),
                });
            }
            if !saw_entered {
                self.store
                    .verifier_not_applied(identity.operation_id, &proof)?;
                return Ok(super::VerifierLaunch::Unavailable { detail: None });
            }
            let Ok(result) = parsed else {
                return self.complete_verifier_capture(
                    identity,
                    &proof,
                    "unreadable",
                    None,
                    "",
                    "",
                    "",
                    "",
                    started,
                    etc_binds,
                    &RunFlags {
                        timed_out: false,
                        stdout_truncated: false,
                        stderr_truncated: false,
                        signaled: false,
                        oom_killed: false,
                        limit_killed: false,
                        result_unreadable: true,
                        script_status_missing: true,
                        toolchain_identity: Some(toolchain_identity.to_string()),
                        cpu_backstop_seconds,
                    },
                );
            };
            let disposition = result
                .get("disposition")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("runtime_failure");
            let script_status = result
                .get("scriptStatus")
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            let script_signaled = result
                .get("scriptSignaled")
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            let exit_code = if script_signaled {
                None
            } else {
                result.get("scriptExit").and_then(serde_json::Value::as_i64)
            };
            let (stdout, stderr) = match (
                decode_tail(&result, "stdoutB64"),
                decode_tail(&result, "stderrB64"),
            ) {
                (Ok(stdout), Ok(stderr)) => (stdout, stderr),
                _ => {
                    return self.complete_verifier_capture(
                        identity,
                        &proof,
                        "unreadable",
                        None,
                        "",
                        "",
                        "",
                        "",
                        started,
                        etc_binds,
                        &RunFlags {
                            timed_out: disposition == "deadline",
                            stdout_truncated: false,
                            stderr_truncated: false,
                            signaled: false,
                            oom_killed: false,
                            limit_killed: false,
                            result_unreadable: true,
                            script_status_missing: true,
                            toolchain_identity: Some(toolchain_identity.to_string()),
                            cpu_backstop_seconds,
                        },
                    );
                }
            };
            let stdout_sha = result
                .get("stdoutSha256")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let stderr_sha = result
                .get("stderrSha256")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let stdout_truncated = result
                .get("stdoutTruncated")
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            let stderr_truncated = result
                .get("stderrTruncated")
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            let binds = binds_from_result(&result, etc_binds);
            let oom_killed = result
                .get("oomKills")
                .and_then(serde_json::Value::as_u64)
                .is_some_and(|count| count > 0);
            let limit_killed = result
                .get("pidsMaxEvents")
                .and_then(serde_json::Value::as_u64)
                .is_some_and(|count| count > 0)
                || disposition == "limit";
            let signaled = script_signaled;
            self.complete_verifier_capture(
                identity,
                &proof,
                disposition,
                exit_code,
                &stdout,
                &stderr,
                stdout_sha,
                stderr_sha,
                started,
                &binds,
                &RunFlags {
                    timed_out: disposition == "deadline",
                    stdout_truncated,
                    stderr_truncated,
                    signaled,
                    oom_killed,
                    limit_killed,
                    result_unreadable: false,
                    script_status_missing: !script_status,
                    toolchain_identity: Some(toolchain_identity.to_string()),
                    cpu_backstop_seconds,
                },
            )
        }

        #[allow(clippy::too_many_arguments)]
        fn complete_verifier_capture(
            &mut self,
            identity: &crate::persistence::linux_execution::LinuxEffectIdentity,
            proof: &serde_json::Value,
            disposition: &str,
            exit_code: Option<i64>,
            stdout: &str,
            stderr: &str,
            stdout_sha256: &str,
            stderr_sha256: &str,
            started: std::time::Instant,
            etc_binds: &CheckedEtcBinds,
            flags: &RunFlags,
        ) -> Result<super::VerifierLaunch> {
            let receipt = json!({
                "operationId": identity.operation_id,
                "payloadHash": identity.payload_hash,
                "simulated": false,
                "backend": crate::linux_execution::BUBBLEWRAP_BACKEND,
                "disposition": disposition,
                "kind": "verifier",
                "exitCode": exit_code,
            });
            self.store
                .complete_verifier_effect(identity.operation_id, &receipt, proof)?;
            if flags.toolchain_identity.as_deref().unwrap_or("").is_empty() {
                return Ok(super::VerifierLaunch::Unavailable {
                    detail: Some("toolchain_unavailable".into()),
                });
            }
            let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            Ok(super::VerifierLaunch::Ran(super::VerifierRun {
                exit_code: exit_code.and_then(|code| i32::try_from(code).ok()),
                duration_ms,
                stdout: stdout.to_string(),
                stderr: stderr.to_string(),
                stdout_sha256: stdout_sha256.to_string(),
                stderr_sha256: stderr_sha256.to_string(),
                stdout_truncated: flags.stdout_truncated,
                stderr_truncated: flags.stderr_truncated,
                timed_out: flags.timed_out,
                toolchain_identity: flags.toolchain_identity.clone(),
                signaled: flags.signaled,
                oom_killed: flags.oom_killed,
                limit_killed: flags.limit_killed,
                result_unreadable: flags.result_unreadable,
                script_status_missing: flags.script_status_missing,
                etc_binds: etc_binds.present.clone(),
                linker_missing: etc_binds.linker_missing.clone(),
                cpu_backstop_seconds: flags.cpu_backstop_seconds,
            }))
        }
    }

    struct RunFlags {
        timed_out: bool,
        stdout_truncated: bool,
        stderr_truncated: bool,
        signaled: bool,
        oom_killed: bool,
        limit_killed: bool,
        result_unreadable: bool,
        script_status_missing: bool,
        toolchain_identity: Option<String>,
        cpu_backstop_seconds: u64,
    }

    struct CheckedEtcBinds {
        present: Vec<String>,
        linker_missing: Option<String>,
    }

    fn binds_from_result(
        result: &serde_json::Value,
        fallback: &CheckedEtcBinds,
    ) -> CheckedEtcBinds {
        let Some(items) = result.get("etcBinds").and_then(|value| value.as_array()) else {
            return CheckedEtcBinds {
                present: allowlisted_etc(fallback.present.iter().map(String::as_str)),
                linker_missing: fallback.linker_missing.clone(),
            };
        };
        CheckedEtcBinds {
            present: allowlisted_etc(items.iter().filter_map(|item| item.as_str())),
            linker_missing: result
                .get("linkerMissing")
                .and_then(|value| value.as_str())
                .map(str::to_string),
        }
    }

    fn allowlisted_etc<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        paths
            .into_iter()
            .filter(|path| crate::linux_execution::VERIFIER_ETC_ALLOWLIST.contains(path))
            .map(str::to_string)
            .collect()
    }

    fn fail_prepare_requested(host: &Host) -> bool {
        #[cfg(test)]
        {
            host.fail_prepare_verifier
        }
        #[cfg(not(test))]
        {
            let _ = host;
            false
        }
    }

    fn discard_leaf(leaf: &CgroupIdentity) {
        let _ = cgroup::kill_and_prove(leaf, Duration::from_secs(2));
        let _ = fs::remove_dir(&leaf.path);
    }

    fn host_toolchain_identity(toolchain: &Path) -> Result<String> {
        let rustc = Command::new(toolchain.join("bin/rustc"))
            .arg("-Vv")
            .output()
            .map_err(|_| {
                Error::VerifierConfinementUnavailable.with_context("toolchain_unavailable")
            })?;
        let cargo = Command::new(toolchain.join("bin/cargo"))
            .arg("-V")
            .output()
            .map_err(|_| {
                Error::VerifierConfinementUnavailable.with_context("toolchain_unavailable")
            })?;
        if !rustc.status.success() || !cargo.status.success() {
            return Err(Error::VerifierConfinementUnavailable.with_context("toolchain_unavailable"));
        }
        let rustc = String::from_utf8(rustc.stdout).map_err(|_| {
            Error::VerifierConfinementUnavailable.with_context("toolchain_unavailable")
        })?;
        let cargo = String::from_utf8(cargo.stdout).map_err(|_| {
            Error::VerifierConfinementUnavailable.with_context("toolchain_unavailable")
        })?;
        if rustc.trim().is_empty() || cargo.trim().is_empty() {
            return Err(Error::VerifierConfinementUnavailable.with_context("toolchain_unavailable"));
        }
        Ok(toolchain_identity_hash(&rustc, &cargo))
    }

    fn linker_gap(host: &Host, toolchain: &Path) -> Option<String> {
        let mut present = crate::linux_execution::present_etc_binds(Path::new("/"));
        if omit_linker(host) {
            present.retain(|path| path != "/etc/alternatives");
        }
        crate::linux_execution::unresolved_sandbox_cc(Path::new("/"), toolchain, &present)
    }

    fn prepare_verifier_scratch(scratch: &Path) -> Result<()> {
        fs::write(
            scratch.join("marker"),
            "Git administration is unavailable in this sandbox\n",
        )
        .map_err(Error::storage)?;
        fs::write(scratch.join("status.json"), b"").map_err(Error::storage)?;
        fs::write(scratch.join("result.json"), b"").map_err(Error::storage)?;
        Ok(())
    }

    fn result_cap() -> usize {
        crate::linux_execution::verifier_result_cap()
    }

    fn read_verifier_result(path: &Path) -> Result<serde_json::Value> {
        let bytes = crate::regular_file::read_regular_nofollow(path, result_cap() + 1)?;
        if bytes.len() > result_cap() {
            return Err(Error::guard("verifier result exceeds the read cap"));
        }
        let text =
            String::from_utf8(bytes).map_err(|_| Error::guard("verifier result is not utf-8"))?;
        if text.trim().is_empty() {
            return Err(Error::guard("verifier result is empty"));
        }
        serde_json::from_str(&text).map_err(|_| Error::guard("verifier result is not json"))
    }

    #[cfg(test)]
    fn plant_result(path: &Path, plant: super::super::VerifierResultPlant) {
        let _ = fs::remove_file(path);
        match plant {
            super::super::VerifierResultPlant::Symlink => {
                let secret = path.with_file_name("result-secret");
                let _ = fs::write(&secret, "SECRET-RESULT");
                let _ = std::os::unix::fs::symlink(&secret, path);
            }
            super::super::VerifierResultPlant::Fifo => {
                let _ = Command::new("mkfifo").arg(path).status();
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_preflight(
        host: &mut Host,
        config: &LinuxExecutionConfig,
        layout: &ToolchainLayout,
        leaf: &CgroupIdentity,
        tree: &Path,
        scratch: &Path,
        target: &Path,
        operation_id: &str,
    ) -> std::result::Result<(), String> {
        if let Err(error) = write_probe(target, break_probe(host)) {
            let _ = fail_verifier_launch(host, operation_id);
            return Err(error);
        }
        let probe = "cd /cargo-target/probe && CARGO_TARGET_DIR=/tmp/switchyard-probe-target cargo build --offline --locked\n";
        if !stage_ok(config, layout, leaf, tree, scratch, target, probe, host) {
            let _ = fail_verifier_launch(host, operation_id);
            return Err("toolchain_unavailable".into());
        }
        let metadata = "cargo metadata --locked --offline --format-version 1 --manifest-path /workspace/Cargo.toml >/tmp/switchyard-metadata.json\n";
        if !stage_ok(config, layout, leaf, tree, scratch, target, metadata, host) {
            let _ = fail_verifier_launch(host, operation_id);
            return Err("dependencies_unavailable".into());
        }
        Ok(())
    }

    fn write_probe(target: &Path, broken: bool) -> std::result::Result<(), String> {
        let probe = target.join("probe");
        fs::create_dir_all(probe.join("src")).map_err(|error| error.to_string())?;
        fs::write(
            probe.join("Cargo.toml"),
            "[package]\nname = \"switchyard-verifier-probe\"\nversion = \"0.0.0\"\nedition = \"2021\"\n",
        )
        .map_err(|error| error.to_string())?;
        let source = if broken {
            "fn main( {\n"
        } else {
            "fn main() {}\n"
        };
        fs::write(probe.join("src/main.rs"), source).map_err(|error| error.to_string())?;
        fs::write(
            probe.join("Cargo.lock"),
            "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 4\n\n[[package]]\nname = \"switchyard-verifier-probe\"\nversion = \"0.0.0\"\n",
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn stage_ok(
        config: &LinuxExecutionConfig,
        layout: &ToolchainLayout,
        leaf: &CgroupIdentity,
        tree: &Path,
        scratch: &Path,
        target: &Path,
        script: &str,
        host: &Host,
    ) -> bool {
        let _ = fs::write(scratch.join("status.json"), b"");
        let _ = fs::write(scratch.join("result.json"), b"");
        let deadline = crate::domain::now_ms().saturating_add(120_000);
        let Ok(mut proc) = spawn_verifier_supervisor(
            config,
            layout,
            leaf,
            tree,
            scratch,
            target,
            deadline,
            120,
            script,
            omit_linker(host),
        ) else {
            return false;
        };
        if wait_line(&proc.lines, Duration::from_secs(10))
            .ok()
            .as_deref()
            != Some("READY")
        {
            return false;
        }
        let Some(stdin) = proc.stdin.as_mut() else {
            return false;
        };
        if writeln!(stdin, "GO").and_then(|()| stdin.flush()).is_err() {
            return false;
        }
        let mut done = false;
        let wait_until = std::time::Instant::now() + Duration::from_secs(120);
        while std::time::Instant::now() < wait_until {
            let remaining = wait_until.saturating_duration_since(std::time::Instant::now());
            match wait_line(&proc.lines, remaining).ok() {
                Some(line) if line == "DONE" => {
                    done = true;
                    break;
                }
                Some(_) => {}
                None => break,
            }
        }
        drop(proc);
        if !done {
            return false;
        }
        let Ok(result) = read_verifier_result(&scratch.join("result.json")) else {
            return false;
        };
        result
            .get("scriptStatus")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
            && result
                .get("scriptSignaled")
                .and_then(serde_json::Value::as_bool)
                != Some(true)
            && result.get("scriptExit").and_then(serde_json::Value::as_i64) == Some(0)
    }

    fn decode_tail(result: &serde_json::Value, key: &str) -> Result<String> {
        let Some(text) = result.get(key).and_then(serde_json::Value::as_str) else {
            return Err(Error::guard("verifier tail is missing"));
        };
        let bytes = crate::linux_execution::b64_decode(text)
            .ok_or_else(|| Error::guard("verifier tail is not base64"))?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn break_probe(host: &Host) -> bool {
        #[cfg(test)]
        {
            host.verifier_break_probe
        }
        #[cfg(not(test))]
        {
            let _ = host;
            false
        }
    }

    fn omit_linker(host: &Host) -> bool {
        #[cfg(test)]
        {
            host.verifier_omit_linker
        }
        #[cfg(not(test))]
        {
            let _ = host;
            false
        }
    }

    fn toolchain_identity_hash(rustc: &str, cargo: &str) -> String {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(rustc.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(cargo.as_bytes());
        format!("sha256:{}", crate::canonical::sha256_hex(&bytes))
    }
} // mod os

#[cfg(all(feature = "linux-execution", target_os = "linux"))]
pub(super) use os::LinuxSession;
