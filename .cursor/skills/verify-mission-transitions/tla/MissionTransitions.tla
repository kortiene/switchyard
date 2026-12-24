--------------------------- MODULE MissionTransitions ---------------------------
(* Mission phase machine for Switchyard.
   Edges: crates/switchyard-core/src/transitions.rs target_spec
   Pause sources: crates/switchyard-core/src/domain.rs Phase::is_pause_source
   Recovery: domain.rs permitted_recovery_target, validated_recovery_target,
             repaired_resume_target
   Pause/resume/recovery projection: crates/switchyard-core/src/policy.rs project
*)
EXTENDS Naturals, TLC

Phases == {
  "draft", "planning", "awaiting_plan_approval", "implementing",
  "verifying", "awaiting_review", "approved", "publishing",
  "published", "rejected", "cancelled", "pausing", "paused",
  "cancelling", "needs_attention"
}

Terminal == {"published", "rejected", "cancelled"}
PauseSource == {
  "draft", "planning", "awaiting_plan_approval", "implementing",
  "verifying", "awaiting_review", "approved"
}
Reasons == {
  "other", "invalid_approval", "verification_error", "verification_incomplete"
}

VARIABLES
  phase,
  resumeTarget,
  permittedRecovery,
  attentionReason,
  planApproved,
  completePass,
  reviewApproved,
  contentDrift,
  deliveryInFlight,
  reconcileOnly,
  verificationFailed

vars == <<
  phase, resumeTarget, permittedRecovery, attentionReason,
  planApproved, completePass, reviewApproved, contentDrift,
  deliveryInFlight, reconcileOnly, verificationFailed
>>

None == "none"

Init ==
  /\ phase = "draft"
  /\ resumeTarget = None
  /\ permittedRecovery = None
  /\ attentionReason = None
  /\ planApproved = FALSE
  /\ completePass = FALSE
  /\ reviewApproved = FALSE
  /\ contentDrift = FALSE
  /\ deliveryInFlight = FALSE
  /\ reconcileOnly = FALSE
  /\ verificationFailed = FALSE

IsTerminal == phase \in Terminal

PermittedRecovery(from, reason, inFlight) ==
  IF from = "cancelling" THEN "cancelling"
  ELSE IF from = "publishing" \/ inFlight THEN "publishing"
  ELSE IF from = "pausing" \/ from = "paused" THEN "paused"
  ELSE IF reason \in {"invalid_approval", "verification_error", "verification_incomplete"}
       THEN "verifying"
  ELSE from

ValidatedRecovery ==
  IF permittedRecovery = "publishing" \/ reconcileOnly THEN "publishing"
  ELSE IF permittedRecovery \in {"cancelling", "paused"} THEN permittedRecovery
  ELSE IF contentDrift /\ permittedRecovery \in {"approved", "awaiting_review"}
       THEN "verifying"
  ELSE permittedRecovery

RepairedResume ==
  IF resumeTarget \in {"approved", "awaiting_review"} /\ ~completePass
  THEN "verifying"
  ELSE resumeTarget

(* policy.rs require_plan_approval: recovery and resume check the stored
   approve_plan decision before they re-enter these phases, and publish checks
   it before it leaves approved. *)
PlanApprovalAdmits(target) ==
  target \in {"implementing", "verifying", "awaiting_review", "approved"}
    => planApproved

StartPlanning ==
  /\ phase = "draft"
  /\ phase' = "planning"
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 planApproved, completePass, reviewApproved, contentDrift,
                 deliveryInFlight, reconcileOnly, verificationFailed>>

PlanCompleted ==
  /\ phase = "planning"
  /\ phase' = "awaiting_plan_approval"
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 planApproved, completePass, reviewApproved, contentDrift,
                 deliveryInFlight, reconcileOnly, verificationFailed>>

RequestRevisedPlan ==
  /\ phase = "awaiting_plan_approval"
  /\ phase' = "planning"
  /\ planApproved' = FALSE
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 completePass, reviewApproved, contentDrift,
                 deliveryInFlight, reconcileOnly, verificationFailed>>

ApprovePlan ==
  /\ phase = "awaiting_plan_approval"
  /\ phase' = "implementing"
  /\ planApproved' = TRUE
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 completePass, reviewApproved, contentDrift,
                 deliveryInFlight, reconcileOnly, verificationFailed>>

