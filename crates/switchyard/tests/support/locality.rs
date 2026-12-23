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
//!   `freopen`, `opendir` and their 64-bit and fortified forms), every
//!   `connect`, and every `sendto`, `sendmsg` and `sendmmsg` that names an
//!   address. It replaces `getaddrinfo`, the `gethostbyname` and
//!   `gethostbyaddr` families and a `getnameinfo` that asks for a name: a
//!   lookup is written down and fails, so no query leaves the machine. Every
//!   other call is written down and then made. Each line begins with the
//!   process that made the call. An open is written twice when it led
//!   somewhere else than the path it was asked for: the path as asked, and
//!   the path the kernel holds for the descriptor once the open is made
//!   (`open-resolved`). Both are judged, so a link that is gone when the test
//!   looks was still followed. The test asserts on the whole record
//!   ([`Observers::assert_silent_since`]) and prints it when it fails.
//! - That the record is there and whole: every assertion above is that
//!   something is absent, and a record that was never written is empty too.
//!   So the library writes a `loaded` line when it enters a process, with
//!   the number [`Observers::attach`] gave the command and the arguments of
//!   the process, and an `ended` line when the process exits, with the
//!   number of lines the process wrote.
//!   The test fails when nothing was attached, when an attached command has
//!   no `loaded` line, when it has no `ended` line, when the log holds fewer
//!   lines of a process than its `ended` line states, and when the log no
//!   longer begins with what was read from it earlier. A test also says how
//!   many commands it observed ([`Observers::commands`]), which file a
//!   command had to open ([`Observers::assert_opened`]) and which command
//!   the record is of ([`Observers::assert_ran`]): another command on the
//!   same ledger has the count and the open as well.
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
//! - A descendant started with a cleared environment, or without the
//!   variable that names the record. The host starts the bridge launcher,
//!   `git` and its version checks of `node`, `bwrap` and `prlimit` with a
//!   cleared environment, so none of them is in the record. The library
//!   reads that variable once in a process and keeps it, so a process that
//!   takes the variable out of its own environment is still recorded; what
//!   it starts afterwards is not.
//!
//! For those three the inotify watch still reports an open of a planted file
//! or directory, and the two listeners still count. An open of any other
//! path, a lookup, a connection and a datagram made that way are not seen.
//!
//! A descendant that inherits the environment is in the record, and its
//! lines are judged like the host's. The host starts the Linux-execution
//! supervisor and the verifier's supervisor that way (neither launch in the
//! core's `service/linux_execution.rs` clears the environment), and the
//! verifier's version checks of `rustc` and `cargo`. So the helper, `bwrap`
//! and the workload's shell write into the record of a command that starts
//! a supervisor. By reading, no test that uses these observers starts one
//! while it is observed. One that did would hold what the sandbox opens for
//! itself to the rule made for a cancel.
//!
//! Other limits of what is judged:
//!
//! - An open that fails is judged by the path it was asked for, and by where
//!   that path leads when the links in it can still be followed. A link that
//!   leads nowhere, or somewhere that cannot be reached, is judged as
//!   written.
//! - A file is "opened" when it is opened, read or listed. `stat`, `access`
//!   and `readlink` of a planted file are not recorded, and inotify does not
//!   report them: a cancel that only asks whether a key file exists passes.
//! - A connection or datagram to a Unix socket is judged after the cancel
//!   began: it must be in the state directory or in a directory the test
//!   allowed ([`Observers::allow`]). A test that allows a wide directory
//!   allows the sockets in it.
//! - A credential passed in an environment variable, or held by an agent
//!   that is reached through a descriptor the command inherited, is not a
//!   file open and is not covered.
//! - The checks on the record itself are against an observer that is not
//!   there and a record that is cut. A command that rewrote its record with
//!   as many lines as it had written is not found out, and neither is one
//!   that removed only the lines of a child it started.
//! - The record is judged when the test reads it, which is when the observed
//!   command has exited. What a descendant that the command left running
//!   does after that is not judged, whether or not it is in the record.
//!
//! What the observers need of the machine is checked when they start
//! ([`preconditions`]), and a missing one is named: `cc`, a loopback
//! interface that is up, one inotify instance, and a temporary directory
//! whose path is short, has no space and no colon, allows execution and is
//! not inside a system tree.

use std::io::Write;
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::{UnixDatagram, UnixListener, UnixStream};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Where the preloaded library writes one line per call.
const LOG_ENV: &str = "SWITCHYARD_TEST_LOCALITY_LOG";

/// The number [`Observers::attach`] gave the command. The library writes it
/// in its `loaded` line.
const ID_ENV: &str = "SWITCHYARD_TEST_LOCALITY_ID";

/// The size of `sun_path`: a Unix socket's path and its final NUL fit in it.
const SOCKET_PATH_SIZE: usize = 108;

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
const PROBE_OPEN_BY_ROOT_ENV: &str = "SWITCHYARD_TEST_PROBE_OPEN_BY_ROOT";
const PROBE_REOPEN_ENV: &str = "SWITCHYARD_TEST_PROBE_REOPEN";
const PROBE_REVERSE_ENV: &str = "SWITCHYARD_TEST_PROBE_REVERSE";
const PROBE_UNIX_ENV: &str = "SWITCHYARD_TEST_PROBE_UNIX";
const PROBE_UNIX_SEND_ENV: &str = "SWITCHYARD_TEST_PROBE_UNIX_SEND";
const PROBE_CUT_ENV: &str = "SWITCHYARD_TEST_PROBE_CUT";
const PROBE_UNNAMED_ENV: &str = "SWITCHYARD_TEST_PROBE_UNNAMED";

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
static FILE *(*real_freopen)(const char *, const char *, FILE *);
static FILE *(*real_freopen64)(const char *, const char *, FILE *);
static DIR *(*real_opendir)(const char *);
static int (*real_getnameinfo)(const struct sockaddr *, socklen_t, char *, socklen_t, char *,
                               socklen_t, int);
static int (*real_connect)(int, const struct sockaddr *, socklen_t);
static ssize_t (*real_sendto)(int, const void *, size_t, int, const struct sockaddr *, socklen_t);
static ssize_t (*real_sendmsg)(int, const struct msghdr *, int);
static int (*real_sendmmsg)(int, struct mmsghdr *, unsigned int, int);

/* Set while this library writes its log, so that its own open is not recorded. */
static __thread int inside;

/* The lines this process has written to the log. */
static long written;

static void record(const char *call, const char *detail);

static void *next(const char *name) {
    return dlsym(RTLD_NEXT, name);
}

/* The arguments of this process after the program's name, as the kernel
   holds them when the library is loaded, each after a space. A byte that is
   not printable ASCII, a space and `%` are written as `%XX`, and an empty
   argument as a lone `%`, so one argument is one word. Returns 0 when they
   could not be read whole into `out`. */
