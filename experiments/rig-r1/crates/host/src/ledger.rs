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
//! # What the tail check covers
//!
//! Every record carries its own digest and the digest of its predecessor.
//! A separate head record (`head.json`: sequence and digest of the last
//! record) is replaced atomically and fsync'd after every append, before
//! `append` returns. Whatever the Host does on the strength of a record, it
//! does after the head names that record. On open:
//!
//! * the log ends exactly at the head: clean;
//! * the log is one valid record past the head: the Host died between the
//!   append and the head update, before anyone acted on the record. The
//!   record is kept and the head advanced;
//! * the log ends before the head, or its last complete record does not
//!   verify, or the head record is gone or cannot be read, or the head
//!   names a record that is neither the last one nor the one before it: the
//!   end of the log cannot be vouched for. Unreadable bytes of the log are
//!   moved to a quarantine file, a `ledger_tail_lost` record is appended,
//!   and the Host blocks the mission (see `Host::recover`);
//! * bytes after the last newline with the head in agreement: an append that
//!   `SIGKILL` cut short. They are dropped and a `ledger_torn_tail` record
//!   says so;
//! * anything else (a damaged record that is not the last, an unknown record
//!   type) is corruption: the Host refuses to run.
//!
//! # What it does not cover
//!
//! The check compares the log with the head record, so it sees a loss only
//! while the head record still names what was lost. If the last record and
//! the head update that named it are lost together, the log ends exactly
//! where the older head says it does: that is a clean ledger, the loss is
//! not seen, and an effect whose `effect_applying` record went that way is
//! `mapped` again and is applied a second time. The same holds for a
//! rollback of the whole directory to an older consistent copy. Both are
//! measured (experiment k35) and neither is detected. A ledger that must
//! not repeat a write after such a loss needs durability this stand-in
//! does not have and did not test; that requirement is on Switchyard's own
//! ledger.
//!
//! Nor is the check authentication: a writer who rewrites the log, its
//! digests and the head record together is not detected. Durability is
//! tested against `SIGKILL` only; power loss, torn sectors and disk
//! exhaustion are not tested.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use rig_r1_common::canon::bytes_hash;
use rig_r1_common::fsio;
use serde_json::{Value, json};

use crate::state::State;

/// The schema of the ledger file.
pub const SCHEMA: &str = "rig-r1.ledger.v2";
/// The schema of the head record.
pub const HEAD_SCHEMA: &str = "rig-r1.ledger-head.v1";

const GENESIS: &str = "genesis";
/// `,"digest":"sha256:<64 hex>"}`: how every record line ends.
const DIGEST_SUFFIX_LEN: usize = 11 + 7 + 64 + 2;

/// Why the ledger could not be used.
#[derive(Debug)]
pub enum LedgerError {
    Io(std::io::Error),
    /// Another process holds the owner lock.
    Locked,
    /// A record that is not the last does not verify, a record type is
    /// unknown, or the log and its head record cannot both be right.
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

/// What the end of the log looks like against the head record.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Tail {
    /// The log ends at the head record.
    #[default]
    Clean,
    /// The log is one valid record past the head: an append whose head
    /// update did not happen. Nothing acted on that record.
    HeadLag,
    /// Bytes after the last newline, head in agreement: a cut-short append.
    Torn,
    /// The end of the log cannot be vouched for. `kind` is `removed` (the
    /// log ends before the head), `altered` (the last complete record does
    /// not verify), `head_missing`, `head_unreadable` (the head record does
    /// not parse or has another shape) or `head_disagrees` (the head names
    /// a record that is neither the last nor the one before it).
    Lost { kind: &'static str, detail: String },
}

impl Tail {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::HeadLag => "head_lag",
            Self::Torn => "torn",
            Self::Lost { .. } => "lost",
        }
    }
}

/// The separately stored head record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub seq: u64,
    pub digest: String,
}

/// What reading the log found.
#[derive(Debug, Default)]
pub struct Replay {
    pub state: State,
    pub seq: u64,
    pub head: String,
    /// Byte length of the records that verify.
    pub good_bytes: u64,
    /// Bytes after the last newline.
    pub torn_tail_bytes: u64,
    /// Bytes of a last complete record that does not verify.
    pub bad_tail_bytes: u64,
    pub tail: Tail,
    /// The head record as stored, if there is one.
    pub head_record: Option<Head>,
}

