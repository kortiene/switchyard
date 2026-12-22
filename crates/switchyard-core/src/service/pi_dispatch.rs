//! B5 composes the outbox, confined session and Linux effect ledger. Public
//! runtime observations never acquire mission/verification/quiescence authority.
//! Rust cgroup proofs are recorded as `CommandOrigin::HostSupervisor`.
use std::path::Path;
use std::time::Duration;

use super::*;
use crate::execution::confined_pi::{BRIDGE_WALL, ModelEgress, OpenLimits};
use crate::execution::confined_runtime::ConfinedRuntime;
use crate::execution::pi_runtime::{mapped, receipt_from_row};
use crate::linux_execution::MAX_DEADLINE_MS;
use crate::{ConfinedPiConfig, ConfinedPiSession, LinuxExecutionConfig, PiEffectOutcome};

/// Absolute budget for one forwarded effect, measured from the callback.
/// Half of [`BRIDGE_WALL`] (the 60-second bridge watchdog and policy
/// `wallSeconds`) so the tool can settle inside that wall instead of racing
/// it. The Linux ledger rejects anything above [`MAX_DEADLINE_MS`], which is
/// the same 60 seconds.
const CONFINED_EFFECT_DEADLINE_MS: i64 = BRIDGE_WALL.as_secs() as i64 * 1_000 / 2;

const _: () = assert!(CONFINED_EFFECT_DEADLINE_MS > 0);
const _: () = assert!(CONFINED_EFFECT_DEADLINE_MS <= MAX_DEADLINE_MS);
const _: () = assert!(CONFINED_EFFECT_DEADLINE_MS * 2 == BRIDGE_WALL.as_secs() as i64 * 1_000);

impl Host {
    /// Explicit credential-free conformance adapter. `fixture` is trusted Host
    /// configuration, never a command/model parameter. Egress stays denied
    /// unless `config.model_endpoint` names one operator endpoint. The product
    /// CLI stays on FakeRuntime unless `--runtime confined-pi` is passed.
    /// That path sets an endpoint only from `--model-endpoint`, and only when
    /// the value is a loopback IP literal pinned before launch. Omitting the
    /// flag keeps egress denied.
    pub fn open_confined_pi(
        db: &Path,
        config: ConfinedPiConfig,
        linux: LinuxExecutionConfig,
        fixture: &str,
    ) -> Result<Self> {
        Self::open_confined(db, config, linux, fixture, false)
    }

    /// Same as [`Self::open_confined_pi`], plus the `busy-once` stop-admission
    /// fixture. Compiled only with the `test-fixtures` feature, which the
    /// confinement probe enables from its dev-dependency. `cfg(test)` is not
    /// set on this library when that probe builds it.
    #[cfg(feature = "test-fixtures")]
    pub fn open_confined_test_fixture(
        db: &Path,
        config: ConfinedPiConfig,
        linux: LinuxExecutionConfig,
        fixture: &str,
    ) -> Result<Self> {
        Self::open_confined(db, config, linux, fixture, true)
    }

    fn open_confined(
        db: &Path,
        config: ConfinedPiConfig,
        linux: LinuxExecutionConfig,
        fixture: &str,
        test_fixtures: bool,
    ) -> Result<Self> {
        let db = canonical_db_path(db)?;
        let mut host = Self::open_with_runtime(&db, |_| {
            let runtime = if !test_fixtures {
                ConfinedRuntime::new(config, fixture)?
            } else {
                #[cfg(any(test, feature = "test-fixtures"))]
                {
                    ConfinedRuntime::new_for_harness(config, fixture)?
                }
                #[cfg(not(any(test, feature = "test-fixtures")))]
                {
                    // Unreachable. Only `open_confined_test_fixture` passes true,
                    // and that method exists only with `test-fixtures`.
                    let _ = (config, fixture);
                    return Err(Error::guard("busy-once is not a production fixture"));
                }
            };
            Ok(RuntimeAdapter::Confined(Box::new(runtime)))
        })?;
        host.enable_linux_execution(linux)?;
        // No bridge is opened until a mission binding is available. Each reopen
        // proves the old bridge empty before workspace recovery or dispatch.
        Ok(host)
    }

