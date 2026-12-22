//! Extras beyond the fifteen: cheap cases that map to rows of the adapter
//! contract's conformance matrix.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Value, json};

use super::{check_exit, check_writes, effects, mission, one_write, provider_counts, text};
use crate::kit::{Bins, Case, Report};

pub fn x16(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let submits = |case: &Case, generation: u64| {
        case.frames(generation, "out")
            .iter()
            .filter(|frame| frame["kind"] == "request" && frame["method"] == "runtime.submit")
            .count()
    };
    // (a) Lost before the admission was durable.
    let a = Case::new(r, bins, "killed-before-admit")?;
    a.init(&one_write())?;
    let run = a.run("", "driver.submit.before_admit=kill")?;
    check_exit(r, "a run 1", &run, 12, "driver lost");
    r.eq(
        "a: the driver has no submission",
        a.checkpoint().ok_or("no checkpoint")?.header["submission"].is_null(),
        true,
    );
    r.eq(
        "a: the Host's command is still pending",
        &a.status()?["commands"][0]["state"],
        "pending",
    );
    let run = a.run("", "")?;
    check_exit(r, "a run 2", &run, 0, "completed");
    r.eq(
        "a: inspect found nothing, so the command was sent again with its original identity",
        submits(&a, 2),
        1usize,
    );
    r.eq(
        "a: acknowledged by",
        &a.records("command_acked")[0]["via"],
        "submit",
    );
    check_writes(r, "a", &a, 1)?;

    // (b) Admitted durably; the acknowledgment was lost.
    let b = Case::new(r, bins, "killed-after-admit")?;
    b.init(&one_write())?;
    let run = b.run("", "driver.submit.after_admit=kill")?;
    check_exit(r, "b run 1", &run, 12, "driver lost");
    r.eq(
        "b: the driver holds the admitted submission",
        b.checkpoint().ok_or("no checkpoint")?.header["submission"].is_object(),
        true,
    );
    r.eq(
        "b: the Host's command is still pending (admission uncertain)",
        &b.status()?["commands"][0]["state"],
        "pending",
    );
    let run = b.run("", "")?;
    check_exit(r, "b run 2", &run, 0, "completed");
    r.eq(
        "b: inspect found it, so it was not sent again",
        submits(&b, 2),
        0usize,
    );
    r.eq(
        "b: acknowledged by",
        &b.records("command_acked")[0]["via"],
        "inspect",
    );
    r.eq(
        "b: one run: each turn reached the provider stub once",
        provider_counts(&b)?.1,
        vec![1u64, 1],
    );
    check_writes(r, "b", &b, 1)?;
    Ok(())
}

