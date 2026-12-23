#!/usr/bin/env python3
"""Compare transitions.rs edges with the TLA+ model, then probe the real CLI."""
from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
TRANSITIONS = ROOT / "crates/switchyard-core/src/transitions.rs"
MODEL = ROOT / ".cursor/skills/verify-mission-transitions/tla/MissionTransitions.tla"
BIN = ROOT / "target/debug/switchyard"

PHASES = [
    "Draft",
    "Planning",
    "AwaitingPlanApproval",
    "Implementing",
    "Verifying",
    "AwaitingReview",
    "Approved",
    "Publishing",
    "Published",
    "Rejected",
    "Cancelled",
    "Pausing",
    "Paused",
    "Cancelling",
    "NeedsAttention",
]
COMMANDS = [
    "StartPlanning",
    "PlanCompleted",
    "RequestRevisedPlan",
    "ApprovePlan",
    "RequestVerification",
    "CompletePass",
    "AuthorizeBoundedRepair",
    "RequestChanges",
    "ApproveReview",
    "Publish",
    "ReconcileDeliveryComplete",
    "Reject",
    "Pause",
    "ConfirmStopped",
    "Resume",
    "Cancel",
    "ConfirmCancelled",
    "DiscoverPublicationCompleted",
    "DetectUncertainty",
    "ExplicitRecovery",
]
PHASE_STR = {
    "Draft": "draft",
    "Planning": "planning",
    "AwaitingPlanApproval": "awaiting_plan_approval",
    "Implementing": "implementing",
    "Verifying": "verifying",
    "AwaitingReview": "awaiting_review",
    "Approved": "approved",
    "Publishing": "publishing",
    "Published": "published",
    "Rejected": "rejected",
    "Cancelled": "cancelled",
    "Pausing": "pausing",
    "Paused": "paused",
    "Cancelling": "cancelling",
    "NeedsAttention": "needs_attention",
}
COMMAND_STR = {
    "StartPlanning": "start_planning",
    "PlanCompleted": "plan_completed",
    "RequestRevisedPlan": "request_revised_plan",
    "ApprovePlan": "approve_plan",
    "RequestVerification": "request_verification",
    "CompletePass": "complete_pass",
    "AuthorizeBoundedRepair": "authorize_bounded_repair",
    "RequestChanges": "request_changes",
    "ApproveReview": "approve_review",
    "Publish": "publish",
    "ReconcileDeliveryComplete": "reconcile_delivery_complete",
    "Reject": "reject",
    "Pause": "pause",
    "ConfirmStopped": "confirm_stopped",
    "Resume": "resume",
    "Cancel": "cancel",
    "ConfirmCancelled": "confirm_cancelled",
    "DiscoverPublicationCompleted": "discover_publication_completed",
    "DetectUncertainty": "detect_uncertainty",
    "ExplicitRecovery": "explicit_recovery",
}

# Independent copy of the 48 edges in transitions.rs / MissionTransitions.tla.
EXPECTED = {
    ("Draft", "StartPlanning"),
    ("Planning", "PlanCompleted"),
    ("AwaitingPlanApproval", "RequestRevisedPlan"),
    ("AwaitingPlanApproval", "ApprovePlan"),
    ("Implementing", "RequestVerification"),
    ("Verifying", "CompletePass"),
    ("Verifying", "AuthorizeBoundedRepair"),
    ("AwaitingReview", "RequestChanges"),
    ("AwaitingReview", "ApproveReview"),
    ("Approved", "Publish"),
    ("Publishing", "ReconcileDeliveryComplete"),
    ("AwaitingPlanApproval", "Reject"),
    ("AwaitingReview", "Reject"),
    ("Approved", "Reject"),
    ("Pausing", "ConfirmStopped"),
    ("Paused", "Resume"),
    ("Cancelling", "ConfirmCancelled"),
    ("Cancelling", "DiscoverPublicationCompleted"),
    ("NeedsAttention", "ExplicitRecovery"),
}
for phase in [
    "Draft",
    "Planning",
    "AwaitingPlanApproval",
    "Implementing",
    "Verifying",
    "AwaitingReview",
    "Approved",
]:
    EXPECTED.add((phase, "Pause"))
for phase in PHASES:
    if phase not in {"Published", "Rejected", "Cancelled", "Cancelling"}:
        EXPECTED.add((phase, "Cancel"))
    if phase not in {"Published", "Rejected", "Cancelled", "NeedsAttention"}:
        EXPECTED.add((phase, "DetectUncertainty"))


def parse_code_edges(text: str) -> set[tuple[str, str]]:
    body = text.split("let spec = match (from, command)", 1)[1]
    body = body.split("_ =>", 1)[0]
    edges: set[tuple[str, str]] = set()
    for match in re.finditer(
        r"\(Phase::(\w+), CommandKind::(\w+)\)\s*=>", body
    ):
        edges.add((match.group(1), match.group(2)))
    for match in re.finditer(
        r"Phase::(\w+) \| Phase::(\w+) \| Phase::(\w+),\s*CommandKind::(\w+)",
        body,
    ):
        for phase in match.group(1, 2, 3):
            edges.add((phase, match.group(4)))
    if "CommandKind::Pause) if from.is_pause_source()" not in body:
        raise SystemExit("transitions.rs no longer keys Pause on is_pause_source")
    if "CommandKind::Cancel) if from != Phase::Cancelling" not in body:
        raise SystemExit("transitions.rs no longer keys Cancel on non-cancelling phases")
    if "CommandKind::DetectUncertainty) if from != Phase::NeedsAttention" not in body:
        raise SystemExit(
            "transitions.rs no longer keys DetectUncertainty on phases other than needs_attention"
        )
    for phase in [
        "Draft",
        "Planning",
        "AwaitingPlanApproval",
        "Implementing",
        "Verifying",
        "AwaitingReview",
        "Approved",
    ]:
        edges.add((phase, "Pause"))
    for phase in PHASES:
        if phase not in {"Published", "Rejected", "Cancelled", "Cancelling"}:
            edges.add((phase, "Cancel"))
        if phase not in {"Published", "Rejected", "Cancelled", "NeedsAttention"}:
            edges.add((phase, "DetectUncertainty"))
    return edges


