//! Issue #250: how the execution supervisor names the end of a workload when
//! the workload's own exit and a stop land in the same poll.
//!
//! What is real here: the `switchyard-execution-helper` binary, its
//! `supervise`, `join` and `relay-wait` modes, its threads, and the kill, exit
//! and wait status of the launcher process.
//!
//! What is SIMULATED: Bubblewrap is a shell script that runs the command
//! without any isolation, and the cgroup leaf is a directory of ordinary files.
//! So these tests say nothing about confinement, about a kernel OOM kill, or
//! about a real empty-cgroup proof. The confined suites cover those.
//!
//! Nothing here depends on winning a race. `limit_reason` reads `pids.events`
//! on every turn, so a fifo in its place holds the supervisor's main thread
//! inside a turn. While it is held, the test sees the launcher become a zombie
//! and the stop arrive, and only then lets the turn go on.
//!
//! Build the helper first, as `scripts/bridge-confinement-verify.sh` does. The
//! `pi_linux_` prefix is what that script selects.
#![cfg(all(feature = "linux-execution", target_os = "linux"))]

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// Only bounds a hang. No assertion depends on how long a step takes.
const PATIENCE: Duration = Duration::from_secs(30);

/// Where the supervisor is when the workload ends. The first three are the
/// first polling loop, the last is the second one.
#[derive(Clone, Copy, Debug, PartialEq)]
enum At {
    ExecBeforeStarted,
    File,
    Verifier,
    ExecAfterStarted,
}

const EVERYWHERE: [At; 4] = [
    At::ExecBeforeStarted,
    At::File,
    At::Verifier,
    At::ExecAfterStarted,
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stop {
    Cancel,
    Deadline,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

fn helper_bin() -> PathBuf {
    let path = std::env::var_os("SWITCHYARD_EXECUTION_HELPER")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let mut path = std::env::current_exe().unwrap();
            path.pop();
            path.pop();
            path.push("switchyard-execution-helper");
            path
        });
    assert!(
        path.is_file(),
        "switchyard-execution-helper is missing at {}; build it with --features linux-execution",
        path.display()
    );
    path
}

fn until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(started.elapsed() < PATIENCE, "timed out: {what}");
        thread::sleep(Duration::from_millis(2));
    }
}

/// Opens a fifo for writing once somebody has it open for reading.
fn writer_once_read(path: &Path) -> File {
    until(&format!("a reader of {}", path.display()), || {
        fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
            .ok()
    })
}

fn mkfifo(path: &Path) {
    use rustix::fs::{CWD, Mode};
    rustix::fs::mkfifoat(CWD, path, Mode::RUSR | Mode::WUSR).unwrap();
}

struct Rig {
    dir: tempfile::TempDir,
    supervisor: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    seen: Vec<String>,
    deadline_ms: i64,
}

impl Drop for Rig {
    fn drop(&mut self) {
        // The supervisor leads its own group and is not reaped before this,
        // so the group id cannot have been reused.
        let group = rustix::process::Pid::from_child(&self.supervisor);
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        let _ = self.supervisor.wait();
    }
}

