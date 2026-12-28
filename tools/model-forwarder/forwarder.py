#!/usr/bin/env python3
"""Operator-run D1(b) model forwarder.

Plain HTTP on 127.0.0.1 only. TLS goes to one operator-supplied global IP.
Switchyard never sees the provider key. Logs use the label
"egress pinned by an operator forwarder, not by Switchyard".

The pi-ai client half-closes its write side after the request body. This
process keeps reading the upstream response and writing it back. Upstream
bodies are not close-delimited toward the client: Content-Length is kept
when upstream sends it, and a close-delimited upstream body is re-framed
as chunked. A cut does not get a terminating 0-chunk. There is no SSE
heartbeat.
"""

from __future__ import annotations

import argparse
import errno
import fcntl
import hashlib
import ipaddress
import json
import os
import select
import signal
import socket
import ssl
import stat
import sys
import threading
import time
from dataclasses import dataclass, field
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LABEL = "egress pinned by an operator forwarder, not by Switchyard"
MAX_REQUEST_BYTES = 256 * 1024
MAX_RESPONSE_BYTES = 1024 * 1024
# Chunked upstream bodies: the longest chunk-size line (with extensions),
# and the longest trailer section after the 0 chunk.
CHUNK_LINE_MAX = 4096
CHUNK_TRAILER_MAX = 64 * 1024
_HEX_DIGITS = frozenset(b"0123456789abcdefABCDEF")
MAX_REQUESTS = 40
CONNECT_TIMEOUT_S = 10
# Idle time between upstream reads. Each read that returns data starts it again.
UPSTREAM_TIMEOUT_S = 300
# Client keepalive. A pi-ai half-close leaves the socket in CLOSE_WAIT, and a
# later full close sends no packet. Linux does probe in CLOSE_WAIT. How soon
# a dead peer is noticed is bounded by that peer's tcp_fin_timeout, about 64 s
# (measured 63.9 s). When upstream is silent, the forwarder closes it within
# about 64 s of the client close. A sub-second close requires TCP reset-on-cancel
# in the host splice, a deferred follow-up after #229, and is not claimed here.
KEEPALIVE_IDLE = 5
KEEPALIVE_INTVL = 5
KEEPALIVE_CNT = 2
# The only hosts the key may be sent to, each with its chat completions path.
# The client always asks for `--path`; the upstream path comes from this table.
UPSTREAM_PATHS = {
    "api.x.ai": "/v1/chat/completions",
    # The Go subscription. Pay-as-you-go credits use a different path.
    "opencode.ai": "/inference/go/openai/v1/chat/completions",
}
# OpenCode Go asks a client to name itself and to send a stable session id.
OPENCODE_USER_AGENT = "switchyard-model-forwarder/1.0"
MAX_KEY_BYTES = 4096
MAX_LOG_BYTES = 8 * 1024 * 1024

RESERVED_OUTCOMES = frozenset(
    {"ok", "redirect_refused", "response_cap", "upstream_error", "502"}
)
LOCAL_OUTCOMES = frozenset({"429", "413", "411", "400", "404", "405"})
OUTCOMES = RESERVED_OUTCOMES | LOCAL_OUTCOMES

# Client headers that may be copied upstream. Host and Authorization are
# replaced, not copied. Anything else, including proxy and API-key headers,
# is dropped.
ALLOWED_REQUEST_HEADERS = frozenset({"content-type", "accept", "user-agent"})

EXCHANGE_REQUIRED = (
    "kind",
    "seq",
    "start",
    "elapsed_ms",
    "method",
    "path",
    "status",
    "outcome",
    "request_bytes",
    "response_bytes",
    "request_sha256",
    "response_sha256",
    "upstream_ip",
    "cert_sha256",
)


class StartupError(Exception):
    """Refusing to start. The message never contains the key."""


class _BadHeader(Exception):
    pass


class _UpstreamCut(Exception):
    """Upstream ended without a clean close_notify, or the read failed."""


class _ClientGone(Exception):
    """The client disconnected while upstream was still open."""


class _ClientWriteFailed(Exception):
    """A client write failed. `accepted` bytes of it reached the client socket."""

    def __init__(self, accepted: int) -> None:
        super().__init__(accepted)
        self.accepted = accepted


@dataclass
class Settings:
    listen_host: str
    listen_port: int
    path: str
    model: str
    key: bytes = field(repr=False)
    host_uid: int
    upstream_ip: str
    lookup_record: str
    mission_id: str
    # Upstream host: the TLS name, the certificate check, and the Host header.
    sni: str = "api.x.ai"

    def __repr__(self) -> str:
        return "Settings(key=<redacted>)"


