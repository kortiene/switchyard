//! The independent verifier: counts physical writes in an append-only file
//! by reading that file and nothing else. It links no ledger code and takes
//! no ledger path.
//!
//! ```text
//! fixture-verify <file> [--key operationId] [--expect-lines N]
//! ```
//!
//! Prints one JSON object. Exits 0 when the file is well formed (and holds
//! exactly N lines when `--expect-lines` is given), 1 otherwise.

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut file = None;
    let mut key = "operationId".to_owned();
    let mut expect = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--key" => key = args.next().unwrap_or_default(),
            "--expect-lines" => expect = args.next().and_then(|n| n.parse::<u64>().ok()),
            _ => file = Some(PathBuf::from(arg)),
        }
    }
    let Some(file) = file else {
        eprintln!("usage: fixture-verify <file> [--key NAME] [--expect-lines N]");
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
        "ok": well_formed && matches,
    });
    println!("{report}");
    if well_formed && matches {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
