//! Switchyard mission authority for the Rust-first S1 slice.
//!
//! This crate owns mission transitions, the application SQLite ledger, the
//! single-host owner lock, and a default fake agent runtime. The optional
//! `pi-contract` feature adds a credential-free Host/Pi outbox probe. It does not read model
//! credentials, write to GitHub, or resume legacy ADW state. Both optional
//! features together expose a non-default confined Pi session lifecycle;
//! the product runtime and full Host/Pi/Linux dispatch remain separate.

#![forbid(unsafe_code)]

mod budget;
mod canonical;
mod delivery;
mod domain;
mod error;
mod execution;
mod execution_env;
mod execution_resolution;
mod execution_supersession;
mod freeze;
mod linux_execution;
mod regular_file;
pub use execution_env::{
    ExecutionOperation, ExecutionReceipt, ExecutionRequest, ExecutionView, FAKE_WRITE_SCOPE,
};
pub use execution_resolution::{ExecutionResolutionDecision, ExecutionResolutionRequest};
pub use execution_supersession::ExecutionSupersessionRequest;
#[cfg(all(feature = "linux-execution", target_os = "linux"))]
pub use linux_execution::helper_main as linux_helper_main;
pub use linux_execution::{
    EDIT_SCOPE as LINUX_EDIT_SCOPE, EXEC_CANCEL_SCOPE as LINUX_EXEC_CANCEL_SCOPE,
    EXEC_START_SCOPE as LINUX_EXEC_START_SCOPE, EXEC_STATUS_SCOPE as LINUX_EXEC_STATUS_SCOPE,
    LIST_SCOPE as LINUX_LIST_SCOPE, LinuxExecutionConfig, LinuxExecutionOutcome,
    LinuxExecutionRequest, LinuxExecutionView, LinuxOperation, RANGE_SCOPE as LINUX_RANGE_SCOPE,
    READ_SCOPE as LINUX_READ_SCOPE, WRITE_SCOPE as LINUX_WRITE_SCOPE,
};
mod persistence;
mod policy;
mod service;
mod transitions;
mod verification;
mod verifier;
mod workspace;

pub use workspace::WorkspaceView;

pub use budget::{
    ATTEMPT_WALL_COUNTS_VERIFIER, ATTEMPT_WALL_SECONDS, BRIDGE_CPU_RLIMIT_GRACE_SECONDS,
    BRIDGE_CPU_SECONDS, BRIDGE_WALL_SECONDS, DEFAULT_MAX_PLAN_REVISIONS, DEFAULT_MAX_REPAIRS,
    EgressHistory, FrozenBudgets, LEGACY_BRIDGE_CPU_RLIMIT_SECONDS, MAX_MODEL_REQUESTS,
    MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES, attempt_wall_charge, bridge_cpu_rlimit_seconds,
    clear_operator_stop, model_connection_allowance, model_egress_exhausted, opens_without_work,
    operator_stop_requested, request_operator_stop,
};
pub use canonical::{canonicalize, payload_hash};
pub use delivery::{proof_matches, publication_operation_id};
pub use domain::{
    AttentionReason, CommandBody, CommandKind, CommandOrigin, CommandState, EffectProof,
    OperationState, Phase, PublicationProof, content_drift, permitted_recovery_target,
    validated_recovery_target,
};
pub use error::{Error, Result};
pub use execution::{
    FakeRuntime, RuntimeBinding, RuntimeNotification, inspect_repo, lock_path, operation_id,
    parse_notification,
};
#[cfg(feature = "pi-contract")]
pub use execution::{PiBridge, PiEffectOutcome};
pub use freeze::{PlanSource, bound_plan_digest, work_brief};
#[cfg(all(test, feature = "linux-execution", target_os = "linux"))]
pub(crate) use service::VerifierResultPlant;
pub use service::read_attempt_freeze;
pub use service::{
    AdmitRequest, AdmitResult, CommandView, CreateMission, DeliveryView, ExportReceipt, Host,
    MissionSnapshot, NotifyOutcome, OperatorWrite, SuccessorChanges, journal_path,
    write_export_exclusive,
};
pub use service::{
    OPERATOR_STOP_NO_RECEIPT, approval_wait_outcome, foreground_run_complete, plan_wait_outcome,
    repair_wait_outcome,
};

#[cfg(test)]
mod acceptance;

#[cfg(all(
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
pub use execution::confined_pi::{
    ConfinedPiConfig, ConfinedPiSession, ModelEndpoint, confined_pi_launcher_main,
};
#[cfg(all(
    feature = "test-fixtures",
    feature = "pi-contract",
    feature = "linux-execution",
    target_os = "linux"
))]
pub use execution::confined_runtime::CtrlCPoint;
