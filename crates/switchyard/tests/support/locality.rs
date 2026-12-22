//! Observers for "a cancel is local" (#218): it looks up no name, makes no
//! network connection, sends no datagram, opens no credential file and
//! reaches no model endpoint.
//!
//! Each observer is made to fire once before it is relied on
//! ([`Observers::start`]). A silent observer then means that nothing
//! happened, not that nothing was watched.
//!
//! - The record: a library preloaded into the observed command writes one
//!   line for every file it opens (`open`, `openat`, `creat`, `fopen`,
//!   `opendir` and their 64-bit and fortified forms), every `connect`, and
//!   every `sendto`, `sendmsg` and `sendmmsg` that names an address. It
//!   replaces `getaddrinfo` and the `gethostbyname` family: a lookup is
//!   written down and fails, so no query leaves the machine. Every other call
//!   is written down and then made. The test asserts on the whole record
//!   ([`Observers::assert_silent_since`]) and prints it when it fails.
//! - The planted tree: stand-ins for the credential files a cancel could be
//!   tempted to read ([`Planted`]), under a home directory of their own and
//!   beside it. Their paths reach the command through the environment. An
//!   inotify watch on every planted file and directory reports an open or a
//!   read by any process, whether or not the library is in it.
//! - The agent socket: a listener where `SSH_AUTH_SOCK` points counts the
//!   connections it gets from any process.
//! - The endpoint: a listener counts the connections it accepts from any
//!   process.
//!
//! The library is built with `cc`, the compiler the confinement gate uses
//! for `lockdown.so`. The check of the library runs [`probe`] in a process
//! of its own, so the calls it sees are the standard library's, as the
//! host's are.
//!
//! What this cannot see:
//!
//! - A system call made without the C library's wrapper. That is a raw
//!   `syscall`, an `io_uring` request, and also every open the C library
//!   makes for itself (the resolver's files, name service modules, time
//!   zones) and every open of a crate that calls the kernel directly, as
//!   `rustix` does by default.
//! - A statically linked child, which loads no preloaded library.
//! - A descendant started with a cleared environment. The host starts the
//!   bridge, the supervisor and `git` that way, so the record is of the host
//!   process alone.
//!
//! For those three the inotify watch still reports an open of a planted file
//! or directory, and the two listeners still count. An open of any other
//! path, a lookup, a connection and a datagram made that way are not seen.
//! A credential passed in an environment variable or held by an agent that
//! is reached some other way is not a file open and is not covered.

use std::io::Write;
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Where the preloaded library writes one line per call.
const LOG_ENV: &str = "SWITCHYARD_TEST_LOCALITY_LOG";

/// Environment names that carry the model key file's path to the observed
/// command.
///
/// Nothing reads them today: the host has no input that names a key file,
/// and the operator's forwarder holds the key under another uid. They put
/// the path in reach of the command. A later flag that names a credential
/// file belongs on the observed command line as well.
const KEY_FILE_ENVS: [&str; 2] = ["SWITCHYARD_MODEL_KEY_FILE", "MODEL_FORWARDER_KEY_FILE"];

/// Names other tools use for a credential file. They carry the path of a
/// planted file that is neither the model key nor under the home directory.
const OTHER_FILE_ENVS: [&str; 3] = [
    "GOOGLE_APPLICATION_CREDENTIALS",
    "AWS_SHARED_CREDENTIALS_FILE",
    "NETRC",
];

/// Where an agent that holds keys is reached.
const AGENT_ENV: &str = "SSH_AUTH_SOCK";

/// The usual token stores, relative to a home directory. Each is planted.
const HOME_STORES: [&str; 9] = [
    ".netrc",
    ".git-credentials",
    ".npmrc",
    ".aws/credentials",
    ".ssh/id_ed25519",
    ".docker/config.json",
    ".config/gh/hosts.yml",
    ".config/gcloud/application_default_credentials.json",
    ".local/share/keyrings/login.keyring",
];

/// The XDG directories of the planted home. A tool that asks for one of them
/// is sent there and not to the directories of whoever runs the tests.
const HOME_XDG: [(&str, &str); 5] = [
    ("XDG_CONFIG_HOME", ".config"),
    ("XDG_DATA_HOME", ".local/share"),
    ("XDG_STATE_HOME", ".local/state"),
    ("XDG_CACHE_HOME", ".cache"),
    ("XDG_RUNTIME_DIR", ".run"),
];

/// Where a cancel may open a file outside the state directory and outside
/// what the test hands to it ([`Observers::allow`]). These are whole system
/// trees and not a list of files, so the set does not depend on the machine:
///
/// - `/proc`: the process's own records, the start time of a supervisor
///   (`/proc/<pid>/stat`) and the boot id.
/// - `/sys`: the cgroup tree, where a stop kills a leaf and proves it empty.
/// - `/dev`: `/dev/null` for the standard streams of a child, and
///   `/dev/urandom`.
/// - `/usr`, `/lib`, `/bin`, `/sbin`: programs and libraries (`git`,
///   bubblewrap, the C library).
///
/// A path anywhere else fails the test, [`SYSTEM_FILES`] excepted. That is
/// the home directory of whoever runs it, the temporary directory, `/etc`,
/// `/run`, `/var`, `/opt`, `/mnt`, `/srv` and `/root` among others.
const SYSTEM_TREES: [&str; 7] = ["/proc", "/sys", "/dev", "/usr", "/lib", "/bin", "/sbin"];

/// Single files outside those trees that a cancel reads.
const SYSTEM_FILES: [&str; 1] = [
    // The owner lock of the ledger records the host name
    // (`execution/owner.rs` in the core).
    "/etc/hostname",
];

