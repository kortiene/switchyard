//! The Rig R1 experiments.
//!
//! Each experiment is a function that runs the real `rig-host` and
//! `rig-driver` binaries over a fresh state directory, arms named fault
//! points through the environment, and states its result as checks over
//! durable evidence: the Host's ledger, the driver's checkpoint, the frame
//! trace, and — for anything about a write — the fixture file itself, read
//! by a separate verifier process that never sees the ledger.

pub mod kit;
pub mod redact;
pub mod scenarios;
