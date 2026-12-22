//! The driver-owned, versioned run checkpoint.
//!
//! One file, two lines, replaced atomically:
//!
//! 1. the driver's envelope ([`Header`]): schema and version, the runtime and
//!    mission fingerprint, the binding, the generation fence, the admitted
//!    submission and the durable tool-task map;
//! 2. Rig's own serialization of `AgentRun`, byte for byte as `serde_json`
//!    wrote it (or `null` before a run exists).
//!
//! The Rig line is kept verbatim so that what Rig wrote is exactly what Rig
//! reads back, its size is directly measurable, and its digest in the header
//! detects any change. Rig versions its own envelope (`RUN_FORMAT`, checked
//! when the line is deserialized); the header versions everything the driver
//! adds around it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rig_r1_common::canon::bytes_hash;
use rig_r1_common::fsio;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The envelope schema this driver writes and reads.
pub const SCHEMA: &str = "rig-r1.checkpoint.v1";
/// The envelope version this driver writes and reads.
pub const VERSION: u64 = 1;

/// The submission the run was admitted for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Submission {
    pub request_id: String,
    pub payload_hash: String,
    pub admitted_seq: u64,
}

/// One pending or answered tool call of the run and the durable identity it
/// was given before dispatch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolTask {
    pub tool_task_id: String,
    pub turn: u64,
    pub slot: u64,
    pub call_id: String,
    pub tool: String,
    pub effect_key: String,
    pub payload_hash: String,
    /// `pending` or `answered`.
    pub state: String,
    #[serde(default)]
    pub receipt_digest: String,
}

/// The driver's envelope around Rig's run state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Header {
    pub schema: String,
    pub version: u64,
    /// Runtime identity plus the digests of the frozen mission inputs.
    pub fingerprint: Value,
    pub mission_id: String,
    pub attempt_id: String,
    pub session_id: String,
    /// The newest generation that opened this checkpoint. An open by an
    /// older or equal generation is refused.
    pub last_generation: u64,
    /// Counts every save.
    pub seq: u64,
    /// `empty`, `admitted`, `running`, `blocked`, `cancelled` or `done`.
    pub status: String,
    pub submission: Option<Submission>,
    /// Keyed by `<turn>:<slot>`.
    pub tool_tasks: BTreeMap<String, ToolTask>,
    pub blocked: Option<Value>,
    pub run_bytes: u64,
    /// `sha256:<hex>` of the Rig line, newline excluded.
    pub run_digest: String,
}

/// Why a checkpoint could not be saved or used.
#[derive(Debug)]
pub enum CheckpointError {
    Io(std::io::Error),
    /// Saving would exceed the frozen bound. Nothing was written.
    TooLarge {
        bytes: u64,
        limit: u64,
    },
    /// Another schema, version or shape. Nothing is resumed.
    Incompatible(String),
    /// The Rig line does not match the digest in the header.
    Corrupt(String),
}

impl std::fmt::Display for CheckpointError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "checkpoint io: {error}"),
            Self::TooLarge { bytes, limit } => {
                write!(
                    f,
                    "checkpoint of {bytes} bytes exceeds the frozen limit of {limit}"
                )
            }
            Self::Incompatible(detail) => write!(f, "{detail}"),
            Self::Corrupt(detail) => write!(f, "{detail}"),
        }
    }
}

impl From<std::io::Error> for CheckpointError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// Where the checkpoint lives in the driver's storage directory.
pub fn path(storage: &Path) -> PathBuf {
    storage.join("checkpoint.jsonl")
}

/// What one save wrote.
#[derive(Debug, Clone, Copy)]
pub struct Saved {
    pub bytes: u64,
    pub header_bytes: u64,
    pub run_bytes: u64,
}

/// Replace the checkpoint with `header` and `run` (Rig's serialization, or
/// `null`). The bound is enforced before anything is written: a checkpoint
/// past `limit` leaves the previous one in place.
pub fn save(
    storage: &Path,
    header: &mut Header,
    run: &[u8],
    limit: u64,
) -> Result<Saved, CheckpointError> {
    let previous = (header.seq, header.run_bytes, header.run_digest.clone());
    header.seq += 1;
    header.run_bytes = run.len() as u64;
    header.run_digest = bytes_hash(run);
    let line = serde_json::to_vec(header)
        .map_err(|error| CheckpointError::Incompatible(error.to_string()))?;
    let total = (line.len() + 1 + run.len() + 1) as u64;
    if total > limit {
        (header.seq, header.run_bytes, header.run_digest) = previous;
        return Err(CheckpointError::TooLarge {
            bytes: total,
            limit,
        });
    }
    let mut bytes = Vec::with_capacity(total as usize);
    bytes.extend_from_slice(&line);
    bytes.push(b'\n');
    bytes.extend_from_slice(run);
    bytes.push(b'\n');
    fsio::write_atomic(&path(storage), &bytes)?;
    Ok(Saved {
        bytes: total,
        header_bytes: line.len() as u64 + 1,
        run_bytes: run.len() as u64 + 1,
    })
}

/// A checkpoint as read from disk, before Rig has seen its run line.
pub struct Loaded {
    pub header: Header,
    pub run: Vec<u8>,
    /// `sha256:<hex>` of the whole file as it was read.
    pub file_digest: String,
    pub file_bytes: u64,
}

/// Read the checkpoint, if there is one. The envelope's schema and version
/// are checked before its shape, and the Rig line's digest before anything
/// reads it.
pub fn load(storage: &Path) -> Result<Option<Loaded>, CheckpointError> {
    let bytes = match std::fs::read(path(storage)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let corrupt =
        |detail: &str| CheckpointError::Corrupt(format!("checkpoint is corrupt: {detail}"));
    let end = bytes
        .iter()
        .position(|byte| *byte == b'\n')
        .ok_or_else(|| corrupt("no envelope line"))?;
    let (header_line, rest) = (&bytes[..end], &bytes[end + 1..]);
    let run = rest
        .strip_suffix(b"\n")
        .ok_or_else(|| corrupt("the run line is cut short"))?;
    let envelope: Value = serde_json::from_slice(header_line)
        .map_err(|error| corrupt(&format!("the envelope does not parse: {error}")))?;
    let (schema, version) = (
        envelope["schema"].as_str().unwrap_or_default(),
        &envelope["version"],
    );
    if schema != SCHEMA || version.as_u64() != Some(VERSION) {
        return Err(CheckpointError::Incompatible(format!(
            "resume refused: the checkpoint is `{schema}` version {version}, this driver reads `{SCHEMA}` version {VERSION}"
        )));
    }
    let header: Header = serde_json::from_value(envelope).map_err(|error| {
        CheckpointError::Incompatible(format!(
            "resume refused: the checkpoint envelope does not have this driver's shape: {error}"
        ))
    })?;
    if header.run_bytes != run.len() as u64 || header.run_digest != bytes_hash(run) {
        return Err(corrupt(
            "the run state does not match the digest in its envelope",
        ));
    }
    Ok(Some(Loaded {
        header,
        run: run.to_vec(),
        file_digest: bytes_hash(&bytes),
        file_bytes: bytes.len() as u64,
    }))
}
