# Rig R1 feasibility prototype

Issue #261, tracker #260. This directory is an experiment. It is not product
code, it is not a member of the Switchyard workspace, and nothing in the
Switchyard workspace depends on it.

The question it answers: can Rig 0.47.2's host-driven loop (`AgentRun`) be
run as a driver process under a Host that owns every effect, and recover
after a crash without losing or repeating a write? It runs fifteen
experiments (plus three extras) against two real processes and reports what
was observed, including where the answer is "no" or "unknown".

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
cargo build --locked                              # builds everything
cargo test --locked -- --test-threads=1           # unit tests + one test per experiment
./run-experiments.sh /some/output/directory       # all experiments, machine-readable results
```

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

A check that fails makes its experiment `FAIL` and the run exit non-zero.
Nothing is retried. The experiment tests need no network and no privileges.
Each takes under four seconds except e10, which takes about six because one
of its cases waits longer than the Host waits for a driver to close.

By hand, without the harness:

```
./target/debug/rig-host init --state /tmp/s --mission missions/base.json
RIG_R1_HOST_FAULT=host.effect.after_receipt_commit.kill_driver \
  ./target/debug/rig-host run --state /tmp/s          # exit 12: driver lost
./target/debug/rig-host run --state /tmp/s            # generation 2, exit 0
./target/debug/fixture-verify /tmp/s/fixture/target.log
```

## Design

```
            rig-host  (Host stand-in, links no Rig crate)
            |  ledger: fsync'd, hash-chained, append-only JSON Lines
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
  task identity is derived from the persisted run position (session,
  submission, model turn, slot in the turn, call id), because Rig 0.47.2 has
  no durable task id of its own.
* **Effect states.** `mapped` (identity and payload durable, provably not
  started) → `applying` → `completed` with a receipt, `not_applied`, or
  `uncertain`. On restart `applying` becomes `uncertain` and is never applied
  again; `mapped` is dispatched under its original identity.
* **Every frame is fenced.** A request, event or result that does not carry
  the current generation's exact binding is refused before anything about it
  is read: `stale_generation` first, then `binding_mismatch`.
* **Model requests are counted where they leave.** Rig's `Transport` is
  implemented as a call to the Host. The Host records the intent, then the
  provider stub counts the physical request in its own log, then the Host
  records the answer. An answered request is replayed from the ledger, never
  sent again. An attempt with an intent and no outcome is `uncertain`; whether
  it may be sent again is frozen policy, off by default.
* **Faults are real.** A fault point is a named place in the real code path.
  Armed with `kill`, the process writes a marker and delivers `SIGKILL` to
  itself. Points are armed only through `RIG_R1_HOST_FAULT`,
  `RIG_R1_DRIVER_FAULT` and `RIG_R1_FAULT_DIR`; with none set, no point does
  anything.

### The checkpoint

`<state>/driver/checkpoint.jsonl`, two lines, replaced atomically (temporary
file, fsync, rename, fsync of the directory), mode 0600:

1. the driver's envelope: schema `rig-r1.checkpoint.v1`, version, a
   fingerprint (driver build, protocol, exact Rig crate versions, Rig's
   `RUN_FORMAT`, digest of the frozen mission, digest of the tool catalog),
   the binding, the newest generation that opened it, the admitted
   submission, the tool-task map, and the size and SHA-256 of line 2;
2. Rig's own `serde` serialization of `AgentRun`, byte for byte.

On open the driver checks, in order: envelope schema and version, envelope
shape, the digest of line 2, the fingerprint, the binding, the generation
fence, and last lets Rig deserialize its own line (Rig refuses another
format number and any unknown key). Any failure refuses the whole resume and
writes nothing.

### Why a JSON Lines ledger and not SQLite

Every crash case here is stated as "this transition was durable, that one
was not". With one appended, fsync'd record per transition, a named crash
point is "record N is present, record N+1 is not", and the ledger dump is
the evidence. It also keeps SQLite and a C build out of an experiment whose
dependency inventory is a deliverable. It is not Switchyard's ledger and
proves nothing about it.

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
| e12 | Incompatible checkpoint | Eleven incompatible variants of a real mid-run checkpoint, plus another runtime build. Each refused with a reason; file unchanged. |
| e13 | Unauthorized tool or endpoint | Forged effect requests, an unadvertised tool called by the model, an extra advertised tool, another model route. |
| e14 | Request accounting | Provider log, ledger and Rig compared in a normal run, across a restart, at the budget, for a retryable failure; the one over-count shown. |
| e15 | Checkpoint size and sensitive data | Bytes at every save of a six-turn mission; a byte bound; canary strings looked for in every store; a redacted export scanned. |
| x16 | Extra: crash around submission admission | Contract rows A3 and A4. |
| x17 | Extra: two calls with one call id | Contract row D2, and what Rig does with a repeated call id: it replaces the repeat with an id it mints itself, which exists only in Rig's run state. |
| x18 | Extra: pins and dependency boundary | `Cargo.lock` resolves the pins; the Host's dependency closure has no Rig crate. |

### Fault points

Host (`RIG_R1_HOST_FAULT`): `host.model.after_intent`,
`host.model.after_send`, `host.model.after_answer_commit`,
`host.model.after_answer_commit.kill_driver`, `host.effect.after_mapped`,
`host.effect.after_applying`, `host.effect.after_apply`,
`host.effect.after_receipt_commit`,
`host.effect.after_receipt_commit.kill_driver`,
`host.effect.hold_before_apply` and `host.effect.hold_after_apply` (value
`gate`: wait for the harness), `host.duplicate_submit`,
`host.conflicting_submit`, `host.send_stale_frames`,
`host.resume_when_blocked`.

Driver (`RIG_R1_DRIVER_FAULT`): `driver.submit.before_admit`,
`driver.submit.after_admit`, `driver.model.before_send`,
`driver.model.after_response`, `driver.tool.before_dispatch`,
`driver.tool.after_receipt`, `driver.duplicate_execution_request`,
`driver.conflicting_execution_request`, `driver.forge_unauthorized_tool`,
`driver.advertise_extra_tool`, `driver.wrong_route=<route>`,
`driver.inject_frames=<file>`, `driver.late_request_after_abort`,
`driver.ignore_abort`, `driver.claim_settled_early`,
`driver.fingerprint=<build>`,
`driver.local_model=<state directory>`, `driver.local_model.after_send`.

A point given the value `kill` (or `kill@N` for the Nth time it is reached)
kills its own process there. The `*.kill_driver` points make the Host kill
the driver. Any other value is a switch the code at that point reads.

Host exit codes: 0 completed, 10 needs attention, 11 cancelled, 12 driver
lost (run again to recover in a new generation), 13 session could not be
opened compatibly, 3 host failure, 2 usage. A harness reports a process
killed by a signal as minus the signal number.

## What this prototype does not show

* It is not the confined product path. No process is confined, no network
  namespace or filesystem scope exists, and a driver could open a socket or a
  file itself. The boundary tested is the Host's request handler.
* The ledger is not Switchyard's SQLite ledger; durability was tested against
  `SIGKILL` of a process, not against power loss.
* The effect is an append made by the Host stand-in, not a command run by a
  confined worker.
* The provider is a stub. Streaming, partial replies, provider-side
  idempotency and real billing are not modelled.
* It resumes with the same Rig version only. Rig documents that state
  compatibility across versions is not guaranteed.
* It extracts no production trait and changes no runtime selection.
