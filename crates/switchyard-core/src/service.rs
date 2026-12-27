use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::canonical::{canonicalize, payload_hash};
use crate::delivery::{publication_operation_id, publication_payload_hash};
use crate::domain::{
    AttentionReason, CommandBody, CommandKind, CommandOrigin, CommandState, Completeness,
    MissionRecord, OperationState, Phase, PublicationProof, SourceIssue, VerificationFact,
    VerificationOutcome, now_ms,
};
use crate::error::{Error, Result};
use crate::execution::{
    FakeRuntime, OwnerLock, RecoveryProfile, RuntimeAdapter, RuntimeBinding, RuntimeNotification,
    RuntimeReceipt, RuntimeRequest, inspect_repo, operation_id, parse_notification, try_acquire,
};
use crate::persistence::{CreatedMission, ExpectedSource, NewCommand, Store};
use crate::policy::{self, Facts};
use crate::transitions::target_spec;
use crate::verification::{NewVerification, VerificationCollector};

mod budget;
mod execution;
mod export;
mod linux_execution;
mod operator_write;
#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
mod pi_dispatch;
#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
mod pi_linux_process;
#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
mod pi_linux_write;
mod workspace;

pub use export::{ExportReceipt, write_export_exclusive};

/// What a confined test plants over `result.json` after the sandbox exits.
#[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
#[derive(Clone, Copy)]
pub(crate) enum VerifierResultPlant {
    Symlink,
    #[allow(dead_code)]
    Fifo,
}
pub use operator_write::OperatorWrite;

/// Test-only stand-in for a confined verifier result. It does not execute anything.
#[cfg(test)]
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub(crate) enum SyntheticVerifier {
    Timeout,
    Truncated,
    FailExit,
    Pass,
    MissingResult,
    Signal,
    EmptyHash,
    Oom,
    ResolutionMarker,
}

enum VerifierDecision {
    Pass,
    Fail,
    Incomplete,
}

struct RecordedRun {
    exit_code: Option<i32>,
    duration_ms: u64,
    stdout_tail: String,
    stderr_tail: String,
    stdout_sha256: String,
    stderr_sha256: String,
    toolchain_identity: Option<String>,
    etc_binds: Option<Vec<String>>,
    linker_missing: Option<String>,
    timed_out: bool,
    stdout_truncated: bool,
    stderr_truncated: bool,
    signaled: bool,
    oom_killed: bool,
    limit_killed: bool,
    result_unreadable: bool,
    script_status_missing: bool,
    cpu_backstop_seconds: u64,
}

fn hash_ok(value: &str) -> bool {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64 && hex.chars().all(|character| character.is_ascii_hexdigit())
}

/// A complete FAIL is only the script's own non-zero exit with complete output,
/// both hashes, and a stable digest. Everything that prevents a verdict is
/// incomplete. A segfault inside `cargo test` is still a FAIL: cargo exits 101.
fn classify_verifier(run: &RecordedRun, before: &str, after: &str) -> VerifierDecision {
    let verdict = before == after
        && !run.timed_out
        && !run.stdout_truncated
        && !run.stderr_truncated
        && !run.signaled
        && !run.oom_killed
        && !run.limit_killed
        && !run.result_unreadable
        && !run.script_status_missing
        && hash_ok(&run.stdout_sha256)
        && hash_ok(&run.stderr_sha256)
        && run.exit_code.is_some();
    if !verdict {
        return VerifierDecision::Incomplete;
    }
    if run.exit_code == Some(0) {
        VerifierDecision::Pass
    } else {
        VerifierDecision::Fail
    }
}

fn hosted_run(run: &linux_execution::VerifierRun) -> RecordedRun {
    RecordedRun {
        exit_code: run.exit_code,
        duration_ms: run.duration_ms,
        stdout_tail: run.stdout.clone(),
        stderr_tail: run.stderr.clone(),
        stdout_sha256: run.stdout_sha256.clone(),
        stderr_sha256: run.stderr_sha256.clone(),
        toolchain_identity: run.toolchain_identity.clone(),
        etc_binds: Some(run.etc_binds.clone()),
        linker_missing: run.linker_missing.clone(),
        timed_out: run.timed_out,
        stdout_truncated: run.stdout_truncated,
        stderr_truncated: run.stderr_truncated,
        signaled: run.signaled,
        oom_killed: run.oom_killed,
        limit_killed: run.limit_killed,
        result_unreadable: run.result_unreadable,
        script_status_missing: run.script_status_missing,
        cpu_backstop_seconds: run.cpu_backstop_seconds,
    }
}

#[cfg(test)]
fn synthetic_run(kind: SyntheticVerifier) -> RecordedRun {
    let hash = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let mut run = RecordedRun {
        exit_code: Some(0),
        duration_ms: 1,
        stdout_tail: String::new(),
        stderr_tail: String::new(),
        stdout_sha256: hash.into(),
        stderr_sha256: hash.into(),
        toolchain_identity: Some("sha256:synthetic-toolchain".into()),
        etc_binds: None,
        linker_missing: None,
        timed_out: false,
        stdout_truncated: false,
        stderr_truncated: false,
        signaled: false,
        oom_killed: false,
        limit_killed: false,
        result_unreadable: false,
        script_status_missing: false,
        cpu_backstop_seconds: 0,
    };
    match kind {
        SyntheticVerifier::Timeout => {
            run.timed_out = true;
            run.exit_code = None;
        }
        SyntheticVerifier::Truncated => run.stdout_truncated = true,
        SyntheticVerifier::FailExit => run.exit_code = Some(101),
        SyntheticVerifier::Pass => {}
        SyntheticVerifier::MissingResult => {
            run.result_unreadable = true;
            run.exit_code = None;
            run.stdout_sha256.clear();
            run.stderr_sha256.clear();
        }
        SyntheticVerifier::Signal => {
            run.signaled = true;
            run.exit_code = None;
        }
        SyntheticVerifier::EmptyHash => run.stdout_sha256.clear(),
        SyntheticVerifier::Oom => {
            run.oom_killed = true;
            run.exit_code = Some(137);
        }
        SyntheticVerifier::ResolutionMarker => {
            run.exit_code = Some(101);
            run.stderr_tail = "failed to download\n".into();
        }
    }
    run
}

/// Open the host, take the single-host lock, and reuse the active attempt.
///
/// Opening does not dispatch pending commands and does not create an attempt.
/// Call [`Host::dispatch_pending`] or [`Host::recover`] to deliver work that was
/// admitted before a restart.
pub struct Host {
    store: Store,
    runtime: RuntimeAdapter,
    lock: OwnerLock,
    ledger_path: PathBuf,
    // Process-local, Host-observed proof; never reconstructed from operator claims.
    execution_evidence: execution::ExecutionEvidence,
    /// Bridge-alive time versus host `mission verify` time. The attempt wall
    /// reads this through [`crate::budget::attempt_wall_charge`].
    /// One clock per attempt id. A host can hold a mission and its
    /// successor, or two missions, and each attempt has its own wall.
    attempt_clocks: std::collections::BTreeMap<String, crate::budget::AttemptClock>,
    /// Operation ids of quarantined Linux writer effects whose own cgroup
    /// the stop path of this process proved empty while the mission was
    /// cancelling: an `exec_start`, entered or only released, and a
    /// `write_file`. A verifier row and a row of unknown kind are never
    /// entered. Read only by the `confirm_cancelled` gate. Each stop
    /// dispatch proves again, so an entry is never older than that dispatch.
    cancel_quiescent: std::collections::BTreeSet<String>,
    /// Test seam: after a successor insert, bump the source revision so the
    /// post-write check returns `source_changed_during_create`.
    #[cfg(test)]
    successor_source_tamper: bool,
    /// Test seam: mutate the worktree between the two content digests.
    #[cfg(test)]
    pub(crate) verifier_between_digests: Option<fn(&Path)>,
    /// Test seam: a clean gate records this outcome instead of refusing confinement.
    /// Release builds do not include it, and it does not run a command.
    #[cfg(test)]
    pub(crate) synthetic_verifier: Option<SyntheticVerifier>,
    /// Test-only shorter verifier deadline, in milliseconds.
    #[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
    pub(crate) verifier_deadline_ms: Option<i64>,
    /// Test-only rustup directory. A missing toolchain stays unavailable.
    #[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
    pub(crate) verifier_rustup_home: Option<PathBuf>,
    /// Test-only cargo target directory outside the worktree.
    #[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
    pub(crate) verifier_target_dir: Option<PathBuf>,
    /// Test-only: do not bind `/etc/alternatives`, so `cc` cannot resolve.
    #[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
    pub(crate) verifier_omit_linker: bool,
    /// Test-only: fail after the cgroup leaf is created and remove it.
    #[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
    pub(crate) fail_prepare_verifier: bool,
    /// Test-only: replace `result.json` with a symlink or FIFO before the host reads it.
    #[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
    pub(crate) verifier_result_plant: Option<VerifierResultPlant>,
    /// Test-only CPU rlimit in seconds, independent of the wall-clock deadline.
    #[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
    pub(crate) verifier_cpu_seconds: Option<u64>,
    /// Test-only: the embedded probe source does not compile.
    #[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
    pub(crate) verifier_break_probe: bool,
    #[cfg(all(feature = "linux-execution", target_os = "linux"))]
    linux: Option<linux_execution::LinuxSession>,
}

pub struct CreateMission {
    pub repo: PathBuf,
    pub issue_number: u64,
    pub issue_title: String,
    pub objective: String,
    /// Frozen acceptance criteria. Empty or whitespace-only text is refused.
    pub acceptance: String,
    pub actor: String,
    pub max_repairs: u32,
    pub max_plan_revisions: u32,
}

/// Fields a successor copies from the source unless the caller supplies them.
///
/// Base SHA and runtime configuration are not fields here. The host re-reads
/// both for every successor.
#[derive(Clone, Debug, Default)]
pub struct SuccessorChanges {
    pub objective: Option<String>,
    pub acceptance: Option<String>,
    pub max_repairs: Option<u32>,
    pub max_plan_revisions: Option<u32>,
    /// JSON object. Stored in canonical form when supplied.
    pub verifier_json: Option<String>,
    /// `None` copies the source. `runtime` is the default when the source
    /// has no `planSource`.
    pub plan_source: Option<crate::freeze::PlanSource>,
}

pub struct AdmitRequest {
    pub command_id: Option<String>,
    pub mission_id: String,
    pub attempt_id: Option<String>,
    pub expected_revision: u64,
    pub actor: String,
    pub origin: CommandOrigin,
    pub body: CommandBody,
}

#[derive(Clone, Debug)]
pub struct AdmitResult {
    pub command_id: String,
    pub request_id: String,
    pub payload_hash: String,
    pub state: CommandState,
    pub revision: u64,
    pub phase: Phase,
    pub attempt_id: String,
    pub mission_id: String,
    pub idempotent: bool,
}

#[derive(Clone, Debug)]
pub struct CommandView {
    pub id: String,
    pub kind: String,
    pub state: String,
    pub payload_hash: String,
    pub request_id: String,
    pub expected_revision: u64,
    pub resulting_revision: Option<u64>,
    pub attempt_id: String,
    pub origin: String,
    pub receipt_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct DeliveryView {
    pub id: String,
    pub mission_id: String,
    pub attempt_id: String,
    pub target_branch: String,
    pub base_branch: String,
    pub approved_digest: String,
    pub commit_sha: Option<String>,
    pub tree_sha: Option<String>,
    pub pr_identity: Option<String>,
    pub publication_state: String,
}

#[derive(Clone, Debug)]
pub struct MissionSnapshot {
    pub mission_id: String,
    pub revision: u64,
    pub phase: Phase,
    pub objective: String,
    pub attempt_id: String,
    pub task_id: String,
    pub session_id: String,
    pub base_sha: String,
    pub repair_count: u32,
    pub max_repairs: u32,
    pub plan_revision_count: u32,
    pub max_plan_revisions: u32,
    pub content_digest: String,
    pub plan_digest: Option<String>,
    pub plan_body: Option<String>,
    pub reviewed_digest: Option<String>,
    pub resume_target: Option<Phase>,
    pub prior_phase: Option<Phase>,
    pub attention_reason: Option<String>,
    pub permitted_recovery_target: Option<Phase>,
    pub reconcile_only: bool,
    pub recorded_owner_generation: u64,
    pub pending_commands: Vec<CommandView>,
    pub commands: Vec<CommandView>,
    pub successor_of_mission_id: Option<String>,
    pub head_sha: String,
    pub runtime_adapter: String,
    pub pi_host: Option<Value>,
    pub verifier_json: String,
    pub delivery: Option<DeliveryView>,
    pub workspace: Option<crate::WorkspaceView>,
    pub execution_effects: Vec<crate::ExecutionView>,
    pub execution_resolutions: Vec<Value>,
    pub linux_execution_effects: Vec<crate::LinuxExecutionView>,
    pub linux_execution_resolutions: Vec<Value>,
    pub execution_supersessions: Vec<Value>,
    pub execution_blocked: bool,
    pub quarantined: Vec<(i64, String, String, String)>,
    /// True after `draft → planning` has frozen the attempt inputs.
    pub inputs_frozen: bool,
    /// Canonical frozen inputs. Absent until planning starts.
    pub frozen_inputs_json: Option<String>,
    /// Exclusive owner generation recorded with the freeze.
    pub attempt_owner_generation: Option<u64>,
    /// Fake's operator `detect_uncertainty` hint. Live hosts use the adapter
    /// enum; read-only inspection uses the recorded adapter name.
    operator_resolution_hint: bool,
}

impl MissionSnapshot {
    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "missionId": self.mission_id,
            "revision": self.revision,
            "phase": self.phase.as_str(),
            "objective": self.objective,
            "attemptId": self.attempt_id,
            "taskId": self.task_id,
            "sessionId": self.session_id,
            "baseSha": self.base_sha,
            "repairCount": self.repair_count,
            "maxRepairs": self.max_repairs,
            "planRevisionCount": self.plan_revision_count,
            "maxPlanRevisions": self.max_plan_revisions,
            "contentDigest": self.content_digest,
            // Attempt plan digest. missions.plan_digest is deprecated and unused.
            "planDigest": self.plan_digest,
            "reviewedDigest": self.reviewed_digest,
            "resumeTarget": self.resume_target.map(|phase| phase.as_str()),
            "priorPhase": self.prior_phase.map(|phase| phase.as_str()),
            "attentionReason": self.attention_reason,
            "permittedRecoveryTarget": self.permitted_recovery_target.map(|phase| phase.as_str()),
            "reconcileOnly": self.reconcile_only,
            "recordedOwnerGeneration": self.recorded_owner_generation,
            "successorOfMissionId": self.successor_of_mission_id,
            "headSha": self.head_sha,
            "runtimeAdapter": self.runtime_adapter,
            "workspace": self.workspace.as_ref().map(crate::WorkspaceView::to_json),
            "executionEffects": self.execution_effects.iter().map(crate::ExecutionView::to_json).collect::<Vec<_>>(),
            "verifier": serde_json::from_str::<Value>(&self.verifier_json).ok(),
            "pendingCommands": self.pending_commands.iter().map(command_json).collect::<Vec<_>>(),
            "commands": self.commands.iter().map(command_json).collect::<Vec<_>>(),
            "delivery": self.delivery.as_ref().map(|delivery| json!({
                "id": delivery.id,
                "missionId": delivery.mission_id,
                "attemptId": delivery.attempt_id,
                "targetBranch": delivery.target_branch,
                "baseBranch": delivery.base_branch,
                "approvedDigest": delivery.approved_digest,
                "commitSha": delivery.commit_sha,
                "treeSha": delivery.tree_sha,
                "prId": delivery.pr_identity,
                "publicationState": delivery.publication_state,
            })),
            "quarantine": self.quarantined.iter().map(|(id, category, reason, frame)| json!({
                "id": id,
                "category": category,
                "reason": reason,
                "frame": frame,
            })).collect::<Vec<_>>(),
        });
        value["piHost"] = json!(self.pi_host);
        value["linuxExecutionEffects"] = json!(
            self.linux_execution_effects
                .iter()
                .map(crate::LinuxExecutionView::to_json)
                .collect::<Vec<_>>()
        );
        value["executionResolutions"] = json!(self.execution_resolutions);
        value["linuxExecutionResolutions"] = json!(self.linux_execution_resolutions);
        value["executionSupersessions"] = json!(self.execution_supersessions);
        value["executionBlocked"] = json!(self.execution_blocked);
        value["inputsFrozen"] = json!(self.inputs_frozen);
        value["attemptOwnerGeneration"] = json!(self.attempt_owner_generation);
        value["nextSteps"] = json!(self.next_steps());
        value
    }

    fn next_steps(&self) -> Vec<String> {
        let mut steps = Vec::new();
        if matches!(
            self.phase,
            Phase::Pausing | Phase::Paused | Phase::Cancelling | Phase::NeedsAttention
        ) {
            for stop in self
                .commands
                .iter()
                .filter(|c| matches!(c.kind.as_str(), "pause" | "cancel"))
            {
                match stop.state.as_str() {
                    "pending" => steps.push(format!("{} abort {} is pending. Retry recovery with the same command identity to deliver it.", stop.kind, stop.id)),
                    "acknowledged" => steps.push(format!("{} abort {} was delivered (receipt {}). Delivery does not prove writer quiescence or complete the stop.", stop.kind, stop.id, stop.receipt_id.as_deref().unwrap_or("unavailable"))),
                    _ => {}
                }
            }
        }
        if let Some(workspace) = &self.workspace {
            if workspace.state != "ready" {
                steps.push(format!("Workspace remains {}. Preserve its ownership evidence; do not reuse it or dispatch work until explicit reconciliation succeeds.", workspace.state));
            } else if workspace
                .verified_generation
                .is_some_and(|verified| verified < self.recorded_owner_generation)
            {
                // One sentence. A terminal mission cannot run either command,
                // so the promise stays off and status keeps its plain text.
                if !self.phase.is_terminal() {
                    steps.push("Workspace was verified by an earlier owner generation; it is reconciled automatically by the next `mission command`, or by `mission verify` while verifying.".into());
                }
            } else if workspace.verified_generation != Some(self.recorded_owner_generation) {
                steps.push("Workspace is not verified for the current owner. Explicit recovery is required before work dispatch.".into());
            }
            steps.push("Status is read-only and does not probe the workspace lease or Git; recorded readiness is not a current filesystem or quiescence check.".into());
        }
        if self.linux_execution_effects.iter().any(|effect| {
            matches!(
                effect.state.as_str(),
                "prepared" | "entered" | "running" | "uncertain"
            )
        }) {
            steps.push("Linux execution evidence is under linuxExecutionEffects. not_applied requires a committed intent that was never released (no GO marker), no backend-entered marker or receipt, and a matching empty cgroup (same path, device, inode and boot id, populated 0). completed requires the original Host-captured receipt plus that same quiescence. Anything else stays uncertain. Abandonment keeps that uncertainty and the block. Superseding it requires this host to have no live supervisor, a fresh kill, and populated 0 for every unsettled Linux effect of the mission, then a ready workspace whose verification passes. The audit records a workspace content digest and the outcome stays unknown. A superseded generation cannot start, settle or read the result. There is no Linux execution CLI; mission supersede-execution covers only the simulated journal and a default build refuses Linux rows. Missing, replaced, nonempty, outside-root, or other-boot cgroups fail closed. Reboot recovery is out of scope.".into());
        }
        if self
            .execution_effects
            .iter()
            .any(|effect| effect.superseded)
            || self
                .linux_execution_effects
                .iter()
                .any(|effect| effect.superseded)
        {
            steps.push("Superseded effects stay uncertain with an unknown outcome. Their workspace digest is recorded on executionSupersessions. Supersession is not verification, review, or publication approval.".into());
        }
        if self.execution_blocked {
            // A finished mission has no stop left to complete.
            let blocked = if self.phase.is_terminal() {
                "workspace reuse"
            } else {
                "pause/cancel completion, recovery and workspace reuse"
            };
            steps.push(format!("Unresolved execution effects still block {blocked}. Inspect each block and its evidence protocol (#125 for execution effects). An abandoned effect remains blocking until an evidence-backed supersession; the outcome stays unknown."));
            if self.operator_resolution_hint
                && matches!(self.phase, Phase::Pausing | Phase::Cancelling)
            {
                steps.push(format!("To enter needs_attention for #125 resolution, admit DetectUncertainty as the operator: switchyard mission command --db '<DB_PATH>' --mission {} --attempt {} --command-id '<STABLE_COMMAND_ID>' --kind detect_uncertainty --payload '{{\"reason\":\"execution_uncertain\"}}' --expected-revision {} --persist-only. Replace the quoted placeholders and reuse the command ID on retry. This records uncertainty without clearing any effect. Resolve with matching evidence, then explicitly recover the recorded stop target; abandonment remains blocking.", self.mission_id, self.attempt_id, self.revision));
            }
        }
        steps
    }
}

