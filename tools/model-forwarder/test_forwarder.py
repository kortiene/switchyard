#!/usr/bin/env python3
"""Stdlib tests for the operator model forwarder. No network, no real key."""

from __future__ import annotations

import contextlib
import hashlib
import io
import ipaddress
import json
import os
import shutil
import socket
import ssl
import stat
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

import forwarder

PATH = "/v1/chat/completions"
KEY = b"sy-test-key-0123456789abcdef"
LOOKUP = "dig +short, 2026-11-19T00:00:00Z, 8.8.8.8"
HERE = Path(__file__).resolve().parent
CERTS: dict[str, Path] = {}


def openssl(*args: str, cwd: Path) -> None:
    subprocess.run(
        ["openssl", *args],
        cwd=cwd,
        check=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )


def setUpModule() -> None:
    directory = Path(tempfile.mkdtemp(prefix="fwd-ca-"))
    CERTS["dir"] = directory
    openssl("ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", "ca.key", cwd=directory)
    openssl(
        "req", "-x509", "-new", "-key", "ca.key", "-out", "ca.crt", "-days", "2",
        "-subj", "/CN=TestCA", "-addext", "basicConstraints=critical,CA:TRUE",
        cwd=directory,
    )
    for name, san in (
        ("good", "DNS:api.x.ai"),
        ("opencode", "DNS:opencode.ai"),
        ("bad", "DNS:wrong.example"),
    ):
        openssl("ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", f"{name}.key", cwd=directory)
        openssl(
            "req", "-new", "-key", f"{name}.key", "-out", f"{name}.csr",
            "-subj", f"/CN={san[4:]}",
            "-addext", f"subjectAltName={san}",
            "-addext", "extendedKeyUsage=serverAuth",
            cwd=directory,
        )
        openssl(
            "x509", "-req", "-in", f"{name}.csr", "-CA", "ca.crt", "-CAkey", "ca.key",
            "-CAcreateserial", "-out", f"{name}.crt", "-days", "2", "-copy_extensions", "copy",
            cwd=directory,
        )


def tearDownModule() -> None:
    directory = CERTS.get("dir")
    if directory is not None:
        shutil.rmtree(directory, ignore_errors=True)


def allow_literal(ip: str) -> str:
    return str(ipaddress.ip_address(ip))


def client_context(ca_path: Path) -> ssl.SSLContext:
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    ctx.load_verify_locations(cafile=str(ca_path))
    ctx.check_hostname = True
    ctx.verify_mode = ssl.CERT_REQUIRED
    return ctx


def chat_body(model: str = "grok-4.7", content: str = "BODYMARKER-do-not-log") -> bytes:
    return json.dumps(
        {"model": model, "stream": True, "messages": [{"role": "user", "content": content}]}
    ).encode()


def http_request(body: bytes, path: str = PATH, method: str = "POST", extra: tuple[str, ...] = ()) -> bytes:
    lines = [
        f"{method} {path} HTTP/1.1",
        "Host: 127.0.0.1",
        "Authorization: Bearer unused",
        "Content-Type: application/json",
        f"Content-Length: {len(body)}",
        "Connection: close",
        *extra,
    ]
    return ("\r\n".join(lines) + "\r\n\r\n").encode() + body


def read_request(tls: ssl.SSLSocket) -> bytes:
    tls.settimeout(3)
    data = b""
    while b"\r\n\r\n" not in data:
        piece = tls.recv(4096)
        if not piece:
            break
        data += piece
    head, _, rest = data.partition(b"\r\n\r\n")
    lower = head.lower()
    marker = b"content-length:"
    if marker in lower:
        line = lower.split(marker, 1)[1].split(b"\r\n", 1)[0]
        need = int(line.strip())
        while len(rest) < need:
            piece = tls.recv(4096)
            if not piece:
                break
            rest += piece
        rest = rest[:need]
    return head + b"\r\n\r\n" + rest


def clean_close(tls: ssl.SSLSocket) -> None:
    try:
        tls.unwrap()
    except OSError:
        pass
    try:
        tls.close()
    except OSError:
        pass


def ragged_close(tls: ssl.SSLSocket) -> None:
    """TCP close without a TLS close_notify. Do not RST; the bytes must arrive."""
    try:
        os.close(tls.fileno())
    except OSError:
        pass
    try:
        tls.close()
    except OSError:
        pass


def cut_tls(tls: ssl.SSLSocket) -> None:
    try:
        tls.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
    except OSError:
        pass
    try:
        os.close(tls.fileno())
    except OSError:
        pass
    try:
        tls.close()
    except OSError:
        pass


def chunk(data: bytes) -> bytes:
    return f"{len(data):x}\r\n".encode() + data + b"\r\n"


def _same_peer(sock: socket.socket, name: tuple) -> bool:
    try:
        return sock.getpeername() == name
    except OSError:
        return False


def decode_chunked(body: bytes) -> tuple[bytes, bool]:
    out = bytearray()
    index = 0
    while True:
        newline = body.find(b"\r\n", index)
        if newline < 0:
            return bytes(out), False
        try:
            size = int(body[index:newline], 16)
        except ValueError:
            return bytes(out), False
        index = newline + 2
        if size == 0:
            return bytes(out), True
        if index + size + 2 > len(body):
            return bytes(out), False
        out += body[index : index + size]
        index += size + 2


def deframe_partial(body: bytes) -> bytes:
    """De-frame a chunked body that may stop anywhere, even inside a payload."""
    out = bytearray()
    index = 0
    while True:
        newline = body.find(b"\r\n", index)
        if newline < 0:
            return bytes(out)
        size = int(body[index:newline], 16)
        if size == 0:
            return bytes(out)
        index = newline + 2
        out += body[index : index + size]
        if index + size + 2 > len(body):
            return bytes(out)
        index += size + 2


class BudgetClient:
    """A client socket whose peer stops accepting after `budget` bytes.

    send() accepts at most the remaining budget, then raises BrokenPipeError,
    as a socket does once the peer has gone. Every other socket call goes to
    a real AF_UNIX socket, so the forwarder's liveness checks see a live peer.
    """

    def __init__(self, budget: int) -> None:
        self.sock, self.peer = socket.socketpair()
        self.budget = budget
        self.accepted = bytearray()
        self.offered = bytearray()

    def send(self, data, flags: int = 0) -> int:
        data = bytes(data)
        self.offered += data
        if self.budget <= 0:
            raise BrokenPipeError(32, "Broken pipe")
        take = data[: self.budget]
        self.budget -= len(take)
        self.accepted += take
        return len(take)

    def sendall(self, data, flags: int = 0) -> None:
        view = memoryview(bytes(data))
        while view:
            sent = self.send(view)
            view = view[sent:]

    def close(self) -> None:
        self.sock.close()
        self.peer.close()

    def __getattr__(self, name):
        return getattr(self.sock, name)


class SendallWriter:
    """What socketserver's unbuffered wfile does: write() is sendall()."""

    def __init__(self, sock) -> None:
        self.sock = sock

    def write(self, data) -> int:
        self.sock.sendall(data)
        return len(data)

    def flush(self) -> None:
        return None


def fake_handler(server, client: BudgetClient, body: bytes):
    """The parts of a BaseHTTPRequestHandler that handle_exchange reads."""
    from email.message import Message
    from types import SimpleNamespace

    headers = Message()
    headers["Content-Type"] = "application/json"
    headers["Content-Length"] = str(len(body))
    return SimpleNamespace(
        command="POST",
        requestline=f"POST {PATH} HTTP/1.1",
        path=PATH,
        headers=headers,
        rfile=io.BytesIO(body),
        wfile=SendallWriter(client),
        connection=client,
        server=server,
    )


def split_http(raw: bytes) -> tuple[bytes, bytes]:
    head, _, body = raw.partition(b"\r\n\r\n")
    return head, body


def read_all(sock: socket.socket, limit: int = 8 * 1024 * 1024) -> bytes:
    data = b""
    while len(data) < limit:
        piece = sock.recv(8192)
        if not piece:
            break
        data += piece
    return data


def reserve_row(seq: int, upstream_ip: str = "127.0.0.1") -> dict:
    return {
        "kind": "reserve",
        "seq": seq,
        "start": "2026-11-19T00:00:00.000Z",
        "upstream_ip": upstream_ip,
    }


def exchange_row(seq: int, outcome: str = "ok") -> dict:
    return {
        "kind": "exchange",
        "seq": seq,
        "start": "2026-11-19T00:00:00.000Z",
        "elapsed_ms": 1,
        "method": "POST",
        "path": PATH,
        "status": 200 if outcome == "ok" else 429,
        "outcome": outcome,
        "request_bytes": 1,
        "response_bytes": 1,
        "request_sha256": "ab" * 32,
        "response_sha256": "cd" * 32,
        "upstream_ip": "127.0.0.1",
        "cert_sha256": "ef" * 32,
    }