fn log_path(dir: &Path) -> PathBuf {
    dir.join("ledger.jsonl")
}

fn head_path(dir: &Path) -> PathBuf {
    dir.join("head.json")
}

/// What the head file holds.
#[derive(Debug, PartialEq, Eq)]
enum StoredHead {
    Missing,
    /// The file is there and is not a head record: cut short, or of
    /// another schema or shape. It vouches for nothing.
    Unreadable(String),
    Named(Head),
}

fn read_head(dir: &Path) -> Result<StoredHead, LedgerError> {
    let bytes = match std::fs::read(head_path(dir)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(StoredHead::Missing);
        }
        Err(error) => return Err(error.into()),
    };
    let value: Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(error) => {
            return Ok(StoredHead::Unreadable(format!(
                "it does not parse: {error}"
            )));
        }
    };
    match (
        value["schema"].as_str(),
        value["seq"].as_u64(),
        value["digest"].as_str(),
    ) {
        (Some(HEAD_SCHEMA), Some(seq), Some(digest)) => Ok(StoredHead::Named(Head {
            seq,
            digest: digest.to_owned(),
        })),
        _ => Ok(StoredHead::Unreadable(
            "it has another schema or shape".to_owned(),
        )),
    }
}

fn write_head(dir: &Path, seq: u64, digest: &str) -> Result<(), LedgerError> {
    let head = json!({ "schema": HEAD_SCHEMA, "seq": seq, "digest": digest });
    fsio::write_atomic(&head_path(dir), head.to_string().as_bytes())?;
    Ok(())
}

/// One record line: the record without its digest, then the digest of
/// exactly those bytes.
fn encode(seq: u64, prev: &str, kind: &str, body: &Value) -> Result<(String, String), LedgerError> {
    let core = json!({ "seq": seq, "prev": prev, "type": kind, "body": body });
    let core =
        serde_json::to_string(&core).map_err(|error| LedgerError::Corrupt(error.to_string()))?;
    let digest = bytes_hash(core.as_bytes());
    let line = format!("{},\"digest\":\"{digest}\"}}", &core[..core.len() - 1]);
    Ok((line, digest))
}

/// A verified record: `(seq, type, body, digest)`.
type Verified = (u64, String, Value, String);

/// Check one complete line against its own digest and its predecessor.
fn verify(line: &[u8], expected_seq: u64, prev: &str) -> Result<Verified, String> {
    let text = std::str::from_utf8(line).map_err(|error| format!("not UTF-8: {error}"))?;
    let record: Value =
        serde_json::from_str(text).map_err(|error| format!("does not parse: {error}"))?;
    let digest = record["digest"].as_str().ok_or("has no digest")?.to_owned();
    if text.len() <= DIGEST_SUFFIX_LEN || !text.ends_with(&format!(",\"digest\":\"{digest}\"}}")) {
        return Err("does not end with its digest".to_owned());
    }
    let core = format!("{}}}", &text[..text.len() - DIGEST_SUFFIX_LEN]);
    if bytes_hash(core.as_bytes()) != digest {
        return Err("does not match its own digest".to_owned());
    }
    let seq = record["seq"].as_u64().unwrap_or_default();
    if seq != expected_seq {
        return Err(format!("is numbered {seq}, expected {expected_seq}"));
    }
    if record["prev"].as_str() != Some(prev) {
        return Err("does not chain to its predecessor".to_owned());
    }
    let kind = record["type"].as_str().ok_or("has no type")?.to_owned();
    Ok((seq, kind, record["body"].clone(), digest))
}