#[derive(Clone, Debug)]
pub enum NotifyOutcome {
    Unchanged { phase: Phase, revision: u64 },
    Transition(AdmitResult),
    Recorded { phase: Phase, revision: u64 },
}

impl NotifyOutcome {
    pub fn phase(&self) -> Phase {
        match self {
            Self::Unchanged { phase, .. } | Self::Recorded { phase, .. } => *phase,
            Self::Transition(result) => result.phase,
        }
    }

    pub fn revision(&self) -> u64 {
        match self {
            Self::Unchanged { revision, .. } | Self::Recorded { revision, .. } => *revision,
            Self::Transition(result) => result.revision,
        }
    }
}

pub fn journal_path(db_path: &Path) -> PathBuf {
    let mut name = db_path.as_os_str().to_os_string();
    name.push(".fake-runtime.json");
    PathBuf::from(name)
}

/// Resolve the database file, including a symlink, before lock and journal paths.
pub fn canonical_db_path(path: &Path) -> Result<PathBuf> {
    if path.exists() {
        return std::fs::canonicalize(path).map_err(Error::storage);
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| Error::storage("database path has no file name"))?;
    if !parent.exists() {
        std::fs::create_dir_all(parent).map_err(Error::storage)?;
    }
    Ok(std::fs::canonicalize(parent)
        .map_err(Error::storage)?
        .join(name))
}

/// Ledger path for a read. A missing file, including a missing parent, is
/// `not_found`. This does not create directories. Writers use [`canonical_db_path`].
pub fn reader_db_path(path: &Path) -> Result<PathBuf> {
    if !path.exists() {
        return Err(Error::NotFound);
    }
    std::fs::canonicalize(path).map_err(Error::storage)
}

/// Canonical freeze of the stored attempt. Read-only: no lock, no migration,
/// no runtime. Seeding a plan stores this text; it does not re-freeze.
pub fn read_attempt_freeze(db_path: &Path, mission_id: &str) -> Result<String> {
    let db_path = canonical_db_path(db_path)?;
    let store = Store::open_reader(&db_path)?;
    crate::freeze::frozen_canonical(&store.load_mission(mission_id)?)
}

fn runtime_sends_model_brief(runtime: &RuntimeAdapter) -> bool {
    match runtime {
        #[cfg(feature = "pi-contract")]
        RuntimeAdapter::Pi(_) => true,
        #[cfg(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        ))]
        RuntimeAdapter::Confined(_) => true,
        _ => false,
    }
}

/// The brief is only the Pi model input for approve_plan,
/// authorize_bounded_repair, and request_changes. Abort and cancel skip it,
/// so a damaged plan cannot block a stop.
fn attach_work_brief(
    pi: bool,
    mission: &MissionRecord,
    payload: &Value,
    mut request: RuntimeRequest,
) -> Result<RuntimeRequest> {
    if !pi || request.method != "submit" {
        request.work_brief = None;
        return Ok(request);
    }
    request.work_brief = crate::freeze::optional_work_brief(mission, payload)?;
    Ok(request)
}

impl Host {
    pub fn open(db_path: &Path) -> Result<Self> {
        let db_path = canonical_db_path(db_path)?;
        Self::open_with_runtime(&db_path, |db_path| {
            Ok(RuntimeAdapter::Fake(FakeRuntime::open(&journal_path(
                db_path,
            ))?))
        })
    }

