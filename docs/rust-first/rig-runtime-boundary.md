# Rig runtime boundary: options, proposed contract and provisional recommendation

Status: **proposed**. This is the design record for [#262](https://github.com/kortiene/switchyard/issues/262) (tracker [#260](https://github.com/kortiene/switchyard/issues/260), R1). It decides nothing. It does not extract a trait, add a dependency, change the CLI or the runtime selection, or touch the confined-Pi trial ([#223](https://github.com/kortiene/switchyard/issues/223)). FakeRuntime stays the default. The recommendation in section 10 is **PROVISIONAL** until the prototype measurements of [#261](https://github.com/kortiene/switchyard/issues/261) are recorded. A "continue" here does not authorize R2 ([#264](https://github.com/kortiene/switchyard/issues/264), [#265](https://github.com/kortiene/switchyard/issues/265)). R2 stays conditional on an accepted design ([#263](https://github.com/kortiene/switchyard/issues/263)) and on [#102](https://github.com/kortiene/switchyard/issues/102).

Companions: [architecture](README.md), [runtime adapter contract](runtime-adapter-contract.md), [runtime protocol](runtime-protocol.md), [delivery plan](delivery-plan.md), [S3 model egress](s3-model-egress.md), [operator model forwarder](../../tools/model-forwarder/README.md).

## How to read this record

Every statement about Switchyard cites `path:line` at commit `3f0851621890de79eca00f70b7e8b98e08f143ed` (`main`, 2026-12-22), or an issue.

Every statement about Rig cites a path at upstream tag `v0.47.2` of <https://github.com/0xPlaygrounds/rig>, written `rig:path:line`. The annotated tag object is `16674aeeb380b91c5c96454d5e266544ff365cc5`. It points at commit `681638ff4d5d9dc84b115568947da9396a055a5c` (2026-12-02, "chore: release v0.47.2 (#3471)"). Nothing about Rig in this record comes from memory.

Each claim carries one evidence tag:

| Tag | Meaning |
| --- | --- |
| **MEASURED-B1** | Measured by the #261 prototype. No cell carries this tag yet: the prototype results were not available when this record was written. |
| **MEASURED-B2** | Measured for this record: one dependency resolution (nothing compiled) and one system-call trace. Neither is the prototype. Commands are in the appendix. |
| **EXISTING** | Evidence already recorded in this repository or its issues, cited. |
| **READING** | Read from source at the commits above. Not executed. |
| **ASSUMPTION** | Not verified by anyone. |
| `PENDING-B1:` | Waiting for a named prototype measurement. Section 11 lists each one exactly. |

The x86_64-only confined suites were not run for this record. The host it was written on is aarch64. Where this record cites them, it cites earlier recorded evidence, not a new run.

"D1–D8" in this record means the eight decisions of [runtime-adapter-contract.md](runtime-adapter-contract.md). The Sprint-2 confined-Pi design signed on [#166](https://github.com/kortiene/switchyard/issues/166) has its own, different list D1–D9. Where that second list constrains a runtime, this record names it in full as "confined-Pi D1 (credential location)" or "confined-Pi D8 (limits)", with #166 as the source.

## 1. Two questions, kept apart

**Question 1: does Switchyard build a native Rust agent runtime?** This is already decided, and this record does not reopen it. "The native Rust agent runtime is the target that replaces that adapter" (`docs/rust-first/README.md:45`). It is "the long-term target, not an optional later evaluation" (`docs/rust-first/README.md:55`, `:321`). The delivery plan records it as accepted on 2026-10-29 and not implemented (`docs/rust-first/delivery-plan.md:19`).

**Question 2: which code makes the agent's turn-by-turn decisions inside that runtime?** This is the only question R1 examines. Two answers are compared:

- **Option B**: a minimal agent loop that Switchyard writes and owns.
- **Option C**: Rig's `AgentRun`, stepped by a small Switchyard driver.

**Option A** (keep Pi Durable 1.4.0 behind the confined bridge) is not a third answer to question 2. It is the current state, the M1 proof of concept, and the rollback position. Choosing B or C changes nothing in M1 and nothing in a Pi mission (section 8).

A "no" to Option C is not a "no" to the native runtime. It moves the answer to Option B, or defers question 2.

## 2. Options against the same twelve criteria

Option A is Pi Durable 1.4.0, source-built from commit `e65b3b88…` on Node 22.23.4 (`runtime/pi-source/pins.json`), behind the confined bridge. Option B and Option C are both assumed to run as the confined child process proposed in section 6.1, so that only the decision loop differs between them.

| # | Criterion | A: keep Pi Durable | B: Switchyard-owned loop | C: Rig `AgentRun` driven by Switchyard |
| --- | --- | --- | --- | --- |
| 1 | Durable admission and replay | Pi's store admits a submission. The Host deduplicates on the request ID `attempt:command` (`crates/switchyard-core/src/service.rs:1119`) and reconciles by inspect. S2 is GO for the credential-free source-built candidate at `c19a5ea`. **EXISTING** (#96; `docs/rust-first/runtime-protocol.md:59-68`) | Must be written: a runtime-side admission record, replay by ID and payload hash, and inspect answers Known, Absent or Unknown (`docs/rust-first/runtime-adapter-contract.md:68-70`). Nothing exists. **ASSUMPTION** | Rig has no admission concept. A run is built from one prompt (`rig:crates/rig-agent/src/run/mod.rs:368-370`) and has no request ID, no payload hash and no inspect. The Switchyard driver must supply admission exactly as in B. **READING**. PENDING-B1: P18 |
| 2 | Effect identity and receipt recovery | `op-v1` is derived from Pi's durable tool task ID and an effect key, and the Host recomputes it and the payload hash (`crates/switchyard-core/src/execution/pi_bridge.rs:432-442`). The S2 identity row passed for the candidate; S3 accepted composed evidence at `65a7ce7` with a faux model. **EXISTING** (#96, #97) | Identity is whatever the loop persists before dispatch. It can be made stable by construction. Not built. **ASSUMPTION** | A suspended run re-emits its unanswered tool calls after resume (`rig:crates/rig-agent/src/run/mod.rs:264-267`, `:1040-1044`). An answer must match turn, slot index and call ID (`rig:crates/rig-agent/src/run/calls.rs:128-158`). The turn and index fields are not public (`rig:crates/rig-agent/src/run/calls.rs:22-27`). The provider call ID alone is not enough (section 6.3). **READING**. PENDING-B1: P2, P3 |
| 3 | Cancellation and quiescence | Abort is cooperative. The Host then terminates the cgroup leaf and proves it empty (`crates/switchyard-core/src/execution/confined_pi/mod.rs:622-667`). **EXISTING** (#97; credential-free, x86_64, faux model; not a live drill) | Same Host stop proof if it runs as the same kind of confined child. The in-loop cancel path must be written. **ASSUMPTION** | `AgentRun` does no I/O, so cancelling is the driver ceasing to step. `canonical_history` closes open tool calls and `cancel_error` carries that history (`rig:crates/rig-agent/src/run/mod.rs:753-761`). Rig gives no stop proof and claims none. **READING**. PENDING-B1: P12 |
| 4 | Checkpoint compatibility | Pi owns its session store. The Host freezes an adapter fingerprint and rejects an incompatible reopen (`crates/switchyard-core/src/execution/pi_bridge.rs:111-123`, `:304-326`; `crates/switchyard-core/src/persistence.rs:225`). Live session migration is not promised (`docs/rust-first/README.md:55`). **EXISTING** | Format, version and migration are ours to define and to maintain. **ASSUMPTION** | `AgentRun` is serializable, carries `RUN_FORMAT = 7`, refuses unknown keys and refuses another format by name (`rig:crates/rig-agent/src/run/mod.rs:282-354`). Upstream says to resume with the same Rig version; cross-version compatibility is not guaranteed (`rig:crates/rig-agent/README.md:88-93`). The format changed in 0.44, 0.45 and 0.47 with no converter (section 8). **READING**. PENDING-B1: P1, P4, P5, P6 |
| 5 | Model and tool authority | Only bundled forwarder tools exist; every effect is an `execution.request` the Host checks; authority keys in a runtime reply are refused (`runtime/pi-source/src/forwarders.ts:1-55`; `crates/switchyard-core/src/execution/pi_bridge.rs:607-630`; `crates/switchyard-core/src/execution/adapter.rs:384-415`). **EXISTING** | Smallest surface: only what we write. **ASSUMPTION** | Building a run directly executes no hooks, tools or retrieval (`rig:crates/rig-agent/README.md:93`). The run rejects unknown and disallowed tool names and fails by default on an invalid call (`rig:crates/rig-agent/src/run/policy.rs:24-35`, `:246-248`; `rig:crates/rig-agent/src/run/spec.rs:84-92`). This is defence in depth. Authority stays with the Host (section 4). **READING**. PENDING-B1: P13 |
| 6 | Credential isolation and endpoint control | The runtime speaks plain HTTP to a Host-owned Unix socket. The key lives in the operator-run forwarder, and "Switchyard never holds the key" (`tools/model-forwarder/README.md:3-7`; `crates/switchyard-core/src/execution/confined_pi/egress.rs:25-28`). **EXISTING**. No live call is claimed here. | Can use the same socket and forwarder. Needs its own HTTP/1.1 client and one provider wire format. **ASSUMPTION** | The feature-off graph has no network HTTP client implementation and no TLS stack: no reqwest, hyper, rustls, native-tls or openssl (**MEASURED-B2**). The host supplies the transport (`rig:crates/rig-core/src/driver.rs:213-219`). Provider wire encoders, including `xai` and `openai`, are in `rig-core`, and the `providers` module is not feature-gated (`rig:crates/rig-core/src/lib.rs:65`). **READING**. PENDING-B1: P15 |
| 7 | Usage accounting and retry behavior | The Host counts model connections at the socket and refuses past the allowance (`crates/switchyard-core/src/budget.rs:522-535`). The forwarder keeps the 40-request count durably (`tools/model-forwarder/README.md:39-44`). Retries are frozen off (`crates/switchyard-core/src/freeze.rs:31-36`). **EXISTING** | We write no retry. Counting stays at the transport. **ASSUMPTION** | No retry or backoff code exists in Rig's model driver (`rig:crates/rig-core/src/driver.rs` and `driver/{dyn_model,http_transport,local}.rs`: zero matches). A re-issued model call after an interruption is not in Rig's usage and consumes no turn (`rig:crates/rig-agent/src/run/mod.rs:804-829`). Rig's count is therefore a claim, not the limit. **READING**. PENDING-B1: P7, P8 |
| 8 | Dependency footprint and version churn | Node 22.23.4, TypeScript 7.0.2, five source-built Pi packages, 114 npm lock entries (`runtime/pi-source/pins.json`; `runtime/pi-source/package-lock.json`, counted, **MEASURED-B2**). The published npm package is NO-GO. **EXISTING** (#96) | No new third-party crate is required in principle: `serde_json` and `sha2` are already in the Host tree. **ASSUMPTION** | 97 third-party packages (96 crate names) plus 4 Rig crates on normal edges with default features off. 65 of those third-party names and the 4 Rig crates are not in the root `Cargo.lock`, which has 78 packages (**MEASURED-B2**, resolve only). Ten releases in 145 days, eight of them minor releases with breaking entries (section 8). **EXISTING** (upstream changelog). PENDING-B1: P14 |
| 9 | Async and transport requirements | A Node event loop inside the confined child. The Host crate has no async runtime and no HTTP client (`crates/switchyard-core/Cargo.toml`). **READING** | Blocking I/O is enough. **ASSUMPTION** | `next_step`, `model_response` and `answer` are synchronous (`rig:crates/rig-agent/src/run/mod.rs:830`, `:1067`, `:1355`). `Model::call` is async; upstream's own stepper drives it with a no-op waker and no runtime (`rig:tests/fixtures/agent_run_stepper/src/main.rs:43-51`). No tokio, hyper, reqwest, rustls or mio in the feature-off graph (**MEASURED-B2**; upstream guards it: `rig:tests/core/agent_run_stepper.rs:52-85`). The seccomp constraint in section 6.2 applies to B and C alike. PENDING-B1: P15 |
| 10 | Operational complexity | Two languages, a Node binary and source-built packages inside the sandbox, npm and Cargo pins (`crates/switchyard-core/src/execution/confined_pi/policy.rs:437-566`). **READING** | One Rust binary. **ASSUMPTION** | One Rust binary plus upstream tracking. **ASSUMPTION**. PENDING-B1: P14 |
| 11 | Long-term maintenance cost | Tracks Pi upstream. Already designated a proof of concept to be replaced (`docs/rust-first/README.md:45`). **EXISTING** | We own the loop, tool-call validation, history pairing and repair, and each provider wire format. For scale, Rig's `run/` module is about 4,100 non-test lines; a single-provider, non-streaming loop is smaller. **ASSUMPTION** | An upgrade means draining attempts (section 6.3), reviewing the new crate set and rerunning the conformance suite. `rig-agent` is before 1.0 and first shipped as its own crate in 0.41.0 (2026-07-28). **EXISTING** (upstream changelog) |
| 12 | Migration and rollback | Nothing to migrate. | A new sealed variant, selected only for new attempts (`docs/rust-first/README.md:55`; `docs/rust-first/runtime-protocol.md:133`, `:139`). Rollback is to stop selecting it. **READING** | Same as B. A Rig upgrade is also a new fingerprint and therefore a new attempt, never an in-flight migration. **READING** |

What the matrix shows before any measurement:

- On criteria 1, 3, 5, 6, 7 and 12, B and C are the same work, because the Host owns the answer in both. The loop does not decide them.
- C is ahead of B on criteria 2 and 4 by reading only: the checkpoint and the re-emission of unanswered calls already exist. Whether they hold through a kill is unmeasured.
- B is ahead of C on criteria 8 and 11: no new crates and no upstream release cadence to follow.
- A is the only option with recorded evidence. That evidence is credential-free and is not live readiness.

## 3. One end-to-end trace (Option C)

The trace follows one submission through a model call, a tool request, a receipt, a restart and a cancellation. "Runtime" is the confined child of section 6.1. "Host" is the Switchyard process. Every row is the proposed design, tagged READING where it reuses a mechanism that exists today and ASSUMPTION where it is new. No row has been executed with Rig. PENDING-B1: P1, P2, P7 and P12 cover rows 4, 7, 8 and 9.

| Step | What happens | Ledger | Persisted checkpoint | Effect keys | Usage limits | Approvals | Stop proof |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 0. Open | Host freezes the runtime configuration and the engine fingerprint (section 6.3), creates the cgroup leaf, the private state directory and the model socket, starts the child, and checks `hello`. | Host | Host creates the directory; no checkpoint yet | Host freezes the tool catalog that defines them | Host freezes budgets | Operator, on a digest the Host computes; the runtime takes no part | Host owns the leaf |
| 1. Admit | Host commits the transition and the outbox entry in one transaction, then sends `runtime.submit` with request ID and payload hash. Runtime records the admission durably and writes checkpoint 0. | Host | Runtime writes; Host records its sequence, digest and size | not involved | Host | none: a submission is not an approval | Host |
| 2. Model call | Runtime steps the run: `CallModel`. It builds the request from the frozen catalog and writes it to the model socket. Host counts the connection against the allowance before any byte flows. The forwarder reserves its own durable row, then calls the provider. | Host records usage | unchanged | not involved | Host at the socket; operator forwarder for the request cap. Runtime's own count is a report only | none | Host |
| 3. Accept the turn | Runtime passes the response to `model_response`. The run validates tool calls against the advertised set. | no entry | not persisted yet; the new turn is in memory only | not involved | Host | none: the response is untrusted input | Host |
| 4. Checkpoint before dispatch | Runtime serializes the run, writes checkpoint n durably, and reports sequence, digest and size. No tool request leaves the runtime before this. | Host records the checkpoint reference | Runtime writes; Host records | not involved | Host bounds the size (section 6.3) | none | Host |
| 5. Tool request | Runtime steps: `CallTools`. For each call it sends `execution.request` with the tool task ID derived from request ID, turn and slot (section 6.3), the effect key from the frozen catalog, scope, deadline, operation and payload hash. Host checks generation, route and catalog, recomputes `op-v1` and the payload hash, writes the intent, applies through the ExecutionEnv, writes the receipt, replies. | Host: intent and receipt | unchanged | Host derives and owns `op-v1`; the catalog, frozen by the Host, supplies the effect key; the model supplies neither | Host: effect deadline and budgets | none: a tool request cannot approve anything | Host |
| 6. Receipt | Runtime answers the call in the run. When the batch is complete it writes checkpoint n+1 and steps to the next model call. | Host already holds the receipt | Runtime writes; Host records | unchanged | Host | none | Host |
| 7. Restart after the write, before the reply | The child dies after the Host recorded the write and before the reply arrived. Host revokes the generation, terminates and proves the leaf empty, opens a new generation, starts a new child. The child loads checkpoint n after the Host's recorded digest matches. The run re-emits the unanswered call with the same turn and slot. The same tool task ID gives the same `op-v1`. Host finds the receipt and returns it. Nothing is applied twice. A prepared intent with no receipt is `execution_uncertain` and the mission goes to `needs_attention`. | Host: same intent, same receipt, no new effect row | Runtime reads; Host verifies the digest | Host: unchanged identity across the generation change | Host: a re-issued model call is a new counted request | none | Host: proof for the old generation before the new one starts |
| 8. Restart during a model call | The child dies mid-call. After restart the run re-issues `CallModel` for the same turn. Rig does not count the interrupted attempt. The Host and the forwarder do. | Host records usage | Runtime reads checkpoint n-1 | not involved | Host and forwarder count two requests; Rig reports one | none | Host |
| 9. Cancel | Operator cancels. Host commits the cancel, sends `runtime.abort`. Runtime stops stepping, drops the model call, writes a final checkpoint and reports. Host stops ExecutionEnv processes, terminates the child, and proves the leaf empty. Only then can `confirm_cancelled` be admitted. | Host | Runtime writes last; Host retains it for inspection | no new effect is admitted after the stop | Host | Operator issued the cancel | Host: cgroup proof. A runtime "idle" report is never the proof |

Mechanisms that exist today and that the trace reuses (**READING**): one-transaction transition and outbox (`docs/rust-first/README.md:252`); binding and generation fence, `op-v1` and payload-hash recomputation (`crates/switchyard-core/src/execution/pi_bridge.rs:424-442`); effect route allowlist (`crates/switchyard-core/src/service/pi_dispatch.rs:2013-2019`); existing intent returned or `Conflict` on a hash mismatch, and no rejection after the backend was entered (`crates/switchyard-core/src/service/pi_linux_write.rs:26-91`); connection allowance (`crates/switchyard-core/src/budget.rs:522-535`); stop and proof (`crates/switchyard-core/src/execution/confined_pi/mod.rs:622-667`); host-proved settle (`crates/switchyard-core/src/service.rs:3645-3653`).

Where the other options differ:

| Step | Option A (Pi) | Option B (own loop) |
| --- | --- | --- |
| Checkpoint (1, 4, 6) | Pi's own session store in the private state directory. The Host does not record a digest per step. "Pi commits tool intent before executing it" (`docs/rust-first/README.md:89`). | Same custody as C. The format is ours. |
| Tool task ID (5) | Pi's public Tool API `taskId` (`docs/rust-first/runtime-protocol.md:86`). | Any durable ID the loop writes before dispatch. |
| Model call (2, 8) | pi-ai client with retries frozen off, one call per connection (`tools/model-forwarder/README.md:53-57`). | Own client; same rule. |
| Cancel (9) | Pi's cooperative abort, then the same Host proof. | Same as C. |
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

Parts of Rig that are outside this boundary and stay unused: tool execution inside the runtime, hooks, memory, retrieval, MCP clients, provider-hosted tools (`rig:crates/rig-agent/src/run/spec.rs:32`), Rig's HTTP clients, the `rig` facade crate, and the futures driver. `rig-memory` is a non-optional dependency of `rig-agent` (`rig:crates/rig-agent/Cargo.toml:30`), so it is compiled but must not be called.

No Rig type crosses the process boundary or appears in the Host crate. The Host sees protocol frames and an opaque checkpoint reference. This keeps the Host indifferent to the choice between B and C.

**How an untrusted model response is prevented from authorizing work.** A model response is data that becomes, at most, a tool request. Each gate below is Host code that exists today (**READING**) and none of them depends on the loop:

1. A runtime reply that carries an authority key (`verified`, `approved`, `published`, `quiescent`, `missionStatus`, `verification`, `publication`) is refused (`crates/switchyard-core/src/execution/pi_bridge.rs:607-630`).
2. An adapter that does not certify mission facts cannot have one admitted: "adapter has no mission-fact or execution-quiescence authority" (`crates/switchyard-core/src/execution/adapter.rs:384-415`). The proposed variant certifies nothing (section 5.3).
3. Host facts are an allowlist that the runtime cannot reach (`crates/switchyard-core/src/service.rs:2612-2636`, `:3645-3653`). Runtime notifications "cannot set mission state" (`docs/rust-first/README.md:117`).
4. The only frame a runtime may originate is `execution.request` (`crates/switchyard-core/src/execution/pi_bridge.rs:424`), and only four operations are routed; everything else is rejected (`crates/switchyard-core/src/service/pi_dispatch.rs:2013-2019`).
5. The Host recomputes the operation ID and the payload hash, and refuses a mismatch (`crates/switchyard-core/src/execution/pi_bridge.rs:432-442`). A changed payload under one identity is `operation_conflict` (`crates/switchyard-core/src/error.rs:228`).
6. Verification is a Host run. A runtime-reported pass is refused as `verification_not_host_run` (`crates/switchyard-core/src/error.rs:246`; `docs/rust-first/README.md:299`).
7. Plan approval targets a digest the Host computes and the operator confirms (`docs/rust-first/runtime-adapter-contract.md:42`, `:180-190`).
8. Effects run in the Host's sandbox for the workspace, not in the runtime process (`docs/rust-first/README.md:264-268`).

Rig's own checks (`TurnPolicy::allows`, the advertised-tool guard at `rig:crates/rig-agent/src/run/mod.rs:443-450`) sit in front of these gates. They reduce noise. They are not relied on.

## 5. Proposed sealed contract

### 5.1 `AgentRuntime`

**Proposed.** The D5 sketch (`docs/rust-first/runtime-adapter-contract.md:78-128`) is kept as written. Two additions are proposed for a runtime that checkpoints. The signatures are illustrative. They exist only in this document. This record extracts nothing.

```rust
// Illustrative only. Not code in this repository.

/// What `hello()` reports and the Host freezes into `attempts.runtime_config_json`.
pub(crate) struct EngineFingerprint {
    pub engine: &'static str,         // "rig-agent", or "switchyard-loop" for Option B
    pub engine_version: String,       // "0.47.2"
    pub engine_source: String,        // registry checksum or commit of the pinned source
    pub checkpoint_format: u32,       // rig_agent::run::RUN_FORMAT, 7 at this tag
    pub lockfile_digest: String,      // SHA-256 of the lockfile the runtime binary was built from
    pub tool_catalog_digest: String,  // the frozen catalog of section 6.5
    pub run_spec_digest: String,      // preamble, turn budget, tool choice, retry settings
    pub model: String,                // provider model identifier
}

/// A claim by the runtime about its latest durable checkpoint. The Host records it.
pub(crate) struct CheckpointRef {
    pub seq: u64,
    pub digest: String,               // SHA-256 of the checkpoint bytes
    pub bytes: u64,
    pub format: u32,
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

1. `admit` is answered from the runtime's own durable admission record, not from the run. `inspect` returns Known, Absent or Unknown from that record. Rig supplies neither (criterion 1).
2. Every `execution.request` carries the `CheckpointRef` of the checkpoint that contains the model turn the request came from. A request without one is refused.
3. `quiescence` reports runtime idle and open tool tasks, and never execution quiescence (`docs/rust-first/runtime-adapter-contract.md:72`, `:89`).
4. `abort` distinguishes accepted from settled. Stepping stops at the next step boundary.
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

If every value equals `Confined`, the Host needs no new branch for the native variant. That is the test of the #185 design: a second real adapter that differs only in its child program and its fingerprint.

## 6. Proposed runtime mechanics

### 6.1 Process boundary

**Proposed: a separate, supervised, confined child process.** It is a small Switchyard-owned Rust binary that links the loop (Rig's `rig-agent` with default features off, or our own), speaks the existing JSON Lines protocol on stdio (`docs/rust-first/runtime-protocol.md:11-13`), and reaches the model only through the Host-provided socket. It executes no tool. This answers open question 1 of the adapter contract (`docs/rust-first/runtime-adapter-contract.md:227`) as a proposal for the owner.

Reasons:

- The process that parses model output shares no address space with the ledger, the future credential broker ([#222](https://github.com/kortiene/switchyard/issues/222)) or the delivery credentials.
- The existing stop proof is a cgroup proof about a child. An in-process loop has nothing to kill and nothing to prove empty.
- A model response that makes the loop panic or exhaust memory ends a child under frozen limits, not the Host.
- The bubblewrap policy, the model socket, the budgets and the conformance rows F1–F3 are reused, not redesigned. The adapter contract already says a native runtime in its own process "implements the same wire protocol" (`docs/rust-first/runtime-adapter-contract.md:130`).
- The D6 "Observable shutdown" row requires running "under the Rust process supervisor" (`docs/rust-first/runtime-adapter-contract.md:172`).

Alternative considered: step the run inside the Host. It removes the IPC and lets a checkpoint and an effect intent share one SQLite transaction. It costs: the engine's dependency tree inside the Host's trusted base, a provider wire client in the Host, no separate limits, and no stop proof for the loop. It is not proposed.

Packaging (**proposed, open**): the runtime binary is its own Cargo package with its own committed lockfile, outside the root workspace lock, as `runtime/pi-source` keeps its own npm lock today. The root `Cargo.lock` then gains no package. No `cargo deny`, `cargo audit` or `cargo vet` step exists in `.github/workflows/` at the cited commit (**READING**), so a review process for the new crate set would have to be defined either way.

### 6.2 Model endpoint and credential isolation

**Proposed: the native runtime holds no credential and has no network.** It reuses the route that exists:

- The Host mounts one Unix socket at `/model-proxy/endpoint.sock` and announces it by environment (`crates/switchyard-core/src/execution/confined_pi/egress.rs:25-28`). The network namespace is empty (`crates/switchyard-core/src/execution/confined_pi/policy.rs:472`).
- The Host splices bytes and does not parse HTTP (`docs/rust-first/s3-model-egress.md:48-54`). It counts and bounds connections.
- The provider key lives in the operator-run loopback forwarder, which is "not Switchyard" (`tools/model-forwarder/README.md:3-7`). This is confined-Pi D1(b) (credential location), signed on #166 and on `main`.
- The host broker, confined-Pi D1(a), is [#222](https://github.com/kortiene/switchyard/issues/222), deferred to after GA. A native runtime under this proposal works with either, because it only sees the socket.

This record changes nothing in [#166](https://github.com/kortiene/switchyard/issues/166), [#167](https://github.com/kortiene/switchyard/issues/167) or #222. Those stay with their owners. The first provider, the spend ceiling and the authorization of any live call are theirs (`docs/rust-first/runtime-adapter-contract.md:228`).

A constraint found while writing this record, which applies to Options B and C equally:

- The bridge seccomp filter denies `sendto`, `sendmsg`, `recvfrom` and `recvmsg` (`runtime/pi-source/confinement/lockdown.c:48-59`), and its comment says the filter is built for a client that uses `write` and `read` (`runtime/pi-source/confinement/lockdown.c:97-102`).
- Rust's standard `UnixStream` writes with `sendto` and reads with `recvfrom`. The same descriptor wrapped as a `File` uses `write` and `read`. **MEASURED-B2** on aarch64 with rustc 1.99.1 (appendix). The filter itself is x86_64-only and was not executed.
- Therefore a Rust runtime must do its socket I/O with `read(2)` and `write(2)` on the descriptor, or the filter must be changed under security review. Common async HTTP stacks are expected not to run unmodified (**ASSUMPTION**: none was tested). The proposal is to adapt the client, not the filter.

Note for the owners of #166 and #167, not changed here: at the cited commit `docs/rust-first/README.md:268` and `:272` still say the runtime process and the bridge hold model credentials, while the forwarder README says Switchyard never holds the key. The signed design on #166 expects those lines to be revisited with the forwarder work.

### 6.3 Checkpoint version, fingerprint and size policy

The central question of R1: does Rig 0.47.2 give the host a serializable, versioned run checkpoint, or must the run be rebuilt by replaying a host-recorded transcript?

By reading, **it gives a checkpoint**. `AgentRun` derives `Serialize` and `Deserialize`, carries a `format` field checked against `RUN_FORMAT = 7`, refuses unknown keys, and refuses another format with a named error (`rig:crates/rig-agent/src/run/mod.rs:282-354`). A resumed process "re-obtains the unanswered calls from `next_step`" (`rig:crates/rig-agent/src/run/mod.rs:264-267`). A persisted run resumes "in any non-terminal state except a pending invalid tool-call resolution" (`rig:crates/rig-agent/src/run/mod.rs:804-829`). **READING**.

Whether that checkpoint survives a kill and yields the same receipt and exactly one write is **not established**. PENDING-B1: P1, P2. Until then the central question is open, and this record does not answer it.

Proposed policy:

1. **Persist before dispatch.** No tool request leaves the runtime from a model turn that is not in a durable checkpoint. This mirrors "Pi commits tool intent before executing it" (`docs/rust-first/README.md:89`) and the D6 identity row (`docs/rust-first/runtime-adapter-contract.md:170`).
2. **Version lock, frozen per attempt.** The engine fingerprint of section 5.1 is frozen into the attempt. A reopen with another fingerprint is an explicit block with state retained (row E1; `docs/rust-first/runtime-protocol.md:133`). A Rig upgrade applies to new attempts only. There is no in-flight migration, and upstream offers none: "There is no converter. Finish or discard the runs you parked before you upgrade" (`rig:MIGRATING.md:2292-2298`).
3. **Custody (open).** Proposed default: the checkpoint is a file in the runtime-private state directory that the Host creates and owns, written with fsync and an atomic rename; the Host records `{seq, digest, bytes, format}` in its ledger and verifies the digest before it lets a new generation resume. Alternative: the Host stores the checkpoint bytes in the ledger, in the same transaction as the effect intent. The bridge frame limit is 65,536 bytes (`runtime/pi-source/pins.json`; `crates/switchyard-core/src/execution/pi_bridge.rs:232-254`), so that alternative needs a protocol extension.
4. **A lower sequence is uncertainty.** If the runtime resumes from a checkpoint older than the one recorded with a dispatched effect, the Host refuses to continue: `execution_uncertain`, then `needs_attention`. The payload-hash check is the second, independent backstop.
5. **Tool task identity.** Proposed: `toolTaskId = "run-v1:" + requestId + ":" + turn + ":" + slot`. The request ID is the Host-issued `attempt:command` of the admitted submission. Turn and slot are functions of persisted run state. The provider call ID is excluded: the protocol already says a provider's label is not sufficient (`docs/rust-first/runtime-protocol.md:86`), Rig says IDs "may repeat across turns" (`rig:crates/rig-agent/src/run/calls.rs:152-153`), and Rig mints a random one when the provider sends none (`rig:crates/rig-core/Cargo.toml:77`). The request ID is included because a run is built for one prompt and its turn counter starts at zero (`rig:crates/rig-agent/src/run/mod.rs:368-383`), so two submissions in one session would otherwise collide. Gap: `ExecCall` exposes the call ID and name but not turn or index (`rig:crates/rig-agent/src/run/calls.rs:22-60`). PENDING-B1: P3.
6. **Size and content.** Upstream states that serialized state "includes conversation content and every recorded provider response body, so its sensitivity and size grow with the run. Hosts must apply their persistence and redaction policy before storing it" (`rig:crates/rig-agent/README.md:88-93`). Proposed: a frozen maximum checkpoint size per attempt; exceeding it is `runtime_budget_exhausted`, not truncation. The checkpoint is classified like session storage: private to the runtime directory, never in the ledger export, the event log or receipts. Whether the raw response body may be dropped is PENDING-B1: P5. The size limit value is an open decision.
7. **Integrity.** A digest mismatch, a truncated file or a refused format blocks the reopen and retains the file for inspection. PENDING-B1: P4, P6.

### 6.4 Failure behavior

**Proposed.** Every failure maps to a category that exists today (`crates/switchyard-core/src/error.rs:223-252`; `docs/rust-first/runtime-protocol.md:137`). Nothing here adds a retry.

| Failure | Host behavior | Category |
| --- | --- | --- |
| Child exits or the frame is corrupt or oversized | Close, revoke the generation, stop and prove, reconcile | `execution_uncertain` as a Host fact (`crates/switchyard-core/src/service/pi_dispatch.rs:535-546`) |
| Checkpoint format, digest or fingerprint does not match | Block the reopen, retain state | incompatible reopen (row E1) |
| Checkpoint older than the last dispatched effect | Do not resume | `execution_uncertain` |
| Same operation ID, different payload | No apply | `operation_conflict` |
| Intent without receipt after a crash | No apply; reconcile or block | `execution_uncertain` |
| Stale generation or wrong binding | Refuse before any read or effect | `stale_generation`, `binding_mismatch` |
| Model request past the allowance, wall or CPU budget | Stop and prove | `runtime_budget_exhausted` (`crates/switchyard-core/src/service/budget.rs:101`) |
| Model transport error or provider error | The run fails the turn. No retry. The Host decides what happens to the attempt | reported; uncertainty if an effect is open |
| Run ends in `MaxTurns` or an invalid tool call | Reported as an observation. The mission state does not change by itself | observation only |
| Abort not settled in time | Escalate through the supervisor | `cancellation_timeout` |

In every row, a non-terminal mission that meets uncertainty goes to `needs_attention` and is never retried as a new operation (`docs/rust-first/runtime-adapter-contract.md:75`).

### 6.5 Frozen tool catalog

**Proposed.** The catalog is Host data, frozen per attempt and part of the fingerprint. It lists, for each tool: name, JSON schema, the single ExecutionEnv operation it maps to, and its effect key or keys (for example `write-file:v1`, as the Pi forwarders use today: `runtime/pi-source/src/forwarders.ts:1-55`). It contains no workflow tool (D1.1) and no provider-hosted tool.

The runtime advertises exactly the frozen catalog on every model call and records it with `advertise_tools` (`rig:crates/rig-agent/src/run/mod.rs:439-450`). A call outside the catalog is refused twice: by the run's policy, and by the Host's route allowlist. A catalog that differs after a restart changes the fingerprint and blocks the reopen. This is the D6 "Controlled registry/execution" row (`docs/rust-first/runtime-adapter-contract.md:171`).

### 6.6 Retry controls and request counting

**Proposed.**

- **Transport retries are off.** Rig's model driver contains none (criterion 7). The Switchyard transport adds none. PENDING-B1: P8 must show one request at the transport per `CallModel`.
- **Model-level retries are off unless frozen.** `max_invalid_tool_call_retries` defaults to 0 (`rig:crates/rig-agent/src/run/spec.rs:109`). A run built from a spec carries `DEFAULT_OUTPUT_RETRIES = 1` for structured-output validation (`rig:crates/rig-agent/src/run/spec.rs:137`; `rig:crates/rig-agent/src/run/mod.rs:1730`), which applies only when output validation is configured. Proposed: set every retry setting to zero and freeze the values in `run_spec_digest`, beside today's frozen `retryEnabled: false`, `retryMaxRetries: 0`, `streamMaxRetries: 0` (`crates/switchyard-core/src/freeze.rs:31-36`).
- **The Host counts requests.** The count that enforces the limit is taken at the transport boundary: the Host's connection allowance and the forwarder's durable reserve rows. `MAX_MODEL_REQUESTS` is 40 (`crates/switchyard-core/src/budget.rs:43`). The runtime's `UsageClaim` is compared, never trusted.
- **One request per connection.** The Host's counter counts connections, and it is correct today because "one call is one connection" (`tools/model-forwarder/README.md:53-57`). A native client must keep that property: no keep-alive and no pooling. Otherwise the allowance under-counts.
- **A re-issue is a paid request.** After an interruption the run re-issues the same turn, and Rig does not count the first attempt (`rig:crates/rig-agent/src/run/mod.rs:804-829`: "Re-issues are not budgeted"). The Host does. PENDING-B1: P7.
- **Turn budget.** `max_turns` is set from the frozen budget and is a second, weaker bound inside the runtime.

## 7. Reconciliation

With the eight decisions of [runtime-adapter-contract.md](runtime-adapter-contract.md):

| Decision | Result | Detail |
| --- | --- | --- |
| D1. The agent is simple; the Host decides | **consistent** | Section 4. The runtime gets no workflow tool and certifies nothing. |
| D2. Sealed set with declared profiles | **consistent** | One new variant, every profile declared (section 5.3). D2.5 already names the native runtime as "the only planned additional adapter" (`runtime-adapter-contract.md:51`). |
| D2.6. Deferred extraction | **consistent**, with a sequencing note | Extraction "does not start before the thin issue-to-PR path works" (`runtime-adapter-contract.md:53`). R1 extracts nothing. R2 is gated on #102 by #260. |
| D3. Two contracts | **consistent** | The runtime never implements `ExecutionEnv` (section 5.2). |
| D4. Contract surface | **needs amendment (proposed text)** | Add a row: "Checkpoint: a runtime that persists a resumable run reports `{seq, digest, bytes, format}` for each durable checkpoint. The Host records it and refuses to resume a new generation from a checkpoint whose digest does not match or whose sequence is lower than the one recorded with a dispatched effect." Add to the Versioning row: "The fingerprint includes the engine name and version, the checkpoint format, the lockfile digest, the tool catalog digest and the run settings." |
| D5. Rust sketch | **needs amendment (proposed text)** | Add `checkpoint` and `usage_claim` as in section 5.1, and the `Native` variant already indicated in the sketch's comment. |
| D6. Conformance suite and native gate | **needs amendment (proposed text)** | (a) Reproducible build row: replace "not built from `Cargo.lock`" with "not built from a committed lockfile (the workspace `Cargo.lock` or the runtime package's own) under the pinned toolchain". (b) New case E3: "Reopen from a checkpoint older than the last dispatched effect: `execution_uncertain`, no apply, state retained." (c) New case G1: "Model call interrupted and re-issued: the transport-boundary count increases by one for each issue; the runtime's own count is not used for the limit." (d) Credential row `:174`: **open**, see below. |
| D7. Plan approval and workspace | **consistent** | Not touched. The runtime sees a work brief, never an approval. |
| D8. Sequencing | **consistent** | D8.3 places the extraction at the start of native runtime work, "not before the thin path works", and asks for coordination with #112 (`runtime-adapter-contract.md:197`). R1 is an evaluation, not the start of that work. |
| Open question 1 (process boundary) | **open**, proposed answer | Separate confined child (section 6.1). Owner decides. |
| Open question 2 (first provider) | **open** | Belongs to #166 and #167. This record only requires that the runtime sees a socket, not a provider. |

With the Sprint-2 confined-Pi decisions signed on #166, where they constrain any runtime:

| Decision (source: #166) | Result | Detail |
| --- | --- | --- |
| Confined-Pi D1 (credential location): (a) host broker, (b) operator forwarder as fallback, (c) key inside the runtime rejected | **consistent** | Section 6.2. The native runtime holds no key under (a) or (b). Option (c) stays rejected for it too. |
| Confined-Pi D8 (limits): the run guardrails of #166 §3.4, accepted as written; a change needs a successor attempt | **consistent** | Section 6.6. The same frozen budgets apply. The native runtime adds a checkpoint size limit, which is a new frozen value and an open decision. |
| Confined-Pi D9 (rewording of adapter-contract row `:174`) | **open** | The row at the cited commit still reads "Model credentials reachable from the Host or agent sandbox". The signed rewording belongs to the broker work (#222). This record does not edit the row and depends on neither wording. |

With [#185](https://github.com/kortiene/switchyard/issues/185) (closed, delivered by #187): **consistent**. The five gaps were closed with declared profiles and exhaustive matches and no trait. The proposal uses those profiles unchanged and needs no `is_confined()` style branch (section 5.3). If B1 or R2 finds a Host branch that the native variant needs and no profile expresses, that is a new profile field to propose, not a variant check.

With [#112](https://github.com/kortiene/switchyard/issues/112) (open, C3 extraction of `service.rs`): **consistent**, with an ordering constraint that is **open**. #112 states that a new runtime abstraction is not part of that extraction. D8.3 asks the two to be coordinated. Proposed: #112 lands first or the trait extraction is rebased on it, and neither issue moves the other's code. The owner of #112 and the architect decide the order.

## 8. Comparison with Pi, and rollback

| Aspect | Pi Durable today | Native runtime with Rig (Option C) | Basis |
| --- | --- | --- | --- |
| Dependency footprint | Node 22.23.4, TypeScript 7.0.2, 5 source-built packages, 114 npm lock entries | 97 third-party packages plus 4 Rig crates on normal edges, default features off; 69 crate names new to the root lock (65 third-party, 4 Rig) | **MEASURED-B2** (count, resolve only); PENDING-B1: P14 |
| Async and transport | Node event loop; pi-ai HTTP client; stream I/O by `write` and `read` | No async runtime in the graph; host-supplied transport; socket I/O must avoid `send` and `recv` | **MEASURED-B2**, **READING**; PENDING-B1: P15 |
| Version churn | One pinned commit, source-built; published package NO-GO | 10 releases from 0.40.0 (2026-07-10) to 0.47.2 (2026-12-02); 8 minor releases, each with entries marked breaking; `0.48.0-rc.1` to `rc.3` already tagged | **EXISTING** (`rig:CHANGELOG.md`; tag list in the appendix) |
| Persisted-state churn | Pi session schema is Pi's; frozen by fingerprint | `RUN_FORMAT` changed in 0.44 (`rig:CHANGELOG.md:460`), 0.45 (`:434`) and 0.47 (`:276`); no converter (`rig:MIGRATING.md:2292-2298`) | **EXISTING** |
| Testability | 41 Node and 219 Rust tests at S2 acceptance; confined suites x86_64 only | The run is a pure state machine: no I/O, deterministic to step, testable without a model. Upstream runs its own stepper fixture | **EXISTING** (#96), **READING** (`rig:crates/rig-agent/README.md:78-106`) |
| Operational cost | Node binary and package tree mounted read-only into the sandbox; two toolchains | One static binary; one toolchain. Rig's minimum Rust is 1.97.1 (`rig:Cargo.toml:205-209`); Switchyard pins 1.99.1 | **READING**; PENDING-B1: P14 |
| License | (unchanged) | MIT (`rig:LICENSE`) | **READING** |

**Rollback: how to discard the experiment without changing a Pi mission.**

- R1 adds no code to the production workspace, no dependency to the root `Cargo.lock`, no CLI option and no adapter variant. Discarding R1 is deleting the experiment directory owned by #261 and this file. No Pi mission can observe either.
- If a native variant is ever added, runtime selection is frozen per attempt, and "runtime replacement applies to new attempts" (`docs/rust-first/README.md:55`). A Pi attempt keeps its adapter name, fingerprint and session store until it is terminal. Removing the native variant later affects only attempts that selected it; they would be cancelled and succeeded by a new attempt on another runtime.
- The Host-side changes proposed here (checkpoint reference, fingerprint fields) would be additive and would not be read for `fake`, `pi-probe-v1` or `pi-confined-v1` (`crates/switchyard-core/src/execution/adapter.rs:147-155`).
- Because no Rig type crosses the process boundary, replacing Rig with Option B is a new child binary and a new fingerprint. The Host contract does not change.

## 9. Assumptions, open decisions, and review before extraction

Assumptions (none verified):

1. A small synchronous HTTP/1.1 client over the Unix socket, using `read` and `write`, can serve as the transport for Rig's `Model`, driven without an async runtime as upstream's stepper fixture does. PENDING-B1: P15.
2. Non-streaming model calls are sufficient for the first provider, so no idle timer is needed (`rig:crates/rig-core/src/driver.rs:63-70`).
3. Turn and slot index are reachable through a supported path, or upstream would accept a getter. PENDING-B1: P3.
4. The checkpoint size stays within a bound that can be frozen for a mission of at most 40 model requests. PENDING-B1: P5.
5. `rig-memory` and the other unused parts compile in without running code at start-up.
6. The existing bubblewrap policy needs only a different program and mounts for a static Rust binary, not a different shape.
7. Option B's size estimate (smaller than Rig's `run/` module) is a guess.

Open decisions. Every item is **proposed**; none is decided here.

| # | Decision | Proposed | Who decides |
| --- | --- | --- | --- |
| O1 | Process boundary for the native runtime (adapter-contract open question 1) | Separate confined child (6.1) | Sekou (owner), on Jeli's (architect) advice |
| O2 | Engine for the first native runtime: Rig or own loop | Rig as the R1 candidate; own loop as the named fallback (section 10) | Sekou, in #263, after B1's results |
| O3 | Checkpoint custody: runtime-private file with a Host-recorded digest, or bytes in the Host ledger | Runtime-private file (6.3) | Jeli |
| O4 | Tool task ID formula | `run-v1:` + request ID + turn + slot (6.3) | Jeli |
| O5 | Checkpoint size limit, and whether raw provider bodies are kept | A frozen limit; value after P5 | Sekou (limit is policy), Jeli (format) |
| O6 | Packaging: own package and lockfile, or root workspace member | Own package and lockfile (6.1) | Jeli |
| O7 | Dependency review process for the new crate set | Define before R2; none exists in CI today | Sekou |
| O8 | Rig upgrade policy | Pin an exact version; upgrade only between attempts; rerun the conformance suite | Jeli |
| O9 | Steering. `AgentRun` has no public way to add a user message mid-run (`rig:crates/rig-agent/src/run/mod.rs:413-430`); a steer would end the run at a tool-round boundary and start a new run with history | Out of R1; decide before R2 | Jeli |
| O10 | Amendments to D4, D5 and D6 (section 7) | Text as proposed | Sekou accepts the contract; Jeli reviews the text |
| O11 | Order of the trait extraction relative to #112 | #112 first | Owner of #112 and Jeli |
| O12 | Seccomp: adapt the client to `read` and `write`, or amend the filter | Adapt the client (6.2) | Jeli; a filter change would need a security review |
| O13 | Adapter name and where the conformance suite is tracked (adapter-contract open question 3) | `native-rig-v1`; a dedicated gate issue as #96 was | Sekou |
| O14 | First provider and any live call | Not in scope | Owners of #166 and #167 |

Review needed before any extraction:

1. B1's measurements recorded and every `PENDING-B1:` item in section 11 closed as pass, fail or not measured.
2. The #263 decision, by the owner.
3. An accepted contract: either this text or a revision of [runtime-adapter-contract.md](runtime-adapter-contract.md), whose status is still "proposed".
4. #102, as #260 requires.
5. A security review of the process boundary, the checkpoint custody and the seccomp constraint.
6. A dependency review of the resolved crate set.
7. Agreement with the owner of #112 on ordering.

## 10. Provisional recommendation

**PROVISIONAL: continue.** Carry R1 to the #263 decision with Option C as the candidate engine, inside the boundary and contract proposed above. Keep Option B as the named fallback with the same boundary and contract. Keep Option A unchanged for M1 and for #223.

This is provisional because it rests on reading and on one dependency resolution. No kill, restart, cancellation or request count has been measured with Rig. "Continue" means "finish the evaluation and decide". It does not mean "adopt", and it does not authorize R2.

Why continue, by reading:

- Rig's `AgentRun` is a state machine with no I/O that can be persisted between steps and that re-emits unanswered tool calls after a resume. That is the shape the Host needs.
- With default features off it brings no async runtime, no network HTTP client implementation and no TLS stack, and upstream guards the runtime-free property with a test.
- Everything the Host must own stays with the Host in the proposed boundary, and the Host would not be able to tell Rig from an own loop.

Why not adopt unconditionally:

- Persisted runs were invalidated by three of the last four minor releases, with no converter.
- Eight minor releases with breaking changes in five months, before 1.0.
- 97 third-party packages enter the process that parses model output.
- Rig supplies no admission, no inspect and no steering; the driver must.

Measured results that would change the recommendation:

| Result | Change |
| --- | --- |
| A second write, or a different operation ID or receipt, after a kill and restart (P2) | **Stop** Option C. The mandatory identity row is unproven. |
| The checkpoint cannot be resumed in a new process, or resumes at a different step (P1) | **Revise** to Option B, or to a host-recorded transcript design, which would be a new record. |
| Turn and slot unreachable without private or serialization internals, and no stable alternative (P3) | **Revise**: needs an upstream change or Option B. |
| An incompatible or corrupted checkpoint is accepted silently (P4, P6) | **Revise**: the Host digest becomes the only guard; reassess. |
| The checkpoint grows without a workable bound, or cannot drop raw bodies (P5) | **Revise**: custody and limits change; possibly Option B. |
| More than one request at the transport per model step, or an uncounted paid request (P7, P8) | **Stop** until fixed. A usage limit that under-counts is not a limit. |
| The feature-off build pulls an async runtime or TLS stack in B1's actual build (P14) | **Revise** to Option B. |
| Socket I/O cannot be done under the existing seccomp filter without weakening it | **Revise**: affects B and C; needs a security decision first. |
| All of P1–P13 pass | Recommendation becomes **continue**, no longer provisional, still conditional on #263 and #102. |

Mandatory guarantees. If any one of these is unproven, Option C cannot be adopted unconditionally, whatever else passes:

1. **One effect across a restart.** Same `op-v1`, same receipt, one write, after a kill between the Host's record and the runtime's reply, in a new generation (D6 rows D1, D4, E2; the "Stable tool-effect identity" gate row).
2. **Every paid model request counted by the Host.** Including a re-issued call after an interruption, with no transport retry.
3. **An incompatible checkpoint is refused, with state retained** (row E1).
4. **The stop proof is the Host's**, and holds with the native child (rows B1–B3). The confined suites run only on x86_64, so this cannot be shown on the host this record was written on.
5. **No credential in the runtime and no egress except the frozen endpoint** (the credential row of D6), under the existing confinement.

Guarantees 4 and 5 are R3 scope in #260 ([#266](https://github.com/kortiene/switchyard/issues/266)–[#268](https://github.com/kortiene/switchyard/issues/268)). R1 cannot prove them. They are listed so that an R1 pass is not read as adoption.

## 11. PENDING-B1 register

Each item is a measurement this record waits for. If B1 did not measure an item, it is recorded in #263 as a gap, not as a pass.

- PENDING-B1: **P1** checkpoint round trip. Serialize the run in each of four states (before the first model call, awaiting a model response, a tool batch partly answered, done). Kill the process. Deserialize in a new process. Record whether `next_step` returns the same step, turn, call IDs and slot order. Record the serialization format used.
- PENDING-B1: **P2** one-write crash proof. Kill after the Host records the write and before the reply reaches the run. Restart in a new generation from the same checkpoint. Record the operation ID before and after, the receipt returned, and an independent count of writes to the fixture (must be 1).
- PENDING-B1: **P3** tool task identity. Which fields were used to derive the tool task ID. Whether turn and slot index were obtained without relying on the serialized form of `ExecCall`. Whether two runs in one session can produce the same ID.
- PENDING-B1: **P4** incompatible checkpoint. Load a checkpoint with another `format` value and one with an unknown key. Record the exact error text, that no step was emitted, and that the file was retained.
- PENDING-B1: **P5** checkpoint size. Bytes per checkpoint at each turn of a realistic run, with the raw provider body kept and with it set to null. Largest checkpoint. The turn at which it passes 65,536 bytes. Whether dropping the raw body changes any later step.
- PENDING-B1: **P6** checkpoint integrity. One flipped byte and one truncated file: refused, or accepted.
- PENDING-B1: **P7** interrupted model call. Kill during a model call. After restart, record the step emitted, the transport-boundary request count, and Rig's `usage()` and `completion_calls().len()`.
- PENDING-B1: **P8** retries off. With the transport returning an error, a 5xx and a timeout, record the number of requests seen at the transport for one `CallModel` step.
- PENDING-B1: **P9** changed payload under one identity. Expect `operation_conflict` and no second write.
- PENDING-B1: **P10** stale generation. Expect a refusal before any read or effect.
- PENDING-B1: **P11** unknown outcome. An intent with no receipt. Expect `execution_uncertain`, no apply, and a run that does not advance.
- PENDING-B1: **P12** cancellation in flight, once during a model call and once during a tool batch. Record the state left, the runtime's idle report, the time to a proven stop, and that no effect happened after the stop.
- PENDING-B1: **P13** denied route. The model asks for a tool that was not advertised and for one that the Host does not route. Record what the run emits, what the Host refuses, and that the effect count is zero.
- PENDING-B1: **P14** dependencies. The resolved package set of B1's actual build (count and names), its lockfile digest, features, toolchain, clean build time and binary size. Whether tokio, hyper, reqwest, rustls or mio appear.
- PENDING-B1: **P15** async and transport. How the model call was driven (executor, unary or streamed, any timer thread) and which transport was used.
- PENDING-B1: **P16** comparison. Pass, fail or untested for each S2 row of #96 and each D6 case A1–E2.
- PENDING-B1: **P17** gaps. Every place where the prototype needed a Rig-private field, a patch or a workaround.
- PENDING-B1: **P18** admission. Restart before and after admission gives one submission; inspect answers Known, Absent or Unknown from the runtime's own record.

## Appendix: evidence gathered for this record

All commands were run on 2026-12-22 on an aarch64 Ubuntu 24.04 host. None called a model provider. None used a credential.

| Check | Command | Result |
| --- | --- | --- |
| Upstream source | `git clone --depth 1 --branch v0.47.2 https://github.com/0xPlaygrounds/rig` | Tag object `16674ae…`, commit `681638f…` |
| Feature-off dependency tree | In a scratch crate outside this repository, with path dependencies on that clone and `default-features = false` for `rig-agent` and `rig-core`: `cargo +1.99.1 tree -e normal --target aarch64-unknown-linux-gnu` | Exit 0. 102 unique packages: the scratch crate, 4 Rig crates, 97 third-party (96 names; `syn` resolves in two major versions). Same count for `x86_64-unknown-linux-gnu`. None of tokio, hyper, reqwest, rustls, native-tls, openssl, mio, h2, rmcp. A fresh resolution, not upstream's lockfile. Nothing was compiled. |
| Overlap with the root lock | Package names of the tree against the names in `Cargo.lock` | Root lock: 78 packages. 31 names in common, 13 of them at the same version. 70 names are not in the root lock: 65 third-party, the 4 Rig crates, and the scratch crate itself. |
| Pi lock size | Count of entries in `runtime/pi-source/package-lock.json` | 114 non-root entries, lockfile version 3 |
| Upstream tags | `git ls-remote --tags https://github.com/0xPlaygrounds/rig` | `v0.40.0` to `v0.47.2`, and `v0.48.0-rc.1` to `rc.3` |
| `UnixStream` system calls | A short Rust program on a local socket pair, built with `rustc +1.99.1 -O`, run under `strace -e trace=read,write,sendto,recvfrom,sendmsg,recvmsg,socketpair` | Exit 0. `UnixStream` write is `sendto(…, MSG_NOSIGNAL, …)` and read is `recvfrom`. The same descriptors as `File` use `write` and `read`. aarch64 only; the seccomp filter was not executed. |
| Retry code in Rig's model driver | `grep -i -c -e retry -e retries -e backoff` over `rig:crates/rig-core/src/driver.rs` and the three files `dyn_model.rs`, `http_transport.rs`, `local.rs` under `rig:crates/rig-core/src/driver/` | 0 matches in each of the four files (grep exit 1, which is what a zero count returns) |
| Confined suites (`cli_confined`, `linux_execution`, bridge suites) | not run | x86_64 only; out of scope for a document |