/// Fold the log at `dir` without taking the owner lock and without changing
/// anything. What is wrong with the tail is reported, not repaired.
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
    // The digest of the record before the last one: what the head names
    // when it lags by one.
    let mut previous_head = GENESIS.to_owned();
    let mut bad_tail = None;
    let mut rest = bytes.as_slice();
    while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
        let line = &rest[..end];
        rest = &rest[end + 1..];
        let last_complete = !rest.contains(&b'\n');
        match verify(line, replay.seq + 1, &replay.head) {
            Ok((seq, kind, body, digest)) => {
                replay
                    .state
                    .apply(seq, &kind, &body)
                    .map_err(|detail| LedgerError::Corrupt(format!("record {seq}: {detail}")))?;
                replay.seq = seq;
                previous_head = std::mem::replace(&mut replay.head, digest);
                replay.good_bytes += line.len() as u64 + 1;
            }
            // Only the last complete record can be a damaged tail. Damage
            // anywhere else means the log as a whole cannot be trusted.
            Err(detail) if last_complete => {
                replay.bad_tail_bytes = line.len() as u64 + 1;
                bad_tail = Some(format!("record {} {detail}", replay.seq + 1));
            }
            Err(detail) => {
                return Err(LedgerError::Corrupt(format!(
                    "record {} {detail}",
                    replay.seq + 1
                )));
            }
        }
    }
    replay.torn_tail_bytes = rest.len() as u64;
    let mut unreadable = None;
    replay.head_record = match read_head(dir)? {
        StoredHead::Named(head) => Some(head),
        StoredHead::Missing => None,
        StoredHead::Unreadable(detail) => {
            unreadable = Some(detail);
            None
        }
    };
    replay.tail = match (&replay.head_record, bad_tail) {
        (_, Some(detail)) => Tail::Lost {
            kind: "altered",
            detail,
        },
        (None, None) => match unreadable {
            Some(detail) => Tail::Lost {
                kind: "head_unreadable",
                detail: format!(
                    "the head record cannot be read ({detail}); the end of the log cannot be vouched for"
                ),
            },
            None => Tail::Lost {
                kind: "head_missing",
                detail: "the head record is gone; the end of the log cannot be vouched for"
                    .to_owned(),
            },
        },
        (Some(head), None) if head.seq == replay.seq && head.digest == replay.head => {
            if replay.torn_tail_bytes > 0 {
                Tail::Torn
            } else {
                Tail::Clean
            }
        }
        (Some(head), None) if head.seq > replay.seq => Tail::Lost {
            kind: "removed",
            detail: format!(
                "the head record names record {}, the log ends at record {}",
                head.seq, replay.seq
            ),
        },
        (Some(head), None) if head.seq + 1 == replay.seq && head.digest == previous_head => {
            Tail::HeadLag
        }
        // An interrupted repair: the `ledger_tail_lost` record is in the
        // log and the head still names the record that was lost.
        (Some(head), None)
            if head.seq == replay.seq
                && replay.state.last_tail_loss()["expectedDigest"] == head.digest.as_str()
                && replay.state.last_tail_loss()["recordedAtSeq"] == replay.seq =>
        {
            Tail::HeadLag
        }
        // The head names a record that is neither the last one nor the
        // one before it. Every record of the log verifies, and the head
        // does not vouch for where it ends: the Host cannot tell which of
        // the two is right, so it acts on neither.
        (Some(head), None) => Tail::Lost {
            kind: "head_disagrees",
            detail: format!(
                "the log ends at record {} ({}) and its head record names record {} ({})",
                replay.seq, replay.head, head.seq, head.digest
            ),
        },
    };
    Ok(replay)
}

/// Called between a record's fsync and the head update, with the record
/// type. Only a fault build sets one.
pub type AppendHook = Box<dyn Fn(&str) + Send>;

/// The open ledger of the one host process that owns it.
pub struct Ledger {
    dir: PathBuf,
    file: File,
    _lock: File,
    seq: u64,
    head: String,
    pub state: State,
    /// What opening found at the end of the log, before it repaired it.
    pub found: Tail,
    pub before_head: Option<AppendHook>,
}

impl Ledger {
    /// Create the ledger directory, an empty log and its head record.
    pub fn create(dir: &Path) -> Result<Self, LedgerError> {
        fsio::create_private_dir(dir)?;
        if log_path(dir).exists() {
            return Err(LedgerError::Exists);
        }
        fsio::open_append(&log_path(dir))?;
        write_head(dir, 0, GENESIS)?;
        let mut ledger = Self::open(dir)?;
        ledger.append("ledger_created", json!({ "schema": SCHEMA }))?;
        Ok(ledger)
    }

