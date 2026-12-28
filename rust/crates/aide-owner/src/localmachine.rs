//! The seam where this device's own execution machine plugs in (Go's
//! `machine.Local`, the in-process access to `internal/machine`).
//!
//! The owner reaches a machine one way everywhere: when it is this
//! device's own (`o.local()`, with its id), it asks it in process; else it
//! asks it end to end, through the relay. A phone never has one (its core
//! opens the owner with `no_local_machine`), and the Rust machine (工单
//! #320 M) is not there yet: until it is, `local()` is None and every
//! call takes the second way.
//!
//! The trait's methods take and answer the same messages as the machine's
//! services do end to end (aide-peer's `Machine`), so each call site has
//! one message type on both ways. A method a batch needs is added here
//! with a default that refuses, `Box::pin(async { Err(not_local("X")) })`
//! ([`not_local`]): the machine implements what it does.

use std::future::Future;
use std::pin::Pin;

/// A boxed future, for the trait's async methods (`crate::Result` in it).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// `machine.Local`: this device's execution machine, in process.
pub trait LocalMachine: Send + Sync {
    /// `MachineID`.
    fn machine_id(&self) -> String;

    /// `Name`: its name, as it reports it.
    fn name(&self) -> String;

    /// `Connected`: whether its relay connection is up.
    fn connected(&self) -> bool {
        false
    }

    /// `OwnerID`, `RelayURL`: the owner it belongs to and its relay, which
    /// a machine-only profile shows as its own (machineOnlyStatus).
    fn owner_id(&self) -> String {
        String::new()
    }

    fn relay_url(&self) -> String {
        String::new()
    }

    /// `Refused`: whether the relay refuses it (it was removed).
    fn refused(&self) -> bool {
        false
    }
}

/// What a local machine answers for a call it does not do: `unimplemented`,
/// naming it.
pub fn not_local(what: &str) -> crate::Error {
    crate::Error::new(connectrpc::ErrorCode::Unimplemented, format!("this device's machine does not do {what} yet"))
}
