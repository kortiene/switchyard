//! Observers for "a cancel is local" (#218): it looks up no name, makes no
//! network connection, opens no model key file and reaches no model endpoint.
//!
//! Four observers, each made to fire once before it is relied on
//! ([`Observers::start`]). A silent observer then means that nothing
//! happened, not that nothing was watched.
//!
//! - Name lookups and network connections: a library preloaded into the
//!   observed command replaces `getaddrinfo` and the `gethostbyname` family,
//!   and wraps `connect`. A lookup is written to a log and fails, so no
//!   query leaves the machine. A `connect` to an IPv4 or IPv6 address is
//!   written to the log and then made. The library sees the command it is
//!   attached to and every child that inherits its environment. The host
//!   starts the bridge, the supervisor and `git` with a cleared environment,
//!   so it does not see those.
//! - Key file: an inotify watch on one file records every open and read of
//!   it by any process.
//! - Endpoint: a listener counts the connections it accepts from any process.
//!
//! The library is built with `cc`, the compiler the confinement gate uses
//! for `lockdown.so`. The check of the library runs [`probe`] in a process
//! of its own, so the calls it sees are the standard library's, as the
//! host's are.
//!
//! Not seen: a datagram sent with `sendto` on a socket that was never
//! connected, and a system call made without the C library.

use std::io::Write;
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Where the preloaded library writes one line per lookup and connection.
const LOG_ENV: &str = "SWITCHYARD_TEST_LOCALITY_LOG";

/// Environment names that carry the key file's path to the observed command.
///
/// Nothing reads them today: the host has no input that names a key file,
/// and the operator's forwarder holds the key under another uid. They put
/// the path in reach of the command, so an open of it is seen by the watch.
/// A later flag that names a credential file belongs on the observed command
/// line as well.
const KEY_FILE_ENVS: [&str; 2] = ["SWITCHYARD_MODEL_KEY_FILE", "MODEL_FORWARDER_KEY_FILE"];

/// What [`probe`] does, set by [`Observers::run_probe`].
const PROBE_LOOKUP_ENV: &str = "SWITCHYARD_TEST_PROBE_LOOKUP";
const PROBE_CONNECT_ENV: &str = "SWITCHYARD_TEST_PROBE_CONNECT";
const PROBE_KEY_ENV: &str = "SWITCHYARD_TEST_PROBE_KEY";

/// Reserved by RFC 2606: no resolver has an answer for it.
const PROBE_NAME: &str = "switchyard-observer-probe.invalid";

const LIBRARY_SOURCE: &str = r#"
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