    /// Reconcile only an existing intent: reconstruct its frozen request and
    /// settle a retained Host receipt (or proven non-release) without scheduling Pi.
    pub(super) fn reconcile_confined_effect(
        &mut self,
        id: &str,
        effect: &crate::persistence::linux_execution::LinuxEffectRecord,
        proof: &Value,
    ) -> Result<bool> {
        use super::pi_linux_write::text;
        use crate::{LinuxExecutionRequest, LinuxOperation};
        if proof["proven"] != true || self.store.operation_superseded(id)? {
            return Ok(false);
        }
        let absent = effect.released_at.is_none()
            && effect.entered_at.is_none()
            && effect.receipt_json.is_none();
        if effect.receipt_json.is_none() && !absent {
            return Ok(false);
        }
        let stored: Value = serde_json::from_str(&effect.request_json).map_err(Error::storage)?;
        let op = &stored["operation"];
        let operation = match op["method"].as_str() {
            Some("write_file") => LinuxOperation::WriteFile {
                path: text(op, "path")?.into(),
                content: text(op, "content")?.into(),
            },
            Some("exec_start") => LinuxOperation::ExecStart {
                argv: op["argv"]
                    .as_array()
                    .ok_or_else(|| Error::guard("invalid frozen argv"))?
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| Error::guard("invalid frozen argument"))
                    })
                    .collect::<Result<Vec<_>>>()?,
            },
            Some("exec_status") => LinuxOperation::ExecStatus {
                start_operation_id: text(op, "startOperationId")?.into(),
                start_payload_hash: text(op, "startPayloadHash")?.into(),
            },
            Some("exec_cancel") => LinuxOperation::ExecCancel {
                start_operation_id: text(op, "startOperationId")?.into(),
                start_payload_hash: text(op, "startPayloadHash")?.into(),
            },
            _ => return Ok(false),
        };
        let binding = RuntimeBinding {
            mission_id: effect.mission_id.clone(),
            attempt_id: effect.attempt_id.clone(),
            session_id: effect.session_id.clone(),
            generation: self.generation(),
        };
        self.accept_runtime_binding(&binding, &effect.mission_id)?;
        let request = LinuxExecutionRequest {
            binding,
            operation,
            tool_task_id: text(&stored, "toolTaskId")?.into(),
            effect_key: text(&stored, "effectKey")?.into(),
            capability_scope: text(&stored, "scope")?.into(),
            deadline_ms: stored["deadlineMs"]
                .as_i64()
                .ok_or_else(|| Error::guard("missing frozen deadline"))?,
        };
        request.validate()?;
        if request.operation_id()? != id || request.payload_hash()? != effect.payload_hash {
            return Err(Error::guard("frozen Linux intent identity changed"));
        }
        if let Some(raw) = &effect.receipt_json {
            let receipt: Value = serde_json::from_str(raw).map_err(Error::storage)?;
            if receipt["backend"] != crate::linux_execution::BUBBLEWRAP_BACKEND {
                return Err(Error::guard("invalid retained Linux backend"));
            }
            self.store.complete_linux(&request, &receipt, proof)?;
        } else {
            self.store.linux_not_applied(&request, proof)?;
        }
        Ok(true)
    }

    pub(super) fn confined_mut(&mut self) -> Result<&mut ConfinedRuntime> {
        match &mut self.runtime {
            RuntimeAdapter::Confined(runtime) => Ok(runtime),
            _ => Err(Error::guard("Host was not opened with confined Pi")),
        }
    }

    pub(super) fn ensure_confined_session(&mut self, mission_id: &str) -> Result<()> {
        let mission = self.store.load_mission(mission_id)?;
        // A draft mission has no freeze, so a bridge opened for it would be
        // granted no model connections, and the planning work admitted next
        // in this process would be sent on that bridge. Nothing is sent or
        // asked in draft, so no caller needs a bridge there.
        if mission.phase == Phase::Draft {
            return Err(Error::guard(
                "a draft mission has no freeze; no confined bridge is opened for it",
            ));
        }
        let binding = self.binding(&mission);
        self.accept_runtime_binding(&binding, mission_id)?;
        if self.confined_mut()?.is_released(&binding.session_id) {
            return Ok(());
        }
        if let Some(session) = self.confined_mut()?.sessions.get(&binding.session_id) {
            if session.binding() != &binding {
                return Err(Error::guard("confined session binding mismatch"));
            }
            // Every confined operation passes here. A refusal this attempt
            // already has is raised before the operation goes on, also when
            // no bridge call follows.
            if session.model_egress_exhausted() {
                self.exhaust_runtime_budget(mission_id)?;
            }
            return Ok(());
        }
        // Ctrl-C was pressed and this process has no bridge for the mission.
        // Every call on a bridge opened now would return at once, so the
        // open would fail, and it would use up this generation: a generation
        // is launched once. Nothing is launched and nothing is recorded. The
        // stop path clears the flag before it opens a bridge to stop.
        if crate::operator_stop_requested() {
            return Err(Error::guard(crate::error::OPERATOR_STOP_NO_OPEN));
        }
        #[cfg(feature = "test-fixtures")]
        if self.confined_mut()?.take_interrupt_next_open() {
            crate::request_operator_stop();
        }
        let initialized = self.store.runtime_initialized(&binding.attempt_id)?;
        // Frozen generation wall and model-request cap. Direct session opens
        // keep the 60s conformance watchdog. No product-mode flag.
        // TODO(#217): the product fixture should keep this wall. Do not add a
        // product-mode flag here; the freeze is the gate.
        // `open_budgets` checks the freeze against the attempt before it
        // reads a number. A drifted freeze grants no frozen wall and no
        // model connections, and the drift is recorded there. Cancel and
        // pause do not parse budgets. A pre-#218 freeze has no budget keys:
        // absence is the old wall, and allowance 0 for the model splice. A
        // mission that is cancelling, pausing, paused, or terminal sends no
        // work. A bridge opened then exists to stop or release it, or to ask
        // Pi about unacknowledged commands (`close_confined_work`). It gets
        // 0. The session subtracts what earlier generations recorded.
        let granted = self.open_budgets(mission_id)?;
        let wall = granted.bridge_wall.unwrap_or(BRIDGE_WALL);
        // Same stored freeze the host later measures. Cancel and pause skip
        // `open_budgets`, but the launch backstop still follows that freeze
        // so a reopened bridge is not capped at the legacy 10s rlimit.
        let cpu_rlimit_seconds = crate::budget::bridge_cpu_rlimit_seconds(
            self.frozen_budgets(mission_id)
                .ok()
                .flatten()
                .and_then(|budgets| budgets.bridge_cpu),
        );
        let model_egress = if self.confined_mut()?.conformance_egress() {
            ModelEgress::Conformance
        } else {
            ModelEgress::Mission {
                frozen_cap: granted.max_model_requests,
                no_work: granted.no_work,
            }
        };
        let digest = self.confined_mut()?.runtime_digest.clone();
        let runtime = self.confined_mut()?;
        let test_fixtures = runtime.allow_test_fixtures();
        let opened = ConfinedPiSession::open_keeping(
            &runtime.config,
            binding.clone(),
            &runtime.fixture,
            initialized,
            Some(&digest),
            test_fixtures,
            OpenLimits {
                wall,
                cpu_rlimit_seconds,
                model_egress,
            },
        );
        let session = match opened {
            Ok(session) => session,
            Err(failure) => {
                // Ctrl-C arrived while the bridge was opening. The calls of
                // the open returned at once because of the flag, not because
                // the bridge misbehaved, so this is not an uncertain
                // execution. The bridge was launched, and this generation
                // cannot be launched again. It is stopped under proof here
                // and kept as a stopped session. The cancel that follows
                // proves on it again and confirms, without a second open.
                // It accepted no command, so the cancel is one Pi never
                // received.
                if crate::operator_stop_requested() {
                    if let Some(mut session) = failure.launched {
                        self.note_bridge_up(&binding.attempt_id)?;
                        self.note_bridge_down(&binding.attempt_id);
                        let _ = session.stop();
                        let mut lifecycle = session.lifecycle();
                        self.stamp_attempt_clock(&binding.attempt_id, &mut lifecycle);
                        self.store.save_pi_host(
                            &binding.attempt_id,
                            binding.generation,
                            &lifecycle,
                            &Value::Null,
                        )?;
                        self.confined_mut()?
                            .sessions
                            .insert(binding.session_id.clone(), *session);
                    }
                    return Err(failure.error);
                }
                if !mission.phase.is_terminal() {
                    self.uncertainty(&mission, AttentionReason::ExecutionUncertain)?;
                }
                return Err(failure.error);
            }
        };
        self.note_bridge_up(&binding.attempt_id)?;
        let mut lifecycle = session.lifecycle();
        self.stamp_attempt_clock(&binding.attempt_id, &mut lifecycle);
        self.store.save_pi_host(
            &binding.attempt_id,
            binding.generation,
            &lifecycle,
            &Value::Null,
        )?;
        self.store.mark_runtime_initialized(&binding.attempt_id)?;
        // An earlier generation's refusal is in the history this open folded.
        // It is raised below, once the session is in the map.
        let exhausted = session.model_egress_exhausted();
        self.confined_mut()?
            .sessions
            .insert(binding.session_id.clone(), session);
        if exhausted {
            self.exhaust_runtime_budget(mission_id)?;
        }
        #[cfg(feature = "test-fixtures")]
        if self
            .confined_mut()?
            .take_interrupt_at(crate::CtrlCPoint::AfterOpen)
        {
            crate::request_operator_stop();
        }
        // The previous generation was just proved dead by `rekill_and_prove`
        // inside `open`. An unsettled submission still in its sqlite belongs
        // to that generation. This process has not submitted yet, so the
        // count is not this generation's own turn and it is not a timeout.
        self.note_unsettled_dead_generation(mission_id)?;
        Ok(())
    }

    /// `recovered.proven` is the fresh cgroup proof of the generation that
    /// just died. A submission still open there is `unsettled_turn`. The way
    /// out is cancel, then `confirm_cancelled`, on that same stop path.
    fn note_unsettled_dead_generation(&mut self, mission_id: &str) -> Result<()> {
        let mission = self.store.load_mission(mission_id)?;
        if mission.phase.is_terminal()
            || matches!(
                mission.phase,
                Phase::Cancelling | Phase::Pausing | Phase::NeedsAttention
            )
        {
            return Ok(());
        }
        let binding = self.binding(&mission);
        let Some(dead_generation) = self.recovered_dead_generation(&binding)? else {
            return Ok(());
        };
        let ids: Vec<String> = self
            .store
            .list_commands(mission_id)?
            .into_iter()
            .filter(|command| command.kind.is_runtime_bound())
            .map(|command| command.request_id)
            .take(32)
            .collect();
        // The confinement probe makes this inspect fail in the bridge: the
        // frame that names this id is too long to send.
        #[cfg(feature = "test-fixtures")]
        let ids = {
            let mut ids = ids;
            ids.extend(self.confined_mut()?.take_oversized_turn_inspect_id());
            ids
        };
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        // One signal: `pi.live.run` on the pi.live document. Inspect failure
        // is fail-closed in this process; a later ensure would not re-check.
        let snapshot = match self.confined_inspect(&binding, &id_refs) {
            Ok(snapshot) => snapshot,
            // Ctrl-C made the inspect return at once. The bridge was not
            // asked, so nothing is known about the turn and nothing is
            // recorded about it. The stop path that follows settles the
            // mission on this bridge. The error is what says so. An inspect
            // that failed for another reason while the stop was pending is
            // unreadable like any other.
            Err(error) if error.is_operator_stop() => return Err(error),
            Err(_) => {
                self.admit_unsettled_turn(mission_id, "unreadable")?;
                return Ok(());
            }
        };
        let Some(turn) = snapshot["liveRun"].as_str().filter(|turn| !turn.is_empty()) else {
            return Ok(());
        };
        // `pi.live.run` survives SIGKILL because endRun never ran. Flag here,
        // before the reconcile and before replay, so the turn is recorded
        // ahead of any `execution_uncertain` for the same crash. The way out
        // is cancel, then `confirm_cancelled`.
        // Open already compared `network` via `runtime_config_mismatch`.
        let has_endpoint = self.confined_mut()?.config.model_endpoint.is_some();
        self.record_dead_generation_turn(mission_id, turn, has_endpoint, dead_generation)?;
        Ok(())
    }

    /// Decide from the Linux ledger whether the turn a proven-dead
    /// generation left open is `unsettled_turn`, and record it if so.
    ///
    /// `turn` is what the bridge reported for `pi.live.run`. The decision is
    /// [`dead_generation_turn_unsettled`], which reads only stored rows.
    /// Returns whether the turn is unsettled.
    fn record_dead_generation_turn(
        &mut self,
        mission_id: &str,
        turn: &str,
        has_endpoint: bool,
        dead_generation: u64,
    ) -> Result<bool> {
        let views = self.store.linux_views(mission_id)?;
        if !dead_generation_turn_unsettled(&views, has_endpoint, dead_generation) {
            return Ok(false);
        }
        self.admit_unsettled_turn(mission_id, turn)?;
        Ok(true)
    }

    /// The open proved a previous generation's cgroup empty. That generation
    /// is dead. `pi.live.run` from it is not cleared here. The number is the
    /// generation that died, used to tell its own tool receipt from an older one.
    fn recovered_dead_generation(&mut self, binding: &RuntimeBinding) -> Result<Option<u64>> {
        let recovered = self
            .confined_mut()?
            .sessions
            .get(&binding.session_id)
            .map(|session| session.lifecycle()["recovered"].clone())
            .unwrap_or(Value::Null);
        if recovered["proven"] != true {
            return Ok(None);
        }
        Ok(recovered["generation"].as_u64())
    }

    /// Record `unsettled_turn` for a turn the dead generation left open.
    ///
    /// `turn` is the Pi run id, the request id of the submit Pi refused as
    /// busy, or `unreadable` when the bridge could not be asked. It is
    /// evidence about the turn and not a digest of the content,
    /// so it goes into the supervisor receipt of this fact. The fact carries
    /// no content digest: one would replace the mission's digest, and a
    /// later review or publication is bound to that digest.
    pub(crate) fn admit_unsettled_turn(&mut self, mission_id: &str, turn: &str) -> Result<()> {
        let mission = self.store.load_mission(mission_id)?;
        if mission.phase == Phase::NeedsAttention || mission.phase.is_terminal() {
            return Ok(());
        }
        self.admit_host_fact(
            &mission,
            CommandBody::DetectUncertainty {
                reason: AttentionReason::UnsettledTurn,
                content_digest: None,
            },
            Some(json!({"unsettledTurn": turn}).to_string()),
        )?;
        Ok(())
    }

    fn confined_call(
        &mut self,
        binding: &RuntimeBinding,
        method: &str,
        command: Option<&str>,
        params: Value,
    ) -> Result<Value> {
        self.accept_runtime_binding(binding, &binding.mission_id)?;
        // Move only the session, not the adapter identity, out while the callback
        // borrows Host. On unwind the local session's Drop terminates the bridge;
        // its durable record prevents a same-generation replacement.
        let mut session = self
            .confined_mut()?
            .sessions
            .remove(&binding.session_id)
            .ok_or_else(|| Error::guard("confined session is unavailable"))?;
        self.barrier("bridge-live");
        let result = session.call(binding, method, command, params, &mut |effect| {
            // PiBridge checks the wire binding; each mapper repeats Host fencing.
            if self
                .accept_runtime_binding(binding, &binding.mission_id)
                .is_err()
            {
                return PiEffectOutcome::Rejected;
            }
            let deadline = now_ms().saturating_add(CONFINED_EFFECT_DEADLINE_MS);
            match confined_effect_route(effect["payload"]["method"].as_str()) {
                ConfinedEffectRoute::Write => {
                    self.execute_pi_linux_write(binding, effect, deadline)
                }
                ConfinedEffectRoute::Process => {
                    self.execute_pi_linux_process(binding, effect, deadline)
                }
                ConfinedEffectRoute::Rejected => PiEffectOutcome::Rejected,
            }
        });
        let wall_hit = session.wall_exhausted();
        let egress_exhausted = session.model_egress_exhausted();
        // A bridge that exits inside the call is stopped by its session. The
        // attempt clock stops with it, before the lifecycle is stamped.
        if session.generation_stopped() {
            self.note_bridge_down(&binding.attempt_id);
        }
        let mut lifecycle = session.lifecycle();
        self.stamp_attempt_clock(&binding.attempt_id, &mut lifecycle);
        self.confined_mut()?
            .sessions
            .insert(binding.session_id.clone(), session);
        let observed = if method == "runtime.inspect" {
            result.as_ref().ok().cloned()
        } else {
            None
        };
        let previous = self.store.pi_host_view(&binding.attempt_id)?;
        let observation = observed.unwrap_or_else(|| {
            previous
                .map(|v| v["observation"].clone())
                .unwrap_or(Value::Null)
        });
        self.store.save_pi_host(
            &binding.attempt_id,
            binding.generation,
            &lifecycle,
            &observation,
        )?;
        if wall_hit {
            let mission = self.store.load_mission(&binding.mission_id)?;
            if !mission.phase.is_terminal()
                && !matches!(
                    mission.phase,
                    Phase::NeedsAttention | Phase::Pausing | Phase::Cancelling
                )
            {
                self.exhaust_runtime_budget(&binding.mission_id)?;
            }
        } else if let Err(error) = &result
            && lifecycle["phase"] == "stopped"
        {
            self.terminate_linux_writers(&binding.mission_id)?;
            let mission = self.store.load_mission(&binding.mission_id)?;
            if !mission.phase.is_terminal()
                && !matches!(mission.phase, Phase::Pausing | Phase::Cancelling)
                && !error.is_transient()
            {
                self.uncertainty(&mission, AttentionReason::ExecutionUncertain)?;
            }
        }
        if egress_exhausted {
            // The splice refused a connection at the frozen allowance. Every
            // bridge call lands here, the foreground poll included. This is
            // `detect_uncertainty` only. It writes nothing once the mission
            // is in `needs_attention`, stopping, or terminal.
            self.exhaust_runtime_budget(&binding.mission_id)?;
        }
        result
    }

    fn confined_inspect(&mut self, binding: &RuntimeBinding, ids: &[&str]) -> Result<Value> {
        self.confined_call(binding, "runtime.inspect", None, json!({"commandIds":ids}))
    }

    /// Pi's inspect row for one request id, unmapped.
    fn confined_command_row(
        &mut self,
        binding: &RuntimeBinding,
        request_id: &str,
    ) -> Result<Value> {
        let snapshot = self.confined_inspect(binding, &[request_id])?;
        snapshot["commands"]
            .as_array()
            .filter(|rows| rows.len() == 1)
            .map(|rows| rows[0].clone())
            .ok_or_else(|| Error::guard("invalid confined command snapshot"))
    }

    fn confined_receipt(
        &mut self,
        request: &RuntimeRequest,
        payload: &Value,
    ) -> Result<Option<RuntimeReceipt>> {
        crate::execution::pi_runtime::require_work_brief_for_send(request, payload)?;
        crate::execution::PiRuntime::validate_command(request, payload)?;
        let (method, params) = mapped(request, payload)?;
        let snapshot = self.confined_inspect(&request.binding, &[&request.request_id])?;
        let rows = snapshot["commands"]
            .as_array()
            .filter(|r| r.len() == 1)
            .ok_or_else(|| Error::guard("invalid confined command snapshot"))?;
        receipt_from_row(request, method, &params, &rows[0])
    }

    /// Bridge wall, attempt wall, and bridge CPU from the freeze. The frozen
    /// 40 is not counted here. The splice allowance enforces that cap, and
    /// [`Self::confined_call`] raises its exhaustion.
    fn enforce_observed(&mut self, binding: &RuntimeBinding) -> Result<()> {
        let (bridge, verifier) = self.attempt_clock(&binding.attempt_id).components();
        let (generation, cpu, wall_hit) = self.confined_generation_usage(&binding.session_id);
        let usage = crate::budget::BudgetUsage {
            bridge_generation: if wall_hit {
                Duration::from_secs(crate::BRIDGE_WALL_SECONDS.saturating_add(1))
            } else {
                generation
            },
            bridge_outside_verify: bridge,
            verifier,
            bridge_cpu: cpu,
        };
        self.enforce_usage(&binding.mission_id, &usage)
    }

    /// [`Self::enforce_observed`] for a caller that goes on either way.
    /// Exhaustion is recorded on the mission and is not an error here.
    fn record_exhausted_usage(&mut self, binding: &RuntimeBinding) -> Result<()> {
        match self.enforce_observed(binding) {
            Err(error) if error.category() == "runtime_budget_exhausted" => Ok(()),
            other => other,
        }
    }

    fn confined_generation_usage(&mut self, session_id: &str) -> (Duration, Duration, bool) {
        let Ok(runtime) = self.confined_mut() else {
            return (Duration::ZERO, Duration::ZERO, false);
        };
        let Some(session) = runtime.sessions.get(session_id) else {
            return (Duration::ZERO, Duration::ZERO, false);
        };
        let cpu = session
            .lifecycle()
            .get("cgroup")
            .and_then(|cgroup| cgroup.get("path"))
            .and_then(Value::as_str)
            .and_then(|path| crate::linux_execution::cgroup::cpu_usage(Path::new(path)))
            .unwrap_or(Duration::ZERO);
        (session.generation_elapsed(), cpu, session.wall_exhausted())
    }

    /// Ask Pi what it holds for a command it has not acknowledged to this
    /// host. `None` means Pi has no record of it.
    ///
    /// A record is compared with the approved brief. When no stored plan binds
    /// to the approval, that brief cannot be built and a record could not be
    /// checked, so the brief error is returned. Absence needs no brief and is
    /// still reported, so a damaged plan cannot keep an unsent command from
    /// being closed or a stop from completing.
    fn confined_lookup_unacknowledged(
        &mut self,
        mission: &MissionRecord,
        commands: &[crate::domain::CommandRecord],
        binding: &RuntimeBinding,
        command: &crate::domain::CommandRecord,
        payload: &Value,
    ) -> Result<Option<RuntimeReceipt>> {
        match unacknowledged_request(mission, commands, binding, command, payload) {
            Ok(request) => self.confined_receipt(&request, payload),
            Err(error) => {
                let row = self.confined_command_row(binding, &command.request_id)?;
                absent_without_brief(error, &command.request_id, &row)
            }
        }
    }

    /// What Pi holds for a Pause or Cancel, read without sending it.
    fn confined_stop_lookup(
        &mut self,
        mission: &MissionRecord,
        binding: &RuntimeBinding,
        command: &crate::domain::CommandRecord,
    ) -> Result<StopLookup> {
        let payload = serde_json::from_str(&command.payload_canonical).map_err(Error::storage)?;
        let request = super::attach_work_brief(
            true,
            mission,
            &payload,
            RuntimeRequest {
                binding: binding.clone(),
                request_id: command.request_id.clone(),
                payload_hash: command.payload_hash.clone(),
                method: "abort",
                work_brief: None,
            },
        )?;
        crate::execution::PiRuntime::validate_command(&request, &payload)?;
        let (method, params) = mapped(&request, &payload)?;
        let row = self.confined_command_row(binding, &command.request_id)?;
        if pi_has_no_record(&command.request_id, &row)? {
            return Ok(StopLookup::Absent);
        }
        Ok(match receipt_from_row(&request, method, &params, &row)? {
            Some(receipt) => StopLookup::Settled(receipt),
            None => StopLookup::Held,
        })
    }

    /// Pi cannot hold a record of this stop. See
    /// [`ConfinedRuntime::note_stop_unsent`]. A host without a confined
    /// runtime has nothing to note.
    pub(super) fn note_stop_unsent(&mut self, request_id: &str) {
        if let Ok(runtime) = self.confined_mut() {
            runtime.note_stop_unsent(request_id);
        }
    }

    fn confined_send(
        &mut self,
        request: &RuntimeRequest,
        payload: &Value,
    ) -> Result<RuntimeReceipt> {
        crate::execution::pi_runtime::require_work_brief_for_send(request, payload)?;
        crate::execution::PiRuntime::validate_command(request, payload)?;
        let (method, params) = mapped(request, payload)?;
        // Pi may accept this request even when the call fails, so "Pi has no
        // record of it" stops holding here, for work and for a stop alike.
        // Pi may also still be working on it when the call is abandoned.
        let runtime = self.confined_mut()?;
        runtime.forget_work_absent(&request.binding.session_id, &request.request_id);
        runtime.forget_stop_unsent(&request.request_id);
        runtime.note_send_began(&request.binding.session_id, &request.request_id);
        #[cfg(feature = "test-fixtures")]
        if method == "runtime.abort"
            && let Some(hook) = runtime.before_next_abort.take()
        {
            hook();
        }
        self.confined_call(&request.binding, method, Some(&request.request_id), params)?;
        self.barrier("pi-before-ack");
        // Read the public durable receipt, including hash/binding checks, rather
        // than trusting a successful transport return as an admission fact.
        self.confined_receipt(request, payload)?
            .ok_or_else(|| Error::guard("confined command has no settled receipt"))
    }

    fn confined_history(&mut self, mission: &MissionRecord) -> Result<()> {
        let result = self.check_confined_history(mission);
        #[cfg(feature = "test-fixtures")]
        if self
            .confined_mut()?
            .take_interrupt_at(crate::CtrlCPoint::AfterHistoryCheck)
        {
            crate::request_operator_stop();
        }
        // Ctrl-C makes the outstanding inspect return at once. That is not
        // a disagreement between the host and Pi, and the bridge did
        // nothing wrong, so no uncertainty is recorded for it. The error is
        // still returned, and the stop path that follows settles the
        // mission. The error is what says so, not the flag: a disagreement
        // found while the stop is pending is recorded like any other,
        // because the stop path does not run this check again.
        if let Err(error) = &result
            && !error.is_transient()
            && !mission.phase.is_terminal()
            && !error.is_operator_stop()
        {
            self.uncertainty(mission, AttentionReason::ExecutionUncertain)?;
        }
        result
    }

    /// The last measurement before a work-bearing send: a first submit or
    /// steer, and the replay of acknowledged work. The dispatch measured
    /// when it started. The history check, the lookups and the sends of
    /// earlier commands ran since, so a frozen wall or the CPU limit can
    /// have been crossed in between. `true` means the attempt is exhausted:
    /// that is recorded on the mission, and the caller sends nothing more.
    /// An abort is not work and is never held back by this.
    fn exhausted_before_work(&mut self, binding: &RuntimeBinding) -> Result<bool> {
        #[cfg(feature = "test-fixtures")]
        if let Some(step) = self.confined_mut()?.take_time_before_next_work() {
            self.pass_bridge_time_for_test(&binding.mission_id, step)?;
        }
        self.record_exhausted_usage(binding)?;
        Ok(self.store.load_mission(&binding.mission_id)?.phase == Phase::NeedsAttention)
    }

    fn check_confined_history(&mut self, mission: &MissionRecord) -> Result<()> {
        let binding = self.binding(mission);
        let commands = self.store.list_commands(&mission.id)?;
        // Acknowledged briefs are rebuilt from the plan the approval recorded.
        // A later change to the stored plan must not fail this check, which
        // also runs before an abort is sent.
        let recorded = crate::freeze::with_recorded_plan(mission, &commands);
        for command in commands
            .iter()
            .filter(|c| c.state == CommandState::Acknowledged && c.kind.is_runtime_bound())
        {
            // A stop this host proved on an already stopped bridge was never
            // delivered, so Pi has no receipt to compare. The row is accepted
            // only while Pi holds no record of that request. Any other stored
            // receipt, a near-marker included, is checked as a Pi receipt.
            if is_host_settle_acknowledgement(command) {
                let row = self.confined_command_row(&binding, &command.request_id)?;
                if !pi_has_no_record(&command.request_id, &row)? {
                    return Err(Error::guard(
                        "Host/Pi receipt disagreement: Pi holds a record of a stop the host proved without delivering it",
                    ));
                }
                continue;
            }
            let payload =
                serde_json::from_str(&command.payload_canonical).map_err(Error::storage)?;
            let request = super::attach_work_brief(
                true,
                &recorded,
                &payload,
                RuntimeRequest {
                    binding: binding.clone(),
                    request_id: command.request_id.clone(),
                    payload_hash: command.payload_hash.clone(),
                    method: RuntimeAdapter::runtime_method(command.kind),
                    work_brief: None,
                },
            )?;
            let receipt = self
                .confined_receipt(&request, &payload)?
                .ok_or_else(|| Error::guard("acknowledged confined command is missing"))?;
            let stored: Value = serde_json::from_str(
                command
                    .runtime_receipt_json
                    .as_deref()
                    .ok_or_else(|| Error::guard("missing Host receipt"))?,
            )
            .map_err(Error::storage)?;
            if stored
                != serde_json::from_str::<Value>(&receipt_json(&receipt, "pi-confined-v1"))
                    .map_err(Error::storage)?
            {
                return Err(Error::guard("Host/Pi receipt disagreement"));
            }
        }
        Ok(())
    }

    /// Operator `request_verification` on a host whose profile sets
    /// `host_proves_settle`. The operator body is not a ledger command.
    ///
    /// Order: abort the session, `stop` (which drops the model proxy and runs
    /// `rekill_and_prove`), `reconcile_execution`, then `ops_blocked`. Only a
    /// proven empty bridge with reconciled effects admits
    /// `RequestVerification{quiescent:true}` through [`Host::admit_host_fact`].
    /// A bridge whose splice refused a connection at the frozen allowance
    /// admits `detect_uncertainty` / `runtime_budget_exhausted` instead.
    pub(super) fn settle_confined_under_proof(
        &mut self,
        request: AdmitRequest,
    ) -> Result<AdmitResult> {
        let mission = self.store.load_mission(&request.mission_id)?;
        // Same gates as [`Host::admit_checked`]. The operator body is still
        // not admitted; only the host fact is, after the proof.
        let _attempt = require_active_attempt(&mission, &request)?;
        self.refuse_terminal_or_stale(&mission, request.expected_revision)?;
        if mission.phase != Phase::Implementing {
            return Err(Error::IllegalTransition {
                from: mission.phase.to_string(),
                command: "request_verification".into(),
            });
        }
        self.refuse_drift_or_plan_mismatch(&mission, CommandKind::RequestVerification)?;
        self.ensure_confined_session(&mission.id)?;
        let binding = self.binding(&mission);
        if self.confined_mut()?.is_released(&binding.session_id) {
            return Err(Error::SettleNotProven);
        }
        // The abort below closes the bridge. While it can still be asked,
        // check the acknowledged history and recover work Pi accepted whose
        // host acknowledgement was lost. Work Pi has no record of stays
        // pending and is remembered as observed absent. A bridge an earlier
        // settle already stopped cannot be asked, so nothing is learned here.
        if !self.bridge_already_stopped(&binding)? {
            // Bridge CPU is read from the cgroup, which the stop below
            // empties. Measure the walls and the CPU while it can be read.
            // An exhausted budget is `detect_uncertainty`, as in the poll,
            // and verification is not admitted.
            self.enforce_observed(&binding)?;
            self.confined_history(&mission)?;
            self.recover_lost_work(&mission, &binding, AbsentWork::Remember)?;
        }
        let proof = self.abort_stop_and_prove(&binding)?;
        self.reconcile_execution(&mission.id)?;
        // `stop` has written the final connection count. A connection the
        // splice refused at the frozen allowance is budget exhaustion. It is
        // recorded as `detect_uncertainty` and verification is not admitted.
        if self.confined_egress_exhausted(&binding.session_id) {
            self.exhaust_runtime_budget(&mission.id)?;
            return Err(Error::RuntimeBudgetExhausted);
        }
        // The generation's time is final now. Measure the bridge wall and
        // the attempt wall once more, with the abort and the stop included.
        self.enforce_observed(&binding)?;
        let current = self.store.load_mission(&mission.id)?;
        if current.phase != Phase::Implementing {
            return Err(Error::SettleNotProven);
        }
        if proof.get("proven").and_then(Value::as_bool) != Some(true)
            || self.settle_blocked(&mission.id)?
        {
            return Err(Error::SettleNotProven);
        }
        #[cfg(feature = "test-fixtures")]
        if self
            .confined_mut()?
            .take_interrupt_at(crate::CtrlCPoint::BeforeSettleFact)
        {
            crate::request_operator_stop();
        }
        // Ctrl-C during the settle: the abort above returned at once and
        // its result was not read, but the bridge was stopped and proved
        // all the same. The operator asked to stop, so verification is not
        // admitted, and the caller cancels on the stopped bridge. The stop
        // is read once, at the admission boundary of this fact in
        // `admit_plan`, after the reload below and directly before the
        // transaction. A check here would miss a stop that arrives while
        // the mission is reloaded and the admission is prepared.
        let current = self.store.load_mission(&mission.id)?;
        self.admit_host_fact(
            &current,
            CommandBody::RequestVerification { quiescent: true },
            None,
        )
    }

    /// The model splice of this session refused a connection at its
    /// allowance. A session that is not in the map has nothing to report.
    fn confined_egress_exhausted(&mut self, session_id: &str) -> bool {
        self.confined_mut()
            .ok()
            .and_then(|runtime| runtime.sessions.get(session_id))
            .is_some_and(ConfinedPiSession::model_egress_exhausted)
    }

    /// The live bridge of this session has a model splice opened with
    /// allowance 0 because the mission was sending no work.
    fn splice_closed_to_work(&mut self, session_id: &str) -> bool {
        self.confined_mut()
            .ok()
            .and_then(|runtime| runtime.sessions.get(session_id))
            .is_some_and(ConfinedPiSession::splice_closed_to_work)
    }

    fn settle_blocked(&self, mission_id: &str) -> Result<bool> {
        if self.store.ops_blocked(mission_id)? {
            return Ok(true);
        }
        Ok(self.store.linux_views(mission_id)?.iter().any(|view| {
            !view.superseded && !matches!(view.state.as_str(), "completed" | "not_applied")
        }))
    }

    /// Ask the live bridge about every pending runtime work command. Nothing
    /// is resubmitted to discover a receipt. A command Pi holds a settled
    /// receipt for is acknowledged with that receipt: Pi accepted it and the
    /// host acknowledgement was lost. `absent` says what happens to a command
    /// Pi has no record of.
    fn recover_lost_work(
        &mut self,
        mission: &MissionRecord,
        binding: &RuntimeBinding,
        absent: AbsentWork,
    ) -> Result<()> {
        let commands = self.store.list_commands(&mission.id)?;
        for command in commands
            .iter()
            .filter(|c| c.state == CommandState::Pending && is_runtime_work(c.kind))
        {
            let payload =
                serde_json::from_str(&command.payload_canonical).map_err(Error::storage)?;
            let found = self
                .confined_lookup_unacknowledged(mission, &commands, binding, command, &payload)?;
            if let Some(receipt) = found {
                self.store
                    .acknowledge(&command.id, &receipt_json(&receipt, "pi-confined-v1"))?;
                continue;
            }
            match absent {
                AbsentWork::Supersede => self.store.supersede_pending(
                    &command.id,
                    "admission closed before runtime accepted this command",
                )?,
                AbsentWork::Remember => self
                    .confined_mut()?
                    .note_work_absent(&binding.session_id, &command.request_id),
            }
        }
        Ok(())
    }

    /// The bridge is stopped and cannot be asked. Supersede only the pending
    /// runtime work a live bridge was asked about earlier in this owner
    /// generation and had no record of. Every other pending command stays
    /// pending: Pi may hold its receipt, and the next generation asks.
    fn supersede_work_observed_absent(&mut self, binding: &RuntimeBinding) -> Result<()> {
        let commands = self.store.list_commands(&binding.mission_id)?;
        let runtime = self.confined_mut()?;
        let absent: Vec<String> = work_observed_absent(&commands, runtime, &binding.session_id)
            .map(|command| command.id.clone())
            .collect();
        for id in absent {
            self.store
                .supersede_pending(&id, "admission closed before runtime accepted this command")?;
        }
        Ok(())
    }

    /// Terminal and paused missions send no work. Pending runtime work is
    /// closed by what Pi says about it: a live bridge is asked, and a bridge
    /// this generation already stopped or released falls back to what it was
    /// asked earlier. With no pending work no bridge is opened.
    fn close_confined_work(
        &mut self,
        mission: &MissionRecord,
        binding: &RuntimeBinding,
    ) -> Result<()> {
        let pending = self
            .store
            .list_commands(&mission.id)?
            .iter()
            .any(|c| c.state == CommandState::Pending && is_runtime_work(c.kind));
        if !pending {
            return Ok(());
        }
        if self.confined_mut()?.is_released(&binding.session_id)
            || self.bridge_already_stopped(binding)?
        {
            return self.supersede_work_observed_absent(binding);
        }
        self.ensure_confined_session(&mission.id)?;
        self.recover_lost_work(mission, binding, AbsentWork::Supersede)
    }

    /// The bridge was already stopped. `stop` kills and reaps the direct child
    /// before it records `uncertain`, so that phase is never written while the
    /// direct child is alive. `uncertain` means the leaf was not proven empty,
    /// so descendants such as tool processes may still be running. A later
    /// stop must `reprove` instead of sending another abort.
    fn bridge_already_stopped(&mut self, binding: &RuntimeBinding) -> Result<bool> {
        let Some(session) = self.confined_mut()?.sessions.get(&binding.session_id) else {
            return Ok(false);
        };
        let lifecycle = session.lifecycle();
        let phase = lifecycle["phase"].as_str().unwrap_or("");
        Ok(phase == "stopped" || phase == "uncertain")
    }

    /// Re-run the cgroup proof on a bridge settle already stopped, and store it.
    /// The session goes back in the map before any error returns. The attempt
    /// clock is stamped on the stored lifecycle.
    fn reprove_and_store(&mut self, binding: &RuntimeBinding) -> Result<Value> {
        let session_id = binding.session_id.clone();
        let mut session = self
            .confined_mut()?
            .sessions
            .remove(&session_id)
            .ok_or_else(|| Error::guard("confined session is unavailable"))?;
        self.note_bridge_down(&binding.attempt_id);
        let proof = match session.reprove() {
            Ok(evidence) => evidence,
            Err(error) => {
                self.confined_mut()?.sessions.insert(session_id, session);
                return Err(error);
            }
        };
        let mut lifecycle = session.lifecycle();
        self.stamp_attempt_clock(&binding.attempt_id, &mut lifecycle);
        let observation = match self.store.pi_host_view(&binding.attempt_id) {
            Ok(view) => view
                .map(|view| view["observation"].clone())
                .unwrap_or(Value::Null),
            Err(error) => {
                self.confined_mut()?.sessions.insert(session_id, session);
                return Err(error);
            }
        };
        self.confined_mut()?.sessions.insert(session_id, session);
        self.store.save_pi_host(
            &binding.attempt_id,
            binding.generation,
            &lifecycle,
            &observation,
        )?;
        Ok(proof)
    }

    /// Abort, then `stop`. `stop` drops the model proxy after the bridge dies
    /// and runs `rekill_and_prove`. A retry calls `reprove` so an unproven
    /// leaf is proved again. This does not record `needs_attention`. The
    /// attempt clock is stamped on the stored lifecycle.
    fn abort_stop_and_prove(&mut self, binding: &RuntimeBinding) -> Result<Value> {
        let session_id = binding.session_id.clone();
        let mut session = self
            .confined_mut()?
            .sessions
            .remove(&session_id)
            .ok_or_else(|| Error::guard("confined session is unavailable"))?;
        let phase = session.lifecycle()["phase"]
            .as_str()
            .unwrap_or("")
            .to_string();
        if phase != "stopped" && phase != "uncertain" {
            let abort_id = format!("settle-abort-{}", binding.generation);
            #[cfg(feature = "test-fixtures")]
            if let Some(hook) = self.confined_mut()?.before_next_abort.take() {
                hook();
            }
            // The operator command is not admitted. This abort is the session
            // stop, not a ledger row. `stop` then proves the cgroup.
            let _ = session.call(
                binding,
                "runtime.abort",
                Some(&abort_id),
                json!({}),
                &mut |_| PiEffectOutcome::Rejected,
            );
        }
        // Fold bridge-alive time before the bridge goes down.
        self.note_bridge_down(&binding.attempt_id);
        // A retry on a stopped or uncertain bridge must prove again. `stop`
        // would return the recorded proof and would not re-read the leaf.
        let proof = if phase == "stopped" || phase == "uncertain" {
            match session.reprove() {
                Ok(evidence) => evidence,
                Err(error) => {
                    self.confined_mut()?.sessions.insert(session_id, session);
                    return Err(error);
                }
            }
        } else {
            match session.stop() {
                Ok(evidence) => evidence,
                Err(stop_error) => match session.reprove() {
                    Ok(evidence) => evidence,
                    Err(reprove_error) => {
                        self.confined_mut()?.sessions.insert(session_id, session);
                        return Err(stop_error.with_context(reprove_error.to_string()));
                    }
                },
            }
        };
        let mut lifecycle = session.lifecycle();
        self.stamp_attempt_clock(&binding.attempt_id, &mut lifecycle);
        let observation = match self.store.pi_host_view(&binding.attempt_id) {
            Ok(view) => view
                .map(|view| view["observation"].clone())
                .unwrap_or(Value::Null),
            Err(error) => {
                self.confined_mut()?.sessions.insert(session_id, session);
                return Err(error);
            }
        };
        self.confined_mut()?.sessions.insert(session_id, session);
        self.store.save_pi_host(
            &binding.attempt_id,
            binding.generation,
            &lifecycle,
            &observation,
        )?;
        Ok(proof)
    }

    pub(super) fn dispatch_confined_work(&mut self, mission_id: &str) -> Result<usize> {
        let count = self.dispatch_confined_work_inner(mission_id)?;
        // Terminal and superseded bridges are proven stopped here. Pause keeps
        // its stopped session so this generation cannot open a replacement.
        self.release_finished_sessions()?;
        Ok(count)
    }

    fn dispatch_confined_work_inner(&mut self, mission_id: &str) -> Result<usize> {
        let mut count = self.dispatch_confined_stops(mission_id)?;
        let mission = self.store.load_mission(mission_id)?;
        let binding = self.binding(&mission);
        self.accept_runtime_binding(&binding, mission_id)?;
        self.store.require_workspace_ready(&binding.attempt_id)?;
        if mission.phase == Phase::Draft {
            // Nothing is admitted. The bridge opens after `start_planning`
            // has frozen the budget it reads.
            return Ok(count);
        }
        if mission.phase.is_terminal() || mission.phase == Phase::Paused {
            self.close_confined_work(&mission, &binding)?;
            return Ok(count);
        }
        if matches!(mission.phase, Phase::Pausing | Phase::Cancelling) {
            // The stop is already in progress. Leave runtime work pending.
            // `mission recover` re-proves. This is not `settle_not_proven`.
            return Ok(count);
        }
        self.ensure_confined_session(mission_id)?;
        // An attempt that is past a frozen wall sends no more work. The
        // attempt clock holds the total that earlier generations stored, and
        // no poll may have measured it since this process opened.
        self.record_exhausted_usage(&binding)?;
        if self.store.load_mission(mission_id)?.phase == Phase::NeedsAttention {
            return Ok(count);
        }
        if self.bridge_already_stopped(&binding)? {
            // Do not send on a stopped bridge. Prove the stopped leaf again
            // before the outbox changes. A fresh proof that is still unproven
            // leaves the work pending. A proven stop keeps a repair pending.
            // Other pending work is superseded only when a live bridge was
            // asked about it and had no record.
            let proof = self.reprove_and_store(&binding)?;
            if proof.get("proven").and_then(Value::as_bool) != Some(true) {
                return Err(Error::SettleNotProven);
            }
            let repair_pending = self.store.list_commands(mission_id)?.iter().any(|command| {
                command.state == CommandState::Pending
                    && is_runtime_work(command.kind)
                    && is_post_settle_repair(command.kind)
            });
            if repair_pending {
                return Err(Error::RepairAfterSettle);
            }
            self.supersede_work_observed_absent(&binding)?;
            return Ok(count);
        }
        if self.splice_closed_to_work(&binding.session_id) {
            // This bridge was opened while the mission was paused or in
            // `needs_attention`, and the mission was resumed or recovered in
            // the same owner generation. Its model splice accepts no
            // connection, so work sent here could not reach the model. The
            // work stays pending. The next owner generation opens with the
            // frozen allowance and sends it.
            return Ok(count);
        }
        self.confined_history(&mission)?;
        let outbox = self.store.list_commands(mission_id)?;
        for command in outbox
            .iter()
            .filter(|c| c.state == CommandState::Pending && c.kind.is_runtime_bound())
        {
            if command.attempt_id != binding.attempt_id {
                return Err(Error::guard("foreign confined outbox command"));
            }
            let payload =
                serde_json::from_str(&command.payload_canonical).map_err(Error::storage)?;
            let found = self
                .confined_lookup_unacknowledged(&mission, &outbox, &binding, command, &payload)?;
            let receipt = match found {
                Some(receipt) => receipt,
                None => {
                    let current = self.store.load_mission(mission_id)?;
                    if !matches!(current.phase, Phase::Planning | Phase::Implementing) {
                        self.store.supersede_pending(
                            &command.id,
                            "admission closed before runtime accepted this command",
                        )?;
                        continue;
                    }
                    if self.store.ops_blocked(mission_id)? {
                        return Err(Error::guard("unresolved effects block confined dispatch"));
                    }
                    // First send. The brief is the plan the approval recorded,
                    // and nothing is sent when no stored plan binds to it.
                    let request =
                        unacknowledged_request(&mission, &outbox, &binding, command, &payload)?;
                    if self.exhausted_before_work(&binding)? {
                        return Ok(count);
                    }
                    match self.confined_send(&request, &payload) {
                        Ok(receipt) => receipt,
                        Err(error) => {
                            // A dead generation left `pi.live.run` set. Do not
                            // clear it and do not retry the submit. Cancel is
                            // the way out.
                            if self.recovered_dead_generation(&request.binding)?.is_some()
                                && error.category() == "busy"
                            {
                                self.admit_unsettled_turn(mission_id, &command.request_id)?;
                                return Ok(count);
                            }
                            let Some(category) = error.rejected_admission().map(str::to_owned)
                            else {
                                return Err(error);
                            };
                            match self.confined_receipt(&request, &payload)? {
                                Some(receipt) => receipt,
                                None => {
                                    self.store.reject_pending(
                                        &command.id,
                                        &rejection_json(&category, "pi-confined-v1"),
                                    )?;
                                    continue;
                                }
                            }
                        }
                    }
                }
            };
            self.accept_runtime_binding(&binding, mission_id)?;
            self.store
                .acknowledge(&command.id, &receipt_json(&receipt, "pi-confined-v1"))?;
            count += 1;
        }
        // Reopened Pi is inert. Resume only the most recent acknowledged work
        // after the last abort, once the entire outbox and effects are reconciled.
        if !matches!(
            self.store.load_mission(mission_id)?.phase,
            Phase::Planning | Phase::Implementing
        ) {
            return Ok(count);
        }
        let snapshot = self.confined_inspect(&binding, &[])?;
        if snapshot["scheduling"] == "paused" && !self.store.ops_blocked(mission_id)? {
            let commands = self.store.list_commands(mission_id)?;
            if !commands.iter().any(|c| c.state == CommandState::Pending)
                && let Some(command) = commands
                    .iter()
                    .rev()
                    .take_while(|c| {
                        !(c.state == CommandState::Acknowledged
                            && matches!(c.kind, CommandKind::Pause | CommandKind::Cancel))
                    })
                    .find(|c| c.state == CommandState::Acknowledged && is_runtime_work(c.kind))
            {
                let payload =
                    serde_json::from_str(&command.payload_canonical).map_err(Error::storage)?;
                // The replay must carry the bytes Pi acknowledged.
                let current = crate::freeze::with_recorded_plan(
                    &self.store.load_mission(mission_id)?,
                    &commands,
                );
                let request = super::attach_work_brief(
                    true,
                    &current,
                    &payload,
                    RuntimeRequest {
                        binding,
                        request_id: command.request_id.clone(),
                        payload_hash: command.payload_hash.clone(),
                        method: RuntimeAdapter::runtime_method(command.kind),
                        work_brief: None,
                    },
                )?;
                let original = self.confined_receipt(&request, &payload)?;
                if self.exhausted_before_work(&request.binding)? {
                    return Ok(count);
                }
                if Some(self.confined_send(&request, &payload)?) != original {
                    return Err(Error::guard("confined replay changed receipt"));
                }
            }
        }
        Ok(count)
    }

    pub(super) fn dispatch_confined_stops(&mut self, mission_id: &str) -> Result<usize> {
        let mission = self.store.load_mission(mission_id)?;
        let stops: Vec<_> = self
            .store
            .list_commands(mission_id)?
            .into_iter()
            .filter(|c| {
                c.state == CommandState::Pending
                    && matches!(c.kind, CommandKind::Pause | CommandKind::Cancel)
            })
            .collect();
        // A pausing or cancelling mission still owes `confirm_stopped` or
        // `confirm_cancelled`, also when no stop is pending. Pi can
        // acknowledge the abort and the cgroup proof can then fail, which
        // leaves the stop acknowledged and the mission in that phase. This
        // path then runs again without an abort to send. It proves afresh,
        // on the stopped bridge of this process or by stopping the bridge a
        // later process opened, and admits the confirmation on that proof.
        let owes_confirmation = matches!(mission.phase, Phase::Pausing | Phase::Cancelling);
        if stops.is_empty() && !owes_confirmation {
            return Ok(0);
        }
        let binding = self.binding(&mission);
        // Ctrl-C with no bridge of this process. No call was abandoned, so
        // there is nothing the interrupted branch below would have to work
        // around. The bridge is opened inert, sent the abort, and stopped
        // the ordinary way. The handler already restored the default Ctrl-C
        // disposition, so the next one ends the process.
        if crate::operator_stop_requested()
            && !self
                .confined_mut()?
                .sessions
                .contains_key(&binding.session_id)
        {
            crate::clear_operator_stop();
        }
        self.ensure_confined_session(mission_id)?;
        if self.confined_mut()?.is_released(&binding.session_id) {
            return Err(Error::guard(
                "confined bridge was already released for this generation",
            ));
        }
        self.stop_confined_linux_writers(mission_id)?;
        self.reconcile_execution(mission_id)?;
        let mut count = 0;
        // One branch for a bridge that is already stopped. `reprove` always
        // runs `rekill_and_prove`. Nothing is acknowledged unless that fresh
        // proof is `proven`.
        if self.bridge_already_stopped(&binding)? {
            let proof = self.reprove_and_store(&binding)?;
            self.reconcile_execution(mission_id)?;
            if proof.get("proven").and_then(Value::as_bool) == Some(true)
                && !self.stop_confirm_blocked(mission_id)?
            {
                // The host marker says Pi never received the stop. A stopped
                // bridge cannot be asked, so the marker is written only for
                // a stop Pi cannot hold: one this process admitted and never
                // tried to send, or one a live bridge was asked about in
                // this owner generation and had no record of, with nothing
                // sent since. Any other pending stop may be recorded in Pi.
                // It stays pending for an owner that can ask, and it holds
                // the confirmation back.
                for command in &stops {
                    if !self.confined_mut()?.stop_never_sent(&command.request_id) {
                        continue;
                    }
                    self.store.acknowledge(
                        &command.id,
                        &host_settle_acknowledgement(&command.request_id),
                    )?;
                    count += 1;
                }
                self.supersede_work_observed_absent(&binding)?;
                self.confirm_confined_stop(&binding, &proof)?;
                self.release_finished_sessions()?;
            }
            return Ok(count);
        }
        // Ctrl-C abandoned the in-flight tool call. Another bridge request
        // returns immediately while that flag is set, so it cannot deliver
        // abort. `stop` terminates and runs `rekill_and_prove`.
        // `confirm_cancelled` is still admitted only when that proof is
        // `proven`.
        let interrupted = crate::operator_stop_requested();
        if !interrupted {
            self.confined_history(&mission)?;
            for command in &stops {
                let payload =
                    serde_json::from_str(&command.payload_canonical).map_err(Error::storage)?;
                let request = super::attach_work_brief(
                    true,
                    &mission,
                    &payload,
                    RuntimeRequest {
                        binding: binding.clone(),
                        request_id: command.request_id.clone(),
                        payload_hash: command.payload_hash.clone(),
                        method: "abort",
                        work_brief: None,
                    },
                )?;
                let receipt = match self.confined_receipt(&request, &payload)? {
                    Some(r) => r,
                    // `confined_send` drops the "never sent" note first.
                    None => self.confined_send(&request, &payload)?,
                };
                self.store
                    .acknowledge(&command.id, &receipt_json(&receipt, "pi-confined-v1"))?;
                count += 1;
            }
        }
        // An abort may follow work whose Pi acknowledgement was lost. Preserve
        // that original receipt before closing the transport; only absent work
        // may be superseded. Never resubmit it merely to discover its receipt.
        if !interrupted {
            self.recover_lost_work(&mission, &binding, AbsentWork::Supersede)?;
        }
        if interrupted {
            // The flag would make this inspect return immediately. The handler
            // already restored the default Ctrl-C disposition. A receipt is
            // acknowledged. An inspect error is not proof, so that command
            // stays pending. So does a record that cannot be compared with
            // the approved brief. The stop below still runs in every case.
            //
            // Absence is superseded only for a command this process never
            // started to send. Ctrl-C sends no abort, so a submit that was in
            // flight is still being processed. Pi can commit it after this
            // inspect and before the stop. That command stays pending, and
            // the next owner generation settles it against what Pi stored.
            crate::clear_operator_stop();
            let commands = self.store.list_commands(mission_id)?;
            for command in commands
                .iter()
                .filter(|c| c.state == CommandState::Pending && is_runtime_work(c.kind))
            {
                let payload =
                    serde_json::from_str(&command.payload_canonical).map_err(Error::storage)?;
                let found = self.confined_lookup_unacknowledged(
                    &mission, &commands, &binding, command, &payload,
                );
                let send_began = self
                    .confined_mut()?
                    .send_began(&binding.session_id, &command.request_id);
                match interrupted_work(found, send_began) {
                    InterruptedWork::Acknowledge(receipt) => {
                        self.store
                            .acknowledge(&command.id, &receipt_json(&receipt, "pi-confined-v1"))?;
                    }
                    InterruptedWork::Supersede => {
                        self.store
                            .supersede_pending(&command.id, super::OPERATOR_STOP_NO_RECEIPT)?;
                    }
                    InterruptedWork::LeavePending => {}
                }
            }
            // This path sends no abort. A stop Pi cannot hold gets the host
            // marker after the proof below. Any other pending stop may have
            // been sent before, so Pi is asked. A settled receipt is stored.
            // No record at all is the other way a stop becomes one Pi cannot
            // hold: nothing is sent after this, and the bridge is stopped
            // next. That does not hold for an abort this process started to
            // send: Pi can commit it after this inspect, so
            // `note_stop_unsent` ignores it. An abort Pi holds unfinished, or
            // a bridge that cannot be asked, leaves the stop pending with no
            // marker.
            for command in &stops {
                if self.confined_mut()?.stop_never_sent(&command.request_id) {
                    continue;
                }
                match self.confined_stop_lookup(&mission, &binding, command) {
                    Ok(StopLookup::Settled(receipt)) => {
                        self.store
                            .acknowledge(&command.id, &receipt_json(&receipt, "pi-confined-v1"))?;
                        count += 1;
                    }
                    Ok(StopLookup::Absent) => {
                        self.confined_mut()?.note_stop_unsent(&command.request_id);
                    }
                    Ok(StopLookup::Held) | Err(_) => {}
                }
            }
        }
        // Fold bridge-alive time before `stop`. Proof stays `stop` then
        // `rekill_and_prove`, then reconcile and the blocked-effects check.
        self.note_bridge_down(&binding.attempt_id);
        let stopped = self
            .confined_mut()?
            .sessions
            .get_mut(&binding.session_id)
            .ok_or(Error::NotFound)?
            .stop();
        // Store the lifecycle before the proof result is read. `stop` writes
        // this generation's connection count into it whether or not the leaf
        // was proved empty, and an unproven stop returns an error. The
        // session record already has the count; this keeps the host row the
        // same.
        let mut lifecycle = self
            .confined_mut()?
            .sessions
            .get(&binding.session_id)
            .ok_or(Error::NotFound)?
            .lifecycle();
        self.stamp_attempt_clock(&binding.attempt_id, &mut lifecycle);
        self.store.save_pi_host(
            &binding.attempt_id,
            binding.generation,
            &lifecycle,
            &Value::Null,
        )?;
        let proof = stopped?;
        self.reconcile_execution(mission_id)?;
        if proof["proven"] == true && !self.stop_confirm_blocked(mission_id)? {
            for command in &stops {
                if !self.confined_mut()?.stop_never_sent(&command.request_id)
                    || self.store.list_commands(mission_id)?.iter().any(|stored| {
                        stored.id == command.id && stored.state != CommandState::Pending
                    })
                {
                    continue;
                }
                self.store.acknowledge(
                    &command.id,
                    &host_settle_acknowledgement(&command.request_id),
                )?;
                count += 1;
            }
            self.confirm_confined_stop(&binding, &proof)?;
        }
        // Cancel is terminal, so this drops the proven-stopped bridge. Pause is
        // not, and its stopped session stays in this generation.
        self.release_finished_sessions()?;
        Ok(count)
    }

    /// What holds the stop confirmation back. A pause reads every unresolved
    /// effect. A cancellation reads [`Host::cancel_blocked`].
    fn stop_confirm_blocked(&self, mission_id: &str) -> Result<bool> {
        if self.store.load_mission(mission_id)?.phase == Phase::Cancelling {
            self.cancel_blocked(mission_id)
        } else {
            self.store.ops_blocked(mission_id)
        }
    }

    /// The bridge of `binding` was just proved empty and no effect holds the
    /// confirmation back. Admit `confirm_stopped` or `confirm_cancelled` with
    /// that proof as its receipt.
    ///
    /// A stop that is still pending may be held by Pi with no receipt read
    /// here. The confirmation waits for it, and the next dispatch by an owner
    /// that can ask Pi settles that stop first.
    ///
    /// A connection the splice refused while the mission was pausing was not
    /// raised then, and neither was a frozen wall the attempt passed. A
    /// paused mission can be resumed, so both are raised here, once the pause
    /// has settled. A cancelled mission needs nothing more.
    fn confirm_confined_stop(&mut self, binding: &RuntimeBinding, proof: &Value) -> Result<()> {
        let mission_id = &binding.mission_id;
        let stop_pending = self.store.list_commands(mission_id)?.iter().any(|command| {
            command.state == CommandState::Pending
                && matches!(command.kind, CommandKind::Pause | CommandKind::Cancel)
        });
        let current = self.store.load_mission(mission_id)?;
        let body = match current.phase {
            _ if stop_pending => None,
            Phase::Pausing => Some(CommandBody::ConfirmStopped),
            Phase::Cancelling => Some(CommandBody::ConfirmCancelled),
            _ => None,
        };
        if let Some(body) = body {
            self.admit_host_fact(&current, body, Some(proof.to_string()))?;
        }
        if self.confined_egress_exhausted(&binding.session_id) {
            self.exhaust_runtime_budget(mission_id)?;
        }
        // The stop folded this generation's time into the attempt clock. A
        // pause that settled past a frozen wall is raised like the refusal
        // above. Nothing is written for a cancelled mission.
        self.record_exhausted_usage(binding)
    }

    /// Stop the live bridge and leave the proven session in memory.
    ///
    /// The confinement probe uses this to dispatch a repair after settle
    /// without admitting cancel. `cfg(test)` is not set when that probe
    /// builds this crate.
    #[cfg(feature = "test-fixtures")]
    pub fn settle_unproven_bridge_for_test(&mut self, mission_id: &str) -> Result<Value> {
        self.ensure_confined_session(mission_id)?;
        let mission = self.store.load_mission(mission_id)?;
        let session_id = mission.attempt.session_id;
        let session = self
            .confined_mut()?
            .sessions
            .get_mut(&session_id)
            .ok_or(Error::NotFound)?;
        session.settle_unproven_for_test()?;
        Ok(session.lifecycle()["termination"].clone())
    }

    /// As if `step` of bridge time had passed for this mission: on the wall
    /// of its bridge generation and on its attempt clock. A stopped bridge
    /// does not age on either. The confinement probe uses this to reach a
    /// frozen wall without waiting for it.
    #[cfg(feature = "test-fixtures")]
    pub fn pass_bridge_time_for_test(
        &mut self,
        mission_id: &str,
        step: std::time::Duration,
    ) -> Result<()> {
        let mission = self.store.load_mission(mission_id)?;
        self.confined_mut()?
            .sessions
            .get_mut(&mission.attempt.session_id)
            .ok_or(Error::NotFound)?
            .pass_time_for_test(step);
        self.attempt_clock(&mission.attempt.id)
            .advance_for_test(step);
        Ok(())
    }

    /// Ctrl-C arrives while the next bridge of this host is opening: after
    /// the launch, before the handshake. The confinement probe cannot time a
    /// signal into that window.
    #[cfg(feature = "test-fixtures")]
    pub fn press_ctrl_c_during_next_open_for_test(&mut self) -> Result<()> {
        self.confined_mut()?.interrupt_next_open();
        Ok(())
    }

    /// Ctrl-C arrives at `point` inside this host, once. The confinement
    /// probe cannot time a signal into any of these points.
    #[cfg(feature = "test-fixtures")]
    pub fn press_ctrl_c_at_for_test(&mut self, point: crate::CtrlCPoint) -> Result<()> {
        self.confined_mut()?.interrupt_at(point);
        Ok(())
    }

    /// As if `step` of bridge time passed between the measurement a
    /// dispatch starts with and its next work-bearing send. The confinement
    /// probe cannot make the history check take that long.
    #[cfg(feature = "test-fixtures")]
    pub fn pass_time_before_next_work_for_test(&mut self, step: std::time::Duration) -> Result<()> {
        self.confined_mut()?.pass_time_before_next_work(step);
        Ok(())
    }

    /// The inspect after the next open of this host, the one that asks the
    /// new bridge about the previous generation's turn, names one request id
    /// longer than a host frame, once. The bridge refuses to send that
    /// frame, so the inspect fails and the bridge was not asked. The
    /// confinement probe has no stored request id of that length to offer.
    #[cfg(feature = "test-fixtures")]
    pub fn oversize_turn_inspect_for_test(&mut self) -> Result<()> {
        self.confined_mut()?.oversize_turn_inspect();
        Ok(())
    }

    /// Run `hook` just before the next abort frame of this host is sent, for
    /// a pending stop or for a settle. The confinement probe cannot time a
    /// signal and a cgroup freeze into that window.
    #[cfg(feature = "test-fixtures")]
    pub fn before_next_abort_for_test(&mut self, hook: Box<dyn FnOnce() + Send>) -> Result<()> {
        self.confined_mut()?.before_next_abort = Some(hook);
        Ok(())
    }

    #[cfg(feature = "test-fixtures")]
    pub fn miss_bridge_leaf_for_test(&mut self, mission_id: &str) -> Result<()> {
        let mission = self.store.load_mission(mission_id)?;
        let session_id = mission.attempt.session_id;
        self.confined_mut()?
            .sessions
            .get_mut(&session_id)
            .ok_or(Error::NotFound)?
            .miss_leaf_for_test();
        Ok(())
    }

    #[cfg(feature = "test-fixtures")]
    pub fn stop_live_bridge_for_test(&mut self, mission_id: &str) -> Result<Value> {
        self.ensure_confined_session(mission_id)?;
        let mission = self.store.load_mission(mission_id)?;
        let session_id = mission.attempt.session_id;
        self.confined_mut()?
            .sessions
            .get_mut(&session_id)
            .ok_or(Error::NotFound)?
            .stop()
    }

    pub(super) fn poll_confined(&mut self, mission_id: &str) -> Result<Vec<NotifyOutcome>> {
        let mission = self.store.load_mission(mission_id)?;
        let binding = self.binding(&mission);
        self.accept_runtime_binding(&binding, mission_id)?;
        // A draft mission has no bridge to poll, whatever an earlier build
        // opened for it.
        if mission.phase == Phase::Draft || !self.store.runtime_initialized(&binding.attempt_id)? {
            return Ok(Vec::new());
        }
        self.ensure_confined_session(mission_id)?;
        // A bridge that is released or stopped is not measured. Its session
        // object stays in this host, and time after the stop is not bridge
        // time. Settle measures a generation one last time before it admits
        // verification.
        let released = self.confined_mut()?.is_released(&binding.session_id);
        let down = self
            .confined_mut()?
            .sessions
            .get(&binding.session_id)
            .is_some_and(ConfinedPiSession::generation_stopped);
        if !released
            && !down
            && !matches!(mission.phase, Phase::Cancelling | Phase::Pausing)
            && let Err(error) = self.enforce_observed(&binding)
        {
            if error.category() == "runtime_budget_exhausted" {
                return Ok(vec![unchanged(&self.store.load_mission(mission_id)?)]);
            }
            return Err(error);
        }
        if released
            || self
                .confined_mut()?
                .sessions
                .get(&binding.session_id)
                .is_some_and(|session| session.lifecycle()["phase"] == "stopped")
        {
            return Ok(vec![unchanged(&self.store.load_mission(mission_id)?)]);
        }
        // Snapshot resync is diagnostic evidence only: never infer verification,
        // plan acceptance or OS quiescence from runtimeIdle or status=done.
        let ids: Vec<String> = self
            .store
            .list_commands(mission_id)?
            .iter()
            .filter(|c| c.kind.is_runtime_bound())
            .map(|c| c.request_id.clone())
            .collect();
        if ids.is_empty() {
            self.confined_inspect(&binding, &[])?;
        }
        for chunk in ids.chunks(32) {
            self.confined_inspect(
                &binding,
                &chunk.iter().map(String::as_str).collect::<Vec<_>>(),
            )?;
        }
        self.reconcile_execution(mission_id)?;
        Ok(vec![unchanged(&self.store.load_mission(mission_id)?)])
    }
}

