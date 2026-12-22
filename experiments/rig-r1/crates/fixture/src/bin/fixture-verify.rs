//! The independent verifier: counts physical writes in an append-only file
//! by reading that file and nothing else. It links no ledger code and takes
//! no ledger path.
//!
//! ```text
//! fixture-verify <file> [--key operationId] [--expect-lines N] [--allow-duplicates]
//! ```
//!
//! Prints one JSON object. Exits 0 when the file is well formed, no key
//! value occurs on more than one line, and (when `--expect-lines` is given)
//! it holds exactly N lines; 1 otherwise. A key written twice is a
//! duplicated effect: the verifier itself fails on it. `--allow-duplicates`
//! is for a file where a repeated key is not an error, such as the provider
//! stub's request log, where one request id sent twice is what is counted.

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut file = None;
    let mut key = "operationId".to_owned();
    let mut expect = None;
    let mut allow_duplicates = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--allow-duplicates" => allow_duplicates = true,
            "--key" => key = args.next().unwrap_or_default(),
            "--expect-lines" => expect = args.next().and_then(|n| n.parse::<u64>().ok()),
            _ => file = Some(PathBuf::from(arg)),
        }
    }
    let Some(file) = file else {
        eprintln!(
            "usage: fixture-verify <file> [--key NAME] [--expect-lines N] [--allow-duplicates]"
        );
        return ExitCode::from(2);
    };
    let count = match rig_r1_fixture::count(&file, &key) {
        Ok(count) => count,
        Err(error) => {
            eprintln!("fixture-verify: {}: {error}", file.display());
            return ExitCode::from(2);
        }
    };
    let by_key: serde_json::Map<String, serde_json::Value> = count
        .by_key
        .iter()
        .map(|(group, lines)| (group.clone(), serde_json::json!(lines)))
        .collect();
    let well_formed = count.malformed == 0 && count.trailing_bytes == 0;
    let matches = expect.is_none_or(|expect| expect == count.lines);
    let duplicated: Vec<&String> = count
        .by_key
        .iter()
        .filter(|(_, lines)| *lines > 1)
        .map(|(group, _)| group)
        .collect();
    let unique = duplicated.is_empty() || allow_duplicates;
    let report = serde_json::json!({
        "verifier": "fixture-verify (reads the file only)",
        "exists": count.exists,
        "physicalWrites": count.lines,
        "trailingBytes": count.trailing_bytes,
        "malformedLines": count.malformed,
        "groupKey": key,
        "writesByKey": by_key,
        "lineDigests": count.line_digests,
        "fileDigest": count.file_digest,
        "expectedLines": expect,
        "duplicatedKeys": duplicated,
        "duplicatesAllowed": allow_duplicates,
        "ok": well_formed && matches && unique,
    });
    println!("{report}");
    if well_formed && matches && unique {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