def utc_millis() -> str:
    now = datetime.now(timezone.utc)
    return now.strftime("%Y-%m-%dT%H:%M:%S.") + f"{now.microsecond // 1000:03d}Z"


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def forwarder_sha256() -> str:
    digest = hashlib.sha256()
    with open(os.path.abspath(__file__), "rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def require_global_ip(ip: str) -> str:
    """Accept one global IPv4 literal. Never resolves a name."""
    try:
        addr = ipaddress.ip_address(ip)
    except ValueError:
        raise StartupError("refusing to start: upstream-ip must be an IP address") from None
    if not isinstance(addr, ipaddress.IPv4Address):
        raise StartupError("refusing to start: upstream-ip must be an IPv4 address")
    if (
        addr.is_multicast
        or not addr.is_global
        or addr in ipaddress.ip_network("192.88.99.0/24")
    ):
        raise StartupError("refusing to start: upstream-ip is not a global address")
    return str(addr)


def assert_process_identity(host_uid: int, euid: int) -> None:
    if euid == 0:
        raise StartupError("refusing to start as uid 0")
    if host_uid < 0:
        raise StartupError("refusing to start: host uid is invalid")
    if euid == host_uid:
        raise StartupError("refusing to start as the host uid")


def parse_listen(value: str) -> tuple[str, int]:
    prefix = "127.0.0.1:"
    if not value.startswith(prefix):
        raise StartupError("refusing to start: listen address must be 127.0.0.1:<port>")
    port_text = value[len(prefix) :]
    if not port_text.isdigit():
        raise StartupError("refusing to start: listen address must be 127.0.0.1:<port>")
    port = int(port_text)
    if not 1 <= port <= 65535:
        raise StartupError("refusing to start: listen port is out of range")
    return "127.0.0.1", port


def validate_path(path: str) -> str:
    if not path.startswith("/") or path.startswith("//"):
        raise StartupError("refusing to start: path must be one absolute path")
    if len(path) > 512 or any(ch in path for ch in " ?#\\\r\n\t"):
        raise StartupError("refusing to start: path must be one absolute path")
    return path


def validate_model(model: str) -> str:
    if not model or any(ch in model for ch in " \r\n\t"):
        raise StartupError("refusing to start: model is empty")
    return model


def validate_mission_id(mission_id: str) -> str:
    if not isinstance(mission_id, str) or not mission_id or len(mission_id) > 200:
        raise StartupError("refusing to start: mission id is empty")
    if any(ch in mission_id for ch in " \r\n\t"):
        raise StartupError("refusing to start: mission id is empty")
    return mission_id


def _open_nofollow(path: str, flags: int, mode: int | None = None) -> int:
    if not hasattr(os, "O_NOFOLLOW"):
        raise StartupError("refusing to start: O_NOFOLLOW is not available")
    open_flags = flags | os.O_NOFOLLOW
    try:
        if mode is None:
            return os.open(path, open_flags)
        return os.open(path, open_flags, mode)
    except OSError as exc:
        if exc.errno == errno.ELOOP:
            raise StartupError("symlink") from None
        if exc.errno == errno.EEXIST:
            raise FileExistsError(path) from None
        raise StartupError("open") from None


def read_key_file(path: str, euid: int | None = None) -> bytes:
    """Read the key once. Refuse unless it is a 0600 regular file we own."""
    if euid is None:
        euid = os.geteuid()
    try:
        fd = _open_nofollow(path, os.O_RDONLY | os.O_NONBLOCK)
    except StartupError as exc:
        if str(exc) == "symlink":
            raise StartupError("refusing to start: key file is a symlink") from None
        raise StartupError("refusing to start: key file cannot be opened") from None
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode):
            raise StartupError("refusing to start: key file is not a regular file")
        if stat.S_IMODE(info.st_mode) != 0o600:
            raise StartupError("refusing to start: key file mode is not 0600")
        if info.st_uid != euid:
            raise StartupError("refusing to start: key file owner is not the forwarder uid")
        data = os.read(fd, MAX_KEY_BYTES + 1)
    finally:
        os.close(fd)
    if data.endswith(b"\r\n"):
        data = data[:-2]
    elif data.endswith(b"\n"):
        data = data[:-1]
    if not data:
        raise StartupError("refusing to start: key file is empty")
    if len(data) > MAX_KEY_BYTES:
        raise StartupError("refusing to start: key file is too large")
    if any(byte in data for byte in (b"\n", b"\r", b"\x00")):
        raise StartupError("refusing to start: key file has a forbidden character")
    try:
        data.decode("ascii")
    except UnicodeDecodeError:
        raise StartupError("refusing to start: key file is not ascii") from None
    return data


def _hex64(value: object) -> bool:
    return isinstance(value, str) and len(value) == 64 and all(
        ch in "0123456789abcdef" for ch in value
    )


def _seq_ok(value: object) -> bool:
    return isinstance(value, int) and not isinstance(value, bool) and value >= 1


def _validate_loaded_log(records: list[dict], settings: Settings) -> tuple[int, int, bool]:
    """Return reserved count, next seq, and whether the pinned IP changed."""
    headers = [row for row in records if row.get("kind") == "header"]
    if len(headers) != 1 or records[0] is not headers[0]:
        raise StartupError("refusing to start: log is malformed")
    header = headers[0]
    if header.get("label") != LABEL or header.get("sni") != settings.sni:
        raise StartupError("refusing to start: log does not match this mission")
    if header.get("path") != settings.path or header.get("model") != settings.model:
        raise StartupError("refusing to start: log does not match this mission")
    if header.get("mission_id") != settings.mission_id:
        raise StartupError("refusing to start: mission id does not match the log")
    if not isinstance(header.get("upstream_ip"), str) or not _hex64(header.get("forwarder_sha256")):
        raise StartupError("refusing to start: log is malformed")
    reserved = 0
    seqs: list[int] = []
    reserve_seqs: list[int] = []
    for row in records[1:]:
        kind = row.get("kind")
        if kind == "reserve":
            if not _seq_ok(row.get("seq")) or not isinstance(row.get("start"), str):
                raise StartupError("refusing to start: log is malformed")
            if not isinstance(row.get("upstream_ip"), str):
                raise StartupError("refusing to start: log is malformed")
            reserve_seqs.append(row["seq"])
            seqs.append(row["seq"])
            reserved += 1
            continue
        if kind == "restart":
            if row.get("mission_id") != settings.mission_id:
                raise StartupError("refusing to start: mission id does not match the log")
            if not isinstance(row.get("upstream_ip"), str) or not isinstance(row.get("start"), str):
                raise StartupError("refusing to start: log is malformed")
            if not isinstance(row.get("lookup_record"), str) or not _hex64(row.get("forwarder_sha256")):
                raise StartupError("refusing to start: log is malformed")
            continue
        if kind != "exchange":
            raise StartupError("refusing to start: log is malformed")
        if any(key not in row for key in EXCHANGE_REQUIRED):
            raise StartupError("refusing to start: log is malformed")
        if not _seq_ok(row["seq"]) or row["outcome"] not in OUTCOMES:
            raise StartupError("refusing to start: log is malformed")
        if not _hex64(row["request_sha256"]) or not _hex64(row["response_sha256"]):
            raise StartupError("refusing to start: log is malformed")
        cert = row["cert_sha256"]
        if cert is not None and not _hex64(cert):
            raise StartupError("refusing to start: log is malformed")
        for key in ("status", "elapsed_ms", "request_bytes", "response_bytes"):
            number = row[key]
            if not isinstance(number, int) or isinstance(number, bool) or number < 0:
                raise StartupError("refusing to start: log is malformed")
        if not isinstance(row["start"], str) or not isinstance(row["method"], str):
            raise StartupError("refusing to start: log is malformed")
        seqs.append(row["seq"])
    if len(reserve_seqs) != len(set(reserve_seqs)):
        raise StartupError("refusing to start: log is malformed")
    next_seq = (max(seqs) + 1) if seqs else 1
    ip_changed = header.get("upstream_ip") != settings.upstream_ip
    return reserved, next_seq, ip_changed


