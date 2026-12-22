//! Host-owned model route. The bridge never resolves names and never chooses
//! the destination: it can open only the mounted proxy socket, and this proxy
//! splices bytes to the single address pinned when the operator configuration
//! was parsed.
use std::collections::HashMap;
use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Value, json};

use crate::{Error, Result};

/// Fixed mount and env token. `lockdown.c` allows `AF_UNIX` stream sockets
/// only when the token is exactly `model-socket`; any other value aborts.
pub(super) const MOUNT_POINT: &str = "/model-proxy";
pub(super) const SOCKET_NAME: &str = "endpoint.sock";
pub(super) const EGRESS_ENV: &str = "SWITCHYARD_BRIDGE_EGRESS";
pub(super) const EGRESS_VALUE: &str = "model-socket";
const MAX_SPLICE: usize = 8;

/// Connections this generation may splice until #218 passes the frozen
/// remaining mission budget. The recorded scope stays `generation`.
pub(super) const UNWIRED_CONNECTION_ALLOWANCE: u32 = 40;

/// One operator-selected model URL and the only address the proxy may dial.
///
/// Loopback is allowed so a host can pin a local model or a fixture stub.
/// Link-local and cloud-metadata addresses are rejected here, including their
/// IPv4-mapped IPv6 forms. The bridge still has no IP stack of its own.
///
/// Only credential-free `http` routes are supported. [`ModelProxy`] copies
/// raw TCP bytes; there is no TLS client to send SNI or check certificates.
/// Reject `https` before resolution instead of accepting a nonfunctional route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelEndpoint {
    url: String,
    pinned: SocketAddr,
}

impl ModelEndpoint {
    pub fn parse(input: &str) -> Result<Self> {
        Self::parse_with_resolver(input, |host, port| {
            (host, port).to_socket_addrs().map(Iterator::collect)
        })
    }