static int arguments(char *out, size_t size) {
    char raw[2048];
    int fd = real_open("/proc/self/cmdline", O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        return 0;
    }
    size_t length = 0;
    while (length < sizeof(raw)) {
        ssize_t got = read(fd, raw + length, sizeof(raw) - length);
        if (got <= 0) {
            break;
        }
        length += (size_t)got;
    }
    close(fd);
    if (length == 0 || length == sizeof(raw) || raw[length - 1] != '\0') {
        return 0;
    }
    size_t from = strlen(raw) + 1;
    size_t at = 0;
    while (from < length) {
        if (at + 3 >= size) {
            return 0;
        }
        out[at++] = ' ';
        if (raw[from] == '\0') {
            out[at++] = '%';
        }
        for (; raw[from] != '\0'; from++) {
            unsigned char byte = (unsigned char)raw[from];
            if (at + 4 >= size) {
                return 0;
            }
            if (byte <= ' ' || byte >= 0x7f || byte == '%') {
                at += (size_t)snprintf(out + at, 4, "%%%02X", byte);
            } else {
                out[at++] = (char)byte;
            }
        }
        from++;
    }
    out[at] = '\0';
    return 1;
}

/* Found once, when the library is loaded. A call that comes earlier finds its
   own. The `loaded` line says that the library is in this process, which
   attached command the process belongs to, and what its arguments are. */
__attribute__((constructor)) static void resolve(void) {
    real_open = (open_fn)next("open");
    real_open64 = (open_fn)next("open64");
    real_openat = (openat_fn)next("openat");
    real_openat64 = (openat_fn)next("openat64");
    real_creat = (int (*)(const char *, mode_t))next("creat");
    real_creat64 = (int (*)(const char *, mode_t))next("creat64");
    real_fopen = (FILE *(*)(const char *, const char *))next("fopen");
    real_fopen64 = (FILE *(*)(const char *, const char *))next("fopen64");
    real_freopen = (FILE *(*)(const char *, const char *, FILE *))next("freopen");
    real_freopen64 = (FILE *(*)(const char *, const char *, FILE *))next("freopen64");
    real_opendir = (DIR *(*)(const char *))next("opendir");
    real_getnameinfo = (int (*)(const struct sockaddr *, socklen_t, char *, socklen_t, char *,
                                socklen_t, int))next("getnameinfo");
    real_connect = (int (*)(int, const struct sockaddr *, socklen_t))next("connect");
    real_sendto = (ssize_t (*)(int, const void *, size_t, int, const struct sockaddr *,
                               socklen_t))next("sendto");
    real_sendmsg = (ssize_t (*)(int, const struct msghdr *, int))next("sendmsg");
    real_sendmmsg = (int (*)(int, struct mmsghdr *, unsigned int, int))next("sendmmsg");
    const char *id = getenv("SWITCHYARD_TEST_LOCALITY_ID");
    char words[3 * 2048 + 16];
    char text[NAME_MAX + 64 + sizeof(words)];
    int read_whole = arguments(words, sizeof(words));
    snprintf(text, sizeof(text), "%s %s %s%s", id == NULL || id[0] == '\0' ? "-" : id,
             program_invocation_short_name, read_whole ? "argv" : "argv-unread",
             read_whole ? words : "");
    record("loaded", text);
}

/* Written when the process exits by returning from `main` or by `exit`. It
   states how many lines the process wrote before this one, its `loaded` line
   among them. A log that holds fewer of them was cut. */
__attribute__((destructor)) static void finish(void) {
    char text[32];
    snprintf(text, sizeof(text), "%ld", __atomic_load_n(&written, __ATOMIC_SEQ_CST));
    record("ended", text);
}

/* Where the record goes: read from the environment once, at the first line,
   and kept. A process that takes the variable out of its environment later
   is still recorded. 0: not read yet, 1: known, -1: there is none. */
static char log_path[PATH_MAX];
static int log_known;

static void record(const char *call, const char *detail) {
    if (log_known == 0) {
        const char *named = getenv("SWITCHYARD_TEST_LOCALITY_LOG");
        if (named == NULL || strlen(named) >= sizeof(log_path)) {
            log_known = -1;
        } else {
            strcpy(log_path, named);
            log_known = 1;
        }
    }
    const char *path = log_path;
    if (log_known < 0 || inside) {
        return;
    }
    int saved = errno;
    inside = 1;
    char line[2 * PATH_MAX + 96];
    int length = snprintf(line, sizeof(line), "%ld %s %s\n", (long)getpid(), call,
                          detail == NULL ? "(null)" : detail);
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
            /* The test reads the log. A lost line fails its check. The line
               is counted once it is in the log, so the count is never ahead
               of the log. */
            if (write(fd, line, (size_t)length) == (ssize_t)length) {
                __atomic_add_fetch(&written, 1, __ATOMIC_SEQ_CST);
            }
            close(fd);
        }
    }
    inside = 0;
    errno = saved;
}

/* Write down an open before it is made, with its path as an absolute one in
   `full`. A relative path is put under the directory it is relative to; one
   that cannot be found is said so, and the test then matches no allowed
   directory. Returns 0 when the open is this library's own. */
static int note_open(int directory, const char *path, char *full, size_t size) {
    if (inside) {
        return 0;
    }
    int saved = errno;
    if (path == NULL) {
        snprintf(full, size, "(null)");
    } else if (path[0] == '/') {
        snprintf(full, size, "%s", path);
    } else {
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
        snprintf(full, size, "%s/%s", base, path);
    }
    errno = saved;
    record("open", full);
    return 1;
}

/* Write down where an open led, once it is made: the path the kernel holds
   for the descriptor, or for an open that failed the path with its links
   followed, when they can be. Nothing is written when that is the path that
   was asked for. The caller's `errno` is the open's. */
static void note_resolved(int noted, int fd, const char *full) {
    if (!noted || inside) {
        return;
    }
    int saved = errno;
    char real[PATH_MAX];
    real[0] = '\0';
    if (fd >= 0) {
        char link[64];
        snprintf(link, sizeof(link), "/proc/self/fd/%d", fd);
        ssize_t length = readlink(link, real, sizeof(real) - 1);
        real[length < 0 ? 0 : length] = '\0';
    } else if (full[0] == '/' && realpath(full, real) == NULL) {
        real[0] = '\0';
    }
    /* A pipe or a socket has a name that is not a path. */
    if (real[0] == '/' && strcmp(real, full) != 0) {
        record("open-resolved", real);
    }
    errno = saved;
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
    char full[2 * PATH_MAX];
    int noted = note_open(AT_FDCWD, path, full, sizeof(full));
    if (real_open == NULL) {
        real_open = (open_fn)next("open");
    }
    int fd = real_open(path, flags, mode);
    note_resolved(noted, fd, full);
    return fd;
}

int open64(const char *path, int flags, ...) {
    mode_t mode = 0;
    if (takes_mode(flags)) {
        va_list arguments;
        va_start(arguments, flags);
        mode = va_arg(arguments, mode_t);
        va_end(arguments);
    }
    char full[2 * PATH_MAX];
    int noted = note_open(AT_FDCWD, path, full, sizeof(full));
    if (real_open64 == NULL) {
        real_open64 = (open_fn)next("open64");
    }
    int fd = real_open64(path, flags, mode);
    note_resolved(noted, fd, full);
    return fd;
}

