# S3-B5: Host-owned confined Pi dispatch

Refs #148, #97, #94. Delivered in #150 (`fc7a9e4`, 2026-11-04). This remains a
credential-free, non-default conformance slice, not live execution or full S3
acceptance. [Cgroup retention](s3-bridge-cgroup-retention.md) is the #151
follow-up. FakeRuntime
remains the product/CLI default.

`Host::open_confined_pi(db, config, linux, fixture)` is available only on Linux
with both `pi-contract` and `linux-execution`. It acquires the owner lock before
constructing the adapter, records the configured paths and faux fixture in the
attempt, and enables the Linux backend. Sessions open lazily when a mission
binding is available. The fixture is trusted Host configuration, not model input.

Explicit review point: new Linux effects now allow the confined adapter as well
as FakeRuntime. `open_pi_probe` remains denied, including `enable_linux_execution`
on a fresh probe ledger, which still returns the FakeRuntime guard. Adapter
changes on an existing ledger remain denied. The confined check is the
`Confined` variant, not the adapter name string. No product execution command
or network permission is added. [S3-B6](s3-model-egress.md) can name one
model endpoint on this same config. The CLI sets it only from `--model-endpoint`.

## Ordering and authority

Before workspace recovery, the Host opens the original confined session inert.
The lifecycle layer first kills and proves the previous recorded cgroup empty.
The Host reconciles execution evidence and original outbox receipts before
resuming an acknowledged command. It settles retained effect receipts or proven
non-release from the frozen request before scheduling Pi; a captured result
without a Host receipt remains uncertain. Stop delivery reconciles lost work
acknowledgements before closing the bridge. Missing initialized control state is an error,
not permission to create a fresh Pi database. Effect callbacks run against the
same Host and repeat binding/generation checks. Existing op-v1 identities,
frozen deadlines and Linux receipt replay remain authoritative.

Pi snapshots are diagnostic observations. `runtimeIdle` or command completion
cannot approve a plan, request verification, confirm a stop, or certify OS
quiescence. Public runtime-observation admission retains the Pi restrictions.
Only the private Rust supervisor path can record stop completion, after bridge
termination proof and settlement of all workspace effects. Those commands are
stored as `host_supervisor` (`CommandOrigin::HostSupervisor`), not as a Pi
`runtime_observation`. Public admission of that origin is refused, and the
adapter still rejects forged stop, cancel, verification, and quiescence facts.
The termination proof stays on the `piHost` lifecycle record; the origin is what
separates that proof from a Pi observation. An operator stop kills supervised
workspace descendants before delivering abort and stopping the bridge, even when
workspace verification is unavailable. An interrupted effect without a receipt
remains uncertain; killing it does not invent success.

Effect callbacks accept only `file.write`, `process.start`, `process.status`,
and `process.cancel`. Any other method is rejected before either Linux mapper
runs. Each effect's deadline is half of the 60-second bridge wall
(`BRIDGE_WALL` / policy `wallSeconds`, and the Linux ledger's 60-second
ceiling), so one tool can settle inside the wall instead of racing the watchdog.
The effect deadline stays 30 seconds when a frozen `bridgeWallSeconds` (1200 by
default) lengthens the bridge watchdog of a mission open.

Read-only `mission status` exposes `piHost` (generation, lifecycle, observation
and observation timestamp) beside `linuxExecutionEffects`. These are last-saved
observations, not a claim that a process is currently alive or dead. Inspection
takes no owner lock and does not reconcile. Schema v10 adds one diagnostic table;
historical inspection remains read-only and forward upgrades retain old rows.

## A host killed during a turn

`unsettled_turn` and `execution_uncertain` can describe the same crash. A
SIGKILL leaves `pi.live.run` set, because `endRun` never ran, and it can leave a
Linux effect that was released with no receipt. The reason recorded is decided
from the stored rows at the next open. It does not depend on what the dead host
held in memory or on how the kill was timed.

