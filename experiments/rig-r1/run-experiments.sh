#!/usr/bin/env bash
# Build the prototype and run every experiment into a directory.
#
#   ./run-experiments.sh <output directory> [--only e05,e06,e07]
#
# Writes <output directory>/results.json (machine readable), summary.txt,
# build.log, environment.txt, and for each experiment <id>/report.json,
# <id>/experiment.log and the state directories of its cases.
#
# Two sets of binaries are built. The default set has no fault point and no
# way round the Host's model gateway compiled in. The fault set (Cargo
# feature `fault-injection` of rig-host and rig-driver) is the one an
# experiment uses when it kills a process at a named point; it goes under
# <target directory>/faults. The target directory is the one cargo reports
# for this workspace, so CARGO_TARGET_DIR and cargo configuration are
# honoured.
#
# Exits 0 only if every experiment that ran passed, 1 if one failed (a
# results.json is written either way). Needs no network once the crates in
# Cargo.lock are in the local cargo cache, no credentials and no privileges.
# It starts only processes built from this directory and waits for each of
# them.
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

target="$(cargo metadata --locked --format-version 1 --no-deps |
    sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
if [ -z "$target" ]; then
    echo "$0: cargo did not report a target directory" >&2
    exit 2
fi
echo "target directory: $target" >>"$out/environment.txt"

{
    cargo build --locked --bins
    cargo build --locked -p rig-r1-host -p rig-r1-driver \
        --features rig-r1-host/fault-injection,rig-r1-driver/fault-injection \
        --target-dir "$target/faults"
} 2>&1 | tee "$out/build.log"
for binary in debug/rig-host debug/rig-driver debug/rig-wire-probe faults/debug/rig-host faults/debug/rig-driver; do
    echo "sha256 $binary: $(sha256sum "$target/$binary" | cut -d' ' -f1)" >>"$out/environment.txt"
done
RIG_R1_SKIP_BUILD=1 "$target/debug/rig-experiments" --out "$out" "$@" | tee "$out/summary.txt"