    /// Confined host for plan-source admission. No Linux session is enabled and
    /// no bridge is launched. Planning with `planSource: operator` enqueues no
    /// runtime work, so these tests never dispatch.
    #[cfg(all(
        test,
        feature = "pi-contract",
        feature = "linux-execution",
        target_os = "linux"
    ))]
    pub(crate) fn open_confined_admission(db_path: &Path) -> Result<Self> {
        let db_path = canonical_db_path(db_path)?;
        let parent = db_path.parent().unwrap_or_else(|| Path::new("."));
        let runtime = crate::execution::confined_pi::fixture_runtime(parent, "plan-source");
        let missing = parent.join("uninstalled-plan-source");
        let config = crate::execution::confined_pi::ConfinedPiConfig {
            root: missing.clone(),
            cgroup_root: missing.clone(),
            runtime,
            node: missing.clone(),
            bubblewrap: missing.clone(),
            launcher: missing.clone(),
            policy: missing,
            model_endpoint: None,
        };
        Self::open_with_runtime(&db_path, move |_| {
            Ok(RuntimeAdapter::Confined(Box::new(
                crate::execution::confined_runtime::ConfinedRuntime::new(config, "answer")?,
            )))
        })
    }

    /// Explicit, credential-free S2-A probe. Uses the committed faux launcher;
    /// it enables neither model calls nor workspace effects. FakeRuntime remains
    /// the CLI/default adapter. A ledger cannot be switched between adapters.
    #[cfg(feature = "pi-contract")]
    pub fn open_pi_probe(db_path: &Path, node: &Path) -> Result<Self> {
        let db_path = canonical_db_path(db_path)?;
        let node = node.to_path_buf();
        Self::open_with_runtime(&db_path, |db_path| {
            Ok(RuntimeAdapter::Pi(Box::new(
                crate::execution::PiRuntime::new(db_path, &node)?,
            )))
        })
    }

    /// Acquire the owner lock before constructing the runtime. `FakeRuntime::open`
    /// loads the journal into memory, and `persist` rewrites that whole file.
    /// Loading first would let a handoff keep a stale snapshot.
    fn open_with_runtime(
        db_path: &Path,
        open_runtime: impl FnOnce(&Path) -> Result<RuntimeAdapter>,
    ) -> Result<Self> {
        let mut lock = try_acquire(db_path)?;
        let runtime = open_runtime(db_path)?;
        let mut store = Store::open_writer(db_path)?;
        store.migrate()?;
        store.require_runtime_config(&runtime.configuration())?;
        store.bump_generation(&mut lock)?;
        store.bind_owner_generation(lock.generation);
        Ok(Self {
            store,
            runtime,
            lock,
            ledger_path: db_path.to_path_buf(),
            execution_evidence: Default::default(),
            attempt_clocks: std::collections::BTreeMap::new(),
            cancel_quiescent: std::collections::BTreeSet::new(),
            #[cfg(test)]
            successor_source_tamper: false,
            #[cfg(test)]
            verifier_between_digests: None,
            #[cfg(test)]
            synthetic_verifier: None,
            #[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
            verifier_deadline_ms: None,
            #[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
            verifier_rustup_home: None,
            #[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
            verifier_target_dir: None,
            #[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
            verifier_omit_linker: false,
            #[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
            fail_prepare_verifier: false,
            #[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
            verifier_result_plant: None,
            #[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
            verifier_cpu_seconds: None,
            #[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
            verifier_break_probe: false,
            #[cfg(all(feature = "linux-execution", target_os = "linux"))]
            linux: None,
        })
    }

    pub fn generation(&self) -> u64 {
        self.lock.generation
    }

    /// Canonical freeze document for the active attempt. Does not write it.
    /// Fixtures that seed `awaiting_plan_approval` without a planning runtime
    /// store this text and the bound plan digest. It is not a re-freeze.
    pub fn canonical_attempt_freeze(&self, mission_id: &str) -> Result<String> {
        crate::freeze::frozen_canonical(&self.store.load_mission(mission_id)?)
    }

    /// Fake-runtime simulation seam for hosts opened with [`Host::open`].
    /// A Pi probe host returns `None` and cannot accept fake observations.
    pub fn runtime_mut(&mut self) -> Option<&mut FakeRuntime> {
        self.runtime.fake_mut()
    }

    pub fn durability(&self) -> Result<(String, i64)> {
        self.store.durability()
    }

    /// Read-only inspection. Does not take the owner lock, migrate, or dispatch.
    pub fn inspect(db_path: &Path, mission_id: Option<&str>) -> Result<Vec<MissionSnapshot>> {
        let db_path = reader_db_path(db_path)?;
        let store = Store::open_reader(&db_path)?;
        let generation = store.generation()?;
        let ids = match mission_id {
            Some(id) => vec![id.to_string()],
            None => store.list_mission_ids()?,
        };
        if ids.is_empty() && mission_id.is_some() {
            return Err(Error::NotFound);
        }
        let mut snapshots = Vec::new();
        for id in ids {
            snapshots.push(snapshot_from(&store, &id, generation, None)?);
        }
        Ok(snapshots)
    }

    pub fn create_mission(&mut self, request: CreateMission) -> Result<MissionSnapshot> {
        self.create_mission_with_verifier(request, None)
    }

    /// Who writes the plan. `runtime` is the default and stores no policy key.
    /// Refused after `start_planning` has frozen the attempt.
    pub fn set_plan_source(
        &mut self,
        mission_id: &str,
        source: crate::freeze::PlanSource,
    ) -> Result<()> {
        self.store.set_plan_source(mission_id, source)
    }

    /// `None` stores `switchyard.verifier.v1`. Any other value must be allowlisted.
    pub fn create_mission_with_verifier(
        &mut self,
        request: CreateMission,
        verifier_json: Option<String>,
    ) -> Result<MissionSnapshot> {
        self.create_mission_with_plan_source(
            request,
            verifier_json,
            crate::freeze::PlanSource::Runtime,
        )
    }

    /// Same as [`Self::create_mission_with_verifier`]. `plan_source` is written
    /// in that insert. `runtime` omits the policy key.
    pub fn create_mission_with_plan_source(
        &mut self,
        request: CreateMission,
        verifier_json: Option<String>,
        plan_source: crate::freeze::PlanSource,
    ) -> Result<MissionSnapshot> {
        // Defense in depth for callers outside the CLI. The CLI refuses the
        // same empty or whitespace-only value before it opens the host.
        require_override(&request.acceptance, "acceptance criteria")?;
        let verifier_json = match verifier_json {
            Some(raw) => Some(canonical_verifier(&raw)?),
            None => None,
        };
        let repo = inspect_repo(&request.repo)?;
        let created = CreatedMission {
            runtime_config: canonicalize(&self.runtime.configuration())?,
            id: crate::domain::new_id("m"),
            task_id: crate::domain::new_id("t"),
            attempt_id: crate::domain::new_id("a"),
            session_id: crate::domain::new_id("s"),
            objective: request.objective,
            acceptance: request.acceptance,
            content_digest: repo.head_sha.clone(),
            repo,
            issue: SourceIssue {
                provider: "github".into(),
                number: request.issue_number,
                title: request.issue_title,
                snapshot_at: now_ms(),
            },
            actor: request.actor,
            max_repairs: request.max_repairs,
            max_plan_revisions: request.max_plan_revisions,
            successor_of_mission_id: None,
            successor_of_attempt_id: None,
            verifier_json,
            decision_rationale: None,
            expected_source: None,
            plan_source,
            model_endpoint: self.host_has_model_endpoint(),
        };
        let id = created.id.clone();
        self.store.create_mission(created)?;
        self.snapshot(&id)
    }

    fn host_has_model_endpoint(&self) -> bool {
        #[cfg(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        ))]
        {
            if let RuntimeAdapter::Confined(runtime) = &self.runtime {
                return runtime.config.model_endpoint.is_some();
            }
        }
        false
    }

    pub fn create_successor(
        &mut self,
        source_mission_id: &str,
        actor: &str,
    ) -> Result<MissionSnapshot> {
        self.create_successor_with(source_mission_id, actor, &SuccessorChanges::default())
    }

    /// New mission and attempt linked to a terminal source.
    ///
    /// Omitted fields in `changes` are copied from the source. Base SHA and
    /// runtime configuration are always re-read from the host. The source row
    /// is not reopened and its freeze is not rewritten.
    pub fn create_successor_with(
        &mut self,
        source_mission_id: &str,
        actor: &str,
        changes: &SuccessorChanges,
    ) -> Result<MissionSnapshot> {
        #[cfg(test)]
        let tamper_source = std::mem::replace(&mut self.successor_source_tamper, false);
        let source = self.store.load_mission(source_mission_id)?;
        if !source.phase.is_terminal() {
            return Err(Error::SuccessorSourceNotTerminal);
        }
        // Name an existing successor before the active-mission check. A retry
        // after a crash must return `successor_exists` and this mission id,
        // including while that successor is still open.
        if let Some(mission_id) = self.store.successor_mission_id(&source.attempt.id)? {
            return Err(Error::SuccessorExists { mission_id });
        }
        let resolved = resolve_successor(&source, actor, changes)?;
        let plan_source = match changes.plan_source {
            Some(chosen) => chosen,
            None => crate::freeze::planning_plan_source(&source)?,
        };
        let repo = inspect_repo(Path::new(&source.repo.toplevel))?;
        let created = CreatedMission {
            runtime_config: canonicalize(&self.runtime.configuration())?,
            id: crate::domain::new_id("m"),
            task_id: crate::domain::new_id("t"),
            attempt_id: crate::domain::new_id("a"),
            session_id: crate::domain::new_id("s"),
            objective: resolved.objective,
            acceptance: resolved.acceptance,
            content_digest: repo.head_sha.clone(),
            repo,
            issue: source.source_issue.clone(),
            actor: actor.to_string(),
            max_repairs: resolved.max_repairs,
            max_plan_revisions: resolved.max_plan_revisions,
            successor_of_mission_id: Some(source.id.clone()),
            successor_of_attempt_id: Some(source.attempt.id.clone()),
            verifier_json: Some(resolved.verifier_json),
            decision_rationale: Some(resolved.decision_rationale),
            expected_source: Some(ExpectedSource {
                mission_id: source.id.clone(),
                revision: source.revision,
                phase: source.phase.as_str().to_string(),
            }),
            plan_source,
            model_endpoint: self.host_has_model_endpoint(),
        };
        // Test seam only: change the source after the expected revision is
        // captured and before the insert transaction reads it.
        #[cfg(test)]
        if tamper_source {
            self.store.bump_revision_for_test(source_mission_id)?;
        }
        let id = created.id.clone();
        self.store.create_mission(created)?;
        #[cfg(feature = "pi-contract")]
        self.release_finished_sessions()?;
        self.snapshot(&id)
    }

    #[cfg(test)]
    pub(crate) fn tamper_source_on_next_successor(&mut self) {
        self.successor_source_tamper = true;
    }

    pub fn admit(&mut self, request: AdmitRequest) -> Result<AdmitResult> {
        // The profile is the only branch. The operator command is not a ledger
        // row: the settle routine admits the host fact after the proof.
        if self.runtime.authority().host_proves_settle
            && request.origin == CommandOrigin::Operator
            && matches!(request.body, CommandBody::RequestVerification { .. })
        {
            return self.settle_under_proof(request);
        }
        #[cfg(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        ))]
        {
            let stop = matches!(request.body, CommandBody::Pause | CommandBody::Cancel);
            let admitted = self.admit_attached(request, None)?;
            // This process wrote the row just now and has sent nothing for
            // it, so no bridge can hold a record of it yet.
            if stop && !admitted.idempotent {
                self.note_stop_unsent(&admitted.request_id);
            }
            Ok(admitted)
        }
        #[cfg(not(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        )))]
        self.admit_attached(request, None)
    }

    fn refuse_terminal_or_stale(
        &self,
        mission: &MissionRecord,
        expected_revision: u64,
    ) -> Result<()> {
        if mission.phase.is_terminal() {
            return Err(Error::TerminalImmutable {
                phase: mission.phase.to_string(),
            });
        }
        if expected_revision != mission.revision {
            return Err(Error::StaleRevision {
                expected: expected_revision,
                actual: mission.revision,
            });
        }
        Ok(())
    }

    /// Drift and a plan-digest mismatch share this refusal. The first drift or
    /// mismatch still records `needs_attention`. Settle calls this before it
    /// aborts the bridge, and [`Self::admit_checked`] calls it before apply.
    fn refuse_drift_or_plan_mismatch(
        &mut self,
        mission: &MissionRecord,
        kind: CommandKind,
    ) -> Result<()> {
        if self.frozen_input_drifted(mission)? && !crate::freeze::drift_exit(mission.phase, kind) {
            return self.refuse_frozen_input_drift(mission);
        }
        if self.plan_digest_mismatched(mission)? && !crate::freeze::drift_exit(mission.phase, kind)
        {
            if mission.phase != Phase::NeedsAttention && !mission.phase.is_terminal() {
                self.record_plan_digest_mismatch(mission)?;
            }
            return Err(Error::guard(
                "stored plan digest does not match the plan body; the command was not applied",
            ));
        }
        Ok(())
    }

    /// Confined `request_verification`. Reads [`AuthorityProfile::host_proves_settle`]
    /// only; the caller already checked it. The operator body is not admitted.
    fn settle_under_proof(&mut self, request: AdmitRequest) -> Result<AdmitResult> {
        #[cfg(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        ))]
        {
            self.settle_confined_under_proof(request)
        }
        #[cfg(not(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        )))]
        {
            // Unreachable. Only the confined adapter sets `host_proves_settle`,
            // and that variant exists only in the cfg arm above.
            let _ = request;
            Err(Error::guard("settle proof requires a confined session"))
        }
    }

    fn admit_attached(
        &mut self,
        request: AdmitRequest,
        verification: Option<&NewVerification>,
    ) -> Result<AdmitResult> {
        self.admit_checked(request, verification, false)
    }

    fn admit_checked(
        &mut self,
        request: AdmitRequest,
        verification: Option<&NewVerification>,
        host_fact: bool,
    ) -> Result<AdmitResult> {
        self.admit_plan(request, verification, host_fact, false, None)
    }

    /// `supervisor_receipt` is stored on the command by the transaction that
    /// commits the transition, so a host fact is never durable without its
    /// proof.
    fn admit_plan(
        &mut self,
        request: AdmitRequest,
        verification: Option<&NewVerification>,
        host_fact: bool,
        operator_plan_file: bool,
        supervisor_receipt: Option<String>,
    ) -> Result<AdmitResult> {
        let mission = self.store.load_mission(&request.mission_id)?;
        let attempt_id = require_active_attempt(&mission, &request)?;
        let payload = request.body.payload(&mission.id, &attempt_id);
        let canonical = canonicalize(&payload)?;
        let hash = payload_hash(&payload)?;
        let command_id = request
            .command_id
            .clone()
            .unwrap_or_else(|| crate::domain::new_id("c"));
        // Host PASS is the one widening: collector switchyard-host-verifier and a matching digest.
        let host_pass = host_verifier_pass(&request.body, verification, &mission.content_digest);
        if host_fact {
            // The body allowlist lives in [`host_supervisor_fact`].
            // `RequestVerification{quiescent:true}` also requires the profile.
            if request.origin != CommandOrigin::HostSupervisor
                || !(host_supervisor_fact(
                    &request.body,
                    self.runtime.authority().host_proves_settle,
                ) || host_pass)
            {
                return Err(Error::guard(
                    "host facts are limited to supervisor stop and uncertainty proofs",
                ));
            }
        } else if request.origin == CommandOrigin::HostSupervisor {
            return Err(Error::guard(
                "host supervisor origin is reserved for Rust confinement proofs",
            ));
        } else {
            self.runtime
                .validate_admission(&request.body, request.origin)?;
        }
        if request.body.kind().is_runtime_bound() {
            let runtime_request = RuntimeRequest {
                binding: self.binding(&mission),
                request_id: format!("{attempt_id}:{command_id}"),
                payload_hash: hash.clone(),
                method: RuntimeAdapter::runtime_method(request.body.kind()),
                work_brief: if runtime_sends_model_brief(&self.runtime) {
                    crate::freeze::optional_work_brief(&mission, &payload)?
                } else {
                    None
                },
            };
            self.runtime.validate_command(&runtime_request, &payload)?;
        }
        if let Some(existing) = self.store.find_command(&command_id)? {
            if existing.payload_hash != hash {
                return Err(Error::CommandConflict {
                    command_id: existing.id,
                });
            }
            if existing.mission_id != mission.id || existing.attempt_id != attempt_id {
                return Err(Error::BindingMismatch {
                    detail: "command id is already bound to a different mission or attempt".into(),
                });
            }
            if let Some(error) = host_plan_refusal(&existing) {
                return Err(error);
            }
            return Ok(AdmitResult {
                command_id: existing.id,
                request_id: existing.request_id,
                payload_hash: existing.payload_hash,
                state: existing.state,
                revision: mission.revision,
                phase: mission.phase,
                attempt_id,
                mission_id: mission.id,
                idempotent: true,
            });
        }
        self.refuse_terminal_or_stale(&mission, request.expected_revision)?;
        if matches!(request.body, CommandBody::ApprovePlan { .. })
            && mission.phase == Phase::AwaitingPlanApproval
            && mission.attempt.frozen_inputs_json.is_none()
        {
            let command = new_command(
                &request,
                &mission,
                &attempt_id,
                CommandDraft {
                    command_id,
                    canonical,
                    hash,
                    resulting_revision: mission.revision,
                    state: CommandState::Rejected,
                },
            );
            let receipt = json!({
                "admission": "rejected",
                "reason": "frozen_inputs_missing",
            })
            .to_string();
            self.store.insert_refused_command(&command, &receipt)?;
            return Err(Error::FrozenInputsMissing);
        }
        self.refuse_drift_or_plan_mismatch(&mission, request.body.kind())?;
        let operator_authored_plan = operator_plan_file
            && request.origin == CommandOrigin::Operator
            && matches!(request.body, CommandBody::PlanCompleted { .. })
            && crate::freeze::planning_plan_source(&mission)?
                == crate::freeze::PlanSource::Operator;
        if is_runtime_observation(request.body.kind())
            && request.origin != CommandOrigin::RuntimeObservation
            && !(host_pass && request.origin == CommandOrigin::HostSupervisor)
            && !operator_authored_plan
        {
            return Err(Error::guard(
                "plan, verification, and publication observations must come from the runtime",
            ));
        }
        if matches!(
            request.body.kind(),
            CommandKind::Steer | CommandKind::Continue
        ) {
            let facts = self.facts(&mission)?;
            policy::authorize(&mission, &request.body, &facts)?;
            let command = new_command(
                &request,
                &mission,
                &attempt_id,
                CommandDraft {
                    command_id,
                    canonical,
                    hash,
                    resulting_revision: mission.revision,
                    state: CommandState::Pending,
                },
            );
            self.store.insert_steer(&command)?;
            return Ok(result_of(&command, mission.phase, false));
        }
        let spec = target_spec(mission.phase, request.body.kind())?;
        let mut facts = self.facts(&mission)?;
        if let Some(verification) = verification {
            facts.verification = Some(VerificationFact {
                outcome: verification.outcome,
                content_digest: verification.content_digest.clone(),
                complete: verification.completeness == Completeness::Complete,
                collector: Some(verification.collector.as_str().to_string()),
            });
        }
        policy::authorize(&mission, &request.body, &facts)?;
        // A stored host PASS must not let a runtime `complete_pass` through
        // once the frozen verifier executes. `require_pass` checks the collector.
        if matches!(request.body, CommandBody::CompletePass)
            && crate::freeze::parse_object(&mission.attempt.verifier_json, "verifier definition")
                .ok()
                .and_then(|doc| doc.get("executes").and_then(Value::as_bool))
                == Some(true)
            && request.origin != CommandOrigin::HostSupervisor
        {
            return Err(Error::VerificationNotHostRun);
        }
        let plan = policy::project(&mission, spec, &request.body, &facts)?;
        let mut state = initial_state(&request);
        if matches!(
            request.body,
            CommandBody::StartPlanning | CommandBody::RequestRevisedPlan { .. }
        ) && crate::freeze::planning_plan_source(&mission)?
            == crate::freeze::PlanSource::Operator
        {
            // The operator writes the plan, and any revision of it. Freeze on
            // start, and enqueue no runtime work for either.
            state = CommandState::Reconciled;
        }
        let mut command = new_command(
            &request,
            &mission,
            &attempt_id,
            CommandDraft {
                command_id,
                canonical,
                hash,
                resulting_revision: mission.revision.saturating_add(1),
                state,
            },
        );
        command.decision_digest = plan.decision_digest.clone();
        command.supervisor_receipt = supervisor_receipt;
        let continuation = self.continuation_command(&mission, &request, plan.next)?;
        // The admission boundary of the settle's verification fact. It is
        // the last read of the operator stop before the transaction below.
        // A stop seen up to here refuses the fact: nothing is written, and
        // the caller cancels on the bridge the settle already stopped. A
        // stop that arrives after this line finds `request_verification`
        // durable. It cannot be undone, and the cancel then follows it.
        if operator_stop_refuses(host_fact, &request.body, crate::operator_stop_requested()) {
            return Err(Error::guard(
                "operator stop was requested during the settle; verification was not admitted",
            ));
        }
        self.store
            .apply_transition(&plan, &command, verification, continuation.as_ref())?;
        Ok(result_of(&command, plan.next, false))
    }

    /// Deliver pending commands. A recorded workspace is reconciled in this
    /// owner generation before the readiness gate, so a CLI command opened
    /// after preparation can dispatch without a separate recover.
    ///
    /// Reconciles once. A caller that admits in the same invocation should
    /// use [`Self::dispatch_reconciled`] for any later dispatch so the
    /// workspace is not verified again.
    pub fn dispatch_pending(&mut self, mission_id: &str) -> Result<usize> {
        let profile = self.runtime.recovery_profile();
        self.open_runtime_session(mission_id, profile)?;
        self.reconcile_execution(mission_id)?;
        if self.store.linux_execution_blocked(mission_id)? {
            // Stop delivery still runs. Git verification waits until the
            // recorded cgroup is empty and the effect is settled or abandoned.
            let delivered = self.dispatch_stops(mission_id)?;
            // A cancel settles over a quarantined writer, whose row stays
            // unresolved. The mission is over, and that is not an error.
            if self.store.load_mission(mission_id)?.phase.is_terminal() {
                return Ok(delivered);
            }
            return Err(Error::ExecutionBlocked {
                mission_id: mission_id.to_string(),
                detail: "unresolved linux execution effects; workspace was not verified or reused"
                    .into(),
            });
        }
        match self.recover_workspace(mission_id) {
            Ok(_) => self.dispatch_reconciled(mission_id),
            Err(error) if error.is_isolated_workspace_failure() => {
                self.dispatch_stops(mission_id).map_err(|stop_error| {
                    stop_error
                        .with_context(format!("workspace reconciliation also failed: {error}"))
                })?;
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    /// Deliver already-admitted Pause/Cancel without workspace readiness.
    /// Pi sessions open inert and reconcile their original abort before retry.
    /// Delivery never resumes work. The confined adapter confirms completion
    /// only after Rust proves bridge termination and all workspace effects settle;
    /// a protocol abort acknowledgement alone never certifies quiescence.
    pub fn dispatch_stops(&mut self, mission_id: &str) -> Result<usize> {
        if self.runtime.dispatch_profile().host_owned {
            return self.dispatch_host_owned_stops(mission_id);
        }
        let mission = self.store.load_mission(mission_id)?;
        let binding = self.binding(&mission);
        self.accept_runtime_binding(&binding, mission_id)?;
        let pending = self.store.list_commands(mission_id)?;
        let stop_admitted = pending.iter().any(|command| {
            command.state == CommandState::Pending
                && matches!(command.kind, CommandKind::Pause | CommandKind::Cancel)
        });
        // A live Linux exec stays running until it finishes, its deadline, or
        // an admitted Pause/Cancel. Ordinary dispatch must not kill it.
        if stop_admitted {
            self.terminate_linux_writers(mission_id)?;
        }
        self.reconcile_execution(mission_id)?;
        if !stop_admitted {
            return Ok(0);
        }
        #[cfg(feature = "pi-contract")]
        if let RuntimeAdapter::Pi(runtime) = &mut self.runtime {
            if runtime.was_closed(&binding) {
                // Leave the stop pending. Normal dispatch still supersedes
                // closed-phase work and supplies the existing restart guidance.
                return Ok(0);
            }
            let initialized = self.store.runtime_initialized(&mission.attempt.id)?;
            runtime.open(&binding, initialized)?;
            if !initialized {
                self.store.mark_runtime_initialized(&mission.attempt.id)?;
            }
            // Open is inert. Never resume old work to deliver cancellation.
            // Verify acknowledged history before modifying this session.
            if runtime.needs_resume(&binding) {
                // Acknowledged briefs come from the plan the approval recorded,
                // so a later change to the stored plan cannot block a stop.
                let recorded = crate::freeze::with_recorded_plan(&mission, &pending);
                let acknowledged = pending
                    .iter()
                    .filter(|c| c.state == CommandState::Acknowledged && c.kind.is_runtime_bound())
                    .map(|c| {
                        let payload =
                            serde_json::from_str(&c.payload_canonical).map_err(Error::storage)?;
                        Ok(crate::execution::AcknowledgedCheck {
                            request: attach_work_brief(
                                true,
                                &recorded,
                                &payload,
                                RuntimeRequest {
                                    binding: binding.clone(),
                                    request_id: c.request_id.clone(),
                                    payload_hash: c.payload_hash.clone(),
                                    method: RuntimeAdapter::runtime_method(c.kind),
                                    work_brief: None,
                                },
                            )?,
                            payload,
                            recorded: c.runtime_receipt_json.clone(),
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                runtime.require_acknowledged_batch(&acknowledged)?;
            }
        }
        let pending = self.store.list_commands(mission_id)?;
        let mut dispatched = 0;
        for command in pending.iter().filter(|command| {
            command.state == CommandState::Pending
                && matches!(command.kind, CommandKind::Pause | CommandKind::Cancel)
        }) {
            self.accept_runtime_binding(&binding, mission_id)?;
            // Successors have a new mission ID; list_commands is mission-scoped.
            // A different attempt here is an integrity error, not ordinary stale
            // work to silently discard. Keep its evidence and fail closed.
            if command.attempt_id != binding.attempt_id {
                return Err(Error::BindingMismatch {
                    detail: "stop command does not belong to the active attempt".into(),
                });
            }
            let payload =
                serde_json::from_str(&command.payload_canonical).map_err(Error::storage)?;
            let request = attach_work_brief(
                runtime_sends_model_brief(&self.runtime),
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
            // FakeRuntime's idempotent abort validates stored identity, method
            // and payload on replay, returning the original durable receipt.
            self.runtime.validate_command(&request, &payload)?;
            // FakeRuntime abort validates its own original receipt. Pi must
            // inspect first: replaying a settled abort must not cancel later work.
            #[cfg(feature = "pi-contract")]
            let reconciled = if matches!(self.runtime, RuntimeAdapter::Pi(_)) {
                self.runtime.reconcile(&request, &payload)?
            } else {
                None
            };
            #[cfg(not(feature = "pi-contract"))]
            let reconciled: Option<RuntimeReceipt> = None;
            let receipt = match reconciled {
                Some(receipt) => receipt,
                None => self.runtime.dispatch(&request, &payload)?,
            };
            self.accept_runtime_binding(&binding, mission_id)?;
            self.store
                .acknowledge(&command.id, &receipt_json(&receipt, self.runtime.name()))?;
            dispatched += 1;
        }
        Ok(dispatched)
    }

    /// Dispatch pending commands without verifying the workspace again.
    /// The caller must already have reconciled it in this owner generation.
    pub fn dispatch_reconciled(&mut self, mission_id: &str) -> Result<usize> {
        if self.runtime.dispatch_profile().host_owned {
            return self.dispatch_host_owned_work(mission_id);
        }
        // Stops run first. A Pi abort refused with `stopping` or rejected
        // returns from here and does not reach `reject_pending` for that
        // Pause/Cancel. Failing closed is intentional.
        let stops_dispatched = self.dispatch_stops(mission_id)?;
        let mission = self.store.load_mission(mission_id)?;
        self.store.require_workspace_ready(&mission.attempt.id)?;
        let recorded = self.store.list_commands(mission_id)?;
        let mut admitted_runtime_work = recorded.iter().any(|command| {
            command.state == CommandState::Acknowledged && is_runtime_work(command.kind)
        });
        let pending: Vec<_> = recorded
            .iter()
            .filter(|command| command.state == CommandState::Pending)
            .cloned()
            .collect();
        let binding = self.binding(&mission);
        self.accept_runtime_binding(&binding, mission_id)?;
        #[cfg(feature = "pi-contract")]
        let pi_closed = matches!(
            &self.runtime,
            RuntimeAdapter::Pi(runtime) if runtime.was_closed(&binding)
        );
        #[cfg(feature = "pi-contract")]
        let mut pending = pending;
        #[cfg(feature = "pi-contract")]
        if pi_closed {
            // Supersede rows the closed phase would not send, then fail only if
            // a runtime command would still have to reach the evicted child.
            let mut kept = Vec::new();
            let mut must_send = false;
            for command in pending {
                if command.kind.is_runtime_bound()
                    && suppress_pending(mission.phase, command.kind, admitted_runtime_work)
                {
                    self.store.supersede_pending(
                        &command.id,
                        "admission closed before the runtime accepted this command",
                    )?;
                    continue;
                }
                if command.kind.is_runtime_bound() {
                    must_send = true;
                }
                kept.push(command);
            }
            if must_send {
                return Err(Error::guard(
                    "Pi session was closed for this host generation; restart to dispatch it again",
                ));
            }
            pending = kept;
        } else if let RuntimeAdapter::Pi(runtime) = &mut self.runtime {
            let initialized = self.store.runtime_initialized(&mission.attempt.id)?;
            runtime.open(&binding, initialized)?;
            if !initialized {
                self.store.mark_runtime_initialized(&mission.attempt.id)?;
            }
            if runtime.needs_resume(&binding) {
                // Validate previous ACKs before admitting any new work. A valid
                // session with a missing command is not an empty session to refill.
                // One inspect covers the set; each row is still checked on its own.
                // Briefs come from the plan the approval recorded.
                let approved = crate::freeze::with_recorded_plan(&mission, &recorded);
                let mut acknowledged = Vec::new();
                for command in recorded
                    .iter()
                    .filter(|c| c.state == CommandState::Acknowledged && c.kind.is_runtime_bound())
                {
                    let payload =
                        serde_json::from_str(&command.payload_canonical).map_err(Error::storage)?;
                    acknowledged.push(crate::execution::AcknowledgedCheck {
                        request: attach_work_brief(
                            true,
                            &approved,
                            &payload,
                            RuntimeRequest {
                                binding: binding.clone(),
                                request_id: command.request_id.clone(),
                                payload_hash: command.payload_hash.clone(),
                                method: RuntimeAdapter::runtime_method(command.kind),
                                work_brief: None,
                            },
                        )?,
                        payload,
                        recorded: command.runtime_receipt_json.clone(),
                    });
                }
                runtime.require_acknowledged_batch(&acknowledged)?;
            }
        }
        let mut dispatched = stops_dispatched;
        for command in pending {
            let payload: Value =
                serde_json::from_str(&command.payload_canonical).map_err(Error::storage)?;
            let request = attach_work_brief(
                runtime_sends_model_brief(&self.runtime),
                &mission,
                &payload,
                RuntimeRequest {
                    binding: binding.clone(),
                    request_id: command.request_id.clone(),
                    payload_hash: command.payload_hash.clone(),
                    method: RuntimeAdapter::runtime_method(command.kind),
                    work_brief: None,
                },
            )?;
            self.runtime.validate_command(&request, &payload)?;
            if let Some(receipt) = self.runtime.reconcile(&request, &payload)? {
                if receipt.payload_hash != command.payload_hash {
                    return Err(Error::CommandConflict {
                        command_id: command.id,
                    });
                }
                self.store
                    .acknowledge(&command.id, &receipt_json(&receipt, self.runtime.name()))?;
                admitted_runtime_work |= is_runtime_work(command.kind);
                dispatched += 1;
                continue;
            }
            if suppress_pending(mission.phase, command.kind, admitted_runtime_work) {
                self.store.supersede_pending(
                    &command.id,
                    "admission closed before the runtime accepted this command",
                )?;
                continue;
            }
            if is_runtime_work(command.kind) && self.store.ops_blocked(mission_id)? {
                return Err(Error::guard("uncertain effects block runtime dispatch"));
            }
            let receipt = match self.runtime.dispatch(&request, &payload) {
                Ok(receipt) => receipt,
                Err(error) => {
                    let Some(category) = error.rejected_admission().map(str::to_string) else {
                        return Err(error);
                    };
                    // Confirm Pi stored nothing. A receipt or a conflict stays
                    // fail-closed; only a definite refusal is settled.
                    match self.runtime.reconcile(&request, &payload)? {
                        Some(receipt) => receipt,
                        None => {
                            self.store.reject_pending(
                                &command.id,
                                &rejection_json(&category, self.runtime.name()),
                            )?;
                            continue;
                        }
                    }
                }
            };
            self.store
                .acknowledge(&command.id, &receipt_json(&receipt, self.runtime.name()))?;
            admitted_runtime_work |= is_runtime_work(command.kind);
            dispatched += 1;
        }
        #[cfg(feature = "pi-contract")]
        self.resume_reconciled_pi(&mission)?;
        #[cfg(feature = "pi-contract")]
        self.release_finished_sessions()?;
        Ok(dispatched)
    }

    /// Resume only an already reconciled, authorized submission. A pending stop
    /// is drained above, and a closed/uncertain mission never reaches this path.
    #[cfg(feature = "pi-contract")]
    fn resume_reconciled_pi(&mut self, mission: &MissionRecord) -> Result<()> {
        if !matches!(mission.phase, Phase::Planning | Phase::Implementing) {
            return Ok(());
        }
        let binding = self.binding(mission);
        self.accept_runtime_binding(&binding, &mission.id)?;
        let RuntimeAdapter::Pi(runtime) = &mut self.runtime else {
            return Ok(());
        };
        if !runtime.needs_resume(&binding) {
            return Ok(());
        }
        if self.store.ops_blocked(&mission.id)? {
            return Err(Error::guard("uncertain effects block Pi scheduling"));
        }
        let commands = self.store.list_commands(&mission.id)?;
        if commands.iter().any(|c| c.state == CommandState::Pending) {
            return Err(Error::guard("outbox must reconcile before Pi scheduling"));
        }
        // Stop at the most recent delivered abort. Earlier activity must not
        // suppress a new continuation or revive work from before that boundary.
        let candidate = commands
            .iter()
            .rev()
            .take_while(|c| {
                !(c.state == CommandState::Acknowledged
                    && matches!(c.kind, CommandKind::Pause | CommandKind::Cancel))
            })
            .find(|c| c.state == CommandState::Acknowledged && is_runtime_work(c.kind));
        let Some(command) = candidate else {
            return Ok(());
        };
        let payload: Value =
            serde_json::from_str(&command.payload_canonical).map_err(Error::storage)?;
        // The replay must carry the bytes Pi acknowledged.
        let request = attach_work_brief(
            true,
            &crate::freeze::with_recorded_plan(mission, &commands),
            &payload,
            RuntimeRequest {
                binding,
                request_id: command.request_id.clone(),
                payload_hash: command.payload_hash.clone(),
                method: RuntimeAdapter::runtime_method(command.kind),
                work_brief: None,
            },
        )?;
        let original = runtime.require_acknowledged(
            &request,
            &payload,
            command.runtime_receipt_json.as_deref(),
        )?;
        let resumed = runtime.dispatch(&request, &payload)?;
        if resumed != original {
            return Err(Error::guard("Pi replay changed the original receipt"));
        }
        Ok(())
    }

    /// Drop Pi children whose attempt is terminal or has been superseded.
    /// The sqlite file stays; only the process and its lock are released.
    /// Confined sessions get a proven `stop()` and leave the live map. The same
    /// owner generation does not open a replacement. Pause is not terminal, so
    /// its stopped session stays and blocks a same-generation relaunch.
    #[cfg(feature = "pi-contract")]
    fn release_finished_sessions(&mut self) -> Result<()> {
        let open = match &self.runtime {
            RuntimeAdapter::Pi(runtime) => runtime.open_bindings(),
            #[cfg(all(feature = "linux-execution", target_os = "linux"))]
            RuntimeAdapter::Confined(runtime) => runtime.open_bindings(),
            _ => return Ok(()),
        };
        let mut finished = Vec::new();
        for binding in open {
            let mission = self.store.load_mission(&binding.mission_id)?;
            let superseded = self
                .store
                .successor_mission_id(&binding.attempt_id)?
                .is_some();
            if mission.phase.is_terminal()
                || superseded
                || mission.attempt.id != binding.attempt_id
                || mission.attempt.session_id != binding.session_id
            {
                finished.push(binding);
            }
        }
        if let RuntimeAdapter::Pi(runtime) = &mut self.runtime {
            for binding in &finished {
                runtime.evict(binding);
            }
            return Ok(());
        }
        self.release_confined_finished(&finished)
    }

    #[cfg(all(
        feature = "pi-contract",
        feature = "linux-execution",
        target_os = "linux"
    ))]
    fn release_confined_finished(&mut self, finished: &[RuntimeBinding]) -> Result<()> {
        for binding in finished {
            self.release_confined_session(binding)?;
        }
        Ok(())
    }

    #[cfg(all(
        feature = "pi-contract",
        not(all(feature = "linux-execution", target_os = "linux"))
    ))]
    fn release_confined_finished(&mut self, finished: &[RuntimeBinding]) -> Result<()> {
        let _ = finished;
        Ok(())
    }

    #[cfg(all(
        feature = "pi-contract",
        feature = "linux-execution",
        target_os = "linux"
    ))]
    fn release_confined_session(&mut self, binding: &RuntimeBinding) -> Result<()> {
        let mut session = match &mut self.runtime {
            RuntimeAdapter::Confined(runtime) => {
                let Some(existing) = runtime.sessions.get(&binding.session_id) else {
                    return Ok(());
                };
                if existing.binding() != binding {
                    return Ok(());
                }
                runtime
                    .sessions
                    .remove(&binding.session_id)
                    .expect("session present")
            }
            _ => return Ok(()),
        };
        self.note_bridge_down(&binding.attempt_id);
        let stopped = session.stop();
        // Store the lifecycle whether or not the stop was proven. `stop`
        // writes this generation's model connection count into it either way.
        let mut lifecycle = session.lifecycle();
        self.stamp_attempt_clock(&binding.attempt_id, &mut lifecycle);
        let saved = self
            .store
            .pi_host_view(&binding.attempt_id)
            .and_then(|view| {
                let observation = view
                    .map(|view| view["observation"].clone())
                    .unwrap_or(Value::Null);
                self.store.save_pi_host(
                    &binding.attempt_id,
                    binding.generation,
                    &lifecycle,
                    &observation,
                )
            });
        // The stop error is reported first. On either error the session goes
        // back into the map.
        if let Err(error) = stopped.and(saved) {
            if let RuntimeAdapter::Confined(runtime) = &mut self.runtime {
                runtime.sessions.insert(binding.session_id.clone(), session);
            }
            return Err(error);
        }
        if let RuntimeAdapter::Confined(runtime) = &mut self.runtime {
            runtime.mark_released(&binding.session_id);
        }
        Ok(())
    }

    /// Open the confined session before reconcile when `profile` requires it.
    fn open_runtime_session(&mut self, mission_id: &str, profile: RecoveryProfile) -> Result<()> {
        if !profile.open_session_before_reconcile {
            return Ok(());
        }
        #[cfg(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        ))]
        {
            // A draft mission gets no bridge. See `ensure_confined_session`.
            if self.store.load_mission(mission_id)?.phase == Phase::Draft {
                return Ok(());
            }
            self.ensure_confined_session(mission_id)
        }
        #[cfg(not(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        )))]
        {
            // Unreachable today. Only Confined sets this flag, and that variant
            // exists only in the cfg arm above. This guards a future variant.
            let _ = mission_id;
            Err(Error::guard("recovery profile requires a confined session"))
        }
    }

    fn dispatch_host_owned_stops(&mut self, mission_id: &str) -> Result<usize> {
        #[cfg(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        ))]
        {
            self.dispatch_confined_stops(mission_id)
        }
        #[cfg(not(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        )))]
        {
            let _ = mission_id;
            Err(Error::guard("dispatch profile requires a confined session"))
        }
    }

    fn dispatch_host_owned_work(&mut self, mission_id: &str) -> Result<usize> {
        #[cfg(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        ))]
        {
            self.dispatch_confined_work(mission_id)
        }
        #[cfg(not(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        )))]
        {
            let _ = mission_id;
            Err(Error::guard("dispatch profile requires a confined session"))
        }
    }

    fn poll_host_owned(&mut self, mission_id: &str) -> Result<Vec<NotifyOutcome>> {
        #[cfg(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        ))]
        {
            self.poll_confined(mission_id)
        }
        #[cfg(not(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        )))]
        {
            let _ = mission_id;
            Err(Error::guard("dispatch profile requires a confined session"))
        }
    }

    fn stop_pending(&self, mission_id: &str) -> Result<bool> {
        Ok(self.store.list_commands(mission_id)?.iter().any(|command| {
            command.state == CommandState::Pending
                && matches!(command.kind, CommandKind::Pause | CommandKind::Cancel)
        }))
    }

    /// Reconcile one workspace, deliver pending commands, poll observations,
    /// and return a snapshot. An uncertain, busy, or transient workspace
    /// failure permits stop delivery, polling and the snapshot;
    /// that failure is returned after those steps. Stale generation and other
    /// host-level failures abort before either runs.
    pub fn recover(&mut self, mission_id: &str) -> Result<MissionSnapshot> {
        let profile = self.runtime.recovery_profile();
        self.open_runtime_session(mission_id, profile)?;
        // Settle an admitted stop before reconcile quarantines a still-running
        // writer. Without a pending stop this does not run, so a killed host
        // cannot dispatch the pending Continue in the same call.
        if profile.settle_stops_before_reconcile && self.stop_pending(mission_id)? {
            self.dispatch_stops(mission_id)?;
        }
        self.reconcile_execution_for_recover(mission_id)?;
        if self.store.linux_execution_blocked(mission_id)? {
            let delivered = self.dispatch_stops(mission_id)?;
            self.poll_runtime(mission_id)?;
            // A cancel settles over a quarantined writer, whose row stays
            // unresolved. The mission is over: nothing is dispatched and the
            // workspace is not verified, and that is not an error.
            if self.store.load_mission(mission_id)?.phase.is_terminal() {
                return self.snapshot(mission_id);
            }
            // Fall through only after this call delivered a stop and cleared
            // the block. A block that clears with no stop stays an error, so
            // work is not dispatched. Fake and Pi profiles never resume here.
            let cleared = profile.resume_after_delivered_stop
                && delivered > 0
                && !self.store.linux_execution_blocked(mission_id)?;
            if !cleared {
                return Err(Error::ExecutionBlocked {
                    mission_id: mission_id.to_string(),
                    detail:
                        "unresolved linux execution effects; workspace was not verified or reused"
                            .into(),
                });
            }
        }
        let workspace_error = match self.recover_workspace_with(mission_id, profile) {
            Ok(_) => None,
            Err(error) if error.is_isolated_workspace_failure() => Some(error),
            Err(error) => return Err(error),
        };
        if workspace_error.is_none() {
            self.dispatch_reconciled(mission_id)?;
        } else if let Some(error) = &workspace_error {
            self.dispatch_stops(mission_id).map_err(|stop_error| {
                stop_error.with_context(format!("workspace reconciliation also failed: {error}"))
            })?;
        }
        self.poll_runtime(mission_id)?;
        let snapshot = self.snapshot(mission_id)?;
        if let Some(error) = workspace_error {
            return Err(error);
        }
        Ok(snapshot)
    }

    pub fn poll_runtime(&mut self, mission_id: &str) -> Result<Vec<NotifyOutcome>> {
        if self.runtime.dispatch_profile().host_owned {
            return self.poll_host_owned(mission_id);
        }
        let mut outcomes = Vec::new();
        while let Some(note) = self.runtime.pop_observation()? {
            match self.apply_notification(mission_id, note.clone()) {
                Ok(outcome) => outcomes.push(outcome),
                Err(error) if error.is_transient() => {
                    return Err(restore_observation(&mut self.runtime, note, error));
                }
                Err(error) => {
                    let frame = note.frame_json().to_string();
                    if let Err(storage) = self.store.quarantine_notification(
                        mission_id,
                        error.category(),
                        &error.to_string(),
                        &frame,
                    ) {
                        return Err(restore_observation(&mut self.runtime, note, storage));
                    }
                }
            }
        }
        Ok(outcomes)
    }

    pub fn apply_notification_json(
        &mut self,
        mission_id: &str,
        value: &Value,
    ) -> Result<NotifyOutcome> {
        let notification = parse_notification(value)?;
        self.apply_notification(mission_id, notification)
    }

    /// Map one runtime observation through the transition table.
    ///
    /// The notification type has no mission phase. Illegal observations leave
    /// the stored phase unchanged because the transition transaction rolls back.
    /// The recorded actor is `runtime-observation`.
    pub fn apply_notification(
        &mut self,
        mission_id: &str,
        notification: RuntimeNotification,
    ) -> Result<NotifyOutcome> {
        self.apply_notification_with(mission_id, notification, "runtime-observation")
    }

    /// Admit `plan_completed` from a regular file on the fake runtime.
    ///
    /// The fake-runtime guard runs before the file is opened. A bad file is
    /// then refused before admission, so it does not enter `needs_attention`.
    /// Admitted bytes are verbatim. The observation still uses origin
    /// `runtime_observation`. The actor is `operator-plan-file`, which is not
    /// part of the payload, so `planDigest` and the payload hash match
    /// [`Self::apply_notification`] for the same text.
    ///
    /// A confined host is different. Frozen `planSource: operator` admits the
    /// same bytes with origin `operator` and the host digest from
    /// [`crate::freeze::plan_digest_document`]. `runtime` or an unset freeze
    /// refuses `plan_source_not_operator` before the file is opened.
    pub fn apply_plan_file(
        &mut self,
        mission_id: &str,
        path: &Path,
        quiescent: bool,
    ) -> Result<NotifyOutcome> {
        #[cfg(all(
            feature = "pi-contract",
            feature = "linux-execution",
            target_os = "linux"
        ))]
        if matches!(self.runtime, RuntimeAdapter::Confined(_)) {
            return self.apply_confined_plan_file(mission_id, path, quiescent);
        }
        if self.runtime.fake_mut().is_none() {
            return Err(Error::guard(
                "fake observations cannot certify Pi mission facts",
            ));
        }
        let plan = read_plan_file(path)?;
        self.apply_notification_with(
            mission_id,
            RuntimeNotification::PlanCompleted { plan, quiescent },
            "operator-plan-file",
        )
    }

    /// Confined `mission plan --file` when the freeze names the operator.
    ///
    /// The plan-source check runs before the file is opened, so a refusal
    /// leaves the ledger unchanged. The digest is
    /// [`crate::bound_plan_digest`], the same function the Fake path uses.
    #[cfg(all(
        feature = "pi-contract",
        feature = "linux-execution",
        target_os = "linux"
    ))]
    fn apply_confined_plan_file(
        &mut self,
        mission_id: &str,
        path: &Path,
        quiescent: bool,
    ) -> Result<NotifyOutcome> {
        let mission = self.store.load_mission(mission_id)?;
        if crate::freeze::planning_plan_source(&mission)? != crate::freeze::PlanSource::Operator {
            return Err(Error::PlanSourceNotOperator);
        }
        let plan = read_plan_file(path)?;
        if mission.phase != Phase::Planning && mission.plan_body.as_deref() == Some(plan.as_str()) {
            return Ok(unchanged(&mission));
        }
        self.admit_plan(
            AdmitRequest {
                command_id: None,
                mission_id: mission.id.clone(),
                attempt_id: Some(mission.attempt.id.clone()),
                expected_revision: mission.revision,
                actor: "operator-plan-file".into(),
                origin: CommandOrigin::Operator,
                body: CommandBody::PlanCompleted { plan, quiescent },
            },
            None,
            false,
            true,
            None,
        )
        .map(NotifyOutcome::Transition)
    }

    /// Same admission path as [`Self::apply_notification`]. `plan_actor` is
    /// stored on the `plan_completed` row only; other observations keep
    /// `runtime-observation`.
    fn apply_notification_with(
        &mut self,
        mission_id: &str,
        notification: RuntimeNotification,
        plan_actor: &str,
    ) -> Result<NotifyOutcome> {
        if self.runtime.fake_mut().is_none() {
            return Err(Error::guard(
                "fake observations cannot certify Pi mission facts",
            ));
        }
        let mission = self.store.load_mission(mission_id)?;
        match notification {
            RuntimeNotification::Idle => Ok(unchanged(&mission)),
            RuntimeNotification::PlanCompleted { plan, quiescent } => {
                if mission.phase != Phase::Planning
                    && mission.plan_body.as_deref() == Some(plan.as_str())
                {
                    return Ok(unchanged(&mission));
                }
                self.admit_observation(
                    &mission,
                    CommandBody::PlanCompleted { plan, quiescent },
                    plan_actor,
                )
                .map(NotifyOutcome::Transition)
            }
            RuntimeNotification::ImplementationSettled { quiescent } => {
                if mission.phase == Phase::Verifying
                    || matches!(
                        mission.phase,
                        Phase::AwaitingReview
                            | Phase::Approved
                            | Phase::Publishing
                            | Phase::Published
                    )
                {
                    return Ok(unchanged(&mission));
                }
                self.admit_observation(
                    &mission,
                    CommandBody::RequestVerification { quiescent },
                    "runtime-observation",
                )
                .map(NotifyOutcome::Transition)
            }
            RuntimeNotification::VerificationPass {
                content_digest,
                evidence,
                requirements,
                completeness,
            } => self.verification_pass(
                &mission,
                content_digest,
                evidence,
                requirements,
                completeness,
            ),
            RuntimeNotification::VerificationFail {
                content_digest,
                evidence,
                requirements,
                completeness,
            } => {
                if mission.phase.is_terminal() {
                    return Err(Error::TerminalImmutable {
                        phase: mission.phase.to_string(),
                    });
                }
                refuse_executed_verifier(&mission)?;
                if mission.phase != Phase::Verifying {
                    return Err(Error::IllegalTransition {
                        from: mission.phase.to_string(),
                        command: "verification_fail".into(),
                    });
                }
                self.record_verification_row(
                    &mission,
                    VerificationOutcome::Fail,
                    &content_digest,
                    &evidence,
                    &requirements,
                    &completeness,
                )?;
                let current = self.store.load_mission(mission_id)?;
                if current.phase != Phase::Verifying
                    || current.attempt.repair_count != mission.attempt.repair_count
                {
                    return Err(Error::storage(
                        "verification failure must not change phase or repair count",
                    ));
                }
                Ok(NotifyOutcome::Recorded {
                    phase: current.phase,
                    revision: current.revision,
                })
            }
            RuntimeNotification::VerificationError { detail } => self.terminal_observation(
                &mission,
                VerificationOutcome::Error,
                &detail,
                AttentionReason::VerificationError,
            ),
            RuntimeNotification::VerificationIncomplete { detail } => self.terminal_observation(
                &mission,
                VerificationOutcome::Incomplete,
                &detail,
                AttentionReason::VerificationIncomplete,
            ),
            RuntimeNotification::Uncertainty { reason, .. } => self.uncertainty(&mission, reason),
            RuntimeNotification::PublicationObserved {
                content_digest,
                commit_sha,
                tree_sha,
                pr_id,
            } => self.publication_observed(
                &mission,
                PublicationProof {
                    content_digest,
                    commit_sha,
                    tree_sha,
                    pr_id,
                },
            ),
        }
    }

    pub fn note_content_digest(
        &mut self,
        mission_id: &str,
        expected_revision: u64,
        digest: &str,
        actor: &str,
    ) -> Result<MissionSnapshot> {
        let mission = self.store.load_mission(mission_id)?;
        if mission.phase.is_terminal() {
            return Err(Error::TerminalImmutable {
                phase: mission.phase.to_string(),
            });
        }
        if mission.content_digest == digest {
            return self.snapshot(mission_id);
        }
        if matches!(
            mission.phase,
            Phase::AwaitingReview | Phase::Approved | Phase::Publishing
        ) {
            self.admit(AdmitRequest {
                command_id: None,
                mission_id: mission_id.to_string(),
                attempt_id: Some(mission.attempt.id.clone()),
                expected_revision,
                actor: actor.to_string(),
                origin: CommandOrigin::Operator,
                body: CommandBody::DetectUncertainty {
                    reason: crate::domain::AttentionReason::InvalidApproval,
                    content_digest: Some(digest.to_string()),
                },
            })?;
        } else {
            self.store.observe_content(
                mission_id,
                expected_revision,
                digest,
                actor,
                &mission.attempt.id,
            )?;
        }
        self.snapshot(mission_id)
    }

    /// Set the content digest, apply the frozen changed-path gate, then run
    /// the confined verifier when the gate is clean.
    ///
    /// Order: drift, plan-digest mismatch, phase, then [`Self::ready_workspace`].
    /// Drift uses the same refusal as admission.
    pub fn verify_mission(&mut self, mission_id: &str) -> Result<(MissionSnapshot, String)> {
        let result = self.verify_mission_inner(mission_id);
        // Always closes the interval, including on an early refusal that never
        // opened one. Confirmed: the 45-minute attempt wall counts only
        // bridge-alive time and excludes mission verify.
        if let Ok(mission) = self.store.load_mission(mission_id) {
            self.attempt_clock(&mission.attempt.id).end_verify();
        }
        result
    }

    fn verify_mission_inner(&mut self, mission_id: &str) -> Result<(MissionSnapshot, String)> {
        let mission = self.store.load_mission(mission_id)?;
        // `needs_attention` stays on this path so a second verify returns the
        // same category and does not write another uncertainty row.
        if matches!(mission.phase, Phase::Verifying | Phase::NeedsAttention)
            && self.frozen_input_drifted(&mission)?
        {
            return self.refuse_frozen_input_drift(&mission);
        }
        if matches!(mission.phase, Phase::Verifying | Phase::NeedsAttention)
            && self.plan_digest_mismatched(&mission)?
        {
            if mission.phase != Phase::NeedsAttention && !mission.phase.is_terminal() {
                self.record_plan_digest_mismatch(&mission)?;
            }
            return Err(Error::guard(
                "stored plan digest does not match the plan body; the command was not applied",
            ));
        }
        if mission.phase != Phase::Verifying {
            return Err(Error::IllegalTransition {
                from: mission.phase.to_string(),
                command: "verify".into(),
            });
        }
        self.attempt_clock(&mission.attempt.id).begin_verify();
        let tree = PathBuf::from(self.ready_workspace(mission_id)?.path);
        let mission = self.store.load_mission(mission_id)?;
        let verifier =
            crate::freeze::parse_object(&mission.attempt.verifier_json, "verifier definition")?;
        let gate = crate::verifier::Gate::parse(&verifier)?;
        let before = crate::execution::workspace::content_digest(&tree)?;
        self.note_content_digest(
            mission_id,
            mission.revision,
            &before,
            "switchyard-host-verifier",
        )?;
        #[cfg(test)]
        if let Some(tamper) = self.verifier_between_digests.take() {
            tamper(&tree);
        }
        let report = crate::verifier::assess(&tree, &mission.attempt.base_sha, &gate)?;
        let after = crate::execution::workspace::content_digest(&tree)?;
        let mission = self.store.load_mission(mission_id)?;
        if before != after {
            return self.record_verifier_decision(
                &mission,
                &verifier,
                &report,
                &before,
                &after,
                VerifierDecision::Incomplete,
                None,
            );
        }
        if !report.violations.is_empty() {
            return self.record_verifier_decision(
                &mission,
                &verifier,
                &report,
                &before,
                &after,
                VerifierDecision::Fail,
                None,
            );
        }
        #[cfg(test)]
        if let Some(synthetic) = self.synthetic_verifier.take() {
            let run = synthetic_run(synthetic);
            let decision = classify_verifier(&run, &before, &before);
            return self.record_verifier_decision(
                &mission,
                &verifier,
                &report,
                &before,
                &before,
                decision,
                Some(run),
            );
        }
        match self.run_host_verifier(&mission, &tree, &verifier)? {
            linux_execution::VerifierLaunch::Unavailable { detail } => {
                let error = Error::VerifierConfinementUnavailable;
                Err(match detail {
                    Some(detail) => error.with_context(detail),
                    None => error,
                })
            }
            linux_execution::VerifierLaunch::Ran(run) => {
                let after = crate::execution::workspace::content_digest(&tree)?;
                let recorded = hosted_run(&run);
                let decision = classify_verifier(&recorded, &before, &after);
                let mission = self.store.load_mission(mission_id)?;
                self.record_verifier_decision(
                    &mission,
                    &verifier,
                    &report,
                    &before,
                    &after,
                    decision,
                    Some(hosted_run(&run)),
                )
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_verifier_decision(
        &mut self,
        mission: &MissionRecord,
        verifier: &Value,
        report: &crate::verifier::Report,
        before: &str,
        after: &str,
        decision: VerifierDecision,
        run: Option<RecordedRun>,
    ) -> Result<(MissionSnapshot, String)> {
        let verifier_digest = payload_hash(verifier)?;
        let (outcome, completeness, label) = match decision {
            VerifierDecision::Pass => (VerificationOutcome::Pass, Completeness::Complete, "pass"),
            VerifierDecision::Fail => (VerificationOutcome::Fail, Completeness::Complete, "fail"),
            VerifierDecision::Incomplete => (
                VerificationOutcome::Incomplete,
                Completeness::Incomplete,
                "incomplete",
            ),
        };
        let mut fields = json!({
            "addedLines": report.added_lines,
            "baseSha": mission.attempt.base_sha,
            "changedPathCount": report.path_count,
            "changedPaths": report.paths,
            "contentDigestAfter": after,
            "contentDigestBefore": before,
            "outcome": outcome.as_str(),
            "verifierDigest": verifier_digest,
            "violations": report.violations,
        });
        let mut provenance = None;
        if let Some(run) = &run {
            if let Some(object) = fields.as_object_mut() {
                object.insert("durationMs".to_string(), json!(run.duration_ms));
                object.insert("exitStatus".to_string(), json!(run.exit_code));
                object.insert("stderrSha256".to_string(), json!(run.stderr_sha256));
                object.insert("stderrTail".to_string(), json!(run.stderr_tail));
                object.insert("stdoutSha256".to_string(), json!(run.stdout_sha256));
                object.insert("stdoutTail".to_string(), json!(run.stdout_tail));
            }
            let mut extra = json!({
                "bubblewrap": crate::linux_execution::BUBBLEWRAP_VERSION,
                "toolchain": run.toolchain_identity,
            });
            if let Some(object) = extra.as_object_mut() {
                if let Some(binds) = &run.etc_binds {
                    object.insert("etcBinds".to_string(), json!(binds));
                }
                if let Some(path) = &run.linker_missing {
                    object.insert("linkerMissing".to_string(), json!(path));
                }
                if run.etc_binds.is_some() {
                    object.insert(
                        "cpuMax".to_string(),
                        json!(crate::linux_execution::VERIFIER_CPU_MAX),
                    );
                    object.insert(
                        "memoryMax".to_string(),
                        json!(crate::linux_execution::VERIFIER_MEMORY_MAX),
                    );
                    object.insert(
                        "pidsMax".to_string(),
                        json!(crate::linux_execution::VERIFIER_PIDS_MAX),
                    );
                    object.insert(
                        "cpuBackstopSeconds".to_string(),
                        json!(run.cpu_backstop_seconds),
                    );
                }
            }
            provenance = Some(extra);
        }
        let verification = NewVerification {
            outcome,
            content_digest: mission.content_digest.clone(),
            evidence_body: report.violations.join("\n"),
            completeness,
            requirements: Vec::new(),
            collector: VerificationCollector::HostVerifier,
            host_fields: Some(fields),
            provenance_extra: provenance,
        };
        match decision {
            VerifierDecision::Fail => {
                self.store
                    .record_verification(&mission.id, &mission.attempt.id, &verification)?;
            }
            VerifierDecision::Incomplete => {
                // The uncertainty edge invalidates prior evidence. Record the
                // incomplete row after that, so this run stays the latest fact.
                self.admit_checked(
                    AdmitRequest {
                        command_id: None,
                        mission_id: mission.id.clone(),
                        attempt_id: Some(mission.attempt.id.clone()),
                        expected_revision: mission.revision,
                        actor: "switchyard-host-verifier".into(),
                        origin: CommandOrigin::HostSupervisor,
                        body: CommandBody::DetectUncertainty {
                            reason: AttentionReason::VerificationIncomplete,
                            content_digest: None,
                        },
                    },
                    None,
                    true,
                )?;
                self.store
                    .record_verification(&mission.id, &mission.attempt.id, &verification)?;
            }
            VerifierDecision::Pass => {
                self.admit_host_verifier(mission, CommandBody::CompletePass, &verification)?;
            }
        }
        Ok((self.snapshot(&mission.id)?, label.to_string()))
    }

    fn admit_host_verifier(
        &mut self,
        mission: &MissionRecord,
        body: CommandBody,
        verification: &NewVerification,
    ) -> Result<AdmitResult> {
        self.admit_checked(
            AdmitRequest {
                command_id: None,
                mission_id: mission.id.clone(),
                attempt_id: Some(mission.attempt.id.clone()),
                expected_revision: mission.revision,
                actor: "switchyard-host-verifier".into(),
                origin: CommandOrigin::HostSupervisor,
                body,
            },
            Some(verification),
            true,
        )
    }

    /// Owned worktree, ready and reconciled for this owner.
    ///
    /// Reconciles execution first. An unresolved Linux row is `execution_blocked`
    /// and the worktree is not touched. This check does not deliver a stop or
    /// terminate a writer. Way out: dispatch (delivers the admitted stop) or
    /// `mission recover` once effects settle.
    /// Missing or uncertain is `workspace_uncertain`; `mission recover` is the way out.
    fn ready_workspace(&mut self, mission_id: &str) -> Result<crate::WorkspaceView> {
        self.refuse_blocked_execution(mission_id)?;
        match self.recover_workspace(mission_id)? {
            Some(view)
                if view.state == "ready" && view.verified_generation == Some(self.generation()) =>
            {
                Ok(view)
            }
            Some(view) => Err(Error::WorkspaceUncertain {
                workspace_id: view.id,
                detail: "owned workspace is not ready for this owner; mission recover".into(),
            }),
            None => Err(Error::WorkspaceUncertain {
                workspace_id: mission_id.to_string(),
                detail: "owned workspace is missing; mission recover".into(),
            }),
        }
    }

    /// Precondition only. Does not deliver a pending stop or terminate a writer.
    fn refuse_blocked_execution(&mut self, mission_id: &str) -> Result<()> {
        self.reconcile_execution(mission_id)?;
        if self.store.linux_execution_blocked(mission_id)? {
            return Err(Error::ExecutionBlocked {
                mission_id: mission_id.to_string(),
                detail: "unresolved linux execution effects; dispatch (delivers the admitted stop) or mission recover once effects settle"
                    .into(),
            });
        }
        Ok(())
    }

    pub fn record_operation(
        &mut self,
        mission_id: &str,
        operation_id: &str,
        payload: &Value,
        state: OperationState,
    ) -> Result<()> {
        let mission = self.store.load_mission(mission_id)?;
        let hash = payload_hash(payload)?;
        let outcome = serde_json::to_string(payload).map_err(Error::storage)?;
        self.store.record_operation(
            mission_id,
            &mission.attempt.id,
            operation_id,
            &hash,
            state,
            Some(&outcome),
        )
    }

    pub fn settle_operation(&mut self, operation_id: &str, payload_hash: &str) -> Result<()> {
        self.store.settle_operation(operation_id, payload_hash)
    }

    pub fn accept_runtime_binding(&self, binding: &RuntimeBinding, mission_id: &str) -> Result<()> {
        let mission = self.store.load_mission(mission_id)?;
        let stored = self.store.generation()?;
        if binding.generation != stored || self.lock.generation != stored {
            let actual = if binding.generation != stored {
                binding.generation
            } else {
                self.lock.generation
            };
            return Err(Error::StaleGeneration {
                expected: stored,
                actual,
            });
        }
        if binding.mission_id != mission.id
            || binding.attempt_id != mission.attempt.id
            || binding.session_id != mission.attempt.session_id
        {
            return Err(Error::BindingMismatch {
                detail: "runtime binding does not match the active attempt".into(),
            });
        }
        Ok(())
    }

    pub fn snapshot(&self, mission_id: &str) -> Result<MissionSnapshot> {
        snapshot_from(
            &self.store,
            mission_id,
            self.lock.generation,
            Some(self.runtime.guidance().operator_resolution_hint),
        )
    }

    /// The only admission path for Rust supervisor facts. The allowlist is
    /// [`host_supervisor_fact`]; `admit_plan` repeats that check. `receipt`
    /// is the proof for the fact. It commits with the transition or not at
    /// all.
    fn admit_host_fact(
        &mut self,
        mission: &MissionRecord,
        body: CommandBody,
        receipt: Option<String>,
    ) -> Result<AdmitResult> {
        if !host_supervisor_fact(&body, self.runtime.authority().host_proves_settle) {
            return Err(Error::guard("unsupported Host-owned fact"));
        }
        self.admit_plan(
            AdmitRequest {
                command_id: None,
                mission_id: mission.id.clone(),
                attempt_id: Some(mission.attempt.id.clone()),
                expected_revision: mission.revision,
                actor: "rust-confined-supervisor".into(),
                origin: CommandOrigin::HostSupervisor,
                body,
            },
            None,
            true,
            false,
            receipt,
        )
    }

    fn admit_observation(
        &mut self,
        mission: &MissionRecord,
        body: CommandBody,
        actor: &str,
    ) -> Result<AdmitResult> {
        self.admit(AdmitRequest {
            command_id: None,
            mission_id: mission.id.clone(),
            attempt_id: Some(mission.attempt.id.clone()),
            expected_revision: mission.revision,
            actor: actor.to_string(),
            origin: CommandOrigin::RuntimeObservation,
            body,
        })
    }

    fn frozen_input_drifted(&self, mission: &MissionRecord) -> Result<bool> {
        let Some(stored) = &mission.attempt.frozen_inputs_json else {
            return Ok(false);
        };
        Ok(stored != &crate::freeze::frozen_canonical(mission)?)
    }

    /// Stored attempt digest versus the digest of `plan_body` and the freeze.
    ///
    /// Both absent means no plan yet. A freeze is required to recompute; a
    /// NULL freeze is `frozen_inputs_missing`, not this check.
    fn plan_digest_mismatched(&self, mission: &MissionRecord) -> Result<bool> {
        let Some(frozen) = mission.attempt.frozen_inputs_json.as_deref() else {
            return Ok(false);
        };
        match (mission.plan_body.as_deref(), mission.plan_digest.as_deref()) {
            (None, None) => Ok(false),
            (Some(body), Some(stored)) => {
                let current = crate::bound_plan_digest(body, &mission.attempt.id, frozen)?;
                Ok(stored != current)
            }
            _ => Ok(true),
        }
    }

    /// First refusal records `detect_uncertainty` and enters `needs_attention`.
    /// A later refusal returns [`Error::FrozenInputDrift`] and does not write.
    /// The freeze snapshot is left unchanged. Admission and `mission verify` share this.
    fn refuse_frozen_input_drift<T>(&mut self, mission: &MissionRecord) -> Result<T> {
        if mission.phase != Phase::NeedsAttention && !mission.phase.is_terminal() {
            self.record_frozen_input_drift(mission)?;
        }
        Err(Error::FrozenInputDrift)
    }

    /// Legal `detect_uncertainty` edge. The freeze snapshot is left unchanged.
    fn record_frozen_input_drift(&mut self, mission: &MissionRecord) -> Result<AdmitResult> {
        self.admit_checked(
            AdmitRequest {
                command_id: None,
                mission_id: mission.id.clone(),
                attempt_id: Some(mission.attempt.id.clone()),
                expected_revision: mission.revision,
                actor: "host".into(),
                origin: CommandOrigin::HostSupervisor,
                body: CommandBody::DetectUncertainty {
                    reason: AttentionReason::FrozenInputDrift,
                    content_digest: None,
                },
            },
            None,
            true,
        )
    }

    fn record_plan_digest_mismatch(&mut self, mission: &MissionRecord) -> Result<AdmitResult> {
        self.admit_checked(
            AdmitRequest {
                command_id: None,
                mission_id: mission.id.clone(),
                attempt_id: Some(mission.attempt.id.clone()),
                expected_revision: mission.revision,
                actor: "host".into(),
                origin: CommandOrigin::HostSupervisor,
                body: CommandBody::DetectUncertainty {
                    reason: AttentionReason::PlanDigestMismatch,
                    content_digest: None,
                },
            },
            None,
            true,
        )
    }

    fn uncertainty(
        &mut self,
        mission: &MissionRecord,
        reason: crate::domain::AttentionReason,
    ) -> Result<NotifyOutcome> {
        if mission.phase == Phase::NeedsAttention {
            return Ok(unchanged(mission));
        }
        if self.runtime.fact_profile().uncertainty_is_host_fact {
            return self
                .admit_host_fact(
                    mission,
                    CommandBody::DetectUncertainty {
                        reason,
                        content_digest: None,
                    },
                    None,
                )
                .map(NotifyOutcome::Transition);
        }
        self.admit_observation(
            mission,
            CommandBody::DetectUncertainty {
                reason,
                content_digest: None,
            },
            "runtime-observation",
        )
        .map(NotifyOutcome::Transition)
    }

    fn verification_pass(
        &mut self,
        mission: &MissionRecord,
        content_digest: String,
        evidence: String,
        requirements: Vec<String>,
        completeness: String,
    ) -> Result<NotifyOutcome> {
        if mission.phase.is_terminal() {
            return Err(Error::TerminalImmutable {
                phase: mission.phase.to_string(),
            });
        }
        refuse_executed_verifier(mission)?;
        if mission.phase == Phase::AwaitingReview && mission.content_digest == content_digest {
            return Ok(unchanged(mission));
        }
        if mission.phase != Phase::Verifying {
            return Err(Error::IllegalTransition {
                from: mission.phase.to_string(),
                command: "verification_pass".into(),
            });
        }
        let verification = verification_record(
            VerificationOutcome::Pass,
            &content_digest,
            &evidence,
            &requirements,
            &completeness,
        );
        self.admit_attached(
            AdmitRequest {
                command_id: None,
                mission_id: mission.id.clone(),
                attempt_id: Some(mission.attempt.id.clone()),
                expected_revision: mission.revision,
                actor: "runtime-observation".into(),
                origin: CommandOrigin::RuntimeObservation,
                body: CommandBody::CompletePass,
            },
            Some(&verification),
        )
        .map(NotifyOutcome::Transition)
    }

    fn terminal_observation(
        &mut self,
        mission: &MissionRecord,
        outcome: VerificationOutcome,
        detail: &str,
        reason: AttentionReason,
    ) -> Result<NotifyOutcome> {
        if mission.phase.is_terminal() {
            return Err(Error::TerminalImmutable {
                phase: mission.phase.to_string(),
            });
        }
        if mission.phase == Phase::NeedsAttention {
            return Ok(unchanged(mission));
        }
        let verification = verification_record(
            outcome,
            &mission.content_digest,
            detail,
            &[],
            Completeness::Incomplete.as_str(),
        );
        self.admit_attached(
            AdmitRequest {
                command_id: None,
                mission_id: mission.id.clone(),
                attempt_id: Some(mission.attempt.id.clone()),
                expected_revision: mission.revision,
                actor: "runtime-observation".into(),
                origin: CommandOrigin::RuntimeObservation,
                body: CommandBody::DetectUncertainty {
                    reason,
                    content_digest: None,
                },
            },
            Some(&verification),
        )
        .map(NotifyOutcome::Transition)
    }

    fn continuation_command(
        &self,
        mission: &MissionRecord,
        request: &AdmitRequest,
        next: Phase,
    ) -> Result<Option<NewCommand>> {
        let resumes = matches!(
            request.body,
            CommandBody::Resume { .. } | CommandBody::ExplicitRecovery { .. }
        );
        if !resumes || !matches!(next, Phase::Planning | Phase::Implementing) {
            return Ok(None);
        }
        if next == Phase::Planning
            && crate::freeze::planning_plan_source(mission)? == crate::freeze::PlanSource::Operator
        {
            // Planning has no runtime submission to resume. Do not enqueue one.
            return Ok(None);
        }
        let commands = self.store.list_commands(&mission.id)?;
        if resumable_work_for(&commands, next) {
            return Ok(None);
        }
        let activity = if next == Phase::Planning {
            "planning"
        } else if mission.attempt.repair_count > 0 {
            "repair"
        } else {
            "implementing"
        };
        let body = CommandBody::Continue {
            activity: activity.to_string(),
        };
        let attempt_id = mission.attempt.id.clone();
        let command_id = crate::domain::new_id("c");
        let payload = body.payload(&mission.id, &attempt_id);
        let canonical = canonicalize(&payload)?;
        let hash = payload_hash(&payload)?;
        Ok(Some(NewCommand {
            id: command_id.clone(),
            mission_id: mission.id.clone(),
            attempt_id: attempt_id.clone(),
            kind: CommandKind::Continue,
            payload_canonical: canonical,
            payload_hash: hash,
            expected_revision: request.expected_revision.saturating_add(1),
            resulting_revision: request.expected_revision.saturating_add(1),
            state: CommandState::Pending,
            request_id: format!("{attempt_id}:{command_id}"),
            origin: CommandOrigin::Operator,
            actor: request.actor.clone(),
            rationale: format!("continue {activity}"),
            decision_digest: None,
            supervisor_receipt: None,
        }))
    }

    fn record_verification_row(
        &mut self,
        mission: &MissionRecord,
        outcome: VerificationOutcome,
        content_digest: &str,
        evidence: &str,
        requirements: &[String],
        completeness: &str,
    ) -> Result<()> {
        let completeness = completeness
            .parse::<Completeness>()
            .unwrap_or(Completeness::Incomplete);
        self.store.record_verification(
            &mission.id,
            &mission.attempt.id,
            &NewVerification {
                outcome,
                content_digest: content_digest.to_string(),
                evidence_body: evidence.to_string(),
                completeness,
                requirements: requirements.to_vec(),
                collector: VerificationCollector::RuntimeObservation,
                host_fields: None,
                provenance_extra: None,
            },
        )?;
        Ok(())
    }

    fn publication_observed(
        &mut self,
        mission: &MissionRecord,
        proof: PublicationProof,
    ) -> Result<NotifyOutcome> {
        let Some(delivery) = self.store.load_delivery(&mission.id)? else {
            return Err(Error::guard(
                "publication observation has no delivery intent",
            ));
        };
        let matches = proof.matches_digest(&delivery.approved_digest);
        if matches {
            let hash = publication_payload_hash(&proof)?;
            let accept_id = publication_operation_id(&delivery.id)?;
            self.store.record_operation(
                &mission.id,
                &mission.attempt.id,
                &accept_id,
                &hash,
                OperationState::Completed,
                Some(
                    &serde_json::to_string(&crate::delivery::publication_payload(&proof))
                        .map_err(Error::storage)?,
                ),
            )?;
            let current = self.store.load_mission(&mission.id)?;
            if current.phase == Phase::Published {
                return Ok(unchanged(&current));
            }
            let body = if current.phase == Phase::Cancelling {
                CommandBody::DiscoverPublicationCompleted {
                    content_digest: proof.content_digest,
                    commit_sha: proof.commit_sha,
                    tree_sha: proof.tree_sha,
                    pr_id: proof.pr_id,
                }
            } else if current.phase == Phase::Publishing {
                CommandBody::ReconcileDeliveryComplete {
                    content_digest: proof.content_digest,
                    commit_sha: proof.commit_sha,
                    tree_sha: proof.tree_sha,
                    pr_id: proof.pr_id,
                }
            } else {
                return Ok(NotifyOutcome::Recorded {
                    phase: current.phase,
                    revision: current.revision,
                });
            };
            return self
                .admit_observation(&current, body, "runtime-observation")
                .map(NotifyOutcome::Transition);
        }
        let observation_id = operation_id(
            &mission.attempt.id,
            &mission.attempt.session_id,
            &delivery.id,
            "publication:observe:v1",
        )?;
        let payload = crate::delivery::publication_payload(&proof);
        let hash = payload_hash(&payload)?;
        match self.store.record_operation(
            &mission.id,
            &mission.attempt.id,
            &observation_id,
            &hash,
            OperationState::Uncertain,
            Some(&serde_json::to_string(&payload).map_err(Error::storage)?),
        ) {
            Ok(()) => {}
            Err(Error::OperationConflict { .. }) => {
                let current = self.store.load_mission(&mission.id)?;
                if current.phase == Phase::NeedsAttention {
                    return Ok(unchanged(&current));
                }
            }
            Err(error) => return Err(error),
        }
        let current = self.store.load_mission(&mission.id)?;
        if current.phase == Phase::Publishing || current.phase == Phase::Cancelling {
            return self.uncertainty(&current, crate::domain::AttentionReason::ExecutionUncertain);
        }
        Ok(NotifyOutcome::Recorded {
            phase: current.phase,
            revision: current.revision,
        })
    }

    /// What holds `confirm_cancelled` back. Every unresolved effect does,
    /// with one exception: a quarantined Linux effect whose own cgroup the
    /// stop path of this process has just proved empty. Nothing of that
    /// effect is running, which is what a cancellation needs. Its outcome
    /// is still unknown, so the row stays `uncertain` and gets no receipt.
    /// Pause, resume, verification, and recovery read `ops_blocked` and stay
    /// blocked by it.
    pub(crate) fn cancel_blocked(&self, mission_id: &str) -> Result<bool> {
        if self.store.generic_ops_blocked(mission_id)?
            || self.store.simulated_execution_blocked(mission_id)?
        {
            return Ok(true);
        }
        if self.cancel_quiescent.is_empty() {
            return self.store.linux_execution_blocked(mission_id);
        }
        Ok(self.store.linux_views(mission_id)?.iter().any(|view| {
            !view.superseded
                && matches!(
                    view.state.as_str(),
                    "prepared" | "entered" | "running" | "uncertain"
                )
                && !(view.state == "uncertain"
                    && self.cancel_quiescent.contains(&view.operation_id))
        }))
    }

    fn facts(&self, mission: &MissionRecord) -> Result<Facts> {
        let delivery = self.store.load_delivery(&mission.id)?;
        let publication_receipt = if let Some(delivery) = &delivery {
            self.store
                .publication_receipt(&delivery.id)?
                .filter(|proof| proof.matches_digest(&delivery.approved_digest))
        } else {
            None
        };
        let commands = self.store.list_commands(&mission.id)?;
        Ok(Facts {
            ops_blocked: self.store.ops_blocked(&mission.id)?,
            cancel_blocked: self.cancel_blocked(&mission.id)?,
            verification: self.store.latest_verification(&mission.id)?,
            delivery,
            publication_receipt,
            pending_pause: commands.iter().any(|command| {
                command.state == CommandState::Pending && command.kind == CommandKind::Pause
            }),
            pending_cancel: commands.iter().any(|command| {
                command.state == CommandState::Pending && command.kind == CommandKind::Cancel
            }),
            acknowledged_pause: commands.iter().any(|command| {
                command.state == CommandState::Acknowledged && command.kind == CommandKind::Pause
            }),
            acknowledged_cancel: commands.iter().any(|command| {
                command.state == CommandState::Acknowledged && command.kind == CommandKind::Cancel
            }),
            admitted_runtime_work: commands.iter().any(|command| {
                command.state == CommandState::Acknowledged && is_runtime_work(command.kind)
            }),
            plan_approved: self.store.plan_approved(&mission.id, &mission.attempt.id)?,
            owner_generation: self.store.bound_owner_generation(),
        })
    }

    #[cfg(test)]
    pub(crate) fn revise_attempt_inputs(
        &mut self,
        mission_id: &str,
        patch: &crate::persistence::AttemptInputPatch,
    ) -> Result<()> {
        self.store.revise_attempt_inputs(mission_id, patch)
    }

    #[cfg(test)]
    pub(crate) fn decisions(
        &self,
        mission_id: &str,
    ) -> Result<Vec<crate::persistence::StoredDecision>> {
        self.store.list_decisions(mission_id)
    }

    #[cfg(test)]
    pub(crate) fn tamper_attempt_base_sha(
        &mut self,
        mission_id: &str,
        base_sha: &str,
    ) -> Result<()> {
        self.store.tamper_attempt_base_sha(mission_id, base_sha)
    }

    fn binding(&self, mission: &MissionRecord) -> RuntimeBinding {
        RuntimeBinding {
            mission_id: mission.id.clone(),
            attempt_id: mission.attempt.id.clone(),
            session_id: mission.attempt.session_id.clone(),
            generation: self.lock.generation,
        }
    }
}

/// Plan-file refusals. Each one returns before admission.
///
/// Read errors (missing, unreadable, not a regular file) share one way out.
/// Size is checked before UTF-8 because the read is capped at one byte over
/// the limit, so a truncated buffer is not a character-encoding result.
fn read_plan_file(path: &Path) -> Result<String> {
    let limit = crate::linux_execution::MAX_FILE_BYTES.saturating_add(1);
    let bytes = crate::regular_file::read_regular_nofollow(path, limit).map_err(|error| {
        error.with_context(
            "plan file is missing, unreadable, or not a regular file; fix the path and rerun",
        )
    })?;
    if bytes.len() > crate::linux_execution::MAX_FILE_BYTES {
        return Err(Error::guard(
            "plan file exceeds 64 KiB; shorten the plan and rerun",
        ));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| Error::guard("plan file is not UTF-8; re-encode and rerun"))?;
    if text.trim().is_empty() {
        return Err(Error::guard(
            "plan file is empty or whitespace; write the plan and rerun",
        ));
    }
    Ok(text)
}

struct ResolvedSuccessor {
    objective: String,
    acceptance: String,
    max_repairs: u32,
    max_plan_revisions: u32,
    verifier_json: String,
    decision_rationale: String,
}

fn require_override(value: &str, label: &str) -> Result<()> {
    if value.trim().is_empty() {
        Err(Error::guard(format!("{label} is required")))
    } else {
        Ok(())
    }
}

fn canonical_verifier(raw: &str) -> Result<String> {
    let value = crate::freeze::parse_object(raw, "verifier definition")?;
    let canonical = canonicalize(&value)?;
    if crate::persistence::supported_verifier_documents()
        .iter()
        .any(|allowed| *allowed == canonical)
    {
        return Ok(canonical);
    }
    Err(Error::VerifierNotSupported {
        supported: supported_verifier_ids(),
    })
}

fn supported_verifier_ids() -> String {
    crate::persistence::supported_verifier_documents()
        .iter()
        .filter_map(|document| {
            serde_json::from_str::<Value>(document)
                .ok()
                .and_then(|value| value.get("id").and_then(Value::as_str).map(str::to_string))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn resolve_successor(
    source: &MissionRecord,
    actor: &str,
    changes: &SuccessorChanges,
) -> Result<ResolvedSuccessor> {
    let objective = match &changes.objective {
        Some(value) => {
            require_override(value, "objective")?;
            value.clone()
        }
        None => source.objective.clone(),
    };
    let acceptance = match &changes.acceptance {
        Some(value) => {
            require_override(value, "acceptance criteria")?;
            value.clone()
        }
        None => source.acceptance_criteria.clone(),
    };
    let max_repairs = changes.max_repairs.unwrap_or(source.attempt.max_repairs);
    let max_plan_revisions = changes
        .max_plan_revisions
        .unwrap_or(source.attempt.max_plan_revisions);
    let verifier_json = match &changes.verifier_json {
        Some(raw) => canonical_verifier(raw)?,
        None => source.attempt.verifier_json.clone(),
    };
    // Alphabetical names. Canonical JSON does not sort array elements.
    let mut overridden = Vec::new();
    if changes.acceptance.is_some() {
        overridden.push("acceptanceCriteria");
    }
    if changes.max_plan_revisions.is_some() {
        overridden.push("maxPlanRevisions");
    }
    if changes.max_repairs.is_some() {
        overridden.push("maxRepairs");
    }
    if changes.objective.is_some() {
        overridden.push("objective");
    }
    if changes.plan_source.is_some() {
        overridden.push("planSource");
    }
    if changes.verifier_json.is_some() {
        overridden.push("verifier");
    }
    let decision_rationale = canonicalize(&json!({
        "actor": actor,
        "overridden": overridden,
        "sourceAttemptId": source.attempt.id,
        "sourceMissionId": source.id,
    }))?;
    Ok(ResolvedSuccessor {
        objective,
        acceptance,
        max_repairs,
        max_plan_revisions,
        verifier_json,
        decision_rationale,
    })
}

fn snapshot_from(
    store: &Store,
    mission_id: &str,
    generation: u64,
    operator_resolution_hint: Option<bool>,
) -> Result<MissionSnapshot> {
    let mission = store.load_mission(mission_id)?;
    let workspace = store
        .load_workspace(&mission.attempt.id)?
        .map(|workspace| workspace.view);
    let commands = store.list_commands(mission_id)?;
    let views: Vec<CommandView> = commands.into_iter().map(command_view).collect();
    let pending = views
        .iter()
        .filter(|command| command.state == CommandState::Pending.as_str())
        .cloned()
        .collect();
    let delivery = store
        .load_delivery(mission_id)?
        .map(|delivery| DeliveryView {
            id: delivery.id,
            mission_id: delivery.mission_id,
            attempt_id: delivery.attempt_id,
            target_branch: delivery.target_branch,
            base_branch: delivery.base_branch,
            approved_digest: delivery.approved_digest,
            commit_sha: delivery.commit_sha,
            tree_sha: delivery.tree_sha,
            pr_identity: delivery.pr_identity,
            publication_state: delivery.publication_state,
        });
    let pi_host = store.pi_host_view(&mission.attempt.id)?;
    let operator_resolution_hint = operator_resolution_hint.unwrap_or_else(|| {
        RuntimeAdapter::guidance_for_recorded_name(&mission.attempt.runtime_adapter)
            .operator_resolution_hint
    });
    Ok(MissionSnapshot {
        mission_id: mission.id,
        revision: mission.revision,
        phase: mission.phase,
        objective: mission.objective,
        attempt_id: mission.attempt.id,
        task_id: mission.task_id,
        session_id: mission.attempt.session_id,
        base_sha: mission.attempt.base_sha,
        repair_count: mission.attempt.repair_count,
        max_repairs: mission.attempt.max_repairs,
        plan_revision_count: mission.attempt.plan_revision_count,
        max_plan_revisions: mission.attempt.max_plan_revisions,
        content_digest: mission.content_digest,
        plan_digest: mission.plan_digest,
        plan_body: mission.plan_body,
        reviewed_digest: mission.reviewed_digest,
        resume_target: mission.resume_target,
        prior_phase: mission.prior_phase,
        attention_reason: mission
            .attention_reason
            .map(|reason| reason.as_str().to_string()),
        permitted_recovery_target: mission.permitted_recovery_target,
        reconcile_only: mission.reconcile_only,
        recorded_owner_generation: generation,
        pending_commands: pending,
        commands: views,
        successor_of_mission_id: mission.successor_of_mission_id,
        head_sha: mission.repo.head_sha,
        pi_host,
        runtime_adapter: mission.attempt.runtime_adapter,
        verifier_json: mission.attempt.verifier_json,
        delivery,
        workspace,
        execution_effects: store.execution_views(mission_id)?,
        execution_resolutions: store.execution_resolutions(mission_id)?,
        linux_execution_effects: store.linux_views(mission_id)?,
        linux_execution_resolutions: store.linux_resolutions(mission_id)?,
        execution_supersessions: store.execution_supersessions(mission_id)?,
        execution_blocked: store.ops_blocked(mission_id)?,
        quarantined: store.list_quarantine(mission_id)?,
        inputs_frozen: mission.attempt.frozen_inputs_json.is_some(),
        frozen_inputs_json: mission.attempt.frozen_inputs_json,
        attempt_owner_generation: mission.attempt.owner_generation,
        operator_resolution_hint,
    })
}

fn command_view(command: crate::domain::CommandRecord) -> CommandView {
    let receipt_id = command.runtime_receipt_json.as_deref().and_then(|text| {
        serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .and_then(|value| {
                value
                    .get("receiptId")
                    .and_then(|id| id.as_str())
                    .map(str::to_string)
            })
    });
    CommandView {
        id: command.id,
        kind: command.kind.as_str().to_string(),
        state: command.state.as_str().to_string(),
        payload_hash: command.payload_hash,
        request_id: command.request_id,
        expected_revision: command.expected_revision,
        resulting_revision: command.resulting_revision,
        attempt_id: command.attempt_id,
        origin: command.origin.as_str().to_string(),
        receipt_id,
    }
}

fn command_json(command: &CommandView) -> Value {
    json!({
        "id": command.id,
        "kind": command.kind,
        "state": command.state,
        "payloadHash": command.payload_hash,
        "requestId": command.request_id,
        "expectedRevision": command.expected_revision,
        "resultingRevision": command.resulting_revision,
        "attemptId": command.attempt_id,
        "origin": command.origin,
        "receiptId": command.receipt_id,
    })
}

struct CommandDraft {
    command_id: String,
    canonical: String,
    hash: String,
    resulting_revision: u64,
    state: CommandState,
}

fn new_command(
    request: &AdmitRequest,
    mission: &MissionRecord,
    attempt_id: &str,
    draft: CommandDraft,
) -> NewCommand {
    NewCommand {
        id: draft.command_id.clone(),
        mission_id: mission.id.clone(),
        attempt_id: attempt_id.to_string(),
        kind: request.body.kind(),
        payload_canonical: draft.canonical,
        payload_hash: draft.hash,
        expected_revision: request.expected_revision,
        resulting_revision: draft.resulting_revision,
        state: draft.state,
        request_id: format!("{attempt_id}:{}", draft.command_id),
        origin: request.origin,
        actor: request.actor.clone(),
        rationale: rationale(&request.body),
        decision_digest: None,
        supervisor_receipt: None,
    }
}

fn result_of(command: &NewCommand, phase: Phase, idempotent: bool) -> AdmitResult {
    AdmitResult {
        command_id: command.id.clone(),
        request_id: command.request_id.clone(),
        payload_hash: command.payload_hash.clone(),
        state: command.state,
        revision: command.resulting_revision,
        phase,
        attempt_id: command.attempt_id.clone(),
        mission_id: command.mission_id.clone(),
        idempotent,
    }
}

fn initial_state(request: &AdmitRequest) -> CommandState {
    // Supervisor proofs are ledger facts, not commands to deliver again.
    if matches!(
        request.origin,
        CommandOrigin::RuntimeObservation | CommandOrigin::HostSupervisor
    ) || !request.body.kind().is_runtime_bound()
    {
        CommandState::Reconciled
    } else {
        CommandState::Pending
    }
}

fn is_runtime_observation(kind: CommandKind) -> bool {
    matches!(
        kind,
        CommandKind::PlanCompleted
            | CommandKind::CompletePass
            | CommandKind::ReconcileDeliveryComplete
            | CommandKind::DiscoverPublicationCompleted
    )
}

fn suppress_pending(phase: Phase, kind: CommandKind, admitted_runtime_work: bool) -> bool {
    if matches!(kind, CommandKind::Pause | CommandKind::Cancel) && admitted_runtime_work {
        return false;
    }
    let closed = phase.is_terminal()
        || matches!(
            phase,
            Phase::Pausing | Phase::Paused | Phase::Cancelling | Phase::NeedsAttention
        );
    if !closed {
        return false;
    }
    let stop_still_required = (kind == CommandKind::Pause && phase == Phase::Pausing)
        || (kind == CommandKind::Cancel && phase == Phase::Cancelling);
    !stop_still_required
}

fn is_runtime_work(kind: CommandKind) -> bool {
    kind.is_runtime_bound() && !matches!(kind, CommandKind::Pause | CommandKind::Cancel)
}

/// A repair dispatched after the bridge generation has settled.
///
/// These commands stay pending. Confined dispatch returns
/// [`Error::RepairAfterSettle`] instead of superseding them.
#[cfg_attr(
    not(all(
        feature = "pi-contract",
        feature = "linux-execution",
        target_os = "linux"
    )),
    allow(dead_code)
)]
pub(crate) fn is_post_settle_repair(kind: CommandKind) -> bool {
    matches!(
        kind,
        CommandKind::AuthorizeBoundedRepair | CommandKind::RequestChanges
    )
}

/// Used only after an inspect found no Pi receipt. It does not claim that
/// Pi had not accepted the command when the inspect itself failed.
pub const OPERATOR_STOP_NO_RECEIPT: &str = "no Pi receipt was present before the operator stop";

/// Plan foreground wait. A failed or unanswered run ends immediately.
/// `None` means keep waiting. This does not wait out the bridge wall.
pub fn plan_wait_outcome(
    s3_acceptance: bool,
    idle: bool,
    pending_work: bool,
    composed: bool,
    failed_or_unanswered: bool,
) -> Option<&'static str> {
    if failed_or_unanswered {
        return Some("failed");
    }
    if foreground_run_complete(s3_acceptance, idle, pending_work, composed, false) {
        return Some("complete");
    }
    None
}

/// [`plan_wait_outcome`] for the wait that follows an `approve_plan`.
///
/// `approval_state` is the ledger state of that approval. An approval Pi
/// refused is `rejected`, as in [`repair_wait_outcome`]: the request was
/// sent and Pi refused it, so no run started and none will end. The runtime
/// is idle and nothing is pending, which is also what a finished run looks
/// like, so without the state the wait would report `complete`. Every other
/// state leaves the outcome to [`plan_wait_outcome`].
pub fn approval_wait_outcome(
    approval_state: Option<&str>,
    s3_acceptance: bool,
    idle: bool,
    pending_work: bool,
    composed: bool,
    failed_or_unanswered: bool,
) -> Option<&'static str> {
    if approval_state == Some("rejected") {
        return Some("rejected");
    }
    plan_wait_outcome(
        s3_acceptance,
        idle,
        pending_work,
        composed,
        failed_or_unanswered,
    )
}

/// Product mode completes when the runtime is idle and nothing is pending.
/// The composed `s3-acceptance` replay still waits for its three effects.
pub fn foreground_run_complete(
    s3_acceptance: bool,
    idle: bool,
    pending_work: bool,
    composed: bool,
    failed_or_unanswered: bool,
) -> bool {
    idle && !pending_work && !failed_or_unanswered && (!s3_acceptance || composed)
}

/// The one fact an operator stop refuses at its admission boundary: the
/// `request_verification` the confined settle admits as the host. Every
/// other command, the cancel that follows the stop included, is admitted
/// while the stop is set.
fn operator_stop_refuses(host_fact: bool, body: &CommandBody, stop_requested: bool) -> bool {
    stop_requested
        && host_fact
        && matches!(body, CommandBody::RequestVerification { quiescent: true })
}

/// Foreground repair wait. `None` means keep waiting.
///
/// A pending repair is not treated as settled. A superseded repair is not
/// reported as complete. A delivered repair whose run ended in a failure or
/// went unanswered is `failed`, as in the plan wait: waiting longer would
/// only run the frozen walls out. A repair Pi refused is `rejected`: the
/// request was sent and Pi refused it, so no run started and none will end,
/// and the wait would otherwise last until a frozen wall ran out.
pub fn repair_wait_outcome(
    idle: bool,
    repair_state: Option<&str>,
    failed_or_unanswered: bool,
) -> Option<&'static str> {
    match repair_state {
        Some("pending") => None,
        Some("rejected") => Some("rejected"),
        Some("superseded") => Some("repair_after_settle"),
        Some("acknowledged" | "reconciled") if idle && failed_or_unanswered => Some("failed"),
        Some("acknowledged" | "reconciled") if idle => Some("complete"),
        _ => None,
    }
}