    /// Take the owner lock, fold the log and settle its tail. See the module
    /// documentation for what each finding means.
    pub fn open(dir: &Path) -> Result<Self, LedgerError> {
        if !log_path(dir).exists() {
            return Err(LedgerError::Missing);
        }
        let lock = fsio::open_append(&dir.join("ledger.lock"))?;
        if lock.try_lock().is_err() {
            return Err(LedgerError::Locked);
        }
        fsio::remove_stale_temporaries(dir)?;
        let replayed = replay(dir)?;
        let file = fsio::open_append(&log_path(dir))?;
        let mut ledger = Self {
            dir: dir.to_owned(),
            file,
            _lock: lock,
            seq: replayed.seq,
            head: replayed.head.clone(),
            state: replayed.state,
            found: replayed.tail.clone(),
            before_head: None,
        };
        let dropped = replayed.bad_tail_bytes + replayed.torn_tail_bytes;
        match &replayed.tail {
            Tail::Clean => {}
            Tail::HeadLag => write_head(dir, ledger.seq, &ledger.head)?,
            Tail::Torn => {
                let torn = ledger.cut(replayed.good_bytes, dropped)?;
                ledger.append(
                    "ledger_torn_tail",
                    json!({ "bytes": dropped, "digest": torn }),
                )?;
            }
            Tail::Lost { kind, detail } => {
                let quarantined = if dropped > 0 {
                    Some(ledger.cut(replayed.good_bytes, dropped)?)
                } else {
                    None
                };
                let expected = replayed.head_record.as_ref();
                let recorded_at = ledger.seq + 1;
                ledger.append_inner(
                    "ledger_tail_lost",
                    json!({
                        "kind": kind,
                        "detail": detail,
                        "expectedSeq": expected.map(|head| head.seq),
                        "expectedDigest": expected.map(|head| head.digest.clone()),
                        "foundSeq": replayed.seq,
                        "foundDigest": replayed.head,
                        "quarantinedBytes": dropped,
                        "quarantinedDigest": quarantined,
                        "recordedAtSeq": recorded_at,
                    }),
                    false,
                )?;
            }
        }
        Ok(ledger)
    }

    /// Move `count` bytes from offset `good` out of the log into a
    /// quarantine file and truncate the log there. Returns their digest.
    fn cut(&mut self, good: u64, count: u64) -> Result<String, LedgerError> {
        let bytes = std::fs::read(log_path(&self.dir))?;
        let end = ((good + count) as usize).min(bytes.len());
        let removed = &bytes[(good as usize).min(end)..end];
        let name = format!("quarantine-after-{}.bin", self.seq);
        fsio::write_atomic(&self.dir.join(name), removed)?;
        self.file.set_len(good)?;
        self.file.sync_all()?;
        Ok(bytes_hash(removed))
    }

    /// The sequence number of the last durable record.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// The digest of the last durable record.
    pub fn head(&self) -> &str {
        &self.head
    }

    /// Append one record and make it and the head record durable before
    /// returning, then fold it into the state. A transition is durable
    /// exactly when this returns.
    pub fn append(&mut self, kind: &str, body: Value) -> Result<u64, LedgerError> {
        self.append_inner(kind, body, true)
    }