The open proves the dead generation's cgroup empty, then asks the bridge for
`pi.live.run`. With a run open, the turn is `unsettled_turn` when a tool of the
mission is stuck: not superseded, no receipt kept, and released, entered,
running or already quarantined. `mark_linux_released` commits the GO marker
before GO is written, and the row stays `prepared` until the entry is reported,
so the marker is the test and the entry report is not. The reconcile
quarantines on the same condition. The fact is recorded before the reconcile
and before any replay, as `host_supervisor`, with the turn in its supervisor
receipt and no content digest.

**Precedence.** When a run is open and a released effect has no receipt, the
open turn is recorded and `execution_uncertain` is not. The reconcile still
quarantines the effect to `uncertain`. It stays in `linuxExecutionEffects` and
keeps `executionBlocked` true until an operator settles it under proof. The
first recorded reason stands, since `needs_attention` admits no second one.
`execution_uncertain` is recorded when no turn was recorded at the open: no run
was open, the bridge could not be opened, or the only unresolved row is an
intent with no GO marker whose leaf could not be proved empty.

The turn goes first because of what each fact keeps. Both reasons name the
prior phase as `permittedRecoveryTarget`, and neither opens a way back to it, so
neither is the laxer one. Policy refuses explicit recovery under both while the
effect is unresolved. The confined adapter refuses an operator's explicit
recovery before policy is asked, under every reason, because it certifies no
mission fact (`validate_admission` in `execution/adapter.rs`).
`unsettled_turn` carries the turn. `execution_uncertain` carries no receipt, and
recording it first would drop the only durable note that Pi still holds an open
run. The exit from `unsettled_turn` is cancel, then `confirm_cancelled` on a
fresh cgroup proof. The quarantined effect keeps its unknown outcome through
that cancel. The cancel can also be the first thing the next process does. The
stop then quarantines a released or entered writer row itself, and the same
pass confirms when it proves the leaf empty, with no uncertainty fact recorded.
For a row with no entry report, the supervisor of the dead host also has to be
gone, since it can still start the writer. Without that proof the mission stays
in `cancelling` and the cancel can be asked again. A pause does not do this and
stays blocked.

One row per point at which the host can be killed, for a mission with no model
endpoint. The names in the first column are the `crash_at` barriers.

| Host killed | Stored at the next open | Reason | Work sent on recovery | `permittedRecoveryTarget` |
| --- | --- | --- | --- | --- |
| Before the submit reaches Pi (`bridge-live`) | no run, no effect row | none | the first send | none |
| Submit accepted, not acknowledged (`pi-before-ack`) | run open, no unsettled effect row | none | no new submission: Pi's stored receipt is acknowledged and the run resumes under the same command id | none |
| Intent committed, not released (`prepared`, `ready`) | run open, row `prepared`, no GO marker | none. The reconcile proves the leaf empty and settles the row `not_applied` | as above. The replayed start is refused and never launched | none |
| Released, entry not reported (`released`, `go`) | run open, row `prepared` with the GO marker | `unsettled_turn` | none. `recover` returns `execution_blocked` before any dispatch | prior phase |
| Entered or running (`entered`, `running`) | run open, row `entered` or `running` | `unsettled_turn` | none, as above | prior phase |
| Result captured, receipt not stored (`result`) | run open, row entered, no receipt | `unsettled_turn` | none, as above | prior phase |
| Receipt stored (`receipt`, `completed`) | run open, receipt kept | none. The reconcile completes the row from the kept receipt | no new submission. The replay returns the original receipt | none |

In the three `unsettled_turn` rows the reconcile moves the row to `uncertain`
after the fact is recorded, and the mission stays blocked. The decision is
`dead_generation_turn_unsettled` in `service/pi_dispatch.rs`, called from
`note_unsettled_dead_generation` at the open.

A mission with a model endpoint is stricter. With a run open and no stuck tool
it is still `unsettled_turn` unless the dead generation itself kept a receipt:
a model stream may have died mid-turn, and a receipt from an older generation
says nothing about that. Two more routes record `unsettled_turn` without
reading the ledger. The inspect after the open fails, and the turn is recorded
as `unreadable`. Or a later first send is refused as busy by a bridge whose
previous generation was proved dead, and the turn is that request id.

