//! Deterministic fault points.
//!
//! A harness arms named points through an environment variable. A point is
//! a place in the real code path of a real process; when an armed point is
//! reached the process first leaves a durable marker (so the harness can
//! prove the point was reached) and then, for the `kill` action, delivers
//! `SIGKILL` to itself. `SIGKILL` cannot be caught: no destructor, buffered
//! write or exit handler runs.
//!
//! All of it is behind the Cargo feature `fault-injection`, which the
//! default build does not enable. In a default build [`Faults`] is an empty
//! type: no environment variable is read, no point can be armed, no marker
//! is written and the kill path is not compiled. The experiments build a
//! second set of binaries with the feature on and say so.
//!
//! Spec grammar (fault build only): `name[=value][,name[=value]]...`. A
//! value of `kill` or `kill@N` (the Nth time the point is reached,
//! one-based) kills the process. Any other value is a flag or parameter the
//! code at that point reads itself.

/// Whether this build can be armed at all.
pub const ENABLED: bool = cfg!(feature = "fault-injection");

#[cfg(feature = "fault-injection")]
pub use armed::Faults;
#[cfg(not(feature = "fault-injection"))]
pub use inert::Faults;

/// The default build: nothing can be armed.
#[cfg(not(feature = "fault-injection"))]
mod inert {
    /// The fault points of a build that has none.
    #[derive(Debug, Default)]
    pub struct Faults;

    impl Faults {
        pub fn host() -> Self {
            Self
        }

        pub fn driver() -> Self {
            Self
        }

        /// A default Host hands the driver an empty environment.
        pub fn driver_environment() -> Vec<(String, std::ffi::OsString)> {
            Vec::new()
        }

        pub fn value(&self, _name: &str) -> Option<&str> {
            None
        }

        pub fn is_set(&self, _name: &str) -> bool {
            false
        }

        pub fn hit(&self, _name: &str) {}

        pub fn fires(&self, _name: &str) -> bool {
            false
        }

        pub fn gate(
            &self,
            _name: &str,
            _limit: std::time::Duration,
            _cancelled: &dyn Fn() -> bool,
        ) -> bool {
            true
        }
    }
}

/// The fault build. Also compiled for this crate's own unit test.
#[cfg(any(test, feature = "fault-injection"))]
#[cfg_attr(not(feature = "fault-injection"), allow(dead_code))]
mod armed {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::Mutex;

    use crate::fsio;

    /// The variable that arms the Host stand-in's points.
    pub const HOST_ENV: &str = "RIG_R1_HOST_FAULT";
    /// The variable that arms the driver's points.
    pub const DRIVER_ENV: &str = "RIG_R1_DRIVER_FAULT";
    /// Where markers and gates live. Without it no marker is written.
    pub const DIR_ENV: &str = "RIG_R1_FAULT_DIR";

    /// The armed points of one process.
    #[derive(Debug, Default)]
    pub struct Faults {
        points: BTreeMap<String, String>,
        dir: Option<PathBuf>,
        hits: Mutex<BTreeMap<String, u32>>,
    }

    impl Faults {
        fn from_env(var: &str) -> Self {
            let spec = std::env::var(var).unwrap_or_default();
            let dir = std::env::var_os(DIR_ENV).map(PathBuf::from);
            Self::parse(&spec, dir)
        }

        /// The points armed for the Host stand-in by its environment.
        pub fn host() -> Self {
            Self::from_env(HOST_ENV)
        }

        /// The points armed for the driver by its environment.
        pub fn driver() -> Self {
            Self::from_env(DRIVER_ENV)
        }

        /// The variables a fault build of the Host hands on to the driver it
        /// starts: the driver's own points and the marker directory. Nothing
        /// else of the Host's environment reaches the driver.
        pub fn driver_environment() -> Vec<(String, std::ffi::OsString)> {
            [DRIVER_ENV, DIR_ENV]
                .into_iter()
                .filter_map(|name| Some((name.to_owned(), std::env::var_os(name)?)))
                .collect()
        }

        /// The points `spec` arms, with markers under `dir`.
        pub fn parse(spec: &str, dir: Option<PathBuf>) -> Self {
            let points = spec
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(|entry| match entry.split_once('=') {
                    Some((name, value)) => (name.trim().to_owned(), value.trim().to_owned()),
                    None => (entry.to_owned(), "on".to_owned()),
                })
                .collect();
            Self {
                points,
                dir,
                hits: Mutex::new(BTreeMap::new()),
            }
        }