    fn parse_with_resolver(
        input: &str,
        resolve: impl FnOnce(&str, u16) -> io::Result<Vec<SocketAddr>>,
    ) -> Result<Self> {
        if input.is_empty()
            || input.len() > 2048
            || input.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(endpoint_syntax());
        }
        let (scheme, rest) = input.split_once("://").ok_or_else(endpoint_syntax)?;
        let default_port = match scheme {
            "http" => 80u16,
            "https" => {
                return Err(Error::guard(
                    "HTTPS model endpoints require a TLS client; only credential-free HTTP routes are supported",
                ));
            }
            _ => return Err(endpoint_syntax()),
        };
        if rest.contains(['@', '\\', '#', '?', '%']) {
            return Err(endpoint_syntax());
        }
        let (authority, path) = match rest.split_once('/') {
            Some((authority, path)) => (authority, format!("/{path}")),
            None => (rest, "/".to_string()),
        };
        if authority.is_empty() {
            return Err(endpoint_syntax());
        }
        let (host, port) = split_host(authority, default_port)?;
        if metadata_name(&host) {
            return Err(excluded_destination());
        }
        let mut addrs = resolve(&host, port)
            .map_err(|_| Error::guard("model endpoint resolution is not a single address"))?
            .into_iter();
        let Some(pinned) = addrs.next() else {
            return Err(Error::guard(
                "model endpoint resolution is not a single address",
            ));
        };
        if addrs.next().is_some() {
            return Err(Error::guard(
                "model endpoint resolution is not a single address",
            ));
        }
        if excluded(pinned.ip()) {
            return Err(excluded_destination());
        }
        // Brackets describe a literal IPv6 host, not the family DNS resolved to.
        let display = if host.contains(':') {
            format!("[{host}]")
        } else {
            host
        };
        Ok(Self {
            url: format!("{scheme}://{display}:{port}{path}"),
            pinned,
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn pinned(&self) -> SocketAddr {
        self.pinned
    }
}

pub(super) fn record(endpoint: Option<&ModelEndpoint>) -> Value {
    match endpoint {
        None => json!({"mode": "denied"}),
        Some(endpoint) => json!({
            "mode": "model-endpoint",
            "url": endpoint.url(),
            "pinned": endpoint.pinned().to_string(),
        }),
    }
}

/// Bubblewrap arguments that expose the proxy and select the seccomp mode.
/// The upstream URL is intentionally absent: bridge text cannot retarget it.
pub(super) fn mount_args(directory: &Path) -> Result<Vec<String>> {
    let socket = directory.join(SOCKET_NAME);
    let meta = fs::symlink_metadata(&socket).map_err(Error::storage)?;
    if !directory.is_absolute()
        || directory.to_str().is_none()
        || meta.file_type().is_symlink()
        || !meta.file_type().is_socket()
    {
        return Err(Error::guard(
            "model proxy socket is not an absolute host-owned socket",
        ));
    }
    Ok([
        "--ro-bind",
        directory.to_str().expect("checked UTF-8"),
        MOUNT_POINT,
        "--setenv",
        EGRESS_ENV,
        EGRESS_VALUE,
    ]
    .into_iter()
    .map(str::to_owned)
    .collect())
}

/// Accepts connections on a short `/tmp` socket and splices each one to
/// `endpoint.pinned()`. Request bytes are not interpreted, so a URL inside
/// the request cannot change the TCP destination. The socket cannot live
/// under the session directory: that path is longer than `sockaddr_un`.
pub(super) struct ModelProxy {
    directory: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    splices: Arc<SpliceSet>,
    cap: Arc<GenerationCap>,
}

/// Connection allowance for one proxy. A splice counts only after the
/// pinned dial succeeds and the sockets are registered. `scope` is chosen
/// by the caller (`generation` today; #218 passes `mission`).
struct GenerationCap {
    allowance: u32,
    scope: String,
    accepted: AtomicU32,
    refused: AtomicU32,
    exhausted: AtomicBool,
}

impl GenerationCap {
    fn new(allowance: u32, scope: &str) -> Self {
        Self {
            allowance,
            scope: scope.to_string(),
            accepted: AtomicU32::new(0),
            refused: AtomicU32::new(0),
            exhausted: AtomicBool::new(false),
        }
    }

    /// Check-then-increment is safe only because the accept thread is the
    /// single counter. No other thread calls [`Self::record_splice`] or
    /// [`Self::refuse`].
    fn has_room(&self) -> bool {
        self.accepted.load(Ordering::Relaxed) < self.allowance
    }

    fn record_splice(&self) {
        self.accepted.fetch_add(1, Ordering::Relaxed);
    }

    fn refuse(&self) {
        self.refused.fetch_add(1, Ordering::Relaxed);
        self.exhausted.store(true, Ordering::Relaxed);
    }

    fn counts(&self) -> Value {
        json!({
            "allowance": self.allowance,
            "accepted": self.accepted.load(Ordering::Relaxed),
            "refused": self.refused.load(Ordering::Relaxed),
            "scope": self.scope,
        })
    }
}

/// In-flight splices only. A finished worker drops its sockets before it
/// returns the permit, and the accept thread joins that handle. [`Drop`]
/// still shuts down and joins whatever is left.
struct SpliceSet {
    next_id: AtomicU64,
    workers: Mutex<Vec<(u64, JoinHandle<()>)>>,
    sockets: Mutex<HashMap<u64, (UnixStream, TcpStream)>>,
}

impl ModelProxy {
    pub(super) fn start(endpoint: &ModelEndpoint, allowance: u32, scope: &str) -> Result<Self> {
        let directory = create_proxy_dir()?;
        let socket_path = directory.join(SOCKET_NAME);
        // Linux `sun_path` is 108 bytes including the trailing NUL.
        if socket_path.as_os_str().len() >= 108 {
            let _ = fs::remove_dir(&directory);
            return Err(Error::guard(
                "model proxy socket path exceeds the Unix socket limit",
            ));
        }
        let listener = match UnixListener::bind(&socket_path) {
            Ok(listener) => listener,
            Err(error) => {
                let _ = fs::remove_dir(&directory);
                return Err(Error::storage(error));
            }
        };
        if let Err(error) = fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600)) {
            let _ = fs::remove_file(&socket_path);
            let _ = fs::remove_dir(&directory);
            return Err(Error::storage(error));
        }
        if let Err(error) = listener.set_nonblocking(true) {
            let _ = fs::remove_file(&socket_path);
            let _ = fs::remove_dir(&directory);
            return Err(Error::storage(error));
        }
        let pinned = endpoint.pinned();
        if excluded(pinned.ip()) {
            let _ = fs::remove_file(&socket_path);
            let _ = fs::remove_dir(&directory);
            return Err(excluded_destination());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let inflight = Arc::new(AtomicUsize::new(0));
        let cap = Arc::new(GenerationCap::new(allowance, scope));
        let cap_for_accept = Arc::clone(&cap);
        let splices = Arc::new(SpliceSet {
            next_id: AtomicU64::new(1),
            workers: Mutex::new(Vec::new()),
            sockets: Mutex::new(HashMap::new()),
        });
        let splices_for_accept = Arc::clone(&splices);
        let thread = match thread::Builder::new()
            .name("model-endpoint-proxy".into())
            .spawn(move || {
                accept_loop(
                    listener,
                    pinned,
                    flag,
                    inflight,
                    splices_for_accept,
                    cap_for_accept,
                )
            }) {
            Ok(thread) => thread,
            Err(error) => {
                let _ = fs::remove_file(&socket_path);
                let _ = fs::remove_dir(&directory);
                return Err(Error::storage(error));
            }
        };
        Ok(Self {
            directory,
            stop,
            thread: Some(thread),
            splices,
            cap,
        })
    }

    pub(super) fn directory(&self) -> &Path {
        &self.directory
    }

    /// Generation totals for the session record. `reason` is present only
    /// after a connection was refused at the allowance.
    pub(super) fn counts(&self) -> Value {
        let mut counts = self.cap.counts();
        if self.exhausted() {
            counts["reason"] = json!("runtime_budget_exhausted");
        }
        counts
    }

    pub(super) fn exhausted(&self) -> bool {
        self.cap.exhausted.load(Ordering::Relaxed)
    }

    /// Join the accept thread, shut the splices down, and return the counts.
    /// The read is after the join, so a connection still queued on the
    /// listener cannot be accepted, dialed, or refused without being counted.
    pub(super) fn finish(mut self) -> Value {
        self.shutdown();
        self.counts()
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // The accept thread registers every splice before it returns, so the
        // sets below are complete once this join finishes.
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let sockets = std::mem::take(&mut *lock_mutex(&self.splices.sockets));
        for (_id, (client, upstream)) in sockets {
            let _ = client.shutdown(Shutdown::Both);
            let _ = upstream.shutdown(Shutdown::Both);
        }
        let workers = std::mem::take(&mut *lock_mutex(&self.splices.workers));
        for (_id, worker) in workers {
            let _ = worker.join();
        }
        let socket = self.directory.join(SOCKET_NAME);
        let _ = fs::remove_file(&socket);
        if proxy_dir_is_ours(&self.directory) {
            let _ = fs::remove_dir(&self.directory);
        }
    }
}

impl Drop for ModelProxy {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn lock_mutex<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// Private `/tmp/sy-<32 hex>` directory. Session paths include a hash and do
/// not fit in `sockaddr_un`.
fn create_proxy_dir() -> Result<PathBuf> {
    let parent = Path::new("/tmp");
    if !parent.is_dir() {
        return Err(Error::guard("model proxy requires /tmp"));
    }
    for _ in 0..8 {
        let name = format!("sy-{}", uuid::Uuid::new_v4().simple());
        let directory = parent.join(&name);
        if !proxy_dir_is_ours(&directory) {
            return Err(Error::guard(
                "model proxy socket path exceeds the Unix socket limit",
            ));
        }
        match fs::create_dir(&directory) {
            Ok(()) => {
                fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))
                    .map_err(Error::storage)?;
                return Ok(directory);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(Error::storage(error)),
        }
    }
    Err(Error::guard("model proxy directory could not be created"))
}

fn proxy_dir_is_ours(directory: &Path) -> bool {
    directory.parent() == Some(Path::new("/tmp"))
        && directory
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                let Some(rest) = name.strip_prefix("sy-") else {
                    return false;
                };
                rest.len() == 32 && rest.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
        && directory.join(SOCKET_NAME).as_os_str().len() < 108
}

fn accept_loop(
    listener: UnixListener,
    pinned: SocketAddr,
    stop: Arc<AtomicBool>,
    inflight: Arc<AtomicUsize>,
    splices: Arc<SpliceSet>,
    cap: Arc<GenerationCap>,
) {
    while !stop.load(Ordering::Relaxed) {
        reap_finished(&splices);
        match listener.accept() {
            Ok((client, _)) => {
                // Count a connection only after its dial succeeds and the
                // splice is registered. At `accepted == allowance`, close
                // without dialing. A full in-flight table or a failed dial
                // does not count and does not exhaust the allowance. A dial
                // that succeeds but then fails socket setup or thread spawn
                // is not counted: `start_splice` returns false and rolls the
                // registration back.
                if !cap.has_room() {
                    cap.refuse();
                    continue;
                }
                if inflight.fetch_add(1, Ordering::Relaxed) >= MAX_SPLICE {
                    inflight.fetch_sub(1, Ordering::Relaxed);
                    continue;
                }
                if start_splice(client, pinned, &inflight, &splices) {
                    cap.record_splice();
                } else {
                    inflight.fetch_sub(1, Ordering::Relaxed);
                }
            }
            // EMFILE/ENFILE used to break this loop and retire the proxy.
            // Every accept error is retried until stop; finished splices are
            // reaped above so a full descriptor table can drain.
            Err(_) => thread::sleep(Duration::from_millis(20)),
        }
    }
    reap_finished(&splices);
}

/// Idle bound on both sockets, read and write. At this head the bridge
/// watchdog is 60 s and ends the generation first. [`Drop`] shuts the
/// sockets down without waiting for this bound.
const SPLICE_IO_TIMEOUT: Duration = Duration::from_secs(300);

/// Connect on this thread, register both sockets, then spawn the copy. [`Drop`]
/// shuts the registered sockets down and joins the copy, so a hung upstream
/// cannot outlive the proxy.
fn start_splice(
    client: UnixStream,
    pinned: SocketAddr,
    inflight: &Arc<AtomicUsize>,
    splices: &Arc<SpliceSet>,
) -> bool {
    if excluded(pinned.ip()) {
        return false;
    }
    // Dial the pinned address only. This is not an HTTP proxy and not a TLS
    // endpoint: request targets, Host headers, redirects, SNI, and certificates
    // are not interpreted.
    let Ok(upstream) = TcpStream::connect_timeout(&pinned, Duration::from_secs(2)) else {
        return false;
    };
    if client.set_read_timeout(Some(SPLICE_IO_TIMEOUT)).is_err()
        || client.set_write_timeout(Some(SPLICE_IO_TIMEOUT)).is_err()
        || upstream.set_read_timeout(Some(SPLICE_IO_TIMEOUT)).is_err()
        || upstream.set_write_timeout(Some(SPLICE_IO_TIMEOUT)).is_err()
    {
        return false;
    }
    let (Ok(mut client_read), Ok(mut client_write)) = (client.try_clone(), client.try_clone())
    else {
        return false;
    };
    let (Ok(mut upstream_read), Ok(mut upstream_write)) =
        (upstream.try_clone(), upstream.try_clone())
    else {
        return false;
    };
    let id = splices.next_id.fetch_add(1, Ordering::Relaxed);
    lock_mutex(&splices.sockets).insert(id, (client, upstream));
    let permit = Arc::clone(inflight);
    let splices_for_worker = Arc::clone(splices);
    let spawned = thread::Builder::new()
        .name("model-endpoint-splice".into())
        .spawn(move || {
            let forward = thread::spawn(move || {
                let _ = io::copy(&mut client_read, &mut upstream_write);
                let _ = upstream_write.shutdown(Shutdown::Write);
            });
            let _ = io::copy(&mut upstream_read, &mut client_write);
            let _ = client_write.shutdown(Shutdown::Write);
            let _ = forward.join();
            // Close the shutdown pair before the permit returns so a finished
            // exchange cannot pin host descriptors until Drop.
            drop(lock_mutex(&splices_for_worker.sockets).remove(&id));
            permit.fetch_sub(1, Ordering::Relaxed);
        });
    match spawned {
        Ok(worker) => {
            lock_mutex(&splices.workers).push((id, worker));
            true
        }
        Err(_) => {
            if let Some((client, upstream)) = lock_mutex(&splices.sockets).remove(&id) {
                let _ = client.shutdown(Shutdown::Both);
                let _ = upstream.shutdown(Shutdown::Both);
            }
            false
        }
    }
}

/// Join workers that have already dropped their sockets. Handles are removed
/// under the lock so [`Drop`] cannot join the same thread.
fn reap_finished(splices: &SpliceSet) {
    let finished = {
        let mut workers = lock_mutex(&splices.workers);
        let mut done = Vec::new();
        let mut index = 0;
        while index < workers.len() {
            if workers[index].1.is_finished() {
                done.push(workers.swap_remove(index).1);
            } else {
                index += 1;
            }
        }
        done
    };
    for worker in finished {
        let _ = worker.join();
    }
}

fn endpoint_syntax() -> Error {
    Error::guard("model endpoint must be one http URL without credentials")
}

fn excluded_destination() -> Error {
    Error::guard("model endpoint must not be a link-local or metadata destination")
}

fn metadata_name(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    matches!(host.as_str(), "metadata.google.internal" | "metadata.goog")
}

fn excluded(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => excluded_v4(ip),
        IpAddr::V6(ip) => {
            // `::ffff:169.254.169.254` is not an IPv6 link-local address.
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return excluded_v4(mapped);
            }
            ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_unicast_link_local()
                || ip
                    == "fd00:ec2::254"
                        .parse::<Ipv6Addr>()
                        .expect("static metadata address")
        }
    }
}

