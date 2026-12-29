//! The `aide` command in Rust (Go's internal/cli): [`main`] is the program,
//! which an agent on this computer runs, its login in files both the Go and
//! the Rust one read and write; [`exec`] runs the tool commands (what an
//! agent reaches through the MCP gateway's tools) for credentials the caller
//! holds. Each prints the same text or JSON document as the Go CLI
//! (docs/cli-output.md) and ends with the same exit code.

mod app;
pub mod boundary;
mod chains;
mod cmd_agent;
mod cmd_auth;
mod cmd_automation;
mod cmd_hook;
mod cmd_login;
mod cmd_machine;
mod cmd_message;
mod cmd_projects;
mod cmd_roster;
mod cmd_session;
mod cmd_usage;
mod cmd_wake;
mod cmd_work;
pub mod cobra;
mod commands;
pub mod completion;
pub mod convreport;
mod errors;
mod flags;
pub mod godur;
mod gotime;
mod home;
pub mod json;
mod jsonfile;
mod lang;
#[rustfmt::skip] // made from Go's tables
mod lang_zh;
mod link;
mod local;
pub mod msgchain;
mod out;
mod owner_app;
mod peer;
pub mod public;
mod run;
pub mod sessionstate;
mod sys;
mod term;
mod text;
mod views;
pub mod zone;

pub use app::{Adopted, ExecOptions, Identity, InboxRegistered, Update, VERSION};
pub use cmd_agent::SignIn;
pub use flags::{Tool, ToolParam, tools};
pub use peer::Peer;
pub use run::{exec, main};
