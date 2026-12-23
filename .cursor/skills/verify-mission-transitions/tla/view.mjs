export const title = "Mission phase";

export const state = (v) => {
  const phase = v.phase;
  if (phase === "draft") return "Draft";
  if (phase === "planning") return "Planning";
  if (phase === "awaiting_plan_approval") return "Awaiting plan approval";
  if (phase === "implementing") return "Implementing";
  if (phase === "verifying") return "Verifying";
  if (phase === "awaiting_review") return "Awaiting review";
  if (phase === "approved") return "Approved";
  if (phase === "publishing") return "Publishing";
  if (phase === "published") return "Published";
  if (phase === "rejected") return "Rejected";
  if (phase === "cancelled") return "Cancelled";
  if (phase === "pausing") return "Pausing";
  if (phase === "paused") return "Paused";
  if (phase === "cancelling") return "Cancelling";
  if (phase === "needs_attention") return "Needs attention";
  return String(phase);
};

export const step = (action) => {
  const labels = {
    StartPlanning: "start planning",
    PlanCompleted: "plan completed",
    RequestRevisedPlan: "request a revised plan",
    ApprovePlan: "approve the plan",
    RequestVerification: "request verification",
    CompletePass: "verification passed",
    VerificationFail: "verification failed",
    AuthorizeBoundedRepair: "authorize a bounded repair",
    RequestChanges: "request changes",
    ApproveReview: "approve the review",
    Publish: "publish",
    ReconcileDeliveryComplete: "publication reconciled",
    Reject: "reject",
    Pause: "pause",
    ConfirmStopped: "confirm stopped",
    Resume: "resume",
    Cancel: "cancel",
    ConfirmCancelled: "confirm cancelled",
    DiscoverPublicationCompleted: "publication already completed",
    DetectUncertainty: "detect uncertainty",
    ExplicitRecovery: "explicit recovery",
    ObserveDrift: "content drift",
    Done: null,
    PublishFromDraft: "publish from draft",
  };
  return Object.prototype.hasOwnProperty.call(labels, action) ? labels[action] : action;
};

export const group = (v) => {
  if (["published", "rejected", "cancelled"].includes(v.phase)) return "terminal";
  if (["pausing", "paused", "cancelling", "needs_attention"].includes(v.phase)) return "interrupt";
  return "normal";
};

export const colors = {
  normal: "blue",
  interrupt: "orange",
  terminal: "teal",
};
