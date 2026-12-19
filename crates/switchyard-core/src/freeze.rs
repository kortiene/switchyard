//! Host admission for the `draft → planning` freeze.
//!
//! This is not an adapter authority check. `AuthorityProfile.certifies_mission_facts`
//! does not decide whether these inputs are complete, canonical, or unchanged.
use serde_json::{Value, json};

use crate::canonical::{canonicalize, payload_hash};
#[cfg(any(test, feature = "pi-contract"))]
use crate::domain::CommandRecord;
use crate::domain::{CommandKind, MissionRecord, Phase};
use crate::error::{Error, Result};

pub(crate) const ATTEMPT_FREEZE_SCHEMA: &str = "switchyard.attempt-freeze.v1";

/// Canonical freeze `1a12f25` wrote for the unit-test mission. Budget keys are
/// absent, and `planSource` is absent, which is `runtime`. A newer binary must
/// rebuild these bytes when the attempt policy has neither.
#[cfg(test)]
pub(crate) const FREEZE_AT_1A12F25: &str = concat!(
    r#"{"acceptanceCriteria":"Inputs stay put","baseSha":"abc","executionLimits":{"maxPlanRevisions":3,"maxRepairs":2},"#,
    r#""issueSnapshot":{"number":172,"provider":"github","snapshotAt":10,"title":"S4-A"},"objective":"Ship the freeze","#,
    r#""runtimeConfig":{"adapter":"fake","credentials":"none"},"sandboxPolicy":{"environment":{"confinement":"deferred_to_s3","host":"single"},"#,
    r#""policy":{"credentials":"none","planningTools":"read-only"}},"schema":"switchyard.attempt-freeze.v1","#,
    r#""verifier":{"executes":false,"frozen":true,"id":"switchyard.verifier.v1"}}"#
);
pub(crate) const PLAN_DIGEST_SCHEMA: &str = "switchyard.plan-digest.v1";
pub(crate) const WORK_BRIEF_SCHEMA: &str = "switchyard.work-brief.v1";

/// Endpoint missions freeze this object. No-endpoint missions omit it, so
/// `FREEZE_AT_1A12F25` and every other no-endpoint freeze stay byte-identical.
pub(crate) fn model_harness_off() -> Value {
    json!({
        "retryEnabled": false,
        "retryMaxRetries": 0,
        "streamMaxRetries": 0,
    })
}

const BUDGET_KEYS: [&str; 6] = [
    "attemptWallSeconds",
    "bridgeCpuSeconds",
    "bridgeWallSeconds",
    "maxModelRequests",
    "maxRequestBytes",
    "maxResponseBytes",
];

/// Who writes the plan. Frozen on the attempt at `start_planning`.
///
/// Absent on a stored freeze, or absent from attempt policy before that write,
/// means [`PlanSource::Runtime`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanSource {
    /// The runtime writes the plan. This is the default, including Fake `#213`.
    Runtime,
    /// The operator writes the plan. Planning freezes and enqueues no runtime work.
    Operator,
}

impl PlanSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Runtime => "runtime",
            Self::Operator => "operator",
        }
    }

    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "runtime" => Ok(Self::Runtime),
            "operator" => Ok(Self::Operator),
            _ => Err(Error::guard("planSource must be operator or runtime")),
        }
    }
}

/// Plan source the host acts on.
///
/// The stored freeze wins after `start_planning`. A missing `planSource` is
/// [`PlanSource::Runtime`]. Before the freeze, the attempt policy is the source,
/// and a missing key is the same default.
pub(crate) fn planning_plan_source(mission: &MissionRecord) -> Result<PlanSource> {
    if let Some(frozen) = &mission.attempt.frozen_inputs_json {
        return plan_source_value(frozen, "frozen inputs");
    }
    plan_source_value(&mission.attempt.policy_json, "sandbox policy")
}

fn plan_source_value(raw: &str, label: &str) -> Result<PlanSource> {
    let value = parse_object(raw, label)?;
    match value.get("planSource") {
        None => Ok(PlanSource::Runtime),
        Some(Value::String(text)) => PlanSource::parse(text),
        Some(_) => Err(Error::guard("planSource must be operator or runtime")),
    }
}

/// Canonical frozen-input document for one attempt.
///
/// The encoding is RFC 8785 JSON (`canonicalize`): object keys sorted by
/// UTF-16 code units, no insignificant whitespace, integers only. The
/// decision digest is `payload_hash` of this value (`sha256:` plus hex
/// SHA-256). `sessionInitialized` is a session marker, not model or runtime
/// configuration, and is omitted.
pub(crate) fn frozen_document(mission: &MissionRecord) -> Result<Value> {
    require_text(&mission.objective, "objective")?;
    require_text(&mission.acceptance_criteria, "acceptance criteria")?;
    require_text(&mission.attempt.base_sha, "base SHA")?;
    require_text(&mission.source_issue.provider, "issue snapshot")?;
    let plan_source = plan_source_value(&mission.attempt.policy_json, "sandbox policy")?;
    let mut document = json!({
        "acceptanceCriteria": mission.acceptance_criteria,
        "baseSha": mission.attempt.base_sha,
        "executionLimits": execution_limits(mission)?,
        "issueSnapshot": {
            "number": mission.source_issue.number,
            "provider": mission.source_issue.provider,
            "snapshotAt": mission.source_issue.snapshot_at,
            "title": mission.source_issue.title,
        },
        "objective": mission.objective,
        "runtimeConfig": runtime_configuration(&mission.attempt.runtime_config_json)?,
        "sandboxPolicy": sandbox_policy(
            &mission.attempt.environment_json,
            &mission.attempt.policy_json,
        )?,
        "schema": ATTEMPT_FREEZE_SCHEMA,
        "verifier": parse_object(&mission.attempt.verifier_json, "verifier definition")?,
    });
    // `runtime` stays absent so a freeze written before this field still
    // matches byte for byte. Absence reads as `runtime`.
    if plan_source == PlanSource::Operator {
        document["planSource"] = json!("operator");
    }
    Ok(document)
}