        /// The value `name` is armed with, if it is armed.
        pub fn value(&self, name: &str) -> Option<&str> {
            self.points.get(name).map(String::as_str)
        }

        /// Whether `name` is armed at all.
        pub fn is_set(&self, name: &str) -> bool {
            self.points.contains_key(name)
        }

        fn count(&self, name: &str) -> u32 {
            let mut hits = self
                .hits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let count = hits.entry(name.to_owned()).or_insert(0);
            *count += 1;
            *count
        }

        /// Leave a durable marker that `name` was reached by this process.
        pub fn mark(&self, name: &str, detail: &str) {
            let Some(dir) = &self.dir else { return };
            let path = dir.join(format!("{name}.hit"));
            let body = format!("pid={} {detail}\n", std::process::id());
            // A marker that cannot be written must not change behavior.
            let _ = fsio::write_atomic(&path, body.as_bytes());
        }

        /// Reach the point `name`. If it is armed with `kill` (or `kill@N` and
        /// this is the Nth time), mark it and deliver `SIGKILL` to this process.
        pub fn hit(&self, name: &str) {
            let Some(value) = self.value(name) else {
                return;
            };
            let nth = match value.strip_prefix("kill") {
                Some("") => 1,
                Some(rest) => match rest.strip_prefix('@').and_then(|n| n.parse::<u32>().ok()) {
                    Some(n) => n,
                    None => return,
                },
                None => return,
            };
            if self.count(name) != nth {
                return;
            }
            self.mark(name, "action=kill");
            kill_self();
        }

        /// Whether the point `name` fires now: it is armed with a value that is
        /// not a `kill`, and (for `value@N`) this is the Nth time it is reached.
        /// A point that fires leaves its marker. The caller performs the action.
        pub fn fires(&self, name: &str) -> bool {
            let Some(value) = self.value(name) else {
                return false;
            };
            if value.starts_with("kill") {
                return false;
            }
            let nth = value
                .rsplit_once('@')
                .and_then(|(_, n)| n.parse::<u32>().ok());
            let count = self.count(name);
            if nth.is_some_and(|nth| nth != count) {
                return false;
            }
            if nth.is_none() && count != 1 {
                return false;
            }
            self.mark(name, &format!("action={value}"));
            true
        }

        /// Wait at the gate `name` until the harness releases it, if the gate is
        /// armed. The gate marks itself, then waits for `<name>.release` to
        /// appear, checking `cancelled` meanwhile. Returns `false` if it stopped
        /// waiting because `cancelled` said so. A gate that is never released
        /// gives up after `limit` and returns `true`.
        pub fn gate(
            &self,
            name: &str,
            limit: std::time::Duration,
            cancelled: &dyn Fn() -> bool,
        ) -> bool {
            if self.value(name) != Some("gate") {
                return true;
            }
            let Some(dir) = &self.dir else { return true };
            self.mark(name, "action=gate");
            let release = dir.join(format!("{name}.release"));
            let started = std::time::Instant::now();
            while started.elapsed() < limit {
                if cancelled() {
                    return false;
                }
                if release.exists() {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            true
        }
    }

    /// Deliver `SIGKILL` to this process and never return.
    pub fn kill_self() -> ! {
        let _ =
            rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::KILL);
        // SIGKILL is not deliverable to a process that outlives it; this loop
        // only covers the instant before the kernel acts.
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn specs_parse_into_points_values_and_flags() {
            let faults = Faults::parse("a.b=kill, c.d=kill@2 ,flag,e=gate,p=/tmp/x@1", None);
            assert_eq!(faults.value("a.b"), Some("kill"));
            assert_eq!(faults.value("c.d"), Some("kill@2"));
            assert_eq!(faults.value("flag"), Some("on"));
            assert!(faults.is_set("e") && !faults.is_set("missing"));
            // A flag fires once; a kill point never "fires".
            assert!(faults.fires("flag"));
            assert!(!faults.fires("flag"));
            assert!(!faults.fires("a.b"));
            assert!(!faults.fires("missing"));
            // `value@N` fires only the Nth time.
            let nth = Faults::parse("x=go@2", None);
            assert!(!nth.fires("x"));
            assert!(nth.fires("x"));
            assert!(!nth.fires("x"));
            // An unarmed point and an unarmed gate do nothing.
            faults.hit("missing");
            assert!(faults.gate("missing", std::time::Duration::from_millis(1), &|| false));
        }
    }
}
