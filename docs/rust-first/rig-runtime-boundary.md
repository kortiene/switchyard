# Rig runtime boundary: options, proposed contract and recommendation

Status: **proposed**. This is the design record for [#262](https://github.com/kortiene/switchyard/issues/262) (tracker [#260](https://github.com/kortiene/switchyard/issues/260), R1). It decides nothing. It does not extract a trait, add a dependency, change the CLI or the runtime selection, or touch the confined-Pi trial ([#223](https://github.com/kortiene/switchyard/issues/223)). FakeRuntime stays the default.

This revision folds in the prototype measurements of [#261](https://github.com/kortiene/switchyard/issues/261). Its recommendation (section 10) is **continue, with conditions**. It is a recommendation to the [#263](https://github.com/kortiene/switchyard/issues/263) decision, which this record does not make. It does not authorize R2 ([#264](https://github.com/kortiene/switchyard/issues/264), [#265](https://github.com/kortiene/switchyard/issues/265)). R2 stays conditional on an accepted design and on the working issue-to-PR baseline of [#102](https://github.com/kortiene/switchyard/issues/102). Mandatory guarantees remain unproven, so the measurements do not support unconditional adoption.

**The prototype measurements were not yet independently reviewed when this revision was written.** A review of the prototype was in progress and had produced no report. Every measured claim below is the prototype author's, checked here against the result files and the source, not re-run.

Companions: [architecture](README.md), [runtime adapter contract](runtime-adapter-contract.md), [runtime protocol](runtime-protocol.md), [delivery plan](delivery-plan.md), [S3 model egress](s3-model-egress.md), [S3 execution receipts](s3-execution-receipts.md), [S3 Pi host dispatch](s3-pi-host-dispatch.md), [operator model forwarder](../../tools/model-forwarder/README.md).

## How to read this record

Every statement about Switchyard cites `path:line` at commit `3f0851621890de79eca00f70b7e8b98e08f143ed` (`main`, 2026-12-22), or an issue.

Every statement about Rig cites a path at upstream tag `v0.47.2` of <https://github.com/0xPlaygrounds/rig>, written `rig:path:line`. The annotated tag object is `16674aeeb380b91c5c96454d5e266544ff365cc5`. It points at commit `681638ff4d5d9dc84b115568947da9396a055a5c` (2026-12-02, "chore: release v0.47.2 (#3471)"). Nothing about Rig in this record comes from memory.

Every statement about the prototype cites an experiment id (`e01` to `e15`, `x16` to `x18`) or a source path written `proto:path:line`. The path is relative to `experiments/rig-r1/` at commit `d2b9c7e4bdf0631da3326d81123eb8157e2e8c0c`, the head of the local branch `experiment/rig-r1-prototype`. That branch is not merged and not pushed. The result files (`RESULTS.md`, `COMPARISON.md`, `DEPENDENCIES.md`, `GAPS.md`, and one `report.json` per experiment and run) are not in this repository. The appendix says where they were read.

Each claim carries one evidence tag:

| Tag | Meaning |
| --- | --- |
| **MEASURED-B1** | Measured by the #261 prototype. The experiment id follows. The word SIMULATED follows wherever the model and provider were a scripted stub, which is every experiment except `x18`. |
| **MEASURED-B2** | Measured for this record: one dependency resolution (nothing compiled) and one system-call trace. Neither is the prototype. |
| **EXISTING** | Evidence already recorded in this repository or its issues, cited. |
| **READING** | Read from source at the commits above. Not executed. |
| **ASSUMPTION** | Not verified by anyone. |
| `UNTESTED-R1:` | Not measured in R1. The text after the tag says exactly what is missing. It is a gap for the #263 decision. It is not a pass. |

What every MEASURED-B1 result is, and is not (prototype `RESULTS.md`, "Outcome" and "What is simulated, untested or incomplete"):

- The model and provider are a scripted stub. No network, endpoint or key exists.
- "The Host" is the prototype's own stand-in process with a JSON Lines ledger. It is not Switchyard's Host, SQLite ledger, `ExecutionEnv` or supervisor.
- The effect is a real append to a fixture file, made by that stand-in. It is synthetic.
- Nothing is confined. Crashes are `SIGKILL` of a process, not power loss.
- 18 experiments, 728 checks, 0 failed, identical in four runs. This record recomputed those counts from the four `results.json` files.

The x86_64-only confined suites were not run for this record or by the prototype. Both ran on aarch64.

"D1–D8" in this record means the eight decisions of [runtime-adapter-contract.md](runtime-adapter-contract.md). The Sprint-2 confined-Pi design signed on [#166](https://github.com/kortiene/switchyard/issues/166) has its own, different list D1–D9. Where that second list constrains a runtime, this record names it in full as "confined-Pi D1 (credential location)" or "confined-Pi D8 (limits)", with #166 as the source.

## 1. Two questions, kept apart

**Question 1: does Switchyard build a native Rust agent runtime?** This is already decided, and this record does not reopen it. "The native Rust agent runtime is the target that replaces that adapter" (`docs/rust-first/README.md:45`). It is "the long-term target, not an optional later evaluation" (`docs/rust-first/README.md:55`, `:321`). The delivery plan records it as accepted on 2026-10-29 and not implemented (`docs/rust-first/delivery-plan.md:19`).

**Question 2: which code makes the agent's turn-by-turn decisions inside that runtime?** This is the only question R1 examines. Two answers are compared:

- **Option B**: a minimal agent loop that Switchyard writes and owns.
- **Option C**: Rig's `AgentRun`, stepped by a small Switchyard driver.

**Option A** (keep Pi Durable 1.4.0 behind the confined bridge) is not a third answer to question 2. It is the current state, the M1 proof of concept, and the rollback position. Choosing B or C changes nothing in M1 and nothing in a Pi mission (section 8).

A "no" to Option C is not a "no" to the native runtime. It moves the answer to Option B, or defers question 2.

## 2. Options against the same twelve criteria

Option A is Pi Durable 1.4.0, source-built from commit `e65b3b88…` on Node 22.23.4 (`runtime/pi-source/pins.json`), behind the confined bridge. Option B and Option C are both assumed to run as the confined child process proposed in section 6.1, so that only the decision loop differs between them. Column C now carries the prototype's measurements. Columns A and B are unchanged in basis: nobody measured Option B.

| # | Criterion | A: keep Pi Durable | B: Switchyard-owned loop | C: Rig `AgentRun` driven by Switchyard |
| --- | --- | --- | --- | --- |
| 1 | Durable admission and replay | Pi's store admits a submission. The Host deduplicates on the request ID `attempt:command` (`crates/switchyard-core/src/service.rs:1119`) and reconciles by inspect. S2 is GO for the credential-free source-built candidate at `c19a5ea`. **EXISTING** (#96; `docs/rust-first/runtime-protocol.md:59-68`) | Must be written: a runtime-side admission record, replay by ID and payload hash, and inspect answers Known, Absent or Unknown (`docs/rust-first/runtime-adapter-contract.md:68-70`). **ASSUMPTION** | Rig has no admission concept (**READING**, `rig:crates/rig-agent/src/run/mod.rs:368-370`). The prototype driver supplied it in its own envelope: a duplicate submit got the original receipt, changed content got `command_conflict`, and a driver killed just before or just after admit ended with one submission after inspect. **MEASURED-B1** (e02, e03, x16; SIMULATED). `UNTESTED-R1:` an inspect answer of Unknown; an I/O error on a live connection during admit |
| 2 | Effect identity and receipt recovery | `op-v1` is derived from Pi's durable tool task ID and an effect key, and the Host recomputes it and the payload hash (`crates/switchyard-core/src/execution/pi_bridge.rs:432-442`). The S2 identity row passed for the candidate; S3 accepted composed evidence at `65a7ce7` with a faux model. **EXISTING** (#96, #97) | Identity is whatever the loop persists before dispatch. Not built. **ASSUMPTION** | After a kill and a restart in a new generation the driver asked for the same operation ID and got the generation-1 receipt field for field; an independent counter found one line for that operation. **MEASURED-B1** (e04, e05, e06, e07; SIMULATED; stand-in effect). Turn and slot were read from the serialized form of the call, not a public API (x17; `proto:crates/driver/src/main.rs:997-1001`). When the stand-in Host died between starting the write and storing the receipt, the outcome was `uncertain` and nothing was written again (e09). `UNTESTED-R1:` the same proof on Switchyard's `ExecutionEnv` and ledger; nested tool tasks |
| 3 | Cancellation and quiescence | Abort is cooperative. The Host then terminates the cgroup leaf and proves it empty (`crates/switchyard-core/src/execution/confined_pi/mod.rs:622-667`). **EXISTING** (#97; credential-free, x86_64, faux model; not a live drill) | Same Host stop proof if it runs as the same kind of confined child. The in-loop cancel path must be written. **ASSUMPTION** | Accepted, settled and quiescent were three ledger records in that order; a driver that ignored the stop was killed after `cancellation_timeout`; a driver that claimed settled early was not believed. Rig's stored state stayed `ExecutingTools`: Rig has no cancelled state. **MEASURED-B1** (e10; SIMULATED; quiescence means the driver was reaped and no stand-in effect was open). `UNTESTED-R1:` the cgroup stop proof with a native child; a cancel during an in-flight model call; the time to a proven stop |
| 4 | Checkpoint compatibility | Pi owns its session store. The Host freezes an adapter fingerprint and rejects an incompatible reopen (`crates/switchyard-core/src/execution/pi_bridge.rs:111-123`, `:304-326`; `crates/switchyard-core/src/persistence.rs:225`). Live session migration is not promised (`docs/rust-first/README.md:55`). **EXISTING** | Format, version and migration are ours to define and to maintain. **ASSUMPTION** | A new process in generation 2 read the file the killed process left (same SHA-256) and Rig resumed on turn 1 without asking the model for turn 1 again. Rig refused `format: 8` and an unknown key. The driver's own fingerprint refused another `rig-agent` version. **MEASURED-B1** (e06, e12; SIMULATED). Same Rig version only, and the format changed in 0.44, 0.45 and 0.47 with no converter (**READING**, section 8). `UNTESTED-R1:` a resume across two real Rig versions; reloading a finished run |
| 5 | Model and tool authority | Only bundled forwarder tools exist; every effect is an `execution.request` the Host checks; authority keys in a runtime reply are refused (`runtime/pi-source/src/forwarders.ts:1-55`; `crates/switchyard-core/src/execution/pi_bridge.rs:607-630`; `crates/switchyard-core/src/execution/adapter.rs:384-415`). **EXISTING** | Smallest surface: only what we write. **ASSUMPTION** | Four forged effect requests were refused by the stand-in. For a tool that was not advertised, Rig never issued a call and asked the driver for a resolution with reason `UnknownTool`. An extra advertised tool was `catalog_mismatch`; another route was `route_denied`. No effect happened. **MEASURED-B1** (e13; SIMULATED; at the stand-in's request handler). `UNTESTED-R1:` the same refusals with a confined driver; an audit of dynamic loading in Rig |
| 6 | Credential isolation and endpoint control | The runtime speaks plain HTTP to a Host-owned Unix socket. The key lives in the operator-run forwarder, and "Switchyard never holds the key" (`tools/model-forwarder/README.md:3-7`; `crates/switchyard-core/src/execution/confined_pi/egress.rs:25-28`). **EXISTING**. No live call is claimed here. | Can use the same socket and forwarder. Needs its own HTTP/1.1 client and one provider wire format. **ASSUMPTION** | No async runtime, HTTP client or TLS stack in the prototype's lockfile. **MEASURED-B1** (x18). A transport that reached the provider stub from inside the driver was invisible to the Host: 3 provider requests, 0 in the ledger. **MEASURED-B1** (e11 case f; SIMULATED). The provider wire code is compiled into `rig-core` with every feature off (**READING**, `rig:crates/rig-core/src/lib.rs:65`). `UNTESTED-R1:` any credential, any endpoint, any egress control, any real provider wire |
| 7 | Usage accounting and retry behavior | The Host counts model connections at the socket and refuses past the allowance (`crates/switchyard-core/src/budget.rs:522-535`). The forwarder keeps the 40-request count durably (`tools/model-forwarder/README.md:39-44`). Retries are frozen off (`crates/switchyard-core/src/freeze.rs:31-36`). **EXISTING** | We write no retry. Counting stays at the transport. **ASSUMPTION** | With every request passing through the stand-in Host: provider 3, ledger 3, Rig 3 in a normal run; an answered request was replayed from the Host's record and not sent again; an attempt with unknown outcome was not sent again by default; the request past the budget was refused; a failure Rig marked retryable was sent once. Rig's own usage missed a re-sent attempt (provider 3, Rig 2). **MEASURED-B1** (e11, e14; SIMULATED). `UNTESTED-R1:` an HTTP 5xx, a timeout, a partial stream, real billing |
| 8 | Dependency footprint and version churn | Node 22.23.4, TypeScript 7.0.2, five source-built Pi packages, 114 npm lock entries (`runtime/pi-source/pins.json`; `runtime/pi-source/package-lock.json`, counted, **MEASURED-B2**). The published npm package is NO-GO. **EXISTING** (#96) | No new third-party crate is required in principle: `serde_json` and `sha2` are already in the Host tree. **ASSUMPTION** | The prototype driver builds 113 third-party crates: 102 from the two Rig crates with every feature off (the 4 Rig crates included), 8 from `rig-core`'s `test-utils` feature, 3 of its own. **MEASURED-B1** (x18 and the dependency inventory). The feature-off set agrees with this record's own resolution: 113 lockfile entries in both (**MEASURED-B2**). A provider path through Rig's `reqwest` and `rustls` features would add 48 crates, among them tokio, hyper and `aws-lc-sys` (resolved, not built). Ten releases in 145 days, eight of them minor releases with breaking entries (**EXISTING**, upstream changelog) |
| 9 | Async and transport requirements | A Node event loop inside the confined child. The Host crate has no async runtime and no HTTP client (`crates/switchyard-core/Cargo.toml`). **READING** | Blocking I/O is enough. **ASSUMPTION** | The driver ran Rig's model call with a `block_on` on a no-op waker and no runtime, because its transport is a blocking call to the Host that completes without waiting (`proto:crates/driver/src/main.rs:61-63`). **MEASURED-B1** (e01, x18; SIMULATED). `UNTESTED-R1:` a streamed reply, which needs the future to wait; HTTP over a socket; socket I/O under the seccomp filter (section 6.2) |
| 10 | Operational complexity | Two languages, a Node binary and source-built packages inside the sandbox, npm and Cargo pins (`crates/switchyard-core/src/execution/confined_pi/policy.rs:437-566`). **READING** | One Rust binary. **ASSUMPTION** | One driver binary: 6.58 MB release, not stripped; a clean debug build of the prototype took 16 to 18 s with 8 jobs. **MEASURED-B1** (dependency inventory). Operating it under Switchyard's supervisor and confinement is **ASSUMPTION** |
| 11 | Long-term maintenance cost | Tracks Pi upstream. Already designated a proof of concept to be replaced (`docs/rust-first/README.md:45`). **EXISTING** | We own the loop, tool-call validation, history pairing and repair, and each provider wire format. For scale, Rig's `run/` module is about 4,100 non-test lines. **ASSUMPTION** | An upgrade means draining attempts, reviewing the new crate set and rerunning the suite (**READING**). The measurements add three standing duties: keep the identity inputs independent of Rig's private serialized fields (x17), keep "no retry below the Host" as a test on every Rig version (e14 case d), and keep a fingerprint with exact crate versions, because Rig checks only its format number (e12). **MEASURED-B1** (SIMULATED) for the three facts behind them |
| 12 | Migration and rollback | Nothing to migrate. | A new sealed variant, selected only for new attempts (`docs/rust-first/README.md:55`; `docs/rust-first/runtime-protocol.md:133`, `:139`). Rollback is to stop selecting it. **READING** | Same as B (**READING**). The prototype is an independent workspace; the root `Cargo.toml`, `Cargo.lock` and package list were unchanged after it. **MEASURED-B1** (x18 and its root-untouched log) |

What the matrix shows after the measurements:

- No measurement failed. Every measured row is on a simulated model, a stand-in Host and a synthetic effect.
- On criteria 1, 3, 5 and 7 the measured behavior came from the driver's envelope and the stand-in Host, not from Rig. Rig contributed the resumable turn machine (criteria 2 and 4) and the refusal of an unknown tool (criterion 5). The same envelope and Host code would serve Option B.
- B is still ahead of C on criteria 8 and 11. The measurements made that gap more precise, not smaller.
- A is still the only option with evidence on the confined product path.

## 3. One end-to-end trace (Option C)

The trace follows one submission through a model call, a tool request, a receipt, a restart and a cancellation. "Runtime" is the confined child of section 6.1. "Host" is the Switchyard process. Every row is the proposed design. The last column says which prototype experiment measured that step on its stand-in, and what did not transfer.

| Step | What happens | Ledger | Persisted checkpoint | Effect keys | Usage limits | Approvals | Stop proof | Measured |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 0. Open | Host freezes the runtime configuration and the fingerprint (section 6.3), creates the cgroup leaf, the private state directory and the model route, starts the child, and checks `hello`. | Host | Host creates the directory; no checkpoint yet | Host freezes the tool catalog that defines them | Host freezes budgets | Operator, on a digest the Host computes; the runtime takes no part | Host owns the leaf | e12: another build is refused before open (SIMULATED). No cgroup, no directory policy |
| 1. Admit | Host commits the transition and the outbox entry in one transaction, then sends `runtime.submit` with request ID and payload hash. Runtime records the admission in its envelope and writes checkpoint 0. | Host | Runtime writes; Host records its sequence, digest and size | not involved | Host | none: a submission is not an approval | Host | e02, e03, x16 (SIMULATED). The Host-recorded digest is not in the prototype |
| 2. Model call | Runtime steps the run: `CallModel`. It builds the request from the frozen catalog and hands it to the one transport it has, which ends at the Host (section 6.2). Host records the intent and counts it against the allowance before anything is sent. | Host records intent, then outcome | unchanged | not involved | Host. Runtime's own count is a report only | none | Host | e01, e14 case a (SIMULATED), through a Host gateway, not through the socket splice |
| 3. Accept the turn | Runtime passes the response to `model_response`. The run validates tool calls against the advertised set. | no entry | not persisted yet; the new turn is in memory only | not involved | Host | none: the response is untrusted input | Host | e13 case b (SIMULATED) |
| 4. Checkpoint before dispatch | Runtime writes the run and its tool-task map durably, and reports sequence, digest and size. No tool request leaves the runtime before this. | Host records the checkpoint reference | Runtime writes; Host records | not involved | Host bounds the size (section 6.3) | none | Host | e04 case a (SIMULATED): mapping stored, nothing sent, re-requested once after restart. A driver that dispatches first makes e04 fail (mutation M9) |
| 5. Tool request | Runtime steps: `CallTools`. For each call it sends `execution.request` with the tool task ID (section 6.3), the effect key from the frozen catalog, scope, deadline, operation and payload hash. Host checks generation, route and catalog, recomputes `op-v1` and the payload hash, writes the intent, applies through the ExecutionEnv, writes the receipt, replies. | Host: intent and receipt | unchanged | Host derives and owns `op-v1`; the catalog, frozen by the Host, supplies the effect key; the model supplies neither | Host: effect deadline and budgets | none: a tool request cannot approve anything | Host | e01, e02, e03, e13 (SIMULATED; stand-in executor) |
| 6. Receipt | Runtime answers the call in the run. It writes the checkpoint after each receipt and steps on. | Host already holds the receipt | Runtime writes; Host records | unchanged | Host | none | Host | x17 case b (SIMULATED): killed after the first receipt of a batch, the first was replayed and the second applied fresh |
| 7. Restart after the write, before the reply | The child dies after the Host recorded the write and before the reply arrived. Host revokes the generation, terminates and proves the leaf empty, opens a new generation, starts a new child. The child loads the checkpoint. The run re-emits the unanswered call. The same tool task ID gives the same `op-v1`. Host finds the receipt and returns it. Nothing is applied twice. An intent with no receipt is `execution_uncertain` and the mission goes to `needs_attention`. | Host: same intent, same receipt, no new effect row | Runtime reads; Host verifies the digest | Host: unchanged identity across the generation change | Host | none | Host: proof for the old generation before the new one starts | e05, e06, e07, e09 (SIMULATED; stand-in effect). No leaf to prove empty; no Host digest check |
| 8. Restart around a model call | The child dies around a model request. After restart the run re-issues `CallModel` for the same turn. What the Host does depends on its record for that request (section 6.6): nothing recorded, send it; answered and recorded, replay the answer; intent with no outcome, uncertain and not sent again by default. | Host: intent, outcome or uncertainty | Runtime reads the checkpoint before that turn | not involved | Host counts every send. Rig's usage does not | none | Host | e11 cases a to e, e14 cases b and e (SIMULATED), all through a Host gateway that stored the answers |
| 9. Cancel | Operator cancels. Host commits the cancel, sends `runtime.abort`. Runtime stops stepping, records `cancelled` in its envelope, and reports. Host refuses any later effect or model request, stops ExecutionEnv processes, terminates the child, and proves the leaf empty. Only then can `confirm_cancelled` be admitted. | Host | Runtime writes last; Host retains it. Rig's own state is still mid-run | no new effect is admitted after the stop | Host | Operator issued the cancel | Host: cgroup proof. A runtime "idle" or "settled" report is never the proof | e10, five cases (SIMULATED). No process tree and no cgroup proof |

Mechanisms that exist today and that the trace reuses (**READING**): one-transaction transition and outbox (`docs/rust-first/README.md:252`); binding and generation fence, `op-v1` and payload-hash recomputation (`crates/switchyard-core/src/execution/pi_bridge.rs:424-442`); effect route allowlist (`crates/switchyard-core/src/service/pi_dispatch.rs:2013-2019`); existing intent returned or `Conflict` on a hash mismatch, and no rejection after the backend was entered (`crates/switchyard-core/src/service/pi_linux_write.rs:26-91`); connection allowance (`crates/switchyard-core/src/budget.rs:522-535`); stop and proof (`crates/switchyard-core/src/execution/confined_pi/mod.rs:622-667`); host-proved settle (`crates/switchyard-core/src/service.rs:3645-3653`).

Where the other options differ:

| Step | Option A (Pi) | Option B (own loop) |
| --- | --- | --- |
| Checkpoint (1, 4, 6) | Pi's own session store in the private state directory. The Host does not record a digest per step. "Pi commits tool intent before executing it" (`docs/rust-first/README.md:89`). | Same custody and the same envelope as C. Only the run state inside it is ours. |
| Tool task ID (5) | Pi's public Tool API `taskId` (`docs/rust-first/runtime-protocol.md:86`). | Any durable ID the loop writes before dispatch. No private field to work around. |
| Model call (2, 8) | pi-ai client with retries frozen off, one call per connection (`tools/model-forwarder/README.md:53-57`). | Own client; same rule. |
| Cancel (9) | Pi's cooperative abort, then the same Host proof. | Same as C; an own loop can have a cancelled state. |
| Ledger, effect keys, usage limits, approvals, stop proof | Host in every option. | Host in every option. |

## 4. Proposed responsibility boundary

**Proposed.** Switchyard retains, without exception:

- mission state and transitions;
- authorization and approvals;
- the durable ledger and outbox;
- stable effect identities and receipts;
- workspace and process supervision;
- `ExecutionEnv`;
- resource limits and usage policy;
- verification and repair;
- review and publication;
- Git and GitHub delivery.

Rig is evaluated only for:

- the agent decision loop;
- model interaction;
- structured tool requests.

The measurements narrow the middle item. "Model interaction" means building the request and reading the reply. It does not mean carrying the request to a provider. A request that Rig's own transport carried was invisible to the Host (e11 case f, SIMULATED). The transport is therefore Switchyard's (section 6.2).

Parts of Rig that are outside this boundary and stay unused: tool execution inside the runtime, hooks, memory, retrieval, MCP clients, provider-hosted tools (`rig:crates/rig-agent/src/run/spec.rs:32`), Rig's HTTP clients and their features, the `test-utils` feature, the `rig` facade crate, and the futures driver. `rig-memory` is a non-optional dependency of `rig-agent` (`rig:crates/rig-agent/Cargo.toml:30`), so it is compiled but must not be called.

No Rig type crosses the process boundary or appears in the Host crate. The Host sees protocol frames and an opaque checkpoint reference. The prototype kept this: no Rig crate is in its Host stand-in's dependency closure (**MEASURED-B1**, x18). This keeps the Host indifferent to the choice between B and C.

What the Host must not depend on inside Rig, from the measurements (all SIMULATED): Rig's usage numbers (e11, e14), the call IDs Rig mints (x17), the turn and slot fields inside a pending call (x17), Rig's marking of a failure as retryable (e14 case d), and Rig's run state as a record of a cancellation (e10).

**How an untrusted model response is prevented from authorizing work.** A model response is data that becomes, at most, a tool request. Each gate below is Host code that exists today (**READING**) and none of them depends on the loop:

1. A runtime reply that carries an authority key (`verified`, `approved`, `published`, `quiescent`, `missionStatus`, `verification`, `publication`) is refused (`crates/switchyard-core/src/execution/pi_bridge.rs:607-630`).
2. An adapter that does not certify mission facts cannot have one admitted: "adapter has no mission-fact or execution-quiescence authority" (`crates/switchyard-core/src/execution/adapter.rs:384-415`). The proposed variant certifies nothing (section 5.3).
3. Host facts are an allowlist that the runtime cannot reach (`crates/switchyard-core/src/service.rs:2612-2636`, `:3645-3653`). Runtime notifications "cannot set mission state" (`docs/rust-first/README.md:117`).
4. The only frame a runtime may originate is `execution.request` (`crates/switchyard-core/src/execution/pi_bridge.rs:424`), and only four operations are routed; everything else is rejected (`crates/switchyard-core/src/service/pi_dispatch.rs:2013-2019`).
5. The Host recomputes the operation ID and the payload hash, and refuses a mismatch (`crates/switchyard-core/src/execution/pi_bridge.rs:432-442`). A changed payload under one identity is `operation_conflict` (`crates/switchyard-core/src/error.rs:228`).
6. Verification is a Host run. A runtime-reported pass is refused as `verification_not_host_run` (`crates/switchyard-core/src/error.rs:246`; `docs/rust-first/README.md:299`).
7. Plan approval targets a digest the Host computes and the operator confirms (`docs/rust-first/runtime-adapter-contract.md:42`, `:180-190`).
8. Effects run in the Host's sandbox for the workspace, not in the runtime process (`docs/rust-first/README.md:264-268`).

The prototype exercised the same kinds of gate on its stand-in, and each planted fault was caught: forged tools, methods and scopes (e13), a stale generation (e08), a changed payload (e03), an early "settled" claim (e10). **MEASURED-B1** (SIMULATED). That shows the gates can be met with Rig in the driver. It does not test Switchyard's gates.

Rig's own checks (`TurnPolicy::allows`, the advertised-tool guard at `rig:crates/rig-agent/src/run/mod.rs:443-450`) sit in front of these gates. They reduce noise. They are not relied on.

## 5. Proposed sealed contract

### 5.1 `AgentRuntime`

**Proposed.** The D5 sketch (`docs/rust-first/runtime-adapter-contract.md:78-128`) is kept as written. Two additions are proposed for a runtime that checkpoints. The signatures are illustrative. They exist only in this document. This record extracts nothing.

```rust
// Illustrative only. Not code in this repository.

/// What `hello()` reports and the Host freezes into `attempts.runtime_config_json`.
/// Exact versions, because Rig checks only its format number (prototype e12).
pub(crate) struct RuntimeFingerprint {
    pub driver: &'static str,          // the Switchyard driver binary
    pub driver_build: String,          // its build identity
    pub protocol: u32,
    pub engine: &'static str,          // "rig-agent", or "switchyard-loop" for Option B
    pub engine_versions: Vec<(String, String)>, // every engine crate, exact: rig-agent, rig-core, ...
    pub run_format: u32,               // rig_agent::run::RUN_FORMAT, 7 at this tag
    pub checkpoint_schema: String,     // the envelope's own schema and version
    pub lockfile_digest: String,       // SHA-256 of the lockfile the binary was built from
    pub frozen_digest: String,         // tool catalog, run settings, limits, policy, model route
}

/// A claim by the runtime about its latest durable checkpoint. The Host records it.
pub(crate) struct CheckpointRef {
    pub seq: u64,
    pub digest: String,                // SHA-256 of the whole checkpoint file
    pub bytes: u64,
}

/// A report, never a limit decision. The Host's own counters stay authoritative.
pub(crate) struct UsageClaim {
    pub model_requests: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

pub(crate) trait AgentRuntime {
    // D5, unchanged:
    //   hello, open, admit, inspect, abort, quiescence,
    //   next_observation, requeue_observation, close,
    //   and the declared profile functions.

    /// Proposed addition. `None` before the first checkpoint.
    fn checkpoint(&mut self, binding: &RuntimeBinding) -> Result<Option<CheckpointRef>>;

    /// Proposed addition.
    fn usage_claim(&mut self, binding: &RuntimeBinding) -> Result<UsageClaim>;
}
```

Obligations the contract puts on a checkpointing runtime (**proposed**):

1. `admit` is answered from the runtime's own durable admission record, not from the run. `inspect` returns Known, Absent or Unknown from that record. Rig supplies neither. The prototype's envelope did both (x16, e02, e03; SIMULATED).
2. Every `execution.request` carries the `CheckpointRef` of the checkpoint that contains the model turn the request came from. A request without one is refused. `UNTESTED-R1:` the prototype's Host stand-in never read or recorded the checkpoint, so this obligation has no measurement.
3. `quiescence` reports runtime idle and open tool tasks, and never execution quiescence (`docs/rust-first/runtime-adapter-contract.md:72`, `:89`).
4. `abort` distinguishes accepted from settled. Stepping stops at the next step boundary. After an accepted stop the Host answers `stopping` to any effect or model request, whatever the runtime's own state says (e10 case c; SIMULATED).
5. An unknown method is `unsupported_capability`, not a submit (row A8, `docs/rust-first/runtime-adapter-contract.md:145`).

### 5.2 `ExecutionEnv`, owned by the Host

**Proposed.** `ExecutionEnv` stays a Host component. No agent runtime implements it (`docs/rust-first/runtime-adapter-contract.md:58-61`). Today the trait has one method, `apply`, and FakeRuntime is its only implementor (`crates/switchyard-core/src/execution_env.rs:77-79`; `crates/switchyard-core/src/execution/runtime.rs`). The D5 target adds `observe` and `quiesce` (`docs/rust-first/runtime-adapter-contract.md:113-117`). This record proposes no change to those three methods.

Its responsibilities, whichever loop is chosen:

- Derive `op-v1` from the binding, the tool task ID and the effect key (`crates/switchyard-core/src/execution_env.rs:14-32`). Never accept an operation ID from the runtime as given.
- Bind the payload hash to the operation ID. Refuse a changed payload.
- Write the intent before the effect and the receipt after it, in the Host ledger.
- On replay, return the original receipt or the uncertainty. Never apply again (`docs/rust-first/runtime-adapter-contract.md:74`).
- Enforce capability scope, effect deadline and budgets.
- Own the workspace, the process tree and the stop proof.
- Answer `observe` after a crash as Applied, NotApplied or Unknown.

The last item matters more after the measurements. In the prototype, one crash case had written and one had not, and the stand-in's ledger said `uncertain` for both, because it could not inspect the target (e09; SIMULATED). Resolving that is `observe`, and it is Switchyard's work, not Rig's.

### 5.3 Sealed set and declared profiles (D2, #185)

**Proposed.** The native runtime is one new variant of the sealed `RuntimeAdapter` enum (`crates/switchyard-core/src/execution/adapter.rs:12-22`), as the D5 sketch already anticipates (`docs/rust-first/runtime-adapter-contract.md:125`). There is no `dyn` adapter and no project-supplied adapter; [#42](https://github.com/kortiene/switchyard/issues/42) stays deferred.

Each profile function is an exhaustive match, so the variant must declare every profile (`crates/switchyard-core/src/execution/adapter.rs:157-329`). Proposed values, equal to what `Confined` declares today:

| Profile | Proposed value for the native variant | Where `Confined` declares it, in `crates/switchyard-core/src/execution/adapter.rs` |
| --- | --- | --- |
| `RecoveryProfile` | all four fields true | `adapter.rs:167-172` |
| `DispatchProfile.host_owned` | true | `adapter.rs:186` |
| `FactProfile.uncertainty_is_host_fact` | true | `adapter.rs:200-202` |
| `LinuxLedgerProfile` | admits effects, preserves an admitted stop, supervises live effects | `adapter.rs:220-224` |
| `AuthorityProfile` | certifies no mission fact; the Host proves settle | `adapter.rs:289-293` |
| `ExecutionProfile.simulated` | false | `adapter.rs:307` |
| `PlanningToolProfile.admits_writes` | false | `adapter.rs:325-327` |
| Adapter name | a new frozen name, for example `native-rig-v1` (naming is an open decision) | `adapter.rs:147-155` |

If every value equals `Confined`, the Host needs no new branch for the native variant. That is the test of the #185 design: a second real adapter that differs only in its child program and its fingerprint. `UNTESTED-R1:` the prototype's stand-in has no authority profile (D6 row C2), so nothing measured this.

## 6. Proposed runtime mechanics

### 6.1 Process boundary

**Proposed: a separate, supervised, confined child process.** It is a small Switchyard-owned Rust binary that links the loop (Rig's `rig-agent` with default features off, or our own), speaks the existing JSON Lines protocol on stdio (`docs/rust-first/runtime-protocol.md:11-13`), and has no route to a model except the one the Host gives it. It executes no tool. This answers open question 1 of the adapter contract (`docs/rust-first/runtime-adapter-contract.md:227`) as a proposal for the owner.

Reasons:

- The process that parses model output shares no address space with the ledger, the future credential broker ([#222](https://github.com/kortiene/switchyard/issues/222)) or the delivery credentials.
- The existing stop proof is a cgroup proof about a child. An in-process loop has nothing to kill and nothing to prove empty.
- A model response that makes the loop panic or exhaust memory ends a child under frozen limits, not the Host.
- The bubblewrap policy, the budgets and the conformance rows F1–F3 are reused, not redesigned. The adapter contract already says a native runtime in its own process "implements the same wire protocol" (`docs/rust-first/runtime-adapter-contract.md:130`).
- The D6 "Observable shutdown" row requires running "under the Rust process supervisor" (`docs/rust-first/runtime-adapter-contract.md:172`).

The prototype used this shape: a driver process that alone links Rig, and a Host stand-in that links none of it, talking JSON Lines on stdio (**MEASURED-B1**, x18). It worked in every experiment. It was not confined and not supervised by Switchyard.

Alternative considered: step the run inside the Host. It removes the IPC and lets a checkpoint and an effect intent share one SQLite transaction. It costs: the engine's dependency tree inside the Host's trusted base, a provider wire client in the Host, no separate limits, and no stop proof for the loop. It is not proposed.

Packaging (**proposed, open**): the runtime binary is its own Cargo package with its own committed lockfile, outside the root workspace lock, as `runtime/pi-source` keeps its own npm lock today. The prototype did this and left the root lock at 78 packages (**MEASURED-B1**, x18). No `cargo deny`, `cargo audit` or `cargo vet` step exists in `.github/workflows/` at the cited commit (**READING**), so a review process for the new crate set would have to be defined either way.

### 6.2 Model transport, endpoint and credential isolation

**Proposed rule: Switchyard owns the model transport.** The only `Transport` the runtime gives Rig is Switchyard code, and it ends at the Host. Three measured and read facts make this a rule and not a preference:

- A request carried by a transport inside the driver reached the provider stub three times for two turns, the Host ledger recorded none, and Rig's usage reported two (e11 case f). **MEASURED-B1** (SIMULATED).
- After a crash Rig re-issues the interrupted step, and that transport sends again. Nothing on the Host shows the second request (same case).
- The provider wire code is compiled into `rig-core` with every feature off (`rig:crates/rig-core/src/lib.rs:65`). Only the HTTP client needs a feature. **READING**.

So the rule has two halves, and the second is the boundary:

1. The runtime build never enables Rig's `reqwest`, `rustls`, `native-tls` or `tungstenite` features, and a build check refuses an async runtime, HTTP client or TLS stack in its lockfile, as the prototype's `x18` does.
2. Confinement, not the transport code, enforces it: an empty network namespace and one Host-owned route. A cooperative transport in an unconfined process proves nothing. `UNTESTED-R1:` the prototype confined nothing.

**The shape of that route is an open decision.** Two shapes exist. Only the second was measured.

| | Byte route with recorded intent | Host gateway |
| --- | --- | --- |
| What the runtime sends | HTTP bytes it encodes itself, over the Host-owned Unix socket that exists today (`crates/switchyard-core/src/execution/confined_pi/egress.rs:25-28`). Before each connection it sends one protocol frame naming the logical request. | One structured `model.request` protocol frame per logical request. The Host sends it on. |
| What the Host knows | One intent record per logical request, one connection granted per intent, byte counts, close. It does not parse HTTP (`docs/rust-first/s3-model-egress.md:48-54`). | Intent, outcome and the provider's answer for every request. |
| After the runtime dies between the answer and the checkpoint | The Host knows the request was sent and cannot replay the answer. The re-issued request is blocked by default, or sent again and counted if frozen policy allows. | The Host replays its stored answer. The provider is not asked again. |
| Cost | A Rust HTTP/1.1 client in the runtime that uses `read` and `write` only (below). The intent frame is new. | The Host stores provider response bodies. Frames carry whole requests and answers, so the 65,536-byte frame limit must change (section 6.3). It overlaps the host broker of #222. |
| Evidence | The splice and its connection count: **EXISTING** for Pi (#97, x86_64, faux model). With a native runtime: `UNTESTED-R1:` everything. | **MEASURED-B1** (e11, e14; SIMULATED), on the stand-in, with a 1 MiB frame bound. |

Proposed default, for the owner and the architect to confirm or reverse (open decisions O15 and O16 in section 9): the byte route with recorded intent. It reuses the one route that has confinement evidence, keeps provider answers out of the Host's records, and needs no decision from the owners of #222. Its price is a blocked mission in the narrow window where an answer was received and not yet checkpointed. The gateway is the alternative if that price is judged too high. The measured request-accounting results belong to the gateway and do not transfer to the byte route.

Credential isolation is unchanged by the measurements and stays as first proposed: **the native runtime holds no credential.**

- The provider key lives in the operator-run loopback forwarder, which is "not Switchyard" (`tools/model-forwarder/README.md:3-7`). This is confined-Pi D1(b) (credential location), signed on #166 and on `main`.
- The host broker, confined-Pi D1(a), is [#222](https://github.com/kortiene/switchyard/issues/222), deferred to after GA.
- This record changes nothing in [#166](https://github.com/kortiene/switchyard/issues/166), [#167](https://github.com/kortiene/switchyard/issues/167) or #222. Those stay with their owners. The first provider, the spend ceiling and the authorization of any live call are theirs (`docs/rust-first/runtime-adapter-contract.md:228`).

A constraint found while writing this record, which applies to Options B and C equally and to either route shape that uses a socket:

- The bridge seccomp filter denies `sendto`, `sendmsg`, `recvfrom` and `recvmsg` (`runtime/pi-source/confinement/lockdown.c:48-59`), and its comment says the filter is built for a client that uses `write` and `read` (`runtime/pi-source/confinement/lockdown.c:97-102`).
- Rust's standard `UnixStream` writes with `sendto` and reads with `recvfrom`. The same descriptor wrapped as a `File` uses `write` and `read`. **MEASURED-B2** on aarch64 with rustc 1.99.1 (appendix). The filter itself is x86_64-only and was not executed.
- Therefore a Rust runtime must do its socket I/O with `read(2)` and `write(2)` on the descriptor, or the filter must be changed under security review. Common async HTTP stacks are expected not to run unmodified (**ASSUMPTION**: none was tested). The proposal is to adapt the client, not the filter.

Note for the owners of #166 and #167, not changed here: at the cited commit `docs/rust-first/README.md:268` and `:272` still say the runtime process and the bridge hold model credentials, while the forwarder README says Switchyard never holds the key. The signed design on #166 expects those lines to be revisited with the forwarder work.

### 6.3 Checkpoint: answer, envelope, identity, version and size

**The central question of R1 is answered, with limits.** Does Rig 0.47.2 give the host a serializable, versioned run checkpoint, or must the run be rebuilt by replaying a host-recorded transcript?

It gives a checkpoint. No replay of the run was needed.

- **Serializable: measured.** A new driver process in generation 2 read the file the killed generation-1 process left (same SHA-256, 2,559 bytes, sequence 5). Rig deserialized the run with one completion call in it, on turn 1, re-issued the same tool call, and went on to turns 2 and 3. Turn 1 was not asked of the model again. **MEASURED-B1** (e06; SIMULATED).
- **Versioned by one integer only.** `RUN_FORMAT = 7` (`rig:crates/rig-agent/src/run/mod.rs:340`). Rig's deserializer refused a stored run with `format: 8` ("resume refused: the run is format 8, this rig reads format 7") and one with an unknown key. **MEASURED-B1** (e12; SIMULATED; the bytes were planted, no second Rig version was built).
- **Same Rig version only.** Upstream says so (`rig:crates/rig-agent/README.md:88-89`). `UNTESTED-R1:` a resume across two real Rig versions.
- **Not sufficient alone.** Rig's state has no cancelled state, no binding, no generation and no receipts (e10, e08). The driver must add them.

What the first version of this record proposed by reading, and what the measurements did to it:

**1. Persist before dispatch. Kept, and now measured.** No tool request leaves the runtime from a model turn that is not in a durable checkpoint. A driver killed with its mapping stored and nothing sent re-requested the effect once under the same identity (e04 case a). A driver changed to dispatch first made that experiment fail (mutation M9). **MEASURED-B1** (SIMULATED). The rule is also what makes a minted call ID safe (item 4).

**2. The envelope. New, proposed (open decision O19; the architect decides).** The driver wraps Rig's state in an envelope of its own. The prototype's envelope is schema `rig-r1.checkpoint.v1`: one file, two lines, replaced atomically, line 2 being Rig's bytes verbatim (`proto:crates/driver/src/checkpoint.rs:1-15`, `:57-83`). Proposed contents for a production envelope, each with the measurement that shows why it is needed:

| Envelope part | Why Rig's state is not enough | Measured |
| --- | --- | --- |
| Schema and version of the envelope | Rig versions only its own state | e12: envelope version 2, another schema and an unknown field each refused (SIMULATED) |
| Fingerprint with exact crate versions, the run format, the driver build, the protocol and the digest of the frozen inputs | Rig checks only its format number. Two releases that both write format 7 would resume each other's state | e12: a checkpoint stamped `rig-agent` 0.48.0 was refused by the fingerprint, not by Rig (SIMULATED) |
| Binding: mission, attempt, session | Rig has none | e08: wrong-session probes refused (SIMULATED) |
| Generation fence: the newest generation that opened the file | Rig has none | e08: opening again as generation 1 or 2 refused, file byte-identical (SIMULATED) |
| Status, including `cancelled` and a blocked reason | Rig has no cancelled state and would step again if asked | e10: after `cancelled`, Rig's state was still `ExecutingTools`; a later open was refused `stopping` (SIMULATED) |
| The admitted submission: request ID and payload hash | Rig has no request ID and no deduplication | x16, e02, e03 (SIMULATED) |
| The tool-task map: identity, turn, slot, call ID, effect key, payload hash, state, receipt digest | Rig keeps no receipt and no Host identity | e05, e07: the dead driver's file held the task as pending with no receipt digest; generation 2 filled in the original (SIMULATED) |
| Size and digest of Rig's line | Detects a changed or truncated run state | e12: altered and truncated files refused as `checkpoint_corrupt` (SIMULATED) |
| A digest that covers the envelope itself, recorded by the Host | The prototype's envelope has none. A changed envelope field that no check reads is not caught | `UNTESTED-R1:` an altered envelope field; a Host that records and verifies the file digest |

**3. Custody. Kept, proposed.** The checkpoint is a file in the runtime-private state directory that the Host creates and owns. The Host records `{seq, digest, bytes}` and verifies the digest before it lets a new generation resume. The measurements support the file and say nothing about the Host half: the prototype's stand-in never parsed or recorded the checkpoint. `UNTESTED-R1:` the Host-recorded digest and the rule that a checkpoint older than the last dispatched effect is `execution_uncertain`.

**4. Tool task identity. Revised (open decision O4; the architect decides).** The first version proposed request ID, turn and slot, and excluded the provider call ID. The prototype used `tt-v1` over session, request ID, turn, slot and call ID (`proto:crates/common/src/ids.rs:49-67`). Three measured facts decide between them:

- The turn and the slot inside a pending call are not public. The driver read them from the serialized form of the call (`proto:crates/driver/src/main.rs:997-1001`; x17). That ties an identity to field names inside a format upstream says may change. The run's turn number is public (`rig:crates/rig-agent/src/run/mod.rs:89-90`, `:595-598`). The slot is not, and a batch that Rig emits again lists only the unanswered calls (`rig:crates/rig-agent/src/run/mod.rs:94-96`), so a position in it is not the original slot.
- When one turn returned two calls with the same call ID, Rig kept the first and replaced the second with a UUID it minted (x17). That UUID is random and exists only in Rig's run state.
- An identity that includes the minted ID is stable only once the checkpoint holding it is on disk. The prototype was safe because it stores before it dispatches (item 1).

Proposed derivation: `toolTaskId = "tt-v1:" + hex(SHA256(JCS([schema, requestId, turn, slot])))`. The call ID stays out of the identity and out of the effect payload; it is kept in the envelope only to answer Rig. The turn is the public turn number of the model step the driver served. The slot is the call's position in the batch at its first emission, written to the envelope's own map before dispatch; a call that Rig emits again is matched to its recorded slot by turn and call ID. The request ID stays in, because every run restarts its turn counter. `UNTESTED-R1:` this derivation; the prototype measured the serialized-field route with the call ID included. Until an upstream accessor exists, reading the serialized fields is acceptable only behind a test that runs on every Rig version, since the fingerprint pins the exact version for an attempt.

**5. Version lock. Kept.** The fingerprint is frozen into the attempt. A reopen with another fingerprint is an explicit block with state retained (row E1; `docs/rust-first/runtime-protocol.md:133`). **MEASURED-B1** (e12; SIMULATED): eleven altered checkpoints and one other driver build were each refused with a named reason, the file byte-identical, no model request, no write, and the original file then resumed. A Rig upgrade applies to new attempts only: "There is no converter. Finish or discard the runs you parked before you upgrade" (`rig:MIGRATING.md:2292-2298`).

**6. Size. Revised with numbers (open decision O5; the owner decides the limit, the architect the format).** Measured with 1 KiB provider bodies over a six-turn mission (e15; SIMULATED):

| Fact | Value |
| --- | --- |
| Checkpoint bytes after each model response | 3359, 5566, 7774, 9981, 12188, 14396, 15328 |
| Growth per turn | about 2,207 bytes; the provider body is stored twice |
| Finished run as stored | 26,794 bytes, 1.75 times the last running checkpoint, because Rig keeps the transcript and the calls again inside its finished state |
| With a frozen bound of 12,000 bytes | the run stopped as `checkpoint_too_large` with the last checkpoint that fit still in place, and no effect left open |
| Compaction | none; nothing in Rig that was used shrinks the state |

Against the 65,536-byte frame limit of the bridge (`runtime/pi-source/pins.json`; `crates/switchyard-core/src/execution/pi_bridge.rs:232-254`):

- By arithmetic on the measured slope, not by measurement, a running checkpoint passes 65,536 bytes at about the thirtieth model response with 1 KiB bodies. The frozen cap is 40 model requests (`crates/switchyard-core/src/budget.rs:43`).
- Real bodies are larger. The frozen response limit is 1 MiB (`crates/switchyard-core/src/budget.rs:45`), and each body is stored twice. One large answer passes the frame limit in one turn.
- So a checkpoint must never travel in a protocol frame. That confirms the file custody of item 3 and rules out sending checkpoint bytes to the Host without a new transfer mechanism.

Proposed: a frozen maximum checkpoint size per attempt, sized for the finished state and not only the running one. Exceeding it stops the run; it never truncates. Two gaps come with it. The prototype's bound is part of the frozen inputs, so it cannot be raised for a blocked run, and a stuck run has no operator path. `UNTESTED-R1:` the size with the raw provider body dropped, and whether dropping it changes a later step.

**7. Content. Kept, and now measured.** Canary strings planted in the prompt, the tool arguments, the provider answer and the final answer were all found in the checkpoint, in the clear (e15; SIMULATED). The checkpoint is classified like session storage: private to the runtime directory, never in the ledger export, the event log or receipts. Under the gateway shape of section 6.2 the Host's records hold the provider answers too (e15 case c). Redaction in the prototype is applied only on export.

### 6.4 Failure behavior

**Proposed.** Every failure maps to a category that exists today (`crates/switchyard-core/src/error.rs:223-252`; `docs/rust-first/runtime-protocol.md:137`). Nothing here adds a retry. The last column says what the prototype's stand-in did in that situation; all of it is SIMULATED.

| Failure | Host behavior | Category | Measured on the stand-in |
| --- | --- | --- | --- |
| Child exits | Revoke the generation, stop and prove, reconcile | `execution_uncertain` as a Host fact (`crates/switchyard-core/src/service/pi_dispatch.rs:535-546`) when an effect is open | e05, e06: exit reported as driver lost, mission stays running, next generation resumes |
| Frame corrupt or oversized | Close, then reconcile | connection closed | `UNTESTED-R1:` no experiment sends a bad frame between the processes (D6 row F1) |
| Checkpoint format, digest or fingerprint does not match | Block the reopen, retain state | incompatible reopen (row E1) | e12 |
| Checkpoint older than the last dispatched effect | Do not resume | `execution_uncertain` | `UNTESTED-R1:` not built |
| Same operation ID, different payload | No apply | `operation_conflict` | e03 for arguments. `UNTESTED-R1:` scope and deadline |
| Intent without receipt after a crash | No apply; reconcile or block | `execution_uncertain` | e09: both cases `uncertain`, executor not started again |
| Stale generation or wrong binding | Refuse before any read or effect | `stale_generation`, `binding_mismatch` | e08 |
| Model request past the allowance, wall or CPU budget | Stop and prove | `runtime_budget_exhausted` (`crates/switchyard-core/src/service/budget.rs:101`) | e14 case c for the request count only |
| Model request with an intent and no outcome | Not sent again by default; block | uncertainty | e11 case d, e14 case e |
| Model transport error or provider error | The run fails the turn. No retry. The Host decides what happens to the attempt | reported | e14 case d: sent once, blocked, a forced resume returned the recorded failure |
| Run ends in `MaxTurns` or an invalid tool call | Reported as an observation. The mission state does not change by itself | observation only | e13 case b |
| Checkpoint past its frozen size | Stop the run | `runtime_budget_exhausted` | e15 case b, under the prototype's own name `checkpoint_too_large` |
| Abort not settled in time | Escalate through the supervisor | `cancellation_timeout` | e10 case d |

In every row, a non-terminal mission that meets uncertainty goes to `needs_attention` and is never retried as a new operation (`docs/rust-first/runtime-adapter-contract.md:75`).

**The prototype's `mapped` state is not adopted.** Its stand-in records an effect in two steps: `mapped` when the identity and payload are stored, and `applying` immediately before the executor starts (`proto:crates/host/src/state.rs:202-234`). A Host killed at `mapped` applied the effect once after restart, under the original operation ID, and did not treat it as uncertain (e04 case b; SIMULATED). Switchyard's journal has no state before `prepared`, and it treats `prepared` conservatively: "Outcome is conservatively unknown after interruption; no blind replay" (`docs/rust-first/s3-execution-receipts.md:53`). The one existing exception is narrower than `mapped`: a `prepared` process row with no release marker is settled `not_applied` after the leaf is proven empty (`docs/rust-first/s3-pi-host-dispatch.md:116`).

Proposed (open decision O18; the architect decides): keep Switchyard's journal as it is. A native runtime changes nothing in it. The consequence is that the e04 case b result does not transfer: at the same crash point the product path gives uncertainty or a proven `not_applied`, never an automatic apply. That costs liveness and no safety. Adding a state before `prepared` would be a change to the `ExecutionEnv` journal with its own review, outside R1 and outside Rig.

### 6.5 Frozen tool catalog

**Proposed.** The catalog is Host data, frozen per attempt and part of the fingerprint. It lists, for each tool: name, JSON schema, the single ExecutionEnv operation it maps to, its capability scope and deadline, and its effect key or keys (for example `write-file:v1`, as the Pi forwarders use today: `runtime/pi-source/src/forwarders.ts:1-55`). It contains no workflow tool (D1.1) and no provider-hosted tool.

The runtime advertises exactly the frozen catalog on every model call and records it with `advertise_tools` (`rig:crates/rig-agent/src/run/mod.rs:439-450`). A call outside the catalog is refused twice: by the run, and by the Host. A catalog that differs after a restart changes the fingerprint and blocks the reopen. This is the D6 "Controlled registry/execution" row (`docs/rust-first/runtime-adapter-contract.md:171`).

Measured on the stand-in (e13; SIMULATED): a tool outside the catalog and a catalog tool with another method were `unauthorized_tool`; a catalog tool outside its scope was `unauthorized_scope`; a driver that advertised an extra tool was refused as `catalog_mismatch` before anything reached the provider stub; a tool the model named without it being advertised never became a call. The Host-side refusals are the ones that do not depend on Rig.

### 6.6 Retry controls and request counting

**Proposed.** The measured results are on the stand-in Host gateway (section 6.2) and are SIMULATED.

- **Transport retries are off.** Rig's model driver contains none (**READING**: zero matches for retry or backoff in `rig:crates/rig-core/src/driver.rs` and its three submodules). Rig does classify failures as retryable (`rig:crates/rig-core/src/error.rs:456-466`). A failure it marked retryable was sent once and nobody retried; a forced resume returned the recorded failure without a second send. **MEASURED-B1** (e14 case d; SIMULATED). "No retry below the Host" must be a test that runs on every Rig version. `UNTESTED-R1:` an HTTP 5xx, a timeout, a stalled stream; the higher-level agent loop, which the prototype does not use, was not audited.
- **Model-level retries are zero and frozen.** `max_invalid_tool_call_retries` defaults to 0 (`rig:crates/rig-agent/src/run/spec.rs:109`). A run built from a spec carries `DEFAULT_OUTPUT_RETRIES = 1` for structured-output validation (`rig:crates/rig-agent/src/run/spec.rs:137`; `rig:crates/rig-agent/src/run/mod.rs:1730`). Proposed: set every retry setting to zero and freeze the values, beside today's frozen `retryEnabled: false`, `retryMaxRetries: 0`, `streamMaxRetries: 0` (`crates/switchyard-core/src/freeze.rs:31-36`).
- **The Host counts requests, by logical request and by physical send.** Each `CallModel` step maps to one logical identity that is the same when Rig re-issues the step (`proto:crates/common/src/ids.rs:69-83`). The Host records an intent before a send and an outcome after it. Measured counts:

| Situation | Provider stub | Host ledger, physical attempts | Rig usage | Experiment |
| --- | --- | --- | --- | --- |
| Normal run, 3 turns | 3 | 3 | 3 | e14 case a |
| Driver killed after the Host had the answer | 3 | 3, plus 1 replay from the record | 3 | e14 case b, e11 cases b and c |
| Host killed after the send, re-send forbidden | 1 for that turn | intent, no outcome: `uncertain`; mission blocked | not reached | e11 case d |
| Host killed after the send, re-send allowed | 2 for that turn | 3 for 2 logical requests | counts it once | e11 case e |
| Host killed between intent and send | 0 | 1 | none | e14 case e |
| Budget of two requests | 2 | 2; the third refused and counted apart | – | e14 case c |
| Transport inside the driver | 2 for that turn | 0 | counts it once | e11 case f |

  The Host's record is the only count that never missed a request that was sent through it. It over-counts by one when the Host dies between intent and send. Rig's count is a report (`UsageClaim`), never the limit. `MAX_MODEL_REQUESTS` is 40 (`crates/switchyard-core/src/budget.rs:43`).
- **Never re-send an uncertain model request: proposed frozen default (open decision O17; the owner decides, because it trades a blocked mission against a second paid request).** A request with an intent and no outcome is uncertain. By default it is not sent again; the mission is blocked and goes to `needs_attention`. Allowing a re-send is a frozen policy value, off by default, counted against the budget when on, and changed only by a successor attempt. This is the model-side twin of "uncertainty … is never retried as a new operation" (`docs/rust-first/runtime-adapter-contract.md:75`). **MEASURED-B1** (e11 cases d and e, e14 case e; SIMULATED) for both settings on the stand-in. Under the byte route of section 6.2 the same default would also cover a request that was sent and whose answer the runtime lost; `UNTESTED-R1:` that case on that route.
- **One request per connection**, if the byte route is chosen. The Host's connection counter is correct today because "one call is one connection" (`tools/model-forwarder/README.md:53-57`). A native client must keep that: no keep-alive and no pooling.
- **Turn budget.** `max_turns` is set from the frozen budget and is a second, weaker bound inside the runtime. The prototype set it from its frozen mission (`proto:crates/driver/src/main.rs:471-474`).

### 6.7 What the prototype's dependency set does and does not show

The prototype enables `rig-core`'s `test-utils` feature. It needs it for one thing: `MockScript` and `MockFrame`, the scripted wire that upstream's own stepper fixture uses (`proto:Cargo.toml`; prototype `DEPENDENCIES.md`, "Features"). A production runtime would not enable a test feature. Three consequences (open decisions O20 and O7 in section 9; the architect decides the wire, the owner the review process):

- **The measured binary is not the production dependency set.** Of the driver's 113 third-party crates, 8 come from `test-utils` and 3 are the prototype's own. The production base is the 102 that the two Rig crates need with every feature off, plus whatever the real wire and transport need. **MEASURED-B1** (x18 and the dependency inventory).
- **No real provider wire was exercised.** A production runtime needs a real `Wire`. It can be one of the provider wires already compiled into `rig-core` paired with a Switchyard transport, which by reading adds no crate (`rig:crates/rig-core/src/driver.rs:50-62`, `:213-219`). `UNTESTED-R1:` any provider wire format; a streamed reply; who turns the request into an HTTP body.
- **Rig's own HTTP path is ruled out by the proposal, and it is expensive.** Resolving `rig-core` with `reqwest` and `rustls` adds 48 crates, among them tokio, hyper, h2, mio, rustls and `aws-lc-sys`, which builds C code with `cc` and `cmake` (resolved with `cargo tree`, not built; prototype `DEPENDENCIES.md`). It also brings the async runtime that section 6.2 excludes.

## 7. Reconciliation

With the eight decisions of [runtime-adapter-contract.md](runtime-adapter-contract.md):

| Decision | Result | Detail |
| --- | --- | --- |
| D1. The agent is simple; the Host decides | **consistent** | Section 4. The runtime gets no workflow tool and certifies nothing. |
| D2. Sealed set with declared profiles | **consistent** | One new variant, every profile declared (section 5.3). D2.5 already names the native runtime as "the only planned additional adapter" (`runtime-adapter-contract.md:51`). |
| D2.6. Deferred extraction | **consistent**, with a sequencing note | Extraction "does not start before the thin issue-to-PR path works" (`runtime-adapter-contract.md:53`). R1 extracts nothing. R2 is gated on #102 by #260. |
| D3. Two contracts | **consistent** | The runtime never implements `ExecutionEnv` (section 5.2). |
| D4. Contract surface | **needs amendment (proposed text)** | Add a row: "Checkpoint: a runtime that persists a resumable run reports `{seq, digest, bytes}` for each durable checkpoint. The Host records it and refuses to resume a new generation from a checkpoint whose digest does not match or whose sequence is lower than the one recorded with a dispatched effect." Add a row: "Model requests: every model request passes a Host-owned route. The Host records an intent before a send and an outcome after it. A request with an intent and no outcome is uncertain and is not sent again unless frozen policy allows it." Add to the Versioning row: "The fingerprint includes every engine crate at its exact version, the run format, the checkpoint schema, the lockfile digest and the digest of the frozen inputs." |
| D5. Rust sketch | **needs amendment (proposed text)** | Add `checkpoint` and `usage_claim` as in section 5.1, and the `Native` variant already indicated in the sketch's comment. |
| D6. Conformance suite and native gate | **needs amendment (proposed text)** | (a) Reproducible build row: replace "not built from `Cargo.lock`" with "not built from a committed lockfile (the workspace `Cargo.lock` or the runtime package's own) under the pinned toolchain, or built with a test-only feature of the engine". (b) New case E3: "Reopen from a checkpoint older than the last dispatched effect: `execution_uncertain`, no apply, state retained." (c) New case G1: "A model request with an intent and no outcome is not sent again by default; with the frozen policy on, the re-send is counted." (d) New case G2: "A model request that does not pass the Host-owned route cannot be made: the runtime has no other route." (e) Credential row `runtime-adapter-contract.md:174`: **open**, see below. |
| D7. Plan approval and workspace | **consistent** | Not touched. The runtime sees a work brief, never an approval. |
| D8. Sequencing | **consistent** | D8.3 places the extraction at the start of native runtime work, "not before the thin path works", and asks for coordination with #112 (`runtime-adapter-contract.md:197`). R1 is an evaluation, not the start of that work. |
| Open question 1 (process boundary) | **open**, proposed answer | Separate confined child (section 6.1). Owner decides. |
| Open question 2 (first provider) | **open** | Belongs to #166 and #167. This record only requires that the runtime has one Host-owned route, not a provider. |

How the prototype stands against the D6 rows A1 to F3 (prototype `COMPARISON.md`; every result is on the stand-in and SIMULATED):

| Standing | Rows |
| --- | --- |
| Pass | A1, A2, A3, A4, A7, B1, B2, D1, D4, E1, E2 (11) |
| Pass for the part that applies | B3 (verification does not exist in the prototype) |
| Pass in part, untested in part | A5 (I/O error on a live connection), A6 (the outbox record of a refusal), A8 (unknown method toward the driver), C1 (no quarantine store), C4 (no resync path), D2 (nested tasks), D3 (scope and deadline), D5 (resolving Unknown) (8) |
| Untested | C2, C3, F1, F2, F3 (5) |
| Fail | none |

The adapter contract says an unproven mandatory row is NO-GO (`runtime-adapter-contract.md:164`). Thirteen of the twenty-five rows are unproven in whole or in part, and the native gate rows for protocol correctness and for the credential and egress boundary are untested as a whole. The prototype is feasibility evidence. It is not gate evidence.

With the Sprint-2 confined-Pi decisions signed on #166, where they constrain any runtime:

| Decision (source: #166) | Result | Detail |
| --- | --- | --- |
| Confined-Pi D1 (credential location): (a) host broker, (b) operator forwarder as fallback, (c) key inside the runtime rejected | **consistent** | Section 6.2. The native runtime holds no key under (a) or (b). Option (c) stays rejected for it too. The gateway shape of section 6.2 would overlap (a) and is therefore not this record's to choose alone. |
| Confined-Pi D8 (limits): the run guardrails of #166 §3.4, accepted as written; a change needs a successor attempt | **consistent** | Section 6.6. The same frozen budgets apply. The native runtime adds two frozen values, a checkpoint size limit and the re-send policy, both open decisions. |
| Confined-Pi D9 (rewording of the credential row, `runtime-adapter-contract.md:174`) | **open** | The row at the cited commit still reads "Model credentials reachable from the Host or agent sandbox". The signed rewording belongs to the broker work (#222). This record does not edit the row and depends on neither wording. |

With [#185](https://github.com/kortiene/switchyard/issues/185) (closed, delivered by #187): **consistent**. The five gaps were closed with declared profiles and exhaustive matches and no trait. The proposal uses those profiles unchanged and needs no `is_confined()` style branch (section 5.3). The prototype neither confirms nor contradicts this: its stand-in has no profiles. If R2 finds a Host branch that the native variant needs and no profile expresses, that is a new profile field to propose, not a variant check.

With [#112](https://github.com/kortiene/switchyard/issues/112) (open, C3 extraction of `service.rs`): **consistent**, with an ordering constraint that is **open**. #112 states that a new runtime abstraction is not part of that extraction. D8.3 asks the two to be coordinated. Proposed: #112 lands first or the trait extraction is rebased on it, and neither issue moves the other's code. The owner of #112 and the architect decide the order.

## 8. Comparison with Pi, and rollback

| Aspect | Pi Durable today | Native runtime with Rig (Option C) | Basis |
| --- | --- | --- | --- |
| Dependency footprint | Node 22.23.4, TypeScript 7.0.2, 5 source-built packages, 114 npm lock entries | Prototype driver: 113 third-party crates, of which 102 are the feature-off Rig set. Host stand-in: 24, none of them Rig. A provider path through Rig's HTTP features: 48 more (resolved, not built) | **MEASURED-B1** (x18, dependency inventory); **MEASURED-B2** for the Pi count |
| Async and transport | Node event loop; pi-ai HTTP client; stream I/O by `write` and `read` | No async runtime; a `block_on` on a no-op waker; a transport that completes without waiting | **MEASURED-B1** (x18, e01; SIMULATED). `UNTESTED-R1:` streaming and a socket client |
| Version churn | One pinned commit, source-built; published package NO-GO | 10 releases from 0.40.0 (2026-07-10) to 0.47.2 (2026-12-02); 8 minor releases, each with entries marked breaking; `0.48.0-rc.1` to `rc.3` already tagged | **EXISTING** (`rig:CHANGELOG.md`; tag list in the appendix) |
| Persisted-state churn | Pi session schema is Pi's; frozen by fingerprint | `RUN_FORMAT` changed in 0.44 (`rig:CHANGELOG.md:460`), 0.45 (`:434`) and 0.47 (`:276`); no converter (`rig:MIGRATING.md:2292-2298`) | **EXISTING** |
| Testability | 41 Node and 219 Rust tests at S2 acceptance; confined suites x86_64 only | 18 experiments with 728 checks in 24 to 27 s, each crash a real `SIGKILL`; ten planted faults all caught. The run is a state machine with no I/O | **EXISTING** (#96); **MEASURED-B1** (SIMULATED) |
| Operational cost | Node binary and package tree mounted read-only into the sandbox; two toolchains | One binary, 6.58 MB release; one toolchain. Rig's minimum Rust is 1.97.1 (`rig:Cargo.toml:205-209`); Switchyard pins 1.99.1 | **MEASURED-B1** (dependency inventory); **READING** |
| Source integrity | Source-built from a pinned commit | The `src/` of all four Rig crates from crates.io equals the upstream tag | **MEASURED-B1** (its crate-source log) |
| License | (unchanged) | MIT for the four Rig crates (`rig:LICENSE`); no copyleft license declared in the driver's 113 crates (declared field only, not a review of texts) | **READING**; **MEASURED-B1** (dependency inventory) |

**Rollback: how to discard the experiment without changing a Pi mission.**

- R1 adds no code to the production workspace, no dependency to the root `Cargo.lock`, no CLI option and no adapter variant. The prototype is one directory with its own workspace and lockfile, on a local branch. Its author measured the root untouched: no changed file outside `experiments/rig-r1/`, root `Cargo.toml` and `Cargo.lock` with their baseline SHA-256, 78 root packages as before. **MEASURED-B1** (x18, root-untouched log). Discarding R1 is not merging that branch and deleting this file. No Pi mission can observe either.
- If a native variant is ever added, runtime selection is frozen per attempt, and "runtime replacement applies to new attempts" (`docs/rust-first/README.md:55`). A Pi attempt keeps its adapter name, fingerprint and session store until it is terminal. Removing the native variant later affects only attempts that selected it; they would be cancelled and succeeded by a new attempt on another runtime.
- The Host-side changes proposed here (checkpoint reference, fingerprint fields, model-request records) would be additive and would not be read for `fake`, `pi-probe-v1` or `pi-confined-v1` (`crates/switchyard-core/src/execution/adapter.rs:147-155`).
- Because no Rig type crosses the process boundary, replacing Rig with Option B is a new child binary and a new fingerprint. The envelope, the identity rule and the Host contract do not change.

## 9. Assumptions, open decisions, and review before extraction

Corrections. Places where a measurement contradicted or sharpened what the first version of this record said by reading:

1. **Turn numbering.** The first version said a run's turn counter starts at zero. The field starts at 0 (`rig:crates/rig-agent/src/run/mod.rs:383`), but the first model call is turn 1 (`rig:crates/rig-agent/src/run/mod.rs:360-362`), and the prototype observed turn 1 after one completion call (e06). The conclusion stands: the counter restarts with every run, so the request ID belongs in the identity.
2. **Requests after a restart around a model call.** The first version said the Host and the forwarder count two requests and Rig reports one. Measured through a Host gateway that stores answers, the provider was asked once and the Host replayed (e11 cases b and c). Two sends happened only with the re-send policy on (case e) or with a transport inside the driver (case f). Section 3 row 8 and section 6.6 are corrected.
3. **The model route.** The first version proposed only the existing byte route through the socket splice. The prototype measured a different shape, a Host gateway. Its request-accounting results do not transfer to the byte route. Section 6.2 now presents both as an open decision.
4. **When Rig mints a call ID.** The first version said, by reading, that Rig mints an ID when the provider sends none. It also replaced a repeated ID inside one turn with a UUID (x17). The first version's choice to keep the call ID out of the identity is unchanged and better supported.
5. **How turn and slot are reached.** The first version listed "reachable through a supported path" as an assumption. Measured: the turn and slot inside a pending call have no public accessor, and the prototype read them from the serialized form (x17). The run's turn number is public; the slot is not. Section 6.3 item 4 proposes a derivation that does not need the private fields.
6. **The Host half of checkpoint custody.** The first version proposed a Host-recorded digest and a checkpoint reference on every effect request. The prototype built neither. Both remain proposals with no measurement.
7. **An invalid tool call.** The first version said the run "fails by default" on one. Measured: Rig returns a resolution request to the driver and issues no call; the driver then applied Rig's default and the mission was blocked as `invalid_tool_call` (e13 case b; `proto:crates/driver/src/main.rs:871-886`). The decision passes through driver code.
8. **The dependency number.** The first version gave 97 third-party packages on normal edges. That is consistent with the prototype's feature-off probe (102 built, counting the 4 Rig crates and one build dependency; 113 lockfile entries in both). The number that describes a real driver is larger: 113 in the prototype, and it is not the production set (section 6.7).

Assumptions that remain (none verified):

1. A small synchronous HTTP/1.1 client over the Unix socket, using `read` and `write`, can serve as the transport, if the byte route is chosen. The prototype showed only that a transport which completes without waiting needs no runtime.
2. Non-streaming model calls are sufficient for the first provider, so no idle timer is needed (`rig:crates/rig-core/src/driver.rs:63-70`).
3. One of the provider wires compiled into `rig-core` can be paired with a Switchyard transport without enabling an HTTP feature.
4. `rig-memory` and the other unused parts compile in without running code at start-up.
5. The existing bubblewrap policy needs only a different program and mounts for a static Rust binary, not a different shape.
6. Option B's size (smaller than Rig's `run/` module) is a guess. The measurements suggest most of the work is the envelope and the Host, which Option B needs equally.

Open decisions. Every item is **proposed**; none is decided here.

| # | Decision | Proposed | Who decides |
| --- | --- | --- | --- |
| O1 | Process boundary for the native runtime (adapter-contract open question 1) | Separate confined child (6.1) | Sekou (owner), on Jeli's (architect) advice |
| O2 | Engine for the first native runtime: Rig or own loop | Rig stays the candidate; own loop stays the named fallback behind the same envelope and contract (section 10) | Sekou, in #263 |
| O3 | Checkpoint custody | Runtime-private file; the Host records and verifies a digest of the whole file (6.3) | Jeli |
| O4 | Tool task ID derivation | Request ID, turn and slot from the envelope's own map; call ID excluded (6.3 item 4) | Jeli |
| O5 | Checkpoint size limit, how a blocked run is unblocked, and whether raw provider bodies are kept | A frozen limit sized for the finished state; the rest after a measurement | Sekou (limit is policy), Jeli (format) |
| O6 | Packaging: own package and lockfile, or root workspace member | Own package and lockfile (6.1) | Jeli |
| O7 | Dependency review process for the new crate set | Define before R2; none exists in CI today | Sekou |
| O8 | Rig upgrade policy | Pin exact versions; upgrade only between attempts; rerun the suite, including "no retry below the Host" | Jeli |
| O9 | Steering. `AgentRun` has no public way to add a user message mid-run (`rig:crates/rig-agent/src/run/mod.rs:413-430`) | Out of R1; decide before R2. Not exercised by the prototype | Jeli |
| O10 | Amendments to D4, D5 and D6 (section 7) | Text as proposed | Sekou accepts the contract; Jeli reviews the text |
| O11 | Order of the trait extraction relative to #112 | #112 first | Owner of #112 and Jeli |
| O12 | Seccomp: adapt the client to `read` and `write`, or amend the filter | Adapt the client (6.2) | Jeli; a filter change would need a security review |
| O13 | Adapter name and where the conformance suite is tracked (adapter-contract open question 3) | `native-rig-v1`; a dedicated gate issue as #96 was | Sekou |
| O14 | First provider and any live call | Not in scope | Owners of #166 and #167 |
| O15 | The model transport: the rule that Switchyard owns the only one, and the shape of its route (byte route with recorded intent, or Host gateway) | Switchyard owns it; byte route with recorded intent (6.2) | Sekou accepts the rule with the contract; Jeli decides the shape; the owners of #222 are party to it if the gateway is chosen |
| O16 | Whether the Host may store provider answers so that it can replay them | No, under the proposed default | Sekou |
| O17 | Default for re-sending an uncertain model request | Never; a frozen value, off by default (6.6) | Sekou |
| O18 | Whether Switchyard's effect journal gains a state before `prepared` | No (6.4) | Jeli; outside R1 |
| O19 | Contents of the checkpoint envelope and of the fingerprint | As in 6.3 item 2 and 5.1 | Jeli |
| O20 | The production wire: which `Wire` replaces the test-only one, and where the HTTP body is built | A provider wire from `rig-core` with a Switchyard transport; never Rig's HTTP features (6.7) | Jeli; the provider itself belongs to #166 and #167 |

Review needed before any extraction:

1. An independent review of the prototype. One was in progress and unreported when this revision was written.
2. The #263 decision, by the owner.
3. An accepted contract: either this text or a revision of [runtime-adapter-contract.md](runtime-adapter-contract.md), whose status is still "proposed".
4. #102, as #260 requires.
5. A security review of the process boundary, the model route, the checkpoint custody and the seccomp constraint.
6. A dependency review of the production crate set, which is not the prototype's.
7. Agreement with the owner of #112 on ordering.

## 10. Recommendation

**Continue, with conditions.** This is what the evidence now supports. It is a recommendation to the #263 decision. It does not authorize R2, and R2 stays conditional on the accepted design and on the working issue-to-PR baseline of #102.

**It is not unconditional adoption.** Mandatory guarantees are unproven (listed below). The adapter contract treats an unproven mandatory row as NO-GO. Until each is proven on Switchyard's own path, Option C is a candidate, not a choice.

It rests on prototype measurements that were not independently reviewed when this revision was written. A confirmed finding from that review can change it.

What "continue" means:

- Option C stays the candidate engine for the native runtime, inside the boundary and contract proposed here.
- Option B stays the named fallback. The measurements lowered the cost of switching to it: the envelope, the identity rule, the fences and the Host records are driver and Host work that does not depend on Rig.
- Option A is unchanged for M1 and for #223.

The conditions. Each must hold in the accepted design before R2 starts:

1. Switchyard owns the model transport, and confinement enforces it (6.2). Rig's HTTP features are never enabled.
2. The production runtime does not enable `rig-core`'s `test-utils` feature (6.7).
3. The checkpoint carries a Switchyard envelope with an exact-version fingerprint (6.3). Rig's format number is not relied on alone.
4. The checkpoint is durable before any dispatch, and the tool task ID does not depend on a value Rig mints or on Rig's private serialized fields without a per-version test (6.3).
5. An uncertain model request is never sent again by default (6.6).
6. Switchyard's effect journal is not relaxed for the native runtime: `prepared` stays conservative (6.4).
7. A Rig upgrade applies between attempts only (6.3).

The first version's table of results that would change the recommendation, against what was measured:

| Trigger in the first version | Measured | Effect |
| --- | --- | --- |
| A second write, or a different operation ID or receipt, after a kill and restart: stop | One line, same operation ID, original receipt, for a driver killed after the Host stored the receipt and for a driver killed holding it (e05, e07; SIMULATED; stand-in effect) | Not triggered. Not proven on Switchyard's `ExecutionEnv` |
| The checkpoint cannot be resumed in a new process: revise | Resumed in a new process and generation without repeating a turn (e06; SIMULATED) | Not triggered. A finished run was not reloaded |
| Turn and slot unreachable without internals, and no stable alternative: revise | Unreachable without the serialized form (x17) | Triggered in part. The design is revised (6.3 item 4); the revised derivation is unmeasured |
| An incompatible or corrupted checkpoint accepted silently: revise | Refused in eleven variants (e12; SIMULATED). The envelope has no digest of its own | Not triggered for Rig's state. Open for the envelope |
| The checkpoint grows without a workable bound, or cannot drop raw bodies: revise | Grows about two body sizes per turn, never shrinks, and a frozen bound stops the run cleanly (e15; SIMULATED) | Triggered in part. Custody and limits are revised (6.3 item 6); dropping raw bodies is unmeasured |
| More than one request per model step, or an uncounted paid request: stop | Never through the Host. Three provider requests and none recorded when the driver owned the transport (e11 case f; SIMULATED) | Not triggered under the proposed rule. The rule depends on confinement, which is unproven |
| An async runtime or TLS stack in the real build: revise to B | None in the prototype's lockfile (x18). 48 more crates including tokio if Rig's HTTP features are used (resolved, not built) | Not triggered. It would be, the day those features are enabled |
| Socket I/O impossible under the existing seccomp filter: revise | Not measured by the prototype, which used no socket | Open |

Mandatory guarantees that remain unproven. Any one of them prevents unconditional adoption:

1. **The D6 rows that were not tested**: C2, C3, F1, F2 and F3 in whole; A5, A6, A8, C1, C4, D2, D3 and D5 in part (section 7).
2. **Confinement and the Host's stop proof with a native child**: rows B1 to B3 under Switchyard's supervisor, on x86_64. The prototype's quiescence is "driver reaped, no stand-in effect open".
3. **The credential and egress boundary**: no credential, no endpoint and no egress control were exercised. The one measurement in this area shows what happens without it.
4. **A real provider wire and streaming**: every model answer came from a scripted stub that replies at once. An HTTP 5xx, a timeout, a partial stream and real billing are unmeasured.
5. **Cross-version checkpoints**: refusal was measured with planted bytes on one Rig version. No second Rig version was built.
6. **One effect across a restart on Switchyard's own `ExecutionEnv` and ledger**: measured only on a stand-in with a synthetic append and a JSON Lines ledger.
7. **Every paid model request counted by Switchyard's Host**: measured only at the stand-in's gateway, which is not the route proposed as default.
8. **A reproducible production build**: the measured build uses a test-only feature and has no provider client.
9. **Socket I/O under the seccomp filter** for a Rust client.
10. **Durability beyond a killed process**: power loss was not tested.

Items 2 and 3 are R3 scope in #260 ([#266](https://github.com/kortiene/switchyard/issues/266)–[#268](https://github.com/kortiene/switchyard/issues/268)). R1 could not prove them. They are listed so that an R1 pass is not read as adoption.

What would turn "continue" into "revise" or "stop" from here:

- A finding of the independent review, confirmed by execution, against the one-write result, the checkpoint resume or the request accounting: reassess, and **stop** Option C if the one-write result falls.
- Condition 1 cannot be enforced under the existing confinement without weakening it: **revise**, for B and C alike.
- The tool task ID cannot be made independent of Rig's private fields and upstream offers no accessor: **revise** to Option B.
- A production wire cannot be had without Rig's HTTP features: **revise** to Option B.

## 11. Resolution of the eighteen prototype measurements

The first version of this record listed eighteen measurements it was waiting for, P1 to P18. Each is resolved here: the measured result with its experiment, or what R1 did not measure. Sources are the prototype's `RESULTS.md` and the `report.json` of each experiment in its first run; this record read both. Everything measured is SIMULATED on the stand-in, except P14.

| # | Asked for | Result | Source |
| --- | --- | --- | --- |
| P1 | Checkpoint round trip in four states | **Measured for three.** Awaiting tool results: a new process read the same file, Rig was on turn 1 with one completion call, re-issued the same tool call, then turns 2 and 3 only. Batch partly answered: the first call was replayed, the second applied fresh. Awaiting a model response: the same request was re-issued. Format: JSON, two lines, envelope then Rig's bytes. `UNTESTED-R1:` reloading a finished run in a new process; a finished mission starts no driver | e06; x17 case b; e11 cases a to c; `proto:crates/driver/src/checkpoint.rs:1-15` |
| P2 | One-write crash proof | **Measured.** Driver killed after the Host stored the receipt, and driver killed holding the receipt: one line under the crashed operation ID by a counter that reads only the fixture; generation 2 got the generation-1 receipt field for field; the executor started once; a planted duplicate makes the counter fail. Host killed around the write: `uncertain`, blocked, not written again. `UNTESTED-R1:` the same on Switchyard's `ExecutionEnv`; power loss | e05, e07, e09 |
| P3 | Tool task identity | **Measured, with a gap.** Inputs: session, request ID, turn, slot, call ID. Turn and slot were read from the serialized call, not a public accessor. A repeated call ID was replaced by a UUID Rig minted; the identity built on it was the same after restart because it was in the checkpoint. `UNTESTED-R1:` two submissions in one session; an identity without the call ID | x17; `proto:crates/common/src/ids.rs:49-67`; `proto:crates/driver/src/main.rs:997-1001` |
| P4 | Incompatible checkpoint | **Measured.** `format: 8`: "Rig refused the run state: resume refused: the run is format 8, this rig reads format 7". Unknown key: "unknown field `added_by_a_later_rig`". Category `incompatible_checkpoint`, no session opened, no model request, no write, file byte-identical, mission blocked with state kept. `UNTESTED-R1:` two real Rig versions | e12 |
| P5 | Checkpoint size | **Measured in part.** 3359 to 15328 bytes over seven saves with 1 KiB bodies; about 2,207 bytes a turn; finished run 26,794. 65,536 was not reached; by arithmetic it is passed near the thirtieth model response at that body size. `UNTESTED-R1:` the size with the raw body set to null; whether dropping it changes a later step | e15 |
| P6 | Checkpoint integrity | **Measured for Rig's line.** Altered run state and a truncated file: `checkpoint_corrupt`. Missing file: `checkpoint_missing`. `UNTESTED-R1:` an altered envelope field; the envelope has no digest of its own | e12 |
| P7 | Interrupted model call | **Measured, six cases.** See the table in section 6.6. Rig re-issues the same step; the Host answers from its record, blocks, or re-sends by policy; Rig's usage never counts the interrupted attempt | e11; e14 cases b and e |
| P8 | Retries off | **Measured for one failure class.** A reply Rig marked retryable: sent once, nobody retried, a forced resume returned the recorded failure. `UNTESTED-R1:` an HTTP 5xx; a timeout; a stalled stream | e14 case d |
| P9 | Changed payload under one identity | **Measured for arguments.** `operation_conflict`, one effect, the original line intact. `UNTESTED-R1:` changed scope; changed deadline | e03 |
| P10 | Stale generation | **Measured.** Nine replayed frames rejected by the Host; twelve probes refused by the driver; opening the checkpoint as generation 1 or 2 again refused; ledger and file unchanged. `UNTESTED-R1:` a stale result sent from the Host to the driver | e08 |
| P11 | Unknown outcome | **Measured.** Effect `uncertain`, mission `needs_attention`, executor not started again; a forced resume answered `execution_uncertain` as an uncertain admission; no model request followed. True writes were 0 and 1 and the ledger cannot tell them apart | e09 |
| P12 | Cancellation in flight | **Measured during a tool operation, five cases.** Before the write: `not_applied`, then `cancelled` only after the Host's own quiescence record. After the write: receipt kept, then `cancelled`. Late requests refused `stopping`. A silent driver: `cancellation_timeout`, killed. An early "settled" claim: not believed. Rig's state stayed `ExecutingTools`. `UNTESTED-R1:` a cancel during a model call; the time to a proven stop; a process tree | e10 |
| P13 | Denied route | **Measured at the stand-in.** Four forged effect requests refused; an unadvertised tool never became a call; an extra advertised tool was `catalog_mismatch`; another route was `route_denied`; no effect. `UNTESTED-R1:` with a confined driver | e13 |
| P14 | Dependencies | **Measured.** Lockfile 134 entries, SHA-256 `158fbf3f…987f`. Driver: 113 third-party crates. Host stand-in: 24, no Rig crate. No tokio, hyper, reqwest, rustls or mio. rustc 1.99.1. Clean debug build 16 to 18 s; release driver 6.58 MB. Feature `test-utils` on. With Rig's `reqwest` and `rustls`: 48 more crates, resolved and not built | x18; prototype `DEPENDENCIES.md` |
| P15 | Executor and transport | **Measured.** A `block_on` on a no-op waker; a transport that sends one protocol frame to the Host and completes without waiting; unary only; no timer. `UNTESTED-R1:` streaming; HTTP over a socket | x18; `proto:crates/driver/src/main.rs:61-63`; `proto:crates/driver/src/gateway.rs:1-12` |
| P16 | Comparison with #96 and D6 | **Recorded.** D6: 11 pass, 1 passes in the part that applies, 8 pass in part, 5 untested, none fails (section 7). Native gate: protocol correctness and the credential and egress boundary untested as a whole | prototype `COMPARISON.md` |
| P17 | Rig gaps | **Recorded, fourteen.** The ones that shape this design: the checkpoint is Rig's format and same-version only; a Rig transport is invisible to the Host; no cancelled state; usage is not a complete count; no real wire exercised; turn and slot not public; minted call IDs; the checkpoint holds content in the clear and only grows | prototype `GAPS.md` |
| P18 | Admission and inspect | **Measured for Known and Absent.** Killed before admit: inspect found nothing, the command was sent again with its original identity. Killed after admit: inspect found it, not sent again. One write each. `UNTESTED-R1:` an inspect answer of Unknown | x16; e02; e03 |

## Appendix: evidence

Gathered for this record. All commands were run on 2026-12-22 on an aarch64 Ubuntu 24.04 host. None called a model provider. None used a credential. No `cargo`, `rustc` or `rustfmt` command was run inside a clone of another project or, for this revision, inside this repository.

| Check | Command | Result |
| --- | --- | --- |
| Upstream source | `git clone --depth 1 --branch v0.47.2 https://github.com/0xPlaygrounds/rig` | Tag object `16674ae…`, commit `681638f…` |
| Feature-off dependency tree | In a scratch crate outside this repository, with path dependencies on that clone and `default-features = false` for `rig-agent` and `rig-core`: `cargo +1.99.1 tree -e normal --target aarch64-unknown-linux-gnu` | Exit 0. 102 unique packages: the scratch crate, 4 Rig crates, 97 third-party (96 names; `syn` resolves in two major versions). 113 lockfile entries. None of tokio, hyper, reqwest, rustls, native-tls, openssl, mio, h2, rmcp. A fresh resolution, not upstream's lockfile. Nothing was compiled. |
| Overlap with the root lock | Package names of the tree against the names in `Cargo.lock` | Root lock: 78 packages. 31 names in common, 13 of them at the same version. 70 names are not in the root lock: 65 third-party, the 4 Rig crates, and the scratch crate itself. |
| Pi lock size | Count of entries in `runtime/pi-source/package-lock.json` | 114 non-root entries, lockfile version 3 |
| Upstream tags | `git ls-remote --tags https://github.com/0xPlaygrounds/rig` | `v0.40.0` to `v0.47.2`, and `v0.48.0-rc.1` to `rc.3` |
| `UnixStream` system calls | A short Rust program on a local socket pair, built with `rustc +1.99.1 -O` in a scratch directory, run under `strace -e trace=read,write,sendto,recvfrom,sendmsg,recvmsg,socketpair` | Exit 0. `UnixStream` write is `sendto(…, MSG_NOSIGNAL, …)` and read is `recvfrom`. The same descriptors as `File` use `write` and `read`. aarch64 only; the seccomp filter was not executed. |
| Retry code in Rig's model driver | `grep -i -c -e retry -e retries -e backoff` over `rig:crates/rig-core/src/driver.rs` and the three files `dyn_model.rs`, `http_transport.rs`, `local.rs` under `rig:crates/rig-core/src/driver/` | 0 matches in each of the four files (grep exit 1, which is what a zero count returns) |
| Confined suites (`cli_confined`, `linux_execution`, bridge suites) | not run | x86_64 only; out of scope for a document |

The prototype's evidence, as read for this revision. It is the work of #261, not of this record, and nothing in it was re-run here.

| Item | Value |
| --- | --- |
| Source | `experiments/rig-r1/` at commit `d2b9c7e4bdf0631da3326d81123eb8157e2e8c0c`, seven commits on `3f08516`, local branch `experiment/rig-r1-prototype`, read with `git show` |
| Pins | `rig-agent = "=0.47.2"` and `rig-core = "=0.47.2"`, both with default features off; `rig-core` with `test-utils` |
| Result files | `RESULTS.md`, `COMPARISON.md`, `DEPENDENCIES.md`, `GAPS.md`, and `artifacts/run-1` to `run-3` and `run-4-head`, each with `results.json` and one `report.json` per experiment. They are kept with the #261 evidence of 2026-12-22, outside this repository, on the host named above |
| Runs | Three from a clean build at commit `88bafc9`, which differs from the head in `README.md` only, and one at the head |
| Counts recomputed for this record from the four `results.json` files | 18 experiments, all `PASS`; 728 checks, 0 failed; the same status, the same counts and the same check names in all four runs |
| Faults planted by the prototype's author | Ten, each in a scratch copy; each made at least one experiment fail (prototype `RESULTS.md`, "Mutation checks"). Not re-run here |
| Independent review | In progress, no report, when this revision was written. The measurements above are not yet independently reviewed |