/// The latest phase-entry command identifies the current planning/repair
/// activity. A delivered abort ends submissions before it; later pending
/// commands keep their original identity, including an admission whose reply
/// was lost. `list_commands` supplies durable insertion order.
fn resumable_work_for(commands: &[crate::domain::CommandRecord], phase: Phase) -> bool {
    let starts_activity = |kind| match phase {
        Phase::Planning => {
            matches!(
                kind,
                CommandKind::StartPlanning | CommandKind::RequestRevisedPlan
            )
        }
        Phase::Implementing => matches!(
            kind,
            CommandKind::ApprovePlan
                | CommandKind::RequestChanges
                | CommandKind::AuthorizeBoundedRepair
        ),
        _ => false,
    };
    let Some(start) = commands
        .iter()
        .rposition(|command| starts_activity(command.kind))
    else {
        return false;
    };
    for command in commands[start..].iter().rev() {
        if matches!(command.kind, CommandKind::Pause | CommandKind::Cancel)
            && command.state == CommandState::Acknowledged
        {
            return false;
        }
        if (starts_activity(command.kind) || command.kind == CommandKind::Continue)
            && matches!(
                command.state,
                CommandState::Pending | CommandState::Acknowledged
            )
        {
            return true;
        }
    }
    false
}

fn verification_record(
    outcome: VerificationOutcome,
    content_digest: &str,
    evidence: &str,
    requirements: &[String],
    completeness: &str,
) -> NewVerification {
    let completeness = completeness
        .parse::<Completeness>()
        .unwrap_or(Completeness::Incomplete);
    NewVerification {
        outcome,
        content_digest: content_digest.to_string(),
        evidence_body: evidence.to_string(),
        completeness,
        requirements: requirements.to_vec(),
        collector: VerificationCollector::RuntimeObservation,
        host_fields: None,
        provenance_extra: None,
    }
}