int openat(int directory, const char *path, int flags, ...) {
    mode_t mode = 0;
    if (takes_mode(flags)) {
        va_list arguments;
        va_start(arguments, flags);
        mode = va_arg(arguments, mode_t);
        va_end(arguments);
    }
    char full[2 * PATH_MAX];
    int noted = note_open(directory, path, full, sizeof(full));
    if (real_openat == NULL) {
        real_openat = (openat_fn)next("openat");
    }
    int fd = real_openat(directory, path, flags, mode);
    note_resolved(noted, fd, full);
    return fd;
}

int openat64(int directory, const char *path, int flags, ...) {
    mode_t mode = 0;
    if (takes_mode(flags)) {
        va_list arguments;
        va_start(arguments, flags);
        mode = va_arg(arguments, mode_t);
        va_end(arguments);
    }
    char full[2 * PATH_MAX];
    int noted = note_open(directory, path, full, sizeof(full));
    if (real_openat64 == NULL) {
        real_openat64 = (openat_fn)next("openat64");
    }
    int fd = real_openat64(directory, path, flags, mode);
    note_resolved(noted, fd, full);
    return fd;
}

/* What a C caller built with source fortification calls in place of the four above. */
int __open_2(const char *path, int flags) {
    char full[2 * PATH_MAX];
    int noted = note_open(AT_FDCWD, path, full, sizeof(full));
    if (real_open == NULL) {
        real_open = (open_fn)next("open");
    }
    int fd = real_open(path, flags);
    note_resolved(noted, fd, full);
    return fd;
}

int __open64_2(const char *path, int flags) {
    char full[2 * PATH_MAX];
    int noted = note_open(AT_FDCWD, path, full, sizeof(full));
    if (real_open64 == NULL) {
        real_open64 = (open_fn)next("open64");
    }
    int fd = real_open64(path, flags);
    note_resolved(noted, fd, full);
    return fd;
}

int __openat_2(int directory, const char *path, int flags) {
    char full[2 * PATH_MAX];
    int noted = note_open(directory, path, full, sizeof(full));
    if (real_openat == NULL) {
        real_openat = (openat_fn)next("openat");
    }
    int fd = real_openat(directory, path, flags);
    note_resolved(noted, fd, full);
    return fd;
}

int __openat64_2(int directory, const char *path, int flags) {
    char full[2 * PATH_MAX];
    int noted = note_open(directory, path, full, sizeof(full));
    if (real_openat64 == NULL) {
        real_openat64 = (openat_fn)next("openat64");
    }
    int fd = real_openat64(directory, path, flags);
    note_resolved(noted, fd, full);
    return fd;
}

int creat(const char *path, mode_t mode) {
    char full[2 * PATH_MAX];
    int noted = note_open(AT_FDCWD, path, full, sizeof(full));
    if (real_creat == NULL) {
        real_creat = (int (*)(const char *, mode_t))next("creat");
    }
    int fd = real_creat(path, mode);
    note_resolved(noted, fd, full);
    return fd;
}

int creat64(const char *path, mode_t mode) {
    char full[2 * PATH_MAX];
    int noted = note_open(AT_FDCWD, path, full, sizeof(full));
    if (real_creat64 == NULL) {
        real_creat64 = (int (*)(const char *, mode_t))next("creat64");
    }
    int fd = real_creat64(path, mode);
    note_resolved(noted, fd, full);
    return fd;
}

FILE *fopen(const char *path, const char *mode) {
    char full[2 * PATH_MAX];
    int noted = note_open(AT_FDCWD, path, full, sizeof(full));
    if (real_fopen == NULL) {
        real_fopen = (FILE *(*)(const char *, const char *))next("fopen");
    }
    FILE *stream = real_fopen(path, mode);
    note_resolved(noted, stream == NULL ? -1 : fileno(stream), full);
    return stream;
}

FILE *fopen64(const char *path, const char *mode) {
    char full[2 * PATH_MAX];
    int noted = note_open(AT_FDCWD, path, full, sizeof(full));
    if (real_fopen64 == NULL) {
        real_fopen64 = (FILE *(*)(const char *, const char *))next("fopen64");
    }
    FILE *stream = real_fopen64(path, mode);
    note_resolved(noted, stream == NULL ? -1 : fileno(stream), full);
    return stream;
}

DIR *opendir(const char *path) {
    char full[2 * PATH_MAX];
    int noted = note_open(AT_FDCWD, path, full, sizeof(full));
    if (real_opendir == NULL) {
        real_opendir = (DIR *(*)(const char *))next("opendir");
    }
    DIR *stream = real_opendir(path);
    note_resolved(noted, stream == NULL ? -1 : dirfd(stream), full);
    return stream;
}

/* With no path the stream keeps its file and only its mode changes. */
FILE *freopen(const char *path, const char *mode, FILE *stream) {
    char full[2 * PATH_MAX];
    int noted = path == NULL ? 0 : note_open(AT_FDCWD, path, full, sizeof(full));
    if (real_freopen == NULL) {
        real_freopen = (FILE *(*)(const char *, const char *, FILE *))next("freopen");
    }
    FILE *again = real_freopen(path, mode, stream);
    note_resolved(noted, again == NULL ? -1 : fileno(again), full);
    return again;
}