class MissionLog:
    def __init__(self, fd: int, reserved: int, next_seq: int) -> None:
        self._fd = fd
        self.reserved = reserved
        self.next_seq = next_seq
        self._lock = threading.Lock()

    def close(self) -> None:
        fd = self._fd
        self._fd = -1
        if fd >= 0:
            os.close(fd)

    def _write_unlocked(self, record: dict) -> None:
        line = json.dumps(record, separators=(",", ":"), ensure_ascii=True).encode("ascii")
        line += b"\n"
        os.write(self._fd, line)
        os.fsync(self._fd)

    def claim(self, upstream: bool, upstream_ip: str = "") -> tuple[int, bool]:
        """Allocate a seq. An upstream claim fsyncs a reserve row before return."""
        with self._lock:
            if upstream and self.reserved >= MAX_REQUESTS:
                seq = self.next_seq
                self.next_seq += 1
                return seq, False
            seq = self.next_seq
            self.next_seq += 1
            if upstream:
                self.reserved += 1
                self._write_unlocked(
                    {
                        "kind": "reserve",
                        "seq": seq,
                        "start": utc_millis(),
                        "upstream_ip": upstream_ip,
                    }
                )
            return seq, True

    def append(self, record: dict) -> None:
        with self._lock:
            self._write_unlocked(record)


def _header_record(settings: Settings) -> dict:
    return {
        "kind": "header",
        "label": LABEL,
        "forwarder_sha256": forwarder_sha256(),
        "listen": f"{settings.listen_host}:{settings.listen_port}",
        "path": settings.path,
        "model": settings.model,
        "upstream_ip": settings.upstream_ip,
        "lookup_record": settings.lookup_record,
        "mission_id": settings.mission_id,
        "sni": settings.sni,
        "upstream_path": UPSTREAM_PATHS[settings.sni],
        "hash_scope": "de-framed-request-and-response-bodies",
        "caps_request_bytes": MAX_REQUEST_BYTES,
        "caps_response_bytes": MAX_RESPONSE_BYTES,
        "caps_requests": MAX_REQUESTS,
    }


def open_mission_log(path: str, settings: Settings) -> MissionLog:
    flags = os.O_RDWR | os.O_APPEND
    created = False
    try:
        fd = _open_nofollow(path, flags | os.O_CREAT | os.O_EXCL, 0o600)
        created = True
    except FileExistsError:
        try:
            fd = _open_nofollow(path, flags)
        except StartupError as exc:
            if str(exc) == "symlink":
                raise StartupError("refusing to start: log is a symlink") from None
            raise StartupError("refusing to start: log is unreadable") from None
    except StartupError as exc:
        if str(exc) == "symlink":
            raise StartupError("refusing to start: log is a symlink") from None
        raise StartupError("refusing to start: log is unreadable") from None
    try:
        if created:
            os.fchmod(fd, 0o600)
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode):
            raise StartupError("refusing to start: log is not a regular file")
        if stat.S_IMODE(info.st_mode) != 0o600:
            raise StartupError("refusing to start: log mode is not 0600")
        if info.st_uid != os.geteuid():
            raise StartupError("refusing to start: log owner is not the forwarder uid")
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError:
            raise StartupError("refusing to start: log is locked") from None
        os.lseek(fd, 0, os.SEEK_SET)
        raw = b""
        while True:
            chunk = os.read(fd, 65536)
            if not chunk:
                break
            raw += chunk
            if len(raw) > MAX_LOG_BYTES:
                raise StartupError("refusing to start: log is too large")
        if raw == b"":
            line = json.dumps(
                _header_record(settings), separators=(",", ":"), ensure_ascii=True
            ).encode("ascii") + b"\n"
            os.write(fd, line)
            os.fsync(fd)
            return MissionLog(fd, 0, 1)
        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError:
            raise StartupError("refusing to start: log is malformed") from None
        if not text.endswith("\n") or "\n\n" in text:
            raise StartupError("refusing to start: log is malformed")
        records = []
        for line in text.split("\n")[:-1]:
            try:
                obj = json.loads(line)
            except json.JSONDecodeError:
                raise StartupError("refusing to start: log is malformed") from None
            if not isinstance(obj, dict):
                raise StartupError("refusing to start: log is malformed")
            records.append(obj)
        reserved, next_seq, _ip_changed = _validate_loaded_log(records, settings)
        log = MissionLog(fd, reserved, next_seq)
        fd = -1
        log.append(
            {
                "kind": "restart",
                "start": utc_millis(),
                "mission_id": settings.mission_id,
                "upstream_ip": settings.upstream_ip,
                "lookup_record": settings.lookup_record,
                "forwarder_sha256": forwarder_sha256(),
            }
        )
        return log
    except Exception:
        if fd >= 0:
            os.close(fd)
        raise


def production_context() -> ssl.SSLContext:
    ctx = ssl.create_default_context()
    if ctx.verify_mode != ssl.CERT_REQUIRED or not ctx.check_hostname:
        raise StartupError("refusing to start: TLS verification is not enabled")
    try:
        ctx.set_alpn_protocols(["http/1.1"])
    except NotImplementedError:
        pass
    return ctx


def connect_upstream(ip: str, host: str, context: ssl.SSLContext) -> ssl.SSLSocket:
    """Dial the operator IP only. Port 443. No name is resolved here."""
    sock = socket.create_connection((ip, 443), CONNECT_TIMEOUT_S)
    try:
        sock.settimeout(CONNECT_TIMEOUT_S)
        try:
            sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        except OSError:
            pass
        tls = context.wrap_socket(
            sock,
            server_hostname=host,
            suppress_ragged_eofs=False,
        )
        tls.settimeout(UPSTREAM_TIMEOUT_S)
        return tls
    except Exception:
        sock.close()
        raise