fn refuse_executed_verifier(mission: &MissionRecord) -> Result<()> {
    let doc = crate::freeze::parse_object(&mission.attempt.verifier_json, "verifier definition")?;
    if doc.get("executes").and_then(Value::as_bool) == Some(true) {
        return Err(Error::VerificationNotHostRun);
    }
    Ok(())
}

/// Unreachable from `mission verify` in #199a. Collector and digest must both match.
fn host_verifier_pass(
    body: &CommandBody,
    verification: Option<&NewVerification>,
    content_digest: &str,
) -> bool {
    matches!(body, CommandBody::CompletePass)
        && verification.is_some_and(|fact| {
            fact.collector == VerificationCollector::HostVerifier
                && fact.outcome == VerificationOutcome::Pass
                && fact.completeness == Completeness::Complete
                && fact.content_digest == content_digest
        })
}

/// Supervisor facts the Host may record. Runtime observations and operator
/// commands never use this list.
///
/// `RequestVerification{quiescent:true}` is the one extra body, and only when
/// `host_proves_settle` is set. `quiescent:false` stays off the list.
fn host_supervisor_fact(body: &CommandBody, host_proves_settle: bool) -> bool {
    match body {
        CommandBody::DetectUncertainty { .. }
        | CommandBody::ConfirmStopped
        | CommandBody::ConfirmCancelled => true,
        CommandBody::RequestVerification { quiescent: true } => host_proves_settle,
        _ => false,
    }
}