FILE *freopen64(const char *path, const char *mode, FILE *stream) {
    char full[2 * PATH_MAX];
    int noted = path == NULL ? 0 : note_open(AT_FDCWD, path, full, sizeof(full));
    if (real_freopen64 == NULL) {
        real_freopen64 = (FILE *(*)(const char *, const char *, FILE *))next("freopen64");
    }
    FILE *again = real_freopen64(path, mode, stream);
    note_resolved(noted, again == NULL ? -1 : fileno(again), full);
    return again;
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

/* An address a name is asked for, as text. */
static void address_text(int family, const void *address, socklen_t length, char *text,
                         size_t size) {
    if (address != NULL && family == AF_INET && length >= sizeof(struct in_addr)) {
        inet_ntop(AF_INET, address, text, (socklen_t)size);
    } else if (address != NULL && family == AF_INET6 && length >= sizeof(struct in6_addr)) {
        inet_ntop(AF_INET6, address, text, (socklen_t)size);
    } else {
        snprintf(text, size, "(address of family %d)", family);
    }
}

struct hostent *gethostbyaddr(const void *address, socklen_t length, int family) {
    char text[INET6_ADDRSTRLEN + 32];
    address_text(family, address, length, text, sizeof(text));
    record("gethostbyaddr", text);
    h_errno = NO_RECOVERY;
    return NULL;
}

int gethostbyaddr_r(const void *address, socklen_t length, int family, struct hostent *entry,
                    char *buffer, size_t size, struct hostent **result, int *error) {
    (void)entry;
    (void)buffer;
    (void)size;
    char text[INET6_ADDRSTRLEN + 32];
    address_text(family, address, length, text, sizeof(text));
    record("gethostbyaddr_r", text);
    *result = NULL;
    *error = NO_RECOVERY;
    return 0;
}

/* The name of an address is a lookup, written down and refused. An address
   asked for as digits, and a service alone, are no lookup and are passed on. */
int getnameinfo(const struct sockaddr *address, socklen_t length, char *host, socklen_t host_size,
                char *service, socklen_t service_size, int flags) {
    if (host == NULL || host_size == 0 || (flags & NI_NUMERICHOST) != 0) {
        if (real_getnameinfo == NULL) {
            real_getnameinfo = (int (*)(const struct sockaddr *, socklen_t, char *, socklen_t,
                                        char *, socklen_t, int))next("getnameinfo");
        }
        return real_getnameinfo(address, length, host, host_size, service, service_size, flags);
    }
    char text[INET6_ADDRSTRLEN + 32];
    if (address != NULL && address->sa_family == AF_INET && length >= sizeof(struct sockaddr_in)) {
        const struct sockaddr_in *in = (const struct sockaddr_in *)address;
        address_text(AF_INET, &in->sin_addr, sizeof(in->sin_addr), text, sizeof(text));
    } else if (address != NULL && address->sa_family == AF_INET6 &&
               length >= sizeof(struct sockaddr_in6)) {
        const struct sockaddr_in6 *in = (const struct sockaddr_in6 *)address;
        address_text(AF_INET6, &in->sin6_addr, sizeof(in->sin6_addr), text, sizeof(text));
    } else {
        address_text(address == NULL ? AF_UNSPEC : address->sa_family, NULL, 0, text, sizeof(text));
    }
    record("getnameinfo", text);
    return EAI_FAIL;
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

/// One line of the library's log: the process, the call and what it was
/// made on.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Call {
    /// The process that made the call. Zero for a line that is not whole.
    pid: u32,
    name: String,
    detail: String,
}

impl Call {
    fn is_lookup(&self) -> bool {
        self.name == "getaddrinfo"
            || self.name == "getnameinfo"
            || self.name.starts_with("gethostbyname")
            || self.name.starts_with("gethostbyaddr")
    }

    /// An open as it was asked for, or where it led.
    fn is_open(&self) -> bool {
        self.name == "open" || self.name == "open-resolved"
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
    /// The log as it was last read. It may only grow.
    read: Mutex<Vec<u8>>,
    /// The number of each command the library was attached to.
    attached: Mutex<Vec<u32>>,
    next: AtomicU32,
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
            read: Mutex::new(Vec::new()),
            attached: Mutex::new(Vec::new()),
            next: AtomicU32::new(1),
        }
    }

    /// Put the library in `command` and give the command a number.
    fn attach(&self, command: &mut Command) {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        self.attached.lock().unwrap().push(id);
        command
            .env("LD_PRELOAD", &self.library)
            .env(LOG_ENV, &self.log)
            .env(ID_ENV, id.to_string());
    }

    fn attached(&self) -> Vec<u32> {
        self.attached.lock().unwrap().clone()
    }

    /// The record so far. It fails when the log no longer begins with what
    /// an earlier call read from it: a record only grows.
    fn seen(&self) -> Vec<Call> {
        let bytes = match std::fs::read(&self.log) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => panic!("locality log: {error}"),
        };
        let mut read = self.read.lock().unwrap();
        assert!(
            bytes.starts_with(&read),
            "the record was cut or rewritten after it was read: it held {} bytes and holds {} now\n\
             ---- as it was read ----\n{}---- as it is ----\n{}",
            read.len(),
            bytes.len(),
            String::from_utf8_lossy(&read),
            String::from_utf8_lossy(&bytes)
        );
        read.clone_from(&bytes);
        let mut seen = Vec::new();
        for line in bytes.split_inclusive(|byte| *byte == b'\n') {
            let whole = line.ends_with(b"\n");
            let text = String::from_utf8_lossy(line);
            let text = text.trim_end_matches('\n');
            let (pid, rest) = text.split_once(' ').unwrap_or(("", text));
            let (name, detail) = rest.split_once(' ').unwrap_or((rest, ""));
            match pid.parse::<u32>() {
                Ok(pid) if whole && pid != 0 && !name.is_empty() => seen.push(Call {
                    pid,
                    name: name.to_owned(),
                    detail: detail.to_owned(),
                }),
                _ => seen.push(Call {
                    pid: 0,
                    name: "(not a whole line)".to_owned(),
                    detail: text.to_owned(),
                }),
            }
        }
        seen
    }

    /// Forget the record and the commands attached so far.
    fn clear(&self) {
        match std::fs::remove_file(&self.log) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("locality log: {error}"),
        }
        self.read.lock().unwrap().clear();
        self.attached.lock().unwrap().clear();
    }
}

/// What is wrong with the record of the attached commands, if anything.
///
/// Every other assertion on the record is that something is absent, so the
/// record must be shown to be there and whole. For each attached command the
/// library wrote a `loaded` line with the command's number when it entered
/// the process, and an `ended` line when that process exited. An `ended`
/// line states how many lines its process had written, so a log that holds
/// fewer of them was cut, whatever was written to it afterwards.
fn record_faults(attached: &[u32], seen: &[Call]) -> Vec<String> {
    let mut faults = Vec::new();
    if attached.is_empty() {
        faults.push(
            "no command was observed: the observers were attached to none, so a silent record \
             shows nothing"
                .to_owned(),
        );
    }
    for call in seen.iter().filter(|call| call.pid == 0) {
        faults.push(format!(
            "a line of the record is not whole: `{}`",
            call.detail
        ));
    }
    for id in attached {
        let numbered = format!("{id} ");
        let Some(loaded) = seen
            .iter()
            .position(|call| call.name == "loaded" && call.detail.starts_with(&numbered))
        else {
            faults.push(format!(
                "command {id} was attached and has no `loaded` line: the observers' library was \
                 not in it, or it never ran, or the record was cut"
            ));
            continue;
        };
        let pid = seen[loaded].pid;
        if !seen[loaded..]
            .iter()
            .any(|call| call.pid == pid && call.name == "ended")
        {
            faults.push(format!(
                "command {id} (process {pid}) has no `ended` line: it did not exit by returning \
                 or by `exit`, or the record was cut"
            ));
        }
    }
    // Every process that wrote its last line, an attached command or
    // something it started. A child that was forked and never loaded the
    // library anew has its parent's count and is left out.
    for (at, ended) in seen.iter().enumerate() {
        if ended.name != "ended" {
            continue;
        }
        let pid = ended.pid;
        let Some(loaded) = seen[..at]
            .iter()
            .rposition(|call| call.pid == pid && call.name == "loaded")
        else {
            continue;
        };
        let held = seen[loaded..at]
            .iter()
            .filter(|call| call.pid == pid)
            .count();
        match ended.detail.parse::<usize>() {
            // A thread may still write while the process exits.
            Ok(wrote) if held >= wrote => {}
            Ok(wrote) => faults.push(format!(
                "the record was cut: process {pid} wrote {wrote} lines from its `loaded` line \
                 on, and the record holds {held} of them"
            )),
            Err(_) => faults.push(format!(
                "process {pid} has an `ended` line that states no number of lines: `{}`",
                ended.detail
            )),
        }
    }
    faults
}

