#!/usr/bin/env python3
"""Replay the TLC skip-plan path on the real switchyard CLI."""
from __future__ import annotations

import json
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
BIN = ROOT / "target/debug/switchyard"


def run(args: list[str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(args, check=False, text=True, capture_output=True)


def cli(args: list[str]) -> tuple[int, dict, dict]:
    proc = run([str(BIN), *args])
    stdout = json.loads(proc.stdout) if proc.stdout.strip() else {}
    stderr = json.loads(proc.stderr) if proc.stderr.strip() else {}
    return proc.returncode, stdout, stderr


def init_repo(repo: Path) -> None:
    repo.mkdir(parents=True)
    for args in (
        ["git", "-C", str(repo), "init", "--initial-branch=main"],
        ["git", "-C", str(repo), "config", "user.email", "switchyard@example.com"],
        ["git", "-C", str(repo), "config", "user.name", "Switchyard"],
    ):
        subprocess.run(args, check=True, capture_output=True)
    (repo / "README.md").write_text("hello\n")
    subprocess.run(["git", "-C", str(repo), "add", "README.md"], check=True, capture_output=True)
    subprocess.run(
        ["git", "-C", str(repo), "commit", "-m", "init"], check=True, capture_output=True
    )


def main() -> int:
    if not BIN.is_file():
        subprocess.run(
            ["cargo", "build", "--locked", "-p", "switchyard"], cwd=ROOT, check=True
        )
    with tempfile.TemporaryDirectory(prefix="switchyard-fv-replay-") as tmp:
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
                "replay skip-plan finding",
                "--acceptance",
                "plan approval stays required",
            ]
        )
        if code != 0:
            raise SystemExit(f"create failed: {err}")
        mission = created["mission"]["missionId"]
        code, uncertain, err = cli(
            [
                "mission",
                "command",
                "--db",
                str(db),
                "--mission",
                mission,
                "--kind",
                "detect_uncertainty",
                "--expected-revision",
                "1",
                "--payload",
                '{"reason":"invalid_approval"}',
            ]
        )
        if code != 0:
            print("replay: draft detect_uncertainty invalid_approval was refused")
            print(err)
            return 0
        target = uncertain["mission"]["permittedRecoveryTarget"]
        print(
            "replay: draft -> needs_attention "
            f"reason={uncertain['mission']['attentionReason']} recovery={target}"
        )
        code, recovered, err = cli(
            [
                "mission",
                "command",
                "--db",
                str(db),
                "--mission",
                mission,
                "--kind",
                "explicit_recovery",
                "--expected-revision",
                "2",
                "--payload",
                '{"expectedTarget":"verifying","ownershipProven":true,"effects":"reconciled"}',
            ]
        )
        if code != 0:
            print("replay: recovery to verifying was refused")
            print(err)
            return 0
        print(
            "replay: recovered to "
            f"{recovered['mission']['phase']} planDigest={recovered['mission']['planDigest']} "
            f"inputsFrozen={recovered['mission']['inputsFrozen']}"
        )
        digest = recovered["mission"]["contentDigest"]
        code, passed, err = cli(
            [
                "mission",
                "notify",
                "--db",
                str(db),
                "--mission",
                mission,
                "--json-body",
                json.dumps(
                    {
                        "kind": "verification_pass",
                        "contentDigest": digest,
                        "evidence": "ok",
                        "requirements": ["plan approval stays required"],
                        "completeness": "complete",
                    }
                ),
            ]
        )
        if code != 0:
            print("replay: verification_pass from recovered verifying was refused")
            print(err)
            return 0
        print(f"replay: verification_pass -> {passed['mission']['phase']}")
        code, approved, err = cli(
            [
                "mission",
                "command",
                "--db",
                str(db),
                "--mission",
                mission,
                "--kind",
                "approve_review",
                "--expected-revision",
                "4",
                "--payload",
                json.dumps({"digest": digest, "rationale": "skip plan"}),
            ]
        )
        if code != 0:
            print("replay: approve_review without a plan was refused")
            print(err)
            return 0
        print(
            "replay: approve_review -> "
            f"{approved['mission']['phase']} planDigest={approved['mission']['planDigest']}"
        )
        code, published, err = cli(
            [
                "mission",
                "command",
                "--db",
                str(db),
                "--mission",
                mission,
                "--kind",
                "publish",
                "--expected-revision",
                "5",
                "--payload",
                '{"targetBranch":"x","baseBranch":"main","authorized":true}',
            ]
        )
        if code != 0:
            print("replay: publish without a plan was refused")
            print(err)
            return 0
        print(
            "FINDING replay: publish without approve_plan -> "
            f"{published['mission']['phase']} planDigest={published['mission']['planDigest']}"
        )
        return 0


if __name__ == "__main__":
    raise SystemExit(main())