def parse_model_actions(text: str) -> set[str]:
    names = set(re.findall(r"^([A-Z][A-Za-z]+)\s*==", text, flags=re.M))
    required = {
        "StartPlanning",
        "PlanCompleted",
        "RequestRevisedPlan",
        "ApprovePlan",
        "RequestVerification",
        "CompletePass",
        "AuthorizeBoundedRepair",
        "RequestChanges",
        "ApproveReview",
        "Publish",
        "ReconcileDeliveryComplete",
        "Reject",
        "Pause",
        "ConfirmStopped",
        "Resume",
        "Cancel",
        "ConfirmCancelled",
        "DiscoverPublicationCompleted",
        "DetectUncertainty",
        "ExplicitRecovery",
    }
    missing = required - names
    if missing:
        raise SystemExit(f"model is missing actions: {sorted(missing)}")
    publish = text.split("Publish ==", 1)[1].split("ReconcileDeliveryComplete", 1)[0]
    if 'phase = "approved"' not in publish:
        raise SystemExit("Publish action is not guarded by approved")
    return names


def run(args: list[str], check: bool = False) -> subprocess.CompletedProcess[str]:
    return subprocess.run(args, check=check, text=True, capture_output=True)


def init_repo(repo: Path) -> None:
    repo.mkdir(parents=True)
    run(["git", "-C", str(repo), "init", "--initial-branch=main"], check=True)
    run(["git", "-C", str(repo), "config", "user.email", "switchyard@example.com"], check=True)
    run(["git", "-C", str(repo), "config", "user.name", "Switchyard"], check=True)
    (repo / "README.md").write_text("hello\n")
    run(["git", "-C", str(repo), "add", "README.md"], check=True)
    run(["git", "-C", str(repo), "commit", "-m", "init"], check=True)


def cli(args: list[str]) -> tuple[int, dict, dict]:
    proc = run([str(BIN), *args])
    stdout = json.loads(proc.stdout) if proc.stdout.strip() else {}
    stderr = json.loads(proc.stderr) if proc.stderr.strip() else {}
    return proc.returncode, stdout, stderr


def probe_cli() -> None:
    if not BIN.is_file():
        subprocess.run(
            ["cargo", "build", "--locked", "-p", "switchyard"],
            cwd=ROOT,
            check=True,
        )
    with tempfile.TemporaryDirectory(prefix="switchyard-fv-") as tmp:
        tmp_path = Path(tmp)
        repo = tmp_path / "repo"
        db = tmp_path / "mission.sqlite"
        init_repo(repo)
        code, created, err = cli(
            [
                "mission",
                "create",
                "--db",
                str(db),
                "--repo",
                str(repo),
                "--issue",
                "1",
                "--objective",
                "formal correspondence",
                "--acceptance",
                "illegal edges stay illegal",
            ]
        )
        if code != 0:
            raise SystemExit(f"create failed: {err}")
        mission = created["mission"]["missionId"]
        probes = [
            (
                ["--kind", "publish", "--payload", '{"targetBranch":"x","baseBranch":"main","authorized":true}'],
                "illegal_transition",
            ),
            (
                ["--kind", "approve_plan", "--payload", '{"planDigest":"sha256:00"}'],
                "illegal_transition",
            ),
            (
                ["--kind", "approve_review", "--payload", '{"digest":"x","rationale":"no"}'],
                "illegal_transition",
            ),
        ]
        for extra, category in probes:
            code, _, err = cli(
                [
                    "mission",
                    "command",
                    "--db",
                    str(db),
                    "--mission",
                    mission,
                    "--expected-revision",
                    "1",
                    *extra,
                ]
            )
            got = err.get("error", {}).get("category")
            if code != 2 or got != category:
                raise SystemExit(
                    f"CLI probe {extra} expected {category}, got exit {code} {err}"
                )
        code, paused, err = cli(
            [
                "mission",
                "command",
                "--db",
                str(db),
                "--mission",
                mission,
                "--kind",
                "pause",
                "--expected-revision",
                "1",
            ]
        )
        if code != 0 or paused["mission"]["phase"] != "pausing":
            raise SystemExit(f"pause from draft failed: {paused} {err}")
        print("cli probes: draft refuses publish/approve_plan/approve_review; pause is admitted")


def main() -> int:
    code_edges = parse_code_edges(TRANSITIONS.read_text())
    if code_edges != EXPECTED:
        extra = sorted(code_edges - EXPECTED)
        missing = sorted(EXPECTED - code_edges)
        print("correspondence failed: transitions.rs edges drifted", file=sys.stderr)
        print(f"  extra: {extra}", file=sys.stderr)
        print(f"  missing: {missing}", file=sys.stderr)
        return 1
    if len(EXPECTED) != 48:
        raise SystemExit(f"expected 48 edges, table has {len(EXPECTED)}")
    parse_model_actions(MODEL.read_text())
    print(f"code/model edges: {len(EXPECTED)} match transitions.rs")
    probe_cli()
    return 0


if __name__ == "__main__":
    sys.exit(main())