def cert_fingerprint(tls: ssl.SSLSocket) -> str | None:
    try:
        der = tls.getpeercert(binary_form=True)
    except ssl.SSLError:
        return None
    if not der:
        return None
    return sha256_bytes(der)


def _request_length(headers) -> int | str:
    if headers.get("Transfer-Encoding") is not None:
        return "chunked"
    values = headers.get_all("Content-Length")
    if not values:
        return "missing"
    if len(values) != 1:
        return "invalid"
    text = values[0].strip()
    if not text.isdigit():
        return "invalid"
    return int(text)


def opencode_session(mission_id: str) -> str:
    """One session per mission log. The mission id itself is not sent."""
    return "ses_" + sha256_bytes(mission_id.encode("utf-8"))[:32]


def build_upstream_request(settings: Settings, headers, body: bytes) -> bytes:
    lines = [
        f"POST {UPSTREAM_PATHS[settings.sni]} HTTP/1.1",
        f"Host: {settings.sni}",
        "Authorization: Bearer " + settings.key.decode("ascii"),
        "Content-Length: " + str(len(body)),
        "Connection: close",
    ]
    allowed = ALLOWED_REQUEST_HEADERS
    if settings.sni == "opencode.ai":
        allowed = allowed - {"user-agent"}
        lines.append("User-Agent: " + OPENCODE_USER_AGENT)
        lines.append("x-opencode-session: " + opencode_session(settings.mission_id))
    for name, value in headers.items():
        if name.lower() not in allowed:
            continue
        if "\r" in name or "\n" in name or "\r" in value or "\n" in value:
            raise _BadHeader()
        try:
            f"{name}: {value}".encode("latin-1")
        except UnicodeEncodeError:
            raise _BadHeader() from None
        lines.append(f"{name}: {value}")
    return ("\r\n".join(lines) + "\r\n\r\n").encode("latin-1") + body


def _read_head(
    sock: ssl.SSLSocket,
    client: socket.socket | None,
    half_closed: bool,
    clock: _IdleClock,
) -> tuple[bytes, bytes]:
    buf = b""
    while b"\r\n\r\n" not in buf:
        piece = _recv_some(sock, client, half_closed, clock)
        if not piece:
            raise _UpstreamCut("eof")
        buf += piece
        if len(buf) > 65536:
            raise _UpstreamCut("headers")
    index = buf.find(b"\r\n\r\n")
    return buf[:index], buf[index + 4 :]


def _split_head(head: bytes) -> tuple[str, list[tuple[str, str]]]:
    text = head.decode("iso-8859-1")
    lines = text.split("\r\n")
    if not lines or not lines[0]:
        raise _UpstreamCut("status")
    pairs: list[tuple[str, str]] = []
    for line in lines[1:]:
        if not line:
            continue
        if line[0] in " \t" or ":" not in line:
            raise _UpstreamCut("header")
        name, value = line.split(":", 1)
        pairs.append((name.strip(), value.strip()))
    return lines[0], pairs


def _status_code(status_line: str) -> int:
    parts = status_line.split(" ")
    if len(parts) < 2 or not parts[1].isdigit():
        raise _UpstreamCut("status")
    return int(parts[1])


def _content_length(pairs: list[tuple[str, str]]) -> int | None | str:
    values = [value.strip() for name, value in pairs if name.lower() == "content-length"]
    if not values:
        return None
    numbers = []
    for value in values:
        if not value.isdigit():
            return "bad"
        numbers.append(int(value))
    if any(number != numbers[0] for number in numbers):
        return "bad"
    return numbers[0]


def _is_chunked(pairs: list[tuple[str, str]]) -> bool:
    for name, value in pairs:
        if name.lower() != "transfer-encoding":
            continue
        parts = [part.strip().lower() for part in value.split(",")]
        if "chunked" in parts:
            return True
    return False


def _response_head(status_line: str, pairs: list[tuple[str, str]], mode: str, length: int) -> bytes:
    drop = {
        "connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "upgrade",
        "transfer-encoding",
        "content-length",
    }
    lines = [status_line]
    for name, value in pairs:
        if name.lower() in drop:
            continue
        lines.append(f"{name}: {value}")
    if mode == "content-length":
        lines.append(f"Content-Length: {length}")
    else:
        lines.append("Transfer-Encoding: chunked")
    lines.append("Connection: close")
    return ("\r\n".join(lines) + "\r\n\r\n").encode("iso-8859-1")


_LOCAL_REASONS = {
    400: "Bad Request",
    404: "Not Found",
    405: "Method Not Allowed",
    411: "Length Required",
    413: "Payload Too Large",
    429: "Too Many Requests",
    502: "Bad Gateway",
}


def _local_body(outcome: str) -> bytes:
    return json.dumps({"outcome": outcome}, separators=(",", ":")).encode("ascii")


def _local_head(status: int, length: int) -> bytes:
    return (
        f"HTTP/1.1 {status} {_LOCAL_REASONS[status]}\r\n"
        "Content-Type: application/json\r\n"
        f"Content-Length: {length}\r\n"
        "Connection: close\r\n"
        "\r\n"
    ).encode("ascii")


def _write_local(wfile, status: int, outcome: str) -> bytes:
    body = _local_body(outcome)
    wfile.write(_local_head(status, len(body)))
    wfile.write(body)
    wfile.flush()
    return body


def _tcp_state(sock: socket.socket) -> int:
    try:
        info = sock.getsockopt(socket.IPPROTO_TCP, socket.TCP_INFO, 1)
    except OSError:
        return 0
    return info[0] if info else 0


class _IdleClock:
    """Per-read idle timeout. A read that returns data starts the window again."""

    def reset(self) -> None:
        self.deadline = time.monotonic() + UPSTREAM_TIMEOUT_S

    def expired(self) -> bool:
        return time.monotonic() >= self.deadline

    def slice(self) -> float:
        return max(0.0, min(0.2, self.deadline - time.monotonic()))


