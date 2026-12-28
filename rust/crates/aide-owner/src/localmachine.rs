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
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use aide_identity::pb::{RootChain, Signed};
use tokio_util::sync::CancellationToken;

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

    /// `PublicKeySPKI`: its key, which a login asks the server to certify
    /// (joiner).
    fn public_key_spki(&self) -> Vec<u8> {
        Vec::new()
    }

    /// `Adopt`: takes the cert that makes it this device's own, and the
    /// chain listing the device (rebindLocalMachine).
    fn adopt(&self, chain: &RootChain, cert: &Signed) -> crate::Result<()> {
        let _ = (chain, cert);
        Err(not_local("Adopt"))
    }

    /// `Local().InterruptActive`: stops the turns under way.
    fn interrupt_active(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    /// `LeaveOwner`: has the relay remove this machine from its owner.
    fn leave_owner(&self) -> BoxFuture<'_, crate::Result<()>> {
        Box::pin(async { Err(not_local("LeaveOwner")) })
    }
}

/// `machine.Config`, as far as the owner sets it (localMachineConfig): the
/// rest is the host's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineConfig {
    /// Where the machine keeps its things.
    pub data_dir: PathBuf,
    /// `SelfErase`: a device that is only a machine has no owner of its
    /// own to hear an erase on: its machine does.
    pub self_erase: bool,
}

/// How a machine's run ended (`Run`'s error).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MachineEnd {
    /// It was stopped.
    Stopped,
    /// `ErrErased`: the owner erased everything; it erased itself.
    Erased,
    /// It stopped by itself, saying why.
    Failed(String),
}

/// `*machine.Machine` opened without running: what logging in and
/// installing ask of it. Dropping it closes it.
pub trait MachineFiles: Send + Sync {
    fn machine_id(&self) -> String;
    fn public_key_spki(&self) -> Vec<u8>;
    /// `Paired`: whether it belongs to an owner.
    fn paired(&self) -> bool;
    fn owner_id(&self) -> String;
    /// `Install`: makes it the owner's machine, with its cert.
    fn install(&self, owner_id: &str, relay_url: &str, chain: &RootChain, cert: &Signed) -> crate::Result<()>;
    /// `SetName`.
    fn set_name(&self, name: &str) -> crate::Result<()>;
    /// `LogIn`: logs it in to the owner's server, as a machine only.
    fn log_in<'a>(
        &'a self,
        relay_url: &'a str,
        account: &'a str,
        password: &'a str,
        label: &'a str,
    ) -> BoxFuture<'a, crate::Result<()>>;
}

/// Where this device's machines come from (`internal/machine`'s `Open`,
/// `Run` and `Retire`): set by the program that has a machine (Config's
/// `machine`); none on a phone, and until the Rust machine (工单 #320 M).
pub trait MachineHost: Send + Sync {
    /// `machine.Open`.
    fn open(&self, cfg: &MachineConfig) -> crate::Result<Box<dyn MachineFiles>>;

    /// `machine.Open` and `Run`: the machine, running until stop is
    /// cancelled, and its end, once it closed.
    #[allow(clippy::type_complexity)]
    fn start(
        &self,
        cfg: &MachineConfig,
        stop: CancellationToken,
    ) -> crate::Result<(Arc<dyn LocalMachine>, BoxFuture<'static, MachineEnd>)>;

    /// `machine.Retire`: replaces its key; it keeps its projects and comes
    /// back under a new id.
    fn retire(&self, cfg: &MachineConfig) -> crate::Result<()>;
}

/// What a local machine answers for a call it does not do: `unimplemented`,
/// naming it.
pub fn not_local(what: &str) -> crate::Error {
    crate::Error::new(connectrpc::ErrorCode::Unimplemented, format!("this device's machine does not do {what} yet"))
}
