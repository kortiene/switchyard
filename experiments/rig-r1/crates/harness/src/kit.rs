//! What every experiment is made of: a state directory, real processes run
//! over it with named fault points armed, and readers for the durable
//! evidence those processes leave.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use rig_r1_common::canon::{bytes_hash, payload_hash};
use serde_json::{Map, Value, json};

/// The binaries an experiment runs: the default build, and the build with
/// the Cargo feature `fault-injection`, which alone can be armed.
#[derive(Debug, Clone)]
pub struct Bins {
    pub host: PathBuf,
    pub driver: PathBuf,
    pub verify: PathBuf,
    pub fault_host: PathBuf,
    pub fault_driver: PathBuf,
    /// The offline wire probe of experiment x42. Not part of the driver.
    pub wire_probe: PathBuf,
}

/// Which set of binaries a run uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Build {
    /// What `cargo build` makes: no fault point can be armed.
    Default,
    /// Built with `fault-injection`: fault points and the driver's local
    /// transport exist and are armed by environment.
    Faults,
}

impl Build {
    pub fn name(self) -> &'static str {
        match self {
            Self::Default => "default build",
            Self::Faults => "fault build",
        }
    }
}

/// The features that make the fault build.
pub const FAULT_FEATURES: &str = "rig-r1-host/fault-injection,rig-r1-driver/fault-injection";

/// Find the binaries next to the running executable, building them first.
///
/// The harness never tests a stale binary: unless `RIG_R1_SKIP_BUILD=1`, it
/// runs `cargo build --locked` once for each set (a no-op when up to date).
/// Both sets go under the target directory this executable was built in,
/// whatever `CARGO_TARGET_DIR` says: the default build beside it, the fault
/// build under `<target>/faults`.
pub fn bins() -> Result<Bins, String> {
    static BUILT: std::sync::OnceLock<Result<Bins, String>> = std::sync::OnceLock::new();
    BUILT
        .get_or_init(|| {
            let exe = std::env::current_exe().map_err(|error| error.to_string())?;
            let mut dir = exe
                .parent()
                .ok_or("the executable has no directory")?
                .to_owned();
            if dir.file_name().is_some_and(|name| name == "deps") {
                dir.pop();
            }
            let profile = dir
                .file_name()
                .ok_or("the executable is in no profile directory")?
                .to_owned();
            let target = dir
                .parent()
                .ok_or("the profile directory has no parent")?
                .to_owned();
            let fault_target = target.join("faults");
            let fault_dir = fault_target.join(&profile);
            if std::env::var_os("RIG_R1_SKIP_BUILD").is_none() {
                let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
                let cargo = |arguments: &[&str], target: &Path| -> Result<(), String> {
                    let mut cargo =
                        Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
                    cargo
                        .current_dir(&workspace)
                        .args(["build", "--locked", "--quiet"])
                        .args(arguments)
                        .arg("--target-dir")
                        .arg(target);
                    if profile == "release" {
                        cargo.arg("--release");
                    }
                    let status = cargo
                        .status()
                        .map_err(|error| format!("cannot run cargo: {error}"))?;
                    if status.success() {
                        Ok(())
                    } else {
                        Err(format!(
                            "`cargo build --locked {arguments:?}` failed: {status}"
                        ))
                    }
                };
                cargo(&["--bins"], &target)?;
                cargo(
                    &[
                        "-p",
                        "rig-r1-host",
                        "-p",
                        "rig-r1-driver",
                        "--features",
                        FAULT_FEATURES,
                    ],
                    &fault_target,
                )?;
            }
            let bins = Bins {
                host: dir.join("rig-host"),
                driver: dir.join("rig-driver"),
                verify: dir.join("fixture-verify"),
                fault_host: fault_dir.join("rig-host"),
                fault_driver: fault_dir.join("rig-driver"),
                wire_probe: dir.join("rig-wire-probe"),
            };
            for path in [
                &bins.host,
                &bins.driver,
                &bins.verify,
                &bins.fault_host,
                &bins.fault_driver,
                &bins.wire_probe,
            ] {
                if !path.is_file() {
                    return Err(format!("{} is not built", path.display()));
                }
            }
            Ok(bins)
        })
        .clone()
}