RequestVerification ==
  /\ phase = "implementing"
  /\ phase' = "verifying"
  /\ verificationFailed' = FALSE
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 planApproved, completePass, reviewApproved, contentDrift,
                 deliveryInFlight, reconcileOnly>>

CompletePass ==
  /\ phase = "verifying"
  /\ phase' = "awaiting_review"
  /\ completePass' = TRUE
  /\ contentDrift' = FALSE
  /\ verificationFailed' = FALSE
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 planApproved, reviewApproved, deliveryInFlight, reconcileOnly>>

VerificationFail ==
  /\ phase = "verifying"
  /\ verificationFailed' = TRUE
  /\ completePass' = FALSE
  /\ UNCHANGED <<phase, resumeTarget, permittedRecovery, attentionReason,
                 planApproved, reviewApproved, contentDrift,
                 deliveryInFlight, reconcileOnly>>

AuthorizeBoundedRepair ==
  /\ phase = "verifying"
  /\ verificationFailed
  /\ phase' = "implementing"
  /\ completePass' = FALSE
  /\ reviewApproved' = FALSE
  /\ verificationFailed' = FALSE
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 planApproved, contentDrift, deliveryInFlight, reconcileOnly>>

RequestChanges ==
  /\ phase = "awaiting_review"
  /\ phase' = "implementing"
  /\ completePass' = FALSE
  /\ reviewApproved' = FALSE
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 planApproved, contentDrift, deliveryInFlight, reconcileOnly,
                 verificationFailed>>

ApproveReview ==
  /\ phase = "awaiting_review"
  /\ completePass
  /\ ~contentDrift
  /\ phase' = "approved"
  /\ reviewApproved' = TRUE
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 planApproved, completePass, contentDrift,
                 deliveryInFlight, reconcileOnly, verificationFailed>>

Publish ==
  /\ phase = "approved"
  /\ reviewApproved
  /\ ~reconcileOnly
  /\ PlanApprovalAdmits("approved")
  /\ phase' = "publishing"
  /\ deliveryInFlight' = TRUE
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 planApproved, completePass, reviewApproved, contentDrift,
                 reconcileOnly, verificationFailed>>

ReconcileDeliveryComplete ==
  /\ phase = "publishing"
  /\ phase' = "published"
  /\ deliveryInFlight' = FALSE
  /\ reconcileOnly' = FALSE
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 planApproved, completePass, reviewApproved, contentDrift,
                 verificationFailed>>

Reject ==
  /\ phase \in {"awaiting_plan_approval", "awaiting_review", "approved"}
  /\ phase' = "rejected"
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 planApproved, completePass, reviewApproved, contentDrift,
                 deliveryInFlight, reconcileOnly, verificationFailed>>

Pause ==
  /\ phase \in PauseSource
  /\ resumeTarget' = phase
  /\ phase' = "pausing"
  /\ UNCHANGED <<permittedRecovery, attentionReason, planApproved, completePass,
                 reviewApproved, contentDrift, deliveryInFlight, reconcileOnly,
                 verificationFailed>>

ConfirmStopped ==
  /\ phase = "pausing"
  /\ phase' = "paused"
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 planApproved, completePass, reviewApproved, contentDrift,
                 deliveryInFlight, reconcileOnly, verificationFailed>>

Resume ==
  /\ phase = "paused"
  /\ resumeTarget \in PauseSource
  /\ PlanApprovalAdmits(resumeTarget)
  /\ phase' = resumeTarget
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 planApproved, completePass, reviewApproved, contentDrift,
                 deliveryInFlight, reconcileOnly, verificationFailed>>

Cancel ==
  /\ ~IsTerminal
  /\ phase # "cancelling"
  /\ phase' = "cancelling"
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 planApproved, completePass, reviewApproved, contentDrift,
                 deliveryInFlight, reconcileOnly, verificationFailed>>

ConfirmCancelled ==
  /\ phase = "cancelling"
  /\ phase' = "cancelled"
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 planApproved, completePass, reviewApproved, contentDrift,
                 deliveryInFlight, reconcileOnly, verificationFailed>>

DiscoverPublicationCompleted ==
  /\ phase = "cancelling"
  /\ deliveryInFlight \/ reviewApproved
  /\ phase' = "published"
  /\ deliveryInFlight' = FALSE
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 planApproved, completePass, reviewApproved, contentDrift,
                 reconcileOnly, verificationFailed>>