def _poll_mask(sock: socket.socket, timeout: float) -> int:
    """Poll one socket. poll, not select: fds can be 1024 or higher."""
    try:
        poller = select.poll()
        poller.register(sock.fileno(), select.POLLIN | select.POLLERR | select.POLLHUP)
        events = poller.poll(max(0, int(timeout * 1000)))
    except (OSError, ValueError):
        return 0
    if not events:
        return 0
    return events[0][1]


def _write_side_closed(sock: socket.socket) -> bool:
    if _tcp_state(sock) == 8:
        return True
    mask = _poll_mask(sock, 0)
    if not mask:
        return False
    if mask & (select.POLLERR | select.POLLNVAL):
        return True
    if not mask & select.POLLIN:
        return False
    try:
        peeked = sock.recv(1, socket.MSG_PEEK | socket.MSG_DONTWAIT)
    except BlockingIOError:
        return False
    except OSError:
        return True
    return peeked == b""


def _client_disconnected(sock: socket.socket, half_closed_at_start: bool) -> bool:
    """True when the peer is dead, not merely write-half-closed.

    CLOSE_WAIT by itself is not a disconnect. Linux keepalive does probe in
    CLOSE_WAIT, and a dead peer then shows up as a socket error. With upstream
    silent, that is about 64 s, bounded by the closed peer's tcp_fin_timeout.
    An RST shows up as a socket error without that wait.
    """
    del half_closed_at_start
    try:
        err = sock.getsockopt(socket.SOL_SOCKET, socket.SO_ERROR)
    except OSError:
        return True
    if err:
        return True
    return _tcp_state(sock) in (7, 9)


def _arm_client_keepalive(sock: socket.socket) -> None:
    """SO_KEEPALIVE, idle 5, interval 5, count 2. No extra write."""
    try:
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_KEEPALIVE, 1)
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_KEEPIDLE, KEEPALIVE_IDLE)
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_KEEPINTVL, KEEPALIVE_INTVL)
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_KEEPCNT, KEEPALIVE_CNT)
    except OSError:
        return


def _recv_some(
    sock: ssl.SSLSocket,
    client: socket.socket | None,
    half_closed: bool,
    clock: _IdleClock,
) -> bytes | None:
    """Return bytes, b'' on a clean TLS close, or None on a cut.

    A non-empty read resets the idle clock. Raises _ClientGone after closing
    upstream when keepalive or an RST shows the client is dead.
    """
    while True:
        if client is not None and _client_disconnected(client, half_closed):
            try:
                sock.close()
            except OSError:
                pass
            raise _ClientGone()
        # A readable SSL socket can still block in recv. Keep that wait
        # inside the idle slice so a silent upstream cannot hide a dead client.
        sock.settimeout(max(clock.slice(), 0.05))
        if sock.pending():
            try:
                data = sock.recv(8192)
            except (TimeoutError, socket.timeout):
                continue
            except (OSError, ssl.SSLError):
                return None
            if data:
                clock.reset()
            return data
        if clock.expired():
            return None
        mask = _poll_mask(sock, clock.slice())
        if not mask:
            continue
        try:
            data = sock.recv(8192)
        except (TimeoutError, socket.timeout):
            continue
        except (OSError, ssl.SSLError):
            return None
        if data:
            clock.reset()
        return data


class _ClientOut:
    """Every byte of a relayed response goes to the client through write().

    write() uses send(), not sendall(), so a failed write still says how
    many of its bytes the client socket accepted. `started` is set by the
    first write attempt: after that, the client may hold part of a response,
    and a second local reply must not follow it.
    """

    def __init__(self, sock) -> None:
        self.sock = sock
        self.started = False

    def write(self, data: bytes) -> None:
        self.started = True
        view = memoryview(data)
        sent = 0
        while sent < len(view):
            try:
                count = self.sock.send(view[sent:])
            except OSError as exc:
                raise _ClientWriteFailed(sent) from exc
            if count <= 0:
                raise _ClientWriteFailed(sent)
            sent += count


class _Sink:
    """Batches client bytes and counts the de-framed payload the client accepted.

    Framing and payload are queued separately and sent in one write per
    flush. If the write fails, only the payload bytes inside the accepted
    prefix are counted and hashed, so a receipt never claims more or less
    than the client socket took.
    """

    def __init__(self, out: _ClientOut) -> None:
        self.out = out
        self.parts: list[tuple[bytes, bool]] = []
        self.digest = hashlib.sha256()
        self.count = 0
        self.queued = 0

    def frame(self, data: bytes) -> None:
        if data:
            self.parts.append((data, False))

    def payload(self, data: bytes) -> None:
        if data:
            self.parts.append((data, True))
            self.queued += len(data)

    def planned(self) -> int:
        return self.count + self.queued

    def flush(self) -> None:
        parts, self.parts, self.queued = self.parts, [], 0
        if not parts:
            return
        failure: _ClientWriteFailed | None = None
        try:
            self.out.write(b"".join(data for data, _is_payload in parts))
        except _ClientWriteFailed as exc:
            failure = exc
        left = None if failure is None else failure.accepted
        for data, is_payload in parts:
            if left is not None:
                data = data[:left]
                left -= len(data)
            if is_payload and data:
                self.digest.update(data)
                self.count += len(data)
        if failure is not None:
            raise failure

    def hexdigest(self) -> str:
        return self.digest.hexdigest()


def _chunk_size(line: bytes) -> int | None:
    """chunk-size [ chunk-ext ]. The size is 1 to 16 hex digits, nothing else."""
    token = line.split(b";", 1)[0].strip(b" \t")
    if not token or len(token) > 16 or any(byte not in _HEX_DIGITS for byte in token):
        return None
    return int(token, 16)