/// Commands that may still be admitted after the frozen inputs drift.
///
/// The normative table keeps cancel available from every nonterminal phase
/// except `cancelling`, and reject from `awaiting_plan_approval`,
/// `awaiting_review`, and `approved`. `confirm_cancelled` stays open so that
/// cancellation can settle. `detect_uncertainty` is the edge into
/// `needs_attention`. Nothing here rewrites the freeze.
pub(crate) fn drift_exit(phase: Phase, kind: CommandKind) -> bool {
    match kind {
        CommandKind::Cancel => !phase.is_terminal() && phase != Phase::Cancelling,
        CommandKind::ConfirmCancelled => phase == Phase::Cancelling,
        CommandKind::Reject => matches!(
            phase,
            Phase::AwaitingPlanApproval | Phase::AwaitingReview | Phase::Approved
        ),
        CommandKind::DetectUncertainty => !phase.is_terminal() && phase != Phase::NeedsAttention,
        _ => false,
    }
}

pub(crate) fn frozen_canonical(mission: &MissionRecord) -> Result<String> {
    canonicalize(&frozen_document(mission)?)
}

/// Body hashed as the plan digest.
///
/// The object is `{schema, attemptId, frozenInputsDigest, plan}`.
/// `frozenInputsDigest` is `payload_hash` of the whole stored frozen-input
/// document, so one field binds all eight inputs. There is no separate
/// sandbox digest. Host admission stores and checks this value. An adapter
/// authority profile does not.
pub(crate) fn plan_digest_document(
    plan: &str,
    attempt_id: &str,
    frozen_inputs_digest: &str,
) -> Result<Value> {
    require_text(plan, "plan")?;
    require_text(attempt_id, "attempt id")?;
    require_text(frozen_inputs_digest, "frozen inputs digest")?;
    Ok(json!({
        "attemptId": attempt_id,
        "frozenInputsDigest": frozen_inputs_digest,
        "plan": plan,
        "schema": PLAN_DIGEST_SCHEMA,
    }))
}

pub(crate) fn plan_digest_hash(
    plan: &str,
    attempt_id: &str,
    frozen_inputs_digest: &str,
) -> Result<String> {
    payload_hash(&plan_digest_document(
        plan,
        attempt_id,
        frozen_inputs_digest,
    )?)
}

/// Plan digest for the stored freeze document.
///
/// `frozen_inputs_json` is the canonical `switchyard.attempt-freeze.v1`
/// document already written on the attempt. Its `payload_hash` is the
/// `frozenInputsDigest` inside the plan-digest document.
pub fn bound_plan_digest(plan: &str, attempt_id: &str, frozen_inputs_json: &str) -> Result<String> {
    let document: Value = serde_json::from_str(frozen_inputs_json)
        .map_err(|_| Error::guard("frozen inputs are not valid JSON"))?;
    let frozen_inputs_digest = payload_hash(&document)?;
    plan_digest_hash(plan, attempt_id, &frozen_inputs_digest)
}

fn runtime_configuration(raw: &str) -> Result<Value> {
    let mut value = parse_object(raw, "runtime configuration")?;
    if let Some(object) = value.as_object_mut() {
        object.remove("sessionInitialized");
    }
    Ok(value)
}

fn sandbox_policy(environment_json: &str, policy_json: &str) -> Result<Value> {
    let environment = parse_object(environment_json, "sandbox policy")?;
    let mut policy = parse_object(policy_json, "sandbox policy")?;
    if let Some(object) = policy.as_object_mut() {
        object.remove("maxRepairs");
        object.remove("maxPlanRevisions");
        object.remove("planSource");
        object.remove("modelHarness");
        for key in BUDGET_KEYS {
            object.remove(key);
        }
    }
    Ok(json!({
        "environment": environment,
        "policy": policy,
    }))
}