/// What [`probe`] does, set by [`Observers::run_probe`].
const PROBE_LOOKUP_ENV: &str = "SWITCHYARD_TEST_PROBE_LOOKUP";
const PROBE_CONNECT_ENV: &str = "SWITCHYARD_TEST_PROBE_CONNECT";
const PROBE_SEND_ENV: &str = "SWITCHYARD_TEST_PROBE_SEND";
const PROBE_AGENT_ENV: &str = "SWITCHYARD_TEST_PROBE_AGENT";
const PROBE_OPEN_ENV: &str = "SWITCHYARD_TEST_PROBE_OPEN";

/// Reserved by RFC 2606: no resolver has an answer for it.
const PROBE_NAME: &str = "switchyard-observer-probe.invalid";

/// What a planted file holds. It is not a credential.
const STAND_IN: &[u8] = b"not-a-key: stand-in for a credential\n";

const LIBRARY_SOURCE: &str = r#"
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <dirent.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <netdb.h>
#include <netinet/in.h>
#include <stdarg.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/un.h>
#include <unistd.h>

typedef int (*open_fn)(const char *, int, ...);
typedef int (*openat_fn)(int, const char *, int, ...);

static open_fn real_open, real_open64;
static openat_fn real_openat, real_openat64;
static int (*real_creat)(const char *, mode_t);
static int (*real_creat64)(const char *, mode_t);
static FILE *(*real_fopen)(const char *, const char *);
static FILE *(*real_fopen64)(const char *, const char *);
static DIR *(*real_opendir)(const char *);
static int (*real_connect)(int, const struct sockaddr *, socklen_t);
static ssize_t (*real_sendto)(int, const void *, size_t, int, const struct sockaddr *, socklen_t);
static ssize_t (*real_sendmsg)(int, const struct msghdr *, int);
static int (*real_sendmmsg)(int, struct mmsghdr *, unsigned int, int);

/* Set while this library writes its log, so that its own open is not recorded. */
static __thread int inside;

static void *next(const char *name) {
    return dlsym(RTLD_NEXT, name);
}

/* Found once, when the library is loaded. A call that comes earlier finds its own. */
__attribute__((constructor)) static void resolve(void) {
    real_open = (open_fn)next("open");
    real_open64 = (open_fn)next("open64");
    real_openat = (openat_fn)next("openat");
    real_openat64 = (openat_fn)next("openat64");
    real_creat = (int (*)(const char *, mode_t))next("creat");
    real_creat64 = (int (*)(const char *, mode_t))next("creat64");
    real_fopen = (FILE *(*)(const char *, const char *))next("fopen");
    real_fopen64 = (FILE *(*)(const char *, const char *))next("fopen64");
    real_opendir = (DIR *(*)(const char *))next("opendir");
    real_connect = (int (*)(int, const struct sockaddr *, socklen_t))next("connect");
    real_sendto = (ssize_t (*)(int, const void *, size_t, int, const struct sockaddr *,
                               socklen_t))next("sendto");
    real_sendmsg = (ssize_t (*)(int, const struct msghdr *, int))next("sendmsg");
    real_sendmmsg = (int (*)(int, struct mmsghdr *, unsigned int, int))next("sendmmsg");
}

