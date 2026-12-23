#!/usr/bin/env bash
# One-command check for the mission transition model and CLI correspondence.
# Exit 1 with FINDING means the current code still admits the documented skip.
# Exit 1 without FINDING means the skill, model, or correspondence broke.
set -euo pipefail

SKILL_DIR=$(cd "$(dirname "$0")/.." && pwd)
TLA_DIR="$SKILL_DIR/tla"
CACHE_DIR="${SWITCHYARD_TLA_CACHE:-/tmp/switchyard-tla}"
JAR="$CACHE_DIR/tla2tools.jar"
JAR_URL="https://github.com/tlaplus/tlaplus/releases/download/v1.7.4/tla2tools.jar"
WORKDIR=$(mktemp -d /tmp/switchyard-fv-tlc-XXXX)
trap 'rm -rf "$WORKDIR"' EXIT

mkdir -p "$CACHE_DIR"
if [[ ! -f "$JAR" ]]; then
  echo "downloading tla2tools.jar v1.7.4"
  curl -fsSL "$JAR_URL" -o "$JAR"
fi

echo "== correspondence =="
python3 "$SKILL_DIR/scripts/correspond.py"

echo "== TLC MissionTransitions =="
cp "$TLA_DIR/MissionTransitions.tla" "$TLA_DIR/MissionTransitions.cfg" "$WORKDIR/"
set +e
(
  cd "$WORKDIR"
  java -XX:+UseParallelGC -cp "$JAR" tlc2.TLC -deadlock -workers 1 -config MissionTransitions.cfg MissionTransitions
) | tee "$WORKDIR/tlc.out"
tlc=${PIPESTATUS[0]}
set -e

echo "== CLI replay of the skip-plan path =="
python3 "$SKILL_DIR/scripts/replay-finding.py"

echo "== TLC broken variant must fail =="
cp "$TLA_DIR/MissionTransitions.tla" "$TLA_DIR/MissionTransitionsBroken.tla" "$TLA_DIR/MissionTransitionsBroken.cfg" "$WORKDIR/"
set +e
(
  cd "$WORKDIR"
  java -XX:+UseParallelGC -cp "$JAR" tlc2.TLC -deadlock -workers 1 -config MissionTransitionsBroken.cfg MissionTransitionsBroken
) | tee "$WORKDIR/tlc-broken.out"
broken=${PIPESTATUS[0]}
set -e
if [[ "$broken" -eq 0 ]]; then
  echo "broken variant passed; the check is unable to fail" >&2
  exit 1
fi
echo "broken variant failed as required (exit $broken)"

if [[ "$tlc" -eq 0 ]]; then
  echo "check ok: PlanApprovalBeforeWork held"
  exit 0
fi

if grep -q "Invariant PlanApprovalBeforeWork is violated" "$WORKDIR/tlc.out"; then
  echo "FINDING: PlanApprovalBeforeWork is violated on the current model and CLI."
  echo "A draft mission can admit detect_uncertainty invalid_approval, recover to verifying,"
  echo "record verification_pass, approve_review, and publish without approve_plan."
  echo "Do not weaken the invariant. Report this finding until the code refuses that path."
  exit 1
fi

echo "TLC failed for a reason other than the documented finding" >&2
exit 1