/// Model input for `approve_plan`, `authorize_bounded_repair`, and
/// `request_changes`. RFC 8785 JSON. Built only from the stored freeze and
/// the approved plan. `writeScope` is the frozen sandbox policy.
/// `repairFeedback` is omitted unless the command carries feedback.
pub fn work_brief(
    frozen_inputs_json: &str,
    plan: &str,
    plan_digest: &str,
    repair_feedback: Option<&str>,
) -> Result<String> {
    let frozen: Value = serde_json::from_str(frozen_inputs_json)
        .map_err(|_| Error::guard("frozen inputs are not valid JSON"))?;
    if frozen.get("schema").and_then(Value::as_str) != Some(ATTEMPT_FREEZE_SCHEMA) {
        return Err(Error::guard("frozen inputs are not an attempt freeze"));
    }
    let objective = text_field(&frozen, "objective")?;
    let acceptance = text_field(&frozen, "acceptanceCriteria")?;
    let write_scope = frozen
        .get("sandboxPolicy")
        .cloned()
        .filter(|value| value.is_object())
        .ok_or_else(|| Error::guard("frozen inputs have no write scope"))?;
    let verifier = frozen
        .get("verifier")
        .cloned()
        .filter(|value| value.is_object())
        .ok_or_else(|| Error::guard("frozen inputs have no verifier"))?;
    require_text(plan, "plan")?;
    require_text(plan_digest, "plan digest")?;
    let mut document = json!({
        "acceptanceCriteria": acceptance,
        "objective": objective,
        "plan": plan,
        "planDigest": plan_digest,
        "schema": WORK_BRIEF_SCHEMA,
        "verifier": verifier,
        "writeScope": write_scope,
    });
    if let Some(feedback) = repair_feedback {
        require_text(feedback, "repair feedback")?;
        document
            .as_object_mut()
            .expect("work brief is an object")
            .insert("repairFeedback".into(), json!(feedback));
    }
    canonicalize(&document)
}

/// `Some` when this command's model input is the work brief and the freeze
/// plus the approved plan are both present. `None` leaves admission free to
/// report a missing freeze or an empty repair note.
pub(crate) fn optional_work_brief(
    mission: &MissionRecord,
    payload: &Value,
) -> Result<Option<String>> {
    let kind = payload.get("kind").and_then(Value::as_str);
    let feedback = match kind {
        Some("approve_plan") => None,
        Some("authorize_bounded_repair") => match payload.pointer("/body/rationale") {
            Some(Value::String(text)) if !text.trim().is_empty() => Some(text.as_str()),
            _ => return Ok(None),
        },
        Some("request_changes") => match payload.pointer("/body/feedback") {
            Some(Value::String(text)) if !text.trim().is_empty() => Some(text.as_str()),
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    let (Some(frozen), Some(plan)) = (
        mission.attempt.frozen_inputs_json.as_deref(),
        mission.plan_body.as_deref(),
    ) else {
        return Ok(None);
    };
    // Prefer the ledger's approved digest. Recompute only when it was not stored.
    let digest = match mission
        .plan_digest
        .as_deref()
        .filter(|digest| !digest.trim().is_empty())
    {
        Some(digest) => digest.to_string(),
        None => bound_plan_digest(plan, &mission.attempt.id, frozen)?,
    };
    Ok(Some(work_brief(frozen, plan, &digest, feedback)?))
}

/// Plan text and digest the admitted `approve_plan` recorded.
///
/// `attempts.plan_body` and `attempts.plan_digest` are mutable columns. The
/// digest in the `approve_plan` payload binds the plan text and the freeze,
/// and the `plan_completed` payload keeps that text. The stored text is
/// returned when it still binds to that digest, otherwise the newest recorded
/// text that does. `None` when the mission has no freeze, no `approve_plan`
/// row, or no plan text that binds.
#[cfg(any(test, feature = "pi-contract"))]
fn recorded_plan(mission: &MissionRecord, commands: &[CommandRecord]) -> Option<(String, String)> {
    let frozen = mission.attempt.frozen_inputs_json.as_deref()?;
    let attempt = mission.attempt.id.as_str();
    let newest = |kind: CommandKind| {
        commands
            .iter()
            .rev()
            .filter(move |command| command.kind == kind && command.attempt_id == attempt)
    };
    let text = |command: &CommandRecord, pointer: &str| {
        serde_json::from_str::<Value>(&command.payload_canonical)
            .ok()?
            .pointer(pointer)?
            .as_str()
            .map(str::to_owned)
    };
    for approval in newest(CommandKind::ApprovePlan) {
        let Some(digest) = text(approval, "/body/planDigest") else {
            continue;
        };
        let binds = |plan: &String| {
            bound_plan_digest(plan, attempt, frozen).is_ok_and(|bound| bound == digest)
        };
        // The stored text first, so an intact ledger reads no plan rows.
        let plan = mission.plan_body.clone().filter(binds).or_else(|| {
            newest(CommandKind::PlanCompleted)
                .filter_map(|completed| text(completed, "/body/plan"))
                .find(binds)
        });
        if let Some(plan) = plan {
            return Some((plan, digest));
        }
    }
    None
}

/// The mission with the plan its admitted `approve_plan` recorded.
///
/// When the stored columns no longer bind to the approved digest, the copy
/// returned here carries the recorded plan and digest (see [`recorded_plan`]),
/// so a brief Pi already acknowledged is rebuilt byte for byte. Nothing is
/// written, and Pi's recorded hash still decides the match.
///
/// The mission comes back unchanged when no recorded plan binds. The
/// comparison with Pi then fails closed.
#[cfg(any(test, feature = "pi-contract"))]
pub(crate) fn with_recorded_plan(
    mission: &MissionRecord,
    commands: &[CommandRecord],
) -> MissionRecord {
    let mut recorded = mission.clone();
    if let Some((plan, digest)) = recorded_plan(mission, commands) {
        recorded.plan_body = Some(plan);
        recorded.plan_digest = Some(digest);
    }
    recorded
}

/// The work brief a command may be sent with for the first time. `None` for
/// a command whose model input is not the brief.
///
/// A brief Pi has not acknowledged carries the plan the operator approved and
/// nothing else. It is built from the plan and digest that [`recorded_plan`]
/// binds to the admitted `approve_plan`, so `plan_body` or `plan_digest`
/// columns that changed after approval are never sent as approved. With no
/// recorded plan that binds there is nothing the operator approved to send,
/// and the error fails the send closed. A caller that only compares a brief
/// with Pi's record fails closed on the same error. Nothing is written.
///
/// Only the confined dispatch path calls this, so it is compiled where that
/// path is.
#[cfg(any(
    test,
    all(
        feature = "pi-contract",
        feature = "linux-execution",
        target_os = "linux"
    )
))]
pub(crate) fn approved_work_brief(
    mission: &MissionRecord,
    commands: &[CommandRecord],
    payload: &Value,
) -> Result<Option<String>> {
    if !command_uses_work_brief(payload) {
        return Ok(None);
    }
    let (plan, digest) = recorded_plan(mission, commands).ok_or_else(|| {
        Error::guard(
            "no stored plan binds to the approved plan digest; the work brief cannot be built",
        )
    })?;
    let mut approved = mission.clone();
    approved.plan_body = Some(plan);
    approved.plan_digest = Some(digest);
    optional_work_brief(&approved, payload)
}