/// Put a popped observation back. The apply or quarantine error stays
/// primary. A requeue failure is context on that error, not a replacement.
fn restore_observation(
    runtime: &mut RuntimeAdapter,
    note: RuntimeNotification,
    original: Error,
) -> Error {
    match runtime.requeue_observation(note) {
        Ok(()) => original,
        Err(requeue) => original.with_context(requeue.to_string()),
    }
}

fn require_active_attempt(mission: &MissionRecord, request: &AdmitRequest) -> Result<String> {
    let attempt_id = request
        .attempt_id
        .clone()
        .unwrap_or_else(|| mission.attempt.id.clone());
    if attempt_id != mission.attempt.id {
        return Err(Error::BindingMismatch {
            detail: "attempt does not match the mission's active attempt".into(),
        });
    }
    Ok(attempt_id)
}

fn rejection_json(category: &str, adapter: &str) -> String {
    json!({
        "admission": "rejected",
        "category": category,
        "adapter": adapter,
        "credentials": "none",
    })
    .to_string()
}

fn receipt_json(receipt: &RuntimeReceipt, adapter: &str) -> String {
    json!({
        "receiptId": receipt.receipt_id,
        "requestId": receipt.request_id,
        "payloadHash": receipt.payload_hash,
        "adapter": adapter,
        "credentials": "none",
    })
    .to_string()
}

