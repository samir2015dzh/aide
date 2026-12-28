//! What the owner (aide-owner) and the machine (aide-machine) of the Rust
//! rewrite (工单 #320) share: the seam where a device's own machine plugs
//! into its owner ([`seam`]: Go's `machine.Local` and the parts of
//! `internal/machine` the owner calls), and the pure helpers both sides of
//! a session use (`internal/sessionstate`, the machine's BASIC views and
//! session lists, `internal/workstats`). The owner depends on it, and so
//! does the machine, so neither depends on the other.

pub mod convreport;
pub mod machineviews;
pub mod seam;
pub mod sessionlist;
pub mod sessionstate;
pub mod workstats;

/// The CLI's message boundary and chain checks, which the owner and the
/// machine share (aide-cli has them for the tool commands).
pub use aide_cli::{boundary, msgchain};

use std::time::SystemTime;

pub use seam::{BoxFuture, LocalMachine, MachineConfig, MachineEnd, MachineFiles, MachineHost, not_local};

/// The error the seam's calls answer: a Connect error, as the Go code's
/// (one that is not, there, reaches the apps as `unknown`).
pub type Error = connectrpc::ConnectError;

/// `Result` with [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// How a streaming call hands each message on; an error ends it.
pub type Send<'a, T> = Box<dyn FnMut(T) -> Result<()> + std::marker::Send + 'a>;

/// `machine.KnownClient`: an agent that reached the machine, under which
/// grant and name, and when it last came (None: not recorded, as before it
/// was).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KnownClient {
    pub id: String,
    pub grant_id: String,
    pub label: String,
    pub seen: Option<SystemTime>,
}

/// Declares the `LocalMachine` methods of the machine's unary calls a batch
/// makes in process, each taking and answering the messages of its
/// service's call, with a default that refuses ([`not_local`]).
macro_rules! local_calls {
    ($($(#[$m:meta])* $name:ident($go:literal): $req:ty => $res:ty;)*) => {
        $(
            $(#[$m])*
            fn $name(&self, req: $req) -> $crate::seam::BoxFuture<'_, $crate::Result<$res>> {
                let _ = req;
                Box::pin(async { Err($crate::seam::not_local($go)) })
            }
        )*
    };
}
pub(crate) use local_calls;