pub fn x17(r: &mut Report, bins: &Bins) -> Result<(), String> {
    let twins = || {
        mission(vec![
            json!({ "toolCalls": [
                { "callId": "same-id", "name": "fixture_append", "arguments": { "line": "first of two" } },
                { "callId": "same-id", "name": "fixture_append", "arguments": { "line": "second of two" } },
            ] }),
            text("done: two lines appended"),
        ])
    };
    let a = Case::new(r, bins, "same-call-id-twice")?;
    a.init(&twins())?;
    let run = a.run("", "")?;
    check_exit(r, "a", &run, 0, "completed");
    let status = a.status()?;
    let listed = effects(&status);
    r.eq("a: two effects", listed.len(), 2usize);
    r.check(
        "a: with two different operation ids",
        listed.len() == 2 && listed[0]["operationId"] != listed[1]["operationId"],
        json!([
            listed.first().map(|e| e["operationId"].clone()),
            listed.get(1).map(|e| e["operationId"].clone())
        ]),
    );
    let tasks = a.checkpoint().ok_or("no checkpoint")?.header["toolTasks"].clone();
    r.observe(
        "a_tool_tasks",
        json!(tasks.as_object().map(|map| {
            map.iter()
                .map(|(key, task)| json!([key, task["callId"], task["toolTaskId"]]))
                .collect::<Vec<_>>()
        })),
    );
    // Observed, not assumed: Rig 0.47.2 keeps the provider's id on the first
    // call and replaces the repeated one with an id it mints itself.
    r.eq(
        "a: the first call keeps the provider's call id",
        &tasks["1:0"]["callId"],
        "same-id",
    );
    let minted = tasks["1:1"]["callId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    r.check(
        "a: Rig replaced the repeated call id with one it minted (a UUID)",
        minted != "same-id" && minted.len() == 36 && minted.matches('-').count() == 4,
        minted.len(),
    );
    r.eq(
        "a: Rig stored the second call's id as `local`, not `provider`",
        a.checkpoint()
            .ok_or("no checkpoint")?
            .run_line
            .contains(&format!("{{\"local\":\"{minted}\"}}")),
        true,
    );
    check_writes(r, "a", &a, 2)?;

    let b = Case::new(r, bins, "same-call-id-crash-mid-batch")?;
    b.init(&twins())?;
    let run = b.run("host.effect.after_receipt_commit.kill_driver", "")?;
    check_exit(r, "b run 1", &run, 12, "driver lost");
    check_writes(r, "b after the crash (first of the batch only)", &b, 1)?;
    let run = b.run("", "")?;
    check_exit(r, "b run 2", &run, 0, "completed");
    check_writes(r, "b after restart", &b, 2)?;
    r.eq(
        "b: the first was replayed, the second applied fresh",
        &b.status()?["effects"]["replays"],
        1,
    );
    let persisted =
        b.checkpoint().ok_or("no checkpoint")?.header["toolTasks"]["1:1"]["callId"].clone();
    let requested: Vec<Value> = [1u64, 2]
        .iter()
        .flat_map(|generation| b.frames(*generation, "in"))
        .filter(|frame| frame["method"] == "execution.request")
        .map(|frame| frame["params"]["toolTaskId"].clone())
        .collect();
    r.check("b: the identity built on the minted id was the same after the restart (it was in the checkpoint)", requested.len() == 3 && requested[0] == requested[1], json!({ "requested": requested, "mintedCallId": persisted }));

    // The minted id exists only in Rig's state. If the driver dies holding a
    // model response it has not stored, the re-issued turn mints another.
    let c = Case::new(r, bins, "same-call-id-response-not-stored")?;
    c.init(&twins())?;
    let run = c.run("", "driver.model.after_response=kill")?;
    check_exit(r, "c run 1", &run, 12, "driver lost");
    r.eq(
        "c: nothing was dispatched before the kill",
        c.records("effect_mapped").len(),
        0usize,
    );
    let run = c.run("", "")?;
    check_exit(r, "c run 2", &run, 0, "completed");
    r.eq(
        "c: the turn was answered from the Host's record, not sent again",
        provider_counts(&c)?.1,
        vec![1u64, 1],
    );
    check_writes(r, "c after restart", &c, 2)?;
    r.limit("Rig's minted call id is random and lives only in Rig's run state. An identity that includes it is stable only once the checkpoint holding it is on disk; this driver stores that checkpoint before it dispatches anything, which is why case c is safe. A driver that dispatched first would give the same call two identities.");
    r.limit("The tool-task identity uses the call's turn and slot, which Rig 0.47.2 exposes only in the serialized form of a pending call, not through a public accessor.");
    Ok(())
}