fn unchanged(mission: &MissionRecord) -> NotifyOutcome {
    NotifyOutcome::Unchanged {
        phase: mission.phase,
        revision: mission.revision,
    }
}

fn host_plan_refusal(command: &crate::domain::CommandRecord) -> Option<Error> {
    if command.state != CommandState::Rejected {
        return None;
    }
    let receipt = command.runtime_receipt_json.as_deref()?;
    let value: Value = serde_json::from_str(receipt).ok()?;
    match value.get("reason").and_then(Value::as_str) {
        Some("frozen_inputs_missing") => Some(Error::FrozenInputsMissing),
        _ => None,
    }
}

fn rationale(body: &CommandBody) -> String {
    match body {
        CommandBody::RequestRevisedPlan { feedback }
        | CommandBody::RequestChanges { feedback, .. } => feedback.clone(),
        CommandBody::AuthorizeBoundedRepair { rationale }
        | CommandBody::Reject { rationale }
        | CommandBody::ApproveReview { rationale, .. } => rationale.clone(),
        CommandBody::Steer { content } => content.clone(),
        CommandBody::Continue { activity } => format!("continue {activity}"),
        CommandBody::DetectUncertainty { reason, .. } => reason.as_str().to_string(),
        other => other.kind().as_str().to_string(),
    }
}