/// Whether the turn a proven-dead generation left open is `unsettled_turn`.
///
/// `views` are the stored Linux rows of the mission and `dead_generation`
/// is the generation the open just proved dead. Nothing else is read, so
/// the same ledger gives the same answer however the crash was timed.
///
/// # Which reason a crash records
///
/// A crash can leave two things behind at once: `pi.live.run` still set,
/// and a Linux effect that was released with no receipt. The open turn is
/// recorded first, as `unsettled_turn`, with the turn in the supervisor
/// receipt. The reconcile that follows still quarantines the effect to
/// `uncertain`, and it stays blocking until an operator settles it under
/// proof. That reconcile records `execution_uncertain` only when no turn
/// was recorded here, and a recorded reason is never replaced.
///
/// A tool is stuck from its GO marker on. `mark_linux_released` commits
/// the marker before GO is written, and a row keeps `state = 'prepared'`
/// until the entry is reported, so the entry report cannot be the test:
/// the host can die between the two, and the workload may have run either
/// way. This is the same condition the reconcile quarantines on, released
/// or entered with no receipt. When the two disagreed, a crash between the
/// GO marker and the entry report recorded `execution_uncertain` and the
/// same crash a moment later recorded `unsettled_turn`.
///
/// Not stuck, so the turn can be replayed to the stored outcome:
///
/// - an intent with no GO marker. The reconcile proves its leaf empty and
///   settles it `not_applied`. If it cannot, it records
///   `execution_uncertain` for that row.
/// - a row with a kept receipt, completed or not.
/// - `not_applied` and `completed` rows.
/// - a superseded row. Its outcome stays unknown under its own audit.
///
/// The turn evidence is why the turn goes first. Both reasons block
/// recovery over the unresolved effect and both name the prior phase as
/// the recovery target, so neither is the laxer one. `execution_uncertain`
/// carries no receipt, and since the first reason stands, recording it
/// would drop the only durable note that Pi still holds an open run.
///
/// An endpoint mission is stricter. With no stuck tool it still skips this
/// only when the dead generation itself kept a receipt. A receipt from an
/// older generation does not hide a mid-stream death.
fn dead_generation_turn_unsettled(
    views: &[crate::linux_execution::LinuxExecutionView],
    has_endpoint: bool,
    dead_generation: u64,
) -> bool {
    let stuck_tool = views.iter().any(|view| {
        !view.superseded
            && !view.receipt_retained
            && match view.state.as_str() {
                "entered" | "running" | "uncertain" => true,
                // GO was committed and the entry was never reported.
                "prepared" => view.released == Some(true),
                _ => false,
            }
    });
    let dead_generation_receipt = views.iter().any(|view| {
        !view.superseded && view.receipt_retained && view.started_generation == dead_generation
    });
    stuck_tool || (has_endpoint && !dead_generation_receipt)
}

