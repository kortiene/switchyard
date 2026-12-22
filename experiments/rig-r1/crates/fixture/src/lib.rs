//! The controlled fixture write.
//!
//! The fixture is one append-only file. Each physical write is exactly one
//! line, written with a single `write(2)` on a descriptor opened `O_APPEND`
//! and then fsync'd. So the number of lines in the file IS the number of
//! physical writes: the write and its count are the same atomic append, and
//! there is no window in which a write happened but was not counted, or was
//! counted but did not happen.
//!
//! This crate deliberately does not deduplicate, does not read any ledger and
//! depends on no prototype crate. Calling [`append`] twice writes two lines.
//! That is what makes the count independent evidence: if the Host ever
//! applied an effect twice, the file would say so whatever the ledger claims.

pub mod provider;

use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use sha2::{Digest, Sha256};

/// What one physical write did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Appended {
    /// Bytes written, newline included.
    pub bytes: u64,
    /// `sha256:<hex>` of the line, newline excluded.
    pub line_digest: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `sha256:<hex>` of `bytes`.
pub fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", hex(&Sha256::digest(bytes)))
}

/// Append `line` to the fixture at `path` as one physical write and make it
/// durable. `line` must not contain a newline.
pub fn append(path: &Path, line: &str) -> std::io::Result<Appended> {
    if line.contains('\n') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a fixture line cannot contain a newline",
        ));
    }
    let existed = path.exists();
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)?;
    let mut buffer = Vec::with_capacity(line.len() + 1);
    buffer.extend_from_slice(line.as_bytes());
    buffer.push(b'\n');
    file.write_all(&buffer)?;
    file.sync_all()?;
    if !existed && let Some(dir) = path.parent() {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(Appended {
        bytes: buffer.len() as u64,
        line_digest: digest(line.as_bytes()),
    })
}

/// What the fixture file holds, read from the file alone.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Count {
    /// Whether the file exists.
    pub exists: bool,
    /// Complete lines: physical writes.
    pub lines: u64,
    /// Bytes after the last newline: a torn write, if any.
    pub trailing_bytes: u64,
    /// Lines that are not a JSON object.
    pub malformed: u64,
    /// Lines per value of the grouping key, in key order.
    pub by_key: Vec<(String, u64)>,
    /// `sha256:<hex>` of the whole file.
    pub file_digest: String,
    /// `sha256:<hex>` of each line, in file order.
    pub line_digests: Vec<String>,
}

/// Count the physical writes in the file at `path`, grouping them by the
/// string value of `key` in each line.
pub fn count(path: &Path, key: &str) -> std::io::Result<Count> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Count {
                file_digest: digest(b""),
                ..Count::default()
            });
        }
        Err(error) => return Err(error),
    };
    let mut count = Count {
        exists: true,
        file_digest: digest(&bytes),
        ..Count::default()
    };
    let mut by_key = std::collections::BTreeMap::<String, u64>::new();
    let mut rest = bytes.as_slice();
    while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
        let line = &rest[..end];
        rest = &rest[end + 1..];
        count.lines += 1;
        count.line_digests.push(digest(line));
        match serde_json::from_slice::<serde_json::Value>(line) {
            Ok(serde_json::Value::Object(map)) => {
                let group = map
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("<no key>");
                *by_key.entry(group.to_owned()).or_insert(0) += 1;
            }
            _ => count.malformed += 1,
        }
    }
    count.trailing_bytes = rest.len() as u64;
    count.by_key = by_key.into_iter().collect();
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_append_is_one_counted_line_and_nothing_is_deduplicated() {
        let dir = std::env::temp_dir().join(format!("rig-r1-fixture-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("target.log");
        let _ = std::fs::remove_file(&path);
        assert_eq!(count(&path, "operationId").unwrap().lines, 0);
        let line = r#"{"operationId":"op-1","content":"x"}"#;
        let first = append(&path, line).unwrap();
        let second = append(&path, line).unwrap();
        assert_eq!(first, second);
        append(&path, r#"{"operationId":"op-2"}"#).unwrap();
        let counted = count(&path, "operationId").unwrap();
        assert_eq!(counted.lines, 3);
        assert_eq!(
            counted.by_key,
            [("op-1".to_owned(), 2), ("op-2".to_owned(), 1)]
        );
        assert_eq!((counted.malformed, counted.trailing_bytes), (0, 0));
        assert!(append(&path, "a\nb").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