#[cfg(test)]
mod create_acceptance_tests {
    use super::{CreateMission, Host};

    #[test]
    fn whitespace_only_acceptance_is_guard_failed_and_creates_no_mission() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = Host::open(&dir.path().join("mission.sqlite")).unwrap();
        let error = host
            .create_mission(CreateMission {
                repo: dir.path().join("missing-repo"),
                issue_number: 201,
                issue_title: String::new(),
                objective: "keep the contract".into(),
                acceptance: " \t\n ".into(),
                actor: "operator".into(),
                max_repairs: 2,
                max_plan_revisions: 3,
            })
            .unwrap_err();
        assert_eq!(error.category(), "guard_failed");
        assert!(
            error
                .to_string()
                .contains("acceptance criteria is required"),
            "{error}"
        );
        assert!(host.store.list_mission_ids().unwrap().is_empty());
    }
}

#[cfg(test)]
mod host_fact_tests {
    use super::{Host, host_supervisor_fact, operator_stop_refuses};
    use crate::domain::{AttentionReason, CommandBody};

    /// The admission boundary reads the stop for one fact only. Every other
    /// admission goes through while the stop is set, the cancel included.
    #[test]
    fn an_operator_stop_refuses_only_the_settle_verification_fact() {
        let settle = CommandBody::RequestVerification { quiescent: true };
        assert!(operator_stop_refuses(true, &settle, true));
        assert!(!operator_stop_refuses(true, &settle, false));
        // The operator's own body is not the host fact.
        assert!(!operator_stop_refuses(false, &settle, true));
        assert!(!operator_stop_refuses(
            true,
            &CommandBody::RequestVerification { quiescent: false },
            true
        ));
        for fact in [
            CommandBody::ConfirmCancelled,
            CommandBody::ConfirmStopped,
            CommandBody::DetectUncertainty {
                reason: AttentionReason::ExecutionUncertain,
                content_digest: None,
            },
        ] {
            assert!(!operator_stop_refuses(true, &fact, true), "{fact:?}");
        }
        assert!(!operator_stop_refuses(false, &CommandBody::Cancel, true));
    }

    #[test]
    fn host_supervisor_facts_are_stop_uncertainty_and_a_proven_settle() {
        let stop = |body: &CommandBody| host_supervisor_fact(body, false);
        assert!(stop(&CommandBody::ConfirmStopped));
        assert!(stop(&CommandBody::ConfirmCancelled));
        assert!(stop(&CommandBody::DetectUncertainty {
            reason: AttentionReason::ExecutionUncertain,
            content_digest: None,
        }));
        assert!(host_supervisor_fact(
            &CommandBody::RequestVerification { quiescent: true },
            true
        ));
        assert!(!host_supervisor_fact(
            &CommandBody::RequestVerification { quiescent: true },
            false
        ));
        assert!(!host_supervisor_fact(
            &CommandBody::RequestVerification { quiescent: false },
            true
        ));
        assert!(!host_supervisor_fact(
            &CommandBody::RequestVerification { quiescent: false },
            false
        ));
        assert!(!host_supervisor_fact(&CommandBody::Pause, true));
        assert!(!host_supervisor_fact(&CommandBody::Cancel, true));
        assert!(!host_supervisor_fact(
            &CommandBody::Steer {
                content: "later".into(),
            },
            true
        ));
        assert!(!host_supervisor_fact(&CommandBody::CompletePass, true));
    }

    #[test]
    fn ledger_schema_stays_12() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("mission.sqlite");
        let _host = Host::open(&db).unwrap();
        let version: i64 = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 12);
    }

    #[test]
    fn host_verifier_pass_requires_collector_and_matching_digest() {
        use crate::domain::{Completeness, VerificationOutcome};
        use crate::verification::{NewVerification, VerificationCollector};
        let pass = |collector, digest: &str| NewVerification {
            outcome: VerificationOutcome::Pass,
            content_digest: digest.into(),
            evidence_body: String::new(),
            completeness: Completeness::Complete,
            requirements: Vec::new(),
            collector,
            host_fields: None,
            provenance_extra: None,
        };
        let host = pass(VerificationCollector::HostVerifier, "digest");
        assert!(super::host_verifier_pass(
            &CommandBody::CompletePass,
            Some(&host),
            "digest"
        ));
        assert!(!super::host_verifier_pass(
            &CommandBody::CompletePass,
            Some(&host),
            "other"
        ));
        let notify = pass(VerificationCollector::RuntimeObservation, "digest");
        assert!(!super::host_verifier_pass(
            &CommandBody::CompletePass,
            Some(&notify),
            "digest"
        ));
        assert!(!super::host_verifier_pass(
            &CommandBody::Pause,
            Some(&host),
            "digest"
        ));
    }
}

#[cfg(test)]
mod requeue_tests {
    use super::restore_observation;
    use crate::Error;
    use crate::execution::{FakeRuntime, RuntimeAdapter, RuntimeNotification};

    #[test]
    fn successful_requeue_returns_the_original_error_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let mut runtime =
            RuntimeAdapter::Fake(FakeRuntime::open(&dir.path().join("fake-runtime.json")).unwrap());
        let restored = restore_observation(
            &mut runtime,
            RuntimeNotification::Idle,
            Error::storage("notification apply lost the disk"),
        );
        assert_eq!(restored.category(), "storage_failed");
        assert!(restored.is_transient(), "{restored}");
        assert_eq!(
            restored.to_string(),
            Error::storage("notification apply lost the disk").to_string()
        );
        assert_eq!(
            runtime.pop_observation().unwrap(),
            Some(RuntimeNotification::Idle)
        );
    }
}

/// Pi's requeue already fails. That is the only current way to see a failed
/// restore without a test-only seam. Fake requeue always succeeds.
#[cfg(all(test, feature = "pi-contract"))]
mod requeue_failure_tests {
    use super::restore_observation;
    use crate::Error;
    use crate::execution::{RuntimeAdapter, RuntimeNotification};

    #[test]
    fn failed_requeue_keeps_the_original_error_primary() {
        let dir = tempfile::tempdir().unwrap();
        let node = std::env::current_exe().unwrap();
        let mut runtime = RuntimeAdapter::Pi(Box::new(
            crate::execution::PiRuntime::new(&dir.path().join("ledger.sqlite"), &node).unwrap(),
        ));
        let restored = restore_observation(
            &mut runtime,
            RuntimeNotification::Idle,
            Error::storage("notification apply lost the disk"),
        );
        assert_eq!(restored.category(), "storage_failed", "{restored}");
        assert!(restored.is_transient(), "{restored}");
        let text = restored.to_string();
        assert!(
            text.starts_with("storage failed: notification apply lost the disk"),
            "{text}"
        );
        assert!(
            text.contains("Pi probe has no observation queue to restore"),
            "{text}"
        );
    }
}

#[cfg(all(test, feature = "pi-contract"))]
#[path = "pi_host_tests.rs"]
mod pi_host_tests;
