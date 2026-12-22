# S3-B6: model-endpoint-only egress

Refs #153, #97, #94. This is a non-default confinement policy for the
credential-free Pi bridge. FakeRuntime remains the product and CLI default.
The confined Pi runtime is selected only by the explicit `--runtime confined-pi`
opt-in. Provider credentials, live model calls, #151 cgroup-leaf
cleanup, and composed S3 acceptance stay out of scope.

## Boundary

`ConfinedPiConfig.model_endpoint` is optional host configuration. Unset keeps
the S3-B1 policy: an empty network namespace and a seccomp filter that denies
socket, connect, bind, and the rest of the network calls. That path is what
the existing B1 and Host-dispatch negative tests still run.

When the host sets one endpoint, Rust parses it before launch:

- The value is a single credential-free `http` URL with no userinfo, query,
  or fragment. `https` is rejected before DNS or proxy creation: this slice
  has no TLS-over-Unix client to send SNI and verify certificates. It never
  silently downgrades HTTPS to plaintext. A reviewed TLS client and its
  hostname/certificate tests are required before HTTPS endpoints can be admitted.
- The host resolves it once, outside the bridge, and keeps exactly one address.
- Link-local and cloud-metadata destinations are rejected, including IPv4-mapped
  forms such as `::ffff:169.254.169.254`. Loopback is allowed only as that
  explicit operator address, which is how a local stub stands in for a model
  without live credentials.
- A name that does not resolve to one address is rejected. The pin is not
  refreshed per request.

The bridge does not receive the URL in its environment. It receives a read-only
directory containing one Unix socket, and `SWITCHYARD_BRIDGE_EGRESS=model-socket`.
The host binds that socket in a private `/tmp/sy-<id>` directory. A session
path includes a content hash and does not fit in `sockaddr_un`. The sandbox
path stays `/model-proxy/endpoint.sock`. A hard-killed host can leave those
directories behind. Recovery may remove a `/tmp` directory whose name matches
`sy-` plus 32 hexadecimal characters; it contains only the proxy socket.

The native constructor treats any other value as fatal. Unset still installs
the full socket deny. The filter then allows only `AF_UNIX` `SOCK_STREAM`
`socket` and `connect`. `sendto`, `sendmsg`, `recvfrom`, and `recvmsg` stay
denied, so glibc `send`/`recv` can return `EPERM`; Node `write`/`read` is the
client this filter is built for. `AF_INET`, `AF_INET6`, datagram sockets,
`bind`, `listen`, and `socketpair` stay denied, as do fork and exec. The network
namespace stays empty, so abstract Unix sockets and IP routes cannot reach the
host. The mount namespace contains the proxy socket and no host sockets.

A host thread accepts that socket and splices each connection to the pinned
address. It does not parse HTTP, follow redirects, speak TLS, or dial a host
named in the request. Reads and writes on the splice time out. A finished
splice drops its host sockets before it returns its concurrency permit, and
the accept thread joins that worker. Only in-flight splices stay registered.
Closing the session shuts both remaining ends down and joins those threads,
which run in the host rather than in the bridge cgroup.

Each read or write on a splice has a 300-second timeout, and at most 8 splices
run at once. The splice counts a connection only after the pinned dial
succeeds, and refuses connections past its allowance. A mission open is granted
the frozen per-mission cap (`maxModelRequests`, 40 by default) minus every
connection earlier generations recorded, saturating at 0. It is granted 0 when
the attempt froze no cap, when an earlier count is unknown, after an earlier
refusal at the mission cap, and when the open sends no work (a stop or release,
or a mission in `needs_attention` or a terminal phase). A conformance open with
no mission ledger keeps 40 connections per generation. When the splice refuses a
connection past a work-bearing mission allowance, the host records
`detect_uncertainty` with reason `runtime_budget_exhausted` and does not admit
`request_verification`.

An accept error,
including a full descriptor table, retries until the proxy stops.

An environment allowlist or an in-process HTTP wrapper is not this boundary.
Repository files, `case.json`, and protocol frames are not read as endpoint
configuration. `open_confined_pi` only forwards the `ConfinedPiConfig` the
caller already built.

## Evidence

`scripts/bridge-confinement-verify.sh` compiles the same `lockdown.c` and runs
two native binaries: full denial with the variable unset, refusal of any other
value, and `model-socket` allowing a Unix stream socket while IP, bind, and
fork stay denied. The `bridge_egress` test opens a real `ConfinedPiSession`
against a local TCP stub. Inside the bridge it records denial of host TCP, the
unmounted host Unix socket, a loopback listener, metadata and public addresses,
direct TCP to the stub and to a second local port, and DNS lookup. One HTTP
exchange through `/model-proxy/endpoint.sock` returns the stub's token. The
request names the metadata URL; the stub receives those bytes and the second
local listener receives none. The session record stores the operator URL and
the pinned address.

Rust unit tests additionally cover deterministic resolver failure, empty and
ambiguous DNS answers, metadata returned by DNS, DNS names with an IPv6 pin,
rejection of unsupported HTTPS before resolution, bounded retention across 64
sequential exchanges, and all eight hung splices being stopped when the proxy
is saturated. Resolver tests use injected answers rather than assuming public
DNS will refuse `.invalid` names.

These are fixture and local-stub results. They are not a live provider call.
The required `execution-confinement` job runs this with the existing B1–B5
suites. A green job is evidence for that revision, not full S3 acceptance.