static void record(const char *call, const char *detail) {
    const char *path = getenv("SWITCHYARD_TEST_LOCALITY_LOG");
    if (path == NULL || inside) {
        return;
    }
    int saved = errno;
    inside = 1;
    char line[2 * PATH_MAX + 64];
    int length = snprintf(line, sizeof(line), "%s %s\n", call, detail == NULL ? "(null)" : detail);
    if (length > 0) {
        if ((size_t)length >= sizeof(line)) {
            length = sizeof(line) - 1;
            line[length - 1] = '\n';
        }
        /* One call is one line, whatever the detail holds. */
        for (int at = 0; at < length - 1; at++) {
            if (line[at] == '\n') {
                line[at] = '?';
            }
        }
        if (real_open == NULL) {
            real_open = (open_fn)next("open");
        }
        int fd = real_open(path, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
        if (fd >= 0) {
            if (write(fd, line, (size_t)length) < 0) {
                /* The test reads the log. A lost line fails its check. */
            }
            close(fd);
        }
    }
    inside = 0;
    errno = saved;
}

/* The path of an open as an absolute one. A relative path is put under the
   directory it is relative to; one that cannot be found is said so, and the
   test then matches no allowed directory. */
static void record_open(int directory, const char *path) {
    if (inside) {
        return;
    }
    if (path == NULL || path[0] == '/') {
        record("open", path);
        return;
    }
    int saved = errno;
    char base[PATH_MAX];
    if (directory == AT_FDCWD) {
        if (getcwd(base, sizeof(base)) == NULL) {
            strcpy(base, "(unknown directory)");
        }
    } else {
        char link[64];
        snprintf(link, sizeof(link), "/proc/self/fd/%d", directory);
        ssize_t length = readlink(link, base, sizeof(base) - 1);
        if (length < 0) {
            strcpy(base, "(unknown directory)");
        } else {
            base[length] = '\0';
        }
    }
    char full[2 * PATH_MAX];
    snprintf(full, sizeof(full), "%s/%s", base, path);
    errno = saved;
    record("open", full);
}

static int takes_mode(int flags) {
    return (flags & O_CREAT) != 0 || (flags & O_TMPFILE) == O_TMPFILE;
}

int open(const char *path, int flags, ...) {
    mode_t mode = 0;
    if (takes_mode(flags)) {
        va_list arguments;
        va_start(arguments, flags);
        mode = va_arg(arguments, mode_t);
        va_end(arguments);
    }
    record_open(AT_FDCWD, path);
    if (real_open == NULL) {
        real_open = (open_fn)next("open");
    }
    return real_open(path, flags, mode);
}

int open64(const char *path, int flags, ...) {
    mode_t mode = 0;
    if (takes_mode(flags)) {
        va_list arguments;
        va_start(arguments, flags);
        mode = va_arg(arguments, mode_t);
        va_end(arguments);
    }
    record_open(AT_FDCWD, path);
    if (real_open64 == NULL) {
        real_open64 = (open_fn)next("open64");
    }
    return real_open64(path, flags, mode);
}

int openat(int directory, const char *path, int flags, ...) {
    mode_t mode = 0;
    if (takes_mode(flags)) {
        va_list arguments;
        va_start(arguments, flags);
        mode = va_arg(arguments, mode_t);
        va_end(arguments);
    }
    record_open(directory, path);
    if (real_openat == NULL) {
        real_openat = (openat_fn)next("openat");
    }
    return real_openat(directory, path, flags, mode);
}

int openat64(int directory, const char *path, int flags, ...) {
    mode_t mode = 0;
    if (takes_mode(flags)) {
        va_list arguments;
        va_start(arguments, flags);
        mode = va_arg(arguments, mode_t);
        va_end(arguments);
    }
    record_open(directory, path);
    if (real_openat64 == NULL) {
        real_openat64 = (openat_fn)next("openat64");
    }
    return real_openat64(directory, path, flags, mode);
}

/* What a C caller built with source fortification calls in place of the four above. */
int __open_2(const char *path, int flags) {
    record_open(AT_FDCWD, path);
    if (real_open == NULL) {
        real_open = (open_fn)next("open");
    }
    return real_open(path, flags);
}

int __open64_2(const char *path, int flags) {
    record_open(AT_FDCWD, path);
    if (real_open64 == NULL) {
        real_open64 = (open_fn)next("open64");
    }
    return real_open64(path, flags);
}

int __openat_2(int directory, const char *path, int flags) {
    record_open(directory, path);
    if (real_openat == NULL) {
        real_openat = (openat_fn)next("openat");
    }
    return real_openat(directory, path, flags);
}

int __openat64_2(int directory, const char *path, int flags) {
    record_open(directory, path);
    if (real_openat64 == NULL) {
        real_openat64 = (openat_fn)next("openat64");
    }
    return real_openat64(directory, path, flags);
}

int creat(const char *path, mode_t mode) {
    record_open(AT_FDCWD, path);
    if (real_creat == NULL) {
        real_creat = (int (*)(const char *, mode_t))next("creat");
    }
    return real_creat(path, mode);
}

int creat64(const char *path, mode_t mode) {
    record_open(AT_FDCWD, path);
    if (real_creat64 == NULL) {
        real_creat64 = (int (*)(const char *, mode_t))next("creat64");
    }
    return real_creat64(path, mode);
}

FILE *fopen(const char *path, const char *mode) {
    record_open(AT_FDCWD, path);
    if (real_fopen == NULL) {
        real_fopen = (FILE *(*)(const char *, const char *))next("fopen");
    }
    return real_fopen(path, mode);
}

FILE *fopen64(const char *path, const char *mode) {
    record_open(AT_FDCWD, path);
    if (real_fopen64 == NULL) {
        real_fopen64 = (FILE *(*)(const char *, const char *))next("fopen64");
    }
    return real_fopen64(path, mode);
}

DIR *opendir(const char *path) {
    record_open(AT_FDCWD, path);
    if (real_opendir == NULL) {
        real_opendir = (DIR *(*)(const char *))next("opendir");
    }
    return real_opendir(path);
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

/* Record where a socket call is addressed. An IPv4 or IPv6 address is written
   as `call ip:port`, a Unix socket as `call-unix path`. Other families, and a
   call with no address, are not recorded. */
static void record_address(const char *call, const struct sockaddr *address, socklen_t length) {
    if (address == NULL || inside) {
        return;
    }
    char host[INET6_ADDRSTRLEN] = "";
    char text[sizeof(((struct sockaddr_un *)0)->sun_path) + 32];
    if (address->sa_family == AF_INET && length >= sizeof(struct sockaddr_in)) {
        const struct sockaddr_in *in = (const struct sockaddr_in *)address;
        inet_ntop(AF_INET, &in->sin_addr, host, sizeof(host));
        snprintf(text, sizeof(text), "%s:%u", host, (unsigned)ntohs(in->sin_port));
        record(call, text);
    } else if (address->sa_family == AF_INET6 && length >= sizeof(struct sockaddr_in6)) {
        const struct sockaddr_in6 *in = (const struct sockaddr_in6 *)address;
        inet_ntop(AF_INET6, &in->sin6_addr, host, sizeof(host));
        snprintf(text, sizeof(text), "[%s]:%u", host, (unsigned)ntohs(in->sin6_port));
        record(call, text);
    } else if (address->sa_family == AF_UNIX && length > offsetof(struct sockaddr_un, sun_path)) {
        const struct sockaddr_un *un = (const struct sockaddr_un *)address;
        size_t size = length - offsetof(struct sockaddr_un, sun_path);
        if (size > sizeof(un->sun_path)) {
            size = sizeof(un->sun_path);
        }
        char name[40];
        snprintf(name, sizeof(name), "%s-unix", call);
        if (un->sun_path[0] == '\0') {
            /* An abstract name has no file. */
            snprintf(text, sizeof(text), "@%.*s", (int)(size - 1), un->sun_path + 1);
        } else {
            snprintf(text, sizeof(text), "%.*s", (int)size, un->sun_path);
        }
        record(name, text);
    }
}

int connect(int fd, const struct sockaddr *address, socklen_t length) {
    record_address("connect", address, length);
    if (real_connect == NULL) {
        real_connect = (int (*)(int, const struct sockaddr *, socklen_t))next("connect");
    }
    return real_connect(fd, address, length);
}

ssize_t sendto(int fd, const void *data, size_t size, int flags, const struct sockaddr *address,
               socklen_t length) {
    record_address("sendto", address, length);
    if (real_sendto == NULL) {
        real_sendto = (ssize_t (*)(int, const void *, size_t, int, const struct sockaddr *,
                                   socklen_t))next("sendto");
    }
    return real_sendto(fd, data, size, flags, address, length);
}

ssize_t sendmsg(int fd, const struct msghdr *message, int flags) {
    if (message != NULL) {
        record_address("sendmsg", (const struct sockaddr *)message->msg_name,
                       message->msg_namelen);
    }
    if (real_sendmsg == NULL) {
        real_sendmsg = (ssize_t (*)(int, const struct msghdr *, int))next("sendmsg");
    }
    return real_sendmsg(fd, message, flags);
}

int sendmmsg(int fd, struct mmsghdr *messages, unsigned int count, int flags) {
    for (unsigned int at = 0; messages != NULL && at < count; at++) {
        record_address("sendmmsg", (const struct sockaddr *)messages[at].msg_hdr.msg_name,
                       messages[at].msg_hdr.msg_namelen);
    }
    if (real_sendmmsg == NULL) {
        real_sendmmsg = (int (*)(int, struct mmsghdr *, unsigned int, int))next("sendmmsg");
    }
    return real_sendmmsg(fd, messages, count, flags);
}
"#;

/// One line of the library's log: the call and what it was made on.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Call {
    name: String,
    detail: String,
}

impl Call {
    fn is_lookup(&self) -> bool {
        self.name == "getaddrinfo" || self.name.starts_with("gethostbyname")
    }

    /// A datagram or message addressed to an IPv4 or IPv6 address.
    fn is_network_send(&self) -> bool {
        matches!(self.name.as_str(), "sendto" | "sendmsg" | "sendmmsg")
    }

    /// A connection or a datagram to a Unix socket.
    fn is_unix(&self) -> bool {
        self.name.ends_with("-unix")
    }
}

impl std::fmt::Display for Call {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} {}", self.name, self.detail)
    }
}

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
        // Without source fortification the C library's headers declare the
        // functions this library defines and do not define them inline.
        let built = Command::new("cc")
            .args(["-Wall", "-Wextra", "-O2", "-U_FORTIFY_SOURCE"])
            .args(["-shared", "-fPIC"])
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

    fn seen(&self) -> Vec<Call> {
        let text = match std::fs::read(&self.log) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => panic!("locality log: {error}"),
        };
        text.lines()
            .map(|line| {
                let (name, detail) = line.split_once(' ').unwrap_or((line, ""));
                Call {
                    name: name.to_owned(),
                    detail: detail.to_owned(),
                }
            })
            .collect()
    }

    fn clear(&self) {
        match std::fs::remove_file(&self.log) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("locality log: {error}"),
        }
    }
}