class DnsPatch:
    def __init__(self, stub_port: int) -> None:
        self.stub_port = stub_port
        self.calls: list[tuple[str, int]] = []

    def __enter__(self) -> "DnsPatch":
        self._create = socket.create_connection
        self._gai = socket.getaddrinfo

        def gai(host, port, *args, **kwargs):
            ipaddress.ip_address(str(host))
            return self._gai(host, port, *args, **kwargs)

        def create(address, *args, **kwargs):
            host, port = address
            if port != 443:
                return self._create(address, *args, **kwargs)
            ipaddress.ip_address(str(host))
            self.calls.append((str(host), port))
            return self._create(("127.0.0.1", self.stub_port), *args, **kwargs)

        socket.getaddrinfo = gai
        socket.create_connection = create
        return self

    def __exit__(self, *exc) -> None:
        socket.getaddrinfo = self._gai
        socket.create_connection = self._create


class TlsStub:
    def __init__(self, cert: Path, key: Path) -> None:
        self.ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.ctx.load_cert_chain(str(cert), str(key))
        self.sni: list[str | None] = []

        def sni_cb(sock, name, ctx):
            self.sni.append(name)
            return None

        self.ctx.sni_callback = sni_cb
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(64)
        self.port = self.sock.getsockname()[1]
        self.requests: list[bytes] = []
        self.accepts = 0
        self.lock = threading.Lock()
        self.stop_flag = threading.Event()
        self.handler = None
        self.thread = threading.Thread(target=self._loop, daemon=True)
        self.thread.start()

    def _loop(self) -> None:
        self.sock.settimeout(0.2)
        while not self.stop_flag.is_set():
            try:
                conn, _addr = self.sock.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            with self.lock:
                self.accepts += 1
            threading.Thread(target=self._wrap, args=(conn,), daemon=True).start()

    def _wrap(self, conn: socket.socket) -> None:
        try:
            conn.settimeout(3)
            tls = self.ctx.wrap_socket(conn, server_side=True)
        except ssl.SSLError:
            conn.close()
            return
        try:
            try:
                tls.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            except OSError:
                pass
            handler = self.handler
            if handler is not None:
                handler(tls)
        finally:
            try:
                tls.close()
            except OSError:
                pass

    def stop(self) -> None:
        self.stop_flag.set()
        try:
            self.sock.close()
        except OSError:
            pass