#[cfg(any(test, feature = "pi-contract"))]
pub(crate) fn command_uses_work_brief(payload: &Value) -> bool {
    matches!(
        payload.get("kind").and_then(Value::as_str),
        Some("approve_plan" | "authorize_bounded_repair" | "request_changes")
    )
}

/// Wire params for a work-brief submission. `hostCommand` stays the command
/// payload and its hash. `content` is the brief bytes.
#[cfg(any(test, feature = "pi-contract"))]
pub(crate) fn work_brief_model_params(payload: &Value, payload_hash: &str, brief: &str) -> Value {
    json!({
        "type": "input",
        "content": brief,
        "hostCommand": {
            "payload": payload,
            "payloadHash": payload_hash,
        },
    })
}

fn text_field(document: &Value, key: &str) -> Result<String> {
    let text = document
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| Error::guard(format!("frozen inputs are missing {key}")))?;
    require_text(text, key)?;
    Ok(text.to_string())
}

pub(crate) fn parse_object(raw: &str, label: &str) -> Result<Value> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|_| Error::guard(format!("{label} is not valid JSON")))?;
    if !value.is_object() {
        return Err(Error::guard(format!("{label} must be a JSON object")));
    }
    Ok(value)
}

/// `maxPlanRevisions` and `maxRepairs` are always present. Each §3.4 budget
/// key is copied from the attempt policy only when that key is already
/// there. Absence is the pre-#218 freeze, not an error.
fn execution_limits(mission: &MissionRecord) -> Result<Value> {
    let policy = parse_object(&mission.attempt.policy_json, "sandbox policy")?;
    let mut limits = serde_json::Map::new();
    limits.insert(
        "maxPlanRevisions".into(),
        json!(mission.attempt.max_plan_revisions),
    );
    limits.insert("maxRepairs".into(), json!(mission.attempt.max_repairs));
    if let Some(object) = policy.as_object() {
        for key in BUDGET_KEYS {
            if let Some(value) = object
                .get(key)
                .filter(|value| value.is_u64() || value.is_i64())
            {
                limits.insert(key.into(), value.clone());
            }
        }
        if let Some(value) = object.get("modelHarness").filter(|value| value.is_object()) {
            limits.insert("modelHarness".into(), value.clone());
        }
    }
    Ok(Value::Object(limits))
}