def _relay_chunked(
    tls: ssl.SSLSocket,
    sink: _Sink,
    pending: bytes,
    client: socket.socket | None,
    half_closed: bool,
    clock: _IdleClock,
) -> str:
    """Relay a chunked upstream body as it arrives.

    Chunk payload is forwarded as soon as it is read, not when the chunk is
    complete. A chunk whose declared size would pass the response cap is cut
    at its size line, before any of its payload is read. The size line and
    the trailer section are bounded, so nothing upstream sends is held
    beyond those bounds plus one read.
    """
    state = "size"
    left = 0
    while True:
        if state == "size":
            newline = pending.find(b"\r\n")
            if newline > CHUNK_LINE_MAX or (newline < 0 and len(pending) > CHUNK_LINE_MAX):
                sink.flush()
                return "upstream_error"
            if newline >= 0:
                size = _chunk_size(pending[:newline])
                if size is None:
                    sink.flush()
                    return "upstream_error"
                if size == 0:
                    state = "last"
                    continue
                if size > MAX_RESPONSE_BYTES - sink.planned():
                    sink.flush()
                    return "response_cap"
                sink.frame(pending[: newline + 2])
                pending = pending[newline + 2 :]
                left = size
                state = "data"
                continue
        elif state == "data":
            if pending:
                piece = pending[:left]
                sink.payload(piece)
                pending = pending[len(piece) :]
                left -= len(piece)
                if left == 0:
                    state = "crlf"
                continue
        elif state == "crlf":
            if len(pending) >= 2:
                if pending[:2] != b"\r\n":
                    sink.flush()
                    return "upstream_error"
                sink.frame(b"\r\n")
                pending = pending[2:]
                state = "size"
                continue
        else:
            # The 0 line is still at the front of `pending`. The trailer
            # section is what follows it: any trailer fields plus the empty
            # line that ends them. It is measured on its own, so the 0 line's
            # allowance is not lent to it, and it is measured before any of
            # it is forwarded, so a section whose end arrives in the read
            # that crosses the limit is still refused.
            line_end = pending.find(b"\r\n") + 2
            end = pending.find(b"\r\n\r\n", line_end - 2)
            section = (end + 4 if end >= 0 else len(pending)) - line_end
            if section > CHUNK_TRAILER_MAX:
                sink.flush()
                return "upstream_error"
            if end >= 0:
                sink.frame(pending[: end + 4])
                sink.flush()
                return "ok"
        sink.flush()
        nxt = _recv_some(tls, client, half_closed, clock)
        if nxt is None or nxt == b"":
            return "upstream_error"
        pending += nxt


def _relay_content_length(
    tls: ssl.SSLSocket,
    sink: _Sink,
    pending: bytes,
    length: int,
    client: socket.socket | None,
    half_closed: bool,
    clock: _IdleClock,
) -> str:
    while sink.count < length:
        if not pending:
            pending = _recv_some(tls, client, half_closed, clock)
            if not pending:
                return "upstream_error"
        take = pending[: length - sink.count]
        sink.payload(take)
        sink.flush()
        pending = pending[len(take) :]
    return "ok"


def _relay_close_delimited(
    tls: ssl.SSLSocket,
    sink: _Sink,
    pending: bytes,
    client: socket.socket | None,
    half_closed: bool,
    clock: _IdleClock,
) -> str:
    """Re-frame a close-delimited upstream body as chunked, unbuffered.

    The hash and byte count are the de-framed payload, not the chunk framing.
    """
    while True:
        if not pending:
            nxt = _recv_some(tls, client, half_closed, clock)
            if nxt is None:
                return "upstream_error"
            if nxt == b"":
                sink.frame(b"0\r\n\r\n")
                sink.flush()
                return "ok"
            pending = nxt
        room = MAX_RESPONSE_BYTES - sink.count
        if room <= 0:
            return "response_cap"
        piece = pending[:room]
        sink.frame(f"{len(piece):x}\r\n".encode("ascii"))
        sink.payload(piece)
        sink.frame(b"\r\n")
        sink.flush()
        pending = pending[len(piece) :]
        if sink.count >= MAX_RESPONSE_BYTES and pending:
            return "response_cap"


def _relay_local(out: _ClientOut, status: int, outcome: str) -> tuple[int, str, int, str]:
    """A local reply. The receipt counts the body bytes the client accepted."""
    body = _local_body(outcome)
    sink = _Sink(out)
    sink.frame(_local_head(status, len(body)))
    sink.payload(body)
    try:
        sink.flush()
    except _ClientWriteFailed:
        pass
    return status, outcome, sink.count, sink.hexdigest()


def relay_response(
    tls: ssl.SSLSocket, out: _ClientOut, client: socket.socket | None = None
) -> tuple[int, str, int, str]:
    """Forward one upstream response. Never close-delimit the body.

    Content-Length from upstream is preserved. A close-delimited body is
    re-framed as chunked. A chunked body is parsed, and the terminating
    0-chunk ends the reply even if upstream stays open. A cut does not
    get a terminating 0-chunk. request_sha256 and response_sha256 are the
    de-framed body bytes only, so a chunked body and a Content-Length body
    of the same payload hash the same.

    Once the response head is written, a failed client write or a dead
    client ends the relay with the upstream status, outcome upstream_error,
    and the payload the client socket accepted. Nothing else is written.
    """
    half_closed = bool(client is not None and _write_side_closed(client))
    clock = _IdleClock()
    clock.reset()
    head, rest = _read_head(tls, client, half_closed, clock)
    status_line, pairs = _split_head(head)
    code = _status_code(status_line)
    if 100 <= code <= 199:
        return _relay_local(out, 502, "502")
    if 300 <= code <= 399:
        return _relay_local(out, 502, "redirect_refused")
    length = _content_length(pairs)
    if length == "bad":
        return _relay_local(out, 502, "502")
    if isinstance(length, int) and length > MAX_RESPONSE_BYTES:
        return _relay_local(out, 502, "response_cap")
    chunked = _is_chunked(pairs)
    if chunked:
        mode = "chunked"
    elif isinstance(length, int):
        mode = "content-length"
    else:
        mode = "close"
    framed = "content-length" if mode == "content-length" else "chunked"
    sink = _Sink(out)
    try:
        sink.frame(_response_head(status_line, pairs, framed, length if isinstance(length, int) else 0))
        sink.flush()
        if mode == "close":
            outcome = _relay_close_delimited(tls, sink, rest, client, half_closed, clock)
        elif mode == "content-length":
            assert isinstance(length, int)
            outcome = _relay_content_length(tls, sink, rest, length, client, half_closed, clock)
        else:
            outcome = _relay_chunked(tls, sink, rest, client, half_closed, clock)
    except (_ClientGone, _ClientWriteFailed):
        return code, "upstream_error", sink.count, sink.hexdigest()
    if outcome == "ok" and mode != "close":
        try:
            tls.close()
        except OSError:
            pass
    return code, outcome, sink.count, sink.hexdigest()