/// `name -> (version, dependency names)` from a Cargo.lock.
fn lockfile(path: &Path) -> Result<BTreeMap<String, (String, Vec<String>)>, String> {
    let text =
        std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut packages = BTreeMap::new();
    for block in text.split("[[package]]").skip(1) {
        let field = |key: &str| {
            block.lines().find_map(|line| {
                line.strip_prefix(&format!("{key} = \""))
                    .map(|rest| rest.trim_end_matches('"').to_owned())
            })
        };
        let dependencies = block
            .split_once("dependencies = [")
            .map(|(_, rest)| rest.split(']').next().unwrap_or_default())
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                line.trim()
                    .trim_matches(|c| c == '"' || c == ',')
                    .split(' ')
                    .next()
                    .map(str::to_owned)
            })
            .filter(|name| !name.is_empty())
            .collect();
        if let (Some(name), Some(version)) = (field("name"), field("version")) {
            packages.insert(name, (version, dependencies));
        }
    }
    Ok(packages)
}

fn closure(packages: &BTreeMap<String, (String, Vec<String>)>, root: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut todo = vec![root.to_owned()];
    while let Some(name) = todo.pop() {
        if seen.insert(name.clone()) {
            todo.extend(
                packages
                    .get(&name)
                    .map(|(_, deps)| deps.clone())
                    .unwrap_or_default(),
            );
        }
    }
    seen
}

pub fn x18(r: &mut Report, _bins: &Bins) -> Result<(), String> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let packages = lockfile(&workspace.join("Cargo.lock"))?;
    let version = |name: &str| {
        packages
            .get(name)
            .map_or(Value::Null, |(version, _)| json!(version))
    };
    r.eq(
        "Cargo.lock resolves rig-agent to",
        version("rig-agent"),
        "0.47.2",
    );
    r.eq(
        "Cargo.lock resolves rig-core to",
        version("rig-core"),
        "0.47.2",
    );
    let manifest =
        std::fs::read_to_string(workspace.join("Cargo.toml")).map_err(|error| error.to_string())?;
    r.eq(
        "Cargo.toml pins rig-agent exactly with default features off",
        manifest.contains("rig-agent = { version = \"=0.47.2\", default-features = false }"),
        true,
    );
    r.eq("Cargo.toml pins rig-core exactly with default features off", manifest.contains("rig-core = { version = \"=0.47.2\", default-features = false, features = [\"test-utils\"] }"), true);
    let rig = |set: &BTreeSet<String>| {
        set.iter()
            .filter(|name| name.starts_with("rig-") && !name.starts_with("rig-r1-"))
            .cloned()
            .collect::<Vec<_>>()
    };
    let host = closure(&packages, "rig-r1-host");
    let harness = closure(&packages, "rig-r1-harness");
    let driver = closure(&packages, "rig-r1-driver");
    r.eq(
        "Rig crates in the Host stand-in's dependency closure",
        rig(&host),
        Vec::<String>::new(),
    );
    r.eq(
        "Rig crates in the harness's dependency closure",
        rig(&harness),
        Vec::<String>::new(),
    );
    r.observe("rigCratesLinkedByTheDriver", rig(&driver));
    // The closures are by package name over every platform in the lockfile;
    // a name locked at two versions counts once.
    let entries = std::fs::read_to_string(workspace.join("Cargo.lock"))
        .map_err(|error| error.to_string())?
        .lines()
        .filter(|line| *line == "[[package]]")
        .count();
    r.observe("crateCounts", json!({ "lockfileEntries": entries, "lockfilePackageNames": packages.len(), "hostClosureNames": host.len(), "driverClosureNames": driver.len(), "harnessClosureNames": harness.len() }));
    let present = |names: &[&str]| {
        names
            .iter()
            .filter(|name| packages.contains_key(**name))
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>()
    };
    r.eq(
        "async runtimes, HTTP clients and TLS stacks in the lockfile",
        present(&[
            "tokio",
            "async-std",
            "smol",
            "reqwest",
            "hyper",
            "rustls",
            "native-tls",
            "openssl",
            "ureq",
            "tungstenite",
        ]),
        Vec::<String>::new(),
    );
    r.limit("This reads Cargo.lock by name. The dependency inventory (cargo tree, features) is in DEPENDENCIES.md.");
    r.simulated.clear();
    Ok(())
}