fn require_text(value: &str, label: &str) -> Result<()> {
    if value.trim().is_empty() {
        Err(Error::guard(format!("{label} is required")))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        AttemptRecord, CommandBody, CommandOrigin, CommandRecord, CommandState, MissionRecord,
        Phase, RepoIdentity, SourceIssue,
    };

    fn mission() -> MissionRecord {
        MissionRecord {
            id: "m-test".into(),
            revision: 1,
            phase: Phase::Draft,
            objective: "Ship the freeze".into(),
            repo: RepoIdentity {
                toplevel: "/repo".into(),
                head_sha: "abc".into(),
                branch: "main".into(),
                porcelain_hash: "sha256:00".into(),
                origin_url: None,
            },
            source_issue: SourceIssue {
                provider: "github".into(),
                number: 172,
                title: "S4-A".into(),
                snapshot_at: 10,
            },
            resume_target: None,
            prior_phase: None,
            attention_reason: None,
            permitted_recovery_target: None,
            reconcile_only: false,
            content_digest: "digest".into(),
            plan_digest: None,
            plan_body: None,
            reviewed_digest: None,
            successor_of_mission_id: None,
            task_id: "t-test".into(),
            acceptance_criteria: "Inputs stay put".into(),
            attempt: AttemptRecord {
                id: "a-test".into(),
                task_id: "t-test".into(),
                base_sha: "abc".into(),
                session_id: "s-test".into(),
                runtime_adapter: "fake".into(),
                runtime_config_json:
                    r#"{"adapter":"fake","credentials":"none","sessionInitialized":true}"#.into(),
                policy_json: r#"{"credentials":"none","maxPlanRevisions":3,"maxRepairs":2,"planningTools":"read-only"}"#.into(),
                policy_hash: "sha256:policy".into(),
                verifier_json: r#"{"executes":false,"frozen":true,"id":"switchyard.verifier.v1"}"#.into(),
                environment_json: r#"{"confinement":"deferred_to_s3","host":"single"}"#.into(),
                repair_count: 0,
                max_repairs: 2,
                plan_revision_count: 0,
                max_plan_revisions: 3,
                successor_of: None,
                frozen_inputs_json: None,
                owner_generation: None,
            },
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn frozen_document_is_sorted_rfc8785_and_drops_the_session_marker() {
        let canonical = frozen_canonical(&mission()).unwrap();
        assert_eq!(canonical, FREEZE_AT_1A12F25);
        assert!(!canonical.contains("sessionInitialized"), "{canonical}");
        assert!(
            canonical.starts_with(r#"{"acceptanceCriteria":"Inputs stay put","baseSha":"abc","#)
        );
        let again = frozen_canonical(&mission()).unwrap();
        assert_eq!(canonical, again);
        let hash = payload_hash(&frozen_document(&mission()).unwrap()).unwrap();
        assert!(hash.starts_with("sha256:"));
        assert_eq!(hash.len(), "sha256:".len() + 64);
    }

    #[test]
    fn plan_digest_document_binds_the_plan_to_the_frozen_input_digest() {
        let frozen = frozen_document(&mission()).unwrap();
        let inputs = payload_hash(&frozen).unwrap();
        let canonical =
            canonicalize(&plan_digest_document("do the work", "a-test", &inputs).unwrap()).unwrap();
        assert_eq!(
            canonical,
            format!(
                r#"{{"attemptId":"a-test","frozenInputsDigest":"{inputs}","plan":"do the work","schema":"{PLAN_DIGEST_SCHEMA}"}}"#
            )
        );
        let digest = plan_digest_hash("do the work", "a-test", &inputs).unwrap();
        let text_only = payload_hash(&Value::String("do the work".into())).unwrap();
        assert_ne!(digest, text_only);
        let stored = canonicalize(&frozen).unwrap();
        assert_eq!(
            bound_plan_digest("do the work", "a-test", &stored).unwrap(),
            digest
        );
        assert!(plan_digest_document("  ", "a-test", &inputs).is_err());
        assert!(plan_digest_document("do the work", "", &inputs).is_err());
        assert!(plan_digest_document("do the work", "a-test", "").is_err());
    }

    #[test]
    fn sandbox_policy_keeps_environment_and_policy_apart() {
        let document = frozen_document(&mission()).unwrap();
        assert_eq!(document["schema"], ATTEMPT_FREEZE_SCHEMA);
        assert_eq!(document["sandboxPolicy"]["environment"]["host"], "single");
        assert_eq!(
            document["sandboxPolicy"]["policy"]["planningTools"],
            "read-only"
        );
        assert!(
            document["sandboxPolicy"]["policy"]
                .get("maxRepairs")
                .is_none()
        );
        assert!(
            document["sandboxPolicy"]["policy"]
                .get("maxPlanRevisions")
                .is_none()
        );
        assert!(document["sandboxPolicy"].get("host").is_none());
        assert!(document.get("planSource").is_none());
        assert!(
            document["sandboxPolicy"]["policy"]
                .get("planSource")
                .is_none()
        );
        assert_eq!(
            frozen_canonical(&mission()).unwrap(),
            super::FREEZE_AT_1A12F25
        );
    }

    #[test]
    fn endpoint_freeze_carries_model_harness_and_a_plain_freeze_does_not() {
        let plain = frozen_document(&mission()).unwrap();
        assert!(plain["executionLimits"].get("modelHarness").is_none());
        assert_eq!(frozen_canonical(&mission()).unwrap(), FREEZE_AT_1A12F25);
        let mut record = mission();
        let mut policy = parse_object(&record.attempt.policy_json, "sandbox policy").unwrap();
        policy["modelHarness"] = model_harness_off();
        record.attempt.policy_json = policy.to_string();
        let document = frozen_document(&record).unwrap();
        assert_eq!(
            document["executionLimits"]["modelHarness"],
            model_harness_off()
        );
        assert!(
            document["sandboxPolicy"]["policy"]
                .get("modelHarness")
                .is_none()
        );
        assert_ne!(frozen_canonical(&record).unwrap(), FREEZE_AT_1A12F25);
    }

    #[test]
    fn operator_plan_source_is_frozen_and_kept_out_of_sandbox_policy() {
        let mut record = mission();
        record.attempt.policy_json = r#"{"credentials":"none","maxPlanRevisions":3,"maxRepairs":2,"planSource":"operator","planningTools":"read-only"}"#.into();
        let document = frozen_document(&record).unwrap();
        assert_eq!(document["planSource"], "operator");
        assert!(
            document["sandboxPolicy"]["policy"]
                .get("planSource")
                .is_none()
        );
        assert_eq!(
            document["sandboxPolicy"]["policy"]["planningTools"],
            "read-only"
        );
    }

    #[test]
    fn work_brief_replay_sends_identical_bytes_and_keeps_host_command() {
        let frozen = frozen_canonical(&mission()).unwrap();
        let plan = "do the work";
        let digest = bound_plan_digest(plan, "a-test", &frozen).unwrap();
        let first = work_brief(&frozen, plan, &digest, None).unwrap();
        let second = work_brief(&frozen, plan, &digest, None).unwrap();
        assert_eq!(first.as_bytes(), second.as_bytes());
        assert_eq!(
            first,
            format!(
                r#"{{"acceptanceCriteria":"Inputs stay put","objective":"Ship the freeze","plan":"do the work","planDigest":"{digest}","schema":"switchyard.work-brief.v1","verifier":{{"executes":false,"frozen":true,"id":"switchyard.verifier.v1"}},"writeScope":{{"environment":{{"confinement":"deferred_to_s3","host":"single"}},"policy":{{"credentials":"none","planningTools":"read-only"}}}}}}"#
            )
        );
        assert!(!first.contains("baseSha"), "{first}");
        assert!(!first.contains("issueSnapshot"), "{first}");
        assert!(!first.contains("runtimeConfig"), "{first}");
        assert!(
            first.contains(&format!(r#""planDigest":"{digest}""#)),
            "{first}"
        );
        assert!(!first.contains("repairFeedback"), "{first}");
        let repaired = work_brief(&frozen, plan, &digest, Some("try again")).unwrap();
        let repaired_again = work_brief(&frozen, plan, &digest, Some("try again")).unwrap();
        assert_eq!(repaired.as_bytes(), repaired_again.as_bytes());
        assert!(
            repaired.contains(r#""repairFeedback":"try again""#),
            "{repaired}"
        );
        assert_ne!(repaired.as_bytes(), first.as_bytes());

        let payload = json!({
            "kind": "approve_plan",
            "missionId": "m-test",
            "attemptId": "a-test",
            "body": {"planDigest": "sha256:plan"},
        });
        let hash = payload_hash(&payload).unwrap();
        let params = work_brief_model_params(&payload, &hash, &first);
        let replay = work_brief_model_params(&payload, &hash, &second);
        assert_eq!(
            canonicalize(&params).unwrap().as_bytes(),
            canonicalize(&replay).unwrap().as_bytes()
        );
        assert_eq!(params["content"], first);
        assert_eq!(params["hostCommand"]["payload"], payload);
        assert_eq!(params["hostCommand"]["payloadHash"], hash);
        assert_ne!(params["content"], canonicalize(&payload).unwrap());
        assert!(command_uses_work_brief(&payload));
        assert!(!command_uses_work_brief(&json!({"kind": "start_planning"})));
    }

    /// A ledger row for `body`, as admission writes it for the test attempt.
    fn row(seq: i64, state: CommandState, body: CommandBody) -> CommandRecord {
        let payload = body.payload("m-test", "a-test");
        CommandRecord {
            payload_canonical: canonicalize(&payload).unwrap(),
            id: format!("c-{seq}"),
            mission_id: "m-test".into(),
            attempt_id: "a-test".into(),
            kind: body.kind(),
            payload_hash: payload_hash(&payload).unwrap(),
            expected_revision: 1,
            resulting_revision: Some(2),
            state,
            request_id: format!("a-test:c-{seq}"),
            origin: CommandOrigin::Operator,
            runtime_receipt_json: None,
            seq,
        }
    }

    fn payload_of(command: &CommandRecord) -> Value {
        serde_json::from_str(&command.payload_canonical).unwrap()
    }

    /// Frozen mission whose plan was completed, then approved and acknowledged.
    fn approved(plan: &str) -> (MissionRecord, Vec<CommandRecord>) {
        let mut stored = mission();
        let frozen = frozen_canonical(&stored).unwrap();
        let digest = bound_plan_digest(plan, "a-test", &frozen).unwrap();
        stored.attempt.frozen_inputs_json = Some(frozen);
        stored.plan_body = Some(plan.into());
        stored.plan_digest = Some(digest.clone());
        let commands = vec![
            row(1, CommandState::Reconciled, CommandBody::StartPlanning),
            row(
                2,
                CommandState::Reconciled,
                CommandBody::PlanCompleted {
                    plan: plan.into(),
                    quiescent: true,
                },
            ),
            row(
                3,
                CommandState::Acknowledged,
                CommandBody::ApprovePlan {
                    plan_digest: digest,
                },
            ),
        ];
        (stored, commands)
    }

    #[test]
    fn acknowledged_brief_is_rebuilt_from_the_recorded_plan_after_plan_damage() {
        let (stored, mut commands) = approved("do the work");
        let approve = payload_of(&commands[2]);
        let submitted = optional_work_brief(&stored, &approve).unwrap().unwrap();
        commands.push(row(
            4,
            CommandState::Acknowledged,
            CommandBody::AuthorizeBoundedRepair {
                rationale: "try again".into(),
            },
        ));
        let repair = payload_of(&commands[3]);
        let repair_submitted = optional_work_brief(&stored, &repair).unwrap().unwrap();
        assert_ne!(repair_submitted, submitted);

        type Damage = fn(&mut MissionRecord);
        let damage: [(&str, Damage); 5] = [
            ("changed plan body", |m| {
                m.plan_body = Some("a different plan".into())
            }),
            ("blank plan body", |m| m.plan_body = Some("   ".into())),
            ("missing plan body", |m| m.plan_body = None),
            ("changed plan digest", |m| {
                m.plan_digest = Some("sha256:not-the-plan".into())
            }),
            ("changed body and digest", |m| {
                m.plan_body = Some("a different plan".into());
                m.plan_digest = Some("sha256:not-the-plan".into());
            }),
        ];
        for (label, apply) in damage {
            let mut damaged = stored.clone();
            apply(&mut damaged);
            // The stored columns alone no longer give the submitted bytes.
            assert_ne!(
                optional_work_brief(&damaged, &approve).ok().flatten(),
                Some(submitted.clone()),
                "{label}"
            );
            let recorded = with_recorded_plan(&damaged, &commands);
            assert_eq!(
                optional_work_brief(&recorded, &approve).unwrap(),
                Some(submitted.clone()),
                "{label}"
            );
            assert_eq!(
                optional_work_brief(&recorded, &repair).unwrap(),
                Some(repair_submitted.clone()),
                "{label}"
            );
            // Only the plan and its digest differ from the stored mission.
            assert_eq!(recorded.revision, damaged.revision, "{label}");
            assert_eq!(recorded.phase, damaged.phase, "{label}");
            assert_eq!(
                recorded.attempt.frozen_inputs_json, damaged.attempt.frozen_inputs_json,
                "{label}"
            );
        }
    }

    #[test]
    fn recorded_plan_picks_the_approved_revision() {
        // A revised plan: the approval binds the second text, not the first.
        let (stored, mut commands) = approved("second plan");
        commands.insert(
            1,
            row(
                0,
                CommandState::Reconciled,
                CommandBody::PlanCompleted {
                    plan: "first plan".into(),
                    quiescent: true,
                },
            ),
        );
        let approve = payload_of(commands.last().unwrap());
        let submitted = optional_work_brief(&stored, &approve).unwrap().unwrap();
        let mut damaged = stored.clone();
        damaged.plan_body = Some("first plan".into());
        let recorded = with_recorded_plan(&damaged, &commands);
        assert_eq!(recorded.plan_body.as_deref(), Some("second plan"));
        assert_eq!(
            optional_work_brief(&recorded, &approve).unwrap(),
            Some(submitted)
        );
    }

    #[test]
    fn recorded_plan_changes_nothing_it_cannot_bind() {
        let (stored, commands) = approved("do the work");
        // Intact columns: the same plan and digest come back.
        let same = with_recorded_plan(&stored, &commands);
        assert_eq!(same.plan_body, stored.plan_body);
        assert_eq!(same.plan_digest, stored.plan_digest);

        let mut damaged = stored.clone();
        damaged.plan_body = Some("a different plan".into());
        let unchanged = |recorded: MissionRecord, label: &str| {
            assert_eq!(recorded.plan_body, damaged.plan_body, "{label}");
            assert_eq!(recorded.plan_digest, damaged.plan_digest, "{label}");
        };
        // No admitted approve_plan: nothing names the approved digest.
        unchanged(with_recorded_plan(&damaged, &commands[..2]), "no approval");
        // No recorded plan text (a seeded ledger): nothing to restore.
        let seeded = [commands[0].clone(), commands[2].clone()];
        unchanged(with_recorded_plan(&damaged, &seeded), "no plan row");
        // Rows of another attempt are not this attempt's plan.
        let mut foreign = commands.clone();
        foreign[1].attempt_id = "a-other".into();
        unchanged(with_recorded_plan(&damaged, &foreign), "foreign plan row");
        // A recorded text that does not bind to the approved digest is not used.
        let mut wrong = commands.clone();
        wrong[1] = row(
            2,
            CommandState::Reconciled,
            CommandBody::PlanCompleted {
                plan: "some other plan".into(),
                quiescent: true,
            },
        );
        unchanged(with_recorded_plan(&damaged, &wrong), "unbound plan row");
        // A changed freeze binds nothing, so the comparison with Pi still fails closed.
        let mut refrozen = damaged.clone();
        refrozen.attempt.frozen_inputs_json = Some(
            stored
                .attempt
                .frozen_inputs_json
                .as_deref()
                .unwrap()
                .replace("Ship the freeze", "Ship something else"),
        );
        let recorded = with_recorded_plan(&refrozen, &commands);
        assert_eq!(recorded.plan_body, refrozen.plan_body);
        assert_eq!(recorded.plan_digest, refrozen.plan_digest);
        // No freeze at all.
        let mut unfrozen = damaged.clone();
        unfrozen.attempt.frozen_inputs_json = None;
        let recorded = with_recorded_plan(&unfrozen, &commands);
        assert_eq!(recorded.plan_body, unfrozen.plan_body);
    }

    /// An `approve_plan` that was admitted and not sent yet.
    fn approved_and_unsent(plan: &str) -> (MissionRecord, Vec<CommandRecord>, Value) {
        let (stored, mut commands) = approved(plan);
        commands[2].state = CommandState::Pending;
        let approve = payload_of(&commands[2]);
        (stored, commands, approve)
    }

    #[test]
    fn first_send_brief_is_built_from_the_approved_plan() {
        let (stored, mut commands, approve) = approved_and_unsent("do the work");
        let approved_brief = optional_work_brief(&stored, &approve).unwrap().unwrap();
        // Intact columns: the brief the columns give.
        assert_eq!(
            approved_work_brief(&stored, &commands, &approve).unwrap(),
            Some(approved_brief.clone())
        );
        commands.push(row(
            4,
            CommandState::Pending,
            CommandBody::AuthorizeBoundedRepair {
                rationale: "try again".into(),
            },
        ));
        let repair = payload_of(&commands[3]);
        let repair_brief = optional_work_brief(&stored, &repair).unwrap().unwrap();

        let frozen = stored.attempt.frozen_inputs_json.clone().unwrap();
        let other_digest = bound_plan_digest("a different plan", "a-test", &frozen).unwrap();
        type Change = Box<dyn Fn(&mut MissionRecord)>;
        let changes: [(&str, Change); 4] = [
            (
                "changed plan body",
                Box::new(|m| m.plan_body = Some("a different plan".into())),
            ),
            (
                "changed plan digest",
                Box::new(|m| m.plan_digest = Some("sha256:not-the-plan".into())),
            ),
            (
                // The columns agree with each other, so the stored-digest check
                // at admission sees nothing wrong.
                "another plan with its own digest",
                Box::new(move |m| {
                    m.plan_body = Some("a different plan".into());
                    m.plan_digest = Some(other_digest.clone());
                }),
            ),
            ("missing plan body", Box::new(|m| m.plan_body = None)),
        ];
        for (label, apply) in changes {
            let mut changed = stored.clone();
            apply(&mut changed);
            // What the stored columns alone would send is not the approved brief.
            assert_ne!(
                optional_work_brief(&changed, &approve).ok().flatten(),
                Some(approved_brief.clone()),
                "{label}"
            );
            assert_eq!(
                approved_work_brief(&changed, &commands, &approve).unwrap(),
                Some(approved_brief.clone()),
                "{label}"
            );
            assert_eq!(
                approved_work_brief(&changed, &commands, &repair).unwrap(),
                Some(repair_brief.clone()),
                "{label}"
            );
        }
    }

    #[test]
    fn first_send_brief_fails_closed_when_no_plan_binds_the_approval() {
        let (stored, commands, approve) = approved_and_unsent("do the work");
        let frozen = stored.attempt.frozen_inputs_json.clone().unwrap();
        let mut changed = stored.clone();
        changed.plan_body = Some("a different plan".into());
        changed.plan_digest =
            Some(bound_plan_digest("a different plan", "a-test", &frozen).unwrap());
        let refused = |mission: &MissionRecord, commands: &[CommandRecord], label: &str| {
            let error = approved_work_brief(mission, commands, &approve).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("no stored plan binds to the approved plan digest"),
                "{label}: {error}"
            );
        };
        // A seeded ledger keeps no plan text beside the changed column.
        let seeded = [commands[0].clone(), commands[2].clone()];
        refused(&changed, &seeded, "no plan row");
        // The recorded text is another plan.
        let mut wrong = commands.clone();
        wrong[1] = row(
            2,
            CommandState::Reconciled,
            CommandBody::PlanCompleted {
                plan: "some other plan".into(),
                quiescent: true,
            },
        );
        refused(&changed, &wrong, "unbound plan row");
        // The plan row belongs to another attempt.
        let mut foreign = commands.clone();
        foreign[1].attempt_id = "a-other".into();
        refused(&changed, &foreign, "foreign plan row");
        // No admitted approval names a digest, even with intact columns.
        refused(&stored, &commands[..2], "no approval");
        // A changed freeze binds nothing.
        let mut refrozen = stored.clone();
        refrozen.attempt.frozen_inputs_json =
            Some(frozen.replace("Ship the freeze", "Ship something else"));
        refused(&refrozen, &commands, "changed freeze");
        let mut unfrozen = stored.clone();
        unfrozen.attempt.frozen_inputs_json = None;
        refused(&unfrozen, &commands, "no freeze");
    }

    #[test]
    fn first_send_check_applies_only_to_brief_commands() {
        // No approval and no plan: a brief could not be built for this mission.
        let stored = mission();
        for body in [
            CommandBody::StartPlanning,
            CommandBody::Continue {
                activity: "implementing".into(),
            },
            CommandBody::Pause,
            CommandBody::Cancel,
        ] {
            let payload = body.payload("m-test", "a-test");
            assert_eq!(
                approved_work_brief(&stored, &[], &payload).unwrap(),
                None,
                "{payload}"
            );
        }
    }

    #[test]
    fn cancel_and_abort_do_not_read_a_damaged_plan() {
        let mut stored = mission();
        let frozen = frozen_canonical(&stored).unwrap();
        stored.attempt.frozen_inputs_json = Some(frozen);
        stored.plan_body = Some("   ".into());
        for kind in ["cancel", "pause"] {
            let payload = json!({"kind": kind, "body": {}});
            assert_eq!(
                optional_work_brief(&stored, &payload).unwrap(),
                None,
                "{kind}"
            );
        }
        let approve = json!({"kind": "approve_plan", "body": {"planDigest": "sha256:x"}});
        assert!(optional_work_brief(&stored, &approve).is_err());
    }
}