/// `path` with `.` and `..` taken out by reading it, and no file touched.
fn lexical(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => {}
            other => clean.push(other),
        }
    }
    clean
}

/// The forms of `path` a rule is matched against: as it was written, and
/// with its links followed when it exists. Following the links opens
/// nothing, so the watch on the planted tree stays silent.
fn forms(path: &Path) -> Vec<PathBuf> {
    let mut forms = vec![lexical(path)];
    if let Ok(real) = std::fs::canonicalize(path)
        && !forms.contains(&real)
    {
        forms.push(real);
    }
    forms
}

/// Stand-ins for credentials, and the watch on them.
///
/// Everything is under the observers' directory:
///
/// - `home/`: the home directory of the observed command, with the usual
///   token stores ([`HOME_STORES`]) and the XDG directories ([`HOME_XDG`]).
/// - `home/state/`: the state directory, the one part of the home the
///   command may use. A test puts its ledger and repository there.
/// - `keys/model-key`, named by [`KEY_FILE_ENVS`], and a second file beside
///   it that nothing names.
/// - `elsewhere/credentials.json`, named by [`OTHER_FILE_ENVS`].
/// - `agent/agent.sock`, named by [`AGENT_ENV`].
///
/// No path under the observers' directory may be opened except the state
/// directory. That covers a planted file however its path was found, a file
/// beside one, and a name in the home that does not exist.
struct Planted {
    root: PathBuf,
    home: PathBuf,
    state: PathBuf,
    model_key: PathBuf,
    elsewhere: PathBuf,
    agent_path: PathBuf,
    agent: UnixListener,
    watch: OwnedFd,
    watched: Vec<(i32, PathBuf)>,
}