/// Anything a check can be stated about.
pub trait IntoV {
    fn v(self) -> Value;
}

impl IntoV for Value {
    fn v(self) -> Value {
        self
    }
}

impl IntoV for &Value {
    fn v(self) -> Value {
        self.clone()
    }
}

macro_rules! into_v {
    ($($ty:ty),*) => {$(
        impl IntoV for $ty {
            fn v(self) -> Value {
                json!(self)
            }
        }
    )*};
}

into_v!(
    i32,
    i64,
    u32,
    u64,
    usize,
    f64,
    bool,
    &str,
    String,
    &String,
    Vec<Value>,
    Vec<String>,
    Vec<u64>
);

/// One named check of one experiment.
#[derive(Debug, Clone)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    pub detail: Value,
}

/// What one experiment observed and concluded.
pub struct Report {
    pub id: &'static str,
    pub title: &'static str,
    pub method: &'static str,
    pub dir: PathBuf,
    pub checks: Vec<Check>,
    pub observed: Map<String, Value>,
    pub limits: Vec<String>,
    pub simulated: Vec<String>,
    pub incomplete: Option<String>,
    pub seconds: f64,
}

impl Report {
    pub fn new(
        id: &'static str,
        title: &'static str,
        method: &'static str,
        out: &Path,
    ) -> Result<Self, String> {
        let dir = out.join(id);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|error| error.to_string())?;
        }
        std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
        Ok(Self {
            id,
            title,
            method,
            dir,
            checks: Vec::new(),
            observed: Map::new(),
            limits: Vec::new(),
            simulated: vec![
                "the model and its provider are a deterministic scripted stub; no network, endpoint or key exists".to_owned(),
            ],
            incomplete: None,
            seconds: 0.0,
        })
    }

    pub fn log_path(&self) -> PathBuf {
        self.dir.join("experiment.log")
    }

    pub fn note(&self, text: &str) {
        append(&self.log_path(), text);
    }

    /// Record a check. A failed check fails the experiment; nothing is
    /// retried and nothing is skipped.
    pub fn check(&mut self, name: &str, ok: bool, detail: impl IntoV) {
        let detail = detail.v();
        self.note(&format!(
            "CHECK {} {name} :: {detail}",
            if ok { "ok  " } else { "FAIL" }
        ));
        self.checks.push(Check {
            name: name.to_owned(),
            ok,
            detail,
        });
    }

    pub fn eq(&mut self, name: &str, actual: impl IntoV, expected: impl IntoV) {
        let (actual, expected) = (actual.v(), expected.v());
        let ok = actual == expected;
        self.check(name, ok, json!({ "actual": actual, "expected": expected }));
    }

    pub fn observe(&mut self, key: &str, value: impl IntoV) {
        let value = value.v();
        self.note(&format!("OBSERVED {key} = {value}"));
        self.observed.insert(key.to_owned(), value);
    }

    pub fn limit(&mut self, text: &str) {
        self.limits.push(text.to_owned());
    }

    pub fn status(&self) -> &'static str {
        if self.checks.iter().any(|check| !check.ok) {
            "FAIL"
        } else if self.incomplete.is_some() {
            "INCOMPLETE"
        } else if self.checks.is_empty() {
            "UNTESTED"
        } else {
            "PASS"
        }
    }

    pub fn failures(&self) -> Vec<String> {
        self.checks
            .iter()
            .filter(|check| !check.ok)
            .map(|check| format!("{}: {}", check.name, check.detail))
            .collect()
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "method": self.method,
            "status": self.status(),
            "seconds": (self.seconds * 1000.0).round() / 1000.0,
            "checks": self.checks.iter().map(|check| json!({
                "name": check.name, "ok": check.ok, "detail": check.detail,
            })).collect::<Vec<_>>(),
            "checksPassed": self.checks.iter().filter(|check| check.ok).count(),
            "checksFailed": self.checks.iter().filter(|check| !check.ok).count(),
            "observed": self.observed,
            "limits": self.limits,
            "simulated": self.simulated,
            "incomplete": self.incomplete,
            "artifactDir": self.id,
            "log": format!("{}/experiment.log", self.id),
        })
    }
}

fn append(path: &Path, text: &str) {
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{text}");
    }
}