## Conformance and current limits

The Host-driven suite uses a seeded awaiting-plan-approval database fixture,
then normal operator admission, dispatch and polling. It does not use FakeRuntime
or call PiBridge directly. Planning observations/S4 are outside this slice.

`execution-confinement` runs `pi_host_dispatch` and retains
`pi-host-dispatch.log`; missing prerequisites fail without an unconfined fallback.
The suite covers writes and process handles, cancellation, pause with an
unverified workspace, [operator-stop admission past a busy pending row](s3-pi-stop-admission.md),
protected-path denial, authority rejection, adapter
mismatch, receipt replay, and Host SIGKILL at bridge-live, pre-ACK, prepared-effect
and receipt barriers, including process-start/result crash cases. Each boundary
pins its outcome: bridge-live, pre-ACK, prepared non-release, and a persisted
receipt recover; a running process and a result captured before the receipt stay
in `needs_attention`. `sigkill_windows` kills the host on each side of one
process release (`ready`, `released`) and of its entry report (`go`,
`entered`), and asserts the exact reason, its fact and receipt, the effect row,
that nothing was sent, and that cancel settles on a fresh proof. Pre-ACK can
still be before the tool write; recovery then performs that write once. Every boundary fails if a write is repeated or if
`process.marker` is missing or appended. Pause proves the workload's descendants
stopped: the heartbeat freezes and `executionBlocked` is false. The existing
B1–B4 suites remain enabled.

The faux provider selects write/process script responses from the durable
conversation transcript. Its process-local response queue otherwise resets on
reopen and emits a fresh tool call after the original receipt is replayed.
This narrow TypeScript test-fixture correction is the approved exception to
#148's Rust-only scope; the production implementation remains Rust. The
no-repeat assertion remains intact. Acceptance rests on the CI evidence recorded
below.

The suite also covers Host-driven forbidden file/socket/child-process probes,
stale and foreign effect bindings, and hung-extension stop/recovery. After a
`cancellation_timeout`, the mission stays `Cancelling` with bridge termination
already proven until an inert reopen confirms the stop. The negative
probe uses a test-only trusted launcher that adds two read-only fixture mounts;
all production confinement arguments remain intact. Accepted in #150 (`fc7a9e4`,
2026-11-04) after all 7 CI checks passed, including `execution-confinement` with
the `pi_host_dispatch` suite. It stays credential-free and non-default.
[Follow-up #151](s3-bridge-cgroup-retention.md) bounds retained bridge cgroup
leaves without deleting current recovery identities.

The 60-second bridge wall deadline, 256 MiB and 64-task limits are conformance
budgets. A mission open whose freeze has `bridgeWallSeconds` uses that
generation wall (1200 seconds by default). Forwarded effects still use half of
the 60-second conformance wall, so each effect deadline stays 30 seconds. A stopped session cannot be replaced within the same owner generation; a
later Host reopen uses a new generation.
A finished mission (terminal phase, superseded attempt, or a binding that no
longer matches) gets a proven `stop()` and is removed from the live session
map. That release does not open a replacement in the same generation. Pause is
not finished: its stopped session stays so this generation cannot start another
bridge. The current cgroup leaf remains because recovery needs its identity.
[Follow-up #151](s3-bridge-cgroup-retention.md) retires obsolete leaves only
after durable handoff and fresh emptiness proof, retaining lifecycle evidence.
The compiled source-tree lookup is retired. The host passes
`ConfinedPiConfig.runtime`, and confinement mounts that validated root.
`config.policy` still selects the trusted native policy library. See
[the relocatable install](s3-pi-runtime-install.md). `test/bridge-child.ts`
remains the conformance entry. These APIs are not an installed production
runtime contract.

Local validation: Rust formatting, feature-enabled Clippy and default workspace
tests. Real OS conformance requires CI's delegated cgroups and exact runtime pins.
