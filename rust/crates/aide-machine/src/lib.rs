//! `internal/machine` in Rust (工单 #320 M): the execution machine, with the
//! Go code's data on disk (`aided.db`, its keys and files), which either
//! reads.
//!
//! One module a Go file, as far as each batch has ported it. M1.1 has the
//! store (every table and Go's migrations), the writer, the configuration
//! file, agent defaults, grants, the tool gate, titles, views, workspace
//! roots, project names, GitHub repositories and prompt expansion; the
//! [`Machine`] type with the fields and the slots later batches fill. M1.3
//! opens the machine (its key, owner, name, revocations), logs it in,
//! checks its agents and health, reports its status, and runs it: its
//! connection to the relay, the tunnels it serves there and on the local
//! door, and its control socket.
//!
//! Seams for the batches after it (docs: the M plan):
//! - each wave-3 batch keeps its state in its own `mX_Y_state.rs`, held in
//!   the slot of [`Machine`] named after it;
//! - `ownerseam.rs` has one section per owner batch's part of the
//!   `LocalMachine` trait;
//! - services go in one `services_<batch>.rs` a batch, and stand-ins for
//!   what a later batch ports in `pending_<batch>.rs`, which that batch
//!   removes;
//! - the `mod` lines below are only ever appended to, a batch at a time.

// Until the aided bin (M1.7) and the service dispatch (M1.5) call it, much
// of the crate has no caller yet.
#![allow(dead_code)]

// M1.1
mod config;
mod defaults;
mod expand;
mod gate;
mod grants;
mod machine;
mod ownerseam;
mod projectname;
mod repo;
mod roots;
mod services_m11;
mod store;
mod titles;
mod views;
mod workcount;
mod writer;
// M1.1: the stand-ins later batches replace.
mod audit;
mod erase;
pub use erase::{erase, erase_her, her_data, remove_except};
mod pending_m22;
mod pending_m24;
mod pending_m26;
// M1.1: the state slots of the wave-3 batches (`Machine`'s fields).
mod m3_1_state;
mod m3_2_state;
mod m3_3_state;
mod m3_4_state;
mod m3_5_state;
mod m3_6_state;
mod m3_7_state;
mod m4_1_state;
mod m4_2_state;
// M1.3
mod checks;
mod control;
mod health;
mod link;
mod localdoor;
mod login;
mod open;
mod ops;
mod revoke;
mod selfupdate;
mod services_m13;
// M1.4
mod background;
mod chains;
mod interruptions;
mod kickoff;
mod message;
mod receiptack;
mod sessionmeta;
mod sessions;
// M1.4: the stand-ins later batches replace.
mod pending_m51;
// M1.5
mod services_m15;
// M1.6
mod drafts;
mod outputs;
mod services_m16;
mod shown;
// M1.6b
mod agentsteady;
// M5.2
mod agysessions;
mod services_m52;
// M3.4
mod archivesync;
mod handoff;
mod rescue;
mod restart;
mod services_m34;
mod workspace;
mod workspacereq;
// M3.7
mod clisessions;
mod held;
mod herlegacy;
mod ignore;
mod miniassistant;
mod projectmerge;
mod resources;
mod services_m37;
mod sessionlist;
mod sessiontools;
mod setup;
mod todos;
// M3.3
mod checkpoints;
mod continues;
mod diffbinary;
mod fork;
mod inplacediff;
mod rollbackplan;
mod services_m33;
// M3.1
mod letters;
mod roommove;
mod roomresend;
mod rooms;
mod rooms_modes;
mod roomwatch;
mod services_m31;
// M3.2
mod roomcheck;

pub use aide_cli::public::{host_label, owner_gone};
pub use checks::{AGENTS_FRESH, AGENTS_ONCE, Checked, wait_checked};
pub use config::{
    CONFIG_VERSION, ConfigAgentDefaults, ConfigChange, ConfigCustomAgent, ConfigEnv, ConfigError, ConfigFile,
    ConfigProject, ConfigResult,
};
pub use control::{Check, CheckAgent, CheckHer, CheckPower, Roots, control_request, power_line};
pub use link::ERR_ERASED;
pub use login::relay_info;
pub use machine::{Config, Log, Machine, Providers, stderr_log};
pub use open::{clean_name, key_path, retire, sanitize_name};
pub use ownerseam::{Host, Local};
pub use projectname::folder_is_project;
pub use roots::{OUTSIDE_ROOTS_REASON, is_outside_roots};
pub use selfupdate::Updater;
pub use sessions::Limits;
pub use store::{Project, SessionRow, Store};