/// What the Ctrl-C stop path does with one pending work command.
#[derive(Debug, PartialEq)]
enum InterruptedWork<T> {
    /// Pi holds a settled receipt. Store it.
    Acknowledge(T),
    /// Pi has no record and this process never started to send the command.
    Supersede,
    /// Left for the next owner generation to settle against Pi's state.
    LeavePending,
}

/// `found` is what Pi answered for the command just now. `send_began` says
/// this process started to send it.
///
/// Ctrl-C sends no abort, so a submit that was in flight is still being
/// processed. "No record" can turn into a committed command between this
/// answer and the stop. Superseding it would say the work never ran. An
/// answer that failed is not evidence either way.
fn interrupted_work<T>(found: Result<Option<T>>, send_began: bool) -> InterruptedWork<T> {
    match found {
        Ok(Some(receipt)) => InterruptedWork::Acknowledge(receipt),
        Ok(None) if !send_began => InterruptedWork::Supersede,
        Ok(None) | Err(_) => InterruptedWork::LeavePending,
    }
}

/// What Pi holds for a Pause or Cancel.
enum StopLookup {
    /// Pi finished the abort. This is its receipt.
    Settled(RuntimeReceipt),
    /// Pi has no record of the request.
    Absent,
    /// Pi recorded the abort and has not finished it. It is not
    /// acknowledged and not absent: only a replay settles it.
    Held,
}