impl Rig {
    /// Starts the real supervisor on `script` and releases it with `GO`.
    /// `prepare` sees the stand-in leaf before the supervisor does.
    fn start(at: At, script: &str, deadline: Duration, prepare: impl FnOnce(&Path)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let helper = helper_bin();
        for name in ["leaf", "work", "home", "target"] {
            fs::create_dir(root.join(name)).unwrap();
        }
        for (name, text) in [
            ("cgroup.procs", ""),
            ("cgroup.events", "populated 0\nfrozen 0\n"),
            ("pids.events", "max 0\n"),
            ("memory.events", "oom 0\noom_kill 0\noom_group_kill 0\n"),
        ] {
            fs::write(root.join("leaf").join(name), text).unwrap();
        }
        mkfifo(&root.join("work/go"));
        fs::write(root.join("work/file-op"), script).unwrap();
        // SIMULATED Bubblewrap. It execs the command, so the launcher's wait
        // status is the command's own.
        let report = if at == At::ExecBeforeStarted {
            // No child-pid record keeps the supervisor in its first loop.
            ":"
        } else {
            r#"printf '{ "child-pid": %s }\n' "$$" >&3"#
        };
        let bwrap = root.join("bwrap-stand-in");
        let source = root.join("bwrap-source");
        fs::write(
            &source,
            format!(
                "#!/bin/sh\n\
                 if [ \"$1\" = --version ]; then echo 'bubblewrap 0.9.0'; exit 0; fi\n\
                 while [ \"$1\" != -- ]; do shift; done\n\
                 shift\n\
                 cd '{work}' || exit 99\n\
                 {report}\n\
                 exec 3>&-\n\
                 case \"$1 $2\" in\n\
                 '/helper relay-wait') shift; exec '{helper}' \"$@\" ;;\n\
                 '/helper file') exec /bin/sh ./file-op ;;\n\
                 esac\n\
                 exec \"$@\"\n",
                work = root.join("work").display(),
                helper = helper.display(),
            ),
        )
        .unwrap();
        // Another process writes the executable. A descriptor open for writing
        // here could be inherited by a test forking at the same time, and
        // running the script would then fail with ETXTBSY.
        let installed = Command::new("/usr/bin/install")
            .args(["-m", "755"])
            .args([&source, &bwrap])
            .status()
            .unwrap();
        assert!(installed.success());
        prepare(&root.join("leaf"));

        let deadline_ms = now_ms() + deadline.as_millis() as i64;
        let mode = match at {
            At::ExecBeforeStarted | At::ExecAfterStarted => "exec",
            At::File => "file",
            At::Verifier => "verifier",
        };
        let mut command = Command::new(&helper);
        command.arg("supervise").args(["--mode", mode]);
        command.args(["--deadline-ms", &deadline_ms.to_string()]);
        for (flag, path) in [
            ("--cgroup", root.join("leaf")),
            ("--bwrap", bwrap),
            ("--workspace", root.join("work")),
            ("--marker", root.join("marker")),
            ("--status", root.join("status.json")),
            ("--helper", helper.clone()),
            ("--request", root.join("request.json")),
            ("--result", root.join("result.json")),
        ] {
            command.arg(flag).arg(path);
        }
        if at == At::Verifier {
            for flag in ["--cargo-home", "--rustup-home", "--toolchain"] {
                command.arg(flag).arg(root.join("home"));
            }
            command.arg("--target-dir").arg(root.join("target"));
            command.args(["--cpu-seconds", "20"]);
        }
        let mut supervisor = command
            .args(["--", "/bin/sh", "-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .process_group(0)
            .spawn()
            .unwrap();
        let stdout = supervisor.stdout.take().unwrap();
        let (tx, lines) = channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut rig = Self {
            stdin: supervisor.stdin.take(),
            supervisor,
            lines,
            seen: Vec::new(),
            deadline_ms,
            dir,
        };
        rig.wait_line("READY");
        writeln!(rig.stdin.as_mut().unwrap(), "GO").unwrap();
        if at == At::ExecAfterStarted {
            // The supervisor leaves its first loop as it prints this.
            rig.wait_line("STARTED");
        }
        rig
    }

    fn wait_line(&mut self, wanted: &str) {
        loop {
            let line = self
                .lines
                .recv_timeout(PATIENCE)
                .unwrap_or_else(|_| panic!("no {wanted}; saw {:?}", self.seen));
            self.seen.push(line);
            if self.seen.last().unwrap() == wanted {
                return;
            }
        }
    }

    fn leaf(&self, name: &str) -> PathBuf {
        self.dir.path().join("leaf").join(name)
    }

    /// Replaces a leaf file in one step, so no reader sees half of it.
    fn put(&self, name: &str, text: &str) {
        let staged = self.dir.path().join("staged");
        fs::write(&staged, text).unwrap();
        fs::rename(&staged, self.leaf(name)).unwrap();
    }

    fn launcher(&self) -> u32 {
        until("the launcher's pid in the leaf", || {
            fs::read_to_string(self.leaf("cgroup.procs"))
                .ok()?
                .trim()
                .parse()
                .ok()
        })
    }

    /// Holds the supervisor's main thread inside its limit check. Dropping the
    /// returned writer ends the read with nothing in it, which is a clean
    /// `pids.events`; every later read sees the ordinary file.
    fn hold(&self) -> File {
        let gate = self.dir.path().join("gate");
        mkfifo(&gate);
        fs::rename(&gate, self.leaf("pids.events")).unwrap();
        let held = writer_once_read(&self.leaf("pids.events"));
        self.put("pids.events", "max 0\n");
        held
    }

    /// Lets the workload go on, and returns once its launcher has exited and
    /// nobody has reaped it. The caller holds the supervisor.
    fn let_workload_exit(&self) {
        drop(writer_once_read(&self.dir.path().join("work/go")));
        let stat = format!("/proc/{}/stat", self.launcher());
        until("the launcher to be a zombie", || {
            let text = fs::read_to_string(&stat).expect("the launcher was reaped while held");
            text.rsplit_once(") ")
                .is_some_and(|(_, rest)| rest.starts_with('Z'))
                .then_some(())
        });
    }

    /// Delivers the stop, and returns once the supervisor cannot miss it on
    /// its next look. The workload has exited and the caller holds the
    /// supervisor, so its last other thread is the one reading stdin, and that
    /// thread ends right after it has recorded the closed pipe.
    fn deliver(&mut self, stop: Stop) {
        match stop {
            Stop::Cancel => {
                self.stdin.take();
                let tasks = format!("/proc/{}/task", self.supervisor.id());
                until("the supervisor to see its stdin closed", || {
                    (fs::read_dir(&tasks).unwrap().count() == 1).then_some(())
                });
            }
            Stop::Deadline => until("the deadline to pass", || {
                (now_ms() > self.deadline_ms + 20).then_some(())
            }),
        }
    }

    /// The one result, after the supervisor has announced it exactly once.
    fn result(&mut self) -> Value {
        self.wait_line("DONE");
        while let Ok(line) = self.lines.recv_timeout(PATIENCE) {
            self.seen.push(line);
        }
        let done = self.seen.iter().filter(|line| *line == "DONE").count();
        assert_eq!(done, 1, "{:?}", self.seen);
        serde_json::from_slice(&fs::read(self.dir.path().join("result.json")).unwrap()).unwrap()
    }
}

fn deadline_for(stop: Stop) -> Duration {
    match stop {
        Stop::Cancel => Duration::from_secs(120),
        // Time to start the supervisor and hold it. Being late fails loudly.
        Stop::Deadline => Duration::from_secs(3),
    }
}

/// Runs every case at once and reports all that fail, not only the first.
fn each(cases: &[At], run: impl Fn(At) + Sync) {
    let failed: Vec<String> = thread::scope(|scope| {
        let run = &run;
        let started: Vec<_> = cases
            .iter()
            .map(|case| (*case, scope.spawn(move || run(*case))))
            .collect();
        started
            .into_iter()
            .filter_map(|(case, handle)| handle.join().err().map(|_| format!("{case:?}")))
            .collect()
    });
    assert!(failed.is_empty(), "failed cases: {failed:?}");
}

/// The workload exits by itself, then the stop arrives, then the supervisor
/// looks at either.
fn exit_then_stop(at: At, stop: Stop, script: &str) -> Value {
    let mut rig = Rig::start(at, script, deadline_for(stop), |_| {});
    let held = rig.hold();
    rig.let_workload_exit();
    rig.deliver(stop);
    drop(held);
    rig.result()
}

fn clean_exit_is_exited(stop: Stop) {
    each(&EVERYWHERE, |at| {
        let script = r#"read _ < go; echo '{"ok":true,"disposition":"completed"}'; exit 0"#;
        let result = exit_then_stop(at, stop, script);
        assert_eq!(result["disposition"], "exited", "{at:?}: {result}");
        assert_eq!(result["exitCode"], 0, "{at:?}: {result}");
        match at {
            At::Verifier => {
                assert_eq!(result["scriptStatus"], true, "{result}");
                assert_eq!(result["scriptExit"], 0, "{result}");
            }
            At::File => assert_eq!(result["helper"]["ok"], true, "{result}"),
            _ => assert!(result["stdout"].as_str().unwrap().contains("completed")),
        }
    });
}

fn failed_exit_is_runtime_failure(stop: Stop) {
    each(&EVERYWHERE, |at| {
        let result = exit_then_stop(at, stop, "read _ < go; exit 7");
        if at == At::Verifier {
            // The relay exits 0 and carries the script's own status.
            assert_eq!(result["disposition"], "exited", "{result}");
            assert_eq!(result["scriptExit"], 7, "{result}");
        } else {
            assert_eq!(result["disposition"], "runtime_failure", "{at:?}: {result}");
            assert_eq!(result["exitCode"], 7, "{at:?}: {result}");
        }
    });
}

fn running_workload_is_stopped(stop: Stop, disposition: &str) {
    each(&EVERYWHERE, |at| {
        let script = ": > ready; read _ < go; exit 0";
        let mut rig = Rig::start(at, script, deadline_for(stop), |_| {});
        until("the workload to run", || {
            rig.dir.path().join("work/ready").exists().then_some(())
        });
        if stop == Stop::Cancel {
            rig.stdin.take();
        }
        let result = rig.result();
        assert_eq!(result["disposition"], disposition, "{at:?}: {result}");
        assert_eq!(result["exitCode"], Value::Null, "{at:?}: {result}");
    });
}

#[test]
fn pi_linux_supervisor_exit_zero_before_a_cancel_is_exited() {
    clean_exit_is_exited(Stop::Cancel);
}

#[test]
fn pi_linux_supervisor_exit_zero_before_the_deadline_is_seen_is_exited() {
    clean_exit_is_exited(Stop::Deadline);
}

#[test]
fn pi_linux_supervisor_failed_exit_before_a_cancel_keeps_its_code() {
    failed_exit_is_runtime_failure(Stop::Cancel);
}

#[test]
fn pi_linux_supervisor_failed_exit_before_the_deadline_is_seen_keeps_its_code() {
    failed_exit_is_runtime_failure(Stop::Deadline);
}

/// The launcher is already dead of a signal when the turn that sees the stop
/// looks at it, as after a `cgroup.kill` from outside. It reported no exit
/// code, so the end is the stop's and not a `runtime_failure`. The verifier is
/// not a case: its relay outlives the script and reports the signal itself.
#[test]
fn pi_linux_supervisor_launcher_killed_before_a_stop_is_seen_is_the_stops() {
    let cases = [At::ExecBeforeStarted, At::File, At::ExecAfterStarted];
    for (stop, disposition) in [(Stop::Cancel, "cancelled"), (Stop::Deadline, "deadline")] {
        each(&cases, |at| {
            let result = exit_then_stop(at, stop, "read _ < go; kill -KILL $$");
            assert_eq!(result["disposition"], disposition, "{at:?}: {result}");
            assert_eq!(result["exitCode"], Value::Null, "{at:?}: {result}");
        });
    }
}

#[test]
fn pi_linux_supervisor_running_workload_is_cancelled_without_a_code() {
    running_workload_is_stopped(Stop::Cancel, "cancelled");
}

#[test]
fn pi_linux_supervisor_running_workload_past_its_deadline_is_deadline_without_a_code() {
    running_workload_is_stopped(Stop::Deadline, "deadline");
}

#[test]
fn pi_linux_supervisor_truncated_output_outranks_an_exit_and_a_stop() {
    let cases = [At::ExecBeforeStarted, At::Verifier, At::ExecAfterStarted];
    let flood = "head -c 2000000 /dev/zero | tr '\\0' x";
    each(&cases, |at| {
        // Still running: the flood alone ends it.
        let script = format!("read _ < go; {flood}; read _ < go");
        let mut rig = Rig::start(at, &script, Duration::from_secs(120), |_| {});
        drop(writer_once_read(&rig.dir.path().join("work/go")));
        let result = rig.result();
        assert_eq!(result["disposition"], "truncated", "{at:?}: {result}");
        assert_eq!(result["exitCode"], Value::Null, "{at:?}");
        // The flood and the exit both land after the turn's truncation check.
        let result = exit_then_stop(at, Stop::Cancel, &format!("read _ < go; {flood}; exit 0"));
        assert_eq!(result["disposition"], "truncated", "{at:?}");
        assert_eq!(result["stdoutTruncated"], true, "{at:?}");
    });
}

/// SIMULATED: the counters are written by the test, and the SIGKILL of the
/// whole leaf that `memory.oom.group` causes is the workload killing itself.
#[test]
fn pi_linux_supervisor_limit_outranks_an_exit_and_a_stop() {
    each(&EVERYWHERE, |at| {
        for (file, text) in [
            ("memory.events", "oom 1\noom_kill 1\noom_group_kill 1\n"),
            ("pids.events", "max 1\n"),
        ] {
            // Still running: the counter alone ends it.
            let mut rig = Rig::start(at, "read _ < go", Duration::from_secs(120), |_| {});
            rig.put(file, text);
            let result = rig.result();
            assert_eq!(result["disposition"], "limit", "{at:?} {file}: {result}");
            assert_eq!(result["exitCode"], Value::Null, "{at:?} {file}");
        }
        for stop in [None, Some(Stop::Cancel)] {
            for end in ["kill -KILL $$", "exit 1"] {
                let script = format!("read _ < go; {end}");
                // The kill is counted before the turn reads the counters.
                let mut rig = Rig::start(at, &script, Duration::from_secs(120), |_| {});
                let held = rig.hold();
                rig.let_workload_exit();
                rig.put("memory.events", "oom 1\noom_kill 1\noom_group_kill 1\n");
                if let Some(stop) = stop {
                    rig.deliver(stop);
                }
                drop(held);
                let result = rig.result();
                assert_eq!(
                    result["disposition"], "limit",
                    "{at:?} {stop:?} {end}: {result}"
                );
                // The turn has read clean counters; then the limit is hit and
                // the launcher dies, and the turn goes on to see the exit.
                let mut rig = Rig::start(at, &script, Duration::from_secs(120), |_| {});
                let held = rig.hold();
                rig.let_workload_exit();
                rig.put("pids.events", "max 1\n");
                if let Some(stop) = stop {
                    rig.deliver(stop);
                }
                drop(held);
                let result = rig.result();
                assert_eq!(
                    result["disposition"], "limit",
                    "after the check, {at:?} {stop:?} {end}: {result}"
                );
            }
        }
    });
}

/// The leaf reads populated until the test has looked, and `cgroup.kill` is a
/// fifo, so the supervisor cannot get past the kill before the check.
#[test]
fn pi_linux_supervisor_reaps_the_launcher_before_the_cgroup_proof() {
    each(&EVERYWHERE, |at| {
        for exits in [true, false] {
            let mut rig = Rig::start(at, "read _ < go", Duration::from_secs(120), |leaf| {
                mkfifo(&leaf.join("cgroup.kill"));
                fs::write(leaf.join("cgroup.events"), "populated 1\n").unwrap();
            });
            let launcher = rig.launcher();
            if exits {
                let held = rig.hold();
                rig.let_workload_exit();
                rig.deliver(Stop::Cancel);
                drop(held);
            } else {
                rig.stdin.take();
            }
            let (tx, rx) = channel();
            let kill = rig.leaf("cgroup.kill");
            thread::spawn(move || tx.send(File::open(kill).unwrap()));
            let mut kill = rx.recv_timeout(PATIENCE).expect("no cgroup.kill");
            assert!(
                !Path::new(&format!("/proc/{launcher}")).exists(),
                "{at:?}: the launcher was not reaped before cgroup.kill"
            );
            rig.put("cgroup.events", "populated 0\n");
            let mut written = String::new();
            kill.read_to_string(&mut written).unwrap();
            assert_eq!(written, "1\n");
            let result = rig.result();
            assert_eq!(result["quiescenceProven"], true, "{at:?}: {result}");
            if !exits {
                assert_eq!(result["disposition"], "cancelled", "{at:?}: {result}");
            }
        }
    });
}