    fn append_inner(&mut self, kind: &str, body: Value, hook: bool) -> Result<u64, LedgerError> {
        let seq = self.seq + 1;
        let (line, digest) = encode(seq, &self.head, kind, &body)?;
        let mut buffer = Vec::with_capacity(line.len() + 1);
        buffer.extend_from_slice(line.as_bytes());
        buffer.push(b'\n');
        self.file.write_all(&buffer)?;
        self.file.sync_data()?;
        if let Some(before_head) = self.before_head.as_ref().filter(|_| hook) {
            before_head(kind);
        }
        write_head(&self.dir, seq, &digest)?;
        self.state
            .apply(seq, kind, &body)
            .map_err(|detail| LedgerError::Corrupt(format!("record {seq}: {detail}")))?;
        self.seq = seq;
        self.head = digest;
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

    fn two_records(name: &str) -> (PathBuf, Vec<u8>) {
        let dir = scratch(name);
        let mut ledger = Ledger::create(&dir).unwrap();
        ledger
            .append("generation_started", json!({ "generation": 1 }))
            .unwrap();
        drop(ledger);
        let intact = std::fs::read(log_path(&dir)).unwrap();
        (dir, intact)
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
        assert_eq!(reopened.found, Tail::Clean);
        assert_eq!(
            read_head(&dir).unwrap(),
            StoredHead::Named(Head {
                seq: 2,
                digest: head
            })
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_torn_tail_is_dropped_and_recorded() {
        let (dir, intact) = two_records("torn");
        let path = log_path(&dir);
        // An append cut short before its newline; the head was not advanced.
        let mut torn = intact.clone();
        torn.extend_from_slice(b"{\"seq\":3,\"prev\":\"sha");
        std::fs::write(&path, &torn).unwrap();
        let read = replay(&dir).unwrap();
        assert_eq!((read.torn_tail_bytes, read.tail.clone()), (20, Tail::Torn));
        let reopened = Ledger::open(&dir).unwrap();
        assert_eq!(reopened.found, Tail::Torn);
        // The two records, then the record of the repair.
        assert_eq!(reopened.seq(), 3);
        assert_eq!(reopened.state.ledger_events.len(), 1);
        assert_eq!(reopened.state.ledger_events[0]["bytes"], 20);
        assert!(reopened.state.ledger_in_doubt.is_null());
        drop(reopened);
        assert!(std::fs::read(&path).unwrap().starts_with(&intact));
        assert_eq!(Ledger::open(&dir).unwrap().found, Tail::Clean);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_damaged_record_that_is_not_the_last_is_corruption() {
        let (dir, intact) = two_records("middle");
        let text = String::from_utf8(intact).unwrap();
        std::fs::write(
            log_path(&dir),
            text.replacen("ledger_created", "ledger_creatXd", 1),
        )
        .unwrap();
        assert!(matches!(replay(&dir), Err(LedgerError::Corrupt(_))));
        assert!(matches!(Ledger::open(&dir), Err(LedgerError::Corrupt(_))));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_altered_last_record_is_a_lost_tail() {
        let (dir, intact) = two_records("altered");
        let text = String::from_utf8(intact).unwrap();
        // One byte of the last complete record, same length.
        std::fs::write(
            log_path(&dir),
            text.replacen("generation_started", "generation_startXd", 1),
        )
        .unwrap();
        assert!(matches!(
            replay(&dir).unwrap().tail,
            Tail::Lost {
                kind: "altered",
                ..
            }
        ));
        let reopened = Ledger::open(&dir).unwrap();
        // Record 1, then the record of the loss; the altered line is gone
        // from the log and kept in quarantine.
        assert_eq!(reopened.seq(), 2);
        let lost = &reopened.state.ledger_in_doubt;
        assert_eq!(lost["kind"], "altered");
        assert_eq!(
            (lost["expectedSeq"].as_u64(), lost["foundSeq"].as_u64()),
            (Some(2), Some(1))
        );
        assert_eq!(
            reopened.state.generation, 0,
            "the altered record was not folded"
        );
        assert!(dir.join("quarantine-after-1.bin").exists());
        drop(reopened);
        // The loss stays on record; the next open is clean and still in doubt.
        let again = Ledger::open(&dir).unwrap();
        assert_eq!(again.found, Tail::Clean);
        assert_eq!(again.state.ledger_in_doubt["kind"], "altered");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_removed_last_record_is_a_lost_tail() {
        let (dir, intact) = two_records("removed");
        let first = intact.iter().position(|byte| *byte == b'\n').unwrap() + 1;
        std::fs::write(log_path(&dir), &intact[..first]).unwrap();
        assert!(matches!(
            replay(&dir).unwrap().tail,
            Tail::Lost {
                kind: "removed",
                ..
            }
        ));
        let reopened = Ledger::open(&dir).unwrap();
        assert_eq!(reopened.state.ledger_in_doubt["kind"], "removed");
        assert_eq!(reopened.state.ledger_in_doubt["expectedSeq"], 2);
        drop(reopened);
        // A removed head record cannot vouch for the tail either.
        let (dir, _) = two_records("headless");
        std::fs::remove_file(head_path(&dir)).unwrap();
        let reopened = Ledger::open(&dir).unwrap();
        assert_eq!(reopened.state.ledger_in_doubt["kind"], "head_missing");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_head_record_that_cannot_be_read_or_disagrees_is_a_lost_tail() {
        // Cut short: the file is there and is not a head record.
        let (dir, intact) = two_records("head-cut");
        let whole = std::fs::read(head_path(&dir)).unwrap();
        std::fs::write(head_path(&dir), &whole[..whole.len() / 2]).unwrap();
        assert!(matches!(
            replay(&dir).unwrap().tail,
            Tail::Lost {
                kind: "head_unreadable",
                ..
            }
        ));
        let reopened = Ledger::open(&dir).unwrap();
        // Both records are still there, then the record of the finding.
        assert_eq!(reopened.seq(), 3);
        assert_eq!(reopened.state.ledger_in_doubt["kind"], "head_unreadable");
        assert!(reopened.state.ledger_in_doubt["expectedSeq"].is_null());
        drop(reopened);
        assert!(std::fs::read(log_path(&dir)).unwrap().starts_with(&intact));
        // The repair wrote a head record again; the doubt stays on record.
        let again = Ledger::open(&dir).unwrap();
        assert_eq!(again.found, Tail::Clean);
        assert_eq!(again.state.ledger_in_doubt["kind"], "head_unreadable");
        drop(again);
        std::fs::remove_dir_all(&dir).unwrap();

        // Another schema.
        let (dir, _) = two_records("head-shape");
        std::fs::write(head_path(&dir), br#"{"schema":"other","seq":2}"#).unwrap();
        assert!(matches!(
            replay(&dir).unwrap().tail,
            Tail::Lost {
                kind: "head_unreadable",
                ..
            }
        ));
        std::fs::remove_dir_all(&dir).unwrap();

        // Two records behind the end of the log.
        let (dir, _) = two_records("head-behind");
        let mut ledger = Ledger::open(&dir).unwrap();
        ledger
            .append("generation_started", json!({ "generation": 2 }))
            .unwrap();
        drop(ledger);
        let first = String::from_utf8(std::fs::read(log_path(&dir)).unwrap()).unwrap();
        let first: Value = serde_json::from_str(first.lines().next().unwrap()).unwrap();
        write_head(&dir, 1, first["digest"].as_str().unwrap()).unwrap();
        assert!(matches!(
            replay(&dir).unwrap().tail,
            Tail::Lost {
                kind: "head_disagrees",
                ..
            }
        ));
        let reopened = Ledger::open(&dir).unwrap();
        assert_eq!(reopened.state.ledger_in_doubt["kind"], "head_disagrees");
        assert_eq!(
            (
                reopened.state.ledger_in_doubt["expectedSeq"].as_u64(),
                reopened.state.ledger_in_doubt["foundSeq"].as_u64()
            ),
            (Some(1), Some(3))
        );
        // Nothing was removed from the log: three records, then the finding.
        assert_eq!((reopened.seq(), reopened.state.generation), (4, 2));
        drop(reopened);
        assert_eq!(Ledger::open(&dir).unwrap().found, Tail::Clean);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The limit N-01 names: the last record and the head update that named
    /// it lost together. The log then ends where the older head says, and
    /// that is a clean ledger. Nothing here detects it.
    #[test]
    fn known_limit_a_last_record_lost_with_its_head_update_reads_as_clean() {
        let (dir, _) = two_records("rolled-back");
        let before = std::fs::read(log_path(&dir)).unwrap();
        let StoredHead::Named(head) = read_head(&dir).unwrap() else {
            panic!("the head record is there");
        };
        let mut ledger = Ledger::open(&dir).unwrap();
        ledger
            .append("generation_started", json!({ "generation": 2 }))
            .unwrap();
        drop(ledger);
        std::fs::write(log_path(&dir), &before).unwrap();
        write_head(&dir, head.seq, &head.digest).unwrap();
        let read = replay(&dir).unwrap();
        assert_eq!(read.tail, Tail::Clean);
        assert_eq!((read.seq, read.state.generation), (2, 1));
        assert!(read.state.ledger_in_doubt.is_null());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_record_one_past_the_head_is_kept_and_an_unknown_type_is_corruption() {
        // The Host died between the append and the head update.
        let (dir, _) = two_records("lag");
        let mut ledger = Ledger::open(&dir).unwrap();
        let before = read_head(&dir).unwrap();
        ledger
            .append("generation_started", json!({ "generation": 2 }))
            .unwrap();
        drop(ledger);
        let StoredHead::Named(head) = before else {
            panic!("the head record is there");
        };
        write_head(&dir, head.seq, &head.digest).unwrap();
        assert_eq!(replay(&dir).unwrap().tail, Tail::HeadLag);
        let reopened = Ledger::open(&dir).unwrap();
        assert_eq!((reopened.seq(), reopened.state.generation), (3, 2));
        assert!(reopened.state.ledger_in_doubt.is_null());
        drop(reopened);
        assert_eq!(replay(&dir).unwrap().tail, Tail::Clean);
        // A well-formed record of a type this Host does not know.
        let mut ledger = Ledger::open(&dir).unwrap();
        assert!(matches!(
            ledger.append("effect_applyinX", json!({})),
            Err(LedgerError::Corrupt(_))
        ));
        drop(ledger);
        assert!(matches!(Ledger::open(&dir), Err(LedgerError::Corrupt(_))));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
