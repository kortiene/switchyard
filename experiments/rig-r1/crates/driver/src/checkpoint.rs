//! The driver-owned, versioned run checkpoint.
//!
//! One file, two lines:
//!
//! 1. the driver's envelope ([`Header`]): schema and version, the runtime and
//!    mission fingerprint, the binding, the state directory it belongs to,
//!    the generation fence, the admitted submission, the tool-call plan of
//!    each answered model turn, and a digest over all of that;
//! 2. Rig's own serialization of `AgentRun`, byte for byte as `serde_json`
//!    wrote it (or `null` before a run exists).
//!
//! The Rig line is kept verbatim so that what Rig wrote is exactly what Rig
//! reads back, its size is directly measurable, and its digest in the header
//! detects any change. Rig versions its own envelope (`RUN_FORMAT`, checked
//! when the line is deserialized); the header versions everything the driver
//! adds around it.
//!
//! The driver does not have custody of which checkpoint is current. A save
//! has two phases: [`prepare`] writes the new checkpoint beside the current
//! one, the Host records its sequence and digest in the ledger, and only
//! then [`commit`] renames it into place. A process killed between the two
//! leaves a pending file; [`settle_pending`] rolls it forward if it is the
//! checkpoint the Host recorded and removes it otherwise.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rig_r1_common::canon::{bytes_hash, payload_hash};
use rig_r1_common::fsio;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The envelope schema this driver writes and reads.
pub const SCHEMA: &str = "rig-r1.checkpoint.v2";
/// The envelope version this driver writes and reads.
pub const VERSION: u64 = 2;

/// The submission the run was admitted for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Submission {
    pub request_id: String,
    pub payload_hash: String,
    pub admitted_seq: u64,
}

/// One tool call of an answered model turn, at its position in the model
/// response as the Host's gateway returned it. The identity is derived from
/// that position alone. Nothing Rig mints is stored here or enters it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolTask {
    /// `tt-v2` over session, request, turn and slot.
    pub tool_task_id: String,
    /// The model call the response answered, one-based.
    pub turn: u64,
    /// The index of the call among the tool calls of that response.
    pub slot: u64,
    /// The provider's call id as the response carried it, or empty. For
    /// reading only.
    pub provider_call_id: String,
    pub tool: String,
    /// `sha256:<hex>` of the canonical arguments, or empty if they are not
    /// canonical JSON.
    pub arguments_digest: String,
    /// Whether the call can map to an effect: its tool is in the frozen
    /// catalog and its arguments are an object.
    pub executable: bool,
    /// `pending` or `answered`.
    pub state: String,
    /// Receipt digest by effect key, once answered.
    #[serde(default)]
    pub receipts: BTreeMap<String, String>,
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
    /// The state directory this checkpoint belongs to, as the Host named it
    /// at the first open. A copy from a sibling directory carries another.
    pub state_id: String,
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
    /// `sha256:<hex>` over the canonical form of every other field of this
    /// envelope, the run digest included.
    pub envelope_digest: String,
}

/// The digest an envelope must carry: over all its fields but the digest.
pub fn envelope_digest(envelope: &Value) -> Result<String, CheckpointError> {
    let mut rest = envelope.clone();
    if let Some(map) = rest.as_object_mut() {
        map.remove("envelopeDigest");
    }
    payload_hash(&rest).map_err(|error| {
        CheckpointError::Incompatible(format!("the checkpoint envelope is not canonical: {error}"))
    })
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
    /// The envelope or the Rig line does not match its digest.
    Corrupt(String),
    /// The Host refused to record the checkpoint. It was not put in place.
    Refused(rig_r1_common::wire::WireError),
    /// The Host went away before it answered. The pending file is kept: the
    /// next open learns from the Host whether it was recorded.
    HostGone(String),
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
            Self::Refused(error) => write!(f, "{}", error.detail),
            Self::HostGone(detail) => write!(f, "the host went away: {detail}"),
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

/// Where a checkpoint waits between [`prepare`] and [`commit`].
pub fn pending_path(storage: &Path) -> PathBuf {
    storage.join(".checkpoint.jsonl.pending")
}

/// What one save wrote.
#[derive(Debug, Clone, Copy)]
pub struct Saved {
    pub bytes: u64,
    pub header_bytes: u64,
    pub run_bytes: u64,
}

/// A checkpoint written beside the current one and not yet in place.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub saved: Saved,
    /// `sha256:<hex>` of the whole file. This is what the Host records.
    pub digest: String,
    previous: (u64, u64, String, String),
}