/// What [`Host::recover_lost_work`] does with pending work Pi has no record of.
#[derive(Clone, Copy)]
enum AbsentWork {
    /// Nothing more can be sent on this bridge, so the command is closed.
    Supersede,
    /// The command stays pending. The observation is kept for this owner
    /// generation in case the bridge is stopped before anything is sent.
    Remember,
}

/// Pending runtime work the bridge of `session_id` was asked about while it
/// was live and had no record of, with nothing sent since.
fn work_observed_absent<'a>(
    commands: &'a [crate::domain::CommandRecord],
    runtime: &'a ConfinedRuntime,
    session_id: &'a str,
) -> impl Iterator<Item = &'a crate::domain::CommandRecord> {
    commands.iter().filter(move |command| {
        command.state == CommandState::Pending
            && is_runtime_work(command.kind)
            && runtime.work_observed_absent(session_id, &command.request_id)
    })
}

/// The one shape of a host-proved stop acknowledgement.
/// [`host_settle_acknowledgement`] writes it and
/// [`is_host_settle_acknowledgement`] recognises it.
fn host_settle_marker(request_id: &str) -> Value {
    json!({
        "adapter": "host-settle-proof",
        "delivered": false,
        "requestId": request_id,
    })
}

/// Host record that a stop was proved here, not delivered to the runtime.
/// This is not a `RuntimeReceipt` and must not use the runtime adapter name.
///
/// Every site that acknowledges a Pause or Cancel without delivering it
/// builds the row here. The history check then accepts it through
/// [`is_host_settle_acknowledgement`], and only while Pi holds no record of
/// that request.
fn host_settle_acknowledgement(request_id: &str) -> String {
    host_settle_marker(request_id).to_string()
}