fn excluded_v4(ip: Ipv4Addr) -> bool {
    ip.is_unspecified() || ip.is_broadcast() || ip.is_link_local() || ip.is_multicast()
}

fn split_host(authority: &str, default_port: u16) -> Result<(String, u16)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest.split_once(']').ok_or_else(endpoint_syntax)?;
        if host.is_empty()
            || !host
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        {
            return Err(endpoint_syntax());
        }
        let port = if after.is_empty() {
            default_port
        } else {
            parse_port(after.strip_prefix(':').ok_or_else(endpoint_syntax)?)?
        };
        return Ok((host.to_string(), port));
    }
    if authority.is_empty()
        || !authority
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
        || authority.matches(':').count() > 1
    {
        return Err(endpoint_syntax());
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, parse_port(port)?),
        None => (authority, default_port),
    };
    if host.is_empty()
        || host.starts_with(['-', '.'])
        || host.ends_with(['-', '.'])
        || host.contains("..")
    {
        return Err(endpoint_syntax());
    }
    Ok((host.to_string(), port))
}

/// Same port rules as `endpoint_port_is_valid` in `crates/switchyard/src/main.rs`.
/// That copy runs before this parser so the ungated CLI can refuse a bad port
/// without this module. Keep the two checks in step: empty, a leading zero,
/// `0`, and anything outside `u16` are rejected.
fn parse_port(value: &str) -> Result<u16> {
    if value.is_empty()
        || !value.bytes().all(|byte| byte.is_ascii_digit())
        || (value.len() > 1 && value.starts_with('0'))
    {
        return Err(endpoint_syntax());
    }
    let port = value.parse::<u16>().map_err(|_| endpoint_syntax())?;
    if port == 0 {
        return Err(endpoint_syntax());
    }
    Ok(port)
}