class Harness:
    def __init__(
        self, cert: str = "good", exchanges: list[dict] | None = None, host: str = "api.x.ai"
    ) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.log_path = self.root / "mission.log"
        cert_dir = CERTS["dir"]
        self.stub = TlsStub(cert_dir / f"{cert}.crt", cert_dir / f"{cert}.key")
        self.ctx = client_context(cert_dir / "ca.crt")
        self.settings = forwarder.Settings(
            listen_host="127.0.0.1",
            listen_port=0,
            path=PATH,
            model="grok-4.7",
            key=KEY,
            host_uid=0,
            upstream_ip="127.0.0.1",
            lookup_record=LOOKUP,
            mission_id="mission-1",
            sni=host,
        )
        if exchanges is not None:
            header = forwarder._header_record(self.settings)
            blob = "".join(
                json.dumps(row, separators=(",", ":")) + "\n" for row in (header, *exchanges)
            )
            fd = os.open(self.log_path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
            os.write(fd, blob.encode())
            os.close(fd)
        self.patch = DnsPatch(self.stub.port)
        self.patch.__enter__()
        self.mission = forwarder.open_mission_log(str(self.log_path), self.settings)
        self.httpd = forwarder.build_server(self.settings, self.mission, self.ctx, allow_literal)
        self.thread = threading.Thread(
            target=self.httpd.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True
        )
        self.thread.start()
        self.port = self.httpd.server_address[1]
        self.clients: list[socket.socket] = []

    def stop(self) -> None:
        for sock in self.clients:
            try:
                sock.close()
            except OSError:
                pass
        try:
            self.httpd.close_active()
            self.httpd.shutdown()
            self.httpd.server_close()
        finally:
            self.mission.close()
            self.stub.stop()
            self.patch.__exit__(None, None, None)
            self.tmp.cleanup()

    def connect(self) -> socket.socket:
        sock = socket.create_connection(("127.0.0.1", self.port), timeout=5)
        sock.settimeout(5)
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.clients.append(sock)
        return sock


def log_rows(path: Path) -> list[dict]:
    return [json.loads(line) for line in path.read_text().splitlines() if line]


def run_cli(args: list[str], timeout: float = 5) -> tuple[int, str, str]:
    proc = subprocess.Popen(
        [sys.executable, str(HERE / "forwarder.py"), *args],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        out, err = proc.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        proc.kill()
        out, err = proc.communicate()
        raise AssertionError(f"forwarder still running\n{out}\n{err}")
    return proc.returncode, out, err


class TestChecks(unittest.TestCase):
    def test_require_global_ip_rejects_private_and_names(self) -> None:
        called = []
        real = socket.getaddrinfo

        def wrapped(host, *args, **kwargs):
            called.append(host)
            return real(host, *args, **kwargs)

        socket.getaddrinfo = wrapped
        try:
            self.assertEqual(forwarder.require_global_ip("8.8.8.8"), "8.8.8.8")
            for bad in (
                "127.0.0.1",
                "10.1.2.3",
                "192.168.0.1",
                "169.254.1.1",
                "224.0.0.1",
                "192.88.99.1",
                "2001:4860:4860::8888",
                "64:ff9b::8.8.8.8",
                "api.x.ai",
                "localhost",
            ):
                with self.assertRaises(forwarder.StartupError):
                    forwarder.require_global_ip(bad)
        finally:
            socket.getaddrinfo = real
        self.assertFalse(any(host == "api.x.ai" for host in called))

    def test_identity_injection(self) -> None:
        with self.assertRaises(forwarder.StartupError) as root:
            forwarder.assert_process_identity(host_uid=1, euid=0)
        self.assertIn("uid 0", str(root.exception))
        with self.assertRaises(forwarder.StartupError) as host:
            forwarder.assert_process_identity(host_uid=os.geteuid(), euid=os.geteuid())
        self.assertIn("host uid", str(host.exception))

    def test_key_file_mode_symlink_and_owner(self) -> None:
        tmp = Path(tempfile.mkdtemp())
        try:
            good = tmp / "good"
            good.write_bytes(KEY + b"\n")
            os.chmod(good, 0o600)
            self.assertEqual(forwarder.read_key_file(str(good)), KEY)
            with self.assertRaises(forwarder.StartupError) as owner:
                forwarder.read_key_file(str(good), euid=os.geteuid() + 1)
            self.assertIn("owner", str(owner.exception))
            self.assertNotIn(KEY, str(owner.exception).encode())
            loose = tmp / "loose"
            loose.write_bytes(KEY)
            os.chmod(loose, 0o640)
            with self.assertRaises(forwarder.StartupError) as mode:
                forwarder.read_key_file(str(loose))
            self.assertIn("0600", str(mode.exception))
            link = tmp / "link"
            link.symlink_to(good)
            with self.assertRaises(forwarder.StartupError) as symlink:
                forwarder.read_key_file(str(link))
            self.assertIn("symlink", str(symlink.exception))
            with self.assertRaises(forwarder.StartupError):
                forwarder.read_key_file(str(tmp))
        finally:
            shutil.rmtree(tmp)

    def test_sudo_wrong_owner(self) -> None:
        tmp = Path(tempfile.mkdtemp())
        key_path = tmp / "key"
        key_path.write_bytes(KEY)
        os.chmod(key_path, 0o600)
        script = (
            "import importlib.util, sys\n"
            "spec = importlib.util.spec_from_file_location('forwarder', sys.argv[1])\n"
            "mod = importlib.util.module_from_spec(spec)\n"
            "sys.modules['forwarder'] = mod\n"
            "spec.loader.exec_module(mod)\n"
            "try:\n"
            "    mod.read_key_file(sys.argv[2])\n"
            "except mod.StartupError as exc:\n"
            "    sys.stderr.write(str(exc))\n"
            "    raise SystemExit(1)\n"
        )
        try:
            proc = subprocess.run(
                ["sudo", "-n", sys.executable, "-c", script, str(HERE / "forwarder.py"), str(key_path)],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=15,
            )
            self.assertEqual(proc.returncode, 1, proc.stderr)
            self.assertIn(b"owner", proc.stderr)
            self.assertNotIn(KEY, proc.stderr)
            self.assertNotIn(KEY, proc.stdout)
        finally:
            shutil.rmtree(tmp)

    def test_path_required_and_model_default(self) -> None:
        base = [
            "--listen", "127.0.0.1:9",
            "--key-file", "k",
            "--host-uid", "1",
            "--upstream-host", "api.x.ai",
            "--upstream-ip", "8.8.8.8",
            "--lookup-record", "x",
            "--mission-id", "mission-1",
            "--log", "l",
        ]
        with contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit):
                forwarder.parse_args(base)
            parsed = forwarder.parse_args(["--path", PATH, *base])
            self.assertEqual(parsed.model, "grok-4.7")
            self.assertEqual(parsed.path, PATH)
            with self.assertRaises(SystemExit):
                forwarder.parse_args(["--path", PATH, "--insecure", *base])
            at = base.index("--upstream-host")
            with self.assertRaises(SystemExit):
                forwarder.parse_args(["--path", PATH, *base[:at], *base[at + 2 :]])
            with self.assertRaises(SystemExit):
                forwarder.parse_args(["--path", PATH, *base, "--upstream-host", "example.com"])
            with self.assertRaises(SystemExit):
                forwarder.parse_args(["--path", PATH, "--ca-file", "ca.pem", *base])

    def test_listen_and_source_contract(self) -> None:
        for value in ("localhost:9", "0.0.0.0:9", "::1:9", "127.0.0.2:9", "127.0.0.1"):
            with self.assertRaises(forwarder.StartupError):
                forwarder.parse_listen(value)
        self.assertEqual(forwarder.parse_listen("127.0.0.1:9"), ("127.0.0.1", 9))
        source = (HERE / "forwarder.py").read_text()
        self.assertIn("socket.create_connection((ip, 443)", source)
        self.assertIn("server_hostname=host", source)
        self.assertIn("is_global", source)
        self.assertNotIn("--insecure", source)
        self.assertNotIn("--ca-file", source)
        modules = set()
        for line in source.splitlines():
            if line.startswith("import "):
                modules.add(line.split()[1].split(".")[0].rstrip(","))
            elif line.startswith("from "):
                modules.add(line.split()[1].split(".")[0])
        for name in modules:
            self.assertIn(name, sys.stdlib_module_names, name)
        ctx = forwarder.production_context()
        self.assertEqual(ctx.verify_mode, ssl.CERT_REQUIRED)
        self.assertTrue(ctx.check_hostname)

    def test_cli_refuses_bad_listen_ip_and_key(self) -> None:
        tmp = Path(tempfile.mkdtemp())
        key_path = tmp / "key"
        key_path.write_bytes(KEY)
        os.chmod(key_path, 0o600)
        common = [
            "--path", PATH,
            "--key-file", str(key_path),
            "--host-uid", "0",
            "--upstream-host", "api.x.ai",
            "--upstream-ip", "8.8.8.8",
            "--lookup-record", LOOKUP,
            "--mission-id", "mission-1",
            "--log", str(tmp / "mission.log"),
        ]
        try:
            for listen in ("0.0.0.0:9", "localhost:9", "::1:9"):
                code, out, err = run_cli(["--listen", listen, *common])
                self.assertEqual(code, 1, err)
                self.assertIn("127.0.0.1", err)
                self.assertNotIn(KEY.decode(), out + err)
            code, out, err = run_cli([
                "--listen", "127.0.0.1:9",
                "--path", PATH,
                "--key-file", str(key_path),
                "--host-uid", "0",
                "--upstream-host", "api.x.ai",
                "--upstream-ip", "api.x.ai",
                "--lookup-record", LOOKUP,
                "--mission-id", "mission-1",
                "--log", str(tmp / "mission.log"),
            ])
            self.assertEqual(code, 1, err)
            self.assertIn("IP address", err)
            self.assertNotIn(KEY.decode(), err)
            code, _out, err = run_cli([
                "--listen", "127.0.0.1:9",
                "--path", PATH,
                "--key-file", str(key_path),
                "--host-uid", "0",
                "--upstream-host", "api.x.ai",
                "--upstream-ip", "10.1.2.3",
                "--lookup-record", LOOKUP,
                "--mission-id", "mission-1",
                "--log", str(tmp / "mission.log"),
            ])
            self.assertEqual(code, 1)
            self.assertIn("not a global", err)
            os.chmod(key_path, 0o640)
            code, _out, err = run_cli([
                "--listen", "127.0.0.1:9",
                "--path", PATH,
                "--key-file", str(key_path),
                "--host-uid", "0",
                "--upstream-host", "api.x.ai",
                "--upstream-ip", "8.8.8.8",
                "--lookup-record", LOOKUP,
                "--mission-id", "mission-1",
                "--log", str(tmp / "mission.log"),
            ])
            self.assertEqual(code, 1)
            self.assertIn("0600", err)
            self.assertNotIn(KEY.decode(), err)
            os.chmod(key_path, 0o600)
            code, _out, err = run_cli([
                "--listen", "127.0.0.1:9",
                "--path", PATH,
                "--key-file", str(key_path),
                "--host-uid", str(os.geteuid()),
                "--upstream-host", "api.x.ai",
                "--upstream-ip", "8.8.8.8",
                "--lookup-record", LOOKUP,
                "--mission-id", "mission-1",
                "--log", str(tmp / "mission.log"),
            ])
            self.assertEqual(code, 1)
            self.assertIn("host uid", err)
            self.assertNotIn(KEY.decode(), err)
        finally:
            shutil.rmtree(tmp)

    def test_log_malformed_unreadable_and_symlink(self) -> None:
        tmp = Path(tempfile.mkdtemp())
        settings = forwarder.Settings(
            listen_host="127.0.0.1",
            listen_port=9,
            path=PATH,
            model="grok-4.7",
            key=KEY,
            host_uid=0,
            upstream_ip="8.8.8.8",
            lookup_record=LOOKUP,
            mission_id="mission-1",
        )
        try:
            bad = tmp / "bad"
            bad.write_text("{not-json\n")
            os.chmod(bad, 0o600)
            with self.assertRaises(forwarder.StartupError) as malformed:
                forwarder.open_mission_log(str(bad), settings)
            self.assertIn("malformed", str(malformed.exception))
            hidden = tmp / "hidden"
            hidden.write_bytes(b"")
            os.chmod(hidden, 0)
            try:
                with self.assertRaises(forwarder.StartupError) as unreadable:
                    forwarder.open_mission_log(str(hidden), settings)
                self.assertIn("unreadable", str(unreadable.exception))
            finally:
                os.chmod(hidden, 0o600)
            real = tmp / "real"
            real.write_bytes(b"")
            os.chmod(real, 0o600)
            link = tmp / "link"
            link.symlink_to(real)
            with self.assertRaises(forwarder.StartupError) as symlink:
                forwarder.open_mission_log(str(link), settings)
            self.assertIn("symlink", str(symlink.exception))
            wrong = forwarder.Settings(
                listen_host="127.0.0.1",
                listen_port=9,
                path=PATH,
                model="grok-4.7",
                key=KEY,
                host_uid=0,
                upstream_ip="8.8.8.8",
                lookup_record=LOOKUP,
                mission_id="other-mission",
            )
            fresh = tmp / "fresh"
            first = forwarder.open_mission_log(str(fresh), settings)
            first.close()
            with self.assertRaises(forwarder.StartupError) as mismatch:
                forwarder.open_mission_log(str(fresh), wrong)
            self.assertIn("mission id does not match the log", str(mismatch.exception))
        finally:
            shutil.rmtree(tmp)

    def test_restart_row_on_every_reopen_round_trips_the_ip(self) -> None:
        tmp = Path(tempfile.mkdtemp())
        log = tmp / "mission.log"

        def settings(ip: str, lookup: str) -> forwarder.Settings:
            return forwarder.Settings(
                listen_host="127.0.0.1",
                listen_port=9,
                path=PATH,
                model="grok-4.7",
                key=KEY,
                host_uid=0,
                upstream_ip=ip,
                lookup_record=lookup,
                mission_id="mission-1",
            )

        try:
            first = forwarder.open_mission_log(str(log), settings("127.0.0.1", "lookup-A"))
            first.close()
            second = forwarder.open_mission_log(str(log), settings("1.1.1.1", "lookup-B"))
            second.close()
            third = forwarder.open_mission_log(str(log), settings("127.0.0.1", "lookup-A"))
            try:
                self.assertEqual(third.reserved, 0)
                restarts = [row for row in log_rows(log) if row["kind"] == "restart"]
                self.assertEqual([row["upstream_ip"] for row in restarts], ["1.1.1.1", "127.0.0.1"])
                self.assertEqual(restarts[-1]["lookup_record"], "lookup-A")
                self.assertEqual(restarts[0]["lookup_record"], "lookup-B")
                self.assertEqual(restarts[-1]["forwarder_sha256"], forwarder.forwarder_sha256())
            finally:
                third.close()
        finally:
            shutil.rmtree(tmp)

    def test_a_mission_log_refuses_another_upstream_host(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            log = str(Path(tmp) / "mission.log")
            settings = forwarder.Settings(
                listen_host="127.0.0.1",
                listen_port=9,
                path=PATH,
                model="grok-4.7",
                key=KEY,
                host_uid=0,
                upstream_ip="127.0.0.1",
                lookup_record=LOOKUP,
                mission_id="mission-1",
            )
            forwarder.open_mission_log(log, settings).close()
            settings.sni = "opencode.ai"
            with self.assertRaisesRegex(forwarder.StartupError, "does not match"):
                forwarder.open_mission_log(log, settings)

    def test_readme_receipt_is_this_forwarder(self) -> None:
        self.assertIn(forwarder.forwarder_sha256(), (HERE / "README.md").read_text())

    def test_fifo_key_is_refused_without_blocking(self) -> None:
        tmp = Path(tempfile.mkdtemp())
        fifo = tmp / "key"
        os.mkfifo(fifo)
        try:
            started = time.monotonic()
            with self.assertRaises(forwarder.StartupError) as exc:
                forwarder.read_key_file(str(fifo))
            self.assertLess(time.monotonic() - started, 1)
            self.assertIn("regular file", str(exc.exception))
        finally:
            shutil.rmtree(tmp)

    def test_listen_port_in_use_is_named(self) -> None:
        held = socket.socket()
        held.bind(("127.0.0.1", 0))
        port = held.getsockname()[1]
        tmp = Path(tempfile.mkdtemp())
        key_path = tmp / "key"
        key_path.write_bytes(KEY)
        os.chmod(key_path, 0o600)
        try:
            code, _out, err = run_cli([
                "--listen", f"127.0.0.1:{port}",
                "--path", PATH,
                "--key-file", str(key_path),
                "--host-uid", "0",
                "--upstream-host", "api.x.ai",
                "--upstream-ip", "8.8.8.8",
                "--lookup-record", LOOKUP,
                "--mission-id", "mission-1",
                "--log", str(tmp / "mission.log"),
            ])
            self.assertEqual(code, 1)
            self.assertIn("listen port is in use", err)
        finally:
            held.close()
            shutil.rmtree(tmp)


class TestProxy(unittest.TestCase):
    def setUp(self) -> None:
        self.h = Harness()

    def tearDown(self) -> None:
        harness = getattr(self, "h", None)
        if harness is not None:
            harness.stop()

    def test_strips_client_auth_and_records_exchange(self) -> None:
        body = chat_body()
        upstream_body = b'{"ok":true}'
        captured = []

        def handler(tls):
            captured.append(read_request(tls))
            raw = (
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: "
                + str(len(upstream_body)).encode()
                + b"\r\n\r\n"
                + upstream_body
            )
            tls.sendall(raw)
            clean_close(tls)

        self.h.stub.handler = handler
        extra = (
            "Cookie: session=client-cookie",
            "X-Api-Key: client-x-api-key",
            "Api-Key: client-api-key",
            "Proxy-Authorization: Basic client-proxy",
            "Upgrade: websocket",
        )
        sock = self.h.connect()
        sock.sendall(http_request(body, extra=extra))
        data = read_all(sock)
        sock.close()
        head, resp = split_http(data)
        self.assertIn(b"Content-Length: " + str(len(upstream_body)).encode(), head)
        self.assertNotIn(b"Transfer-Encoding:", head)
        self.assertIn(b"Connection: close", head)
        self.assertEqual(resp, upstream_body)
        raw = captured[0]
        self.assertTrue(raw.startswith(b"POST /v1/chat/completions HTTP/1.1\r\n"), raw[:80])
        self.assertNotIn(b"x-opencode-session", raw)
        self.assertIn(b"Host: api.x.ai\r\n", raw)
        self.assertIn(b"Authorization: Bearer " + KEY + b"\r\n", raw)
        self.assertNotIn(b"Bearer unused", raw)
        self.assertNotIn(b"127.0.0.1", raw)
        self.assertNotIn(b"client-cookie", raw)
        self.assertNotIn(b"client-x-api-key", raw)
        self.assertNotIn(b"client-api-key", raw)
        self.assertNotIn(b"client-proxy", raw)
        self.assertNotIn(b"websocket", raw)
        self.assertEqual(raw.lower().count(b"authorization:"), 1)
        self.assertIn(body, raw)
        self.assertEqual(self.h.patch.calls, [("127.0.0.1", 443)])
        self.assertIn("api.x.ai", self.h.stub.sni)
        rows = log_rows(self.h.log_path)
        self.assertEqual(rows[0]["label"], forwarder.LABEL)
        self.assertEqual(rows[0]["lookup_record"], LOOKUP)
        self.assertEqual(rows[0]["sni"], "api.x.ai")
        self.assertEqual(rows[0]["upstream_path"], "/v1/chat/completions")
        self.assertEqual(rows[0]["path"], PATH)
        self.assertEqual(rows[0]["model"], "grok-4.7")
        self.assertEqual(rows[0]["forwarder_sha256"], forwarder.forwarder_sha256())
        self.assertEqual(rows[0]["caps_requests"], 40)
        exchange = next(row for row in rows if row["kind"] == "exchange")
        self.assertEqual(exchange["outcome"], "ok")
        self.assertEqual(exchange["request_sha256"], hashlib.sha256(body).hexdigest())
        self.assertEqual(exchange["response_sha256"], hashlib.sha256(resp).hexdigest())
        self.assertEqual(exchange["request_bytes"], len(body))
        self.assertEqual(exchange["response_bytes"], len(resp))
        der = ssl.PEM_cert_to_DER_cert((CERTS["dir"] / "good.crt").read_text())
        self.assertEqual(exchange["cert_sha256"], hashlib.sha256(der).hexdigest())
        log_bytes = self.h.log_path.read_bytes()
        for secret in (KEY, b"Bearer unused", b"BODYMARKER-do-not-log", b"client-cookie"):
            self.assertNotIn(secret, log_bytes)
        self.assertEqual(stat.S_IMODE(self.h.log_path.stat().st_mode), 0o600)

    def test_opencode_host_gets_its_own_path_name_and_log(self) -> None:
        self.h.stop()
        self.h = Harness(cert="opencode", host="opencode.ai")
        captured = []

        def handler(tls):
            captured.append(read_request(tls))
            tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
            clean_close(tls)

        self.h.stub.handler = handler
        sock = self.h.connect()
        extra = ("User-Agent: OpenAI/JS 6.1", "x-opencode-session: from-the-client")
        sock.sendall(http_request(chat_body(), extra=extra))
        _head, resp = split_http(read_all(sock))
        self.assertEqual(resp, b"ok")
        raw = captured[0]
        self.assertTrue(
            raw.startswith(b"POST /inference/go/openai/v1/chat/completions HTTP/1.1\r\n"), raw[:80]
        )
        self.assertIn(b"Host: opencode.ai\r\n", raw)
        self.assertNotIn(b"api.x.ai", raw)
        self.assertEqual(raw.lower().count(b"\r\nuser-agent:"), 1)
        self.assertIn(b"User-Agent: switchyard-model-forwarder/1.0\r\n", raw)
        session = "ses_" + hashlib.sha256(b"mission-1").hexdigest()[:32]
        self.assertIn(f"\r\nx-opencode-session: {session}\r\n".encode(), raw)
        self.assertEqual(raw.lower().count(b"x-opencode-session:"), 1)
        self.assertNotIn(b"mission-1", raw)
        self.assertEqual(self.h.stub.sni, ["opencode.ai"])
        header, *_rest, exchange = log_rows(self.h.log_path)
        self.assertEqual(header["sni"], "opencode.ai")
        self.assertEqual(header["path"], PATH)
        self.assertEqual(header["upstream_path"], "/inference/go/openai/v1/chat/completions")
        self.assertEqual((exchange["outcome"], exchange["path"]), ("ok", PATH))

    def test_the_other_providers_certificate_never_gets_the_key(self) -> None:
        self.h.stop()
        self.h = Harness(cert="good", host="opencode.ai")
        seen = []

        def handler(tls):
            tls.settimeout(1)
            try:
                seen.append(read_request(tls))
            except (socket.timeout, ssl.SSLError, OSError):
                seen.append(b"")

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.sendall(http_request(chat_body()))
        self.assertIn(b"HTTP/1.1 502", read_all(sock))
        self.assertNotIn(KEY, b"".join(seen))
        self.assertIsNone(log_rows(self.h.log_path)[-1]["cert_sha256"])

    def test_half_close_still_returns_the_response(self) -> None:
        payload = b"data: after-half-close\n\n"
        framed = chunk(payload) + b"0\r\n\r\n"

        def handler(tls):
            read_request(tls)
            tls.sendall(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n"
                b"Transfer-Encoding: chunked\r\n\r\n" + framed
            )
            clean_close(tls)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.sendall(http_request(chat_body()))
        sock.shutdown(socket.SHUT_WR)
        data = read_all(sock)
        _head, body = split_http(data)
        self.assertIn(payload, body)
        decoded, complete = decode_chunked(body)
        self.assertTrue(complete)
        self.assertEqual(decoded, payload)
        self.assertNotIn(b": ping", data)
        self.assertEqual(body, framed)

    def test_close_delimited_upstream_is_chunked(self) -> None:
        payload = b"hello-done"

        def handler(tls):
            read_request(tls)
            tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n" + payload)
            clean_close(tls)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.sendall(http_request(chat_body()))
        data = read_all(sock)
        head, body = split_http(data)
        self.assertIn(b"Transfer-Encoding: chunked", head)
        self.assertNotIn(b"Content-Length:", head)
        self.assertIn(b"Connection: close", head)
        decoded, complete = decode_chunked(body)
        self.assertTrue(complete)
        self.assertEqual(decoded, payload)

    def test_upstream_cut_is_incomplete_chunked(self) -> None:
        payload = b"hello-partial"
        seen = threading.Event()

        def handler(tls):
            read_request(tls)
            tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n" + payload)
            if not seen.wait(3):
                raise TimeoutError("client never saw the partial body")
            cut_tls(tls)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.sendall(http_request(chat_body()))
        data = b""
        while payload not in data:
            piece = sock.recv(4096)
            if not piece:
                self.fail(f"eof before payload: {data!r}")
            data += piece
        seen.set()
        sock.settimeout(3)
        data += read_all(sock)
        head, body = split_http(data)
        self.assertIn(b"Transfer-Encoding: chunked", head)
        self.assertIn(payload, body)
        _decoded, complete = decode_chunked(body)
        self.assertFalse(complete)
        self.assertNotIn(b"\r\n0\r\n", body)
        rows = log_rows(self.h.log_path)
        self.assertEqual(rows[-1]["outcome"], "upstream_error")

    def test_local_refusals_do_not_reach_upstream(self) -> None:
        cases = [
            (b"GET " + PATH.encode() + b" HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\n\r\n{}", b"405"),
            (http_request(chat_body(), path="/v1/other"), b"404"),
            (http_request(chat_body(), path="//v1/chat/completions"), b"404"),
            (http_request(chat_body(), path=PATH + "?x=1"), b"404"),
            (b"POST " + PATH.encode() + b" HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n", b"411"),
            (
                b"POST " + PATH.encode() + b" HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\n\r\n",
                b"411",
            ),
            (http_request(b"{"), b"400"),
            (http_request(b'{"model":"other","stream":true}'), b"400"),
        ]
        for raw, status in cases:
            sock = self.h.connect()
            sock.settimeout(2)
            sock.sendall(raw)
            try:
                data = read_all(sock)
            except socket.timeout:
                self.fail(f"no response for {status}")
            self.assertIn(b"HTTP/1.1 " + status, data)
            self.assertIn(b"Connection: close", data)
        huge = (
            b"POST " + PATH.encode() + b" HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: "
            + str(forwarder.MAX_REQUEST_BYTES + 1).encode()
            + b"\r\nConnection: close\r\n\r\n"
        )
        sock = self.h.connect()
        sock.settimeout(2)
        sock.sendall(huge)
        try:
            data = read_all(sock)
        except socket.timeout:
            self.fail("413 read the body")
        self.assertIn(b"HTTP/1.1 413", data)
        self.assertEqual(self.h.stub.accepts, 0)
        outcomes = [row["outcome"] for row in log_rows(self.h.log_path) if row["kind"] == "exchange"]
        self.assertNotIn("ok", outcomes)

    def test_redirect_is_502_and_not_followed(self) -> None:
        def handler(tls):
            read_request(tls)
            tls.sendall(
                b"HTTP/1.1 302 Found\r\nLocation: https://evil.example/steal\r\nContent-Length: 0\r\n\r\n"
            )
            clean_close(tls)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.sendall(http_request(chat_body()))
        data = read_all(sock)
        self.assertIn(b"HTTP/1.1 502", data)
        self.assertNotIn(b"evil.example", data)
        self.assertEqual(len(self.h.patch.calls), 1)
        self.assertNotIn(b"evil.example", self.h.log_path.read_bytes())
        self.assertEqual(log_rows(self.h.log_path)[-1]["outcome"], "redirect_refused")

    def test_content_length_over_cap_is_502(self) -> None:
        marker = b"OVERSIZE-MARKER"

        def handler(tls):
            read_request(tls)
            tls.sendall(
                b"HTTP/1.1 200 OK\r\nContent-Length: "
                + str(forwarder.MAX_RESPONSE_BYTES + 1).encode()
                + b"\r\n\r\n"
                + marker
            )
            clean_close(tls)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.sendall(http_request(chat_body()))
        data = read_all(sock)
        self.assertIn(b"HTTP/1.1 502", data)
        self.assertNotIn(marker, data)
        self.assertEqual(log_rows(self.h.log_path)[-1]["outcome"], "response_cap")

    def test_streamed_over_cap_has_no_terminator(self) -> None:
        marker = b"OVERFLOWMARKER"
        payload = b"A" * forwarder.MAX_RESPONSE_BYTES + marker

        def handler(tls):
            read_request(tls)
            tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\r\n" + payload)
            clean_close(tls)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.settimeout(10)
        sock.sendall(http_request(chat_body()))
        data = read_all(sock)
        _head, body = split_http(data)
        self.assertNotIn(marker, data)
        _decoded, complete = decode_chunked(body)
        self.assertFalse(complete)
        self.assertEqual(log_rows(self.h.log_path)[-1]["outcome"], "response_cap")

    def test_chunks_arrive_incrementally(self) -> None:
        first = b"data: one\n\n" + (b"A" * 2048)
        second = b"data: two\n\n"
        state = {"second": False}

        def handler(tls):
            read_request(tls)
            tls.sendall(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n"
                + chunk(first)
            )
            time.sleep(1.0)
            state["second"] = True
            tls.sendall(chunk(second) + b"0\r\n\r\n")
            clean_close(tls)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.settimeout(5)
        sock.sendall(http_request(chat_body()))
        data = b""
        while first not in data:
            piece = sock.recv(8192)
            if not piece:
                self.fail(f"eof before first chunk: {data[:80]!r}")
            data += piece
        seen = time.monotonic()
        self.assertFalse(state["second"])
        while second not in data:
            data += sock.recv(8192)
        self.assertGreaterEqual(time.monotonic() - seen, 0.6)
        self.assertNotIn(b": ping", data)
        self.assertNotIn(b": heartbeat", data)

    def test_one_request_per_connection(self) -> None:
        def handler(tls):
            read_request(tls)
            tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
            clean_close(tls)

        self.h.stub.handler = handler
        body = chat_body()
        first = http_request(body)
        second = http_request(body)
        sock = self.h.connect()
        sock.sendall(first + second)
        data = read_all(sock)
        self.assertEqual(data.count(b"HTTP/1.1 "), 1)
        self.assertIn(b"Connection: close", data)
        self.assertEqual(self.h.stub.accepts, 1)

    def test_wrong_hostname_does_not_send_the_key(self) -> None:
        self.h.stop()
        self.h = Harness(cert="bad")
        seen = []

        def handler(tls):
            tls.settimeout(1)
            try:
                seen.append(read_request(tls))
            except (socket.timeout, ssl.SSLError, OSError):
                seen.append(b"")

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.sendall(http_request(chat_body()))
        data = read_all(sock)
        self.assertIn(b"HTTP/1.1 502", data)
        blob = b"".join(seen)
        self.assertNotIn(KEY, blob)
        self.assertNotIn(b"Bearer unused", blob)
        self.assertNotIn(KEY, self.h.log_path.read_bytes())
        self.assertEqual(log_rows(self.h.log_path)[-1]["outcome"], "upstream_error")
        self.assertIsNone(log_rows(self.h.log_path)[-1]["cert_sha256"])

    def test_restart_at_40_is_429_without_upstream(self) -> None:
        self.h.stop()
        rows = [reserve_row(i) for i in range(1, 41)]
        self.h = Harness(exchanges=rows)
        sock = self.h.connect()
        sock.sendall(http_request(chat_body()))
        data = read_all(sock)
        self.assertIn(b"HTTP/1.1 429", data)
        self.assertEqual(self.h.stub.accepts, 0)
        self.assertEqual(log_rows(self.h.log_path)[-1]["outcome"], "429")
        self.assertEqual(log_rows(self.h.log_path)[-1]["seq"], 41)

    def test_refusal_does_not_consume_a_logged_slot(self) -> None:
        self.h.stop()
        self.h = Harness(exchanges=[reserve_row(i) for i in range(1, 40)])
        sock = self.h.connect()
        sock.sendall(http_request(b'{"model":"nope"}'))
        data = read_all(sock)
        self.assertIn(b"HTTP/1.1 400", data)
        self.assertEqual(self.h.stub.accepts, 0)

        def handler(tls):
            read_request(tls)
            tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
            clean_close(tls)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.sendall(http_request(chat_body()))
        data = read_all(sock)
        self.assertIn(b"HTTP/1.1 200", data)
        self.assertEqual(self.h.stub.accepts, 1)

    def test_forty_then_forty_first_is_429(self) -> None:
        def handler(tls):
            raw = read_request(tls)
            with self.h.stub.lock:
                self.h.stub.requests.append(raw)
            tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
            clean_close(tls)

        self.h.stub.handler = handler
        body = chat_body()
        for _ in range(40):
            sock = self.h.connect()
            sock.sendall(http_request(body))
            data = read_all(sock)
            self.assertIn(b"HTTP/1.1 200", data)
            sock.close()
        self.assertEqual(self.h.stub.accepts, 40)
        sock = self.h.connect()
        sock.sendall(http_request(body))
        data = read_all(sock)
        self.assertIn(b"HTTP/1.1 429", data)
        self.assertEqual(self.h.stub.accepts, 40)
        for raw in self.h.stub.requests:
            self.assertNotIn(b"Bearer unused", raw)
            self.assertIn(KEY, raw)

    def _chunked_ok(self, after) -> None:
        payload = b"data: finished\n\n"
        framed = chunk(payload) + b"0\r\n\r\n"

        def handler(tls):
            read_request(tls)
            tls.sendall(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n"
                b"Transfer-Encoding: chunked\r\n\r\n" + framed
            )
            after(tls)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.settimeout(2)
        sock.sendall(http_request(chat_body()))
        data = read_all(sock)
        _head, body = split_http(data)
        decoded, complete = decode_chunked(body)
        self.assertTrue(complete)
        self.assertEqual(decoded, payload)
        self.assertEqual(log_rows(self.h.log_path)[-1]["outcome"], "ok")

    def test_p4_chunked_reply_ends_without_upstream_close(self) -> None:
        self._chunked_ok(lambda tls: time.sleep(30))

    def test_p5_ragged_fin_after_chunked_reply_is_ok(self) -> None:
        self._chunked_ok(ragged_close)

    def test_keepalive_sockopts_are_5_5_2(self) -> None:
        held = threading.Event()
        release = threading.Event()

        def handler(tls):
            read_request(tls)
            held.set()
            release.wait(5)
            tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
            clean_close(tls)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.sendall(http_request(chat_body()))
        self.assertTrue(held.wait(3))
        try:
            with self.h.httpd.active_lock:
                peers = [
                    item
                    for item in self.h.httpd.active
                    if _same_peer(item, sock.getsockname())
                ]
            self.assertEqual(len(peers), 1)
            peer = peers[0]
            self.assertEqual(peer.getsockopt(socket.SOL_SOCKET, socket.SO_KEEPALIVE), 1)
            self.assertEqual(peer.getsockopt(socket.IPPROTO_TCP, socket.TCP_KEEPIDLE), 5)
            self.assertEqual(peer.getsockopt(socket.IPPROTO_TCP, socket.TCP_KEEPINTVL), 5)
            self.assertEqual(peer.getsockopt(socket.IPPROTO_TCP, socket.TCP_KEEPCNT), 2)
        finally:
            release.set()
        read_all(sock)

    def test_half_closed_oobinline_stream_is_exact(self) -> None:
        # 13 one-second gaps: a healthy half-closed stream longer than 12 s.
        chunks = [f"data: {i:02d}\n\n".encode() for i in range(14)]
        framed = b"".join(chunk(part) for part in chunks) + b"0\r\n\r\n"

        def handler(tls):
            read_request(tls)
            tls.sendall(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n"
                b"Transfer-Encoding: chunked\r\n\r\n"
            )
            for part in chunks:
                tls.sendall(chunk(part))
                time.sleep(1.0)
            tls.sendall(b"0\r\n\r\n")
            clean_close(tls)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_OOBINLINE, 1)
        sock.settimeout(25)
        sock.sendall(http_request(chat_body()))
        sock.shutdown(socket.SHUT_WR)
        data = read_all(sock)
        _head, body = split_http(data)
        self.assertEqual(body, framed)
        decoded, complete = decode_chunked(body)
        self.assertTrue(complete)
        self.assertEqual(decoded, b"".join(chunks))
        self.assertEqual(log_rows(self.h.log_path)[-1]["outcome"], "ok")

    def test_idle_timeout_resets_after_each_chunk(self) -> None:
        # One chunk a second for 5 s, with the idle timeout patched to 3 s.
        # A single deadline would cut the stream; a per-read timeout does not.
        chunks = [f"data: {i}\n\n".encode() for i in range(5)]

        def handler(tls):
            read_request(tls)
            tls.sendall(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n"
                b"Transfer-Encoding: chunked\r\n\r\n"
            )
            for part in chunks:
                tls.sendall(chunk(part))
                time.sleep(1.0)
            tls.sendall(b"0\r\n\r\n")
            clean_close(tls)

        self.h.stub.handler = handler
        saved = forwarder.UPSTREAM_TIMEOUT_S
        forwarder.UPSTREAM_TIMEOUT_S = 3
        sock = self.h.connect()
        sock.settimeout(12)
        try:
            sock.sendall(http_request(chat_body()))
            data = read_all(sock)
        finally:
            forwarder.UPSTREAM_TIMEOUT_S = saved
        _head, body = split_http(data)
        decoded, complete = decode_chunked(body)
        self.assertTrue(complete)
        self.assertEqual(decoded, b"".join(chunks))
        self.assertEqual(log_rows(self.h.log_path)[-1]["outcome"], "ok")

    def test_chunked_and_content_length_hash_the_same_payload(self) -> None:
        payload = b"same-payload"
        mode = {"chunked": False}

        def handler(tls):
            read_request(tls)
            if mode["chunked"]:
                tls.sendall(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n"
                    b"Transfer-Encoding: chunked\r\n\r\n"
                    + chunk(payload[:4])
                    + chunk(payload[4:])
                    + b"0\r\n\r\n"
                )
            else:
                tls.sendall(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: "
                    + str(len(payload)).encode()
                    + b"\r\n\r\n"
                    + payload
                )
            clean_close(tls)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.sendall(http_request(chat_body()))
        read_all(sock)
        mode["chunked"] = True
        sock = self.h.connect()
        sock.sendall(http_request(chat_body()))
        read_all(sock)
        exchanges = [row for row in log_rows(self.h.log_path) if row["kind"] == "exchange"]
        self.assertEqual(len(exchanges), 2)
        expect = hashlib.sha256(payload).hexdigest()
        self.assertEqual(exchanges[0]["response_sha256"], expect)
        self.assertEqual(exchanges[1]["response_sha256"], expect)
        self.assertEqual(exchanges[0]["response_bytes"], len(payload))
        self.assertEqual(exchanges[1]["response_bytes"], len(payload))

    def test_chunk_declared_over_cap_is_cut_before_its_payload(self) -> None:
        # One chunk declares 1 GiB, then upstream streams 1.5 MiB of it and
        # stays open. The forwarder must cut at the size line, not buffer the
        # payload while each read restarts the idle clock.
        marker = b"OVERCAPCHUNK"
        held = threading.Event()

        def handler(tls):
            read_request(tls)
            try:
                tls.sendall(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n"
                    b"Transfer-Encoding: chunked\r\n\r\n"
                    + chunk(b"data: small\n\n")
                    + b"40000000\r\n"
                )
                for _ in range(24):
                    tls.sendall(marker + b"A" * (64 * 1024 - len(marker)))
            except OSError:
                return
            held.wait(8)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.settimeout(4)
        started = time.monotonic()
        try:
            sock.sendall(http_request(chat_body()))
            try:
                data = read_all(sock)
            except socket.timeout:
                self.fail("forwarder kept buffering an over-cap chunk")
            self.assertLess(time.monotonic() - started, 4)
        finally:
            held.set()
        _head, body = split_http(data)
        self.assertNotIn(marker, body)
        decoded, complete = decode_chunked(body)
        self.assertFalse(complete)
        self.assertEqual(decoded, b"data: small\n\n")
        row = log_rows(self.h.log_path)[-1]
        self.assertEqual(row["outcome"], "response_cap")
        self.assertEqual(row["response_bytes"], len(b"data: small\n\n"))
        self.assertEqual(row["response_sha256"], hashlib.sha256(b"data: small\n\n").hexdigest())

    def test_unterminated_chunk_size_line_is_bounded(self) -> None:
        # A chunk-size line that never ends is bad framing, and it must not
        # grow without bound while the idle clock keeps restarting.
        held = threading.Event()

        def handler(tls):
            read_request(tls)
            try:
                tls.sendall(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n"
                    b"Transfer-Encoding: chunked\r\n\r\n"
                )
                for _ in range(24):
                    tls.sendall(b"f" * (64 * 1024))
            except OSError:
                return
            held.wait(8)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.settimeout(4)
        try:
            sock.sendall(http_request(chat_body()))
            try:
                data = read_all(sock)
            except socket.timeout:
                self.fail("forwarder kept buffering an unterminated chunk-size line")
        finally:
            held.set()
        _head, body = split_http(data)
        self.assertEqual(body, b"")
        row = log_rows(self.h.log_path)[-1]
        self.assertEqual(row["outcome"], "upstream_error")
        self.assertEqual(row["response_bytes"], 0)

    def _trailer_exchange(self, section: bytes) -> tuple[bytes, dict]:
        # One small chunk, the last-chunk line, then `section` as the trailer
        # section, all in one write so its terminator can share a read with
        # the bytes that cross the limit.
        def handler(tls):
            read_request(tls)
            try:
                tls.sendall(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n"
                    b"Transfer-Encoding: chunked\r\n\r\n"
                    + chunk(b"data: small\n\n")
                    + b"0\r\n"
                    + section
                )
            except OSError:
                return

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.settimeout(8)
        sock.sendall(http_request(chat_body()))
        _head, body = split_http(read_all(sock))
        return body, log_rows(self.h.log_path)[-1]

    def test_trailer_section_over_the_limit_is_refused_with_its_terminator(self) -> None:
        # The terminator arrives in the same read that crosses the limit. The
        # section must still be measured before any of it is forwarded.
        section = b"X-Pad: " + b"a" * 73000 + b"\r\n\r\n"
        body, row = self._trailer_exchange(section)
        self.assertNotIn(b"X-Pad", body)
        decoded, complete = decode_chunked(body)
        self.assertFalse(complete)
        self.assertEqual(decoded, b"data: small\n\n")
        self.assertEqual(row["outcome"], "upstream_error")
        self.assertEqual(row["response_bytes"], len(b"data: small\n\n"))

    def test_trailer_section_limit_is_exact(self) -> None:
        # The section is the trailer fields plus the empty line that ends
        # them. The last-chunk line's own allowance is not lent to it.
        limit = forwarder.CHUNK_TRAILER_MAX
        fits = b"X-Pad: " + b"a" * (limit - 11) + b"\r\n\r\n"
        self.assertEqual(len(fits), limit)
        body, row = self._trailer_exchange(fits)
        self.assertEqual(row["outcome"], "ok")
        self.assertTrue(body.endswith(b"0\r\n" + fits))

        over = b"X-Pad: " + b"a" * (limit - 10) + b"\r\n\r\n"
        self.assertEqual(len(over), limit + 1)
        body, row = self._trailer_exchange(over)
        self.assertEqual(row["outcome"], "upstream_error")
        self.assertNotIn(b"X-Pad", body)
        self.assertFalse(decode_chunked(body)[1])

    def test_partial_chunk_payload_streams_before_the_chunk_ends(self) -> None:
        # Half of one 32 KiB chunk, a pause, then the rest. The first half
        # must reach the client during the pause.
        first = b"F" * (16 * 1024)
        second = b"S" * (16 * 1024)
        state = {"second": False}

        def handler(tls):
            read_request(tls)
            tls.sendall(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n"
                b"Transfer-Encoding: chunked\r\n\r\n"
                + f"{len(first) + len(second):x}\r\n".encode()
                + first
            )
            time.sleep(1.5)
            state["second"] = True
            tls.sendall(second + b"\r\n0\r\n\r\n")
            clean_close(tls)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.settimeout(5)
        sock.sendall(http_request(chat_body()))
        data = b""
        while first not in data:
            try:
                piece = sock.recv(65536)
            except socket.timeout:
                self.fail("the first half of the chunk was held back")
            if not piece:
                self.fail(f"eof before the first half: {data[:80]!r}")
            data += piece
        self.assertFalse(state["second"])
        data += read_all(sock)
        _head, body = split_http(data)
        decoded, complete = decode_chunked(body)
        self.assertTrue(complete)
        self.assertEqual(decoded, first + second)
        row = log_rows(self.h.log_path)[-1]
        self.assertEqual(row["outcome"], "ok")
        self.assertEqual(row["response_bytes"], len(first) + len(second))
        self.assertEqual(row["response_sha256"], hashlib.sha256(first + second).hexdigest())

    def test_client_write_failure_keeps_relay_progress(self) -> None:
        # The client stops accepting partway through the body. The receipt
        # must count the payload bytes the client socket accepted, keep the
        # upstream status, and no second HTTP response may follow the head.
        part_a = b"a" * 4000
        part_b = b"b" * 4000
        upstream = {
            "chunked": b"Transfer-Encoding: chunked\r\n\r\n" + chunk(part_a) + chunk(part_b) + b"0\r\n\r\n",
            "content-length": b"Content-Length: 8000\r\n\r\n" + part_a + part_b,
            "close": b"\r\n" + part_a + part_b,
        }
        for mode, budget in (
            ("chunked", 6000),
            ("content-length", 6000),
            ("close", 6000),
            ("chunked", 4150),
            ("chunked", 20),
        ):
            with self.subTest(mode=mode, budget=budget):
                tail = upstream[mode]

                def handler(tls, tail=tail):
                    read_request(tls)
                    try:
                        tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n" + tail)
                        clean_close(tls)
                    except OSError:
                        pass

                self.h.stub.handler = handler
                client = BudgetClient(budget)
                try:
                    forwarder.handle_exchange(fake_handler(self.h.httpd, client, chat_body()))
                finally:
                    client.close()
                accepted = bytes(client.accepted)
                offered = bytes(client.offered)
                self.assertEqual(offered.count(b"HTTP/1.1 "), 1, offered[:200])
                self.assertNotIn(b"HTTP/1.1 502", offered)
                head, sep, body = accepted.partition(b"\r\n\r\n")
                if not sep:
                    body = b""
                expect = body if mode == "content-length" else deframe_partial(body)
                self.assertLess(len(expect), len(part_a) + len(part_b))
                row = log_rows(self.h.log_path)[-1]
                self.assertEqual(row["kind"], "exchange")
                self.assertEqual(row["status"], 200)
                self.assertEqual(row["outcome"], "upstream_error")
                self.assertEqual(row["response_bytes"], len(expect))
                self.assertEqual(row["response_sha256"], hashlib.sha256(expect).hexdigest())

    def test_allowlist_drops_proxy_and_api_key_headers(self) -> None:
        captured = []

        def handler(tls):
            captured.append(read_request(tls))
            tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
            clean_close(tls)

        self.h.stub.handler = handler
        extra = (
            "Proxy-Authorization: Basic client-proxy",
            "X-Api-Key: client-x-api-key",
            "Api-Key: client-api-key",
            "Cookie: session=client-cookie",
            "X-Goog-Api-Key: goog-secret",
            "Proxy-Connection: keep-alive",
            "Expect: 100-continue",
            "Connection: close, X-Hop",
            "X-Hop: hop-secret",
            "Forwarded: for=evil",
            "Host: evil.example",
            "Accept: text/event-stream",
            "User-Agent: pi-ai",
        )
        sock = self.h.connect()
        sock.sendall(http_request(chat_body(), extra=extra))
        read_all(sock)
        raw = captured[0]
        self.assertIn(b"Host: api.x.ai\r\n", raw)
        self.assertIn(b"Authorization: Bearer " + KEY + b"\r\n", raw)
        self.assertIn(b"Accept: text/event-stream\r\n", raw)
        self.assertIn(b"User-Agent: pi-ai\r\n", raw)
        self.assertIn(b"Content-Type: application/json\r\n", raw)
        for secret in (
            b"Bearer unused",
            b"client-proxy",
            b"client-x-api-key",
            b"client-api-key",
            b"client-cookie",
            b"goog-secret",
            b"Proxy-Connection",
            b"100-continue",
            b"hop-secret",
            b"X-Hop",
            b"for=evil",
            b"evil.example",
        ):
            self.assertNotIn(secret, raw)

    def test_upstream_100_then_200_is_local_502(self) -> None:
        marker = b"UPSTREAM200BODY"

        def handler(tls):
            read_request(tls)
            tls.sendall(
                b"HTTP/1.1 100 Continue\r\n\r\n"
                b"HTTP/1.1 200 OK\r\nContent-Length: "
                + str(len(marker)).encode()
                + b"\r\n\r\n"
                + marker
            )
            clean_close(tls)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.sendall(http_request(chat_body()))
        data = read_all(sock)
        self.assertIn(b"HTTP/1.1 502", data)
        self.assertNotIn(marker, data)
        self.assertEqual(log_rows(self.h.log_path)[-1]["outcome"], "502")

    def test_duplicate_model_and_stream_false_are_400(self) -> None:
        for body in (
            b'{"model":"other","model":"grok-4.7","stream":true}',
            b'{"model":"grok-4.7","stream":false}',
            b'{"model":"grok-4.7","stream":true,"n":1,"n":2}',
            b'{"model":"grok-4.7"}',
        ):
            sock = self.h.connect()
            sock.sendall(http_request(body))
            data = read_all(sock)
            self.assertIn(b"HTTP/1.1 400", data)
        self.assertEqual(self.h.stub.accepts, 0)

    def test_p9_new_ip_keeps_the_count(self) -> None:
        def handler(tls):
            read_request(tls)
            tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
            clean_close(tls)

        self.h.stub.handler = handler
        sock = self.h.connect()
        sock.sendall(http_request(chat_body()))
        read_all(sock)
        snapshot = self.h.log_path.read_bytes()
        self.h.stop()
        self.h = None
        root = Path(tempfile.mkdtemp())
        log = root / "mission.log"
        log.write_bytes(snapshot)
        os.chmod(log, 0o600)
        settings = forwarder.Settings(
            listen_host="127.0.0.1",
            listen_port=9,
            path=PATH,
            model="grok-4.7",
            key=KEY,
            host_uid=0,
            upstream_ip="1.1.1.1",
            lookup_record=LOOKUP,
            mission_id="mission-1",
        )
        mission = forwarder.open_mission_log(str(log), settings)
        try:
            self.assertEqual(mission.reserved, 1)
            rows = log_rows(log)
            self.assertTrue(any(row.get("kind") == "restart" and row.get("upstream_ip") == "1.1.1.1" for row in rows))
        finally:
            mission.close()
            shutil.rmtree(root)
        self.h = None


class TestSubprocess(unittest.TestCase):
    def test_p8_sigkill_leaves_the_reserve(self) -> None:
        root = Path(tempfile.mkdtemp(prefix="fwd-kill-"))
        key_path = root / "key"
        key_path.write_bytes(KEY)
        os.chmod(key_path, 0o600)
        env = {
            "PATH": os.environ.get("PATH", ""),
            "HOME": os.environ.get("HOME", ""),
            "LANG": os.environ.get("LANG", "C.UTF-8"),
            "FORWARDER_TEST_CHILD": "killreserve",
            "PYTHONDONTWRITEBYTECODE": "1",
        }
        proc = subprocess.Popen(
            [sys.executable, str(HERE / "test_forwarder.py"), str(root), str(CERTS["dir"])],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
        )
        try:
            assert proc.stdout is not None
            line = proc.stdout.readline().decode()
            self.assertTrue(line.startswith("GOT"), line)
            os.kill(proc.pid, signal_kill())
            proc.wait(timeout=3)
            settings = forwarder.Settings(
                listen_host="127.0.0.1",
                listen_port=9,
                path=PATH,
                model="grok-4.7",
                key=KEY,
                host_uid=0,
                upstream_ip="127.0.0.1",
                lookup_record=LOOKUP,
                mission_id="mission-1",
            )
            mission = forwarder.open_mission_log(str(root / "mission.log"), settings)
            try:
                self.assertEqual(mission.reserved, 1)
            finally:
                mission.close()
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=3)
            if proc.stdout is not None:
                proc.stdout.close()
            if proc.stderr is not None:
                proc.stderr.close()
            shutil.rmtree(root, ignore_errors=True)

    def test_streams_and_log_do_not_contain_the_key(self) -> None:
        root = Path(tempfile.mkdtemp(prefix="fwd-child-"))
        key_path = root / "key"
        key_path.write_bytes(KEY)
        os.chmod(key_path, 0o600)
        env = {
            "PATH": os.environ.get("PATH", ""),
            "HOME": os.environ.get("HOME", ""),
            "LANG": os.environ.get("LANG", "C.UTF-8"),
            "FORWARDER_TEST_CHILD": "proxy",
            "PYTHONDONTWRITEBYTECODE": "1",
        }
        try:
            proc = subprocess.run(
                [sys.executable, str(HERE / "test_forwarder.py"), str(root), str(CERTS["dir"])],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                env=env,
                timeout=20,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr.decode(errors="replace"))
            for blob in (proc.stdout, proc.stderr, (root / "mission.log").read_bytes()):
                self.assertNotIn(KEY, blob)
                self.assertNotIn(b"Bearer unused", blob)
                self.assertNotIn(b"BODYMARKER-do-not-log", blob)
            capture = (root / "capture").read_bytes()
            self.assertIn(KEY, capture)
            self.assertNotIn(b"Bearer unused", capture)
            self.assertIn(b"Host: api.x.ai", capture)
        finally:
            shutil.rmtree(root, ignore_errors=True)

    def _hold(self, sig: int) -> tuple[subprocess.Popen, socket.socket]:
        root = Path(tempfile.mkdtemp(prefix="fwd-hold-"))
        key_path = root / "key"
        key_path.write_bytes(KEY)
        os.chmod(key_path, 0o600)
        env = {
            "PATH": os.environ.get("PATH", ""),
            "HOME": os.environ.get("HOME", ""),
            "LANG": os.environ.get("LANG", "C.UTF-8"),
            "FORWARDER_TEST_CHILD": "hold",
            "PYTHONDONTWRITEBYTECODE": "1",
        }
        proc = subprocess.Popen(
            [sys.executable, str(HERE / "test_forwarder.py"), str(root), str(CERTS["dir"])],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
        )
        assert proc.stdout is not None
        line = proc.stdout.readline().decode()
        self.assertTrue(line.startswith("PORT "), line)
        port = int(line.split()[1])
        sock = socket.create_connection(("127.0.0.1", port), timeout=5)
        sock.settimeout(5)
        sock.sendall(http_request(chat_body()))
        data = b""
        while b"partial-chunk" not in data:
            piece = sock.recv(4096)
            if not piece:
                self.fail("eof before partial chunk")
            data += piece
        os.kill(proc.pid, sig)
        return proc, sock

    def test_kill_mid_stream_eof_is_prompt(self) -> None:
        proc, sock = self._hold(signal_kill())
        try:
            sock.settimeout(2)
            started = time.monotonic()
            try:
                while sock.recv(4096):
                    pass
            except OSError:
                pass
            self.assertLess(time.monotonic() - started, 2)
        finally:
            sock.close()
            proc.wait(timeout=3)
            if proc.stdout is not None:
                proc.stdout.close()
            if proc.stderr is not None:
                proc.stderr.close()

    def test_sigterm_shuts_down(self) -> None:
        proc, sock = self._hold(signal_term())
        try:
            sock.settimeout(2)
            started = time.monotonic()
            try:
                while sock.recv(4096):
                    pass
            except OSError:
                pass
            self.assertLess(time.monotonic() - started, 2)
            code = proc.wait(timeout=3)
            self.assertEqual(code, 0)
        finally:
            sock.close()
            if proc.stdout is not None:
                proc.stdout.close()
            if proc.stderr is not None:
                proc.stderr.close()