DetectUncertainty ==
  /\ ~IsTerminal
  /\ phase # "needs_attention"
  /\ \E reason \in Reasons:
       /\ attentionReason' = reason
       /\ permittedRecovery' = PermittedRecovery(phase, reason, deliveryInFlight)
       /\ reconcileOnly' = (PermittedRecovery(phase, reason, deliveryInFlight) = "publishing")
       /\ completePass' = IF reason \in {"invalid_approval", "verification_error", "verification_incomplete"}
                          THEN FALSE ELSE completePass
       /\ reviewApproved' = IF reason \in {"invalid_approval", "verification_error", "verification_incomplete"}
                            THEN FALSE ELSE reviewApproved
  /\ phase' = "needs_attention"
  /\ UNCHANGED <<resumeTarget, planApproved, contentDrift, deliveryInFlight,
                 verificationFailed>>

ExplicitRecovery ==
  /\ phase = "needs_attention"
  /\ permittedRecovery # None
  /\ PlanApprovalAdmits(ValidatedRecovery)
  /\ phase' = ValidatedRecovery
  /\ attentionReason' = None
  /\ permittedRecovery' = None
  /\ reconcileOnly' = (ValidatedRecovery = "publishing")
  /\ resumeTarget' = IF ValidatedRecovery = "paused" THEN RepairedResume ELSE resumeTarget
  /\ completePass' = IF ValidatedRecovery = "verifying" THEN FALSE ELSE completePass
  /\ reviewApproved' = IF ValidatedRecovery = "verifying" THEN FALSE ELSE reviewApproved
  /\ UNCHANGED <<planApproved, contentDrift, deliveryInFlight, verificationFailed>>

ObserveDrift ==
  /\ phase \in {"awaiting_review", "approved"}
  /\ contentDrift' = TRUE
  /\ completePass' = FALSE
  /\ reviewApproved' = FALSE
  /\ phase' = "needs_attention"
  /\ attentionReason' = "invalid_approval"
  /\ permittedRecovery' = "verifying"
  /\ reconcileOnly' = FALSE
  /\ UNCHANGED <<resumeTarget, planApproved, deliveryInFlight, verificationFailed>>

Done ==
  /\ IsTerminal
  /\ UNCHANGED vars

Next ==
  \/ StartPlanning
  \/ PlanCompleted
  \/ RequestRevisedPlan
  \/ ApprovePlan
  \/ RequestVerification
  \/ CompletePass
  \/ VerificationFail
  \/ AuthorizeBoundedRepair
  \/ RequestChanges
  \/ ApproveReview
  \/ Publish
  \/ ReconcileDeliveryComplete
  \/ Reject
  \/ Pause
  \/ ConfirmStopped
  \/ Resume
  \/ Cancel
  \/ ConfirmCancelled
  \/ DiscoverPublicationCompleted
  \/ DetectUncertainty
  \/ ExplicitRecovery
  \/ ObserveDrift
  \/ Done

Spec == Init /\ [][Next]_vars

TypeOK ==
  /\ phase \in Phases
  /\ resumeTarget \in Phases \cup {None}
  /\ permittedRecovery \in Phases \cup {None}
  /\ attentionReason \in Reasons \cup {None}
  /\ planApproved \in BOOLEAN
  /\ completePass \in BOOLEAN
  /\ reviewApproved \in BOOLEAN
  /\ contentDrift \in BOOLEAN
  /\ deliveryInFlight \in BOOLEAN
  /\ reconcileOnly \in BOOLEAN
  /\ verificationFailed \in BOOLEAN

PlanApprovalBeforeWork ==
  phase \in {"implementing", "verifying", "awaiting_review", "approved", "publishing", "published"}
    => planApproved

ImplementingRequiresPlanApproval ==
  phase = "implementing" => planApproved

ApprovedRequiresPassAndReview ==
  phase = "approved" => (completePass /\ reviewApproved /\ ~contentDrift)

PublishingRequiresReviewApproval ==
  [][phase = "approved" /\ phase' = "publishing" => reviewApproved]_vars

PauseNeverFromPublishing ==
  ~(phase = "pausing" /\ resumeTarget = "publishing")

RecoveryDoesNotSkipVerificationAfterDrift ==
  [][~(phase = "needs_attention" /\ contentDrift /\ phase' = "approved")]_vars

TerminalStaysTerminal ==
  [][IsTerminal => phase' = phase]_vars

=============================================================================
