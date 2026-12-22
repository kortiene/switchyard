# S3-B4: Rust-owned confined Pi sessions

Scope: #97 and #94, following #143–#146. `ConfinedPiSession` is a non-default,
credential-free Rust API behind `pi-contract` plus `linux-execution`. It uses
the fixed source-built conformance entry point. FakeRuntime remains the
product default. [S3-B5](s3-pi-host-dispatch.md) adds an explicit Host-owned
composition. [S3-B6](s3-model-egress.md) adds optional model-endpoint egress;
unset, this session still denies the network. Provider credentials and full S3
acceptance remain separate.

## Ownership and storage

The caller supplies trusted installation paths and an existing private root
outside all workspaces. Rust walks root components without following symlinks,
requires owner-only directories, and derives the session directory from the
mission/attempt/session identity. Its flock, current lifecycle record and
recovery evidence live outside the bridge-writable `state/` directory.

Control files are opened without following links, must be owned regular files
with exactly one link, and are replaced by fsync + rename + directory fsync.
Before recovery touches bridge data, the previous cgroup must be proven empty.
State entries are inspected without following links; symlinks, hardlinks,
special files and missing original storage block reopening. Evidence and
uncertain storage are retained. The API never deletes or invents a Pi database
to make recovery succeed. The requirement to retain an existing database is
persisted across repeated crashes, including a crash during preparation of a
replacement generation.

Generation must strictly increase on reopen. The stored mission, attempt,
session, runtime/policy identity and cgroup identity must match. A stale or
foreign binding is refused before a protocol call or effect callback. The
session lock is retained even after stop until the object is dropped.
Trusted installation and control-root ancestors must not be changed by another
same-UID host process; the confined bridge cannot reach them. This does not
claim protection against a compromised Host or root administrator.

## Launch and recovery ordering

1. Validate the pinned Node/Bubblewrap runtime and trusted installation files.
2. Reconcile any previous generation: validate its cgroup device, inode and
   boot identity; kill it and require `populated 0`; retain the proof.
3. Reconcile [allocation/retirement journals](s3-bridge-cgroup-retention.md),
   preserving the current leaf. Inspect the original state, journal allocation
   before creating a fresh limited cgroup, and durably record prepared intent.
   Retire proven obsolete leaves only after that durable handoff, before launch.
4. Spawn the trusted launcher on a supervisor thread owned by the session. The
   launcher waits on an unbuffered GO barrier. Record its PID/start identity,
   move the unreaped child into the cgroup, and persist released intent before
   sending GO. That supervisor stays parked until `stop` has reaped the child,
   so `open` may be called from a thread that ends before the session does.
5. The launcher verifies membership and execs the fixed sandbox command. It
   never migrates itself, verifies the expected Host PID even under a subreaper,
   and requests SIGKILL on owner death. A missing GO or
   missing membership cannot execute the sandbox.
6. Rust negotiates the original protocol and requires an inert `runtime.open`.
   It does not resume pending tools as a side effect of recovery.

Linux delivers `PR_SET_PDEATHSIG` when the thread that created the child exits.
Bubblewrap `--die-with-parent` is the same `prctl` in the sandbox parent. The
session supervisor is that thread, so the bridge follows the session rather
than whichever thread happened to call `open`.

Only the Host can migrate the launcher. After Host death, an unplaced child
cannot enter a leaf after an empty-cgroup proof; a placed child and descendants
are covered by cgroup termination. A crash after release intent but before Pi
creates storage may conservatively block recovery on missing storage. A proven
`stopped` record that never reached `opened` (`requiresExisting` still false)
accepted no command. When `state/` is empty, the next open may create storage
and may replace the recorded runtime configuration; the replaced configuration
is kept in `recovered-<generation>.json`. Files already in `state/`, including
a database created before a failed `runtime.open`, still refuse a different
configuration. An opened session keeps both the original database and the
original configuration. An unproven stop stays on the conservative path. No
power-loss, reboot recovery or cross-host failover claim is made.