/// Read helper used by the proxy tests and kept here so the splice contract
/// stays next to the writer. Not used on the session path.
#[cfg(test)]
fn read_headers(stream: &mut TcpStream) -> Vec<u8> {
    use std::io::Read;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    while !buf.windows(4).any(|window| window == b"\r\n\r\n") && buf.len() < 8192 {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
    }
    buf
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, mpsc};
    use std::thread;
    use std::time::Instant;

    use super::*;

    #[test]
    fn confined_pi_model_endpoint_rejects_credentials_metadata_and_ambiguous_syntax() {
        let ok = ModelEndpoint::parse("http://127.0.0.1:9/v1").unwrap();
        assert_eq!(ok.url(), "http://127.0.0.1:9/v1");
        assert_eq!(ok.pinned().to_string(), "127.0.0.1:9");
        assert_eq!(
            ModelEndpoint::parse("http://127.0.0.1/v1")
                .unwrap()
                .pinned()
                .port(),
            80
        );
        assert_eq!(
            ModelEndpoint::parse("http://[::1]:9/")
                .unwrap()
                .pinned()
                .to_string(),
            "[::1]:9"
        );
        assert_eq!(
            ModelEndpoint::parse("http://[::ffff:127.0.0.1]:9/")
                .unwrap()
                .pinned()
                .port(),
            9
        );
        for input in [
            "",
            "http://user:secret@127.0.0.1:9/",
            "http://127.0.0.1:9/a?x=1",
            "http://127.0.0.1:9/a#b",
            "file:///etc/passwd",
            "ftp://127.0.0.1/",
            "http://127.0.0.1:0/",
            "http://127.0.0.1:09/",
            "http:///v1",
        ] {
            let error = ModelEndpoint::parse(input).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("one http URL without credentials"),
                "{input}: {error}"
            );
        }
        for input in [
            "http://169.254.169.254/latest",
            "http://169.254.170.2/",
            "http://[::ffff:169.254.169.254]/",
            "http://[::ffff:a9fe:a9fe]/",
            "http://[fd00:ec2::254]/",
            "http://metadata.google.internal/computeMetadata/v1/",
            "http://metadata.goog/",
            "http://0.0.0.0:9/",
        ] {
            let error = ModelEndpoint::parse(input).unwrap_err();
            assert!(
                error.to_string().contains("link-local or metadata"),
                "{input}: {error}"
            );
        }
        assert_eq!(record(None)["mode"], "denied");
        assert_eq!(record(Some(&ok))["pinned"], "127.0.0.1:9");
    }

    #[test]
    fn confined_pi_model_endpoint_resolution_is_fail_closed_and_deterministic() {
        let url = "http://model.example.invalid:9/v1";
        // Do not depend on public DNS: some local resolvers synthesize an address
        // even for .invalid. Exercise the actual resolution seam instead.
        for addresses in [
            Vec::new(),
            vec!["127.0.0.1:9".parse().unwrap(), "[::1]:9".parse().unwrap()],
        ] {
            let error = ModelEndpoint::parse_with_resolver(url, |_, _| Ok(addresses)).unwrap_err();
            assert!(
                error.to_string().contains("not a single address"),
                "{error}"
            );
        }
        let error = ModelEndpoint::parse_with_resolver(url, |_, _| {
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                "fixture DNS failure",
            ))
        })
        .unwrap_err();
        assert!(
            error.to_string().contains("not a single address"),
            "{error}"
        );
        for address in ["169.254.169.254:9", "[::ffff:169.254.169.254]:9"] {
            let error =
                ModelEndpoint::parse_with_resolver(url, |_, _| Ok(vec![address.parse().unwrap()]))
                    .unwrap_err();
            assert!(
                error.to_string().contains("link-local or metadata"),
                "{error}"
            );
        }
        for address in ["127.0.0.1:9", "[::1]:9"] {
            let endpoint = ModelEndpoint::parse_with_resolver(url, |host, port| {
                assert_eq!(host, "model.example.invalid");
                assert_eq!(port, 9);
                Ok(vec![address.parse().unwrap()])
            })
            .unwrap();
            assert_eq!(endpoint.url(), url, "DNS names must not gain IPv6 brackets");
            assert_eq!(endpoint.pinned(), address.parse().unwrap());
        }
    }

    #[test]
    fn confined_pi_model_endpoint_rejects_https_without_a_tls_client() {
        let error = ModelEndpoint::parse_with_resolver("https://model.invalid/v1", |_, _| {
            panic!("unsupported HTTPS must be rejected before DNS")
        })
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("HTTPS model endpoints require a TLS client")
        );
        for input in [
            "https://127.0.0.1/v1",
            "https://127.0.0.1:80/v1",
            "https://model.invalid/v1",
        ] {
            let error = ModelEndpoint::parse(input).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("HTTPS model endpoints require a TLS client"),
                "{input}: {error}"
            );
        }
    }

    #[test]
    fn confined_pi_model_proxy_caps_connections_and_stops_all_hung_splices() {
        let stub = TcpListener::bind("127.0.0.1:0").unwrap();
        stub.set_nonblocking(true).unwrap();
        let endpoint =
            ModelEndpoint::parse(&format!("http://{}/", stub.local_addr().unwrap())).unwrap();
        let proxy = ModelProxy::start(&endpoint, 16, "generation").unwrap();
        let splices = Arc::clone(&proxy.splices);
        let mut clients = Vec::new();
        let mut upstreams = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        for _ in 0..MAX_SPLICE {
            clients.push(UnixStream::connect(proxy.directory().join(SOCKET_NAME)).unwrap());
            loop {
                match stub.accept() {
                    Ok((upstream, _)) => {
                        upstreams.push(upstream);
                        break;
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        assert!(std::time::Instant::now() < deadline, "proxy did not accept");
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("stub accept failed: {error}"),
                }
            }
        }
        // The overflow connection must close without dialing another upstream.
        let mut overflow = UnixStream::connect(proxy.directory().join(SOCKET_NAME)).unwrap();
        overflow
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut byte = [0];
        match overflow.read(&mut byte) {
            Ok(0) => {}
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
            result => panic!("overflow connection was not refused: {result:?}"),
        }
        assert!(matches!(stub.accept(), Err(error) if error.kind() == io::ErrorKind::WouldBlock));
        assert_eq!(lock_mutex(&splices.sockets).len(), MAX_SPLICE);
        assert_eq!(lock_mutex(&splices.workers).len(), MAX_SPLICE);
        let started = std::time::Instant::now();
        drop(proxy);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "saturated proxy stop hung"
        );
        assert!(lock_mutex(&splices.sockets).is_empty());
        assert!(lock_mutex(&splices.workers).is_empty());
        for mut upstream in upstreams {
            upstream
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            assert_eq!(upstream.read(&mut byte).unwrap(), 0);
        }
        for mut client in clients {
            client
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            assert_eq!(client.read(&mut byte).unwrap(), 0);
        }
    }

    #[test]
    fn confined_pi_model_proxy_splices_only_the_pinned_endpoint() {
        let stub = TcpListener::bind("127.0.0.1:0").unwrap();
        let decoy = TcpListener::bind("127.0.0.1:0").unwrap();
        decoy.set_nonblocking(true).unwrap();
        let port = stub.local_addr().unwrap().port();
        let endpoint = ModelEndpoint::parse(&format!("http://127.0.0.1:{port}/v1")).unwrap();
        let proxy = ModelProxy::start(&endpoint, 2, "generation").unwrap();
        let socket_dir = proxy.directory().to_path_buf();
        assert!(super::proxy_dir_is_ours(&socket_dir));
        let args = mount_args(proxy.directory()).unwrap();
        assert_eq!(
            args,
            vec![
                "--ro-bind",
                socket_dir.to_str().unwrap(),
                "/model-proxy",
                "--setenv",
                "SWITCHYARD_BRIDGE_EGRESS",
                "model-socket",
            ]
        );
        assert!(args.iter().all(|arg| !arg.contains("http")));
        let (sent, received) = mpsc::channel();
        let token = "model-endpoint-token".to_string();
        let response_token = token.clone();
        thread::spawn(move || {
            let (mut stream, _) = stub.accept().unwrap();
            let request = read_headers(&mut stream);
            let body = response_token.as_bytes();
            let header = format!(
                "HTTP/1.0 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(header.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
            let _ = stream.shutdown(std::net::Shutdown::Both);
            sent.send(request).unwrap();
        });
        let mut client = UnixStream::connect(socket_dir.join(SOCKET_NAME)).unwrap();
        client
            .write_all(
                b"GET http://169.254.169.254/latest HTTP/1.0\r\nHost: 169.254.169.254\r\n\r\n",
            )
            .unwrap();
        let _ = client.shutdown(std::net::Shutdown::Write);
        let mut response = Vec::new();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client.read_to_end(&mut response).unwrap();
        let request = received.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            request
                .windows(15)
                .any(|window| window == b"169.254.169.254"),
            "proxy forwarded bytes without retargeting: {request:?}"
        );
        assert!(
            response
                .windows(token.len())
                .any(|window| window == token.as_bytes())
        );
        assert!(
            matches!(decoy.accept(), Err(error) if error.kind() == io::ErrorKind::WouldBlock),
            "a second local service must receive nothing"
        );
        drop(proxy);
        assert!(!socket_dir.exists());
    }

    #[test]
    fn confined_pi_model_proxy_drop_joins_a_hung_upstream() {
        let stub = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = stub.local_addr().unwrap().port();
        let endpoint = ModelEndpoint::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let proxy = ModelProxy::start(&endpoint, 2, "generation").unwrap();
        let mut client = UnixStream::connect(proxy.directory().join(SOCKET_NAME)).unwrap();
        let (_stuck, _) = stub.accept().unwrap();
        client.write_all(b"still-open").unwrap();
        let started = std::time::Instant::now();
        drop(proxy);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "drop left the hung splice running for {:?}",
            started.elapsed()
        );
    }

    /// Set in the process that runs
    /// `confined_pi_model_proxy_reclaims_completed_splices` on its own.
    const RECLAIM_ALONE: &str = "SWITCHYARD_TEST_RECLAIM_ALONE";

    /// The descriptor count at the end is of the whole process. Other tests
    /// of this binary open and close descriptors on their own threads, so
    /// the count is this test's only when no other test runs beside it.
    /// The test therefore runs once more in a process of its own, and that
    /// run is the result. The bound on the count is the same as before.
    #[test]
    fn confined_pi_model_proxy_reclaims_completed_splices() {
        if std::env::var_os(RECLAIM_ALONE).is_none() {
            let name = format!(
                "{}::confined_pi_model_proxy_reclaims_completed_splices",
                module_path!()
                    .split_once("::")
                    .expect("a module inside the crate")
                    .1
            );
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &name, "--test-threads=1", "--nocapture"])
                .env(RECLAIM_ALONE, "1")
                .output()
                .unwrap();
            let report = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            // `1 passed` shows the name still selects this test. A filter
            // that matched nothing would also exit with success.
            assert!(
                output.status.success() && report.contains("test result: ok. 1 passed"),
                "the run of {name} on its own failed:\n{report}"
            );
            return;
        }
        let stub = TcpListener::bind("127.0.0.1:0").unwrap();
        stub.set_nonblocking(true).unwrap();
        let port = stub.local_addr().unwrap().port();
        let endpoint = ModelEndpoint::parse(&format!("http://127.0.0.1:{port}/v1")).unwrap();
        let proxy = ModelProxy::start(&endpoint, 128, "generation").unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let server = thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                match stub.accept() {
                    Ok((mut stream, _)) => {
                        let _ = read_headers(&mut stream);
                        let body = b"ok";
                        let header = format!(
                            "HTTP/1.0 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(body);
                        let _ = stream.shutdown(Shutdown::Both);
                    }
                    Err(error)
                        if error.kind() == io::ErrorKind::WouldBlock
                            || error.kind() == io::ErrorKind::Interrupted =>
                    {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        let before = host_fd_count();
        for index in 0..64 {
            let mut client = UnixStream::connect(proxy.directory().join(SOCKET_NAME)).unwrap();
            client
                .write_all(b"GET / HTTP/1.0\r\nHost: stub\r\n\r\n")
                .unwrap();
            client.shutdown(Shutdown::Write).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut response = Vec::new();
            client.read_to_end(&mut response).unwrap();
            assert!(
                response.windows(2).any(|window| window == b"ok"),
                "exchange {index} failed: {response:?}"
            );
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                let sockets = lock_mutex(&proxy.splices.sockets).len();
                let workers = lock_mutex(&proxy.splices.workers).len();
                if sockets <= MAX_SPLICE && workers <= MAX_SPLICE {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "exchange {index} retained sockets={sockets} workers={workers}"
                );
                thread::sleep(Duration::from_millis(5));
            }
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let (sockets, workers, fds) = loop {
            let sockets = lock_mutex(&proxy.splices.sockets).len();
            let workers = lock_mutex(&proxy.splices.workers).len();
            let fds = host_fd_count();
            if sockets == 0 && workers == 0 {
                break (sockets, workers, fds);
            }
            assert!(
                std::time::Instant::now() < deadline,
                "finished splices still registered sockets={sockets} workers={workers} fds={fds} before={before}"
            );
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(sockets, 0);
        assert_eq!(workers, 0);
        assert!(
            fds <= before + 12,
            "host descriptors grew from {before} to {fds}"
        );
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
    }

    #[test]
    fn confined_pi_splice_returns_the_whole_response_after_a_45s_stall() {
        assert_eq!(SPLICE_IO_TIMEOUT, Duration::from_secs(300));
        let stub = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = ModelEndpoint::parse(&format!(
            "http://127.0.0.1:{}/v1",
            stub.local_addr().unwrap().port()
        ))
        .unwrap();
        let proxy = ModelProxy::start(&endpoint, 2, "generation").unwrap();
        let body = b"whole-response-body";
        let response = format!(
            "HTTP/1.0 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            std::str::from_utf8(body).unwrap()
        );
        let expected = response.as_bytes().to_vec();
        let (done, result) = mpsc::channel();
        thread::spawn(move || {
            let (mut stream, _) = stub.accept().unwrap();
            let request = read_headers(&mut stream);
            if !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let _ = done.send(Err("request headers incomplete"));
                return;
            }
            // Stay silent for 45s. A 30s request-direction timeout would
            // half-close this socket before the reply is written.
            stream
                .set_read_timeout(Some(Duration::from_secs(45)))
                .unwrap();
            let silence = Instant::now();
            let mut extra = [0u8; 1];
            match stream.read(&mut extra) {
                // Linux reports `SO_RCVTIMEO` as `WouldBlock` (EAGAIN). Either
                // idle error means the proxy did not half-close the upstream.
                Err(error)
                    if error.kind() == io::ErrorKind::TimedOut
                        || error.kind() == io::ErrorKind::WouldBlock =>
                {
                    if silence.elapsed() < Duration::from_secs(40) {
                        let _ = done.send(Err("upstream silence ended before 45s"));
                        return;
                    }
                }
                Ok(0) => {
                    let _ = done.send(Err("proxy half-closed before the reply"));
                    return;
                }
                Ok(_) => {
                    let _ = done.send(Err("proxy wrote during the stall"));
                    return;
                }
                Err(_) => {
                    let _ = done.send(Err("stall read failed"));
                    return;
                }
            }
            if stream.write_all(response.as_bytes()).is_err()
                || stream.shutdown(Shutdown::Write).is_err()
            {
                let _ = done.send(Err("reply failed"));
                return;
            }
            let _ = done.send(Ok(()));
        });
        let mut client = UnixStream::connect(proxy.directory().join(SOCKET_NAME)).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(70)))
            .unwrap();
        client
            .write_all(b"GET /v1 HTTP/1.0\r\nHost: stub\r\n\r\n")
            .unwrap();
        let started = Instant::now();
        let mut received = Vec::new();
        client.read_to_end(&mut received).unwrap();
        let elapsed = started.elapsed();
        result
            .recv_timeout(Duration::from_secs(5))
            .expect("stub did not finish")
            .expect("stall was cut short");
        assert!(
            elapsed >= Duration::from_secs(40) && elapsed < Duration::from_secs(90),
            "45s stall took {elapsed:?}"
        );
        assert_eq!(received, expected);
    }

    #[test]
    fn confined_pi_model_proxy_refuses_the_connection_past_the_allowance() {
        let stub = TcpListener::bind("127.0.0.1:0").unwrap();
        stub.set_nonblocking(true).unwrap();
        let endpoint =
            ModelEndpoint::parse(&format!("http://{}/v1", stub.local_addr().unwrap())).unwrap();
        let proxy = ModelProxy::start(&endpoint, 40, "generation").unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let served = Arc::new(AtomicUsize::new(0));
        let flag = Arc::clone(&stop);
        let served_thread = Arc::clone(&served);
        let server = thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                match stub.accept() {
                    Ok((mut stream, _)) => {
                        served_thread.fetch_add(1, Ordering::Relaxed);
                        let _ = read_headers(&mut stream);
                        let body = b"ok";
                        let header = format!(
                            "HTTP/1.0 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(body);
                        let _ = stream.shutdown(Shutdown::Both);
                    }
                    Err(error)
                        if error.kind() == io::ErrorKind::WouldBlock
                            || error.kind() == io::ErrorKind::Interrupted =>
                    {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        for index in 0..40 {
            let mut client = UnixStream::connect(proxy.directory().join(SOCKET_NAME)).unwrap();
            client
                .write_all(b"GET / HTTP/1.0\r\nHost: stub\r\n\r\n")
                .unwrap();
            client.shutdown(Shutdown::Write).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut response = Vec::new();
            client.read_to_end(&mut response).unwrap();
            assert!(
                response.windows(2).any(|window| window == b"ok"),
                "exchange {index} failed: {response:?}"
            );
        }
        let open = proxy.counts();
        assert_eq!(open["allowance"], serde_json::json!(40));
        assert_eq!(open["accepted"], serde_json::json!(40));
        assert_eq!(open["refused"], serde_json::json!(0));
        assert_eq!(open["scope"], "generation");
        assert!(open.get("reason").is_none());
        assert!(!proxy.exhausted());
        let mut overflow = UnixStream::connect(proxy.directory().join(SOCKET_NAME)).unwrap();
        overflow
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut byte = [0u8; 1];
        match overflow.read(&mut byte) {
            Ok(0) => {}
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
            result => panic!("41st connection was not refused: {result:?}"),
        }
        assert!(proxy.exhausted());
        let counts = proxy.counts();
        assert_eq!(counts["allowance"], serde_json::json!(40));
        assert_eq!(counts["accepted"], serde_json::json!(40));
        assert_eq!(counts["refused"], serde_json::json!(1));
        assert_eq!(counts["scope"], "generation");
        assert_eq!(counts["reason"], "runtime_budget_exhausted");
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            assert_eq!(
                served.load(Ordering::Relaxed),
                40,
                "the 41st connection was spliced"
            );
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
    }

    #[test]
    fn confined_pi_model_proxy_drop_during_a_45s_stall_returns_promptly() {
        let stub = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = stub.local_addr().unwrap().port();
        let endpoint = ModelEndpoint::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let proxy = ModelProxy::start(&endpoint, 2, "generation").unwrap();
        let (eof, upstream_eof) = mpsc::channel();
        thread::spawn(move || {
            let (mut upstream, _) = stub.accept().unwrap();
            upstream
                .set_read_timeout(Some(Duration::from_secs(45)))
                .unwrap();
            let mut buf = [0u8; 64];
            loop {
                match upstream.read(&mut buf) {
                    Ok(0) => {
                        let _ = eof.send(true);
                        break;
                    }
                    Ok(_) => continue,
                    Err(_) => {
                        let _ = eof.send(false);
                        break;
                    }
                }
            }
        });
        let mut client = UnixStream::connect(proxy.directory().join(SOCKET_NAME)).unwrap();
        client.write_all(b"still-open").unwrap();
        thread::sleep(Duration::from_secs(1));
        let started = Instant::now();
        drop(proxy);
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "drop during a 45s stall took {elapsed:?}"
        );
        assert!(
            upstream_eof.recv_timeout(Duration::from_secs(2)).unwrap(),
            "upstream did not read EOF"
        );
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut byte = [0u8; 8];
        assert_eq!(client.read(&mut byte).unwrap(), 0);
    }

    fn host_fd_count() -> usize {
        fs::read_dir("/proc/self/fd")
            .map(|entries| entries.count())
            .unwrap_or(0)
    }
}
