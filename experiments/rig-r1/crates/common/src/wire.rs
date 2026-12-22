//! The JSON Lines wire between the Host stand-in and the Rig driver.
//!
//! It follows the envelope of `docs/rust-first/runtime-protocol.md` (protocol
//! 0): one UTF-8 JSON object per line, a transient wire id per connection and
//! origin, and a `binding` (mission, attempt, session, generation) on every
//! frame after the handshake. Frames are bounded; an oversized or malformed
//! frame is a connection error, never an assumed retry.

use std::io::{BufRead, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The protocol version both sides speak.
pub const PROTOCOL: u32 = 0;

/// The largest frame either side accepts, newline included.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// Which mission, attempt, session and supervisor generation a frame is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Binding {
    pub mission_id: String,
    pub attempt_id: String,
    pub session_id: String,
    pub generation: u64,
}

/// What a frame is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Request,
    Response,
    Event,
}

/// A typed protocol error. Every error says whether the work it answers was
/// admitted, rejected (durably known not admitted) or is uncertain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WireError {
    pub category: String,
    pub admission: Admission,
    pub detail: String,
}

/// What an error says about admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Admission {
    Rejected,
    Uncertain,
}

impl WireError {
    /// A durable refusal: the work is known not to have been admitted.
    pub fn rejected(category: &str, detail: impl Into<String>) -> Self {
        Self {
            category: category.to_owned(),
            admission: Admission::Rejected,
            detail: detail.into(),
        }
    }

    /// The work may or may not have happened.
    pub fn uncertain(category: &str, detail: impl Into<String>) -> Self {
        Self {
            category: category.to_owned(),
            admission: Admission::Uncertain,
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} ({:?}): {}",
            self.category, self.admission, self.detail
        )
    }
}

/// One line on the wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Frame {
    pub protocol: u32,
    pub kind: Kind,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<Binding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<WireError>,
}

impl Frame {
    pub fn request(id: String, method: &str, binding: Option<Binding>, params: Value) -> Self {
        Self {
            protocol: PROTOCOL,
            kind: Kind::Request,
            id,
            method: Some(method.to_owned()),
            binding,
            params: Some(params),
            result: None,
            error: None,
        }
    }

    pub fn event(id: String, method: &str, binding: Option<Binding>, params: Value) -> Self {
        Self {
            kind: Kind::Event,
            ..Self::request(id, method, binding, params)
        }
    }

    pub fn response(
        to: &Frame,
        binding: Option<Binding>,
        outcome: Result<Value, WireError>,
    ) -> Self {
        let (result, error) = match outcome {
            Ok(result) => (Some(result), None),
            Err(error) => (None, Some(error)),
        };
        Self {
            protocol: PROTOCOL,
            kind: Kind::Response,
            id: to.id.clone(),
            method: to.method.clone(),
            binding,
            params: None,
            result,
            error,
        }
    }

    pub fn method(&self) -> &str {
        self.method.as_deref().unwrap_or_default()
    }
}

/// Why a frame could not be read or written.
#[derive(Debug)]
pub enum FrameError {
    Io(std::io::Error),
    /// The line is longer than [`MAX_FRAME_BYTES`].
    Oversized(usize),
    /// The line is not a frame.
    Malformed(String),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "frame io: {error}"),
            Self::Oversized(bytes) => {
                write!(
                    f,
                    "frame of at least {bytes} bytes exceeds {MAX_FRAME_BYTES}"
                )
            }
            Self::Malformed(detail) => write!(f, "malformed frame: {detail}"),
        }
    }
}

impl std::error::Error for FrameError {}

impl From<std::io::Error> for FrameError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// Read one frame. `Ok(None)` is a clean end of stream. The read is bounded:
/// a line past [`MAX_FRAME_BYTES`] fails without being buffered whole.
pub fn read_frame(reader: &mut impl BufRead) -> Result<Option<(Frame, String)>, FrameError> {
    let mut line = Vec::new();
    let mut limited = std::io::Read::take(&mut *reader, MAX_FRAME_BYTES as u64 + 1);
    let read = limited.read_until(b'\n', &mut line)?;
    if read == 0 {
        return Ok(None);
    }
    if line.last() != Some(&b'\n') {
        if line.len() > MAX_FRAME_BYTES {
            return Err(FrameError::Oversized(line.len()));
        }
        return Err(FrameError::Malformed(
            "stream ended in the middle of a frame".to_owned(),
        ));
    }
    line.pop();
    let text = String::from_utf8(line).map_err(|error| FrameError::Malformed(error.to_string()))?;
    let frame: Frame =
        serde_json::from_str(&text).map_err(|error| FrameError::Malformed(error.to_string()))?;
    if frame.protocol != PROTOCOL {
        return Err(FrameError::Malformed(format!(
            "protocol {} is not {PROTOCOL}",
            frame.protocol
        )));
    }
    Ok(Some((frame, text)))
}

/// Write one frame as one line and flush it. Returns the line as written.
pub fn write_frame(writer: &mut impl Write, frame: &Frame) -> Result<String, FrameError> {
    let text =
        serde_json::to_string(frame).map_err(|error| FrameError::Malformed(error.to_string()))?;
    write_line(writer, &text)?;
    Ok(text)
}

/// Write an already encoded frame line verbatim and flush it.
pub fn write_line(writer: &mut impl Write, text: &str) -> Result<(), FrameError> {
    if text.len() + 1 > MAX_FRAME_BYTES {
        return Err(FrameError::Oversized(text.len() + 1));
    }
    let mut line = Vec::with_capacity(text.len() + 1);
    line.extend_from_slice(text.as_bytes());
    line.push(b'\n');
    writer.write_all(&line)?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn binding() -> Binding {
        Binding {
            mission_id: "m-1".into(),
            attempt_id: "a-1".into(),
            session_id: "s-1".into(),
            generation: 3,
        }
    }

    #[test]
    fn a_frame_round_trips_as_one_line() {
        let frame = Frame::request(
            "host:1".into(),
            "runtime.open",
            Some(binding()),
            json!({"a": 1}),
        );
        let mut buffer = Vec::new();
        write_frame(&mut buffer, &frame).unwrap();
        assert_eq!(buffer.iter().filter(|byte| **byte == b'\n').count(), 1);
        let (read, _) = read_frame(&mut buffer.as_slice()).unwrap().unwrap();
        assert_eq!(read, frame);
        assert!(read_frame(&mut [].as_slice()).unwrap().is_none());
    }

    #[test]
    fn malformed_unknown_and_oversized_frames_are_errors() {
        assert!(matches!(
            read_frame(&mut b"not json\n".as_slice()),
            Err(FrameError::Malformed(_))
        ));
        let unknown = br#"{"protocol":0,"kind":"request","id":"x","surprise":1}"#;
        let mut line = unknown.to_vec();
        line.push(b'\n');
        assert!(matches!(
            read_frame(&mut line.as_slice()),
            Err(FrameError::Malformed(_))
        ));
        let wrong = b"{\"protocol\":9,\"kind\":\"request\",\"id\":\"x\"}\n";
        assert!(matches!(
            read_frame(&mut wrong.as_slice()),
            Err(FrameError::Malformed(_))
        ));
        let huge = vec![b'a'; MAX_FRAME_BYTES + 10];
        assert!(matches!(
            read_frame(&mut huge.as_slice()),
            Err(FrameError::Oversized(_))
        ));
        assert!(matches!(
            read_frame(&mut b"{\"protocol\":0".as_slice()),
            Err(FrameError::Malformed(_))
        ));
    }
}