static void record(const char *call, const char *detail) {
    const char *path = getenv("SWITCHYARD_TEST_LOCALITY_LOG");
    if (path == NULL) {
        return;
    }
    char line[512];
    int length = snprintf(line, sizeof(line), "%s %s\n", call, detail == NULL ? "(null)" : detail);
    if (length < 0) {
        return;
    }
    if ((size_t)length >= sizeof(line)) {
        length = sizeof(line) - 1;
        line[length - 1] = '\n';
    }
    int fd = open(path, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
    if (fd < 0) {
        return;
    }
    if (write(fd, line, (size_t)length) < 0) {
        /* The test reads the log. A lost line fails its check. */
    }
    close(fd);
}

int getaddrinfo(const char *node, const char *service, const struct addrinfo *hints,
                struct addrinfo **result) {
    (void)service;
    (void)hints;
    (void)result;
    record("getaddrinfo", node);
    return EAI_FAIL;
}

struct hostent *gethostbyname(const char *name) {
    record("gethostbyname", name);
    h_errno = NO_RECOVERY;
    return NULL;
}

struct hostent *gethostbyname2(const char *name, int family) {
    (void)family;
    record("gethostbyname2", name);
    h_errno = NO_RECOVERY;
    return NULL;
}

int gethostbyname_r(const char *name, struct hostent *entry, char *buffer, size_t size,
                    struct hostent **result, int *error) {
    (void)entry;
    (void)buffer;
    (void)size;
    record("gethostbyname_r", name);
    *result = NULL;
    *error = NO_RECOVERY;
    return 0;
}

int gethostbyname2_r(const char *name, int family, struct hostent *entry, char *buffer,
                     size_t size, struct hostent **result, int *error) {
    (void)family;
    (void)entry;
    (void)buffer;
    (void)size;
    record("gethostbyname2_r", name);
    *result = NULL;
    *error = NO_RECOVERY;
    return 0;
}

int connect(int fd, const struct sockaddr *address, socklen_t length) {
    static int (*next)(int, const struct sockaddr *, socklen_t);
    if (next == NULL) {
        next = (int (*)(int, const struct sockaddr *, socklen_t))dlsym(RTLD_NEXT, "connect");
    }
    char host[INET6_ADDRSTRLEN] = "";
    char text[INET6_ADDRSTRLEN + 16];
    if (address != NULL && address->sa_family == AF_INET && length >= sizeof(struct sockaddr_in)) {
        const struct sockaddr_in *in = (const struct sockaddr_in *)address;
        inet_ntop(AF_INET, &in->sin_addr, host, sizeof(host));
        snprintf(text, sizeof(text), "%s:%u", host, (unsigned)ntohs(in->sin_port));
        record("connect", text);
    } else if (address != NULL && address->sa_family == AF_INET6
               && length >= sizeof(struct sockaddr_in6)) {
        const struct sockaddr_in6 *in = (const struct sockaddr_in6 *)address;
        inet_ntop(AF_INET6, &in->sin6_addr, host, sizeof(host));
        snprintf(text, sizeof(text), "[%s]:%u", host, (unsigned)ntohs(in->sin6_port));
        record("connect", text);
    }
    return next(fd, address, length);
}
"#;

/// The preloaded library and its log.
struct Calls {
    library: PathBuf,
    log: PathBuf,
}

impl Calls {
    fn build(dir: &Path) -> Self {
        let source = dir.join("locality.c");
        let library = dir.join("locality.so");
        std::fs::write(&source, LIBRARY_SOURCE).unwrap();
        let built = Command::new("cc")
            .args(["-Wall", "-Wextra", "-O2", "-shared", "-fPIC"])
            .arg(&source)
            .arg("-o")
            .arg(&library)
            .arg("-ldl")
            .output()
            .expect("cc is required to build the locality observer");
        assert!(
            built.status.success(),
            "cc failed: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        Self {
            library,
            log: dir.join("locality.log"),
        }
    }

    fn attach(&self, command: &mut Command) {
        command
            .env("LD_PRELOAD", &self.library)
            .env(LOG_ENV, &self.log);
    }

    fn seen(&self) -> Vec<String> {
        match std::fs::read_to_string(&self.log) {
            Ok(text) => text.lines().map(str::to_owned).collect(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => panic!("locality log: {error}"),
        }
    }

    fn clear(&self) {
        match std::fs::remove_file(&self.log) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("locality log: {error}"),
        }
    }
}

/// A stand-in for the model key file, with a watch on every open of it.
struct KeyFile {
    path: PathBuf,
    watch: OwnedFd,
}

impl KeyFile {
    fn create(dir: &Path) -> Self {
        let path = dir.join("model-key");
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap()
            .write_all(b"not-a-key: stand-in for the model credential\n")
            .unwrap();
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: both calls take plain arguments, and the descriptor is
        // checked before it is owned.
        let watch = unsafe {
            let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
            assert!(fd >= 0, "{}", std::io::Error::last_os_error());
            let watch = OwnedFd::from_raw_fd(fd);
            let added = libc::inotify_add_watch(
                watch.as_raw_fd(),
                name.as_ptr(),
                libc::IN_OPEN | libc::IN_ACCESS,
            );
            assert!(added >= 0, "{}", std::io::Error::last_os_error());
            watch
        };
        Self { path, watch }
    }

    fn expose(&self, command: &mut Command) {
        for name in KEY_FILE_ENVS {
            command.env(name, &self.path);
        }
    }

    /// Events since the last call: every open of the file and every read.
    fn touched(&self) -> usize {
        let header = std::mem::size_of::<libc::inotify_event>();
        let mut events = 0;
        let mut buffer = [0_u8; 4096];
        loop {
            // SAFETY: reads into a buffer of the stated length.
            let read = unsafe {
                libc::read(
                    self.watch.as_raw_fd(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                )
            };
            if read < 0 {
                let error = std::io::Error::last_os_error();
                assert_eq!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock,
                    "inotify: {error}"
                );
                return events;
            }
            let read = usize::try_from(read).unwrap();
            if read == 0 {
                return events;
            }
            let mut offset = 0;
            while offset + header <= read {
                // The name length is the last field of the fixed header.
                let length = u32::from_ne_bytes(
                    buffer[offset + header - 4..offset + header]
                        .try_into()
                        .unwrap(),
                );
                offset += header + usize::try_from(length).unwrap();
                events += 1;
            }
        }
    }
}

/// A listener on the model endpoint's address that counts connections.
struct Tripwire {
    address: SocketAddr,
    hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
}

impl Tripwire {
    fn listen(port: u16) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .unwrap_or_else(|error| panic!("tripwire on 127.0.0.1:{port}: {error}"));
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (server_hits, server_stop) = (Arc::clone(&hits), Arc::clone(&stop));
        let server = std::thread::spawn(move || {
            while !server_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok(_) => {
                        server_hits.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            // A connection that finished its handshake and was not yet
            // accepted when the stop was set.
            while listener.accept().is_ok() {
                server_hits.fetch_add(1, Ordering::SeqCst);
            }
        });
        Self {
            address,
            hits,
            stop,
            server: Some(server),
        }
    }

    /// Connections accepted so far. Stops the listener first, so a
    /// connection that was queued and not yet accepted is counted.
    fn finish(&mut self) -> usize {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(server) = self.server.take() {
            server.join().unwrap();
        }
        self.hits.load(Ordering::SeqCst)
    }

    /// Wait for the one connection the check made, then forget it.
    fn forget_one(&self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.hits.load(Ordering::SeqCst) == 0 {
            assert!(
                Instant::now() < deadline,
                "the endpoint observer did not count a connection"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        self.hits.store(0, Ordering::SeqCst);
    }
}

impl Drop for Tripwire {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// The observers, each checked once.
pub struct Observers {
    calls: Calls,
    key: KeyFile,
    tripwire: Option<Tripwire>,
}

impl Observers {
    /// `dir` holds the observers' files. It is not a directory the observed
    /// command works in. `endpoint_port` is the port of the model endpoint
    /// when nothing else listens there, and `Some(0)` takes a free port.
    /// `None` leaves the endpoint to a model stub that counts for itself.
    pub fn start(dir: &Path, endpoint_port: Option<u16>) -> Self {
        let observers = Self {
            calls: Calls::build(dir),
            key: KeyFile::create(dir),
            tripwire: endpoint_port.map(Tripwire::listen),
        };
        // One lookup, one connection and one read of the key file, made on
        // purpose. All three are seen, and the lookup was answered by the
        // library: the probe checks that it failed.
        assert!(observers.calls.seen().is_empty());
        assert_eq!(observers.key.touched(), 0, "the key file was opened early");
        let spare = TcpListener::bind("127.0.0.1:0").unwrap();
        let target = match &observers.tripwire {
            Some(tripwire) => tripwire.address,
            None => spare.local_addr().unwrap(),
        };
        observers.run_probe(true, Some(target), true);
        assert_eq!(
            observers.calls.seen(),
            vec![
                format!("getaddrinfo {PROBE_NAME}"),
                format!("connect {target}")
            ],
            "the library did not record the probe's lookup and connection"
        );
        assert!(
            observers.key.touched() > 0,
            "the key-file observer did not see the probe's read"
        );
        if let Some(tripwire) = &observers.tripwire {
            tripwire.forget_one();
        }
        observers.calls.clear();
        observers
    }

    /// Run [`probe`] in a process of its own, observed like any command.
    fn run_probe(&self, lookup: bool, connect: Option<SocketAddr>, key: bool) {
        // The harness names a test without the crate.
        let module = module_path!().split_once("::").map_or("", |(_, rest)| rest);
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", &format!("{module}::probe"), "--test-threads=1"]);
        self.attach(&mut command);
        if lookup {
            command.env(PROBE_LOOKUP_ENV, "1");
        }
        if let Some(address) = connect {
            command.env(PROBE_CONNECT_ENV, address.to_string());
        }
        if key {
            command.env(PROBE_KEY_ENV, "1");
        }
        let output = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "the probe did not run: {stdout} {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// The model endpoint the tripwire stands on.
    pub fn endpoint(&self) -> String {
        let tripwire = self.tripwire.as_ref().expect("no tripwire was started");
        format!("http://{}/v1", tripwire.address)
    }

    /// Observe `command`: its lookups and connections are recorded, and the
    /// key file's path is in its environment.
    pub fn attach(&self, command: &mut Command) {
        self.calls.attach(command);
        self.key.expose(command);
    }

    /// The network connections the observed commands have made, in order.
    pub fn connections(&self) -> Vec<String> {
        self.calls
            .seen()
            .into_iter()
            .filter(|line| line.starts_with("connect "))
            .collect()
    }

    /// Since the observers started: no name was looked up, no network
    /// connection was made, the key file was not opened, and nothing
    /// connected to the endpoint.
    pub fn assert_silent(&mut self, what: &str) {
        self.assert_silent_since(what, &[]);
    }

    /// The same, for a command that had made the connections `before` when
    /// the cancel began. `before` is an earlier [`Observers::connections`].
    pub fn assert_silent_since(&mut self, what: &str, before: &[String]) {
        let seen = self.calls.seen();
        let lookups: Vec<_> = seen
            .iter()
            .filter(|line| !line.starts_with("connect "))
            .collect();
        assert!(lookups.is_empty(), "{what} looked up a name: {lookups:?}");
        let connections = self.connections();
        assert_eq!(
            connections, before,
            "{what} made a network connection (expected only {before:?})"
        );
        let touched = self.key.touched();
        assert_eq!(touched, 0, "{what} opened or read the model key file");
        if let Some(tripwire) = &mut self.tripwire {
            let hits = tripwire.finish();
            assert_eq!(hits, 0, "{what} connected to the model endpoint");
        }
    }
}

/// The worker of [`Observers::run_probe`]. It does nothing in an ordinary
/// test run: without the library a lookup would leave the machine.
#[test]
fn probe() {
    if std::env::var_os("LD_PRELOAD").is_none() || std::env::var_os(LOG_ENV).is_none() {
        return;
    }
    if std::env::var_os(PROBE_LOOKUP_ENV).is_some() {
        let found = (PROBE_NAME, 80)
            .to_socket_addrs()
            .map(Iterator::collect::<Vec<_>>);
        assert!(found.is_err(), "{PROBE_NAME} resolved: {found:?}");
    }
    if let Ok(address) = std::env::var(PROBE_CONNECT_ENV) {
        let address: SocketAddr = address.parse().unwrap();
        drop(TcpStream::connect(address).unwrap());
    }
    if std::env::var_os(PROBE_KEY_ENV).is_some() {
        std::fs::read(std::env::var_os(KEY_FILE_ENVS[0]).unwrap()).unwrap();
    }
}

#[test]
#[should_panic(expected = "looked up a name")]
fn a_name_lookup_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let mut observers = Observers::start(dir.path(), None);
    observers.run_probe(true, None, false);
    observers.assert_silent("the probe");
}

#[test]
#[should_panic(expected = "made a network connection")]
fn a_network_connection_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let mut observers = Observers::start(dir.path(), None);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    observers.run_probe(false, Some(listener.local_addr().unwrap()), false);
    observers.assert_silent("the probe");
}

#[test]
#[should_panic(expected = "opened or read the model key file")]
fn a_key_file_open_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let mut observers = Observers::start(dir.path(), None);
    observers.run_probe(false, None, true);
    observers.assert_silent("the probe");
}

/// The connection is made by this process, which the library is not in, so
/// only the listener can report it.
#[test]
#[should_panic(expected = "connected to the model endpoint")]
fn a_connection_to_the_endpoint_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let mut observers = Observers::start(dir.path(), Some(0));
    let endpoint = observers.endpoint();
    let address = endpoint
        .strip_prefix("http://")
        .and_then(|rest| rest.strip_suffix("/v1"))
        .unwrap();
    drop(TcpStream::connect(address).unwrap());
    observers.assert_silent("this test");
}

#[test]
fn connections_made_before_the_cancel_are_not_held_against_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut observers = Observers::start(dir.path(), None);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    observers.run_probe(false, Some(address), false);
    let before = observers.connections();
    assert_eq!(before, vec![format!("connect {address}")]);
    observers.assert_silent_since("nothing", &before);
}
