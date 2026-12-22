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
        &a.records("command_acked")
            .first()
            .cloned()
            .unwrap_or(Value::Null)["via"],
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
        &b.records("command_acked")
            .first()
            .cloned()
            .unwrap_or(Value::Null)["via"],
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
                .map(|(key, task)| json!([key, task["providerCallId"], task["toolTaskId"]]))
                .collect::<Vec<_>>()
        })),
    );
    r.eq(
        "a: both planned calls carry the provider's call id as it was given (for reading only)",
        json!([
            tasks["1:0"]["providerCallId"],
            tasks["1:1"]["providerCallId"]
        ]),
        json!(["same-id", "same-id"]),
    );
    // Observed, not assumed: Rig 0.47.2 keeps the provider's id on the first
    // call and replaces the repeated one with an id it mints itself. The
    // driver writes Rig's id to its diagnostics and uses it for nothing.
    let rig_ids = |case: &Case| -> Vec<String> {
        case.driver_diag("tool_call_bound")
            .iter()
            .map(|bound| bound["rigCallId"].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    let bound = rig_ids(&a);
    r.eq(
        "a: Rig yields the first call under the provider's call id",
        bound.first().cloned().unwrap_or_default(),
        "same-id",
    );
    let minted = bound.get(1).cloned().unwrap_or_default();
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
    let derived = |slot: u64| rig_r1_common::ids::tool_task_id("s-1", "a-1:c-submit-1", 1, slot);
    r.eq(
        "a: the two identities are the ones derived from session, request, turn and slot alone",
        json!([
            listed.first().map(|e| e["toolTaskId"].clone()),
            listed.get(1).map(|e| e["toolTaskId"].clone())
        ]),
        json!([derived(0), derived(1)]),
    );
    r.eq(
        "a: the id Rig minted is in neither identity nor in the driver's envelope",
        a.checkpoint()
            .ok_or("no checkpoint")?
            .header
            .to_string()
            .contains(&minted),
        false,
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
    let requested: Vec<Value> = [1u64, 2]
        .iter()
        .flat_map(|generation| b.frames(*generation, "in"))
        .filter(|frame| frame["method"] == "execution.request")
        .map(|frame| frame["params"]["toolTaskId"].clone())
        .collect();
    r.check(
        "b: the first call was asked under the same identity before and after the restart",
        requested.len() == 3 && requested[0] == requested[1],
        json!({ "requested": requested }),
    );
    r.eq(
        "b: the identities are the derived ones",
        json!(requested),
        json!([derived(0), derived(0), derived(1)]),
    );

    // The minted id exists only in Rig's state. If the driver dies holding a
    // model response it has not stored, the re-issued turn mints another.
    // In revision 1 that id was part of the identity, so the identity was
    // only as stable as the checkpoint that held it. It no longer is.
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
    let minted_again = rig_ids(&c).get(1).cloned().unwrap_or_default();
    r.check(
        "c: Rig minted a different id for the same call in this state directory (the id is random)",
        minted_again.len() == 36 && minted_again != minted,
        json!({ "caseA": minted.len(), "caseC": minted_again.len(), "equal": minted_again == minted }),
    );
    r.eq(
        "c: the identities are the same as in case a all the same",
        json!(
            effects(&c.status()?)
                .iter()
                .map(|e| e["toolTaskId"].clone())
                .collect::<Vec<_>>()
        ),
        json!([derived(0), derived(1)]),
    );
    check_writes(r, "c after restart", &c, 2)?;
    r.limit("Rig's minted call id is random and lives only in Rig's run state. Revision 2 keeps it out of every identity: the tool-task id is derived from session, request, turn and slot.");
    r.limit("The turn is Rig's public count of model calls. The slot is the call's index among the tool calls of the model response as the driver's transport received it from the Host. Rig 0.47.2 has no public accessor for a pending call's index, so the driver matches the calls Rig yields to slots by order, tool and arguments; it reads no non-public field. Two calls of one turn with the same tool and the same arguments are told apart by order alone.");
    r.limit("This experiment is about two tool calls in one turn. It does not cover contract row D2 (two effects inside one tool task).");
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