## Confinement and limits

The reviewed B1 seccomp constructor and startup guard are shared from
`runtime/pi-source/confinement/`. The bridge has a fixed read-only Node/runtime
closure, private writable state, and bounded temporary storage. Workspace,
mission database, host control directory, credentials and sockets are absent.
Networking stays denied unless the host sets one model endpoint
([S3-B6](s3-model-egress.md)). Subprocess creation remains denied; Node threads are allowed.
The guard rejects a missing/invalid native policy before Pi opens storage.
The runtime tree is no longer resolved from `CARGO_MANIFEST_DIR`. The host
passes `ConfinedPiConfig.runtime`; see [the relocatable install](s3-pi-runtime-install.md).

The bridge gets its own cgroup: 256 MiB memory, no swap, 64 tasks and
`cpu.max = 50000 100000`. Existing workspace execution limits are unchanged.
The launch rlimits keep a 10-second per-process CPU limit, 16 MiB per-file limit and
128 descriptors. The 10-second CPU limit predates the frozen `bridgeCpuSeconds` budget (120s) and currently overrides it for a CPU-busy bridge; see `docs/rust-first/README.md`. Node's heap cap is 128 MiB and temp space is 8 MiB.
A Rust watchdog kills the recorded cgroup after 60 seconds of wall time.
This deliberately bounded credential-free session is not a long-running
production agent budget. Requests retain the existing protocol timeout,
frame limits, bounded diagnostics and typed effect outcomes.

`stop()` reaps the direct child, drops the model proxy (persisting the final
`modelEgress` counts), runs `cgroup::rekill_and_prove` on the recorded leaf,
requires empty membership, and writes termination evidence to `current.json`.
A later `stop()` calls `reprove()`, which runs a fresh `rekill_and_prove` and
rewrites `phase` and `termination` in `current.json`. A stored `proven` flag is
never reused, and `uncertain` counts as unproven. `Drop` calls `stop()`. A
later proof that cannot see the leaf can therefore replace an earlier `stopped`
record with `uncertain`, which leaves recovery blocking. Pi abort settlement is distinct from this bridge proof, and
neither proves workspace effect success or mission completion. No lifecycle
method is accepted from the public call facade.

[Bounded cgroup retention](s3-bridge-cgroup-retention.md) (#151) now collects
obsolete recorded leaves after a durable handoff. One current leaf remains
per session, with at most one replacement during normal handoff. A missing
current leaf still blocks; only an obsolete leaf's durable deletion
authorization can justify its later absence. Recovery/audit evidence is kept.

## Validation and handoff

The required `execution-confinement` job builds `switchyard-bridge-launcher`
and exercises the API against real source-built Pi. It retains
`bridge-storage.log`, `bridge-lifecycle.log` and lifecycle JSON evidence.
Missing platform/cgroup/namespace prerequisites fail; there is no fallback.

Coverage includes storage-link attacks and exclusive locking; original receipt
replay; stale generations; enforced cgroup settings; Host SIGKILL; a hung abort
followed by inert recovery; missing original storage/replaced cgroup refusal;
a proven stop before `runtime.open` followed by a successful reopen; refusal
of a runtime swap when `state/` is not empty; an opened-then-stopped session
that still requires its original database; `open` on a thread that exits
before the next call; no launch without GO and membership; and the real wall
deadline. Existing B1
negative boundary, B2 write, B3 process and S2 contract cases remain required.
This does not claim exhaustive fault injection at every startup instruction.

[S3-B5](s3-pi-host-dispatch.md) connects this API to Host dispatch.
[S3-B6](s3-model-egress.md) is the optional model endpoint; unset, networking
stays denied. Provider credentials stay disabled. Bounded composed S3
acceptance is recorded in [the acceptance record](s3-composed-acceptance.md)
and does not enable the product. Preserve FakeRuntime defaults and the
Rust-native runtime target. Do not close #97 from B4 alone.
