# Rig runtime boundary: options, proposed contract and recommendation

Status: **proposed**. This is the design record for [#262](https://github.com/kortiene/switchyard/issues/262) (tracker [#260](https://github.com/kortiene/switchyard/issues/260), R1). It decides nothing. It does not extract a trait, add a dependency, change the CLI or the runtime selection, or touch the confined-Pi trial ([#223](https://github.com/kortiene/switchyard/issues/223)). FakeRuntime stays the default.

Its recommendation (section 10) is **revise**: the evidence is not enough to take Rig forward, and it does not show that Rig cannot work. It replaces "continue, with conditions", which the previous revision of this record gave before any independent review existed. It is an input to the [#263](https://github.com/kortiene/switchyard/issues/263) decision, which this record does not make. It authorizes nothing: not R2 ([#264](https://github.com/kortiene/switchyard/issues/264), [#265](https://github.com/kortiene/switchyard/issues/265)) and not adoption. R2 stays conditional on an accepted design and on the working issue-to-PR baseline of [#102](https://github.com/kortiene/switchyard/issues/102).

What changed since the previous revision of this record (commit `7a74e0f`):

- **The [#261](https://github.com/kortiene/switchyard/issues/261) prototype was independently reviewed** at its first revision. Every number reproduced. With unmodified binaries the review also produced four failures of properties the prototype's documents claimed: a tool call written twice, a mission completed without running, a write that no model response asked for, and two writes under one operation ID. Verdict: changes required.
- **This record was independently reviewed** at `7a74e0f`. All its citations resolved and its own numbers recomputed. Verdict: changes required. This revision applies that review's change list.
- **The prototype's author has produced a second revision.** It is reported by its author and is under a second independent review, which had not reported when this revision was written. Nothing in this record depends on it. Section 12 lists the statements that wait for that review.

Companions: [architecture](README.md), [runtime adapter contract](runtime-adapter-contract.md), [runtime protocol](runtime-protocol.md), [delivery plan](delivery-plan.md), [S3 model egress](s3-model-egress.md), [S3 execution receipts](s3-execution-receipts.md), [S3 Pi host dispatch](s3-pi-host-dispatch.md), [operator model forwarder](../../tools/model-forwarder/README.md).

## How to read this record

Every statement about Switchyard cites `path:line` at commit `3f0851621890de79eca00f70b7e8b98e08f143ed`, the tip of `main` when the first version of this record was written, or an issue.

Every statement about Rig cites a path at upstream tag `v0.47.2` of <https://github.com/0xPlaygrounds/rig>, written `rig:path:line`. The annotated tag object is `16674aeeb380b91c5c96454d5e266544ff365cc5`. It points at commit `681638ff4d5d9dc84b115568947da9396a055a5c` (2026-12-02, "chore: release v0.47.2 (#3471)"). Nothing about Rig in this record comes from memory, and no Rig code was executed for it.

Every statement about the prototype cites an experiment id (`e01` to `e15`, `x16` to `x18`) or a source path written `proto:path:line`. The path is relative to `experiments/rig-r1/` at commit `d2b9c7e4bdf0631da3326d81123eb8157e2e8c0c`. That commit is the **first revision** of the prototype, the one that was reviewed. Every `proto:` citation in this record is at that commit. None points into the second revision. The branch is local: not merged and not pushed.

`R-01` to `R-19` are the findings of the first independent review of the prototype at `d2b9c7e`. Its report, the prototype's result files and the review of this record are not in this repository. The appendix says where they were read. They must be published before this record is merged, so that these references resolve (section 9).

"Row A1" to "row F3" are the conformance cases of decision D6 in [runtime-adapter-contract.md](runtime-adapter-contract.md). They are always written with the word "row", because "D1" to "D8" without it means the eight decisions of that contract. The Sprint-2 confined-Pi design signed on [#166](https://github.com/kortiene/switchyard/issues/166) has its own, different list D1–D9. Where that second list constrains a runtime, this record names it in full as "confined-Pi D1 (credential location)" or "confined-Pi D8 (limits)", with #166 as the source.

Each claim carries one or more evidence tags:

| Tag | Meaning |
| --- | --- |
| **MEASURED-PROTO** | Measured by the author of the #261 prototype on its first revision. The experiment id follows. The word SIMULATED follows wherever the model and provider were a scripted stub, which is every experiment except `x18`. |
| **REVIEWED-1** | A result of the first independent review of that prototype. "Confirmed" means the review reproduced the author's result. A finding id (R-01 to R-19) means a result the author's suite did not show. By execution unless "by reading" is said. R-01 to R-04 used unmodified binaries; R-05 (planted faults) and R-09 (one added gate) used copies changed for the test. The same SIMULATED qualifier applies. |
| **MEASURED-HERE** | Measured for this record: one dependency resolution (nothing compiled) and one system-call trace. Neither is the prototype. The review of this record recomputed both. |
| **EXISTING** | Evidence already recorded in this repository or its issues, cited. |
| **READING** | Read from source at the commits above. Not executed. |
| **ASSUMPTION** | Not verified by anyone. |
| `UNTESTED-R1:` | No reviewed measurement exists in R1. The text after the tag says exactly what is missing. It is a gap for the #263 decision. It is not a pass. |

What every prototype result is, and is not:

- The model and provider are a scripted stub. No network, endpoint or key exists. Rig ran on its test-only wire: the driver handed it an already decoded response, so no provider codec, stream or HTTP path of Rig ran (**REVIEWED-1**, R-08, by reading).
- "The Host" in a prototype result is the prototype's own stand-in process with a JSON Lines ledger. It is not Switchyard's Host, SQLite ledger, `ExecutionEnv` or supervisor.
- The effect is a real append to a fixture file, made by that stand-in. It is synthetic.
- Nothing is confined.
- **The fault model.** Every crash result holds for one fault: `SIGKILL` of one process, with the runtime's current checkpoint and the stand-in's ledger left exactly as written. A checkpoint that was restored, is older, or was copied from elsewhere is outside that model. So is a lost or altered last ledger record. So is power loss.
- **Inside that model the numbers hold.** 18 experiments, 728 checks, 0 failed, identical in the author's four runs. The review rebuilt from three clean copies and got the same check names and outcomes (**REVIEWED-1**, confirmed). It ran the crash experiments 105 times in loops and added its own kill points, and could not produce a second write.
- **Outside that model the review produced failures**, with unmodified binaries (**REVIEWED-1**; SIMULATED):
  - R-01: three writes for two tool calls, and two identical writes for one, with the mission reported `completed`. The effect identity included an ID that Rig mints at random, and an older checkpoint was accepted.
  - R-02: a mission reported `completed` with zero model requests and zero effects, from a finished checkpoint copied out of a sibling state directory.
  - R-03: a write that no model response asked for. The stand-in applied an in-catalog effect request without comparing it with any model answer.
  - R-04: two writes under one operation ID after the last record of the stand-in's ledger was altered or removed.
- **The suite does not detect every fault it relies on.** Of 19 faults the review planted and ran against all 18 experiments, five in checks the prototype's documents rely on passed everything (R-05).

The x86_64-only confined suites were not run for this record, by the prototype or by either review. All ran on aarch64.

## 1. Two questions, kept apart

**Question 1: does Switchyard build a native Rust agent runtime?** This is already decided, and this record does not reopen it. "The native Rust agent runtime is the target that replaces that adapter" (`docs/rust-first/README.md:45`). It is "the long-term target, not an optional later evaluation" (`docs/rust-first/README.md:55`) and "not one of those deferred alternatives" (`docs/rust-first/README.md:321`). The delivery plan records it as accepted on 2026-10-29 and not implemented (`docs/rust-first/delivery-plan.md:19`).

**Question 2: which code makes the agent's turn-by-turn decisions inside that runtime?** This is the only question R1 examines. Two answers are compared:

- **Option B**: a minimal agent loop that Switchyard writes and owns.
- **Option C**: Rig's `AgentRun`, stepped by a small Switchyard driver.

**Option A** (keep Pi Durable 1.4.0 behind the confined bridge) is not a third answer to question 2. It is the current state, the M1 proof of concept, and the rollback position. Choosing B or C changes nothing in M1 and nothing in a Pi mission (section 8).

A "no" to Option C is not a "no" to the native runtime. It moves the answer to Option B, or defers question 2.

## 2. Options against the same twelve criteria

Option A is Pi Durable 1.4.0, source-built from commit `e65b3b88…` on Node 22.23.4 (`runtime/pi-source/pins.json`), behind the confined bridge. Option B and Option C are both assumed to run as the confined child process proposed in section 6.1, so that only the decision loop differs between them. Column C carries the prototype's measurements and what the first review did to them. Nobody measured Option B: its column is assumption in eleven cells of twelve.

| # | Criterion | A: keep Pi Durable | B: Switchyard-owned loop | C: Rig `AgentRun` driven by Switchyard |
| --- | --- | --- | --- | --- |
| 1 | Durable admission and replay | Pi's store admits a submission. The Host deduplicates on the request ID `attempt:command` (`crates/switchyard-core/src/service.rs:1119`) and reconciles by inspect. S2 is GO for the credential-free source-built candidate at `c19a5ea`. **EXISTING** (#96; `docs/rust-first/runtime-protocol.md:59-68`) | Must be written: a runtime-side admission record, replay by ID and payload hash, and inspect answers Known, Absent or Unknown (`docs/rust-first/runtime-adapter-contract.md:68-70`). **ASSUMPTION** | Rig has no admission concept: a run is created from a prompt (`rig:crates/rig-agent/src/run/mod.rs:368-370`), and no public item of that file takes a request ID (**READING**, the whole file). The prototype driver supplied admission in its own envelope: a duplicate submit got the original receipt, changed content got `command_conflict`, and a driver killed just before or just after admit ended with one submission after inspect. **MEASURED-PROTO** (e02, e03, x16; SIMULATED); **REVIEWED-1** (confirmed). `UNTESTED-R1:` an inspect answer of Unknown; an I/O error on a live connection during admit |
| 2 | Effect identity and receipt recovery | `op-v1` is derived from Pi's durable tool task ID and an effect key, and the Host recomputes it and the payload hash (`crates/switchyard-core/src/execution/pi_bridge.rs:432-442`). The S2 identity row passed for the candidate; S3 accepted composed evidence at `65a7ce7` with a faux model. **EXISTING** (#96, #97) | Identity is whatever the loop persists before dispatch. An own loop would own its call identity outright. Not built. **ASSUMPTION** | With the checkpoint the killed process left, the driver asked for the same operation ID in a new generation and got the generation-1 receipt field for field; one line for that operation. **MEASURED-PROTO** (e04, e05, e06, e07; SIMULATED; stand-in effect); **REVIEWED-1** (confirmed for `SIGKILL`). It does not hold in general. With an older checkpoint put back and a provider call ID that was repeated or missing, the same call got another operation ID and was written again: 3 writes for 2 calls, 2 for 1, and the counter saw no duplicate because the duplicate had a new ID. **REVIEWED-1** (R-01; SIMULATED). The identity included an ID Rig mints at random (`proto:crates/driver/src/main.rs:1024`, `:1033-1040`). When the stand-in Host died between starting the write and storing the receipt, the outcome was `uncertain` and nothing was written again (e09; confirmed for `SIGKILL`). With the last ledger record altered or removed: 2 writes under one operation ID (R-04; the stand-in's ledger, not Switchyard's SQLite). `UNTESTED-R1:` the identity this record proposes (6.3 item 4); the same proof on Switchyard's `ExecutionEnv` and ledger; several effects in one tool task and nested tasks (row D2) |
| 3 | Cancellation and quiescence | Abort is cooperative. The Host then terminates the cgroup leaf and proves it empty (`crates/switchyard-core/src/execution/confined_pi/mod.rs:622-667`). **EXISTING** (#97; credential-free, x86_64, faux model; not a live drill) | Same Host stop proof if it runs as the same kind of confined child. The in-loop cancel path must be written. **ASSUMPTION** | Accepted, settled and quiescent were three ledger records in that order; a driver that ignored the stop was killed after `cancellation_timeout`; a driver that claimed settled early was not believed. Rig's stored state stayed `ExecutingTools`: Rig has no cancelled state. **MEASURED-PROTO** (e10; SIMULATED; quiescence means the driver was reaped and no stand-in effect was open); **REVIEWED-1** (confirmed). A write can still land after the stop was accepted and after `abort_timeout`; it never landed after `quiescence_proven` (R-09). `UNTESTED-R1:` the cgroup stop proof with a native child; a cancel during an in-flight model call; the time to a proven stop |
| 4 | Checkpoint compatibility | Pi owns its session store. The Host freezes an adapter fingerprint and rejects an incompatible reopen (`crates/switchyard-core/src/execution/pi_bridge.rs:111-123`, `:304-326`; `crates/switchyard-core/src/persistence.rs:225`). Live session migration is not promised (`docs/rust-first/README.md:55`). **EXISTING**. Not known: what happens with a Pi store older than the Host's record. The Host records no digest of Pi's store; one existing test covers an acknowledged command that is missing in Pi (`crates/switchyard-core/src/pi_host_tests.rs:441`). Not analysed here | Format, version and migration are ours to define and to maintain. It would need the same Host anchor as C against an older store. **ASSUMPTION** | A new process in generation 2 read the file the killed process left (same SHA-256) and Rig resumed on turn 1 without asking the model for turn 1 again. **MEASURED-PROTO** (e06; SIMULATED); **REVIEWED-1** (confirmed with a frame trace). Rig refused `format: 8` and an unknown key; the driver's fingerprint refused another `rig-agent` version; a damaged checkpoint and another mission's checkpoint were refused (e12; confirmed). Accepted on the first revision: an older checkpoint (R-01); a finished checkpoint copied from a sibling state directory with the same IDs (R-02); an envelope whose `lastGeneration`, `seq`, `status` or `toolTasks` was edited (R-10). The stand-in recorded the driver's checkpoint summary and compared it with nothing (`proto:crates/host/src/runtime.rs:1345-1348`). Same Rig version only, and the format changed in 0.44, 0.45 and 0.47 with no converter (**READING**, section 8). `UNTESTED-R1:` the Host anchor this record proposes (6.3 item 3); a resume across two real Rig versions; reloading a finished run |
| 5 | Model and tool authority | Only bundled forwarder tools exist; every effect is an `execution.request` the Host checks; authority keys in a runtime reply are refused (`runtime/pi-source/src/forwarders.ts:1-55`; `crates/switchyard-core/src/execution/pi_bridge.rs:607-630`; `crates/switchyard-core/src/execution/adapter.rs:384-415`). **EXISTING** | Smallest surface: only what we write. **ASSUMPTION** | Four forged effect requests outside the catalog or its scope were refused by the stand-in. For a tool that was not advertised, Rig never issued a call and asked the driver for a resolution with reason `UnknownTool`. An extra advertised tool was `catalog_mismatch`; another route was `route_denied`. **MEASURED-PROTO** (e13; SIMULATED; at the stand-in's request handler). That is the catalog boundary only: an in-catalog request that no model response asked for was applied. **REVIEWED-1** (R-03). `UNTESTED-R1:` the same refusals with a confined driver; an audit of dynamic loading in Rig |
| 6 | Credential isolation and endpoint control | The runtime speaks plain HTTP to a Host-owned Unix socket. The key lives in the operator-run forwarder, and "Switchyard never holds the key" (`tools/model-forwarder/README.md:3-7`; `crates/switchyard-core/src/execution/confined_pi/egress.rs:25-28`). **EXISTING**. No live call is claimed here. | Can use the same socket and forwarder. Needs its own HTTP/1.1 client and one provider wire format. **ASSUMPTION** | None of tokio, hyper, reqwest, rustls or mio in the prototype's lockfile. **MEASURED-PROTO** (x18); **REVIEWED-1** (confirmed; `futures-executor` and `futures-timer` are in the tree). That is a statement about the lockfile, not about what the driver can do: `rig-core` compiles its client and provider modules with every feature off (**READING**, `rig:crates/rig-core/src/lib.rs:45`, `:65`), and the driver binary holds provider host names and API-key variable names. A traced mission made no network-class system call. The stand-in passed its whole environment, 76 variables, to the driver. **REVIEWED-1** (R-07). A transport that reached the provider stub from inside the driver was invisible to the Host: 3 provider requests, 0 in the ledger. **MEASURED-PROTO** (e11 case f; SIMULATED). `UNTESTED-R1:` any credential, any endpoint, any egress control, any real provider wire |
| 7 | Usage accounting and retry behavior | The Host counts model connections at the socket and refuses past the allowance (`crates/switchyard-core/src/budget.rs:522-535`). The forwarder keeps the 40-request count durably (`tools/model-forwarder/README.md:39-44`). Retries are frozen off (`crates/switchyard-core/src/freeze.rs:31-36`). **EXISTING** | We write no retry. Counting stays at the transport. **ASSUMPTION** | With every request passing through the stand-in Host: provider 3, ledger 3, Rig 3 in a normal run; an answered request was replayed from the Host's record and not sent again; an attempt with unknown outcome was not sent again by default; the request past the budget was refused; a failure Rig marked retryable was sent once. Rig's own usage missed a re-sent attempt (provider 3, Rig 2). **MEASURED-PROTO** (e11, e14; SIMULATED); **REVIEWED-1** (counts confirmed for the gateway path; no window in which a request is sent and not counted). Asserted by no experiment: that the budget counts physical sends, uncertain and re-sent ones included (R-05). `UNTESTED-R1:` an HTTP 5xx, a timeout, a partial stream, real billing |
| 8 | Dependency footprint and version churn | Node 22.23.4, TypeScript 7.0.2, five source-built Pi packages, 114 npm lock entries (`runtime/pi-source/pins.json`; `runtime/pi-source/package-lock.json`, counted, **MEASURED-HERE**). The published npm package is NO-GO. **EXISTING** (#96) | No new third-party crate is required in principle: `serde_json` and `sha2` are already in the Host tree. **ASSUMPTION** | The prototype driver builds 113 third-party crates: 102 from the two Rig crates with every feature off (the 4 Rig crates included), 8 from `rig-core`'s `test-utils` feature, 3 of its own. **MEASURED-PROTO** (x18 and the dependency inventory); **REVIEWED-1** (confirmed). The feature-off set agrees with this record's own resolution: 113 lockfile entries in both (**MEASURED-HERE**). A provider path through Rig's `reqwest` and `rustls` features would add 48 crates, among them tokio, hyper and `aws-lc-sys` (resolved, not built). Ten releases in 145 days, eight of them minor releases with breaking entries (**EXISTING**, upstream changelog) |
| 9 | Async and transport requirements | A Node event loop inside the confined child. The Host crate has no async runtime and no HTTP client (`crates/switchyard-core/Cargo.toml`). **READING** | Blocking I/O is enough. **ASSUMPTION** | The driver ran Rig's model call with a `block_on` on a no-op waker and no runtime, because its transport is a blocking call to the Host that completes without waiting (`proto:crates/driver/src/main.rs:61-63`). **MEASURED-PROTO** (e01, x18; SIMULATED). `UNTESTED-R1:` a streamed reply, which needs the future to wait; HTTP over a socket; socket I/O under the seccomp filter (section 6.2) |
| 10 | Operational complexity | Two languages, a Node binary and source-built packages inside the sandbox, npm and Cargo pins (`crates/switchyard-core/src/execution/confined_pi/policy.rs:437-566`). **READING** | One Rust binary. **ASSUMPTION** | One driver binary: 6.58 MB release, not stripped; a clean debug build of the prototype took 16 to 18 s with 8 jobs. **MEASURED-PROTO** (dependency inventory); **REVIEWED-1** (binary size confirmed). Operating it under Switchyard's supervisor and confinement is **ASSUMPTION** |
| 11 | Long-term maintenance cost | Tracks Pi upstream. Already designated a proof of concept to be replaced (`docs/rust-first/README.md:45`). **EXISTING** | We own the loop, tool-call validation, history pairing and repair, and each provider wire format. For scale, Rig's `run/` module is about 4,100 non-test lines. **ASSUMPTION** | An upgrade means draining attempts, reviewing the new crate set and rerunning the suite (**READING**). The measurements and the review add four standing duties: keep the identity independent of every value Rig mints and of Rig's private fields, and test Rig's emission order on every version (x17, R-01); keep "no retry below the Host" as a test on every Rig version (e14 case d); keep a fingerprint with exact crate versions, because Rig checks only its format number (e12); keep the Host anchor on the checkpoint (R-01, R-02). **MEASURED-PROTO** and **REVIEWED-1** (SIMULATED) for the facts behind them |
| 12 | Migration and rollback | Nothing to migrate. **READING** | A new sealed variant, selected only for new attempts (`docs/rust-first/README.md:55`; `docs/rust-first/runtime-protocol.md:133`, `:139`). Rollback is to stop selecting it. **READING** | Same as B (**READING**). The prototype is an independent workspace; the root `Cargo.toml`, `Cargo.lock` and package list were unchanged after it. **MEASURED-PROTO** (x18 and its root-untouched log); **REVIEWED-1** (confirmed) |

What the matrix shows after the first review:

- No experiment of the suite failed, and the review reproduced every number. The review also produced four failures of the claimed properties outside the suite, with unmodified binaries (R-01 to R-04). Every measured row is on a simulated model, a stand-in Host and a synthetic effect.
- On criteria 1, 3, 5 and 7 the measured behavior came from the driver's envelope and the stand-in Host, not from Rig. Rig contributed the resumable turn machine (criteria 2 and 4) and the refusal of an unknown tool (criterion 5). The same envelope and Host code would serve Option B.
- The failures the review found were also in the driver and the stand-in Host, with one part that is Rig's own: Rig has no durable call identity and mints random call IDs (6.3 item 4).
- B is expected to be ahead of C on criteria 8 and 11, and by reading on criterion 2, where an own loop would own its call identity. Nobody measured B.
- A is still the only option with evidence on the confined product path.

## 3. One end-to-end trace (Option C)

The trace follows one submission through a model call, a tool request, a receipt, a restart, a normal end and a cancellation. "Runtime" is the confined child of section 6.1. "Host" is the Switchyard process. Every row is the proposed design. Where the two route shapes of section 6.2 differ, the row says so. The last column says which prototype experiment measured that step on its stand-in, and what did not transfer.

| Step | What happens | Ledger | Persisted checkpoint | Effect keys | Usage limits | Approvals | Stop proof | Measured |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 0. Open | Host freezes the runtime configuration and the fingerprint (section 6.3), creates the cgroup leaf, the private state directory and the model route, starts the child with a cleared environment, and checks `hello`. | Host | Host creates the directory; no checkpoint yet | Host freezes the tool catalog that defines them | Host freezes budgets | Operator, on a digest the Host computes; the runtime takes no part | Host owns the leaf | e12: another build is refused before open (SIMULATED). No cgroup, no directory policy. The stand-in passed its whole environment to the driver (**REVIEWED-1**, R-07) |
| 1. Admit | Host commits the transition and the outbox entry in one transaction, then sends `runtime.submit` with request ID and payload hash. Runtime records the admission in its envelope and saves checkpoint 0 by the save protocol of section 6.3 item 3. | Host | Runtime writes a pending file; the Host hashes it and records sequence, digest and size; only then does the file become current | not involved | Host | none: a submission is not an approval | Host | e02, e03, x16 (SIMULATED). The Host half of the save is not in the first revision of the prototype |
| 2. Model call | Runtime steps the run: `CallModel`. It builds the request from the frozen catalog and hands it to the one transport it has, which ends at the Host: an intent frame and then bytes on the Host's socket (byte route), or one structured request frame (gateway). Host records the intent and counts it against the allowance before anything is sent. | Host records intent, then outcome | unchanged | not involved | Host. Runtime's own count is a report only | none | Host | e01, e14 case a (SIMULATED), through a Host gateway only |
| 3. Accept the turn | Runtime passes the response to `model_response`. Rig validates the tool calls against the advertised names. | no entry | not saved yet; the new turn is in memory only | not involved | Host | none: the response is untrusted input | Host | e13 case b (SIMULATED) |
| 4. Save before dispatch | Runtime steps: `CallTools`. It assigns each emitted call its slot, and saves the run and its tool-task map (one entry per call of the turn: slot, tool, payload hash) by the save protocol. No tool request leaves the runtime before the Host has recorded this save. | Host records the save | Runtime writes; Host hashes and records; then the file is current | The runtime assigns each call its slot here | Host bounds the size, measuring the file itself | none | Host | e04 case a (SIMULATED): mapping stored, nothing sent, requested once after restart; a driver that dispatches first makes e04 fail. The stand-in recorded nothing it later checked |
| 5. Tool request | For each call of that step the runtime sends `execution.request` with the sequence of the save that holds the turn, the request ID, turn and slot, the effect key from the frozen catalog, scope, deadline, operation and payload hash. Host checks generation, route and catalog, checks that it recorded that save after the model request of that turn, derives the tool task ID and `op-v1`, recomputes the payload hash, writes the intent, applies through the ExecutionEnv, writes the receipt, replies. | Host: intent and receipt | unchanged | The runtime supplies turn and slot, from Rig's turn number and emission order. The Host computes the tool task ID and `op-v1` from them and owns the receipts. The frozen catalog supplies the effect key. The model supplies none of them. Whether the Host can check the request against the model's answer depends on the route (6.2) | Host: effect deadline and budgets | none: a tool request cannot approve anything | Host | e01, e02, e03, e13 (SIMULATED; stand-in executor). The catalog boundary only: an in-catalog request no model response asked for was applied (**REVIEWED-1**, R-03). The identity as built included Rig's call ID (R-01) |
| 6. Receipt | Runtime answers the call in the run. It saves after each receipt, by the same protocol, and steps on. | Host already holds the receipt; it records the save | Runtime writes; Host hashes and records | unchanged | Host | none | Host | x17 case b (SIMULATED): killed after the first receipt of a batch, the first was replayed and the second applied fresh |
| 7. Restart after the write, before the reply | The child dies after the Host recorded the write and before the reply arrived. Host revokes the generation, terminates and proves the leaf empty, opens a new generation. Before the new child may resume, the Host hashes the checkpoint file and accepts it only if the digest is the last one it recorded (6.3 item 3). The child loads it. The run emits the unanswered call again. The same turn and slot give the same `op-v1`. Host finds the receipt and returns it. Nothing is applied twice. An intent with no receipt is `execution_uncertain` and the mission goes to `needs_attention`. | Host: same intent, same receipt, no new effect row | Runtime reads; the Host has verified the digest first | Host: unchanged identity across the generation change | Host | none | Host: proof for the old generation before the new one starts | e05, e06, e07, e09 (SIMULATED; stand-in effect); **REVIEWED-1** (confirmed for `SIGKILL` with checkpoint and ledger intact). With an older checkpoint put back, or the last ledger record lost: a second write (R-01, R-04). No leaf to prove empty; no Host digest check |
| 8. Restart around a model call | The child dies around a model request. After restart the run issues `CallModel` for the same turn again. What the Host does depends on its record and on the route (6.2, 6.6). Nothing recorded: send. Intent with no outcome: uncertain, not sent again by default, on either route. Sent and answered, answer not in a recorded save: under the byte route the Host cannot replay it, and the request is not sent again by default; under the gateway the Host replays its stored answer. | Host: intent, outcome or uncertainty | Runtime reads the save before that turn | not involved | Host counts every send. Rig's usage does not | none | Host | e11 cases a to e, e14 cases b and e (SIMULATED), all through a Host gateway that stored the answers. `UNTESTED-R1:` the byte route |
| 9. Run ends | Runtime steps: `Done`. It saves the final state and reports that the run ended. The report is an observation. It moves nothing. The Host stops and proves the child settled, checks that no effect is open and that the save on record is the final one, and only then admits its own fact that the work is ready for verification (`crates/switchyard-core/src/service.rs:3645-3653`). Verification is a Host run. | Host | Runtime writes last; Host hashes and records | no new effect | Host | none: a run-end report approves nothing | Host: the same proof as for a stop | e01 (SIMULATED). The stand-in completed a mission on the driver's report alone, once with zero model requests and zero effects (**REVIEWED-1**, R-02). `UNTESTED-R1:` this step on Switchyard |
| 10. Cancel | Operator cancels. Host commits the cancel, sends `runtime.abort`. Runtime stops stepping, records `cancelled` in its envelope, and reports. Host refuses any later effect or model request, stops ExecutionEnv processes, terminates the child, and proves the leaf empty. Only then can `confirm_cancelled` be admitted. | Host | Runtime writes last; Host retains it. Rig's own state is still mid-run | no new effect is admitted after the stop; one already in flight may still land before the proof | Host | Operator issued the cancel | Host: cgroup proof. A runtime "idle" or "settled" report is never the proof | e10, five cases (SIMULATED); **REVIEWED-1** (confirmed, with one window: a write landed after the stop was accepted and after `abort_timeout`, never after `quiescence_proven`; R-09). No process tree and no cgroup proof |

Mechanisms that exist today and that the trace reuses (**READING**): one-transaction transition and outbox (`docs/rust-first/README.md:252`); the binding comparison, generation included (`crates/switchyard-core/src/execution/pi_bridge.rs:409-413`); the refusal of any other runtime-originated request (`crates/switchyard-core/src/execution/pi_bridge.rs:424-426`); `op-v1` and payload-hash recomputation (`crates/switchyard-core/src/execution/pi_bridge.rs:432-442`); effect route allowlist (`crates/switchyard-core/src/service/pi_dispatch.rs:2013-2019`); existing intent returned or `Conflict` on a hash mismatch, and no rejection after the backend was entered (`crates/switchyard-core/src/service/pi_linux_write.rs:26-91`); connection allowance (`crates/switchyard-core/src/budget.rs:522-535`); stop and proof (`crates/switchyard-core/src/execution/confined_pi/mod.rs:622-667`); host-proved settle (`crates/switchyard-core/src/service.rs:3645-3653`).

Where the other options differ:

| Step | Option A (Pi) | Option B (own loop) |
| --- | --- | --- |
| Checkpoint (1, 4, 6) | Pi's own session store in the private state directory. The Host does not record a digest per step. "Pi commits tool intent before executing it" (`docs/rust-first/README.md:89`). | Same custody and the same envelope as C. Only the run state inside it is ours. |
| Tool task ID (5) | Pi's public Tool API `taskId` (`docs/rust-first/runtime-protocol.md:86`). Pi supplies it; the Host does not check it against a model answer either. | Any durable ID the loop writes before dispatch. No private field and no emission order to work around. |
| Model call (2, 8) | pi-ai client with retries frozen off, one call per connection (`tools/model-forwarder/README.md:53-57`). | Own client; same rule. |
| Run ends (9) | A Pi completion report is an observation too. The Host proves settle and requests verification itself. | Same as C. |
| Cancel (10) | Pi's cooperative abort, then the same Host proof. | Same as C; an own loop can have a cancelled state. |
| Ledger, effect keys, usage limits, approvals, stop proof | Host in every option. | Host in every option. |

## 4. Proposed responsibility boundary

**Proposed.** Switchyard retains:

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

**The list of ten does not hold in full today, and this record says where.** The review of this record found that part of four responsibilities sits with the runtime in practice. The table gives each, what the runtime still supplies, and what the Host would need in order to own it fully.

| Responsibility | Held by the Host in this design? | What the runtime still supplies | What full Host ownership needs |
| --- | --- | --- | --- |
| Stable effect identities and receipts | **In part.** The receipts and the final hash `op-v1` are the Host's. The input that tells one tool call from another is not | The turn and the slot of each call, taken from Rig's turn number and from the order in which Rig emits the calls of a turn. This is the same standing as Pi's `taskId` today, with one difference: Pi has a durable task identity of its own and Rig has none. On the prototype a Rig-minted ID decided the operation ID (R-01) | The Host holds the model's answer and assigns the slot itself, comparing tool and arguments. That needs the gateway route or a Host that parses the provider's answer (6.2, open decision O23). Without the answer the Host can own the formula and bound its inputs; it cannot own the position |
| Mission state and transitions | Yes in the design. On the prototype's stand-in it was not: a mission was completed on the driver's word (R-02) | A run-end report and the envelope's own status. Both are observations | The run-end obligation of section 5.1 and step 9 of the trace, measured on Switchyard |
| The durable ledger and outbox | Yes. But recovery also depends on a second durable record, written by the runtime: the envelope (admission, tool-task map, status). Pi's store has the same standing today | The envelope and Rig's run state | The Host anchor of 6.3 item 3. Until the Host has recorded a save, the file is a claim |
| Resource limits and usage policy | Yes for requests, time and CPU. For the checkpoint size, the one measured limit was the driver stopping itself (e15; the limit's name occurs only in the driver, `proto:crates/driver/src/main.rs:355`, `:565`) | A size the runtime reports; Rig's usage numbers, which are not relied on | The Host measures the file itself when it hashes it; a test that the budget counts every physical send (R-05) |
| Workspace and process supervision | Yes by design; unproven with a native child | Nothing. But code that can open a socket or start a process is compiled into `rig-core` (6.2) | Confinement and a cleared environment with the native child (unproven guarantees 2 and 3) |

For the other five (authorization and approvals; `ExecutionEnv`; verification and repair; review and publication; Git and GitHub delivery) neither review found a mechanism that moves any part to the runtime. Verification and repair stays whole only while every retry setting of Rig is frozen at zero (6.6).

The measurements narrow "model interaction". It means building the request and reading the reply. It does not mean carrying the request to a provider. A request that Rig's own transport carried was invisible to the Host (e11 case f, SIMULATED). The transport is therefore Switchyard's (section 6.2).

Parts of Rig that are outside this boundary and stay unused: tool execution inside the runtime, hooks, memory, retrieval, MCP clients, provider-hosted tools (`rig:crates/rig-agent/src/run/spec.rs:32`), Rig's HTTP clients and their features, the `test-utils` feature, the `rig` facade crate, and the futures driver. `rig-memory` is a non-optional dependency of `rig-agent` (`rig:crates/rig-agent/Cargo.toml:30`), so it is compiled but must not be called.

No Rig type crosses the process boundary or appears in the Host crate. The Host sees protocol frames and a checkpoint file it treats as opaque bytes. The prototype kept this: no Rig crate is in its Host stand-in's dependency closure (**MEASURED-PROTO**, x18; **REVIEWED-1**, confirmed). This keeps the Host indifferent to the choice between B and C.

What the Host must not depend on inside Rig (all SIMULATED where measured): Rig's usage numbers (e11, e14); the call IDs Rig mints (x17, R-01); the turn and slot fields inside a pending call (x17); Rig's marking of a failure as retryable (e14 case d); Rig's run state as a record of a cancellation (e10); and the order in which Rig emits the calls of one turn, which only a doc comment describes (`rig:crates/rig-agent/src/run/mod.rs:94-96`), unless a test on every Rig version shows that it is the order of the model's answer (condition 4).

**How an untrusted model response is prevented from authorizing work.** A model response is data that becomes, at most, a tool request. Each gate below is Host code that exists today (**READING**). None of them depends on the loop. Gate 4 is the one this proposal changes.

1. A runtime reply that carries an authority key (`verified`, `approved`, `published`, `quiescent`, `missionStatus`, `verification`, `publication`) is refused (`crates/switchyard-core/src/execution/pi_bridge.rs:607-630`).
2. An adapter that does not certify mission facts cannot have one admitted: "adapter has no mission-fact or execution-quiescence authority" (`crates/switchyard-core/src/execution/adapter.rs:384-415`). The proposed variant certifies nothing (section 5.3).
3. Host facts are an allowlist that the runtime cannot reach (`crates/switchyard-core/src/service.rs:2612-2636`, `:3645-3653`). Runtime notifications "cannot set mission state" (`docs/rust-first/README.md:117`).
4. Today the only request a runtime may originate is `execution.request`; any other is refused as "unknown bridge request" (`crates/switchyard-core/src/execution/pi_bridge.rs:424-426`), and only four operations are routed (`crates/switchyard-core/src/service/pi_dispatch.rs:2013-2019`). **The proposal adds two runtime-originated frames**: one that names a model request before it is sent (6.2), and one that asks the Host to record a save (6.3 item 3). Neither carries authority. The first is counted before any byte is sent; the second makes the Host hash a file it owns. Both are amendments to the protocol (section 7).
5. The Host recomputes the operation ID and the payload hash, and refuses a mismatch (`crates/switchyard-core/src/execution/pi_bridge.rs:432-442`). A changed payload under one identity is `operation_conflict` (`crates/switchyard-core/src/error.rs:228`).
6. Verification is a Host run. A runtime-reported pass is refused as `verification_not_host_run` (`crates/switchyard-core/src/error.rs:246`; `docs/rust-first/README.md:299`).
7. Plan approval targets a digest the Host computes and the operator confirms (`docs/rust-first/runtime-adapter-contract.md:42`, `:180-190`).
8. Effects run in the Host's sandbox for the workspace, not in the runtime process (`docs/rust-first/README.md:264-268`).

What these gates do not do: they bound what any request can do, and they do not tie an in-catalog request to a model answer. That is true for Pi today and it is the trust question of section 6.2.

The prototype exercised the same kinds of gate on its stand-in. The faults its author planted were caught: forged tools, methods and scopes outside the catalog (e13), a stale generation (e08), a changed payload (e03), an early "settled" claim (e10). **MEASURED-PROTO** (SIMULATED). Not caught on the stand-in: a completion on the driver's word (R-02) and an in-catalog request that no model asked for (R-03); and with payload-hash verification or the unsettled-work guard removed, the whole suite still passes (R-05). **REVIEWED-1**. So the stand-in shows that some of these gates can be met with Rig in the driver. It is not evidence for the others, and it does not test Switchyard's gates.

Rig's own validation sits in front of these gates: `model_response` "validates the turn's tool calls against the advertised tool names" (`rig:crates/rig-agent/src/run/mod.rs:1062-1067`). `advertised_tools` (`rig:crates/rig-agent/src/run/mod.rs:443-450`) is a hook for a driver that wants a further guard; it refuses nothing by itself. Both reduce noise. Neither is relied on.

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

/// One save, as the Host records it in its ledger. The runtime names only the
/// sequence. The Host computes the digest and measures the size itself, from
/// the file in the directory it owns. A digest or a size reported by the
/// runtime is never the reference.
pub(crate) struct CheckpointRef {
    pub seq: u64,
    pub digest: String,                // SHA-256 of the whole file, computed by the Host
    pub bytes: u64,                    // measured by the Host
    pub generation: u64,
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

    /// Proposed addition. The sequence of the runtime's latest save, `None`
    /// before the first. A claim: the Host compares it with its own record.
    fn checkpoint(&mut self, binding: &RuntimeBinding) -> Result<Option<u64>>;

    /// Proposed addition.
    fn usage_claim(&mut self, binding: &RuntimeBinding) -> Result<UsageClaim>;
}
```

Obligations the contract puts on a checkpointing runtime (**proposed**). Items 2 and 6 follow from findings of the first review (R-01, R-02). Item 7 restates condition 5 as an obligation.

1. `admit` is answered from the runtime's own durable admission record, not from the run. `inspect` returns Known, Absent or Unknown from that record. Rig supplies neither. The prototype's envelope did both (x16, e02, e03; SIMULATED; confirmed).
2. Every save is recorded by the Host before it becomes current (6.3 item 3). Every `execution.request` names the sequence of the save that holds the model turn it came from, and the request ID, turn and slot. The Host refuses a request that names a save it did not record, or one it recorded before it granted the model request of that turn. `UNTESTED-R1:` all of it. The first revision's stand-in recorded the driver's checkpoint summary and compared it with nothing (R-01).
3. `quiescence` reports runtime idle and open tool tasks, and never execution quiescence (`docs/rust-first/runtime-adapter-contract.md:72`, `:89`).
4. `abort` distinguishes accepted from settled. Stepping stops at the next step boundary. After an accepted stop the Host refuses any new effect or model request, whatever the runtime's own state says (e10 case c; SIMULATED). The prototype names that refusal `stopping`. No category of that name exists today (`docs/rust-first/runtime-protocol.md:137`; `crates/switchyard-core/src/error.rs:223-252`); it would be a new one (section 7). An effect already in flight when the stop is accepted may still land; it never landed after quiescence was proven (R-09).
5. An unknown method is `unsupported_capability`, not a submit (row A8, `docs/rust-first/runtime-adapter-contract.md:145`).
6. A report that the run ended is an observation. It never completes a mission and never requests verification. The Host admits its own fact only after it proved the child settled, no effect is open, and the save on record is the final one (trace step 9). `UNTESTED-R1:` on Switchyard. The stand-in completed on the driver's word (R-02).
7. Every retry setting of the engine is frozen at zero, and the frozen values are part of the fingerprint (6.6).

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

**Where the tool task ID comes from, stated plainly.** The Host computes `op-v1`. The tool task ID that goes into it is derived from inputs the runtime supplies: the request ID, Rig's turn number, and the position at which Rig emitted the call (6.3 item 4). The operation ID is never accepted as given; its distinguishing input still is, as Pi's `taskId` is today (`docs/rust-first/runtime-protocol.md:86`). What the Host can verify about that input depends on the route:

| | Byte route | Host gateway |
| --- | --- | --- |
| The formula | The Host computes the tool task ID itself from the request ID, turn and slot the runtime sends | Same |
| The turn | Bounded: no higher than the number of model requests the Host granted for the submission | Checked against the model answer the Host recorded for that turn |
| The slot | Bounded by a frozen maximum; each turn and slot used for one payload only | Checked: the Host reads the tool calls of the answer and knows how many there are and which is which |
| Tool and arguments | Not checkable. They are what the runtime asserts, inside the catalog and its scope | Checkable against the recorded answer |

The last item of the list matters more after the measurements. In the prototype, one crash case had written and one had not, and the stand-in's ledger said `uncertain` for both, because it could not inspect the target (e09; SIMULATED). Resolving that is `observe`, and it is Switchyard's work, not Rig's.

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
| Adapter name | a new frozen name that does not name the engine, for example `native-v1`; the engine is in the fingerprint (naming is an open decision) | `adapter.rs:147-155` |

If every value equals `Confined`, the Host needs no new branch for the native variant. That is the test of the #185 design: a second real adapter that differs only in its child program and its fingerprint. `UNTESTED-R1:` the prototype's stand-in has no authority profile (row C2), so nothing measured this.

## 6. Proposed runtime mechanics

### 6.1 Process boundary

**Proposed: a separate, supervised, confined child process.** It is a small Switchyard-owned Rust binary that links the loop (Rig's `rig-agent` with default features off, or our own), speaks the existing JSON Lines protocol on stdio (`docs/rust-first/runtime-protocol.md:11-13`), and has no route to a model except the one the Host gives it. It executes no tool. This answers open question 1 of the adapter contract (`docs/rust-first/runtime-adapter-contract.md:227`) as a proposal for the owner.

Reasons:

- The process that parses model output shares no address space with the ledger, the future credential broker ([#222](https://github.com/kortiene/switchyard/issues/222)) or the delivery credentials.
- The existing stop proof is a cgroup proof about a child. An in-process loop has nothing to kill and nothing to prove empty.
- A model response that makes the loop panic or exhaust memory ends a child under frozen limits, not the Host.
- The bubblewrap policy, the budgets and rows F1–F3 are reused, not redesigned. The adapter contract already says a native runtime in its own process "implements the same wire protocol" (`docs/rust-first/runtime-adapter-contract.md:130`).
- The D6 "Observable shutdown" row requires running "under the Rust process supervisor" (`docs/rust-first/runtime-adapter-contract.md:172`).

The native child is started by the existing confined launch, which clears the environment (`crates/switchyard-core/src/execution/confined_pi/policy.rs:481`; `crates/switchyard-core/src/execution/confined_pi/mod.rs:400`). That is part of the proposal, not a detail: a token or a key reaches a child through an inherited environment.

The prototype used the process shape: a driver process that alone links Rig, and a Host stand-in that links none of it, talking JSON Lines on stdio (**MEASURED-PROTO**, x18; **REVIEWED-1**, confirmed). It was not confined and not supervised by Switchyard, and the stand-in started the driver without clearing the environment (`proto:crates/host/src/runtime.rs:362-369`): the driver received all 76 variables of the Host (**REVIEWED-1**, R-07). `UNTESTED-R1:` the native child under the existing launch.

Alternative considered: step the run inside the Host. It removes the IPC and lets a checkpoint and an effect intent share one SQLite transaction. It costs: the engine's dependency tree inside the Host's trusted base, a provider wire client in the Host, no separate limits, and no stop proof for the loop. It is not proposed.

Packaging (**proposed, open**): the runtime binary is its own Cargo package with its own committed lockfile, outside the root workspace lock, as `runtime/pi-source` keeps its own npm lock today. The prototype did this and left the root lock at 78 packages (**MEASURED-PROTO**, x18; **REVIEWED-1**, confirmed). No `cargo deny`, `cargo audit` or `cargo vet` step exists in `.github/workflows/` at the cited commit (**READING**), so a review process for the new crate set would have to be defined either way.

### 6.2 Model transport, the trust question, endpoint and credential isolation

**Proposed rule: Switchyard owns the model transport.** The only `Transport` the runtime gives Rig is Switchyard code, and it ends at the Host. These facts make this a rule and not a preference:

- A request carried by a transport inside the driver reached the provider stub three times for two turns, the Host ledger recorded none, and Rig's usage reported two (e11 case f). **MEASURED-PROTO** (SIMULATED).
- After a crash Rig issues the interrupted step again, and that transport sends again. Nothing on the Host shows the second request (same case).
- `rig-core` compiles its `client` and `providers` modules with every feature off (`rig:crates/rig-core/src/lib.rs:45`, `:65`). Only the HTTP client needs a feature. That source includes a loopback TCP listener (`rig:crates/rig-core/src/providers/auth/loopback.rs:24`, `:172`, `:181`), a browser launcher (`rig:crates/rig-core/src/providers/chatgpt/auth/native/browser.rs:126-129`) and environment reads (`rig:crates/rig-core/src/client/env.rs:38-40`). **READING**.
- The prototype's driver binary holds the strings `xdg-open`, three API-key variable names and four provider host names. A traced mission made no network-class system call and two `execve`, the Host and the driver. **REVIEWED-1** (R-07). Whether the listener and the launcher are also linked into that binary is disputed by the prototype's author and waits for the second review (section 12).

So the rule has two halves, and the second is the boundary:

1. The runtime build never enables Rig's `reqwest`, `rustls`, `native-tls` or `tungstenite` features, and a build check refuses an async runtime, HTTP client or TLS stack in its lockfile, as the prototype's `x18` does.
2. Confinement, not the lockfile and not the transport code, enforces it: an empty network namespace, a cleared environment and one Host-owned route. "No HTTP client in the lockfile" is not "the runtime cannot open a socket". A cooperative transport in an unconfined process proves nothing. `UNTESTED-R1:` the prototype confined nothing.

**Two route shapes exist.** Only the second was measured.

| | Byte route with recorded intent | Host gateway |
| --- | --- | --- |
| What the runtime sends | HTTP bytes it encodes itself, over the Host-owned Unix socket that exists today (`crates/switchyard-core/src/execution/confined_pi/egress.rs:25-28`). Before each connection it sends one protocol frame naming the logical request. | One structured `model.request` protocol frame per logical request. The Host sends it on. |
| What the Host knows | One intent record per logical request, one connection granted per intent, byte counts, close. It does not parse HTTP (`docs/rust-first/s3-model-egress.md:48-54`). | Intent, outcome and the provider's answer for every request. |
| Can the Host check an effect request against the model's answer? | **No.** It can bound the turn and the slot (5.2). It cannot tell whether the tool, the arguments or the position are the model's. | **Yes**, if it reads the tool calls out of the answer it stored. |
| Can the Host corroborate that a run ended? | In part: it knows that a model request was granted and answered, that no effect is open and that the child settled. It cannot see that the last answer asked for no tool. | Yes: its record holds the final answer. |
| After the runtime dies between the answer and the save | The Host knows the request was sent and cannot replay the answer. The request is not sent again by default, or it is sent again and counted if frozen policy allows. | The Host replays its stored answer. The provider is not asked again. |
| Cost | A Rust HTTP/1.1 client in the runtime that uses `read` and `write` only (below). The intent frame is new. | The Host stores provider response bodies. Frames carry whole requests and answers, so the 65,536-byte frame limit must change (section 6.3). It overlaps the host broker of #222. |
| Evidence | The splice and its connection count: **EXISTING** for Pi (#97, x86_64, faux model). With a native runtime: `UNTESTED-R1:` everything. | **MEASURED-PROTO** (e11, e14; SIMULATED), on the stand-in, with a 1 MiB frame bound; **REVIEWED-1** (counts confirmed). |

**The trust question behind the route. This record does not answer it (open decision O23).**

The first review proposed a fix for each of its first three findings, and each needs the Host to hold the model's answer: derive the tool task ID from session, request ID, turn and slot and "check both against the model response it recorded" (R-01); accept a completion "only when the Host's own record holds an answered final model turn" (R-02); "match `(turn, slot, tool, arguments)` against the response it recorded" (R-03). Under the byte route the Host holds no answer, so none of the three checks can be made there.

The same question exists for Pi today. The Host splices bytes and never sees Pi's model answers. The protocol calls the bridge "the trusted runtime" (`docs/rust-first/runtime-protocol.md:38`). The task ID, the tool and the arguments of every in-catalog request are what Pi asserts. So the choice is between two trust models, and it is not a choice about Rig:

| | Trust model 1: as for Pi today | Trust model 2: new |
| --- | --- | --- |
| The rule | The confined runtime is trusted to turn the model's answer into requests faithfully. The Host bounds what any request can do (catalog, scope, deadline, budgets, generation), deduplicates by an identity whose inputs the runtime supplies, and anchors the checkpoint | The Host binds each effect to a model answer it recorded, and a run end to a final answer it recorded |
| R-01 (second write) | Closed, if at all, by an identity with no Rig-minted value (6.3 item 4) and the Host anchor (6.3 item 3). The Host cannot verify the position | Closed by the same two, and the Host can verify the position |
| R-02 (false completion) | Closed by the anchor and by the Host's own evidence short of the answer (trace step 9) | Closed with the recorded final answer as well |
| R-03 (in-catalog request no model asked for) | Out of scope by design, as it is for Pi. A runtime that misbehaves inside the catalog and its scope is not detected | Closed |
| Route | Either. The byte route is the smaller change and reuses the one route with confinement evidence | The gateway, or a Host that parses the provider wire |
| What it touches | Nothing beyond this record | The Host stores provider answers (O16 becomes yes); the frame limit; [#222](https://github.com/kortiene/switchyard/issues/222); and Pi and the native runtime would then be held to different rules unless Pi changes too |
| "Controlled registry/execution" gate row | Means the catalog boundary | Means the catalog boundary and the model's answer |

Because the route follows from that choice, this record no longer proposes a default route by itself. Under trust model 1 it proposes the byte route, with the Host computing the tool task ID from fields and bounding them (5.2). Under trust model 2 the gateway is required. The measured request-accounting results belong to the gateway and do not transfer to the byte route.

Credential isolation is unchanged by the measurements and stays as first proposed: **the native runtime holds no credential.**

- The provider key lives in the operator-run loopback forwarder, which is "not Switchyard" (`tools/model-forwarder/README.md:3-7`). This is confined-Pi D1(b) (credential location), signed on #166 and on `main`.
- The host broker, confined-Pi D1(a), is [#222](https://github.com/kortiene/switchyard/issues/222), deferred to after GA.
- This record changes nothing in [#166](https://github.com/kortiene/switchyard/issues/166), [#167](https://github.com/kortiene/switchyard/issues/167) or #222. Those stay with their owners. The first provider is open question 2 of the adapter contract (`docs/rust-first/runtime-adapter-contract.md:228`); the spend ceiling and the authorization of any live call belong to #166 and #167.

A constraint found while writing this record, which applies to Options B and C equally and to either route shape that uses a socket:

- The bridge seccomp filter denies `sendto`, `sendmsg`, `recvfrom` and `recvmsg` (`runtime/pi-source/confinement/lockdown.c:48-59`), and its comment says the filter is built for a client that uses `write` and `read` (`runtime/pi-source/confinement/lockdown.c:97-102`).
- Rust's standard `UnixStream` writes with `sendto` and reads with `recvfrom`. The same descriptor wrapped as a `File` uses `write` and `read`. **MEASURED-HERE** on aarch64 with rustc 1.99.1 (appendix). The filter itself is x86_64-only and was not executed.
- Therefore a Rust runtime must do its socket I/O with `read(2)` and `write(2)` on the descriptor, or the filter must be changed under security review. Common async HTTP stacks are expected not to run unmodified (**ASSUMPTION**: none was tested). The proposal is to adapt the client, not the filter.

Note for the owners of #166 and #167, not changed here: at the cited commit `docs/rust-first/README.md:268` and `:272` still say the runtime process and the bridge hold model credentials, while the forwarder README says Switchyard never holds the key. The signed design on #166 expects those lines to be revisited with the forwarder work.

### 6.3 Checkpoint: answer, envelope, custody, identity, version and size

**The central question of R1 is answered, with limits.** Does Rig 0.47.2 give the host a serializable, versioned run checkpoint, or must the run be rebuilt by replaying a host-recorded transcript?

It gives a checkpoint. No replay of the run was needed.

- **Serializable: measured and confirmed.** A new driver process in generation 2 read the file the killed generation-1 process left (same SHA-256, 2,559 bytes, sequence 5). Rig deserialized the run with one completion call in it, on turn 1, issued the same tool call again, and went on to turns 2 and 3. Turn 1 was not asked of the model again. **MEASURED-PROTO** (e06; SIMULATED); **REVIEWED-1** (confirmed: after the restart the new process asked the model for the next turn only).
- **Versioned by one integer only.** `RUN_FORMAT = 7` (`rig:crates/rig-agent/src/run/mod.rs:340`). Rig's deserializer refused a stored run with `format: 8` ("resume refused: the run is format 8, this rig reads format 7") and one with an unknown key. **MEASURED-PROTO** (e12; SIMULATED; the bytes were planted, no second Rig version was built).
- **Same Rig version only.** Upstream says so (`rig:crates/rig-agent/README.md:88-89`). `UNTESTED-R1:` a resume across two real Rig versions.
- **Not sufficient alone.** Rig's state has no cancelled state, no binding, no generation and no receipts (e10, e08). The driver must add them, and the Host must anchor the result (item 3).

The seven parts of the policy follow. Items 3 and 4 were proposals without a measurement in the previous revision. The first review showed that their absence gives duplicate writes, so they are now requirements. Neither has a reviewed measurement.

**1. Persist before dispatch. Kept, and measured.** No tool request leaves the runtime from a model turn that is not in a durable checkpoint. A driver killed with its mapping stored and nothing sent requested the effect once after restart, under the same identity (e04 case a). A driver changed to dispatch first made that experiment fail. **MEASURED-PROTO** (SIMULATED). The previous revision added that this rule "is also what makes a minted call ID safe". That was wrong. Storing before dispatch keeps a minted ID stable only while that checkpoint is the one loaded (R-01).

**2. The envelope. Proposed (open decision O19).** The driver wraps Rig's state in an envelope of its own. The prototype's envelope is schema `rig-r1.checkpoint.v1`: one file, two lines, replaced atomically, line 2 being Rig's bytes verbatim (`proto:crates/driver/src/checkpoint.rs:1-15`, `:57-83`). Proposed contents for a production envelope, each with the measurement that shows why it is needed:

| Envelope part | Why Rig's state is not enough | Measured |
| --- | --- | --- |
| Schema and version of the envelope | Rig versions only its own state | e12: envelope version 2, another schema and an unknown field each refused (SIMULATED) |
| Fingerprint with exact crate versions, the run format, the driver build, the protocol and the digest of the frozen inputs | Rig checks only its format number. Two releases that both write format 7 would resume each other's state | e12: a checkpoint stamped `rig-agent` 0.48.0 was refused by the fingerprint, not by Rig (SIMULATED) |
| Binding: mission, attempt, session | Rig has none | e08: wrong-session probes refused (SIMULATED) |
| Generation fence: the newest generation that opened the file | Rig has none | e08: opening again as generation 1 or 2 refused (SIMULATED). The fence is a field of the file and was edited undetected (R-10); it protects only together with the Host anchor |
| Status, including `cancelled` and a blocked reason | Rig has no cancelled state and would step again if asked | e10: after `cancelled`, Rig's state was still `ExecutingTools`; a later open was refused `stopping` (SIMULATED) |
| The admitted submission: request ID and payload hash | Rig has no request ID and no deduplication | x16, e02, e03 (SIMULATED) |
| The tool-task map: for each call, turn, slot, tool, effect key, payload hash, state, receipt digest | Rig keeps no receipt and no Host identity | e05, e07: the dead driver's file held the task as pending with no receipt digest; generation 2 filled in the original (SIMULATED) |
| Size and digest of Rig's line | Detects a changed or truncated run state | e12: altered and truncated files refused as `checkpoint_corrupt` (SIMULATED) |
| Integrity of the envelope itself | The prototype's envelope has no digest of its own | Tested by the review, and it fails: `lastGeneration`, `seq`, `status` and `toolTasks` were edited and accepted (**REVIEWED-1**, R-10). Required: the Host's digest of the whole file (item 3) covers the envelope. A digest inside the envelope is then optional |

**3. Custody. Required by the first review (R-01, R-02, R-10); the text is still to be accepted (open decisions O3, O21, O25).** The checkpoint is a file in the runtime-private state directory that the Host creates and owns. The rule has five parts.

*(a) Who computes the digest.* The Host. It hashes the file itself (SHA-256 of the whole file: envelope and run line) and measures its size. The runtime supplies only the sequence number of the save. A digest or size reported by the runtime is a claim and is never the reference. The digest is not keyed: the reference value lives in the Host's ledger, which the runtime cannot write.

*(b) The order of "the Host records" and "the file becomes current".*

1. The runtime writes the new checkpoint under a pending name in its state directory and syncs it.
2. It asks the Host to record save N: one runtime-originated protocol frame that names N.
3. The Host hashes the pending file, measures it against the frozen size limit, checks that N is its last recorded sequence plus one, and commits `{seq, digest, bytes, generation}` to its ledger.
4. The Host answers.
5. The runtime renames the pending file over the current one. Only after this step may a tool request or the next model request leave the runtime.

The Host's record therefore exists before the file becomes current. A legitimate file is never ahead of the Host's record.

*(c) What the Host accepts when a new generation reopens.* Exactly one digest: the last one it recorded for this attempt. It accepts a file with that digest at the current name. It also accepts one at the pending name, which is what a child that died between steps 3 and 5 leaves; the Host then completes the rename before the new child starts. A pending file with any other digest is a save the Host never recorded and is discarded. Nothing else is accepted, and no window of "one step ahead" is needed, because of the order in (b).

By this argument a process kill at any point of a save leaves a file the Host accepts. That is not measured. One kill point has a cost: a child killed after step 1 and before step 3 loses that save. If the save held a model answer, the request is then "sent, answer in no recorded save" (trace step 8): under the byte route the request is not sent again by default and the mission blocks; under the gateway the Host replays its stored answer. The Host does not record the unrecorded pending file at reopen instead, because it cannot tell an honest one from a file put there from elsewhere, which is the path to R-02.

*(d) Each refusal, and its category.* The rows apply when neither name holds the accepted digest. The Host checks the digest before the runtime reads the file, so the order below decides which row applies.

| What the Host finds | Outcome | Category |
| --- | --- | --- |
| The digest equals an earlier record of this attempt: the file is older than the Host's record | No resume. File and Host records retained. Mission to `needs_attention` | New, proposed: `checkpoint_stale` |
| The digest equals no record of this attempt: an altered file, or one copied from another state directory, or one the Host never recorded | Same | New, proposed: `checkpoint_foreign` |
| No file at either name while the Host has a record | Same | New, proposed: `checkpoint_missing` |
| The digest is accepted, and the runtime then finds a format, schema or fingerprint it cannot use | Same; this is the explicit block of row E1 | No category name exists for it today; new, proposed: `incompatible_checkpoint` |

A stale file does not make any effect uncertain by itself. The intents and receipts are in the Host's ledger and stay as they are.

*(e) How a blocked mission is released, and by whom.* Not by accepting the refused file: a command that accepts an older checkpoint is the path to R-01. Proposed: the way out that a budget stop has today. "The way out is `cancel`, then `confirm_cancelled`, then a successor" (`docs/rust-first/README.md:211`). The operator cancels; the Host proves the stop; a successor attempt starts from the Host's records and reuses no runtime state. Whether a narrower release should exist, for instance when the Host's own records show no effect and no model request after the older save, is open decision O21, for the owner.

What this rule costs: one frame round trip and one hash per save; a state directory restored from a backup blocks the mission where it used to resume; and the window in which a lost model answer blocks a byte-route mission is wider by steps 1 to 3 of a save.

`UNTESTED-R1:` every part of this rule. The first revision of the prototype has none of it.

**4. Tool task identity. Required by the first review (R-01); the derivation is still to be accepted (open decisions O4, O22).**

The first version of this record proposed request ID, turn and slot, and excluded the provider call ID. The prototype's first revision used session, request ID, turn, slot and call ID (`proto:crates/common/src/ids.rs:49-67`). The review showed what the call ID costs:

- Rig has no durable call identity. When the provider sends no call ID, or repeats one within a turn, Rig replaces it with a version 4 UUID (`rig:crates/rig-core/src/operation/completion.rs:699-715`; `rig:crates/rig-core/src/completion/message/identity.rs:156-158`, `:206-211`). **READING**; the replacement itself is measured (x17).
- With that ID in the identity, the operation ID of the same logical call differed between four runs of one mission, and with an older checkpoint loaded the call was written again (**REVIEWED-1**, R-01). The previous revision of this record said the prototype "was safe because it stores before it dispatches". It was not safe against an older checkpoint.
- Switchyard's own protocol already says such a value is not a sufficient owner: "a provider's tool-call label, transient wire ID, process ID or in-memory counter is not sufficient", and "do not invent a fresh ID" (`docs/rust-first/runtime-protocol.md:86`, `:88`). It allows "a mapping durably committed through supported runtime state before any dispatch" (`docs/rust-first/runtime-protocol.md:88`).

Proposed derivation: `toolTaskId = "tt-v1:" + hex(SHA256(JCS([schema, requestId, turn, slot])))`. No call ID, in the identity or in the effect payload. The request ID stays in, because every run restarts its turn counter.

**The tool task ID is derived in the runtime, from two things Rig controls.** The Host does not own these inputs.

- *The turn* is Rig's public turn number (`rig:crates/rig-agent/src/run/mod.rs:89-90`, `:595-598`).
- *The slot* is the position of the call in the batch Rig emits for that turn, at its first emission. The runtime writes it to its tool-task map, with the tool and the payload hash, before any dispatch (item 1). The turn and slot fields inside a pending call are not public, and this derivation reads no private field of Rig. The prototype's first revision read them from the serialized form of the call (`proto:crates/driver/src/main.rs:997-1001`; x17).
- *After a restart* Rig emits only the unanswered calls of the turn (`rig:crates/rig-agent/src/run/mod.rs:94-96`). The runtime binds them, in the order emitted, to the unanswered slots of its map, and checks the tool and the payload hash of each against the map. A mismatch blocks the run. Nothing is dispatched under another slot. The previous revision matched a call to its slot "by turn and call ID". That is dropped: for a repeated or missing provider ID the call ID is the UUID Rig minted, so it must decide nothing.
- *The only upstream statement about that order* is a doc comment on the step type: "The current assistant turn's unanswered tool calls, in emission order" (`rig:crates/rig-agent/src/run/mod.rs:94-96`). It describes. It promises nothing, and nothing says the order is a function of the model's answer alone.

What a wrong order could do, by argument and not by measurement. Two nets stand between a wrong order and a second write.

- *The runtime's map.* Before it dispatches any call of a re-emitted batch, the runtime compares the tool and the payload hash of every call with its slot, and blocks the run on the first mismatch. Two different calls in another order always mismatch. Two identical calls in another order change nothing.
- *The Host's payload binding.* A call that arrives under a slot that already has an intent with another payload gets `operation_conflict` and is not applied (`crates/switchyard-core/src/execution/pi_bridge.rs:432-442`).

The second net alone is not enough. Say call A was applied under slot 0 before the crash, call B was not dispatched, and both arrive swapped. B is refused under slot 0. A would then be applied a second time, under slot 1. Proposed, to close that case without relying on the runtime: once the Host has answered `operation_conflict` to an effect request, it admits no further effect for that submission and the mission goes to `needs_attention`.

So a wrong order can block a mission and, by this argument, cannot write twice. The argument rests on the runtime's map under trust model 1, and on the Host's payload-hash check with the stop-after-conflict rule otherwise. No experiment of the prototype's first revision asserts the payload-hash check (R-05), and the stop-after-conflict rule is new. `UNTESTED-R1:` both.

What the Host can verify about the two inputs under each route is the table in section 5.2.

`UNTESTED-R1:` this derivation; Rig's emission order on first emission and after a restart with some calls answered; two calls of one turn with the same tool and the same arguments, which only the order tells apart; the same identity when an earlier model answer is replayed.

**5. Version lock. Kept.** The fingerprint is frozen into the attempt. A reopen with another fingerprint is an explicit block with state retained (row E1; `docs/rust-first/runtime-protocol.md:133`). **MEASURED-PROTO** (e12; SIMULATED): eleven altered checkpoints and one other driver build were each refused with a named reason, the file byte-identical, no model request, no write, and the original file then resumed. **REVIEWED-1**: the refusals are confirmed for damaged files and for another mission's file; two cases outside those twelve were accepted, an older checkpoint and a sibling copy (R-01, R-02). A Rig upgrade applies to new attempts only: "There is no converter. Finish or discard the runs you parked before you upgrade" (`rig:MIGRATING.md:2292-2298`).

**6. Size. Revised with numbers (open decision O5).** Measured with 1 KiB provider bodies over a six-turn mission (e15; SIMULATED):

| Fact | Value |
| --- | --- |
| Checkpoint bytes after each model response | 3359, 5566, 7774, 9981, 12188, 14396, 15328 |
| Growth per turn | about 2,207 bytes; the provider body is stored twice |
| Finished run as stored | 26,794 bytes, 1.75 times the last running checkpoint, because Rig keeps the transcript and the calls again inside its finished state |
| With a frozen bound of 12,000 bytes | the run stopped as `checkpoint_too_large` with the last checkpoint that fit still in place, and no effect left open |
| Compaction | none; nothing in Rig that was used shrinks the state |

That bound was the driver stopping itself: the limit is read and enforced in the driver only (`proto:crates/driver/src/main.rs:355`, `:565`). In the proposal the Host measures the file itself when it hashes it (item 3) and refuses the save.

Against the 65,536-byte frame limit of the bridge (`runtime/pi-source/pins.json`; `crates/switchyard-core/src/execution/pi_bridge.rs:232-254`):

- By arithmetic on the measured slope, not by measurement, a running checkpoint passes 65,536 bytes at about the thirtieth model response with 1 KiB bodies. The frozen cap is 40 model requests (`crates/switchyard-core/src/budget.rs:43`).
- Real bodies are larger. The frozen response limit is 1 MiB (`crates/switchyard-core/src/budget.rs:45`), and each body is stored twice. One large answer passes the frame limit in one turn.
- So a checkpoint must never travel in a protocol frame. That confirms the file custody of item 3: the frame of step 2 names a sequence and carries no checkpoint bytes.

Proposed: a frozen maximum checkpoint size per attempt, sized for the finished state and not only the running one. Exceeding it stops the run; it never truncates. Two gaps come with it. The prototype's bound is part of the frozen inputs, so it cannot be raised for a blocked run, and a stuck run has no operator path. `UNTESTED-R1:` the size with the raw provider body dropped, and whether dropping it changes a later step.

**7. Content. Kept, and measured.** Canary strings planted in the prompt, the tool arguments, the provider answer and the final answer were all found in the checkpoint, in the clear (e15; SIMULATED). The checkpoint is classified like session storage: private to the runtime directory, never in the ledger export, the event log or receipts. Under the gateway shape of section 6.2 the Host's records hold the provider answers too (e15 case c). Redaction in the prototype is applied only on export.

### 6.4 Failure behavior

**Proposed.** Each failure maps to an existing category or to a named Host behavior. A name that does not exist today is marked *new*. The existing categories are in two lists that differ: `docs/rust-first/runtime-protocol.md:137` has `cancellation_timeout` and no `runtime_budget_exhausted`; `crates/switchyard-core/src/error.rs:223-252` has the reverse. Nothing here adds a retry. The last column says what the prototype's stand-in did; all of it is SIMULATED.

| Failure | Host behavior | Category | On the prototype's stand-in |
| --- | --- | --- | --- |
| Child exits | Revoke the generation, stop and prove, reconcile | `execution_uncertain` as a Host fact (`crates/switchyard-core/src/service/pi_dispatch.rs:535-546`) when an effect is open | e05, e06: exit reported as driver lost, mission stays running, next generation resumes |
| Frame corrupt or oversized | Close, then reconcile | Host behavior, no category: connection closed (row F1) | `UNTESTED-R1:` no experiment sends a bad frame between the processes |
| Checkpoint file older than the Host's record | No resume, state retained | *New:* `checkpoint_stale` (6.3 item 3) | Accepted on the first revision; a second write followed (R-01). `UNTESTED-R1:` the refusal |
| Checkpoint file that is not the Host's record at all | No resume, state retained | *New:* `checkpoint_foreign` | A sibling copy and an edited envelope were accepted on the first revision (R-02, R-10). `UNTESTED-R1:` the refusal |
| No checkpoint file while the Host has a record | No resume, state retained | *New:* `checkpoint_missing` | e12: a missing file was refused by the driver |
| Accepted file with a format, schema or fingerprint the runtime cannot use | Block the reopen, retain state (row E1) | Host behavior today; *new* name `incompatible_checkpoint` | e12: format and fingerprint. The Host-recorded digest is not in that experiment |
| Same operation ID, different payload | No apply. Proposed for a runtime whose identity is a position: no further effect for the submission (6.3 item 4) | `operation_conflict` | e03 for arguments. `UNTESTED-R1:` scope and deadline. With the hash check removed the suite still passes (R-05) |
| Intent without receipt after a crash | No apply; reconcile or block | `execution_uncertain` | e09: both cases `uncertain`, executor not started again; confirmed for `SIGKILL`. With the last record of the stand-in's ledger altered or removed: two writes under one operation ID (R-04) |
| Stale generation or wrong binding | Refuse before any read or effect | `stale_generation`, `binding_mismatch` | e08; confirmed |
| Effect or model request after an accepted stop | Refuse | *New:* `stopping` | e10 case c; confirmed. A write already in flight can land before the proof (R-09) |
| Model request past the allowance, wall or CPU budget | Stop and prove | `runtime_budget_exhausted` (`crates/switchyard-core/src/service/budget.rs:101`) | e14 case c for the request count only |
| Model request with an intent and no outcome | Not sent again by default; block | Host behavior: uncertainty recorded as a Host fact, mission to `needs_attention`; *new* reason `model_request_uncertain` | e11 case d, e14 case e; confirmed |
| Model request sent, answer not in a recorded save (byte route only) | Not sent again by default; block | Same *new* reason | `UNTESTED-R1:` the byte route |
| Model transport error or provider error | The run fails the turn. No retry. The Host decides what happens to the attempt | Host behavior: recorded as an observation; no category | e14 case d: sent once, blocked, a forced resume returned the recorded failure; confirmed for four retryable kinds |
| Run ends in `MaxTurns` or an invalid tool call | Reported as an observation. The mission state does not change by itself | Host behavior: observation only | e13 case b |
| Run-end report that the Host's evidence does not support | Not applied | Row C1 says "Quarantined, not applied; phase unchanged" (`docs/rust-first/runtime-adapter-contract.md:149`). Whether it blocks instead is open decision O24 | The stand-in applied it (R-02). `UNTESTED-R1:` the refusal |
| Save past its frozen size, as the Host measures it | Refuse the save; stop the run | `runtime_budget_exhausted` | e15 case b: a check in the driver, under the prototype's own name `checkpoint_too_large` |
| Abort not settled in time | Escalate through the supervisor | `cancellation_timeout` | e10 case d; confirmed |

In every row, a non-terminal mission that meets uncertainty goes to `needs_attention` and is never retried as a new operation (`docs/rust-first/runtime-adapter-contract.md:75`). How a mission blocked by one of the checkpoint rows or by the run-end row is released is 6.3 item 3 (e) and open decision O21.

**The prototype's `mapped` state is not adopted.** Its stand-in records an effect in two steps: `mapped` when the identity and payload are stored, and `applying` immediately before the executor starts (`proto:crates/host/src/state.rs:202-234`). A Host killed at `mapped` applied the effect once after restart, under the original operation ID, and did not treat it as uncertain (e04 case b; SIMULATED). Switchyard's journal has no state before `prepared`, and it treats `prepared` conservatively: "Outcome is conservatively unknown after interruption; no blind replay" (`docs/rust-first/s3-execution-receipts.md:53`). The one existing exception is narrower than `mapped`: a `prepared` process row with no release marker is settled `not_applied` after the leaf is proven empty (`docs/rust-first/s3-pi-host-dispatch.md:116`).

Proposed (open decision O18): keep Switchyard's journal as it is. A native runtime changes nothing in it. The consequence is that the e04 case b result does not transfer: at the same crash point the product path gives uncertainty or a proven `not_applied`, never an automatic apply. That costs liveness and no safety. Adding a state before `prepared` would be a change to the `ExecutionEnv` journal with its own review, outside R1 and outside Rig.

### 6.5 Frozen tool catalog

**Proposed.** The catalog is Host data, frozen per attempt and part of the fingerprint. It lists, for each tool: name, JSON schema, the single ExecutionEnv operation it maps to, its capability scope and deadline, and its effect key or keys (for example `write-file:v1`, as the Pi forwarders use today: `runtime/pi-source/src/forwarders.ts:1-55`). It contains no workflow tool (D1.1) and no provider-hosted tool.

The runtime advertises exactly the frozen catalog on every model call and records it with `advertise_tools` (`rig:crates/rig-agent/src/run/mod.rs:439-441`). A call outside the catalog is refused twice: by Rig, whose `model_response` validates the tool calls against the advertised names (`rig:crates/rig-agent/src/run/mod.rs:1062-1067`), and by the Host. A catalog that differs after a restart changes the fingerprint and blocks the reopen. This is the D6 "Controlled registry/execution" row (`docs/rust-first/runtime-adapter-contract.md:171`).

Measured on the stand-in (e13; SIMULATED): a tool outside the catalog and a catalog tool with another method were `unauthorized_tool`; a catalog tool outside its scope was `unauthorized_scope`; a driver that advertised an extra tool was refused as `catalog_mismatch` before anything reached the provider stub; a tool the model named without it being advertised never became a call. The Host-side refusals are the ones that do not depend on Rig.

**The measured gate is the catalog boundary, and no more.** Inside the catalog and its scope, the stand-in applied a request that no model response had asked for (**REVIEWED-1**, R-03). Whether the Host should check further is the trust question of section 6.2.

### 6.6 Retry controls and request counting

**Proposed.** The measured results are on the stand-in Host gateway (section 6.2), on Rig's test-only wire, and are SIMULATED.

- **Transport retries are off.** Rig's model driver contains none (**READING**: zero matches for retry or backoff in `rig:crates/rig-core/src/driver.rs` and its three submodules). Rig does classify failures as retryable (`rig:crates/rig-core/src/error.rs:456-466`). A failure it marked retryable was sent once and nobody retried; a forced resume returned the recorded failure without a second send. **MEASURED-PROTO** (e14 case d; SIMULATED); **REVIEWED-1** (confirmed for four retryable failure kinds, one physical request each). "No retry below the Host" must be a test that runs on every Rig version. `UNTESTED-R1:` an HTTP 5xx, a timeout, a stalled stream; the higher-level agent loop, which the prototype does not use, was not audited.
- **Model-level retries are zero and frozen.** `max_invalid_tool_call_retries` defaults to 0 (`rig:crates/rig-agent/src/run/spec.rs:109`). A run built from a spec carries `DEFAULT_OUTPUT_RETRIES = 1` for structured-output validation (`rig:crates/rig-agent/src/run/spec.rs:137`; `rig:crates/rig-agent/src/run/mod.rs:1730`). `retry_model_turn` can ask the model again after a tool-free turn (`rig:crates/rig-agent/src/run/mod.rs:671-684`); the driver never calls it. Proposed: set every retry setting to zero and freeze the values, beside today's frozen `retryEnabled: false`, `retryMaxRetries: 0`, `streamMaxRetries: 0` (`crates/switchyard-core/src/freeze.rs:31-36`).
- **The Host counts requests, by logical request and by physical send.** Each `CallModel` step maps to one logical identity that is the same when Rig issues the step again (`proto:crates/common/src/ids.rs:69-83`). The Host records an intent before a send and an outcome after it. Measured counts:

| Situation | Provider stub | Host ledger, physical attempts | Rig usage | Experiment |
| --- | --- | --- | --- | --- |
| Normal run, 3 turns | 3 | 3 | 3 | e14 case a |
| Driver killed after the Host had the answer | 3 | 3, plus 1 replay from the record | 3 | e14 case b, e11 cases b and c |
| Host killed after the send, re-send forbidden | 1 for that turn | intent, no outcome: `uncertain`; mission blocked | not reached | e11 case d |
| Host killed after the send, re-send allowed | 2 for that turn | 3 for 2 logical requests | counts it once | e11 case e |
| Host killed between intent and send | 0 | 1 | none | e14 case e |
| Budget of two requests | 2 | 2; the third refused and counted apart | – | e14 case c |
| Transport inside the driver | 2 for that turn | 0 | counts it once | e11 case f |

  The Host's record is the only count that never missed a request that was sent through it. **REVIEWED-1** (confirmed: no window in which a request is sent and not counted). It over-counts by one when the Host dies between intent and send. Rig's count is a report (`UsageClaim`), never the limit. `MAX_MODEL_REQUESTS` is 40 (`crates/switchyard-core/src/budget.rs:43`). One rule has no test: that the budget counts physical sends, uncertain and re-sent ones included. A stand-in changed to count logical requests passes the whole suite (**REVIEWED-1**, R-05). The same is true of the rule that a replayed answer is compared with the request.
- **Never re-send an uncertain model request: proposed frozen default (open decision O17).** A request with an intent and no outcome is uncertain. By default it is not sent again; the mission is blocked and goes to `needs_attention`. Allowing a re-send is a frozen policy value, off by default, counted against the budget when on, and changed only by a successor attempt. This is the model-side twin of "uncertainty … is never retried as a new operation" (`docs/rust-first/runtime-adapter-contract.md:75`). Both settings were run on the stand-in. **MEASURED-PROTO** (e11 cases d and e, e14 case e; SIMULATED). That a re-send is counted against the budget was not asserted by any experiment (R-05); it is a required test. Under the byte route the same default would also cover a request that was sent and whose answer the runtime lost; `UNTESTED-R1:` that case on that route.
- **One request per connection**, if the byte route is chosen. The Host's connection counter is correct today because "one call is one connection" (`tools/model-forwarder/README.md:53-57`). A native client must keep that: no keep-alive and no pooling.
- **Turn budget.** `max_turns` is set from the frozen budget and is a second, weaker bound inside the runtime. The prototype set it from its frozen mission (`proto:crates/driver/src/main.rs:471-474`).

### 6.7 What the prototype's dependency set does and does not show

The prototype enables `rig-core`'s `test-utils` feature. It needs it for one thing: `MockScript` and `MockFrame`, the scripted wire that upstream's own stepper fixture uses (`proto:Cargo.toml`). A production runtime would not enable a test feature. Three consequences (open decisions O20 and O7 in section 9):

- **The measured binary is not the production dependency set.** Of the driver's 113 third-party crates, 8 come from `test-utils` and 3 are the prototype's own. The production base is the 102 that the two Rig crates need with every feature off, plus whatever the real wire and transport need. **MEASURED-PROTO** (x18 and the dependency inventory); **REVIEWED-1** (confirmed).
- **No real provider wire was exercised.** Retries, usage and call IDs were observed on the test wire only (**REVIEWED-1**, R-08, by reading). A production runtime needs a real `Wire`. It can be one of the provider wires already compiled into `rig-core` paired with a Switchyard transport, which by reading adds no crate (`rig:crates/rig-core/src/driver.rs:50-62`, `:213-219`). `UNTESTED-R1:` any provider wire format; a streamed reply; who turns the request into an HTTP body.
- **Rig's own HTTP path is ruled out by the proposal, and it is expensive.** Resolving `rig-core` with `reqwest` and `rustls` adds 48 crates, among them tokio, hyper, h2, mio, rustls and `aws-lc-sys`, which builds C code with `cc` and `cmake` (resolved with `cargo tree`, not built; the prototype's dependency inventory). It also brings the async runtime that section 6.2 excludes.

## 7. Reconciliation

With the eight decisions of [runtime-adapter-contract.md](runtime-adapter-contract.md), and with [runtime-protocol.md](runtime-protocol.md):

| Decision | Result | Detail |
| --- | --- | --- |
| D1. The agent is simple; the Host decides | **consistent** | Section 4. The runtime gets no workflow tool and certifies nothing. |
| D2. Sealed set with declared profiles | **consistent** | One new variant, every profile declared (section 5.3). D2.5 already names the native runtime as "the only planned additional adapter" (`runtime-adapter-contract.md:51`). |
| D2.6. Deferred extraction | **consistent**, with a sequencing note | Extraction "does not start before the thin issue-to-PR path works" (`runtime-adapter-contract.md:53`). R1 extracts nothing. R2 is gated on #102 by #260. |
| D3. Two contracts | **consistent** | The runtime never implements `ExecutionEnv` (section 5.2). |
| D4. Contract surface | **needs amendment (proposed text)** | (1) New row "Checkpoint": "A runtime that persists a resumable run saves it as a file in a directory the Host owns. The Host hashes each save itself and records its sequence, digest and size before the save becomes current. At reopen the Host accepts only a file whose digest is the last one it recorded, and refuses an older one or any other one." (2) New row "Model requests": "Every model request passes a Host-owned route. The Host records an intent before a send and an outcome after it. A request with an intent and no outcome, or one that was sent and whose answer is in no recorded save, is not sent again unless frozen policy allows it." (3) Add to the "Tool-effect identity" row (`runtime-adapter-contract.md:74`): "For a runtime with no durable task identity of its own, the `tool_task_id` is derived from the request ID, the model turn and the call's slot, held in a map in the runtime's checkpoint that is written before any dispatch. It is valid only for the checkpoint the Host has recorded." (4) Add to the "Observation-only reports" row: "A report that the run ended is an observation." (5) Add to the Versioning row: "The fingerprint includes every engine crate at its exact version, the run format, the checkpoint schema, the lockfile digest and the digest of the frozen inputs." |
| D5. Rust sketch | **needs amendment (proposed text)** | Add `checkpoint` and `usage_claim` as in section 5.1, and the `Native` variant already indicated in the sketch's comment. |
| D6. Conformance suite and native gate | **needs amendment (proposed text)** | (a) New row E3: "Reopen with a checkpoint older than the Host's record: refused, no apply, state retained." (b) New row E4: "Reopen with a checkpoint that is not the Host's record (altered, or copied from another state directory): refused, state retained." (c) New row C5: "A run-end report that the Host's evidence does not support is not applied." (d) New row G1: "A model request with an intent and no outcome, or sent with its answer in no recorded save, is not sent again by default; with the frozen policy on, the re-send is counted against the budget." (e) New row G2: "A model request that does not pass the Host-owned route cannot be made: the runtime has no other route." (f) New row D6, the sixth case of group D (not decision D6): "Tool calls of one turn whose provider call IDs are unique, repeated or missing each get one effect, also after a restart." (g) Credential row `runtime-adapter-contract.md:174`: **open**, see below. |
| D6, "Reproducible build" row | **not a wording change; decided with O6 and O7** | The previous revision proposed to replace "not built from `Cargo.lock`" with "a committed lockfile (the workspace `Cargo.lock` or the runtime package's own)", and to add "or built with a test-only feature of the engine". The first half widens what passes the row. It is the consequence of packaging the runtime with its own lockfile (O6) while no dependency review exists (O7), and it is decided with them. The second half narrows the row and stands. |
| `runtime-protocol.md` | **needs amendment (proposed text)** | (1) "the bridge invokes Rust execution methods" is the only runtime-originated direction today (`runtime-protocol.md:13`); the proposal adds a frame that names a model request and a frame that asks the Host to record a save (section 4, gate 4). (2) The frame size is "negotiated/validated in the handshake" (`runtime-protocol.md:11`); the gateway route would need a larger one. (3) The identity formula names `piToolTaskId` (`runtime-protocol.md:80-84`) and the Pi tool's durable task identity as the owner (`runtime-protocol.md:86`); for a runtime with no durable task identity it needs the sentence proposed for D4 (3). (4) The category list (`runtime-protocol.md:137`) has no `stopping`, none of the checkpoint refusals of section 6.4, and no `runtime_budget_exhausted`, which exists only in `error.rs`. |
| D7. Plan approval and workspace | **consistent** | Not touched. The runtime sees a work brief, never an approval. |
| D8. Sequencing | **consistent** | D8.3 places the extraction at the start of native runtime work, "not before the thin path works", and asks for coordination with #112 (`runtime-adapter-contract.md:197`). R1 is an evaluation, not the start of that work. |
| Open question 1 (process boundary) | **open**, proposed answer | Separate confined child (section 6.1). Owner decides. |
| Open question 2 (first provider) | **open** | Belongs to #166 and #167. This record only requires that the runtime has one Host-owned route, not a provider. |

How the prototype's first revision stands against rows A1 to F3, as the first review corrected the author's table (**REVIEWED-1**, R-06; every pass is on the stand-in and SIMULATED):

| Standing | Rows |
| --- | --- |
| Pass | A1, A2, A3, A4, A7, B1, B2, D1, D4, E1, E2 (11) |
| Pass for the part that applies | B3 (verification does not exist in the prototype) (1) |
| Pass in part, untested in part | A5 (I/O error on a live connection), A6 (the outbox record of a refusal), A8 (unknown method toward the driver), C1 (no quarantine store), C4 (no resync path), D3 (scope and deadline), D5 (resolving Unknown) (7) |
| Untested | C2, C3, D2, F1, F2, F3 (6). Row D2 is untested as written: the Pi evidence is one tool task with two effect slots and a nested task, and the prototype's x17 runs two separate tool calls |
| Fail | None in the suite. Four failures of claimed properties by execution outside it (R-01 to R-04) |

The author's own table gave 11, 1, 8, 5 and 0; the previous revision of this record repeated it. The corrected tally is 11, 1, 7, 6 and 0.

The adapter contract says an unproven mandatory row is NO-GO (`runtime-adapter-contract.md:164`). Thirteen of the twenty-five rows are unproven in whole or in part. Of the native gate rows, "Stable tool-effect identity" passes in part only (R-01); "Controlled registry/execution" holds at the catalog boundary only (R-03) and is untested at the operating system; "Public recovery APIs" passes for reopen, inspect and deduplication, while turn and slot were read from a non-public serialized field (R-06); protocol correctness and the credential and egress boundary are untested as a whole. The prototype is feasibility evidence. It is not gate evidence.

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
| Dependency footprint | Node 22.23.4, TypeScript 7.0.2, 5 source-built packages, 114 npm lock entries | Prototype driver: 113 third-party crates, of which 102 are the feature-off Rig set. Host stand-in: 24, none of them Rig. A provider path through Rig's HTTP features: 48 more (resolved, not built) | **MEASURED-PROTO** (x18, dependency inventory); **REVIEWED-1** (confirmed); **MEASURED-HERE** for the Pi count |
| Async and transport | Node event loop; pi-ai HTTP client; stream I/O by `write` and `read` | None of tokio, hyper, reqwest, rustls or mio in the lockfile; `futures-executor` and `futures-timer` are in the tree. A `block_on` on a no-op waker; a transport that completes without waiting. Provider code that can bind a socket is compiled into `rig-core` (6.2) | **MEASURED-PROTO** (x18, e01; SIMULATED); **REVIEWED-1** (R-07). `UNTESTED-R1:` streaming and a socket client |
| Version churn | One pinned commit, source-built; published package NO-GO | 10 releases from 0.40.0 (2026-07-10) to 0.47.2 (2026-12-02); 8 minor releases, each with entries marked breaking; `0.48.0-rc.1` to `rc.3` already tagged | **EXISTING** (`rig:CHANGELOG.md`; tag list in the appendix) |
| Persisted-state churn | Pi session schema is Pi's; frozen by fingerprint | `RUN_FORMAT` changed in 0.44 (`rig:CHANGELOG.md:460`), 0.45 (`:434`) and 0.47 (`:276`); no converter (`rig:MIGRATING.md:2292-2298`) | **EXISTING** |
| Call identity | Pi has a durable task identity for each tool call | Rig has none and mints a random ID when the provider sends none or repeats one. The identity must be derived from position (6.3 item 4) | **READING**; **REVIEWED-1** (R-01) |
| Testability | 41 Node and 219 Rust tests at S2 acceptance; confined suites x86_64 only | 18 experiments with 728 checks in 24 to 27 s, each crash a real `SIGKILL`. The run is a state machine with no I/O. The author planted ten faults, each run against two or three chosen experiments, and each was caught. The review planted 19 others and ran each against all 18 experiments: eleven were caught, one of them only by a harness panic; five in checks the documents rely on passed everything (the session in the identity, the budget rule, the unsettled-work guard, payload-hash verification, the model-request conflict); three removals of a sync cannot be seen with `SIGKILL` | **EXISTING** (#96); **MEASURED-PROTO** (SIMULATED); **REVIEWED-1** (R-05) |
| Operational cost | Node binary and package tree mounted read-only into the sandbox; two toolchains | One binary, 6.58 MB release; one toolchain. Rig's minimum Rust is 1.97.1 (`rig:Cargo.toml:205-209`); Switchyard pins 1.99.1 | **MEASURED-PROTO** (dependency inventory); **READING** |
| Source integrity | Source-built from a pinned commit | The `src/` of all four Rig crates from crates.io equals the upstream tag | **MEASURED-PROTO** (its crate-source log); **REVIEWED-1** (confirmed) |
| License | (unchanged) | MIT for the four Rig crates (`rig:LICENSE`); no copyleft license declared in the driver's 113 crates (declared field only, not a review of texts) | **READING**; **MEASURED-PROTO** (dependency inventory) |

**Rollback: how to discard the experiment without changing a Pi mission.**

- R1 adds no code to the production workspace, no dependency to the root `Cargo.lock`, no CLI option and no adapter variant. The prototype is one directory with its own workspace and lockfile, on a local branch. Its author measured the root untouched: no changed file outside `experiments/rig-r1/`, root `Cargo.toml` and `Cargo.lock` with their baseline SHA-256, 78 root packages as before. **MEASURED-PROTO** (x18, root-untouched log); **REVIEWED-1** (confirmed). Discarding R1 is not merging that branch and deleting this file. No Pi mission can observe either.
- If a native variant is ever added, runtime selection is frozen per attempt, and "runtime replacement applies to new attempts" (`docs/rust-first/README.md:55`). A Pi attempt keeps its adapter name, fingerprint and session store until it is terminal. Removing the native variant later affects only attempts that selected it; they would be cancelled and succeeded by a new attempt on another runtime.
- The Host-side changes proposed here (save records, fingerprint fields, model-request records) would be additive and would not be read for `fake`, `pi-probe-v1` or `pi-confined-v1` (`crates/switchyard-core/src/execution/adapter.rs:147-155`).
- Because no Rig type crosses the process boundary, replacing Rig with Option B is a new child binary and a new fingerprint. The envelope, the custody rule and the Host contract do not change. The identity gets simpler, because an own loop has no minted call ID and no foreign emission order.

## 9. Corrections, assumptions, open decisions, and review before extraction

**Corrections from the measurements.** Places where a prototype measurement contradicted or sharpened what the first version of this record said by reading:

1. **Turn numbering.** The first version said a run's turn counter starts at zero. The field starts at 0 (`rig:crates/rig-agent/src/run/mod.rs:383`), but the first model call is turn 1 (`rig:crates/rig-agent/src/run/mod.rs:360-362`), and the prototype observed turn 1 after one completion call (e06). The conclusion stands: the counter restarts with every run, so the request ID belongs in the identity.
2. **Requests after a restart around a model call.** The first version said the Host and the forwarder count two requests and Rig reports one. Measured through a Host gateway that stores answers, the provider was asked once and the Host replayed (e11 cases b and c). Two sends happened only with the re-send policy on (case e) or with a transport inside the driver (case f).
3. **The model route.** The first version proposed only the existing byte route through the socket splice. The prototype measured a different shape, a Host gateway. Its request-accounting results do not transfer to the byte route.
4. **When Rig mints a call ID.** The first version said, by reading, that Rig mints an ID when the provider sends none. It also replaced a repeated ID inside one turn with a UUID (x17).
5. **How turn and slot are reached.** The first version listed "reachable through a supported path" as an assumption. Measured: the turn and slot inside a pending call have no public accessor, and the prototype read them from the serialized form (x17). The run's turn number is public; the slot is not.
6. **The Host half of checkpoint custody.** The first version proposed a Host-recorded digest and a checkpoint reference on every effect request. The prototype's first revision built neither.
7. **An invalid tool call.** The first version said the run "fails by default" on one. Measured: Rig returns a resolution request to the driver and issues no call; the driver then applied Rig's default and the mission was blocked as `invalid_tool_call` (e13 case b; `proto:crates/driver/src/main.rs:871-886`).
8. **The dependency number.** The first version gave 97 third-party packages on normal edges. That is consistent with the prototype's feature-off probe (102 built, counting the 4 Rig crates and one build dependency; 113 lockfile entries in both). The number that describes a real driver is larger: 113 in the prototype, and it is not the production set (section 6.7).

**Corrections from the first independent review of the prototype** (**REVIEWED-1**). Statements of the previous revision that the review overturned:

9. **"No measurement failed."** No experiment of the suite failed. Four failures of the claimed properties were produced outside the suite, with unmodified binaries (R-01 to R-04).
10. **Storing before dispatch does not make a minted call ID safe.** It keeps the ID stable only while that checkpoint is the one loaded. The prototype was not safe against an older checkpoint (R-01).
11. **The conformance tally.** 11, 1, 7, 6 and 0, not 11, 1, 8, 5 and 0. Row D2 is untested as written (R-06).
12. **Two rows of the trigger table said "not triggered".** Both are triggered: another operation ID and a second write (R-01, R-04), and checkpoints accepted silently (R-01, R-02, R-10). Section 10 has the corrected table.
13. **"Ten planted faults all caught."** Each was run against chosen experiments. Five other faults in relied-on checks pass the whole suite (R-05).
14. **The altered envelope field** was listed as untested. It is tested now, and it is accepted (R-10).

**Corrections from the independent review of this record.** Design and consistency defects of the previous revision, each fixed here:

15. Section 4 listed gate 4 as unchanged while section 6.2 added a runtime-originated frame.
16. Trace step 8 described the gateway, not the route then proposed as default; the trace had no step for a run that ends.
17. Section 6.4 said every failure maps to a category that exists today. It does not.
18. The custody rule could be read two ways. One left a foreign checkpoint accepted; the other blocked a mission after an ordinary crash.
19. The tool task ID was presented as the Host's. Its inputs are the runtime's, and they rest on Rig's emission order.
20. Two statements about Rig said more than the cited lines: the advertised-tool hook was called a check by Rig, and steering was said to have no public way at all.

Assumptions that remain (none verified):

1. A small synchronous HTTP/1.1 client over the Unix socket, using `read` and `write`, can serve as the transport, if the byte route is chosen. The prototype showed only that a transport which completes without waiting needs no runtime.
2. Non-streaming model calls are sufficient for the first provider, so no idle timer is needed (`rig:crates/rig-core/src/driver.rs:63-70`).
3. One of the provider wires compiled into `rig-core` can be paired with a Switchyard transport without enabling an HTTP feature.
4. `rig-memory` and the other unused parts compile in without running code at start-up. Partly checked: a traced mission of the prototype made no network-class system call and two `execve` (**REVIEWED-1**, R-07). It stays an assumption for a production wire.
5. The existing bubblewrap policy needs only a different program and mounts for a static Rust binary, not a different shape.
6. Option B's size (smaller than Rig's `run/` module) is a guess. The measurements suggest most of the work is the envelope and the Host, which Option B needs equally.
7. Rig emits the calls of one turn in the order of the model's answer, on first emission and after a restart with some calls answered. The identity of 6.3 item 4 rests on it.

**Open decisions.** Every item is **proposed**; none is decided here. The last column names a proposed decider by role. It is itself a proposal: who decides is the owner's call. "Owner" is the repository owner; "architect" is the project architect.

| # | Decision | Proposed | After the first review | Proposed decider |
| --- | --- | --- | --- | --- |
| O1 | Process boundary for the native runtime (adapter-contract open question 1) | Separate confined child, started by the existing launch with a cleared environment (6.1) | The cleared environment is now a condition (R-07) | Owner, on the architect's advice |
| O2 | Engine for the first native runtime: Rig or own loop | Not decided by this record. Rig stays experimental while the recommendation is "revise"; own loop stays the named fallback behind the same envelope and contract (section 10) | The recommendation changed | Owner, in #263 |
| O3 | Checkpoint custody | The rule of 6.3 item 3: the Host hashes and records every save before it becomes current, and accepts only its last record | **Required by the independent review** (R-01, R-02); the text is still to be accepted | Architect, with owner sign-off |
| O4 | Tool task ID derivation | Request ID, turn and slot; no call ID; the slot from the runtime's own map (6.3 item 4) | **Required by the independent review** (R-01); the text is still to be accepted | Architect, with owner sign-off |
| O5 | Checkpoint size limit, and whether raw provider bodies are kept | A frozen limit sized for the finished state, measured by the Host; the rest after a measurement | The measured limit was a driver-side check | Owner (the limit is policy), architect (format) |
| O6 | Packaging: own package and lockfile, or root workspace member; and with it the wording of the "Reproducible build" row | Own package and lockfile (6.1) | Unchanged | Architect |
| O7 | Dependency review process for the new crate set | Define before R2; none exists in CI today | Unchanged; now condition 11 | Owner |
| O8 | Rig upgrade policy | Pin exact versions; upgrade only between attempts; rerun the suite, including "no retry below the Host" and the emission-order test | The emission-order test is added | Architect |
| O9 | Steering. `AgentRun` has no general public way to add a user message mid-run: `rewrite_initial_prompt` is crate-private and `append_entry` adds an uninterpreted host record (`rig:crates/rig-agent/src/run/mod.rs:413-430`). `retry_model_turn` with feedback covers one case, after a tool-free turn (`rig:crates/rig-agent/src/run/mod.rs:671-684`) | Out of R1; decide before R2. Not exercised by the prototype | Now condition 12 | Architect |
| O10 | Amendments to D4, D5, D6 and to `runtime-protocol.md` (section 7) | Text as proposed | The protocol amendments and four conformance cases are new | Owner accepts the contract; architect reviews the text |
| O11 | Order of the trait extraction relative to #112 | #112 first | Unchanged | Owner of #112 and architect |
| O12 | Seccomp: adapt the client to `read` and `write`, or amend the filter | Adapt the client (6.2) | Unchanged | Architect; a filter change would need a security review |
| O13 | Adapter name and where the conformance suite is tracked (adapter-contract open question 3) | A name that does not name the engine, for example `native-v1`; a dedicated gate issue as #96 was | The example name no longer prejudges O2 | Owner |
| O14 | First provider and any live call | Not in scope | Unchanged | Owners of #166 and #167 |
| O15 | The model transport: the rule that Switchyard owns the only one, and the shape of its route | Switchyard owns it. The shape follows from O23: the byte route under trust model 1, the gateway under trust model 2 (6.2) | No default route by itself any more | Owner accepts the rule; the shape with O23 |
| O16 | Whether the Host may store provider answers | Follows from O23: no under trust model 1, yes under trust model 2 | Was "no" | Owner |
| O17 | Default for re-sending an uncertain model request | Never; a frozen value, off by default (6.6) | The budget rule for a re-send needs a test (R-05) | Owner |
| O18 | Whether Switchyard's effect journal gains a state before `prepared` | No (6.4) | Unchanged | Architect; outside R1 |
| O19 | Contents of the checkpoint envelope and of the fingerprint | As in 6.3 item 2 and 5.1; the envelope's integrity comes from the Host's digest of the whole file | **Required by the independent review** (R-10) | Architect, with owner sign-off |
| O20 | The production wire: which `Wire` replaces the test-only one, and where the HTTP body is built | A provider wire from `rig-core` with a Switchyard transport; never Rig's HTTP features (6.7) | Unchanged | Architect; the provider itself belongs to #166 and #167 |
| O21 | How a mission blocked by a refused checkpoint, a run-end report that is not applied, or a lost ledger tail is released, and by what command | `cancel`, then `confirm_cancelled`, then a successor, by the operator, as for a budget stop today. No command that accepts a refused checkpoint (6.3 item 3) | **New** | Owner |
| O22 | Whether effect identity may rest on the order in which Rig emits the calls of one turn | Only with a test on every Rig version that the order is the order of the model's answer, and with the Host's payload-hash check and the stop-after-conflict rule of 6.3 item 4 in place. Otherwise Option B | **New** | Architect, with owner sign-off |
| O23 | The trust model: trust the confined runtime to turn model output into requests, as Pi is trusted today; or bind each effect to a model answer the Host recorded | **Not proposed.** The consequences of each are the table in 6.2 | **New** | Owner, on the architect's advice; the owners of #222 are party to it if model 2 is chosen |
| O24 | A run-end report that the Host's evidence does not support: block the mission, or leave the phase unchanged | As row C1 says: not applied, phase unchanged; the Host's own facts decide what follows | **New** | Architect |
| O25 | Who computes the checkpoint digest, and whether it is keyed | The Host; SHA-256 of the whole file; not keyed, because the reference is in the Host's ledger (6.3 item 3) | **New** | Architect, with owner sign-off, decided with O3 |

Review needed before any extraction:

1. The independent review of the prototype. Done for the first revision: changes required. A second review, of the second revision, was pending when this revision was written (section 12).
2. An independently reviewed one-write result on the identity and the custody this record proposes (section 10).
3. One experiment for each check the evidence relies on, before any suite is cited as gate evidence: the session in the identity, the budget rule, the unsettled-work guard, payload-hash verification, the model-request conflict (R-05).
4. The #263 decision, by the owner.
5. An accepted contract: either this text or a revision of [runtime-adapter-contract.md](runtime-adapter-contract.md), whose status is still "proposed".
6. #102, as #260 requires.
7. A security review of the process boundary, the model route, the checkpoint custody and the seccomp constraint.
8. A dependency review of the production crate set, which is not the prototype's.
9. Agreement with the owner of #112 on ordering.
10. Before this record is merged: the prototype's branch or its result files, and both review reports, published where a reader of the repository can open them, for instance attached to #261. Until then the `proto:` citations, the experiment ids and the R-findings resolve only on the host where they were read.

## 10. Recommendation

**Revise.** This is an input to the owner's #263 decision. It authorizes nothing. R2 stays conditional on the accepted design and on the working issue-to-PR baseline of #102.

The evidence this section weighs is not yet reachable from this repository: the prototype is on a local branch, and its result files and both review reports are kept outside the repository (appendix). Publishing them is a precondition of merging this record (section 9).

What the three words mean in this record:

- *Continue*: the evidence is enough for the owner to take Option C forward to an accepted design.
- *Revise*: it is not enough. A named and bounded piece of work must be done and independently reviewed first. Until then Rig stays experimental.
- *Stop*: the evidence shows that Option C cannot meet a mandatory guarantee, or the owner judges further work not worth its cost. The fallback is Option B.

### 10.1 The clause this record set for itself

The previous revision recommended "continue, with conditions" and said what would change that. Its first clause read:

> A finding of the independent review, confirmed by execution, against the one-write result, the checkpoint resume or the request accounting: reassess, and **stop** Option C if the one-write result falls.

Applied to the first review:

| Part of the clause | What the review found by execution (R-01 to R-04 with unmodified binaries; R-05 with planted faults) | Result |
| --- | --- | --- |
| "against the one-write result" | Three writes for two calls and two for one (R-01). Two writes under one operation ID (R-04). One write no model response asked for (R-03) | **Fired** |
| "the checkpoint resume" | The resume without repeating a turn is confirmed. An older checkpoint and a sibling copy were accepted (R-01, R-02) | The resume stands. Acceptance **fired** |
| "the request accounting" | The counts are confirmed for the gateway. The budget rule for uncertain and re-sent requests is asserted by no experiment (R-05) | Not fired. A gap |
| "reassess" | | **Mandatory.** This section is the reassessment |

**Did the one-write result fall?** In part.

- It **stands** inside the fault model that was tested: a driver killed after the Host committed the receipt, and a Host killed between starting the write and committing the receipt, with the current checkpoint and the ledger left as written. The review tried its own kill points, ran the crash experiments 105 times, and could not produce a second write.
- It **fell** outside that model: with an older checkpoint and a repeated or missing provider call ID (R-01); with a lost or altered last record of the stand-in's ledger (R-04); with a forged in-catalog request (R-03).

**Read literally, the clause says stop.** A finding confirmed by execution went against the one-write result, and outside the kill-only model the result fell.

### 10.2 What this record concludes, and why

This record concludes **revise**. It does not conclude stop, for three reasons:

1. **What fell is the prototype's identity and custody, not Rig's resumable state.** The second write came from a Rig-minted ID that the driver put into the identity, and from a stand-in Host that anchored nothing. Neither is forced by Rig. The first version of this record, written before the prototype was measured, had already excluded the call ID from the identity and asked for a Host-recorded digest. The prototype's first revision built neither.
2. **Inside the tested fault model the result survived an adversarial review.** The checkpoint resumes in a new process without repeating a turn, and no kill point gave a second write.
3. **No reviewed result says that the design this record proposes fails.** Stopping now would attribute the driver's and the stand-in's faults to Rig.

It does not conclude continue, for three reasons:

1. **The guarantee at stake is the one the evaluation turns on, and the design proposed to restore it has no reviewed measurement.** A sibling design was shown to write twice. #263 says: "Failure or missing evidence on a mandatory experiment case keeps Rig experimental."
2. **Part of the problem is Rig's own and does not go away.** Rig has no durable call identity. It mints random call IDs. Its emission order is described in one doc comment and promised nowhere. Any identity for a Rig runtime rests on position, and so on that order (6.3 item 4).
3. **The fixes the review proposes need the Host to hold the model's answer.** Whether Switchyard wants that is a trust decision this record does not make (O23), and it changes the route.

**A caution about this conclusion.** The clause was written by the author of this record before it fired, and the author now reads it narrowly. A stop rule that its author reinterprets after the event deserves suspicion, and the owner may hold the record to the literal text. The case for doing so: every measured guarantee came from Switchyard's own driver and Host code; Rig contributes the turn machine and tool-call validation, at the price of 102 crates, version-locked state and an identity that rests on undocumented order; and an own loop would own its call identity. The case against: nobody has measured Option B, and the evidence is about a design nobody proposes to adopt. The choice between the two readings is a decision about further investment, and it is the owner's.

**The smallest follow-up** that "revise" asks for, in #263's words: an independently reviewed measurement, with the identity of 6.3 item 4 and the custody of 6.3 item 3, of the results listed under "back to continue" in 10.4.

### 10.3 The trigger table of the previous revision, corrected

| Trigger | Result | Effect |
| --- | --- | --- |
| A second write, or a different operation ID or receipt, after a kill and restart: stop | One line, same operation ID, original receipt, for a kill with the checkpoint intact (e05, e07; SIMULATED; confirmed). **Outside the kill-only model: another operation ID for the same call in four runs, and a second write (R-01); two writes under one operation ID (R-04)** | **Triggered.** The previous revision said "not triggered". See 10.1 |
| The checkpoint cannot be resumed in a new process: revise | Resumed in a new process and generation without repeating a turn (e06; SIMULATED; confirmed) | Not triggered. A finished run was not reloaded |
| Turn and slot unreachable without internals, and no stable alternative: revise | Unreachable inside a call without the serialized form (x17). The proposed alternative rests on Rig's emission order | Triggered in part. The design is revised (6.3 item 4) and unmeasured |
| An incompatible or corrupted checkpoint accepted silently: revise | Rig's format check and the fingerprint refused what they check (e12; confirmed). **An older checkpoint, a sibling copy and an edited envelope were accepted silently (R-01, R-02, R-10)** | **Triggered.** The previous revision said "not triggered for Rig's state" |
| The checkpoint grows without a workable bound, or cannot drop raw bodies: revise | Grows about two body sizes per turn, never shrinks, and a bound stops the run cleanly (e15; SIMULATED). The bound was enforced by the driver, not the Host | Triggered in part. Custody and limits are revised (6.3 items 3 and 6) |
| More than one request per model step, or an uncounted paid request: stop | Never through the Host; no window in which a request is sent and not counted (confirmed). Three provider requests and none recorded when the driver owned the transport (e11 case f; SIMULATED). The budget rule for uncertain and re-sent requests has no test (R-05) | Not triggered under the proposed rule. The rule depends on confinement, which is unproven |
| An async runtime or TLS stack in the real build: revise to B | None of tokio, hyper, reqwest, rustls or mio in the prototype's lockfile (x18; confirmed). `futures-executor` and `futures-timer` are in the tree. 48 more crates including tokio if Rig's HTTP features are used (resolved, not built) | Not triggered. It would be, the day those features are enabled |
| Socket I/O impossible under the existing seccomp filter: revise | Not measured by the prototype, which used no socket | Open |

### 10.4 What would change the recommendation

**Back to "continue, with conditions".** All of the following, independently reviewed, on the identity and custody this record proposes:

1. Under an older checkpoint put back, for provider call IDs that are unique, repeated and missing: no second write. Either one write, or a refusal with none.
2. A checkpoint copied from a sibling state directory, and one whose envelope was edited: refused.
3. A run-end report without the Host's own evidence: not applied.
4. No process-kill point of the save protocol leaves a checkpoint that the Host refuses. A kill that loses a model answer is the separate case of trace step 8.
5. Rig's emission order shown to be the order of the model's answer, on first emission and after a restart with some calls answered, including two calls of one turn with the same tool and arguments. As a test that can be rerun on every Rig version.
6. Each of the five relied-on checks asserted by an experiment (R-05).
7. The trust model decided (O23), and results 1 to 3 shown under the route that follows from it. If they hold only when the Host stores model answers, that route must be the accepted one.

Even then it would be "continue, with conditions", not adoption: the guarantees of 10.6 that need Switchyard's own Host, confinement and a real provider wire stay unproven until R2 and R3.

**To "stop Option C".** Any one of:

1. A reviewed execution still reaches a duplicate write with the proposed identity and custody.
2. The identity cannot be made independent of Rig's emission order, and neither a test on every version nor an upstream guarantee is acceptable to the owner (O22).
3. The fixes work only when the Host holds model answers, that route is refused, and trust model 1 is judged insufficient for a runtime without durable call identity.
4. A production wire cannot be had without Rig's HTTP features.

Condition 1 below failing under the existing confinement would be a reason to revise for B and C alike, not a reason to prefer one.

Options A and B are unaffected by the first review. Option A is unchanged for M1 and for #223. For Option B the review strengthens the remark that most of the work is the envelope and the Host, which it needs equally.

### 10.5 Conditions

If the recommendation returns to "continue", it is with these conditions. Each must hold in the accepted design before R2 starts. Under "revise" they are also the design that the follow-up must measure. Conditions 4, 8, 9 and 10 were proposals in the previous revision or were missing from it; the first review turned them into requirements.

1. Switchyard owns the model transport, and confinement enforces it (6.2). Rig's HTTP features are never enabled.
2. The production runtime does not enable `rig-core`'s `test-utils` feature (6.7).
3. The checkpoint carries a Switchyard envelope with an exact-version fingerprint (6.3 item 2). Rig's format number is not relied on alone.
4. The save that holds a model turn is durable and recorded by the Host before any dispatch from that turn. The tool task ID does not depend on a value Rig mints, on Rig's private serialized fields, or on the order in which Rig emits the calls of one turn, unless a test on every Rig version shows that order to be the order of the model's answer (6.3 item 4). **Required by R-01.**
5. An uncertain model request is never sent again by default. Every retry setting of the engine is frozen at zero. The budget counts every physical send, uncertain and re-sent ones included (6.6).
6. Switchyard's effect journal is not relaxed for the native runtime: `prepared` stays conservative (6.4).
7. A Rig upgrade applies between attempts only (6.3 item 5).
8. The Host anchors each save by sequence and by a digest it computes itself, measures its size itself, and refuses a stale or foreign checkpoint (6.3 item 3). **Required by R-01, R-02 and R-10.**
9. A run-end report is an observation and never moves a mission alone (5.1, trace step 9). **Required by R-02.**
10. The child starts with a cleared environment, as the confined launch does today. Confinement, not the lockfile, is the guarantee (6.1, 6.2). **Required by R-07.**
11. A dependency review process exists for the runtime's crate set (O7).
12. The steering question is decided (O9).
13. The trust model is decided, and the model route with it (O23, O15, O16).
14. The way out of a mission blocked by a refused checkpoint or by a run-end report that was not applied is defined (O21).

### 10.6 Mandatory guarantees that remain unproven

Any one of them prevents unconditional adoption. Items 11 to 14 are new in this revision; the first review showed 11, 12 and 13 to fail on the prototype's first revision.

1. **The conformance rows that were not tested**: C2, C3, D2, F1, F2 and F3 in whole; A5, A6, A8, C1, C4, D3 and D5 in part (section 7).
2. **Confinement and the Host's stop proof with a native child**: rows B1 to B3 under Switchyard's supervisor, on x86_64. The prototype's quiescence is "driver reaped, no stand-in effect open".
3. **The credential and egress boundary**, including the cleared environment for the native child. No credential, no endpoint and no egress control were exercised.
4. **A real provider wire and streaming**: every model answer came from a scripted stub on Rig's test-only wire. An HTTP 5xx, a timeout, a partial stream and real billing are unmeasured.
5. **Cross-version checkpoints**: refusal was measured with planted bytes on one Rig version. No second Rig version was built.
6. **One effect across a restart on Switchyard's own `ExecutionEnv` and ledger**: measured only on a stand-in with a synthetic append and a JSON Lines ledger.
7. **Every paid model request counted by Switchyard's Host**: measured only at the stand-in's gateway.
8. **A reproducible production build**: the measured build uses a test-only feature and has no provider client.
9. **Socket I/O under the seccomp filter** for a Rust client.
10. **Durability beyond a killed process**: power loss was not tested. On the stand-in a lost or altered last ledger record gave two writes under one operation ID (R-04); Switchyard's SQLite ledger has another shape and was not tested here.
11. **A stale or foreign checkpoint refused by the Host.** Accepted on the first revision (R-01, R-02, R-10). The custody of 6.3 item 3 has no reviewed measurement.
12. **One write with the identity this record proposes**, for provider call IDs that are unique, repeated and missing, with its premise that Rig emits calls in the order of the model's answer. The first revision's identity is disproven in general (R-01).
13. **A mission moves on only on the Host's evidence.** The stand-in completed a mission on the driver's word (R-02).
14. **The budget rule for uncertain and re-sent model requests.** Asserted by no experiment (R-05).

Items 2 and 3 are R3 scope in #260 ([#266](https://github.com/kortiene/switchyard/issues/266)–[#268](https://github.com/kortiene/switchyard/issues/268)). R1 could not prove them. They are listed so that an R1 result is not read as adoption.

### 10.7 How the three lists line up

| Condition | Open decisions | Unproven guarantees it bears on | Turned into a requirement by the first review? |
| --- | --- | --- | --- |
| 1. Transport ownership | O15 | 3, 7 | No. The prototype's own e11 case f |
| 2. No test feature | O20 | 4, 8 | No. R-08 supports it by reading |
| 3. Envelope and fingerprint | O19 | 5 | In part: the envelope's integrity (R-10) |
| 4. Save before dispatch; identity | O4, O22 | 12 | **Yes** (R-01) |
| 5. No re-send; no retry; budget rule | O17, O8 | 7, 14 | In part: the budget rule needs a test (R-05) |
| 6. `prepared` stays conservative | O18 | 6 | No |
| 7. Upgrade between attempts | O8 | 5 | No |
| 8. Host anchor on the checkpoint | O3, O5, O25 | 11 | **Yes** (R-01, R-02, R-10) |
| 9. Run-end report is an observation | O24 | 13 | **Yes** (R-02) |
| 10. Cleared environment; confinement | O1 | 2, 3 | **Yes** (R-07) |
| 11. Dependency review | O7, O6 | 8 | No |
| 12. Steering decided | O9 | none | No |
| 13. Trust model decided | O23, O15, O16 | 12, 13 | Raised by R-03 and by the review of this record |
| 14. Release of a blocked mission | O21 | 11, 13 | Raised by the review of this record |

Decisions with no condition, and why: O2 is the #263 decision itself; O10 and O11 are about the contract text and its order of work; O12 bears on guarantee 9; O13 is a name; O14 belongs to #166 and #167. Guarantees with no condition: 1 is gate evidence, not a design rule; 9 is O12; 10 is a property of Switchyard's ledger and filesystem use, outside this record's design.

## 11. Resolution of the eighteen prototype measurements

The first version of this record listed eighteen measurements it was waiting for, P1 to P18. Each is resolved here: the measured result with its experiment, what the first review did to it, and what R1 did not measure. Sources are the prototype's result files for its first revision and the first review's report. Everything measured is SIMULATED on the stand-in, except P14.

| # | Asked for | Result | Source |
| --- | --- | --- | --- |
| P1 | Checkpoint round trip in four states | **Measured for three; confirmed.** Awaiting tool results: a new process read the same file, Rig was on turn 1 with one completion call, issued the same tool call again, then turns 2 and 3 only. Batch partly answered: the first call was replayed, the second applied fresh. Awaiting a model response: the same request was issued again. Format: JSON, two lines, envelope then Rig's bytes. `UNTESTED-R1:` reloading a finished run in a new process; a finished mission starts no driver | e06; x17 case b; e11 cases a to c; `proto:crates/driver/src/checkpoint.rs:1-15` |
| P2 | One-write crash proof | **Measured, and it holds only inside the kill-only fault model.** Driver killed after the Host stored the receipt, and driver killed holding the receipt: one line under the crashed operation ID, the generation-1 receipt field for field, the executor started once (confirmed for `SIGKILL`). Host killed around the write: `uncertain`, blocked, not written again (confirmed). Outside the model: with an older checkpoint and a repeated or missing call ID, 3 writes for 2 calls and 2 for 1 (R-01); with the last ledger record altered or removed, 2 writes under one operation ID (R-04). The counter saw no duplicate in the first case because the duplicate had a new ID. `UNTESTED-R1:` the same on Switchyard's `ExecutionEnv`; power loss | e05, e07, e09; R-01, R-04 |
| P3 | Tool task identity | **Measured, and found unsound.** Inputs: session, request ID, turn, slot, call ID. Turn and slot were read from the serialized call, not a public accessor. A repeated call ID was replaced by a UUID Rig minted; the identity built on it was the same after restart only while the checkpoint that held it was the one loaded (R-01). `UNTESTED-R1:` the derivation this record proposes; two submissions in one session | x17; `proto:crates/common/src/ids.rs:49-67`; `proto:crates/driver/src/main.rs:997-1001`; R-01 |
| P4 | Incompatible checkpoint | **Measured; confirmed for what it covers.** `format: 8`: "Rig refused the run state: resume refused: the run is format 8, this rig reads format 7". Unknown key: "unknown field `added_by_a_later_rig`". Category `incompatible_checkpoint`, no session opened, no model request, no write, file byte-identical, mission blocked with state kept. Not covered, and accepted: an older checkpoint and a sibling copy (R-01, R-02). `UNTESTED-R1:` two real Rig versions | e12; R-01, R-02 |
| P5 | Checkpoint size | **Measured in part.** 3359 to 15328 bytes over seven saves with 1 KiB bodies; about 2,207 bytes a turn; finished run 26,794. 65,536 was not reached; by arithmetic it is passed near the thirtieth model response at that body size. The bound that was measured is enforced by the driver. `UNTESTED-R1:` the size with the raw body set to null; whether dropping it changes a later step | e15 |
| P6 | Checkpoint integrity | **Measured for Rig's line; the envelope fails.** Altered run state and a truncated file: `checkpoint_corrupt`. Missing file: `checkpoint_missing`. An edited envelope (`lastGeneration`, `seq`, `status`, `toolTasks`) was accepted (R-10) | e12; R-10 |
| P7 | Interrupted model call | **Measured, six cases; confirmed.** See the table in section 6.6. Rig issues the same step again; the Host answers from its record, blocks, or re-sends by policy; Rig's usage never counts the interrupted attempt | e11; e14 cases b and e |
| P8 | Retries off | **Measured; confirmed for four retryable failure kinds.** A reply Rig marked retryable: sent once, nobody retried, a forced resume returned the recorded failure. On the test wire only (R-08). `UNTESTED-R1:` an HTTP 5xx; a timeout; a stalled stream | e14 case d |
| P9 | Changed payload under one identity | **Measured for arguments.** `operation_conflict`, one effect, the original line intact. With the Host's payload-hash check removed the suite still passes (R-05). `UNTESTED-R1:` changed scope; changed deadline | e03; R-05 |
| P10 | Stale generation | **Measured; confirmed.** Nine replayed frames rejected by the Host; twelve probes refused by the driver; opening the checkpoint as generation 1 or 2 again refused. The generation fence inside the file is not authenticated: it was edited and accepted (R-10). `UNTESTED-R1:` a stale result sent from the Host to the driver | e08; R-10 |
| P11 | Unknown outcome | **Measured; confirmed.** Effect `uncertain`, mission `needs_attention`, executor not started again; a forced resume answered `execution_uncertain` as an uncertain admission; no model request followed. True writes were 0 and 1 and the ledger cannot tell them apart | e09 |
| P12 | Cancellation in flight | **Measured during a tool operation, five cases; confirmed.** Before the write: `not_applied`, then `cancelled` only after the Host's own quiescence record. After the write: receipt kept, then `cancelled`. Late requests refused `stopping`. A silent driver: `cancellation_timeout`, killed. An early "settled" claim: not believed. Rig's state stayed `ExecutingTools`. A write can land after the stop was accepted, never after quiescence was proven (R-09). `UNTESTED-R1:` a cancel during a model call; the time to a proven stop; a process tree | e10; R-09 |
| P13 | Denied route | **Measured at the stand-in, for the catalog boundary only.** Four forged effect requests outside the catalog or its scope refused; an unadvertised tool never became a call; an extra advertised tool was `catalog_mismatch`; another route was `route_denied`. An in-catalog request that no model response asked for was applied (R-03). `UNTESTED-R1:` with a confined driver | e13; R-03 |
| P14 | Dependencies | **Measured; confirmed.** Lockfile 134 entries, SHA-256 `158fbf3f…987f`. Driver: 113 third-party crates. Host stand-in: 24, no Rig crate. None of tokio, hyper, reqwest, rustls or mio. rustc 1.99.1. Clean debug build 16 to 18 s; release driver 6.58 MB. Feature `test-utils` on. With Rig's `reqwest` and `rustls`: 48 more crates, resolved and not built. What the lockfile does not show is in 6.2 (R-07) | x18; the dependency inventory; R-07 |
| P15 | Executor and transport | **Measured.** A `block_on` on a no-op waker; a transport that sends one protocol frame to the Host and completes without waiting; unary only; no timer. `UNTESTED-R1:` streaming; HTTP over a socket | x18; `proto:crates/driver/src/main.rs:61-63`; `proto:crates/driver/src/gateway.rs:1-12` |
| P16 | Comparison with #96 and D6 | **Recorded, as the first review corrected it.** Rows A1 to F3: 11 pass, 1 passes in the part that applies, 7 pass in part, 6 untested (row D2 among them), none fails in the suite; four failures by execution outside it (section 7). Native gate: stable identity in part; registry at the catalog boundary; protocol correctness and the credential and egress boundary untested as a whole | the prototype's comparison table; R-06 |
| P17 | Rig gaps | **Recorded.** The author listed fourteen. The ones that shape this design: the checkpoint is Rig's format and same-version only; a Rig transport is invisible to the Host; no cancelled state; usage is not a complete count; no real wire exercised; turn and slot not public; minted call IDs; the checkpoint holds content in the clear and only grows. The review adds: no durable call identity, which the author had ranked as having a workaround (R-01); what `rig-core` compiles with every feature off (R-07) | the prototype's gap list; R-01, R-07 |
| P18 | Admission and inspect | **Measured for Known and Absent; confirmed.** Killed before admit: inspect found nothing, the command was sent again with its original identity. Killed after admit: inspect found it, not sent again. One write each. `UNTESTED-R1:` an inspect answer of Unknown | x16; e02; e03 |

## 12. Pending: second prototype review

The prototype's author has produced a second revision (head `8f47e9390f7bfaa56f3abec717acbc01e5d7a6d6`, five commits on `d2b9c7e`, same local branch). Its author reports that it builds the two mechanisms this record proposes in 6.3 items 3 and 4, that it accepts a run end only on the Host's own record, and that thirty experiments pass. **That is its author's claim.** A second independent review of it was running and had not reported when this revision was written.

Nothing outside this section relies on the second revision. No statement of this record is tagged measured or reviewed on its strength. The table lists every statement that waits for the second review, and what will be written in each case.

| # | What waits | Where in this record | If the second revision survives review | If it does not |
| --- | --- | --- | --- | --- |
| 1 | Whether R-01, R-02, R-03 and R-04 are closed | 6.3 items 3 and 4; 6.4; guarantees 11, 12 and 13 | The `UNTESTED-R1:` tags on custody, identity and the run-end rule are replaced by the reviewed results, on the stand-in and SIMULATED. Guarantees 11 to 13 move from "unproven" to "shown on a stand-in, unproven on Switchyard" | The tags stay. Each finding the review still reproduces is named beside the rule it defeats |
| 2 | New experiments and new totals | "How to read"; section 11; appendix | A second line of totals for the second revision is added, as the review reproduces them. "18 experiments, 728 checks" stays as the count of the first revision | No change |
| 3 | Whether section 10 can return from "revise" to "continue, with conditions" | 10.2, 10.4 | It can, if the review confirms all of results 1 to 6 of 10.4 and the trust decision of result 7 is taken. The reassessment is then redone from the reviewed evidence, not assumed | It stays "revise", or becomes "stop" under row 9 |
| 4 | Whether "Rig emits calls in the order of the model's answer" is accepted as measured, including two calls of one turn with the same tool and arguments | 6.3 item 4; condition 4; O22; assumption 7 | Condition 4 reads "shown on 0.47.2; the test is rerun on every Rig version". Assumption 7 is removed. If the identical-calls case was not run, that part stays an assumption | Assumption 7 and the premise of guarantee 12 stay unproven; O22 leans to Option B |
| 5 | The costs the author names: a blocked mission with no release command; a lost ledger tail that blocks; one round trip per save; a refused completion that blocks where row C1 says "phase unchanged" | 6.3 item 3 (cost and release); 6.4; section 7; O21, O24 | Each becomes a measured cost in the section named, and O21 and O24 are decided with that evidence in view | They stay proposals with no measured cost |
| 6 | Whether the Host checks of the second revision work only by comparing a request with a model answer the Host recorded | 6.2 (trust models); O15, O16, O23 | If the review confirms that, 6.2 says so: the reviewed fixes are evidence for trust model 2 on the gateway only, and the byte route under trust model 1 remains unmeasured | 6.2 is unchanged |
| 7 | The disputed part of R-07: whether the loopback listener and the browser launcher are linked into the driver binary, or only compiled into the dependency | 6.2; criterion 6; section 8 | If the review confirms the author's measurement, the text reads "compiled into `rig-core`, absent from this driver build because the linker removed it, which is not a rule" | The text stays "compiled in; whether it is linked is unresolved" |
| 8 | The conformance tally after the second revision, in particular row D2 with two effect slots in one tool task | Section 7; guarantee 1; P16 | The tally is updated from the reviewed table only | 11, 1, 7, 6 and 0 stays |
| 9 | Whether a duplicate write can still be reached by execution | Section 10; O2 | Not reached: row 3 applies | Reached: section 10 becomes "stop Option C" under the first item of 10.4, and the proposed answer to O2 becomes Option B |

## Appendix: evidence

Gathered for this record. All commands were run on 2026-12-22 on an aarch64 Ubuntu 24.04 host. None called a model provider. None used a credential. No `cargo`, `rustc` or `rustfmt` command was run inside a clone of another project. The review of this record recomputed every number in this table.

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

The prototype's evidence, as read for this record. It is the work of #261, not of this record, and nothing in it was re-run here.

| Item | Value |
| --- | --- |
| Source, first revision | `experiments/rig-r1/` at commit `d2b9c7e4bdf0631da3326d81123eb8157e2e8c0c`, seven commits on `3f08516`, local branch `experiment/rig-r1-prototype`, read with `git show`. Every `proto:` citation is at this commit |
| Pins | `rig-agent = "=0.47.2"` and `rig-core = "=0.47.2"`, both with default features off; `rig-core` with `test-utils` |
| Result files, first revision | The results, comparison, dependency and gap documents, and four run directories each with `results.json` and one `report.json` per experiment. They are kept with the #261 evidence of 2026-12-22, outside this repository, on the host named above |
| Runs | Three from a clean build at commit `88bafc9`, which differs from `d2b9c7e` in `README.md` only, and one at `d2b9c7e` |
| Counts recomputed for this record from the four `results.json` files | 18 experiments, all `PASS`; 728 checks, 0 failed; the same status, the same counts and the same check names in all four runs |
| Faults planted by the prototype's author | Ten, each in a scratch copy, each run against chosen experiments; each made at least one of them fail. Not re-run here. The review planted 19 others; five in relied-on checks passed the whole suite (R-05) |

The independent reviews.

| Item | Value |
| --- | --- |
| First review of the prototype | Of commit `d2b9c7e`, 2026-12-22, by a reviewer who wrote none of it. Verdict on the prototype source: changes required. Every number reproduced from three clean copies. Nineteen findings, R-01 to R-19: one high, six medium, the rest low or nit. R-01 to R-05 by execution; R-06 and R-07 by reading, with parts by execution. One script reproduces R-01 to R-04 against unmodified binaries. Its report is kept with the #261 evidence, outside this repository |
| Review of this record | Of commit `7a74e0f`, 2026-12-22. Verdict: changes required. 163 citations checked, none missing, none out of range, none on a wrong line; nine say more than the cited lines carry, each corrected here. The record's own measured numbers recomputed. The two commits found to add one file and nothing else |
| Second review of the prototype | Of the second revision, head `8f47e93`. Running, no report, when this revision was written. Section 12 |