/// How one host process ended.
#[derive(Debug, Clone)]
pub struct Run {
    /// The exit code, or minus the signal number that killed the process.
    pub code: i32,
    /// The summary the host printed, when it exited normally.
    pub summary: Value,
    pub seconds: f64,
    /// Driver processes of this state directory that were still alive two
    /// seconds after the host was gone and had to be killed by the harness.
    pub orphans_killed: u64,
    /// The set of binaries the run used.
    pub build: Build,
}

/// How one `rig-host` command other than `run` ended.
#[derive(Debug, Clone)]
pub struct Cli {
    pub code: i32,
    /// The last line it printed, as JSON, or null.
    pub stdout: Value,
    pub stderr: String,
}

/// A host process still running.
pub struct Running {
    child: Child,
    started: Instant,
    stdout: PathBuf,
    command: String,
    build: Build,
}

impl Running {
    /// The process id of the host.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
}

/// One state directory and everything run over it.
pub struct Case {
    pub name: String,
    pub root: PathBuf,
    pub state: PathBuf,
    pub faults: PathBuf,
    bins: Bins,
    log: PathBuf,
    runs: std::cell::Cell<u32>,
}

impl Case {
    pub fn new(report: &Report, bins: &Bins, name: &str) -> Result<Self, String> {
        let root = report.dir.join(name);
        let case = Self {
            name: name.to_owned(),
            state: root.join("state"),
            faults: root.join("faults"),
            root,
            bins: bins.clone(),
            log: report.log_path(),
            runs: std::cell::Cell::new(0),
        };
        std::fs::create_dir_all(&case.state).map_err(|error| error.to_string())?;
        std::fs::create_dir_all(&case.faults).map_err(|error| error.to_string())?;
        Ok(case)
    }

    fn note(&self, text: &str) {
        append(&self.log, &format!("[{}] {text}", self.name));
    }

