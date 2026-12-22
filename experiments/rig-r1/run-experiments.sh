#!/usr/bin/env bash
# Build the prototype and run every experiment into a directory.
#
#   ./run-experiments.sh <output directory> [--only e05,e06,e07]
#
# Writes <output directory>/results.json (machine readable), summary.txt,
# build.log, environment.txt, and for each experiment <id>/report.json,
# <id>/experiment.log and the state directories of its cases.
#
# Exits 0 only if every experiment that ran passed. Needs no network once the
# crates in Cargo.lock are in the local cargo cache, no credentials and no
# privileges. It starts only processes built from this directory and waits
# for each of them.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [ "$#" -lt 1 ]; then
    echo "usage: $0 <output directory> [--only id,id]" >&2
    exit 2
fi
mkdir -p "$1"
out="$(cd "$1" && pwd)"
shift

cd "$here"
{
    echo "rustc: $(rustc -V)"
    echo "cargo: $(cargo -V)"
    echo "host: $(uname -srm)"
    echo "Cargo.lock sha256: $(sha256sum Cargo.lock | cut -d' ' -f1)"
    echo "git HEAD: $(git rev-parse HEAD 2>/dev/null || echo 'not a git checkout')"
    echo "git status of experiments/rig-r1: $(git status --porcelain -- . 2>/dev/null | wc -l) changed or untracked paths"
} >"$out/environment.txt"

cargo build --locked --bins 2>&1 | tee "$out/build.log"
RIG_R1_SKIP_BUILD=1 ./target/debug/rig-experiments --out "$out" "$@" | tee "$out/summary.txt"