impl Prepared {
    /// Put back the header fields [`prepare`] advanced.
    pub fn restore(&self, header: &mut Header) {
        (
            header.seq,
            header.run_bytes,
            header.run_digest,
            header.envelope_digest,
        ) = self.previous.clone();
    }
}

/// Phase one of a save: write `header` and `run` (Rig's serialization, or
/// `null`) as the pending checkpoint, durably. The current checkpoint is not
/// touched. The bound is enforced before anything is written.
pub fn prepare(
    storage: &Path,
    header: &mut Header,
    run: &[u8],
    limit: u64,
) -> Result<Prepared, CheckpointError> {
    let previous = (
        header.seq,
        header.run_bytes,
        header.run_digest.clone(),
        header.envelope_digest.clone(),
    );
    let restore = |header: &mut Header| {
        (
            header.seq,
            header.run_bytes,
            header.run_digest,
            header.envelope_digest,
        ) = previous.clone();
    };
    header.seq += 1;
    header.run_bytes = run.len() as u64;
    header.run_digest = bytes_hash(run);
    header.envelope_digest = String::new();
    let digest = serde_json::to_value(&*header)
        .map_err(|error| CheckpointError::Incompatible(error.to_string()))
        .and_then(|envelope| envelope_digest(&envelope));
    header.envelope_digest = match digest {
        Ok(digest) => digest,
        Err(error) => {
            restore(header);
            return Err(error);
        }
    };
    let line = match serde_json::to_vec(header) {
        Ok(line) => line,
        Err(error) => {
            restore(header);
            return Err(CheckpointError::Incompatible(error.to_string()));
        }
    };
    let total = (line.len() + 1 + run.len() + 1) as u64;
    if total > limit {
        restore(header);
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
    if let Err(error) = fsio::write_durable(&pending_path(storage), &bytes) {
        restore(header);
        return Err(error.into());
    }
    Ok(Prepared {
        saved: Saved {
            bytes: total,
            header_bytes: line.len() as u64 + 1,
            run_bytes: run.len() as u64 + 1,
        },
        digest: bytes_hash(&bytes),
        previous,
    })
}

/// Phase two of a save, after the Host recorded the pending checkpoint:
/// rename it into place, durably.
pub fn commit(storage: &Path) -> Result<(), CheckpointError> {
    fsio::rename_durable(&pending_path(storage), &path(storage))?;
    Ok(())
}

/// Give up a pending checkpoint the Host refused.
pub fn discard(storage: &Path) {
    let _ = std::fs::remove_file(pending_path(storage));
    let _ = fsio::fsync_dir(storage);
}

/// Settle what a killed save left. A pending checkpoint whose digest is the
/// one the Host recorded was recorded before the process died: it is put in
/// place. Any other pending checkpoint was never recorded and is removed.
/// Returns `none`, `rolled_forward` or `discarded`.
pub fn settle_pending(
    storage: &Path,
    recorded: Option<&str>,
) -> Result<&'static str, CheckpointError> {
    let bytes = match std::fs::read(pending_path(storage)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok("none"),
        Err(error) => return Err(error.into()),
    };
    if recorded == Some(bytes_hash(&bytes).as_str()) {
        commit(storage)?;
        Ok("rolled_forward")
    } else {
        discard(storage);
        Ok("discarded")
    }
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
/// are checked before its shape, its own digest before any field is used,
/// and the Rig line's digest before anything reads it.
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
    let header: Header = serde_json::from_value(envelope.clone()).map_err(|error| {
        CheckpointError::Incompatible(format!(
            "resume refused: the checkpoint envelope does not have this driver's shape: {error}"
        ))
    })?;
    if header.envelope_digest != envelope_digest(&envelope)? {
        return Err(corrupt("the envelope does not match its own digest"));
    }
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
