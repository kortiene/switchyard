//! Stand-in for the Switchyard Host.
//!
//! It owns everything durable and everything with an effect: the disposable
//! ledger, admission, authorization against a frozen tool catalog and a model
//! route allowlist, stable effect identities, the outbox, the controlled
//! fixture write, receipts, generations, cancellation and model request
//! accounting. It links no Rig crate: Rig lives only in the driver process on
//! the other side of the wire.

pub mod ledger;
pub mod runtime;
pub mod state;