def _target_path(handler: BaseHTTPRequestHandler) -> str:
    parts = handler.requestline.split(" ")
    if len(parts) >= 2:
        return parts[1]
    return handler.path


def _read_exact(rfile, count: int) -> bytes | None:
    buf = b""
    while len(buf) < count:
        piece = rfile.read(count - len(buf))
        if not piece:
            return None
        buf += piece
    return buf


def _log_exchange(
    mission: MissionLog,
    *,
    seq: int,
    started: str,
    elapsed_ms: int,
    method: str,
    path: str,
    status: int,
    outcome: str,
    request_body: bytes,
    response_bytes: int,
    response_sha256: str,
    upstream_ip: str,
    cert_sha256: str | None,
) -> None:
    mission.append(
        {
            "kind": "exchange",
            "seq": seq,
            "start": started,
            "elapsed_ms": elapsed_ms,
            "method": method,
            "path": path,
            "status": status,
            "outcome": outcome,
            "request_bytes": len(request_body),
            "response_bytes": response_bytes,
            "request_sha256": sha256_bytes(request_body),
            "response_sha256": response_sha256,
            "upstream_ip": upstream_ip,
            "cert_sha256": cert_sha256,
        }
    )


def _refuse(handler, status: int, outcome: str, request_body: bytes, started_m: float, started: str, method: str, path: str) -> None:
    body = _write_local(handler.wfile, status, outcome)
    seq, _allowed = handler.server.mission.claim(False)
    _log_exchange(
        handler.server.mission,
        seq=seq,
        started=started,
        elapsed_ms=int((time.monotonic() - started_m) * 1000),
        method=method,
        path=path,
        status=status,
        outcome=outcome,
        request_body=request_body,
        response_bytes=len(body),
        response_sha256=sha256_bytes(body),
        upstream_ip=handler.server.upstream_ip,
        cert_sha256=None,
    )


def handle_exchange(handler: BaseHTTPRequestHandler) -> None:
    """One request. A client write-side half-close must not stop the response."""
    started_m = time.monotonic()
    started = utc_millis()
    method = handler.command or ""
    path = _target_path(handler)
    settings: Settings = handler.server.settings
    if path != settings.path:
        _refuse(handler, 404, "404", b"", started_m, started, method, path)
        return
    if method != "POST":
        _refuse(handler, 405, "405", b"", started_m, started, method, path)
        return
    length = _request_length(handler.headers)
    if length in ("chunked", "missing"):
        _refuse(handler, 411, "411", b"", started_m, started, method, path)
        return
    if length == "invalid":
        _refuse(handler, 400, "400", b"", started_m, started, method, path)
        return
    if isinstance(length, int) and length > MAX_REQUEST_BYTES:
        # Do not read the body. The client may already have half-closed.
        _refuse(handler, 413, "413", b"", started_m, started, method, path)
        return
    body = _read_exact(handler.rfile, int(length))
    if body is None:
        _refuse(handler, 400, "400", b"", started_m, started, method, path)
        return
    try:
        obj = json.loads(body.decode("utf-8"), object_pairs_hook=_json_object)
    except (UnicodeDecodeError, json.JSONDecodeError, ValueError):
        _refuse(handler, 400, "400", body, started_m, started, method, path)
        return
    if not isinstance(obj, dict) or not isinstance(obj.get("model"), str) or obj.get("model") != settings.model:
        _refuse(handler, 400, "400", body, started_m, started, method, path)
        return
    if obj.get("stream") is not True:
        _refuse(handler, 400, "400", body, started_m, started, method, path)
        return
    try:
        upstream = build_upstream_request(settings, handler.headers, body)
    except _BadHeader:
        _refuse(handler, 400, "400", body, started_m, started, method, path)
        return
    seq, allowed = handler.server.mission.claim(True, handler.server.upstream_ip)
    if not allowed:
        response = _write_local(handler.wfile, 429, "429")
        _log_exchange(
            handler.server.mission,
            seq=seq,
            started=started,
            elapsed_ms=int((time.monotonic() - started_m) * 1000),
            method=method,
            path=path,
            status=429,
            outcome="429",
            request_body=body,
            response_bytes=len(response),
            response_sha256=sha256_bytes(response),
            upstream_ip=handler.server.upstream_ip,
            cert_sha256=None,
        )
        return
    tls = None
    cert = None
    status = 502
    outcome = "upstream_error"
    response_len = 0
    response_hash = sha256_bytes(b"")
    out = _ClientOut(handler.connection)
    try:
        tls = connect_upstream(
            handler.server.upstream_ip, settings.sni, handler.server.ssl_context
        )
        handler.server.register_socket(tls)
        cert = cert_fingerprint(tls)
        tls.sendall(upstream)
        status, outcome, response_len, response_hash = relay_response(
            tls, out, handler.connection
        )
    except Exception:
        # A local 502 only if no byte of a response has been written. Once
        # a head has gone out, a second response would corrupt the stream.
        if not out.started:
            try:
                status, outcome, response_len, response_hash = _relay_local(
                    out, 502, "upstream_error"
                )
            except Exception:
                pass
    finally:
        if tls is not None:
            handler.server.unregister_socket(tls)
            try:
                tls.close()
            except OSError:
                pass
        _log_exchange(
            handler.server.mission,
            seq=seq,
            started=started,
            elapsed_ms=int((time.monotonic() - started_m) * 1000),
            method=method,
            path=path,
            status=status,
            outcome=outcome,
            request_body=body,
            response_bytes=response_len,
            response_sha256=response_hash,
            upstream_ip=handler.server.upstream_ip,
            cert_sha256=cert,
        )


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True
    # Upstream timeout is 300s. The inbound side uses the same idle bound.
    timeout = UPSTREAM_TIMEOUT_S

    def handle(self) -> None:
        # Exactly one request. Do not treat a client write-side half-close
        # as the end of the exchange: pi-ai shuts down writes after the body
        # and still reads the response. Keepalive probes in CLOSE_WAIT notice
        # a later full close. With upstream silent that takes about 64 s,
        # bounded by the peer's tcp_fin_timeout.
        self.close_connection = True
        _arm_client_keepalive(self.connection)
        self.server.register_socket(self.connection)
        try:
            self.raw_requestline = self.rfile.readline(65537)
            if not self.raw_requestline or len(self.raw_requestline) > 65536:
                self.close_connection = True
                return
            if not self.parse_request():
                self.close_connection = True
                return
            self.close_connection = True
            handle_exchange(self)
        except Exception:
            self.close_connection = True
        finally:
            self.close_connection = True
            self.server.unregister_socket(self.connection)

    def handle_expect_100(self) -> bool:
        # The body is already on the wire. Do not delay it with 100 Continue.
        return True

    def log_message(self, fmt: str, *args) -> None:
        return

    def log_error(self, fmt: str, *args) -> None:
        return


