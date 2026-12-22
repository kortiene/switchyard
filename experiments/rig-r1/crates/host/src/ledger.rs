//! The disposable durable ledger: an fsync'd, hash-chained, append-only
//! JSON Lines log, folded into [`State`] in memory.
//!
//! Why a log and not SQLite: the subject of this experiment is Rig's run
//! protocol, and every crash case is stated as "this transition was durable,
//! that one was not". Here each durable transition is exactly one appended
//! and fsync'd record, in order, so a named crash point maps to "record N is
//! present, record N+1 is not" and the ledger dump is itself the evidence.
//! It also keeps a C toolchain and SQLite out of an experiment whose
//! dependency inventory is a deliverable. The price: no multi-record
//! transaction (every transition is designed to be one record), and this is
//! not Switchyard's SQLite ledger. A real adapter uses the S1 ledger tables.
//!
//! Durability is tested against `SIGKILL` only. Power loss, torn sectors and
//! disk exhaustion are not tested.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use rig_r1_common::canon::bytes_hash;
use rig_r1_common::fsio;
use serde_json::{Value, json};

use crate::state::State;

/// The schema of the ledger file.
pub const SCHEMA: &str = "rig-r1.ledger.v1";

const GENESIS: &str = "genesis";

/// Why the ledger could not be used.
#[derive(Debug)]
pub enum LedgerError {
    Io(std::io::Error),
    /// Another process holds the owner lock.
    Locked,
    /// A complete record does not parse or breaks the hash chain.
    Corrupt(String),
    Missing,
    Exists,
}

impl std::fmt::Display for LedgerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "ledger io: {error}"),
            Self::Locked => write!(f, "ledger is owned by another host process"),
            Self::Corrupt(detail) => write!(f, "ledger is corrupt: {detail}"),
            Self::Missing => write!(f, "no ledger here; run `rig-host init` first"),
            Self::Exists => write!(f, "a ledger already exists here"),
        }
    }
}

impl std::error::Error for LedgerError {}

impl From<std::io::Error> for LedgerError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// What reading the log found.
#[derive(Debug, Default)]
pub struct Replay {
    pub state: State,
    pub seq: u64,
    pub head: String,
    /// Byte length of the complete records.
    pub good_bytes: u64,
    /// Bytes after the last newline: an append that `SIGKILL` cut short.
    pub torn_tail_bytes: u64,
}

fn log_path(dir: &Path) -> PathBuf {
    dir.join("ledger.jsonl")
}

/// Fold the log at `dir` without taking the owner lock. A torn tail is
/// reported, not repaired.
pub fn replay(dir: &Path) -> Result<Replay, LedgerError> {
    let bytes = match std::fs::read(log_path(dir)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(LedgerError::Missing);
        }
        Err(error) => return Err(error.into()),
    };
    let mut replay = Replay {
        head: GENESIS.to_owned(),
        ..Replay::default()
    };
    let mut rest = bytes.as_slice();
    while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
        let line = &rest[..end];
        rest = &rest[end + 1..];
        let record: Value = serde_json::from_slice(line).map_err(|error| {
            LedgerError::Corrupt(format!("record {} does not parse: {error}", replay.seq + 1))
        })?;
        let seq = record["seq"].as_u64().unwrap_or_default();
        if seq != replay.seq + 1 {
            return Err(LedgerError::Corrupt(format!(
                "record {seq} follows record {}",
                replay.seq
            )));
        }
        if record["prev"].as_str() != Some(replay.head.as_str()) {
            return Err(LedgerError::Corrupt(format!(
                "record {seq} does not chain to its predecessor"
            )));
        }
        replay.state.apply(
            seq,
            record["type"].as_str().unwrap_or_default(),
            &record["body"],
        );
        replay.seq = seq;
        replay.head = bytes_hash(line);
        replay.good_bytes += line.len() as u64 + 1;
    }
    replay.torn_tail_bytes = rest.len() as u64;
    Ok(replay)
}

/// The open ledger of the one host process that owns it.
pub struct Ledger {
    file: File,
    _lock: File,
    seq: u64,
    head: String,
    pub state: State,
    /// Bytes of a torn last record that opening dropped.
    pub repaired_torn_bytes: u64,
}