def signal_kill() -> int:
    import signal

    return signal.SIGKILL


def signal_term() -> int:
    import signal

    return signal.SIGTERM


def _child_boot(root: Path, cert_dir: Path, handler):
    stub = TlsStub(cert_dir / "good.crt", cert_dir / "good.key")
    stub.handler = handler
    ctx = client_context(cert_dir / "ca.crt")
    settings = forwarder.Settings(
        listen_host="127.0.0.1",
        listen_port=0,
        path=PATH,
        model="grok-4.7",
        key=KEY,
        host_uid=0,
        upstream_ip="127.0.0.1",
        lookup_record=LOOKUP,
        mission_id="mission-1",
    )
    patch = DnsPatch(stub.port)
    patch.__enter__()
    mission = forwarder.open_mission_log(str(root / "mission.log"), settings)
    httpd = forwarder.build_server(settings, mission, ctx, allow_literal)
    return stub, patch, mission, httpd


def child_proxy() -> None:
    root = Path(sys.argv[1])
    cert_dir = Path(sys.argv[2])
    key = (root / "key").read_bytes()
    proc_blob = Path("/proc/self/cmdline").read_bytes() + Path("/proc/self/environ").read_bytes()
    if key in proc_blob:
        raise SystemExit(3)
    captured: list[bytes] = []

    def handler(tls):
        captured.append(read_request(tls))
        tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
        clean_close(tls)

    stub, _patch, _mission, httpd = _child_boot(root, cert_dir, handler)
    thread = threading.Thread(target=httpd.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
    thread.start()
    port = httpd.server_address[1]
    sock = socket.create_connection(("127.0.0.1", port), timeout=5)
    sock.sendall(http_request(chat_body()))
    read_all(sock)
    sock.close()
    (root / "capture").write_bytes(b"".join(captured))
    httpd.close_active()
    httpd.shutdown()
    httpd.server_close()
    stub.stop()
    print("DONE", flush=True)


def child_killreserve() -> None:
    root = Path(sys.argv[1])
    cert_dir = Path(sys.argv[2])

    def handler(tls):
        read_request(tls)
        print("GOT", flush=True)
        time.sleep(60)

    _stub, _patch, _mission, httpd = _child_boot(root, cert_dir, handler)
    thread = threading.Thread(
        target=httpd.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True
    )
    thread.start()
    port = httpd.server_address[1]
    sock = socket.create_connection(("127.0.0.1", port), timeout=5)
    sock.sendall(http_request(chat_body()))
    time.sleep(60)


def child_hold() -> None:
    root = Path(sys.argv[1])
    cert_dir = Path(sys.argv[2])

    def handler(tls):
        read_request(tls)
        tls.sendall(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n"
            b"Transfer-Encoding: chunked\r\n\r\n" + chunk(b"partial-chunk")
        )
        time.sleep(60)

    _stub, _patch, _mission, httpd = _child_boot(root, cert_dir, handler)
    forwarder.install_shutdown_signals(httpd)
    print(f"PORT {httpd.server_address[1]}", flush=True)
    httpd.serve_forever(poll_interval=0.1)


if __name__ == "__main__":
    kind = os.environ.get("FORWARDER_TEST_CHILD")
    if kind == "proxy":
        child_proxy()
    elif kind == "hold":
        child_hold()
    elif kind == "killreserve":
        child_killreserve()
    else:
        unittest.main(verbosity=2)
