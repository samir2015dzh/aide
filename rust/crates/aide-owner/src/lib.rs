//! `internal/owner` in Rust (工单 #320 O1): the owner role of an owner's
//! trusted device (the phone's core, first), with the Go code's data on
//! disk: the same profiles, `owner.db` and keys, which either reads.
//!
//! One module a Go file; `owner.go`, the largest, is split by what it does
//! (`owner` the type and its data, `relay`, `machines`, `features`,
//! `projects`, `clients`, `sessions`). A module still marked "not ported
//! yet" holds what its batch fills in; the [`Owner`] type and its state
//! already have the fields every batch uses.

// The state and keys later batches use are here before their code is:
// until O1.7 wires the local API, much of the crate has no caller yet.
#![allow(dead_code)]

mod botcomms;
mod boundary;
mod cards;
mod clients;
#[cfg(test)]
mod concurrency239;
mod continues;
mod devices;
mod erase;
mod features;
mod forward;
mod grant_icon;
mod held;
mod herlegacy;
mod liveness;
mod localapi;
mod localcli;
/// The seam where this device's own machine plugs in, as aide-session has it.
pub mod localmachine {
    pub use aide_session::seam::*;
}
mod login;
pub mod machinebits;
mod machineonly;
mod machines;
pub use aide_session::machineviews;
pub mod mobile;
mod owner;
mod ownmachine;
mod personas;
mod proc;
mod profiles;
mod projectmerge;
mod projects;
mod push;
mod quota_and_handoff;
mod relay;
mod replica;
mod restart_and_rooms;
mod retired;
mod screens;
use aide_session::sessionlist;
mod sessions;
pub use aide_session::sessionstate;
mod store;
mod todos_and_commands;
mod ulid;
mod wakes;
mod work;
pub use aide_session::workstats;

pub use boundary::parse_boundary;
pub use grant_icon::{grant_image, is_grant_icon};
pub use localapi::{APP_HEADER, Check, LocalBody, LocalHandler, VIEWER_HEADER};
pub use localmachine::{LocalMachine, MachineConfig, MachineEnd, MachineFiles, MachineHost};
pub use owner::{Config, Log, Owner, stderr_log};
pub use personas::{CONTACTS_UNAVAILABLE, contacts_err};
pub use profiles::Device;
pub use retired::{RETIRED_RPCS, retired_rpc};

/// The error the owner's calls answer: a Connect error, as the Go code's
/// (one that is not, there, reaches the apps as `unknown`).
pub type Error = connectrpc::ConnectError;

/// `Result` with [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// An error the Go code makes with `errors.New` or `fmt.Errorf`: no code of
/// its own, which Connect sends as `unknown`. Its message is the text.
pub(crate) fn plain(msg: impl std::fmt::Display) -> Error {
    Error::new(connectrpc::ErrorCode::Unknown, msg.to_string())
}

/// What an error says: its message, as Go's `err.Error()` of a plain error
/// (the code's name for one that has none).
pub fn text(e: &Error) -> String {
    e.message.clone().unwrap_or_else(|| e.code.as_str().to_string())
}

/// Go's `err.Error()` of what Rust holds as e: a connect error's code and
/// message ("unavailable: …"), and only the message of what `plain` made
/// (an error Go never gave a code).
pub fn go_text(e: &Error) -> String {
    match (e.code, e.message.as_deref()) {
        (connectrpc::ErrorCode::Unknown, Some(m)) => m.to_string(),
        (c, None | Some("")) => c.as_str().to_string(),
        (c, Some(m)) => format!("{}: {m}", c.as_str()),
    }
}

/// What a call to the relay through aide-peer failed with, as Go's owner
/// passes it on: the relay's refusals keep their reason; anything else is
/// an error with Go's words and no code.
pub(crate) fn peer_err(e: aide_peer::Error) -> Error {
    match e {
        aide_peer::Error::Refused { reason, message } => {
            aide_peer::reason::new(connectrpc::ErrorCode::Unavailable, &reason, message, &[])
        }
        e => plain(e.to_string()),
    }
}