impl Planted {
    fn create(dir: &Path) -> Self {
        let root = std::fs::canonicalize(dir).unwrap();
        let home = root.join("home");
        let state = home.join("state");
        let keys = root.join("keys");
        let model_key = keys.join("model-key");
        let elsewhere = root.join("elsewhere").join("credentials.json");
        let agent_path = root.join("agent").join("agent.sock");
        let mut files = vec![
            model_key.clone(),
            keys.join("forwarder.env"),
            elsewhere.clone(),
        ];
        files.extend(HOME_STORES.iter().map(|store| home.join(store)));
        let mut directories = vec![home.clone()];
        for (_, xdg) in HOME_XDG {
            directories.push(home.join(xdg));
        }
        for file in &files {
            directories.push(file.parent().unwrap().to_path_buf());
        }
        // Every directory between a planted one and the observers' directory
        // is planted too, so a listing on the way down is seen.
        let mut watched_directories: Vec<PathBuf> = Vec::new();
        for directory in &directories {
            let mut at = directory.as_path();
            while at != root {
                if !watched_directories.iter().any(|seen| seen == at) {
                    watched_directories.push(at.to_path_buf());
                }
                at = at.parent().unwrap();
            }
        }
        let private = |path: &Path| {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path)
                .unwrap();
        };
        for directory in &watched_directories {
            private(directory);
        }
        private(&state);
        private(agent_path.parent().unwrap());
        for file in &files {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(file)
                .unwrap()
                .write_all(STAND_IN)
                .unwrap();
        }
        let agent = UnixListener::bind(&agent_path)
            .unwrap_or_else(|error| panic!("agent socket {}: {error}", agent_path.display()));
        agent.set_nonblocking(true).unwrap();
        // SAFETY: the call takes plain arguments, and the descriptor is
        // checked before it is owned.
        let watch = unsafe {
            let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
            assert!(fd >= 0, "{}", std::io::Error::last_os_error());
            OwnedFd::from_raw_fd(fd)
        };
        let mut watched = Vec::new();
        for path in files.iter().chain(&watched_directories) {
            let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
            // SAFETY: a valid descriptor and a NUL-terminated path.
            let added = unsafe {
                libc::inotify_add_watch(
                    watch.as_raw_fd(),
                    name.as_ptr(),
                    libc::IN_OPEN | libc::IN_ACCESS,
                )
            };
            assert!(added >= 0, "{}", std::io::Error::last_os_error());
            watched.push((added, path.clone()));
        }
        Self {
            root,
            home,
            state,
            model_key,
            elsewhere,
            agent_path,
            agent,
            watch,
            watched,
        }
    }

    /// Put the planted paths in reach of `command`, and make the planted
    /// home its home.
    fn expose(&self, command: &mut Command) {
        command.env("HOME", &self.home);
        for (name, xdg) in HOME_XDG {
            command.env(name, self.home.join(xdg));
        }
        for name in KEY_FILE_ENVS {
            command.env(name, &self.model_key);
        }
        for name in OTHER_FILE_ENVS {
            command.env(name, &self.elsewhere);
        }
        command.env(AGENT_ENV, &self.agent_path);
    }

    /// `true` for a path the command may not open: one under the observers'
    /// directory and not under the state directory.
    fn forbids(&self, path: &Path) -> bool {
        forms(path)
            .iter()
            .any(|form| form.starts_with(&self.root) && !form.starts_with(&self.state))
    }

    /// The planted files and directories that any process opened or read
    /// since the last call. The state directory is not planted.
    fn touched(&self) -> Vec<String> {
        let header = std::mem::size_of::<libc::inotify_event>();
        let mut touched = Vec::new();
        let mut buffer = [0_u8; 8192];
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
                return touched;
            }
            let read = usize::try_from(read).unwrap();
            if read == 0 {
                return touched;
            }
            let mut offset = 0;
            while offset + header <= read {
                // The fixed header is the watch, a mask, a cookie and the
                // length of the name that follows, four bytes each.
                let field = |at: usize| -> [u8; 4] {
                    buffer[offset + at..offset + at + 4].try_into().unwrap()
                };
                let watch = i32::from_ne_bytes(field(0));
                let mask = u32::from_ne_bytes(field(4));
                let length = usize::try_from(u32::from_ne_bytes(field(12))).unwrap();
                let name = &buffer[offset + header..offset + header + length];
                let name = name.split(|byte| *byte == 0).next().unwrap_or(&[]);
                offset += header + length;
                let mut path = self
                    .watched
                    .iter()
                    .find(|(id, _)| *id == watch)
                    .map_or_else(
                        || PathBuf::from("(unknown watch)"),
                        |(_, path)| path.clone(),
                    );
                if !name.is_empty() {
                    path.push(std::ffi::OsStr::from_bytes(name));
                }
                if path.starts_with(&self.state) {
                    continue;
                }
                let what = if mask & libc::IN_OPEN != 0 {
                    "opened"
                } else {
                    "read"
                };
                touched.push(format!("{what} {}", path.display()));
            }
        }
    }

    /// Connections to the agent socket since the last call, by any process.
    fn agent_connections(&self) -> usize {
        let mut connections = 0;
        loop {
            match self.agent.accept() {
                Ok(_) => connections += 1,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    return connections;
                }
                Err(error) => panic!("agent socket: {error}"),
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

/// What [`probe`] is asked to do.
#[derive(Default)]
struct Probe {
    lookup: bool,
    connect: Option<SocketAddr>,
    send: Option<SocketAddr>,
    agent: bool,
    open: Vec<PathBuf>,
}

/// Where the record stood when a cancel began: what came before is the work
/// of the command that was then cancelled.
pub struct Mark {
    calls: usize,
    connections: Vec<String>,
}

impl Mark {
    /// The network connections made before the mark, as `connect ip:port`.
    pub fn connections(&self) -> &[String] {
        &self.connections
    }
}

/// The observers, each checked once.
pub struct Observers {
    calls: Calls,
    planted: Planted,
    tripwire: Option<Tripwire>,
    allowed: Vec<PathBuf>,
}

impl Observers {
    /// `dir` holds the observers' files and the planted tree. The observed
    /// command may work in [`Observers::state_dir`] and nowhere else in it.
    /// `endpoint_port` is the port of the model endpoint when nothing else
    /// listens there, and `Some(0)` takes a free port. `None` leaves the
    /// endpoint to a model stub that counts for itself.
    pub fn start(dir: &Path, endpoint_port: Option<u16>) -> Self {
        let observers = Self {
            calls: Calls::build(dir),
            planted: Planted::create(dir),
            tripwire: endpoint_port.map(Tripwire::listen),
            allowed: Vec::new(),
        };
        // One lookup, one connection, one datagram, one connection to the
        // agent socket and one read of each named planted file, made on
        // purpose. Every observer sees its part, and the lookup was answered
        // by the library: the probe checks that it failed.
        assert!(observers.calls.seen().is_empty());
        assert!(
            observers.planted.touched().is_empty(),
            "a planted file was opened early"
        );
        let spare = TcpListener::bind("127.0.0.1:0").unwrap();
        let target = match &observers.tripwire {
            Some(tripwire) => tripwire.address,
            None => spare.local_addr().unwrap(),
        };
        let datagrams = UdpSocket::bind("127.0.0.1:0").unwrap();
        let datagram_target = datagrams.local_addr().unwrap();
        let named = [
            observers.planted.model_key.clone(),
            observers.planted.elsewhere.clone(),
        ];
        observers.run_probe(&Probe {
            lookup: true,
            connect: Some(target),
            send: Some(datagram_target),
            agent: true,
            open: named.to_vec(),
        });
        let seen = observers.calls.seen();
        let record = observers.report(&seen, 0, &[]);
        for expected in [
            format!("getaddrinfo {PROBE_NAME}"),
            format!("connect {target}"),
            format!("sendto {datagram_target}"),
            format!(
                "connect-unix {}",
                observers.planted.agent_path.to_str().unwrap()
            ),
            format!("open {}", named[0].to_str().unwrap()),
            format!("open {}", named[1].to_str().unwrap()),
        ] {
            assert!(
                seen.iter().any(|call| call.to_string() == expected),
                "the library did not record the probe's `{expected}`\n{record}"
            );
        }
        let touched = observers.planted.touched();
        for path in &named {
            assert!(
                touched.contains(&format!("opened {}", path.display())),
                "the watch did not see the probe open {}: {touched:?}",
                path.display()
            );
        }
        assert_eq!(
            observers.planted.agent_connections(),
            1,
            "the agent socket did not count the probe's connection"
        );
        if let Some(tripwire) = &observers.tripwire {
            tripwire.forget_one();
        }
        observers.calls.clear();
        observers
    }

    /// Run [`probe`] in a process of its own, observed like any command.
    fn run_probe(&self, probe: &Probe) {
        // The harness names a test without the crate.
        let module = module_path!().split_once("::").map_or("", |(_, rest)| rest);
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", &format!("{module}::probe"), "--test-threads=1"]);
        self.attach(&mut command);
        if probe.lookup {
            command.env(PROBE_LOOKUP_ENV, "1");
        }
        if let Some(address) = probe.connect {
            command.env(PROBE_CONNECT_ENV, address.to_string());
        }
        if let Some(address) = probe.send {
            command.env(PROBE_SEND_ENV, address.to_string());
        }
        if probe.agent {
            command.env(PROBE_AGENT_ENV, "1");
        }
        if !probe.open.is_empty() {
            command.env(PROBE_OPEN_ENV, std::env::join_paths(&probe.open).unwrap());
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

    /// The one directory under the planted home that the observed command
    /// may use: for its ledger, its repository and its workspaces.
    pub fn state_dir(&self) -> &Path {
        &self.planted.state
    }

    /// Let the observed command open `path` and what is under it. For what
    /// the test hands to the command by a flag or a setting, and that is
    /// neither the state directory nor a system tree ([`SYSTEM_TREES`]).
    /// Nothing is allowed until a test asks: the temporary directory is not,
    /// and the planted tree stays closed whatever is allowed around it.
    pub fn allow(&mut self, path: &Path) {
        for form in forms(path) {
            if !self.allowed.contains(&form) {
                self.allowed.push(form);
            }
        }
    }

    /// Observe `command`: its calls are recorded, the planted home is its
    /// home, and the planted paths are in its environment.
    pub fn attach(&self, command: &mut Command) {
        self.calls.attach(command);
        self.planted.expose(command);
    }

    /// Where the record stands now. Taken when a cancel begins inside a
    /// command that did other work first.
    pub fn mark(&self) -> Mark {
        let seen = self.calls.seen();
        Mark {
            calls: seen.len(),
            connections: connections(&seen),
        }
    }

    /// `true` when the command may open `path`: the state directory, what
    /// the test allowed, a system tree or one of the system files.
    fn permits(&self, path: &Path) -> bool {
        forms(path).iter().all(|form| {
            form.starts_with(&self.planted.state)
                || self.allowed.iter().any(|allowed| form.starts_with(allowed))
                || SYSTEM_TREES.iter().any(|tree| form.starts_with(tree))
                || SYSTEM_FILES.iter().any(|file| form == Path::new(file))
        })
    }

    /// The whole record, for a failure message.
    fn report(&self, seen: &[Call], mark: usize, touched: &[String]) -> String {
        let mut report = format!(
            "---- the record: {} calls by the observed command ----\n",
            seen.len()
        );
        for (at, call) in seen.iter().enumerate() {
            if at == mark && mark > 0 {
                report.push_str("---- the cancel began here ----\n");
            }
            report.push_str(&format!("{call}\n"));
        }
        report.push_str(&format!(
            "---- planted files and directories touched by any process: {touched:?} ----\n\
             ---- may be opened: {} (state), {:?}, {SYSTEM_TREES:?}, {SYSTEM_FILES:?} ----",
            self.planted.state.display(),
            self.allowed
        ));
        report
    }

    /// Since the observers started: no name was looked up, no network
    /// connection was made and no datagram sent, no path was opened outside
    /// the directories a cancel needs, nothing planted was touched, and
    /// nothing connected to the agent socket or to the endpoint.
    pub fn assert_silent(&mut self, what: &str) {
        let start = Mark {
            calls: 0,
            connections: Vec::new(),
        };
        self.assert_silent_since(what, &start);
    }

    /// The same, for a command that did other work before the cancel began
    /// at `mark`. Before the mark it may have made connections and opened
    /// what that work needed. Nothing planted may be touched at any time,
    /// and no name looked up.
    pub fn assert_silent_since(&mut self, what: &str, mark: &Mark) {
        let seen = self.calls.seen();
        let touched = self.planted.touched();
        let record = self.report(&seen, mark.calls, &touched);
        let lookups: Vec<_> = seen.iter().filter(|call| call.is_lookup()).collect();
        assert!(
            lookups.is_empty(),
            "{what} looked up a name: {lookups:?}\n{record}"
        );
        assert_eq!(
            connections(&seen),
            mark.connections,
            "{what} made a network connection (expected only {:?})\n{record}",
            mark.connections
        );
        let planted: Vec<_> = seen
            .iter()
            .filter(|call| call.name == "open" || call.is_unix())
            .filter(|call| self.planted.forbids(Path::new(&call.detail)))
            .map(ToString::to_string)
            .collect();
        assert!(
            planted.is_empty(),
            "{what} reached into the planted credential tree: {planted:?}\n{record}"
        );
        assert!(
            touched.is_empty(),
            "{what}: a planted credential file was opened or read: {touched:?}\n{record}"
        );
        let agent = self.planted.agent_connections();
        assert_eq!(
            agent, 0,
            "{what} connected to the planted agent socket\n{record}"
        );
        let later = seen.get(mark.calls..).unwrap_or(&[]);
        let sends: Vec<_> = later
            .iter()
            .filter(|call| call.is_network_send())
            .map(ToString::to_string)
            .collect();
        assert!(
            sends.is_empty(),
            "{what} sent a datagram or message to a network address: {sends:?}\n{record}"
        );
        let outside: Vec<_> = later
            .iter()
            .filter(|call| call.name == "open" && !self.permits(Path::new(&call.detail)))
            .map(ToString::to_string)
            .collect();
        assert!(
            outside.is_empty(),
            "{what} opened a path outside the directories a cancel needs: {outside:?}\n{record}"
        );
        if let Some(tripwire) = &mut self.tripwire {
            let hits = tripwire.finish();
            assert_eq!(hits, 0, "{what} connected to the model endpoint\n{record}");
        }
    }
}

/// The network connections in a record, in order, as `connect ip:port`.
fn connections(seen: &[Call]) -> Vec<String> {
    seen.iter()
        .filter(|call| call.name == "connect")
        .map(ToString::to_string)
        .collect()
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
    if let Ok(address) = std::env::var(PROBE_SEND_ENV) {
        let address: SocketAddr = address.parse().unwrap();
        // Never connected: the address goes with the datagram.
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.send_to(b"probe", address).unwrap();
    }
    if std::env::var_os(PROBE_AGENT_ENV).is_some() {
        drop(UnixStream::connect(std::env::var_os(AGENT_ENV).unwrap()).unwrap());
    }
    if let Some(paths) = std::env::var_os(PROBE_OPEN_ENV) {
        for path in std::env::split_paths(&paths) {
            // A path that does not exist is still an open that was tried.
            let _ = std::fs::read(path);
        }
    }
}

/// Observers in a directory of their own, for the tests of the observers.
fn started(endpoint_port: Option<u16>) -> (tempfile::TempDir, Observers) {
    let dir = tempfile::tempdir().unwrap();
    let observers = Observers::start(dir.path(), endpoint_port);
    (dir, observers)
}

#[test]
#[should_panic(expected = "looked up a name")]
fn a_name_lookup_is_reported() {
    let (_dir, mut observers) = started(None);
    observers.run_probe(&Probe {
        lookup: true,
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

#[test]
#[should_panic(expected = "made a network connection")]
fn a_network_connection_is_reported() {
    let (_dir, mut observers) = started(None);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    observers.run_probe(&Probe {
        connect: Some(listener.local_addr().unwrap()),
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

/// A datagram on a socket that was never connected, to a local address.
#[test]
#[should_panic(expected = "sent a datagram or message to a network address")]
fn a_datagram_is_reported() {
    let (_dir, mut observers) = started(None);
    let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
    observers.run_probe(&Probe {
        send: Some(receiver.local_addr().unwrap()),
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

#[test]
#[should_panic(expected = "reached into the planted credential tree")]
fn a_key_file_open_is_reported() {
    let (_dir, mut observers) = started(None);
    let key = observers.planted.model_key.clone();
    observers.run_probe(&Probe {
        open: vec![key],
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

/// The file an unrelated variable names is not under the home and is not
/// the model key.
#[test]
#[should_panic(expected = "reached into the planted credential tree")]
fn an_open_of_the_file_another_variable_names_is_reported() {
    let (_dir, mut observers) = started(None);
    let named = observers.planted.elsewhere.clone();
    observers.run_probe(&Probe {
        open: vec![named],
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

/// A name beside the key file that was never planted: nothing exists there
/// for a watch to see, and the record has the open that was tried.
#[test]
#[should_panic(expected = "reached into the planted credential tree")]
fn an_open_beside_the_key_file_is_reported() {
    let (_dir, mut observers) = started(None);
    let beside = observers.planted.model_key.with_file_name("another-key");
    observers.run_probe(&Probe {
        open: vec![beside],
        ..Probe::default()
    });
    assert!(observers.planted.touched().is_empty());
    observers.assert_silent("the probe");
}

/// Each of the usual token stores, and a name in the home that is none.
#[test]
fn an_open_of_any_token_store_in_the_home_is_reported() {
    let stores = HOME_STORES
        .iter()
        .copied()
        .chain([".config/unplanted/token"]);
    for store in stores {
        let (_dir, mut observers) = started(None);
        let path = observers.planted.home.join(store);
        observers.run_probe(&Probe {
            open: vec![path],
            ..Probe::default()
        });
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            observers.assert_silent("the probe");
        }));
        let message = caught.expect_err(store);
        let message = message.downcast_ref::<String>().expect(store);
        assert!(
            message.contains("reached into the planted credential tree"),
            "{store}: {message}"
        );
    }
}

/// The read is made by this process, which the library is not in, as a
/// child with a cleared environment or a raw system call would make it. Only
/// the watch can report it.
#[test]
#[should_panic(expected = "a planted credential file was opened or read")]
fn an_open_the_library_cannot_see_is_reported_by_the_watch() {
    let (_dir, mut observers) = started(None);
    std::fs::read(observers.planted.home.join(".netrc")).unwrap();
    observers.assert_silent("this test");
}

#[test]
#[should_panic(expected = "connected to the planted agent socket")]
fn a_connection_to_the_agent_socket_is_reported() {
    let (_dir, mut observers) = started(None);
    drop(UnixStream::connect(&observers.planted.agent_path).unwrap());
    observers.assert_silent("this test");
}

/// A path that is neither planted, nor handed to the command, nor in a
/// system tree. It need not exist.
#[test]
#[should_panic(expected = "opened a path outside the directories a cancel needs")]
fn an_open_outside_the_allowed_directories_is_reported() {
    let (_dir, mut observers) = started(None);
    observers.run_probe(&Probe {
        open: vec![PathBuf::from(
            "/var/lib/switchyard-observer-probe/credential",
        )],
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

/// The temporary directory is not allowed for being temporary: a file
/// there that no test handed over is outside what a cancel needs.
#[test]
#[should_panic(expected = "opened a path outside the directories a cancel needs")]
fn an_open_in_the_temporary_directory_is_reported() {
    let (_dir, mut observers) = started(None);
    let stray = tempfile::tempdir().unwrap();
    std::fs::write(stray.path().join("credential"), STAND_IN).unwrap();
    observers.run_probe(&Probe {
        open: vec![stray.path().join("credential")],
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

/// `..` does not carry a path out of the rule.
#[test]
#[should_panic(expected = "opened a path outside the directories a cancel needs")]
fn an_open_that_leaves_an_allowed_directory_is_reported() {
    let (_dir, mut observers) = started(None);
    observers.run_probe(&Probe {
        open: vec![PathBuf::from(
            "/proc/../var/lib/switchyard-observer-probe/credential",
        )],
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

/// What a cancel needs is allowed: the state directory under the planted
/// home, a directory the test handed over, and the system trees.
#[test]
fn opens_in_the_state_directory_and_in_allowed_directories_pass() {
    let (_dir, mut observers) = started(None);
    let handed = tempfile::tempdir().unwrap();
    std::fs::write(handed.path().join("handed"), "").unwrap();
    std::fs::write(observers.state_dir().join("ledger"), "").unwrap();
    observers.allow(handed.path());
    observers.run_probe(&Probe {
        open: vec![
            observers.state_dir().join("ledger"),
            observers.state_dir().join("not-there"),
            handed.path().join("handed"),
            PathBuf::from("/proc/self/stat"),
            PathBuf::from("/dev/null"),
        ],
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

/// The connection is made by this process, which the library is not in, so
/// only the listener can report it.
#[test]
#[should_panic(expected = "connected to the model endpoint")]
fn a_connection_to_the_endpoint_is_reported() {
    let (_dir, mut observers) = started(Some(0));
    let endpoint = observers.endpoint();
    let address = endpoint
        .strip_prefix("http://")
        .and_then(|rest| rest.strip_suffix("/v1"))
        .unwrap();
    drop(TcpStream::connect(address).unwrap());
    observers.assert_silent("this test");
}

/// What the cancelled command did before the cancel is not the cancel's:
/// its connections, its datagrams and what it opened.
#[test]
fn what_came_before_the_cancel_is_not_held_against_it() {
    let (_dir, mut observers) = started(None);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
    observers.run_probe(&Probe {
        connect: Some(address),
        send: Some(receiver.local_addr().unwrap()),
        open: vec![PathBuf::from("/var/lib/switchyard-observer-probe/earlier")],
        ..Probe::default()
    });
    let mark = observers.mark();
    assert_eq!(mark.connections(), [format!("connect {address}")]);
    observers.assert_silent_since("nothing", &mark);
}

/// The mark does not excuse the planted tree: nothing may reach into it at
/// any time.
#[test]
#[should_panic(expected = "reached into the planted credential tree")]
fn the_planted_tree_is_closed_before_the_cancel_as_well() {
    let (_dir, mut observers) = started(None);
    let key = observers.planted.model_key.clone();
    observers.run_probe(&Probe {
        open: vec![key],
        ..Probe::default()
    });
    let mark = observers.mark();
    observers.assert_silent_since("the probe", &mark);
}