/// True when the stored receipt of this Pause or Cancel is exactly what
/// [`host_settle_acknowledgement`] writes for its request. Extra fields,
/// another request id, `delivered: true`, or a work command are not the
/// marker and get no exemption from the Pi receipt check.
fn is_host_settle_acknowledgement(command: &crate::domain::CommandRecord) -> bool {
    matches!(command.kind, CommandKind::Pause | CommandKind::Cancel)
        && command
            .runtime_receipt_json
            .as_deref()
            .and_then(|stored| serde_json::from_str::<Value>(stored).ok())
            .is_some_and(|stored| stored == host_settle_marker(&command.request_id))
}

/// True when `row`, Pi's inspect row for `request_id`, shows neither a
/// command record nor a submission. A row about another request is not an
/// answer about this one.
fn pi_has_no_record(request_id: &str, row: &Value) -> Result<bool> {
    if row["commandId"] != request_id {
        return Err(Error::guard("invalid confined command snapshot"));
    }
    Ok(row["receipt"].is_null() && row["status"].is_null())
}

/// The request for a command Pi has not acknowledged to this host. A work
/// brief is built from the plan the approval recorded, never from the stored
/// plan columns alone. The error means no stored plan binds to the approval.
fn unacknowledged_request(
    mission: &MissionRecord,
    commands: &[crate::domain::CommandRecord],
    binding: &RuntimeBinding,
    command: &crate::domain::CommandRecord,
    payload: &Value,
) -> Result<RuntimeRequest> {
    let method = RuntimeAdapter::runtime_method(command.kind);
    let work_brief = if method == "submit" {
        crate::freeze::approved_work_brief(mission, commands, payload)?
    } else {
        None
    };
    Ok(RuntimeRequest {
        binding: binding.clone(),
        request_id: command.request_id.clone(),
        payload_hash: command.payload_hash.clone(),
        method,
        work_brief,
    })
}

