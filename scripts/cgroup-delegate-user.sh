#!/usr/bin/env bash
# Unprivileged setup for the S3-A4 delegated cgroup v2 subtree: the counterpart
# of cgroup-delegate.sh for a host account that has no sudo. The subtree lives
# in a systemd user service, so the same user can migrate from that user's other
# services and scopes into a leaf. An SSH login session is outside that tree:
# start Switchyard with `systemd-run --user`. For the subtree to outlive the
# login, an administrator runs `loginctl enable-linger` for the account once.
# Missing controllers or a failed join abort. There is no rlimit-only fallback.
set -euo pipefail
if [[ "$(id -u)" -eq 0 ]]; then
  echo "run this as the unprivileged Switchyard account; root uses cgroup-delegate.sh" >&2
  exit 1
fi
name="${1:-switchyard-delegate}"
unit="${name%.service}.service"
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"

# DelegateSubgroup keeps the service cgroup itself empty: a cgroup that holds
# processes cannot enable subtree_control. OOMPolicy=continue keeps a leaf OOM
# from stopping the whole service.
if ! systemctl --user is-active --quiet "$unit"; then
  systemd-run --user --quiet --collect --unit="$unit" \
    -p Delegate=yes -p DelegateSubgroup=supervisor -p OOMPolicy=continue \
    /usr/bin/sleep infinity
fi
oom_policy="$(systemctl --user show -p OOMPolicy --value "$unit")"
if [[ "$oom_policy" != continue ]]; then
  echo "$unit has OOMPolicy=$oom_policy; expected continue" >&2
  exit 1
fi
parent="/sys/fs/cgroup$(systemctl --user show -p ControlGroup --value "$unit")"
if [[ "$parent" == /sys/fs/cgroup || ! -f "$parent/cgroup.controllers" ]]; then
  echo "no cgroup v2 directory for $unit: $parent" >&2
  exit 1
fi
available="$(cat "$parent/cgroup.controllers")"
for controller in cpu memory pids; do
  if ! grep -qw "$controller" <<<"$available"; then
    echo "$parent lacks controller $controller ($available)" >&2
    exit 1
  fi
done
if grep -q '[0-9]' "$parent/cgroup.procs"; then
  echo "$unit holds processes in its own cgroup; it needs DelegateSubgroup= (systemd 254 or later)" >&2
  exit 1
fi
echo '+cpu +memory +pids' >"$parent/cgroup.subtree_control"
delegate="$parent/switchyard"
mkdir -p "$delegate"
if grep -q '[0-9]' "$delegate/cgroup.procs"; then
  echo "refusing to use $delegate: it already contains processes" >&2
  exit 1
fi
echo '+cpu +memory +pids' >"$delegate/cgroup.subtree_control"

# Writing limits alone does not prove migration is allowed. Join the leaf from
# another user service, which is where the Host runs.
proof="$(mktemp -d "$delegate/probe-XXXXXX")"
trap 'rmdir "$proof" 2>/dev/null || true' EXIT
echo 268435456 >"$proof/memory.max"
echo 0 >"$proof/memory.swap.max"
echo 1 >"$proof/memory.oom.group"
echo 64 >"$proof/pids.max"
echo '50000 100000' >"$proof/cpu.max"
# Without --expand-environment=no, systemd itself rewrites `$$`.
# shellcheck disable=SC2016 # $$ and $1 belong to the inner shell.
if ! systemd-run --user --quiet --collect --wait --expand-environment=no \
  /bin/sh -c 'echo $$ >"$1/cgroup.procs" && grep -qx $$ "$1/cgroup.procs"' sh "$proof"; then
  echo "a process in another user service could not join $proof" >&2
  exit 1
fi
echo 1 >"$proof/cgroup.kill"
for _ in $(seq 50); do
  grep -q 'populated 0' "$proof/cgroup.events" && break
  sleep 0.1
done
if ! grep -q 'populated 0' "$proof/cgroup.events"; then
  echo "delegation probe did not return to populated 0" >&2
  exit 1
fi
rmdir "$proof"
trap - EXIT

evidence="${SWITCHYARD_CONFINEMENT_EVIDENCE:-}"
if [[ -n "$evidence" ]]; then
  mkdir -p "$evidence"
  {
    echo "cgroup_root=$delegate"
    echo "cgroup_parent=$parent"
    echo "cgroup_controllers=$available"
    echo "cgroup_subtree=$(cat "$delegate/cgroup.subtree_control")"
    echo "cgroup_owner=$(stat -c '%U:%G' "$delegate")"
    echo "ancestor_procs_owner=$(stat -c '%U:%G' "$(dirname "$parent")/cgroup.procs")"
    echo "boot_id=$(cat /proc/sys/kernel/random/boot_id)"
    echo "delegation=systemd-user-service"
    echo "oom_policy_unit=$unit"
    echo "oom_policy=$oom_policy"
  } >"$evidence/cgroup-delegation.txt"
  printf '%s\n' "$delegate" >"$evidence/cgroup-root.txt"
fi
printf '%s\n' "$delegate"