/// The error the machine's calls answer: a Connect error, as the Go code's
/// (one that is not, there, reaches its clients as `unknown`).
pub type Error = connectrpc::ConnectError;

/// `Result` with [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// An error the Go code makes with `errors.New` or `fmt.Errorf`: no code of
/// its own, which Connect sends as `unknown`. Its message is the text.
pub(crate) fn plain(msg: impl std::fmt::Display) -> Error {
    Error::new(connectrpc::ErrorCode::Unknown, msg.to_string())
}

/// `cerr`: a Connect error with code and the message.
pub(crate) fn cerr(code: connectrpc::ErrorCode, msg: impl Into<String>) -> Error {
    Error::new(code, msg)
}

/// What an error says: its message, as Go's `err.Error()` of a plain error
/// (the code's name for one that has none).
pub fn text(e: &Error) -> String {
    e.message.clone().unwrap_or_else(|| e.code.as_str().to_string())
}

/// Go's `err.Error()` of what Rust holds as e: a connect error's code and
/// message ("invalid_argument: …"), and only the message of what `plain`
/// made (an error Go never gave a code).
pub fn go_text(e: &Error) -> String {
    match (e.code, e.message.as_deref()) {
        (connectrpc::ErrorCode::Unknown, Some(m)) => m.to_string(),
        (c, None | Some("")) => c.as_str().to_string(),
        (c, Some(m)) => format!("{}: {m}", c.as_str()),
    }
}

/// JSON as Go's `json.Marshal` writes it: aide-cli's encoder (Go's order,
/// numbers and escapes) with HTML's characters escaped as Go escapes them.
pub(crate) fn go_json(j: &aide_cli::json::Json) -> String {
    j.compact().replace('<', "\\u003c").replace('>', "\\u003e").replace('&', "\\u0026")
}

/// A time as Go's JSON writes it (`time.RFC3339Nano`), in UTC.
pub(crate) fn go_time_json(t: std::time::SystemTime) -> String {
    jiff::Timestamp::try_from(t).map(|ts| ts.to_string()).unwrap_or_default()
}

/// A time Go's JSON wrote (RFC 3339, any offset).
pub(crate) fn parse_go_time(s: &str) -> Option<std::time::SystemTime> {
    s.parse::<jiff::Timestamp>().ok().map(std::time::SystemTime::from)
}

// M3.6: news, insights, pull requests, the messages MCP, work.
mod feed;
mod insights;
pub mod messagemcp;
mod news;
mod newsoutbox;
mod pullrequest;
mod receipts277;
#[cfg(test)]
mod tests_m36;
mod work;

// The store against Go's: tests/gostore.rs, inside the crate for the
// store's internals.
#[cfg(test)]
#[path = "../tests/gostore.rs"]
mod gostore;

// M3.5: automations, hooks, questions, notices, auto-allow.
mod autoallow;
mod automationruns;
mod automations;
mod hooks;
mod notify;
mod questions;
mod services_m35;

// M4.2: usage, accounts, logins, agent updates.
mod accountusage;
mod agentaccounts;
mod agentlogin;
mod agentupdate;
mod burnmonitor;
mod claudeusage;
mod m4_2_status;
mod passive;
mod services_m42;
#[cfg(test)]
mod tests_m42;

// M4.1: quota warm-up and recovery, the prompt cache's warm-up.
mod cachewarm;
mod quotarecovery;
mod quotareset;
mod quotawarm;
mod services_m41;
#[cfg(test)]
mod tests_m41;
// M2.6, the machine's side: paused, hidden, filed as, client names.
mod agentsettings;
// M5.3: DSH's own sessions, taking one over, the Aide plugin in DSH Desktop.
mod dsharchive;
mod dshattach;
pub mod dshbridge;
pub mod dshbridgeinstall;
pub mod dshbridgeoffline;
mod dshinstall;
mod dshmail;
pub mod dshnative;
mod dshoffline;
mod dshoutdated;
mod dshsessions;
mod dshtakeover;
mod dshtidy;
mod services_m53;

// M6.1: a custom agent's secrets in Windows' credential store (DPAPI);
// used by customagents (M2.6).
#[allow(dead_code)]
mod agentsecrets;

// M6.2: macOS: the user's processes, the names of apps, a custom agent's
// secrets in the login keychain.
#[cfg(target_os = "macos")]
#[allow(dead_code)]
mod agentsecrets_darwin;
#[cfg(any(target_os = "macos", test))]
mod appname_darwin;
#[cfg(target_os = "macos")]
mod health_darwin;
