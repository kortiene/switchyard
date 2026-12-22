# Rig R1 feasibility prototype

Issue #261, tracker #260. This directory is an experiment. It is not product
code, it is not a member of the Switchyard workspace, and nothing in the
Switchyard workspace depends on it.

The question it answers: can Rig 0.47.2's host-driven loop (`AgentRun`) be
run as a driver process under a Host that owns every effect, and recover
after a crash without losing or repeating a write? It runs forty-one
experiments against two real processes (the fifteen the issue asks for,
three extras, twelve added by revision 2 and eleven added by revision 3) and
reports what was observed, including where the answer is "no" or "unknown".
One of the forty-one, k35, records a known limit and not a guarantee.
A forty-second, x42, is exploratory: it starts neither process and feeds
hand-written replies through Rig's own decoders, offline.

Revision 2 followed an independent review of the first version. It changed
the protocol where the review showed a write could be repeated or a mission
falsely completed (tool-task identity, checkpoint custody, completion, the
end of the ledger, the driver's environment) and added twelve experiments,
r19 to r30.

Revision 3 followed a second independent review, and is the last. It fixed
a cancellation that never settled when an effect was mapped and not started,
made `rig-host cancel` refuse what no run would record, holds a model turn
back until the effects of the turn before it have receipts, keeps a driver's
completion report from releasing a blocked mission, records which build
served each generation, and turns a head record whose content cannot be
parsed or disagrees with the log into a recorded block instead of a Host
failure. It added eleven experiments, r31 to r41. k35 among them asserts
what was measured as a limit: a ledger that loses its last record together
with its head record, or is restored from an earlier copy, is read as clean
and the write is repeated.

A third independent review read revision 3. No source changed after it:
the prototype had reached its time limit. This file was corrected where a
sentence said more than was measured, and what that review found is listed
as limits under "What this prototype does not show". The first of them: a
cancel the Host has recorded is lost if the Host dies before its next
record, and the mission then completes.

Rules were tested by planting faults: take one rule out, run the suite, see
whether an experiment fails. The evidence lists every planted fault with its
result, including the ones that still pass. Not every rule has a fault
planted for it, and a rule with no fault planted is not shown to be tested.
Of 19 further faults the third reviewer planted in the rules of revision 3,
7 pass every experiment and every test.

Nothing here claims exactly-once execution: the claims are the ones the
experiments state, on a stand-in Host.

Everything a model or provider does here is SIMULATED: a deterministic
scripted stub, no network, no endpoint, no key. The one effect is real but
synthetic: appending a line to a fixture file.

## Discarding the experiment

```
rm -rf experiments/rig-r1
```

That is the whole removal. The root `Cargo.toml`, the root `Cargo.lock`,
`crates/`, `tools/`, `scripts/`, `docs/` and `.github/` are untouched by it.

## Pins and toolchain

| What | Value |
|---|---|
| `rig-agent` | `=0.47.2`, `default-features = false` |
| `rig-core` | `=0.47.2`, `default-features = false`, `features = ["test-utils"]` |
| Upstream source read | `https://github.com/0xPlaygrounds/rig`, tag `v0.47.2`, commit `681638ff4d5d9dc84b115568947da9396a055a5c` |
| Rust toolchain | `1.99.1` (`rust-toolchain.toml`), the same as the Switchyard workspace |
| Edition, resolver | 2024, resolver 3 |
| Lockfile | `experiments/rig-r1/Cargo.lock`, independent of the root lockfile |
| `unsafe` | forbidden in every crate of this workspace |

Features removed by `default-features = false`: `rig-agent/derive` (the
`rig-derive` proc macros) and `rig-core/derive`, `rig-core/rustls`. No
provider client feature, HTTP client, TLS stack or async runtime is enabled.

`rig-core/test-utils` is enabled for one reason: it exports `MockScript` and
`MockFrame`, the scripted completion wire that upstream's own host-driven
fixture (`tests/fixtures/agent_run_stepper`) uses. Without it a driver would
have to implement Rig's `Wire` trait for a real provider format, which is
not what this experiment is about.

## Build and replay

```
cd experiments/rig-r1
cargo build --locked                              # the default build of everything
cargo test --locked -- --test-threads=1           # unit tests + one test per experiment
./run-experiments.sh /some/output/directory       # all experiments, machine-readable results
```

There are two builds of `rig-host` and `rig-driver`:

| Build | Command | Where | What it is |
|---|---|---|---|
| default | `cargo build --locked` | `<target>/debug/` | No fault point, no fault variable read, no way round the Host's model gateway. The driver is started with an empty environment. |
| fault | `cargo build --locked -p rig-r1-host -p rig-r1-driver --features rig-r1-host/fault-injection,rig-r1-driver/fault-injection --target-dir <target>/faults` | `<target>/faults/debug/` | The same code with the named fault points and probes compiled in. Used by an experiment only for a run that arms one. |

Both are built before any experiment runs. Under `cargo test` the harness
runs the two `cargo build --locked` commands itself, into the target
directory its own executable is in. `run-experiments.sh` runs them into the
target directory `cargo metadata` reports. Either way `CARGO_TARGET_DIR` is
honoured. A run that arms no fault uses the default binaries. Both builds
report the same runtime
fingerprint: a mission crashed under the fault build resumes under the
default build, which is what the experiments do.

One experiment:

```
cargo test --locked -p rig-r1-harness --test experiments e07 -- --test-threads=1
./run-experiments.sh /some/output/directory --only e05,e06,e07
./target/debug/rig-experiments --list
```

Static checks:

```
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
```

`run-experiments.sh` writes into the directory it is given:

| File | Content |
|---|---|
| `results.json` | schema `rig-r1.results.v1`: every experiment with status, every check with its actual and expected value, observed values, limits, what was simulated |
| `summary.txt` | one line per experiment |
| `environment.txt` | toolchain, host, lockfile digest, git HEAD |
| `<id>/report.json`, `<id>/experiment.log` | one experiment: every command run, every check |
| `<id>/<case>/state/` | the state directory of one case as the processes left it: ledger, checkpoint, fixture, provider request log, frame trace, diagnostics |
| `<id>/<case>/faults/` | the markers that prove a fault point was reached |

A check that fails makes its experiment `FAIL` and the run exit 1. A
scenario that panics or cannot be set up is a `FAIL` with a report too, and
the remaining experiments still run; `results.json` is written either way.
Nothing is retried. The experiment tests need no network and no privileges.
The forty-two experiments take about a hundred seconds together. Most take
under four seconds; the longest are r22 (about ten seconds: ten crash
windows), e10 (about seven: one of its cases waits longer than the Host
waits for a driver to close), r27 and e11.

By hand, without the harness (the fault build, because a fault is armed):

```
cargo build --locked -p rig-r1-host -p rig-r1-driver \
  --features rig-r1-host/fault-injection,rig-r1-driver/fault-injection --target-dir target/faults
./target/debug/rig-host init --state /tmp/s --mission missions/base.json
RIG_R1_FAULT_DIR=/tmp/s-faults RIG_R1_HOST_FAULT=host.effect.after_receipt_commit.kill_driver \
  ./target/faults/debug/rig-host run --state /tmp/s   # exit 12: driver lost
./target/debug/rig-host run --state /tmp/s            # generation 2, default build, exit 0
./target/debug/fixture-verify /tmp/s/fixture/target.log   # exit 1 if a key is written twice
```

## Design

```
            rig-host  (Host stand-in, links no Rig crate)
            |  ledger: fsync'd, hash-chained, append-only JSON Lines + head record
            |  model gateway  ->  provider stub (SIMULATED) -> provider/requests.log
            |  executor       ->  fixture/target.log  (the one real effect)
            |
   JSON Lines over the child's stdin/stdout, binding on every frame
            |
            rig-driver  (the only crate that links Rig)
               Rig AgentRun stepped by next_step / model_response / answer
               checkpoint: driver envelope line + Rig's own serialization line
```

Five crates:

| Crate | Role | Links Rig |
|---|---|---|
| `rig-r1-common` | wire frames, RFC 8785 canonical hashing, identities, fault points, durable file helpers | no |
| `rig-r1-fixture` | the fixture append, the independent counter (`fixture-verify`), the provider stub | no |
| `rig-r1-host` (`rig-host`) | ledger, generations, admission, authorization, effect identities and receipts, model gateway, cancellation | no |
| `rig-r1-driver` (`rig-driver`) | steps `AgentRun`, owns the checkpoint, forwards every model and tool call to the Host | yes |
| `rig-r1-driver` (`rig-wire-probe`) | a second, separate binary for x42 only: hand-written OpenAI replies through `rig_core::wire::decode_reply` and `AgentRun`. `rig-driver` refers to none of it | yes |
| `rig-r1-harness` (`rig-experiments`) | the experiments | no |

### Rules the prototype holds itself to

* **The Host decides everything with an effect.** The driver asks
  (`model.request`, `execution.request`) and reports (`run.completed`,
  `run.blocked`, `abort.settled`). An event is an observation; the Host
  applies its own guard before it changes mission state.
* **Persist, then act.** The driver stores its checkpoint before each model
  request and stores the tool-task mapping before each dispatch. The Host
  appends and fsyncs a ledger record before each step it takes.
* **Identity excludes generation.** `operationId` is derived exactly as in
  `docs/rust-first/runtime-protocol.md`
  (`op-v1:` + SHA-256 of the canonical array of
  `switchyard.exec.v1`, attempt, session, tool task, effect key). The tool
  task identity is derived from durable position only (`tt-v2:` + SHA-256
  of the canonical array of `rig-r1.tool-task.v2`, session, request id,
  model turn, slot in the turn). No value Rig mints is part of it: Rig
  0.47.2 replaces a missing or repeated provider call id with a random one.
* **The Host is the judge of an effect request.** It derives the tool-task
  id itself from the stated position and compares the tool and the arguments
  with the tool call at that turn and slot of the model response it recorded
  at its own gateway. A request that matches no recorded call is refused as
  `unauthorized_effect`; a position already bound to other content is an
  `operation_conflict`.
* **How the driver learns the position.** The turn is Rig's public
  `AgentRun::turn()`. The slot is the index of the call among the tool calls
  of the response as the driver's transport received it. Rig 0.47.2 has no
  public accessor for a pending call's index, so the driver matches the
  calls Rig yields to the open slots in order, by tool and arguments; it
  reads no non-public field. That Rig yields in response order, also after a
  restart with some calls answered, is shown by r19 and is not a documented
  guarantee of Rig.
* **A completion is checked against six things, and no more.**
  `run.completed` is accepted only when the Host's own record holds an
  acknowledged submit, the model turns of the submitted request (at least
  one) answered in order, no model request of another request id, a last
  turn with no tool call, an effect on record for every recorded call of a
  catalog tool, and no effect that is not completed.
  Otherwise the mission is blocked as `completion_not_corroborated`. A
  mission that is already blocked is not released by the report: it is
  recorded as `completion_refused` and the phase stays (r34). The Host does
  not compare a receipt with what the driver handed the model, and it does
  not read the tool results inside a later model request; it hashes the
  request.
* **A turn waits for the effects of the turn before it.** The model request
  of turn N+1 is answered only when every tool call the Host recorded for
  turn N has a completed effect. Otherwise it is refused as
  `effects_unsettled`. The refusal blocks nothing by itself: the driver of
  this prototype then reports its own block (r33), and a driver that asks
  again once the receipts exist is answered (r37). Inside one turn
  the Host does not order effects: a driver can ask for slot 1 before slot 0
  and both are applied in the order asked (measured in r33).
* **A cancel is recorded or refused.** `rig-host cancel` leaves a request
  that a Host serving the mission records. For a mission that is blocked,
  completed or cancelled, or whose ledger tail is lost, it writes nothing
  and exits 14. A request left while the mission ran, and found by a start
  that blocks, is recorded as `cancel_refused`. A blocked mission cannot be
  cancelled; the stand-in has no operator command for that state. Recorded
  is not stopped: the Host writes the cancel command and the `cancelling`
  phase as two records, and a Host that dies between them loses the cancel
  (see the limits below).
* **Effect states.** `mapped` (identity and payload durable, provably not
  started) → `applying` → `completed` with a receipt, `not_applied`, or
  `uncertain`. On restart `applying` becomes `uncertain` and is never applied
  again; `mapped` is dispatched under its original identity, or withdrawn as
  `not_applied` once the `cancelling` phase is on record (r31).
* **Every frame is fenced.** A request, event or result that does not carry
  the current generation's exact binding is refused before anything about it
  is read: `stale_generation` first, then `binding_mismatch`.
* **Model requests are counted where they leave.** Rig's `Transport` is
  implemented as a call to the Host. The Host records the intent, then the
  provider stub counts the physical request in its own log, then the Host
  records the answer. An answered request is replayed from the ledger, never
  sent again. An attempt with an intent and no outcome is `uncertain`; whether
  it may be sent again is frozen policy, off by default.
* **Faults are real, and not in the default build.** A fault point is a
  named place in the real code path. Armed with `kill`, the process writes a
  marker and delivers `SIGKILL` to itself. Points exist only in a build with
  the Cargo feature `fault-injection`, where they are armed through
  `RIG_R1_HOST_FAULT`, `RIG_R1_DRIVER_FAULT` and `RIG_R1_FAULT_DIR`. The
  default build reads none of these and has no point (r29).
* **The driver starts with a cleared environment.** The Host passes no
  variable of its own. The fault build passes the two fault variables and
  nothing else.

### The checkpoint

`<state>/driver/checkpoint.jsonl`, two lines, mode 0600:

1. the driver's envelope: schema `rig-r1.checkpoint.v2`, version, a
   fingerprint (driver build, protocol, exact Rig crate versions, Rig's
   `RUN_FORMAT`, digest of the frozen mission, digest of the tool catalog),
   the binding, the state id of the state directory it belongs to, the
   newest generation that opened it, the admitted submission, the tool-task
   map keyed by `turn:slot`, the size and SHA-256 of line 2, and a digest of
   the envelope itself;
2. Rig's own `serde` serialization of `AgentRun`, byte for byte.

The Host keeps custody of which checkpoint is current. Every save is:

1. the driver writes the new checkpoint to `.checkpoint.jsonl.pending` and
   fsyncs it;
2. the driver sends `checkpoint.record` with the sequence and digest of the
   new file, the sequence and digest of the one it builds on, and the state
   id;
3. the Host refuses it unless it carries this state directory's id and
   builds on exactly the checkpoint the Host last recorded; otherwise it
   appends `checkpoint_anchor` to its ledger and answers;
4. the driver renames the pending file into place.

Every later `model.request` and `execution.request` names the checkpoint it
was made from, and the Host refuses one that is not its recorded anchor. So
the Host has recorded a checkpoint before any effect that depends on it is
dispatched.

On open the driver settles a pending file against the anchor the Host gives
it (rolls it forward if it is the recorded one, removes it otherwise), then
checks, in order: envelope schema and version, envelope shape, the
envelope's own digest, the digest of line 2, the fingerprint, the binding,
the generation fence, and last lets Rig deserialize its own line (Rig
refuses another format number and any unknown key). Its first save is the
fence, and that is where the Host judges what was loaded. A checkpoint that
is older than the record is refused as `stale_checkpoint`, one of another
state directory as `foreign_checkpoint`, one that differs as
`checkpoint_mismatch`. The mission is then blocked for attention with its
state retained; nothing is replayed and the file is not changed.

What this costs: a checkpoint restored from a backup used to resume and now
blocks, and the stand-in has no operator command to accept one. The ten
process-kill windows of the save itself (r22) all resume.

### Why a JSON Lines ledger and not SQLite

Every crash case here is stated as "this transition was durable, that one
was not". With one appended, fsync'd record per transition, a named crash
point is "record N is present, record N+1 is not", and the ledger dump is
the evidence. It also keeps SQLite and a C build out of an experiment whose
dependency inventory is a deliverable. It is not Switchyard's ledger and
proves nothing about it.

Each record carries its own digest and the digest of its predecessor. A
separately written and fsync'd `head.json` names the sequence and digest of
the last record. On open: a log one valid record past its head is an append
whose head update did not happen and is kept; bytes after the last newline
with the head in agreement are a torn append, dropped and recorded as
`ledger_torn_tail`; a log that ends before its head, a last record that does
not verify, a missing head, a head whose content does not parse, or a head
that names a record the log does not hold in that place is a lost tail,
recorded as `ledger_tail_lost` with the damaged bytes set aside in a
quarantine file.
After a lost tail every open effect is `uncertain` and the mission is
blocked; nothing is applied again. A record of an unknown type is an error,
not something to skip, and so is a head file that exists and cannot be
opened (a directory in its place, no read permission): the Host fails with
exit 3. This is detection only. The head record is not authenticated, and
there is no repair.

It detects a loss only while the head record survives. The head is written
right after the record it names. Storage that loses both, or a state
directory restored from an earlier copy, leaves a log and a head that agree
with each other, and the Host reads that as a clean ledger. If the record
lost was `effect_applying`, what remains says the effect is `mapped`, and it
is applied a second time under the same operation id (measured, k35). The
durability of the last record is a requirement on Switchyard's real ledger.
It was not tested here.

## The experiments

Each is a named test in `crates/harness/tests/experiments.rs` and a function
in `crates/harness/src/scenarios/`. Each starts from a fresh state directory.

| Id | Experiment | Method |
|---|---|---|
| e01 | Normal mission completion | Three-turn mission, no fault. Ledger, Rig's counts, provider log and fixture counter must agree. |
| e02 | Duplicate admission, identical payload | The driver sends one `execution.request` twice; the Host sends one `runtime.submit` twice. One effect, the original receipt both times. |
| e03 | Reused identity, conflicting payload | Same identities with other arguments or other content. Rejected (`operation_conflict`, `command_conflict`), nothing written. |
| e04 | Crash before effect dispatch | SIGKILL the driver after its mapping is stored and before it asks; SIGKILL the Host after `effect_mapped` and before the executor starts. Restart. |
| e05 | Crash after the Host commits, before the driver has the receipt | The Host commits the receipt and SIGKILLs the driver before replying. |
| e06 | Restart from the same checkpoint, new generation | Generation 2 reads the file generation 1 left (by SHA-256), Rig re-issues the same step, no earlier step repeats. |
| e07 | Exactly one fixture write, original receipt | `fixture-verify` counts lines in the fixture file; the receipt delivered in generation 2 equals the one committed in generation 1. Control: a planted duplicate is detected. |
| e08 | Stale-generation rejection | Every frame generation 1's driver sent, plus a forged completion and a forged settled stop, replayed into generation 2; stale and wrong-session requests on every runtime method; opening the checkpoint as an older generation. |
| e09 | Unknown outcome, no blind retry | SIGKILL the Host before and after the write. Both become `uncertain`; a forced resume is answered `execution_uncertain`. |
| e10 | Cancellation during a tool operation | Cancel with the effect held before and after its write; a driver that keeps asking; a driver that ignores the stop; a driver that reports the stop settled while the effect is still open. |
| e11 | Interrupted model request, uncertain usage | Kill the driver or the Host at five points around one model request; one variant with Rig's transport reaching the provider itself. |
| e12 | Incompatible checkpoint | Thirteen altered copies of a real mid-run checkpoint, and another runtime build: fourteen cases. Each refused with a reason; file unchanged. With the right file back the default build stays blocked; the mission completes only under the fault build's test-only forced resume. |
| e13 | Unauthorized tool or endpoint | Forged effect requests, an unadvertised tool called by the model, an extra advertised tool, another model route. |
| e14 | Request accounting | Provider log, ledger and Rig compared in a normal run, across a restart, at the budget, for a retryable failure; the one over-count shown. |
| e15 | Checkpoint size and sensitive data | Bytes at every save of a six-turn mission; a byte bound; canary strings looked for in every store; a redacted export scanned. |
| x16 | Extra: crash around submission admission | Contract rows A3 and A4. |
| x17 | Extra: two calls with one call id | Two calls of one turn that share a provider call id get two identities from position alone. Rig replaces the repeat with an id it mints itself; that id is random and part of no identity. (This is two tool tasks, not contract row D2; see r30.) |
| x18 | Extra: pins and dependency boundary | `Cargo.lock` resolves the pins; the Host's dependency closure has no Rig crate. |
| r19 | Identity from durable position only | Three calls in one turn (a provider id, none, the same id again). Every identity is derived by hand and compared; restart with one call answered and with the response not yet stored; another session id. |
| r20 | A stale checkpoint is refused | For unique, repeated and missing provider call ids: put an early checkpoint back after both effects completed. Refused as `stale_checkpoint`, nothing replayed. With the Host's judgement switched off, the identity layer alone still writes nothing twice. |
| r21 | A sibling's checkpoint is refused | The checkpoint of another state directory with the same mission, attempt and session ids, from a finished sibling and from one stopped at the same step. Refused as `foreign_checkpoint`. With its own checkpoint back the default build stays blocked; the mission completes only under the fault build's test-only forced resume. |
| r22 | Crash windows of the checkpoint protocol | SIGKILL the driver or the Host at five points of a save, at two saves. All ten resume with two writes. Leftover temporary files are removed. |
| r23 | An unsupported completion is refused | `run.completed` in the current generation before any model turn, before any effect, and while an effect is open. |
| r24 | Forged requests for a catalog tool | Eight effect requests the model did not ask for, each refused as `unauthorized_effect` for its own reason. |
| r25 | Wrong payload hash, conflicting model request | `payload_hash_mismatch` and `model_request_conflict`. |
| r26 | An uncertain attempt counts against the budget | The provider receives exactly as many requests as the frozen limit allows when one attempt is uncertain and re-sent. |
| r27 | A lost, altered or removed ledger tail, while the head record survives | The last record altered, removed, cut short, or rewritten with a digest that verifies but does not chain; the head record removed, cut short, or two records behind; a torn append; a kill between a record and its head; a record of an unknown type. |
| r28 | A write racing the stop | An effect past its last cancel check when the stop arrives writes once; the Host records its receipt before it records quiescence. |
| r29 | The default build cannot be armed by environment | The default binaries with the fault variables set; the environment block of the process the Host starts; the variable names looked for in the binaries; the libc functions the driver binary imports (no socket, no process start). |
| r30 | Two effect slots in one tool task | Contract row D2: one call, two effects, one tool-task id, two operation ids; a driver kill between the slots and a Host kill inside the second. |
| r31 | A cancel settles with a mapped effect | The Host is killed between `effect_mapped` and `effect_applying`, then a cancel: one start of the default build ends `cancelled` with no write. Also a Host killed after it wrote the `cancelling` phase record and before it withdrew the effect. A Host killed one record earlier, between the cancel's command record and that phase record, is not a case here; it loses the cancel. |
| r32 | `rig-host cancel` refuses what no run would record | Exit 14 and nothing written for a blocked, completed or cancelled mission and for a lost tail; a request that waited while the mission blocked is recorded as refused, once; arguments `rig-host` does not know are exit 2. |
| r33 | A turn waits for the receipts of the turn before | A driver that invents a tool result instead of asking: the next turn is refused as `effects_unsettled` while the receipt is missing; the driver then stops, so the provider never sees that turn and nothing is written. The same when the effect is on record as mapped but has no receipt (Host killed before it started). Limit measured: two effects of one turn asked in reverse order are applied in that order. |
| r34 | A driver report does not release a blocked mission | `run.completed` after a refused checkpoint record, and before the submit is acknowledged; `run.blocked` after a completion. |
| k35 | KNOWN LIMIT, not a guarantee: a rolled-back ledger repeats the write | The last record and the head record set back together, and a state directory restored from an earlier copy: read as clean, the mission completes, the fixture holds two lines under one operation id. The experiment asserts that this happens. |
| r36 | A request or session not on the recorded checkpoint | Effect and model requests with no checkpoint reference, another digest, an older and a newer sequence; a session opened without recording what it loaded; a record that skips a sequence number. |
| r37 | A turn asked out of order | A turn ahead of the next one, on a fresh mission and mid-mission; the next turn before the effect of the current one. |
| r38 | Two identical calls in one turn | Same tool, same arguments: two effects, two identities, two writes, also across a crash between them. SIMULATED: Rig's yield order reversed for different calls (the driver blocks) and for identical calls (the mission completes). |
| r39 | A failed model attempt is counted | A turn that fails at the provider uses one attempt of the budget; a forced resume returns the recorded failure without another request. |
| r40 | No effect while blocked | After a refused checkpoint record, a new effect request and a request for an effect already mapped are both refused; nothing is written. |
| r41 | Which build served each generation | The Host's record names its own build and what the driver said of its build, per generation, for both builds in turn and for a fault-build driver under a default Host. |
| x42 | Exploratory, SIMULATED and offline: the order in which Rig yields tool calls | Nine hand-written replies in the OpenAI chat-completions and Responses formats, whole and streamed, some with the calls out of index order and some with two identical calls, through Rig's own decoders and `AgentRun`. The order Rig yields is compared with the two orders a Host could read off the raw frames. No Host, no driver, no provider, no socket. Not real-wire evidence. |

### Fault points

Host (`RIG_R1_HOST_FAULT`): `host.model.after_intent`,
`host.model.after_send`, `host.model.after_answer_commit`,
`host.model.after_answer_commit.kill_driver`, `host.effect.after_mapped`,
`host.effect.after_applying`, `host.effect.after_apply`,
`host.effect.after_receipt_commit`,
`host.effect.after_receipt_commit.kill_driver`,
`host.effect.hold_before_apply`, `host.effect.hold_at_write` and
`host.effect.hold_after_apply` (value `gate`: wait for the harness),
`host.checkpoint.before_record`, `host.checkpoint.after_record`,
`host.ledger.before_head.<record type>`, `host.duplicate_submit`,
`host.conflicting_submit`, `host.send_stale_frames`,
`host.resume_when_blocked`, `host.accept_any_checkpoint`.

Driver (`RIG_R1_DRIVER_FAULT`): `driver.submit.before_admit`,
`driver.submit.after_admit`, `driver.model.before_send`,
`driver.model.after_response`, `driver.tool.before_dispatch`,
`driver.tool.after_receipt`, `driver.checkpoint.after_pending`,
`driver.checkpoint.after_recorded`, `driver.duplicate_execution_request`,
`driver.conflicting_execution_request`, `driver.conflicting_model_request`,
`driver.wrong_payload_hash`, `driver.forge_in_catalog`,
`driver.false_completion.before_effect`,
`driver.false_completion.with_open_effect`, `driver.forge_unauthorized_tool`,
`driver.advertise_extra_tool`, `driver.wrong_route=<route>`,
`driver.inject_frames=<file>`, `driver.late_request_after_abort`,
`driver.ignore_abort`, `driver.claim_settled_early`,
`driver.fingerprint=<build>`,
`driver.local_model=<state directory>`, `driver.local_model.after_send`.
Added by revision 3: `driver.invent_tool_result`, `driver.dispatch_reversed`,
`driver.yield_reversed`, `driver.ask_turn=<N>`,
`driver.forge_checkpoint_reference.effect`,
`driver.forge_checkpoint_reference.model`, `driver.open_without_record`,
`driver.checkpoint_skips_ahead`, `driver.refused_checkpoint.before_effect`,
`driver.refused_checkpoint.before_completion`,
`driver.false_completion.before_submit`, `driver.blocked_after_completion`.

A point given the value `kill` (or `kill@N` for the Nth time it is reached)
kills its own process there. The `*.kill_driver` points make the Host kill
the driver. Any other value is a switch the code at that point reads. All of
this is the fault build; the default build has none of it.

`host.resume_when_blocked` stands in for an operator's decision to resume a
blocked mission. It does not clear an uncertain effect or a lost ledger
tail. `host.accept_any_checkpoint` switches the Host's checkpoint judgement
off, so that r20 can measure the identity layer alone.

Host exit codes: 0 completed, 10 needs attention, 11 cancelled, 12 driver
lost (run again to recover in a new generation), 13 session could not be
opened compatibly, 14 cancel refused (`rig-host cancel` only), 3 host
failure, 2 usage (an unknown argument included). Only `rig-host` refuses
arguments it does not know; `rig-driver`, `fixture-verify`,
`rig-experiments` and `rig-wire-probe` ignore them. A harness reports a
process killed by a signal as minus the signal number.

## What this prototype does not show

* It is not the confined product path. No process is confined, no network
  namespace or filesystem scope exists, and a driver could open a socket or a
  file itself. The boundary tested is the Host's request handler. A cleared
  environment is not confinement.
* `rig-core` compiles its provider modules even with every feature off,
  among them a loopback listener, a launcher for `xdg-open` and reads of
  API-key variables. Measured on the built driver (DEPENDENCIES.md in the
  evidence): provider host names and key names are in the binary as strings
  and part of the provider tables is linked; the listener, the launcher and
  Rig's environment reads are not linked, and the driver imports no socket
  or process-creation function from libc. That is what the linker left out
  of this driver, not something a rule enforces, and no test here would
  notice it change. The driver is given no variable and no key (r29).
* Neither the ledger, its head record nor the checkpoint is authenticated.
  The rules catch loss, staleness, a copy from elsewhere and a single-file
  edit. Someone who can rewrite the ledger and its head together is not
  caught.
* A ledger that loses its last record and its head record together, or is
  restored from an earlier copy, is not detected, and a write whose start
  was in the lost record is repeated (k35). That is not only a matter of
  someone rewriting files: storage that loses the last acknowledged writes,
  a snapshot or a restore does it.
* A cancel the Host has recorded is not always acted on. Measured by the
  third review, and not fixed: a Host killed between
  the cancel's command record and the `cancelling` phase record loses the
  cancel; the next start runs the mission to `completed`, with model
  requests and writes after the recorded cancel, and the same cancel
  repeated under the same command id is accepted and ignored. A cancel that
  reaches the driver in the run's last step, and a second cancel under
  another command id while the mission is stopping, are never settled: the
  mission ends `needs_attention(cancellation_timeout)` instead of
  `completed` or `cancelled`. No experiment covers these three.
* Every block is for good. A mission blocked for an uncertain
  effect or model request, a stale, foreign, mismatching or damaged
  checkpoint, a lost ledger tail, an uncorroborated completion, unsettled
  effects or an exhausted budget stays blocked and cannot be cancelled. The
  reason it shows is that of its latest block; a later start that blocks
  again replaces it. The stand-in has no operator command that settles it.
  Three causes come from
  the model and not from damage: a tool call with an empty argument, a call
  to a tool that was not advertised, and a tool argument that is a number
  with a fraction (the canonical form used for hashing refuses it).
* The Host orders effects between turns, not inside one, and it does not
  compare the tool results a driver hands the model with its own receipts.
* The two builds share one runtime fingerprint. The Host records which build
  it is and what the driver says it is; the driver's part is a claim. A
  refused "other build" in e12 is another declared value, not another
  binary.
* Identity by position (turn, slot) is shown on Rig's scripted wire, where
  the calls arrive in response order. On a real provider wire Rig assembles
  the response itself. x42 probes that offline with hand-written replies
  (SIMULATED): for OpenAI chat completions Rig keeps the order in which the
  calls arrive, for the OpenAI Responses format the order of the provider's
  index. A Host that numbers the raw reply would need the same rule per
  wire. No real provider wire was tested, and no such Host is built here.
* The Host does not enforce the mission's turn limit; Rig does. The Host's
  model budget bounds the requests.
* Nested tool tasks are not built. Two calls of one turn with the same tool
  and the same arguments are told apart by order alone (r38 runs them on the
  scripted wire).
* The ledger is not Switchyard's SQLite ledger; durability was tested against
  `SIGKILL` of a process, not against power loss.
* The effect is an append made by the Host stand-in, not a command run by a
  confined worker.
* The provider is a stub. Streaming, partial replies, provider-side
  idempotency and real billing are not modelled.
* It resumes with the same Rig version only. Rig documents that state
  compatibility across versions is not guaranteed.
* It extracts no production trait and changes no runtime selection.