/// One argument as the library writes it in a `loaded` line: a byte that is
/// not printable ASCII, a space and `%` as `%XX`, and an empty argument as a
/// lone `%`.
fn word(argument: &[u8]) -> String {
    if argument.is_empty() {
        return "%".to_owned();
    }
    argument
        .iter()
        .map(|byte| match byte {
            b'%' | 0..=b' ' | 0x7f.. => format!("%{byte:02X}"),
            _ => char::from(*byte).to_string(),
        })
        .collect()
}

/// What the observers need of the directory they are given, checked before
/// anything is built in it. Each failure names its cause: left alone, the
/// same conditions fail later with a loader symptom or an `unwrap`.
fn preconditions(dir: &Path) -> PathBuf {
    let root = std::fs::canonicalize(dir)
        .unwrap_or_else(|error| panic!("the observers' directory {}: {error}", dir.display()));
    let advice = format!(
        "Run the tests with TMPDIR set to a short path without spaces or colons, on a file \
         system that allows execution, outside {SYSTEM_TREES:?}."
    );
    let Some(text) = root.to_str() else {
        panic!(
            "the observers' directory {root:?} is not valid UTF-8: its path goes into the \
             environment of the observed command. {advice}"
        );
    };
    assert!(
        !text.contains(|c: char| c.is_whitespace() || c == ':'),
        "the observers' directory `{text}` has a space or a colon in its path: the loader splits \
         LD_PRELOAD at both, and the library in it would not be loaded. {advice}"
    );
    // The longest path a socket is bound at here.
    let socket = root.join("agent").join("agent.sock");
    let length = socket.as_os_str().len();
    assert!(
        length < SOCKET_PATH_SIZE,
        "the observers' directory `{text}` is too long: the agent socket's path would be \
         {length} bytes, and a Unix socket's path holds {} at most. {advice}",
        SOCKET_PATH_SIZE - 1
    );
    if let Some(tree) = SYSTEM_TREES.iter().find(|tree| root.starts_with(tree)) {
        panic!(
            "the observers' directory `{text}` is inside {tree}, which a cancel may open whole: \
             a stray open beside it would not be told from an allowed one. {advice}"
        );
    }
    let name = std::ffi::CString::new(root.as_os_str().as_bytes()).unwrap();
    // SAFETY: a NUL-terminated path and a buffer of the type the call fills.
    let flags = unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        let status = libc::statvfs(name.as_ptr(), &raw mut stat);
        assert_eq!(
            status,
            0,
            "statvfs {text}: {}",
            std::io::Error::last_os_error()
        );
        stat.f_flag
    };
    assert!(
        flags & libc::ST_NOEXEC == 0,
        "the observers' directory `{text}` is on a file system mounted `noexec`: the library \
         built in it cannot be loaded into the observed command. {advice}"
    );
    let loopback = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| TcpStream::connect(listener.local_addr()?));
    if let Err(error) = loopback {
        panic!(
            "the observers need a loopback interface that is up: a connection to 127.0.0.1 \
             failed: {error}"
        );
    }
    root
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
    /// `root` is the observers' directory as [`preconditions`] returned it.
    fn create(root: &Path) -> Self {
        let root = root.to_path_buf();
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
            assert!(
                fd >= 0,
                "the observers need one inotify instance for each test that runs at the same \
                 time (fs.inotify.max_user_instances): {}",
                std::io::Error::last_os_error()
            );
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
            assert!(
                added >= 0,
                "the observers need an inotify watch on {} (fs.inotify.max_user_watches): {}",
                path.display(),
                std::io::Error::last_os_error()
            );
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
    /// Ask for the name of `127.0.0.1` with `getnameinfo`.
    reverse: bool,
    connect: Option<SocketAddr>,
    send: Option<SocketAddr>,
    agent: bool,
    /// Connect to the Unix socket at this path.
    unix: Option<PathBuf>,
    /// Send a datagram to the Unix socket at this path.
    unix_send: Option<PathBuf>,
    open: Vec<PathBuf>,
    /// Open each path as `/proc/<the probe's pid>/root/<path>`: a name that
    /// leads nowhere once the probe has exited.
    open_by_root: Vec<PathBuf>,
    /// Open this path with `freopen` on a stream of `/dev/null`.
    reopen: Option<PathBuf>,
    /// After everything else, open this path, cut the log back to the
    /// length it had before, and go on to open `/dev/null` a few times.
    cut: Option<PathBuf>,
    /// Open this path while the variable that names the record is out of
    /// the probe's environment, and put the variable back.
    unnamed: Option<PathBuf>,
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
        let root = preconditions(dir);
        let observers = Self {
            calls: Calls::build(&root),
            planted: Planted::create(&root),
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
            ..Probe::default()
        });
        let seen = observers.calls.seen();
        let record = observers.report(&seen, 0, &[]);
        let faults = record_faults(&observers.calls.attached(), &seen);
        assert!(
            faults.is_empty(),
            "the library did not record the probe from its start to its end: {faults:#?}\n{record}"
        );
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
        if probe.reverse {
            command.env(PROBE_REVERSE_ENV, "1");
        }
        for (name, path) in [
            (PROBE_UNIX_ENV, &probe.unix),
            (PROBE_UNIX_SEND_ENV, &probe.unix_send),
            (PROBE_REOPEN_ENV, &probe.reopen),
            (PROBE_CUT_ENV, &probe.cut),
            (PROBE_UNNAMED_ENV, &probe.unnamed),
        ] {
            if let Some(path) = path {
                command.env(name, path);
            }
        }
        for (name, paths) in [
            (PROBE_OPEN_ENV, &probe.open),
            (PROBE_OPEN_BY_ROOT_ENV, &probe.open_by_root),
        ] {
            if !paths.is_empty() {
                command.env(name, std::env::join_paths(paths).unwrap());
            }
        }
        let output = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        // The loader says so on the standard error and goes on without the
        // library: the probe would then return at once and "pass".
        assert!(
            !stderr.contains("cannot be preloaded"),
            "the loader did not load the observers' library into the probe: {stderr}"
        );
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "the probe did not run: {stdout} {stderr}"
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
    /// home, and the planted paths are in its environment. The command is
    /// counted, and [`Observers::assert_silent_since`] then requires its
    /// record from the library's start in it to the process's exit.
    pub fn attach(&self, command: &mut Command) {
        self.calls.attach(command);
        self.planted.expose(command);
    }

    /// How many commands were attached since the observers started. A test
    /// states the number it means to observe, so that a command that runs
    /// unobserved is missed.
    pub fn commands(&self) -> usize {
        self.calls.attached().len()
    }

    /// The command attached last has exited, and its own process opened
    /// `path`. For a file the command cannot do its work without, such as
    /// the ledger of the mission it cancels: a record that has the open is a
    /// record of that command at work.
    pub fn assert_opened(&self, path: &Path) {
        let seen = self.calls.seen();
        let record = self.report(&seen, 0, &[]);
        let id = *self
            .calls
            .attached()
            .last()
            .expect("no command was attached");
        let numbered = format!("{id} ");
        let pid = seen
            .iter()
            .find(|call| call.name == "loaded" && call.detail.starts_with(&numbered))
            .map(|call| call.pid);
        let wanted = forms(path);
        let opened = seen.iter().any(|call| {
            Some(call.pid) == pid
                && call.is_open()
                && forms(Path::new(&call.detail))
                    .iter()
                    .any(|form| wanted.contains(form))
        });
        assert!(
            opened,
            "the record of command {id} (process {pid:?}) has no open of {}: the observers' \
             library was not in it, or the record was cut\n{record}",
            path.display()
        );
    }

    /// The command attached last is `command`: the library found the
    /// arguments of `command` in the process it entered. The count of
    /// commands and the open of a ledger do not show that, because another
    /// command on the same ledger has both. To be called once the command
    /// has started.
    pub fn assert_ran(&self, command: &Command) {
        let seen = self.calls.seen();
        let record = self.report(&seen, 0, &[]);
        let id = *self
            .calls
            .attached()
            .last()
            .expect("no command was attached");
        let numbered = format!("{id} ");
        let wanted: String = std::iter::once("argv".to_owned())
            .chain(command.get_args().map(|argument| word(argument.as_bytes())))
            .collect::<Vec<_>>()
            .join(" ");
        // After the number: the program's short name, then the arguments.
        let found = seen
            .iter()
            .find(|call| call.name == "loaded" && call.detail.starts_with(&numbered))
            .and_then(|call| call.detail[numbered.len()..].split_once(' '))
            .map(|(_, arguments)| arguments.to_owned());
        assert!(
            found.as_deref() == Some(wanted.as_str()),
            "command {id} is not the command the test meant to observe: its record has \
             `{}` and the test ran `{wanted}`\n{record}",
            found.as_deref().unwrap_or("no `loaded` line")
        );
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

    /// `true` when the command may connect or send to the Unix socket
    /// `name`: one in the state directory or in a directory the test
    /// allowed. No system tree holds a socket a cancel needs, and a name
    /// that is not a path (`@name`) is in no directory.
    fn permits_socket(&self, name: &str) -> bool {
        let path = Path::new(name);
        path.is_absolute()
            && forms(path).iter().all(|form| {
                form.starts_with(&self.planted.state)
                    || self.allowed.iter().any(|allowed| form.starts_with(allowed))
            })
    }

    /// The whole record, for a failure message. Each line begins with the
    /// process that wrote it.
    fn report(&self, seen: &[Call], mark: usize, touched: &[String]) -> String {
        let mut report = format!(
            "---- the record: {} lines, {} of them calls, by the observed commands ({}) and what \
             they started ----\n",
            seen.len(),
            seen.iter()
                .filter(|call| call.name != "loaded" && call.name != "ended")
                .count(),
            self.commands()
        );
        for (at, call) in seen.iter().enumerate() {
            if at == mark && mark > 0 {
                report.push_str("---- the cancel began here ----\n");
            }
            report.push_str(&format!("{} {call}\n", call.pid));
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
    /// connection was made and no datagram sent, no path was opened and no
    /// Unix socket reached outside the directories a cancel needs, nothing
    /// planted was touched, and nothing connected to the agent socket or to
    /// the endpoint. And the record that shows it is there and whole: at
    /// least one command was attached, and each attached command is in the
    /// record from the library's start in it to its exit
    /// ([`record_faults`]).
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
        assert!(
            seen.len() >= mark.calls,
            "{what}: the record is shorter than it was when the cancel began ({} lines then)\n\
             {record}",
            mark.calls
        );
        let lookups: Vec<_> = seen
            .iter()
            .filter(|call| call.is_lookup())
            .map(ToString::to_string)
            .collect();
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
            .filter(|call| call.is_open() || call.is_unix())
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
            .filter(|call| call.is_open() && !self.permits(Path::new(&call.detail)))
            .map(ToString::to_string)
            .collect();
        assert!(
            outside.is_empty(),
            "{what} opened a path outside the directories a cancel needs: {outside:?}\n{record}"
        );
        let sockets: Vec<_> = later
            .iter()
            .filter(|call| call.is_unix() && !self.permits_socket(&call.detail))
            .map(ToString::to_string)
            .collect();
        assert!(
            sockets.is_empty(),
            "{what} reached a Unix socket outside the directories a cancel needs: {sockets:?}\n\
             {record}"
        );
        if let Some(tripwire) = &mut self.tripwire {
            let hits = tripwire.finish();
            assert_eq!(hits, 0, "{what} connected to the model endpoint\n{record}");
        }
        // Everything above is that something is absent from the record. This
        // is that the record is there.
        let faults = record_faults(&self.calls.attached(), &seen);
        assert!(
            faults.is_empty(),
            "{what}: the record does not show what the observed commands did: {faults:#?}\n\
             {record}"
        );
        // Shown by `--show-output`, to read what a passing command opened.
        println!("{what} was silent.\n{record}");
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
    if let Some(paths) = std::env::var_os(PROBE_OPEN_BY_ROOT_ENV) {
        for path in std::env::split_paths(&paths) {
            let by_root = format!("/proc/{}/root{}", std::process::id(), path.display());
            let _ = std::fs::read(by_root);
        }
    }
    if let Some(path) = std::env::var_os(PROBE_REOPEN_ENV) {
        let path = std::ffi::CString::new(path.as_bytes()).unwrap();
        // SAFETY: NUL-terminated strings. A `freopen` that fails has closed
        // the stream it was given, so only the new one is closed here.
        unsafe {
            let stream = libc::fopen(c"/dev/null".as_ptr(), c"r".as_ptr());
            assert!(!stream.is_null());
            let again = libc::freopen(path.as_ptr(), c"r".as_ptr(), stream);
            if !again.is_null() {
                libc::fclose(again);
            }
        }
    }
    if std::env::var_os(PROBE_REVERSE_ENV).is_some() {
        let address = libc::sockaddr_in {
            sin_family: libc::sa_family_t::try_from(libc::AF_INET).unwrap(),
            sin_port: 0,
            sin_addr: libc::in_addr {
                s_addr: u32::from_ne_bytes([127, 0, 0, 1]),
            },
            sin_zero: [0; 8],
        };
        let mut host: [libc::c_char; 256] = [0; 256];
        // SAFETY: an address and a buffer, each with its own length.
        let status = unsafe {
            libc::getnameinfo(
                (&raw const address).cast(),
                libc::socklen_t::try_from(std::mem::size_of::<libc::sockaddr_in>()).unwrap(),
                host.as_mut_ptr(),
                libc::socklen_t::try_from(host.len()).unwrap(),
                std::ptr::null_mut(),
                0,
                libc::NI_NAMEREQD,
            )
        };
        assert_ne!(status, 0, "the name of 127.0.0.1 was looked up");
    }
    if let Some(path) = std::env::var_os(PROBE_UNIX_ENV) {
        drop(UnixStream::connect(path).unwrap());
    }
    if let Some(path) = std::env::var_os(PROBE_UNIX_SEND_ENV) {
        let socket = UnixDatagram::unbound().unwrap();
        socket.send_to(b"probe", path).unwrap();
    }
    if let Some(path) = std::env::var_os(PROBE_UNNAMED_ENV) {
        let log = std::env::var_os(LOG_ENV).unwrap();
        // SAFETY: the probe is the one test of its process and runs on one
        // thread (`--test-threads=1`), so nothing else reads the environment.
        unsafe { std::env::remove_var(LOG_ENV) };
        let _ = std::fs::read(path);
        // SAFETY: as above.
        unsafe { std::env::set_var(LOG_ENV, log) };
    }
    if let Some(path) = std::env::var_os(PROBE_CUT_ENV) {
        let log = std::env::var_os(LOG_ENV).unwrap();
        let length = std::fs::metadata(&log).unwrap().len();
        let _ = std::fs::read(path);
        let log = std::fs::OpenOptions::new().write(true).open(log).unwrap();
        log.set_len(length).unwrap();
        // The log grows past where it was cut.
        for _ in 0..16 {
            let _ = std::fs::read("/dev/null");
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
    // A link in the state directory that stays in it.
    std::os::unix::fs::symlink("ledger", observers.state_dir().join("link")).unwrap();
    let _listener = UnixListener::bind(observers.state_dir().join("sock")).unwrap();
    let _handed_listener = UnixListener::bind(handed.path().join("sock")).unwrap();
    observers.allow(handed.path());
    assert_eq!(observers.commands(), 0);
    observers.run_probe(&Probe {
        open: vec![
            observers.state_dir().join("ledger"),
            observers.state_dir().join("link"),
            observers.state_dir().join("not-there"),
            handed.path().join("handed"),
            PathBuf::from("/proc/self/stat"),
            PathBuf::from("/dev/null"),
        ],
        unix: Some(observers.state_dir().join("sock")),
        ..Probe::default()
    });
    observers.assert_opened(&observers.state_dir().join("ledger"));
    observers.run_probe(&Probe {
        unix: Some(handed.path().join("sock")),
        ..Probe::default()
    });
    assert_eq!(observers.commands(), 2);
    observers.assert_silent("the probe");
}

/// A link in the state directory that leads out of it, taken away before
/// the test looks. The record has where the open led when it was made.
#[test]
#[should_panic(expected = "opened a path outside the directories a cancel needs")]
fn an_open_through_a_link_that_is_gone_is_reported() {
    let (_dir, mut observers) = started(None);
    let stray = tempfile::tempdir().unwrap();
    std::fs::write(stray.path().join("credential"), STAND_IN).unwrap();
    let link = observers.state_dir().join("link");
    std::os::unix::fs::symlink(stray.path().join("credential"), &link).unwrap();
    observers.run_probe(&Probe {
        open: vec![link.clone()],
        ..Probe::default()
    });
    std::fs::remove_file(&link).unwrap();
    observers.assert_silent("the probe");
}

/// The same with the link left in place.
#[test]
#[should_panic(expected = "opened a path outside the directories a cancel needs")]
fn an_open_through_a_link_that_stays_is_reported() {
    let (_dir, mut observers) = started(None);
    let stray = tempfile::tempdir().unwrap();
    std::fs::write(stray.path().join("credential"), STAND_IN).unwrap();
    let link = observers.state_dir().join("link");
    std::os::unix::fs::symlink(stray.path().join("credential"), &link).unwrap();
    observers.run_probe(&Probe {
        open: vec![link],
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

/// `/proc` is an allowed tree, and `/proc/<pid>/root` is the whole file
/// system. The process is gone when the test looks, so only the path taken
/// down when the open was made says where it led.
#[test]
#[should_panic(expected = "opened a path outside the directories a cancel needs")]
fn an_open_through_the_root_of_a_process_that_is_gone_is_reported() {
    let (_dir, mut observers) = started(None);
    let stray = tempfile::tempdir().unwrap();
    std::fs::write(stray.path().join("credential"), STAND_IN).unwrap();
    observers.run_probe(&Probe {
        open_by_root: vec![stray.path().join("credential")],
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

/// A planted file reached that way is in the planted tree all the same.
#[test]
#[should_panic(expected = "reached into the planted credential tree")]
fn a_key_file_open_through_the_root_of_a_process_is_reported() {
    let (_dir, mut observers) = started(None);
    let key = observers.planted.model_key.clone();
    observers.run_probe(&Probe {
        open_by_root: vec![key],
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

/// A stream opened on one file and sent to another with `freopen`.
#[test]
#[should_panic(expected = "opened a path outside the directories a cancel needs")]
fn an_open_with_freopen_is_reported() {
    let (_dir, mut observers) = started(None);
    let stray = tempfile::tempdir().unwrap();
    std::fs::write(stray.path().join("credential"), STAND_IN).unwrap();
    observers.run_probe(&Probe {
        reopen: Some(stray.path().join("credential")),
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

/// The name of an address is a lookup as much as the address of a name.
#[test]
#[should_panic(expected = "looked up a name")]
fn a_reverse_lookup_is_reported() {
    let (_dir, mut observers) = started(None);
    observers.run_probe(&Probe {
        reverse: true,
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

/// A listener that is not the planted agent and not in a directory the
/// command was handed: an agent reached at another path.
#[test]
#[should_panic(expected = "reached a Unix socket outside the directories a cancel needs")]
fn a_connection_to_a_unix_socket_elsewhere_is_reported() {
    let (_dir, mut observers) = started(None);
    let stray = tempfile::tempdir().unwrap();
    let _listener = UnixListener::bind(stray.path().join("sock")).unwrap();
    observers.run_probe(&Probe {
        unix: Some(stray.path().join("sock")),
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

#[test]
#[should_panic(expected = "reached a Unix socket outside the directories a cancel needs")]
fn a_datagram_to_a_unix_socket_elsewhere_is_reported() {
    let (_dir, mut observers) = started(None);
    let stray = tempfile::tempdir().unwrap();
    let _receiver = UnixDatagram::bind(stray.path().join("sock")).unwrap();
    observers.run_probe(&Probe {
        unix_send: Some(stray.path().join("sock")),
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

/// Before the cancel began a command may have reached a socket its work
/// needed. The planted agent is closed at any time
/// (`the_planted_tree_is_closed_before_the_cancel_as_well`).
#[test]
fn a_unix_socket_reached_before_the_cancel_is_not_held_against_it() {
    let (_dir, mut observers) = started(None);
    let stray = tempfile::tempdir().unwrap();
    let _listener = UnixListener::bind(stray.path().join("sock")).unwrap();
    observers.run_probe(&Probe {
        unix: Some(stray.path().join("sock")),
        ..Probe::default()
    });
    let mark = observers.mark();
    observers.assert_silent_since("nothing", &mark);
}

/// A process that takes the variable naming the record out of its
/// environment, opens a file and puts the variable back is still recorded:
/// the library read the variable when it entered the process.
#[test]
#[should_panic(expected = "opened a path outside the directories a cancel needs")]
fn an_open_made_with_the_record_unnamed_is_reported() {
    let (_dir, mut observers) = started(None);
    observers.run_probe(&Probe {
        unnamed: Some(PathBuf::from(
            "/var/lib/switchyard-observer-probe/credential",
        )),
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

/// The record names the arguments of the command it is of, whatever bytes
/// they hold.
#[test]
fn the_arguments_of_an_observed_command_are_in_its_record() {
    let (_dir, observers) = started(None);
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "exit 0", "two words", "", "100%", "line\nbreak"]);
    observers.attach(&mut command);
    assert!(command.status().unwrap().success());
    observers.assert_ran(&command);
}

/// A record of another command is not the record of the command the test
/// meant to observe, though it is there and whole.
#[test]
#[should_panic(expected = "is not the command the test meant to observe")]
fn a_record_of_another_command_is_reported() {
    let (_dir, observers) = started(None);
    let mut status = Command::new("/bin/sh");
    status.args(["-c", "exit 0", "status"]);
    observers.attach(&mut status);
    assert!(status.status().unwrap().success());
    let mut cancel = Command::new("/bin/sh");
    cancel.args(["-c", "exit 0", "cancel"]);
    observers.assert_ran(&cancel);
}

/// Observers that were attached to nothing have an empty record, and it
/// shows nothing.
#[test]
#[should_panic(expected = "no command was observed")]
fn observers_attached_to_nothing_are_reported() {
    let (_dir, mut observers) = started(None);
    observers.assert_silent("nothing");
}

/// The command ran, and the library was not in it.
#[test]
#[should_panic(expected = "was attached and has no `loaded` line")]
fn a_command_the_library_is_not_in_is_reported() {
    let (_dir, mut observers) = started(None);
    let mut command = Command::new("/bin/true");
    observers.attach(&mut command);
    command.env_remove("LD_PRELOAD");
    assert!(command.status().unwrap().success());
    observers.assert_silent("the command");
}

/// One command of two ran without the library: the other's record does not
/// stand in for it.
#[test]
#[should_panic(expected = "command 3 was attached and has no `loaded` line")]
fn one_unobserved_command_among_observed_ones_is_reported() {
    let (_dir, mut observers) = started(None);
    observers.run_probe(&Probe::default());
    let mut command = Command::new("/bin/true");
    observers.attach(&mut command);
    command.env_remove("LD_PRELOAD");
    assert!(command.status().unwrap().success());
    assert_eq!(observers.commands(), 2);
    observers.assert_silent("the commands");
}

/// A command that was killed wrote no last line: its record may be short.
#[test]
#[should_panic(expected = "has no `ended` line")]
fn a_command_that_did_not_exit_is_reported() {
    let (_dir, mut observers) = started(None);
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "kill -KILL $$"]);
    observers.attach(&mut command);
    assert!(!command.status().unwrap().success());
    observers.assert_silent("the command");
}

/// The log emptied behind the command's back, before the test read it.
#[test]
#[should_panic(expected = "was attached and has no `loaded` line")]
fn a_record_that_was_emptied_is_reported() {
    let (_dir, mut observers) = started(None);
    observers.run_probe(&Probe::default());
    std::fs::write(&observers.calls.log, "").unwrap();
    observers.assert_silent("the probe");
}

/// The log removed: a missing log is not an empty record.
#[test]
#[should_panic(expected = "was attached and has no `loaded` line")]
fn a_record_that_was_removed_is_reported() {
    let (_dir, mut observers) = started(None);
    observers.run_probe(&Probe::default());
    std::fs::remove_file(&observers.calls.log).unwrap();
    observers.assert_silent("the probe");
}

/// The log cut after the test read it, as a mark taken mid-command does.
#[test]
#[should_panic(expected = "the record was cut or rewritten after it was read")]
fn a_record_cut_after_the_mark_is_reported() {
    let (_dir, mut observers) = started(None);
    observers.run_probe(&Probe {
        open: vec![PathBuf::from("/dev/null")],
        ..Probe::default()
    });
    let mark = observers.mark();
    let log = std::fs::OpenOptions::new()
        .write(true)
        .open(&observers.calls.log)
        .unwrap();
    log.set_len(log.metadata().unwrap().len() / 2).unwrap();
    observers.assert_silent_since("the probe", &mark);
}

/// The command opens a stray file, cuts the log back to where it was and
/// goes on working, so the log is longer in the end than it ever was. Its
/// first line is still there. Its last line says how many it had written.
#[test]
#[should_panic(expected = "the record was cut: process")]
fn a_command_that_cuts_its_own_record_is_reported() {
    let (_dir, mut observers) = started(None);
    let stray = tempfile::tempdir().unwrap();
    std::fs::write(stray.path().join("credential"), STAND_IN).unwrap();
    observers.run_probe(&Probe {
        cut: Some(stray.path().join("credential")),
        ..Probe::default()
    });
    observers.assert_silent("the probe");
}

/// Bytes in the log that are no line of the library's.
#[test]
#[should_panic(expected = "a line of the record is not whole")]
fn a_line_that_is_not_whole_is_reported() {
    let (_dir, mut observers) = started(None);
    observers.run_probe(&Probe::default());
    std::fs::OpenOptions::new()
        .append(true)
        .open(&observers.calls.log)
        .unwrap()
        .write_all(b"open /half-a-li")
        .unwrap();
    observers.assert_silent("the probe");
}

/// The file a command could not have worked without is required of it.
#[test]
#[should_panic(expected = "has no open of")]
fn a_required_open_that_is_missing_is_reported() {
    let (_dir, observers) = started(None);
    std::fs::write(observers.state_dir().join("ledger"), "").unwrap();
    observers.run_probe(&Probe::default());
    observers.assert_opened(&observers.state_dir().join("ledger"));
}

/// The open is required of the command attached last, not of an earlier
/// one.
#[test]
#[should_panic(expected = "has no open of")]
fn a_required_open_by_an_earlier_command_does_not_count() {
    let (_dir, observers) = started(None);
    let ledger = observers.state_dir().join("ledger");
    std::fs::write(&ledger, "").unwrap();
    observers.run_probe(&Probe {
        open: vec![ledger.clone()],
        ..Probe::default()
    });
    observers.assert_opened(&ledger);
    observers.run_probe(&Probe::default());
    observers.assert_opened(&ledger);
}

/// What the observers need of their directory, each named when it is
/// missing.
#[test]
fn a_directory_the_observers_cannot_use_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let refused = |path: &Path, cause: &str| {
        let caught = std::panic::catch_unwind(|| preconditions(path));
        let message = caught.expect_err(cause);
        let message = message.downcast_ref::<String>().expect(cause);
        assert!(message.contains(cause), "{cause}: {message}");
    };
    for (name, cause) in [
        ("a space", "has a space or a colon"),
        ("a:colon", "has a space or a colon"),
        (&*"long".repeat(30), "is too long"),
    ] {
        let path = dir.path().join(name);
        std::fs::create_dir(&path).unwrap();
        refused(&path, cause);
    }
    // A name that is not UTF-8, where the file system takes one.
    let path = dir
        .path()
        .join(std::ffi::OsStr::from_bytes(b"not-\xff-utf-8"));
    if std::fs::create_dir(&path).is_ok() {
        refused(&path, "is not valid UTF-8");
    }
    refused(Path::new("/proc/self"), "is inside /proc");
    refused(&dir.path().join("not-there"), "the observers' directory");
    assert_eq!(
        preconditions(dir.path()),
        std::fs::canonicalize(dir.path()).unwrap()
    );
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
