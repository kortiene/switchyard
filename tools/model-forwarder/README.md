# Operator model forwarder (D1(b))

This process is not Switchyard. The confined bridge speaks plain HTTP. The
host splices that socket to `127.0.0.1:<port>`. This forwarder listens
there, adds the provider credential, and opens TLS to one operator-pinned
address. Switchyard never holds the key. FakeRuntime stays the Switchyard
default.

Stopping this process is not part of Switchyard cancel. Cancel drops the
bridge proxy and does not resolve DNS or read the credential file.

Honesty label for these logs: **egress pinned by an operator forwarder, not
by Switchyard**. They are not #102 or #166 broker evidence.

## Dedicated uid

Run the forwarder as its own user, not as the Switchyard host user and not
as root. The key file must be mode `0600` and owned by that uid. The
forwarder reads it once at start through `O_NOFOLLOW` and refuses any other
mode, owner, or a symlink. `--host-uid` is the Switchyard host uid and must
differ from the forwarder's uid.

```sh
sudo useradd --system --create-home --shell /usr/sbin/nologin model-forwarder
sudo install -d -o model-forwarder -g model-forwarder -m 0700 /var/lib/model-forwarder
sudo install -o model-forwarder -g model-forwarder -m 0600 /path/to/key /var/lib/model-forwarder/key
```

The key file is opened with `O_NOFOLLOW` and `O_NONBLOCK`, then checked
with `fstat`. It is not a command argument, not an environment variable,
and it is never logged or written anywhere else.

## Operator steps

1. Pick the provider host. The forwarder sends the key to one of two hosts,
   and `--upstream-host` has no default:

   | `--upstream-host` | Upstream path |
   | --- | --- |
   | `api.x.ai` | `/v1/chat/completions` |
   | `opencode.ai` | `/inference/go/openai/v1/chat/completions` |

   `opencode.ai` is the OpenCode Go subscription, not pay-as-you-go credits.
   For that host the forwarder also sends its own `User-Agent` and an
   `x-opencode-session` derived from the mission id, as Go requires. Keep
   "Use balance" off, so that Go refuses requests past its limits instead of
   billing them.

   The key file must hold a key for that provider. Resolve that host once,
   with your own tool. Record the tool, the time, and the full answer. The forwarder does no DNS.
2. Choose one global address from that answer (`ipaddress` `is_global`).
   Private, loopback, and other non-global addresses are refused.
3. Confirm the receipt below, then start the forwarder under the dedicated
   uid. Pass the mission id. One process holds an exclusive lock on that
   mission's `--log`. A reserve row is fsynced before each dial, so a
   restart keeps the 40-request count, including after an upstream IP
   change. The drill is its own mission id and its own log. Both still
   count toward the operator's $10 ceiling.
4. Point the confined host at `--model-endpoint http://127.0.0.1:<port>/v1`,
   with no key in the URL. Switchyard refuses any other path; the client adds
   `/chat/completions`.

`--path` is required and has no default. The example path is
`/v1/chat/completions`, which is what #227's pi-ai openai-completions
client sends (`stream: true`, response read as SSE). It is the path the client
asks for. The upstream path comes from the table above, and the log header
records both, with the upstream host as `sni`. A mission log refuses a restart
with the other host.

pi-ai sends `Host: 127.0.0.1` and `Authorization: Bearer unused`, then
half-closes its write side. `maxRetries` is 0, so one call is one
connection. This forwarder replaces those headers with the upstream host and
`Authorization: Bearer <key>`, and it keeps writing the upstream response
after the half-close.

Upstream bytes are not close-delimited. A `Content-Length` from upstream is
preserved. A close-delimited upstream body is re-framed as chunked. An
upstream cut does not get a terminating `0` chunk, so the client can tell a
truncated stream from a finished one. There is no SSE heartbeat.

A chunked upstream body is forwarded as it is read, including part of a
chunk whose payload has not all arrived. A chunk whose declared size would
take the response past 1 MiB is cut at its size line, before any of its
payload is forwarded, and logged `response_cap`. A chunk-size line longer
than 4 KiB, or a trailer section longer than 64 KiB, is logged
`upstream_error`.

```sh
sudo -u model-forwarder python3 tools/model-forwarder/forwarder.py \
  --listen 127.0.0.1:8000 \
  --path /v1/chat/completions \
  --model grok-4.7 \
  --key-file /var/lib/model-forwarder/key \
  --host-uid "$(id -u <switchyard-host-user>)" \
  --upstream-host <api.x.ai or opencode.ai> \
  --upstream-ip <global-ipv4-from-the-operator-lookup> \
  --lookup-record "<tool, time, answer>" \
  --mission-id <mission-id> \
  --log /var/lib/model-forwarder/mission.log
```

The forwarder listens only on `127.0.0.1`. `--upstream-ip` is one global
IPv4 address: not a name, not IPv6, not multicast, and not `192.88.99.0/24`.
It connects with `socket.create_connection((ip, 443))`, SNI `--upstream-host`, and
the system trust store (`CERT_REQUIRED`, hostname checked). The connect and
handshake timeout is 10 seconds. Each upstream read has its own 300 second
idle timeout, started again when a read returns data. A redirect or an
upstream `1xx` is a local 502. The client socket uses TCP keepalive (idle
5 s, interval 5 s, 2 probes). A half-close is not a disconnect. Linux does
probe in `CLOSE_WAIT`. A later full close sends no packet, and how soon that
dead peer is noticed is bounded by the closed peer's `tcp_fin_timeout`,
about 64 s. When upstream is silent, the forwarder closes it within about
64 s of the client close. A sub-second close requires TCP reset-on-cancel in
the host splice, a deferred follow-up after #229, and is not claimed here. Only `Content-Type`,
`Accept`, and, for `api.x.ai`, `User-Agent` are copied from the
client; `Host` and `Authorization` are replaced. Caps are 256 KiB per
request (413), 1 MiB per response (502 or a cut logged `response_cap`), and
40 reserve rows per mission log (429, no dial).

`request_sha256` and `response_sha256` are the sha256 of the de-framed
request and response body bytes. Chunk framing is not part of the hash, so
the same payload has the same hash whether upstream used `Content-Length`
or chunked encoding. Headers are not hashed, and the key is never hashed.

`response_bytes` and `response_sha256` cover the payload bytes the client
socket accepted, not what the client application read. If a client write
fails after the response head, the exchange is logged with the upstream
status, outcome `upstream_error`, and the bytes accepted before the failure.
No second response follows a head that has been written.

## Receipt

sha256 of `forwarder.py` at this revision:

```
e9bac26579b7696f8c93aeb15f38efe40201dc0ade4b9c6c6e22486e7e3a2425
```

Confirm it on the host before the run:

```sh
sha256sum tools/model-forwarder/forwarder.py
```

The GA host's `python3 --version` is recorded at preflight (#223). The CI
job `model-forwarder` runs the image `python3` on `ubuntu-24.04`.

## Tests

```sh
python3 -m unittest discover tools/model-forwarder
```

Tests use a local TLS stub and a throwaway CA generated by `openssl`. They
do not contact a provider. There is no `--ca-file` and no `--insecure` flag.
The dogfood run uses the system trust store.