class ForwarderServer(ThreadingHTTPServer):
    daemon_threads = False
    block_on_close = True
    allow_reuse_address = False
    address_family = socket.AF_INET

    def __init__(self, address, handler) -> None:
        super().__init__(address, handler)
        self.active: list[socket.socket] = []
        self.active_lock = threading.Lock()
        self.settings: Settings
        self.mission: MissionLog
        self.ssl_context: ssl.SSLContext
        self.upstream_ip = ""

    def handle_error(self, request, client_address) -> None:
        return

    def register_socket(self, sock) -> None:
        with self.active_lock:
            self.active.append(sock)

    def unregister_socket(self, sock) -> None:
        with self.active_lock:
            try:
                self.active.remove(sock)
            except ValueError:
                pass

    def close_active(self) -> None:
        with self.active_lock:
            socks = list(self.active)
        for sock in socks:
            try:
                sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            try:
                sock.close()
            except OSError:
                pass

    def begin_shutdown(self) -> None:
        self.close_active()
        if self.socket is not None:
            try:
                self.socket.close()
            except OSError:
                pass
        try:
            self.shutdown()
        except Exception:
            pass


def _json_object(pairs: list[tuple[str, object]]) -> dict:
    keys = [key for key, _value in pairs]
    if len(keys) != len(set(keys)):
        raise ValueError("duplicate key")
    return dict(pairs)


def build_server(settings: Settings, mission: MissionLog, context: ssl.SSLContext | None = None, ip_check=None):
    if settings.listen_host != "127.0.0.1":
        raise StartupError("refusing to start: listen address must be 127.0.0.1:<port>")
    check = ip_check if ip_check is not None else require_global_ip
    upstream_ip = check(settings.upstream_ip)
    ctx = context if context is not None else production_context()
    try:
        httpd = ForwarderServer((settings.listen_host, settings.listen_port), Handler)
    except OSError as exc:
        if exc.errno == errno.EADDRINUSE:
            raise StartupError("refusing to start: listen port is in use") from None
        raise
    bound = httpd.socket.getsockname()
    if bound[0] != "127.0.0.1":
        httpd.server_close()
        raise StartupError("refusing to start: refused to bind a non-127.0.0.1 address")
    httpd.settings = settings
    httpd.mission = mission
    httpd.ssl_context = ctx
    httpd.upstream_ip = upstream_ip
    return httpd


def install_shutdown_signals(httpd: ForwarderServer) -> None:
    def _stop(_signum, _frame) -> None:
        threading.Thread(target=httpd.begin_shutdown, daemon=True).start()

    signal.signal(signal.SIGINT, _stop)
    signal.signal(signal.SIGTERM, _stop)


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(prog="forwarder.py")
    parser.add_argument("--listen", required=True)
    parser.add_argument("--path", required=True)
    parser.add_argument("--model", default="grok-4.7")
    parser.add_argument("--key-file", required=True)
    parser.add_argument("--host-uid", required=True, type=int)
    # No default: a key must not go to a provider the operator did not name.
    parser.add_argument("--upstream-host", required=True, choices=sorted(UPSTREAM_PATHS))
    parser.add_argument("--upstream-ip", required=True)
    parser.add_argument("--lookup-record", required=True)
    parser.add_argument("--mission-id", required=True)
    parser.add_argument("--log", required=True)
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    mission = None
    httpd = None
    try:
        host, port = parse_listen(args.listen)
        path = validate_path(args.path)
        model = validate_model(args.model)
        if not isinstance(args.lookup_record, str) or not args.lookup_record:
            raise StartupError("refusing to start: lookup record is empty")
        if len(args.lookup_record) > 8192:
            raise StartupError("refusing to start: lookup record is too long")
        mission_id = validate_mission_id(args.mission_id)
        assert_process_identity(args.host_uid, os.geteuid())
        upstream_ip = require_global_ip(args.upstream_ip)
        key = read_key_file(args.key_file)
        settings = Settings(
            listen_host=host,
            listen_port=port,
            path=path,
            model=model,
            key=key,
            host_uid=args.host_uid,
            upstream_ip=upstream_ip,
            lookup_record=args.lookup_record,
            mission_id=mission_id,
            sni=args.upstream_host,
        )
        mission = open_mission_log(args.log, settings)
        httpd = build_server(settings, mission, production_context(), require_global_ip)
        install_shutdown_signals(httpd)
        sys.stderr.write(f"listening {httpd.server_address[0]}:{httpd.server_address[1]}\n")
        sys.stderr.flush()
        httpd.serve_forever(poll_interval=0.2)
        return 0
    except StartupError as exc:
        sys.stderr.write(str(exc) + "\n")
        return 1
    finally:
        if httpd is not None:
            httpd.close_active()
            try:
                httpd.server_close()
            except Exception:
                pass
        if mission is not None:
            mission.close()


if __name__ == "__main__":
    sys.exit(main())