/// A lookup whose request could not be built, so a Pi record could not be
/// compared with it. `row` is Pi's inspect row. Absence needs no comparison
/// and is reported. A record fails closed with `error`, the reason the
/// request could not be built.
fn absent_without_brief(
    error: Error,
    request_id: &str,
    row: &Value,
) -> Result<Option<RuntimeReceipt>> {
    if pi_has_no_record(request_id, row)? {
        Ok(None)
    } else {
        Err(error)
    }
}

enum ConfinedEffectRoute {
    Write,
    Process,
    Rejected,
}

fn confined_effect_route(method: Option<&str>) -> ConfinedEffectRoute {
    match method {
        Some("file.write") => ConfinedEffectRoute::Write,
        Some("process.start" | "process.status" | "process.cancel") => ConfinedEffectRoute::Process,
        _ => ConfinedEffectRoute::Rejected,
    }
}

#[cfg(test)]
mod dead_turn_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::CommandRecord;

    fn command(
        seq: i64,
        kind: CommandKind,
        state: CommandState,
        receipt: Option<String>,
    ) -> CommandRecord {
        CommandRecord {
            payload_canonical: "{}".into(),
            id: format!("c-{seq}"),
            mission_id: "m-test".into(),
            attempt_id: "a-test".into(),
            kind,
            payload_hash: "sha256:test".into(),
            expected_revision: 1,
            resulting_revision: Some(2),
            state,
            request_id: format!("r-{seq}"),
            origin: CommandOrigin::Operator,
            runtime_receipt_json: receipt,
            seq,
        }
    }

    fn acknowledged(kind: CommandKind, receipt: impl Into<String>) -> CommandRecord {
        command(1, kind, CommandState::Acknowledged, Some(receipt.into()))
    }

    /// Ctrl-C asks Pi about each pending work command and sends no abort.
    /// A command this process started to send may be committed by Pi after
    /// that answer, so "no record" does not supersede it. It used to.
    #[test]
    fn confined_pi_ctrl_c_leaves_work_whose_send_began_pending() {
        let absent = || -> Result<Option<&str>> { Ok(None) };
        assert_eq!(
            interrupted_work(absent(), true),
            InterruptedWork::LeavePending
        );
        // Never sent from this process and Pi has no record: it never ran.
        assert_eq!(
            interrupted_work(absent(), false),
            InterruptedWork::Supersede
        );
        // Pi's receipt is stored whoever sent the command.
        for send_began in [false, true] {
            assert_eq!(
                interrupted_work(Ok(Some("receipt")), send_began),
                InterruptedWork::Acknowledge("receipt")
            );
            // A failed answer is not evidence either way.
            let failed: Result<Option<&str>> = Err(Error::guard("bridge interrupted"));
            assert_eq!(
                interrupted_work(failed, send_began),
                InterruptedWork::LeavePending
            );
        }
    }

    #[test]
    fn confined_pi_host_settle_marker_is_recognised_only_when_exact() {
        // The stored text is ledger evidence. Existing rows carry these bytes.
        assert_eq!(
            host_settle_acknowledgement("r-1"),
            r#"{"adapter":"host-settle-proof","delivered":false,"requestId":"r-1"}"#
        );
        // What the builder writes is what the recogniser accepts, for both stops.
        for kind in [CommandKind::Pause, CommandKind::Cancel] {
            assert!(
                is_host_settle_acknowledgement(&acknowledged(
                    kind,
                    host_settle_acknowledgement("r-1")
                )),
                "{kind}"
            );
        }
        // Key order and spacing are not part of the shape.
        assert!(is_host_settle_acknowledgement(&acknowledged(
            CommandKind::Pause,
            r#"{ "requestId": "r-1", "delivered": false, "adapter": "host-settle-proof" }"#
        )));

        let near = [
            (
                "another request",
                json!({"adapter":"host-settle-proof","delivered":false,"requestId":"r-2"}),
            ),
            (
                "delivered",
                json!({"adapter":"host-settle-proof","delivered":true,"requestId":"r-1"}),
            ),
            (
                "delivered as text",
                json!({"adapter":"host-settle-proof","delivered":"false","requestId":"r-1"}),
            ),
            (
                "extra field",
                json!({"adapter":"host-settle-proof","delivered":false,"requestId":"r-1",
                    "receiptId":"abort-1"}),
            ),
            (
                "missing field",
                json!({"adapter":"host-settle-proof","requestId":"r-1"}),
            ),
            (
                "runtime adapter name",
                json!({"adapter":"pi-confined-v1","delivered":false,"requestId":"r-1"}),
            ),
            (
                "a Pi receipt",
                json!({"receiptId":"abort-1","requestId":"r-1","payloadHash":"sha256:test",
                    "adapter":"pi-confined-v1","credentials":"none"}),
            ),
            ("not an object", json!("host-settle-proof")),
        ];
        for (label, stored) in near {
            for kind in [CommandKind::Pause, CommandKind::Cancel] {
                assert!(
                    !is_host_settle_acknowledgement(&acknowledged(kind, stored.to_string())),
                    "{label} {kind}"
                );
            }
        }
        // Not JSON, and no stored receipt at all.
        assert!(!is_host_settle_acknowledgement(&acknowledged(
            CommandKind::Cancel,
            "host-settle-proof"
        )));
        assert!(!is_host_settle_acknowledgement(&command(
            1,
            CommandKind::Cancel,
            CommandState::Acknowledged,
            None
        )));
        // A work command never gets the exemption, even with the exact marker.
        for kind in CommandKind::all() {
            if matches!(kind, CommandKind::Pause | CommandKind::Cancel) {
                continue;
            }
            assert!(
                !is_host_settle_acknowledgement(&acknowledged(
                    kind,
                    host_settle_acknowledgement("r-1")
                )),
                "{kind}"
            );
        }
    }

    /// Pi's inspect rows for a request it holds something for.
    fn rows_with_a_record() -> [(&'static str, Value); 4] {
        [
            (
                "settled abort",
                json!({"commandId":"r-1","status":null,"reason":null,
                    "receipt":{"hash":"h","method":"runtime.abort","receipt":"r-1","settled":true}}),
            ),
            (
                "unsettled abort",
                json!({"commandId":"r-1","status":null,"reason":null,
                    "receipt":{"hash":"h","method":"runtime.abort","receipt":"r-1","settled":false}}),
            ),
            (
                "submission",
                json!({"commandId":"r-1","receipt":null,"status":"completed","reason":null}),
            ),
            (
                "accepted work",
                json!({"commandId":"r-1","status":"running","reason":null,
                    "receipt":{"hash":"h","method":"runtime.submit","receipt":"w-1","settled":true}}),
            ),
        ]
    }

    /// Rows that say nothing about request `r-1`.
    fn rows_about_nothing() -> [Value; 3] {
        [
            json!({"commandId":"r-2","receipt":null,"status":null,"reason":null}),
            json!({"receipt":null,"status":null}),
            Value::Null,
        ]
    }

    #[test]
    fn confined_pi_no_record_means_neither_a_command_nor_a_submission() {
        assert!(
            pi_has_no_record(
                "r-1",
                &json!({"commandId":"r-1","receipt":null,"status":null,"reason":null}),
            )
            .unwrap()
        );
        for (label, row) in rows_with_a_record() {
            assert!(!pi_has_no_record("r-1", &row).unwrap(), "{label}");
        }
        for row in rows_about_nothing() {
            let error = pi_has_no_record("r-1", &row).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("invalid confined command snapshot"),
                "{row}: {error}"
            );
        }
    }

    #[test]
    fn confined_pi_lookup_without_a_brief_reports_absence_and_fails_on_a_record() {
        let unbound = || Error::guard("no stored plan binds to the approved plan digest");
        // Pi has nothing: the command was never accepted, whatever its brief.
        assert_eq!(
            absent_without_brief(
                unbound(),
                "r-1",
                &json!({"commandId":"r-1","receipt":null,"status":null,"reason":null}),
            )
            .unwrap(),
            None
        );
        // Pi holds something that cannot be compared: the brief error stands.
        for (label, row) in rows_with_a_record() {
            let error = absent_without_brief(unbound(), "r-1", &row).unwrap_err();
            assert!(
                error.to_string().contains("no stored plan binds"),
                "{label}: {error}"
            );
        }
        for row in rows_about_nothing() {
            let error = absent_without_brief(unbound(), "r-1", &row).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("invalid confined command snapshot"),
                "{row}: {error}"
            );
        }
    }

    #[test]
    fn confined_pi_stopped_bridge_supersedes_only_work_observed_absent() {
        let path = || std::path::PathBuf::from("/uninstalled-conformance-fixture");
        let tmp = tempfile::tempdir().unwrap();
        let mut runtime = ConfinedRuntime::new(
            ConfinedPiConfig {
                root: path(),
                cgroup_root: path(),
                runtime: crate::execution::confined_pi::fixture_runtime(tmp.path(), "inert"),
                node: path(),
                bubblewrap: path(),
                launcher: path(),
                policy: path(),
                model_endpoint: None,
            },
            "s3-acceptance",
        )
        .unwrap();
        let pending = |seq, kind| command(seq, kind, CommandState::Pending, None);
        let commands = vec![
            // Asked while the bridge was live: Pi had no record.
            pending(1, CommandKind::ApprovePlan),
            // Never asked, so Pi may hold its receipt.
            pending(2, CommandKind::Continue),
            // Asked, then sent. The send may have reached Pi.
            pending(3, CommandKind::Continue),
            // Asked, and no longer pending.
            command(
                4,
                CommandKind::Continue,
                CommandState::Superseded,
                Some("{}".into()),
            ),
            // A stop is not runtime work.
            pending(5, CommandKind::Cancel),
            // Asked on another session.
            pending(6, CommandKind::Steer),
        ];
        let selected = |runtime: &ConfinedRuntime, session: &str| {
            work_observed_absent(&commands, runtime, session)
                .map(|command| command.id.clone())
                .collect::<Vec<_>>()
        };
        // Nothing was asked yet: nothing may be superseded.
        assert!(selected(&runtime, "s-1").is_empty());
        for request in ["r-1", "r-3", "r-4", "r-5"] {
            runtime.note_work_absent("s-1", request);
        }
        runtime.note_work_absent("s-2", "r-6");
        runtime.forget_work_absent("s-1", "r-3");
        assert_eq!(selected(&runtime, "s-1"), ["c-1"]);
        assert_eq!(selected(&runtime, "s-2"), ["c-6"]);
        assert!(selected(&runtime, "s-3").is_empty());
        // A send drops the observation for that request only.
        runtime.forget_work_absent("s-1", "r-1");
        assert!(selected(&runtime, "s-1").is_empty());
        assert_eq!(selected(&runtime, "s-2"), ["c-6"]);
    }

    #[test]
    fn pi_linux_confined_effect_routes_known_methods_and_rejects_the_rest() {
        assert!(matches!(
            confined_effect_route(Some("file.write")),
            ConfinedEffectRoute::Write
        ));
        for method in ["process.start", "process.status", "process.cancel"] {
            assert!(
                matches!(
                    confined_effect_route(Some(method)),
                    ConfinedEffectRoute::Process
                ),
                "{method}"
            );
        }
        for method in [None, Some("file.read"), Some("process.kill"), Some("")] {
            assert!(
                matches!(confined_effect_route(method), ConfinedEffectRoute::Rejected),
                "{method:?}"
            );
        }
    }
}
