------------------------- MODULE MissionTransitionsBroken -------------------------
(* Broken variant: draft may publish. Used only to show the check can fail. *)
EXTENDS MissionTransitions

PublishFromDraft ==
  /\ phase = "draft"
  /\ phase' = "published"
  /\ reviewApproved' = FALSE
  /\ UNCHANGED <<resumeTarget, permittedRecovery, attentionReason,
                 planApproved, completePass, contentDrift,
                 deliveryInFlight, reconcileOnly, verificationFailed>>

BrokenNext == Next \/ PublishFromDraft

BrokenSpec == Init /\ [][BrokenNext]_vars
=============================================================================
