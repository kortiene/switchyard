//! Shared by the two prototype processes (`rig-host`, `rig-driver`) and the
//! harness: canonical hashing, the JSON Lines wire, durable identities, fault
//! points and fsync helpers.
//!
//! Nothing here depends on Rig. The Host stand-in links this crate and no Rig
//! crate at all.

pub mod canon;
pub mod fault;
pub mod fsio;
pub mod ids;
pub mod mission;
pub mod wire;