impl Ledger {
    /// Create the ledger directory and an empty log.
    pub fn create(dir: &Path) -> Result<Self, LedgerError> {
        fsio::create_private_dir(dir)?;
        if log_path(dir).exists() {
            return Err(LedgerError::Exists);
        }
        fsio::open_append(&log_path(dir))?;
        let mut ledger = Self::open(dir)?;
        ledger.append("ledger_created", json!({ "schema": SCHEMA }))?;
        Ok(ledger)
    }

    /// Take the owner lock and fold the log. A torn last record (an append
    /// that `SIGKILL` cut before its newline) is dropped: it was never
    /// durable as a record, and nothing acted on it.
    pub fn open(dir: &Path) -> Result<Self, LedgerError> {
        if !log_path(dir).exists() {
            return Err(LedgerError::Missing);
        }
        let lock = fsio::open_append(&dir.join("ledger.lock"))?;
        if lock.try_lock().is_err() {
            return Err(LedgerError::Locked);
        }
        let replayed = replay(dir)?;
        let file = fsio::open_append(&log_path(dir))?;
        if replayed.torn_tail_bytes > 0 {
            file.set_len(replayed.good_bytes)?;
            file.sync_all()?;
        }
        Ok(Self {
            file,
            _lock: lock,
            seq: replayed.seq,
            head: replayed.head,
            state: replayed.state,
            repaired_torn_bytes: replayed.torn_tail_bytes,
        })
    }

    /// The sequence number of the last durable record.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// The hash of the last durable record.
    pub fn head(&self) -> &str {
        &self.head
    }

    /// Append one record and make it durable before returning, then fold it
    /// into the state. A transition is durable exactly when this returns.
    pub fn append(&mut self, kind: &str, body: Value) -> Result<u64, LedgerError> {
        let seq = self.seq + 1;
        let record = json!({ "seq": seq, "prev": self.head, "type": kind, "body": body });
        let line = serde_json::to_string(&record)
            .map_err(|error| LedgerError::Corrupt(error.to_string()))?;
        let mut buffer = Vec::with_capacity(line.len() + 1);
        buffer.extend_from_slice(line.as_bytes());
        buffer.push(b'\n');
        self.file.write_all(&buffer)?;
        self.file.sync_data()?;
        self.state.apply(seq, kind, &record["body"]);
        self.seq = seq;
        self.head = bytes_hash(line.as_bytes());
        Ok(seq)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rig-r1-ledger-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn records_chain_survive_reopen_and_one_owner_holds_the_lock() {
        let dir = scratch("chain");
        let mut ledger = Ledger::create(&dir).unwrap();
        ledger
            .append("generation_started", json!({ "generation": 1 }))
            .unwrap();
        assert_eq!(ledger.seq(), 2);
        assert!(matches!(Ledger::open(&dir), Err(LedgerError::Locked)));
        assert!(matches!(Ledger::create(&dir), Err(LedgerError::Exists)));
        let head = ledger.head().to_owned();
        drop(ledger);
        let reopened = Ledger::open(&dir).unwrap();
        assert_eq!((reopened.seq(), reopened.head()), (2, head.as_str()));
        assert_eq!(reopened.state.generation, 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_torn_tail_is_dropped_and_a_broken_chain_is_refused() {
        let dir = scratch("torn");
        let mut ledger = Ledger::create(&dir).unwrap();
        ledger
            .append("generation_started", json!({ "generation": 1 }))
            .unwrap();
        drop(ledger);
        let path = log_path(&dir);
        let intact = std::fs::read(&path).unwrap();
        // An append cut short before its newline.
        let mut torn = intact.clone();
        torn.extend_from_slice(b"{\"seq\":3,\"prev\":\"sha");
        std::fs::write(&path, &torn).unwrap();
        assert_eq!(replay(&dir).unwrap().torn_tail_bytes, 20);
        let reopened = Ledger::open(&dir).unwrap();
        assert_eq!((reopened.seq(), reopened.repaired_torn_bytes), (2, 20));
        drop(reopened);
        assert_eq!(std::fs::read(&path).unwrap(), intact);
        // A complete record that does not chain is corruption, not a tail.
        let mut broken = intact.clone();
        broken
            .extend_from_slice(b"{\"seq\":3,\"prev\":\"sha256:00\",\"type\":\"x\",\"body\":{}}\n");
        std::fs::write(&path, &broken).unwrap();
        assert!(matches!(Ledger::open(&dir), Err(LedgerError::Corrupt(_))));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