    /// Create the ledger, the frozen mission and the provider script.
    pub fn init(&self, mission: &Value) -> Result<(), String> {
        let file = self.root.join("mission.json");
        let text = serde_json::to_string_pretty(mission).map_err(|error| error.to_string())?;
        std::fs::write(&file, text).map_err(|error| error.to_string())?;
        let output = Command::new(&self.bins.host)
            .args(["init", "--state"])
            .arg(&self.state)
            .arg("--mission")
            .arg(&file)
            .output()
            .map_err(|error| error.to_string())?;
        self.note(&format!(
            "$ rig-host init --state state --mission mission.json -> {}",
            output.status
        ));
        if !output.status.success() {
            return Err(format!(
                "init failed: {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        Ok(())
    }

    /// Start one host run. A run that arms no fault point uses the default
    /// build, which has none; a run that arms one uses the fault build.
    pub fn spawn(&self, host_fault: &str, driver_fault: &str) -> Result<Running, String> {
        let build = if host_fault.is_empty() && driver_fault.is_empty() {
            Build::Default
        } else {
            Build::Faults
        };
        self.spawn_with(build, host_fault, driver_fault, None, &[])
    }

    /// Start one host run of a chosen build. The fault variables are set
    /// whenever they are not empty, whatever the build: that is how an
    /// experiment shows the default build ignores them. `driver` replaces
    /// the driver program; `env` adds variables to the Host's environment.
    pub fn spawn_with(
        &self,
        build: Build,
        host_fault: &str,
        driver_fault: &str,
        driver: Option<&Path>,
        env: &[(&str, &str)],
    ) -> Result<Running, String> {
        let n = self.runs.get() + 1;
        self.runs.set(n);
        let stdout = self.root.join(format!("run-{n}.stdout"));
        let stderr = self.root.join(format!("run-{n}.stderr"));
        let (host, own_driver) = match build {
            Build::Default => (&self.bins.host, &self.bins.driver),
            Build::Faults => (&self.bins.fault_host, &self.bins.fault_driver),
        };
        let armed = build == Build::Faults || !host_fault.is_empty() || !driver_fault.is_empty();
        let extra: String = env
            .iter()
            .map(|(name, value)| format!("{name}='{value}' "))
            .collect();
        let command = if armed {
            format!(
                "{extra}RIG_R1_HOST_FAULT='{host_fault}' RIG_R1_DRIVER_FAULT='{driver_fault}' RIG_R1_FAULT_DIR=faults rig-host run --state state [{}]",
                build.name()
            )
        } else {
            format!("{extra}rig-host run --state state [{}]", build.name())
        };
        self.note(&format!("$ {command}   (run {n})"));
        let mut process = Command::new(host);
        process
            .args(["run", "--state"])
            .arg(&self.state)
            .arg("--driver")
            .arg(driver.unwrap_or(own_driver))
            // Whatever armed the harness's own caller does not arm a run.
            .env_remove("RIG_R1_HOST_FAULT")
            .env_remove("RIG_R1_DRIVER_FAULT")
            .env_remove("RIG_R1_FAULT_DIR");
        if armed {
            process
                .env("RIG_R1_HOST_FAULT", host_fault)
                .env("RIG_R1_DRIVER_FAULT", driver_fault)
                .env("RIG_R1_FAULT_DIR", &self.faults);
        }
        for (name, value) in env {
            process.env(name, value);
        }
        let child = process
            .stdin(Stdio::null())
            .stdout(std::fs::File::create(&stdout).map_err(|error| error.to_string())?)
            .stderr(std::fs::File::create(&stderr).map_err(|error| error.to_string())?)
            .spawn()
            .map_err(|error| format!("cannot start rig-host: {error}"))?;
        Ok(Running {
            child,
            started: Instant::now(),
            stdout,
            command,
            build,
        })
    }

    /// Wait for a host run to end. A run that does not end in time is killed
    /// and reported as an error, never as a pass.
    pub fn finish(&self, mut running: Running, limit: Duration) -> Result<Run, String> {
        let deadline = Instant::now() + limit;
        let status = loop {
            match running
                .child
                .try_wait()
                .map_err(|error| error.to_string())?
            {
                Some(status) => break status,
                None if Instant::now() > deadline => {
                    let _ = running.child.kill();
                    let _ = running.child.wait();
                    self.reap_drivers(Duration::ZERO);
                    return Err(format!(
                        "`{}` did not end within {limit:?}",
                        running.command
                    ));
                }
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        let seconds = running.started.elapsed().as_secs_f64();
        let code = status
            .code()
            .unwrap_or_else(|| -status.signal().unwrap_or(0));
        let text = std::fs::read_to_string(&running.stdout).unwrap_or_default();
        let summary = text
            .lines()
            .last()
            .and_then(|line| serde_json::from_str(line).ok())
            .unwrap_or(Value::Null);
        // No driver outlives its host. An orphan (its host was killed) sees
        // end of stream and exits by itself; it gets two seconds to do so.
        let orphans_killed = self.reap_drivers(Duration::from_secs(2));
        self.note(&format!(
            "  -> exit {code} in {seconds:.3}s, phase {} ({}), orphan drivers killed by harness: {orphans_killed}",
            summary["phase"], summary["phaseReason"]
        ));
        Ok(Run {
            code,
            summary,
            seconds,
            orphans_killed,
            build: running.build,
        })
    }

    /// One host run to its end.
    pub fn run(&self, host_fault: &str, driver_fault: &str) -> Result<Run, String> {
        let running = self.spawn(host_fault, driver_fault)?;
        self.finish(running, Duration::from_secs(60))
    }

    /// Live driver processes whose storage is this case's.
    pub fn live_drivers(&self) -> Vec<u32> {
        let storage = self.state.join("driver");
        let needle = storage.to_string_lossy().into_owned();
        let mut pids = Vec::new();
        for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
                continue;
            };
            let args: Vec<String> = cmdline
                .split(|byte| *byte == 0)
                .map(|arg| String::from_utf8_lossy(arg).into_owned())
                .collect();
            let is_driver = args.first().is_some_and(|arg| arg.ends_with("rig-driver"));
            if is_driver && args.contains(&needle) {
                // A zombie is not running; its parent has not reaped it yet.
                let stat = std::fs::read_to_string(entry.path().join("stat")).unwrap_or_default();
                if !stat
                    .rsplit(')')
                    .next()
                    .is_some_and(|rest| rest.trim_start().starts_with('Z'))
                {
                    pids.push(pid);
                }
            }
        }
        pids
    }

    /// Wait for this case's driver processes to be gone; kill what remains.
    fn reap_drivers(&self, grace: Duration) -> u64 {
        let deadline = Instant::now() + grace;
        loop {
            let live = self.live_drivers();
            if live.is_empty() {
                return 0;
            }
            if Instant::now() >= deadline {
                for pid in &live {
                    let _ = Command::new("kill")
                        .arg("-KILL")
                        .arg(pid.to_string())
                        .status();
                }
                std::thread::sleep(Duration::from_millis(50));
                return live.len() as u64;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn tool(&self, program: &Path, args: &[&str]) -> Result<(i32, Value), String> {
        let output = Command::new(program)
            .args(args)
            .output()
            .map_err(|error| error.to_string())?;
        let text = String::from_utf8_lossy(&output.stdout);
        let value = text
            .lines()
            .last()
            .and_then(|line| serde_json::from_str(line).ok())
            .unwrap_or(Value::Null);
        Ok((output.status.code().unwrap_or(-1), value))
    }

    /// The independent count of physical fixture writes. A separate process
    /// that is given the fixture file and nothing else.
    pub fn fixture(&self) -> Result<Value, String> {
        let file = self.state.join("fixture").join("target.log");
        let (_, value) = self.tool(&self.bins.verify, &[&file.to_string_lossy()])?;
        self.note(&format!(
            "$ fixture-verify state/fixture/target.log -> physicalWrites {} byKey {}",
            value["physicalWrites"], value["writesByKey"]
        ));
        Ok(value)
    }

    /// Run the independent verifier over any file.
    pub fn verify_file(&self, file: &Path, extra: &[&str]) -> Result<(i32, Value), String> {
        let file = file.to_string_lossy().into_owned();
        let mut args = vec![file.as_str()];
        args.extend_from_slice(extra);
        self.tool(&self.bins.verify, &args)
    }

    pub fn writes(&self) -> Result<u64, String> {
        Ok(self.fixture()?["physicalWrites"]
            .as_u64()
            .unwrap_or(u64::MAX))
    }

    /// The provider side's independent count of requests it received.
    pub fn provider(&self) -> Result<Value, String> {
        let file = self.state.join("provider").join("requests.log");
        let (_, value) = self.tool(
            &self.bins.verify,
            &[
                &file.to_string_lossy(),
                "--key",
                "modelRequestId",
                "--allow-duplicates",
            ],
        )?;
        self.note(&format!(
            "$ fixture-verify state/provider/requests.log --key modelRequestId --allow-duplicates -> physicalRequests {} byKey {}",
            value["physicalWrites"], value["writesByKey"]
        ));
        Ok(value)
    }

    pub fn provider_requests(&self) -> Result<u64, String> {
        Ok(self.provider()?["physicalWrites"]
            .as_u64()
            .unwrap_or(u64::MAX))
    }

    /// The Host's state folded from its ledger, read without owning it.
    pub fn status(&self) -> Result<Value, String> {
        let (code, value) = self.tool(
            &self.bins.host,
            &["status", "--state", &self.state.to_string_lossy()],
        )?;
        if code != 0 {
            return Err(format!("rig-host status exited {code}"));
        }
        Ok(value)
    }

    /// Ask the running host to cancel, as an operator would.
    pub fn cancel(&self) -> Result<(), String> {
        let (code, _) = self.tool(
            &self.bins.host,
            &["cancel", "--state", &self.state.to_string_lossy()],
        )?;
        self.note(&format!("$ rig-host cancel --state state -> {code}"));
        if code == 0 {
            Ok(())
        } else {
            Err(format!("rig-host cancel exited {code}"))
        }
    }

    /// Run the default build's `rig-host` with these arguments, as an
    /// operator would type them, and report how it ended.
    pub fn host_cli(&self, args: &[&str]) -> Result<Cli, String> {
        let output = Command::new(&self.bins.host)
            .args(args)
            .env_remove("RIG_R1_HOST_FAULT")
            .env_remove("RIG_R1_DRIVER_FAULT")
            .env_remove("RIG_R1_FAULT_DIR")
            .stdin(Stdio::null())
            .output()
            .map_err(|error| error.to_string())?;
        let code = output.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&output.stdout)
            .lines()
            .last()
            .and_then(|line| serde_json::from_str(line).ok())
            .unwrap_or(Value::Null);
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let shown: Vec<String> = args
            .iter()
            .map(|arg| {
                if Path::new(arg) == self.state {
                    "state".to_owned()
                } else {
                    (*arg).to_owned()
                }
            })
            .collect();
        self.note(&format!("$ rig-host {} -> {code}", shown.join(" ")));
        Ok(Cli {
            code,
            stdout,
            stderr,
        })
    }

    /// The state directory as a command-line argument.
    pub fn state_arg(&self) -> String {
        self.state.to_string_lossy().into_owned()
    }

    /// Whether an operator cancel is waiting in the control directory.
    pub fn cancel_pending(&self) -> bool {
        self.state.join("control").join("cancel.json").exists()
    }

    fn lines(&self, relative: &str) -> Vec<Value> {
        std::fs::read_to_string(self.state.join(relative))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    /// Every ledger record, in order: `{seq, prev, type, body}`.
    pub fn ledger(&self) -> Vec<Value> {
        self.lines("ledger/ledger.jsonl")
    }

    /// The bodies of the ledger records of one type.
    pub fn records(&self, kind: &str) -> Vec<Value> {
        self.ledger()
            .into_iter()
            .filter(|record| record["type"] == kind)
            .map(|record| record["body"].clone())
            .collect()
    }

    /// The `seq` of the first ledger record of `kind` matching `pred`.
    pub fn seq_of(&self, kind: &str, pred: impl Fn(&Value) -> bool) -> Option<u64> {
        self.ledger()
            .iter()
            .find(|record| record["type"] == kind && pred(&record["body"]))
            .and_then(|record| record["seq"].as_u64())
    }

    /// The sequence and digest of the last ledger record, as the record
    /// itself states them.
    pub fn ledger_head(&self) -> Value {
        self.ledger().last().map_or(
            Value::Null,
            |record| json!({ "seq": record["seq"], "digest": record["digest"] }),
        )
    }

    pub fn ledger_path(&self) -> PathBuf {
        self.state.join("ledger").join("ledger.jsonl")
    }

    /// The separately written head record of the ledger.
    pub fn ledger_head_record(&self) -> Value {
        std::fs::read(self.state.join("ledger").join("head.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null)
    }

    pub fn driver_diag(&self, kind: &str) -> Vec<Value> {
        self.lines("driver/diagnostics.jsonl")
            .into_iter()
            .filter(|record| record["type"] == kind)
            .collect()
    }

    pub fn host_diag(&self, kind: &str) -> Vec<Value> {
        self.lines("host/diagnostics.jsonl")
            .into_iter()
            .filter(|record| record["type"] == kind)
            .collect()
    }

    /// The frames of one generation as the Host saw them: `direction` is
    /// `in` (driver to host) or `out` (host to driver).
    pub fn frames(&self, generation: u64, direction: &str) -> Vec<Value> {
        self.lines(&format!("host/frames-gen{generation}.jsonl"))
            .into_iter()
            .filter(|record| record["dir"] == direction)
            .filter_map(|record| {
                serde_json::from_str(record["line"].as_str().unwrap_or_default()).ok()
            })
            .collect()
    }

    /// The raw frame lines of one generation and direction.
    pub fn frame_lines(&self, generation: u64, direction: &str) -> Vec<String> {
        self.lines(&format!("host/frames-gen{generation}.jsonl"))
            .into_iter()
            .filter(|record| record["dir"] == direction)
            .filter_map(|record| record["line"].as_str().map(str::to_owned))
            .collect()
    }

    pub fn checkpoint_path(&self) -> PathBuf {
        self.state.join("driver").join("checkpoint.jsonl")
    }

    /// The checkpoint as stored: the driver's envelope, Rig's run state, and
    /// the digest of the whole file.
    pub fn checkpoint(&self) -> Option<Checkpoint> {
        let bytes = std::fs::read(self.checkpoint_path()).ok()?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let mut lines = text.lines();
        let header: Value = serde_json::from_str(lines.next()?).ok()?;
        let run_line = lines.next().unwrap_or("null").to_owned();
        let run: Value = serde_json::from_str(&run_line).unwrap_or(Value::Null);
        Some(Checkpoint {
            header,
            run,
            run_line,
            digest: bytes_hash(&bytes),
            bytes: bytes.len() as u64,
        })
    }

    pub fn checkpoint_digest(&self) -> String {
        std::fs::read(self.checkpoint_path())
            .map(|bytes| bytes_hash(&bytes))
            .unwrap_or_else(|_| "absent".to_owned())
    }

    /// Replace the checkpoint with `header` and `run_line`, as a tamperer
    /// with file access would. The envelope's own digest is recomputed, so
    /// the change is not caught as a damaged envelope and reaches the check
    /// the experiment is about. `fix_digest` also recomputes the envelope's
    /// digest of the run line.
    pub fn write_checkpoint(
        &self,
        mut header: Value,
        run_line: &str,
        fix_digest: bool,
    ) -> Result<(), String> {
        if fix_digest {
            header["runBytes"] = json!(run_line.len());
            header["runDigest"] = json!(bytes_hash(run_line.as_bytes()));
        }
        if let Some(map) = header.as_object_mut() {
            map.remove("envelopeDigest");
        }
        let digest = payload_hash(&header).map_err(|error| error.to_string())?;
        header["envelopeDigest"] = json!(digest);
        self.write_checkpoint_raw(&header, run_line)
    }

    /// Replace the checkpoint with exactly these two lines, recomputing
    /// nothing.
    pub fn write_checkpoint_raw(&self, header: &Value, run_line: &str) -> Result<(), String> {
        let text = format!("{header}\n{run_line}\n");
        std::fs::write(self.checkpoint_path(), text).map_err(|error| error.to_string())
    }

    /// The checkpoint the Host last recorded, from its ledger: `{seq,
    /// digest}`, or null.
    pub fn anchor(&self) -> Value {
        self.records("checkpoint_anchor").last().map_or(
            Value::Null,
            |anchor| json!({ "seq": anchor["seq"], "digest": anchor["digest"] }),
        )
    }

    /// The state id the Host gave this state directory at `init`.
    pub fn state_id(&self) -> Value {
        self.records("mission_created")
            .first()
            .map_or(Value::Null, |created| created["stateId"].clone())
    }

    /// The parameters a Host would open this case's session with.
    pub fn open_params(&self) -> Value {
        let (frozen, digest) = self.frozen();
        let anchor = self.anchor();
        json!({
            "requireExisting": !anchor.is_null(), "frozen": frozen, "frozenDigest": digest,
            "stateId": self.state_id(), "anchor": anchor,
        })
    }

    pub fn marker(&self, name: &str) -> bool {
        self.faults.join(format!("{name}.hit")).exists()
    }

    pub fn wait_marker(&self, name: &str, limit: Duration) -> bool {
        wait_until(limit, || self.marker(name))
    }

    /// Open a gate a process is waiting at.
    pub fn release(&self, name: &str) -> Result<(), String> {
        self.note(&format!("release gate {name}"));
        std::fs::write(self.faults.join(format!("{name}.release")), b"")
            .map_err(|error| error.to_string())
    }

    /// A byte-for-byte copy of this case's state directory under another
    /// name, with no fault markers.
    pub fn fork(&self, report: &Report, name: &str) -> Result<Case, String> {
        let case = Case::new(report, &self.bins, name)?;
        copy_dir(&self.state, &case.state).map_err(|error| error.to_string())?;
        Ok(case)
    }

    /// Start the driver alone, with the harness in the Host's seat. The
    /// harness then answers the driver's `checkpoint.record` requests the
    /// way `acknowledge` says and keeps them for the experiment to read.
    pub fn direct_driver(&self, driver_fault: &str) -> Result<DirectDriver, String> {
        let mut process = if driver_fault.is_empty() {
            Command::new(&self.bins.driver)
        } else {
            let mut process = Command::new(&self.bins.fault_driver);
            process
                .env("RIG_R1_DRIVER_FAULT", driver_fault)
                .env("RIG_R1_FAULT_DIR", &self.faults);
            process
        };
        let mut child = process
            .arg("--state")
            .arg(self.state.join("driver"))
            .env_remove("RIG_R1_HOST_FAULT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("cannot start rig-driver: {error}"))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("no stdout")?);
        Ok(DirectDriver {
            child,
            stdin: Some(stdin),
            stdout,
            next: 0,
            log: self.log.clone(),
            name: self.name.clone(),
            recorded: Vec::new(),
            refuse_checkpoints: None,
        })
    }

    /// The frozen mission and its digest, as the ledger recorded them.
    pub fn frozen(&self) -> (Value, Value) {
        let created = self
            .records("mission_created")
            .into_iter()
            .next()
            .unwrap_or(Value::Null);
        (created["frozen"].clone(), created["frozenDigest"].clone())
    }

    /// The binding of this case's mission at `generation`.
    pub fn binding(&self, generation: u64) -> Value {
        let (frozen, _) = self.frozen();
        json!({
            "missionId": frozen["missionId"], "attemptId": frozen["attemptId"],
            "sessionId": frozen["sessionId"], "generation": generation,
        })
    }
}

/// The stored checkpoint, split into its two lines.
pub struct Checkpoint {
    pub header: Value,
    pub run: Value,
    pub run_line: String,
    pub digest: String,
    pub bytes: u64,
}

/// A driver process the harness talks to directly.
pub struct DirectDriver {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next: u64,
    log: PathBuf,
    name: String,
    /// The parameters of every `checkpoint.record` the driver sent.
    pub recorded: Vec<Value>,
    /// If set, `checkpoint.record` is refused with this category.
    pub refuse_checkpoints: Option<String>,
}

impl DirectDriver {
    /// Send one request and return the response frame.
    pub fn call(
        &mut self,
        method: &str,
        binding: Option<&Value>,
        params: Value,
    ) -> Result<Value, String> {
        self.next += 1;
        let id = format!("harness:{}", self.next);
        let mut frame = json!({ "protocol": 0, "kind": "request", "id": id, "method": method, "params": params });
        if let Some(binding) = binding {
            frame["binding"] = binding.clone();
        }
        let stdin = self.stdin.as_mut().ok_or("the driver's stdin is closed")?;
        writeln!(stdin, "{frame}")
            .and_then(|()| stdin.flush())
            .map_err(|error| error.to_string())?;
        loop {
            let mut line = String::new();
            let read = self
                .stdout
                .read_line(&mut line)
                .map_err(|error| error.to_string())?;
            if read == 0 {
                return Err(format!(
                    "the driver closed its stream before answering {method}"
                ));
            }
            let Ok(response) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if response["kind"] == "request" && response["method"] == "checkpoint.record" {
                // The harness is in the Host's seat: it answers the save.
                self.recorded.push(response["params"].clone());
                let mut answer = json!({
                    "protocol": 0, "kind": "response", "id": response["id"],
                    "binding": response["binding"],
                });
                match &self.refuse_checkpoints {
                    Some(category) => {
                        answer["error"] = json!({
                            "category": category, "admission": "rejected",
                            "detail": "refused by the harness in the Host's seat",
                        });
                    }
                    None => answer["result"] = json!({ "recorded": true }),
                }
                let stdin = self.stdin.as_mut().ok_or("the driver's stdin is closed")?;
                writeln!(stdin, "{answer}")
                    .and_then(|()| stdin.flush())
                    .map_err(|error| error.to_string())?;
                continue;
            }
            if response["kind"] == "response" && response["id"] == id.as_str() {
                let outcome = if response["error"].is_null() {
                    "ok".to_owned()
                } else {
                    response["error"]["category"].to_string()
                };
                append(
                    &self.log,
                    &format!("[{}] direct driver: {method} -> {outcome}", self.name),
                );
                return Ok(response);
            }
        }
    }

    /// Close the driver's input and wait for it to exit by itself.
    pub fn close(mut self) -> Result<i32, String> {
        self.stdin = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self.child.try_wait().map_err(|error| error.to_string())? {
                Some(status) => return Ok(status.code().unwrap_or(-1)),
                None if Instant::now() > deadline => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return Err("the driver did not exit when its input closed".to_owned());
                }
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }
}

impl Drop for DirectDriver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn wait_until(limit: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Every regular file under `dir`, recursively.
pub fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
        }
    }
    found.sort();
    found
}

/// The unix permission bits of a path.
pub fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.permissions().mode() & 0o777)
        .unwrap_or(0)
}
