//! The `aide` command's tool commands in Rust (Go's internal/cli): what an
//! agent runs through the MCP gateway's tools, for credentials the caller
//! holds. Each prints the same JSON document as the Go CLI (docs/cli-output.md)
//! and ends with the same exit code.

mod app;
mod boundary;
mod cmd_auth;
mod cmd_machine;
mod cmd_message;
mod cmd_projects;
mod cmd_roster;
mod cmd_session;
mod commands;
mod errors;
mod flags;
pub mod godur;
mod gotime;
pub mod json;
mod msgchain;
mod peer;
mod public;
mod views;

pub use app::{Adopted, ExecOptions, Identity, InboxRegistered, VERSION};
pub use flags::{Tool, ToolParam, tools};
pub use peer::Peer;

use errors::{EXIT_USAGE, Failure};
use flags::ParseError;

/// AIDE_<name>, else the old name's (internal/brandenv).
pub(crate) fn env(name: &str) -> Option<String> {
    ["AIDE_", "HERMESH_"].iter().find_map(|p| std::env::var(format!("{p}{name}")).ok().filter(|v| !v.is_empty()))
}

/// Runs one command (args without "aide", e.g. "session", "get", "s_..."),
/// for opts.identity, with JSON output: the command's document and its exit
/// code.
pub async fn exec(opts: ExecOptions, args: &[String]) -> (String, i32) {
    let mut args = args.to_vec();
    let at = args.iter().position(|a| a == "--").unwrap_or(args.len());
    args.insert(at, "--output=json".into());
    let mut a = app::App::new(opts);
    let r = run(&mut a, &args).await;
    match r {
        Ok(()) => (a.out, errors::EXIT_OK),
        Err(e) => {
            let out = if e.is_reported() { a.out.clone() } else { app::write_doc(Some(&e), a.as_field()) };
            (out, e.exit_code())
        }
    }
}

async fn run(a: &mut app::App, args: &[String]) -> errors::Result<()> {
    let p = match flags::parse(args) {
        Ok(p) => p,
        Err(ParseError::Flag(e)) => return Err(Failure::fail(EXIT_USAGE, e)),
        Err(ParseError::Command(e)) => return Err(usage(e)),
    };
    a.pre_run(&p)?;
    if let Some(e) = p.missing_required() {
        return Err(usage(e));
    }
    match p.cmd.path {
        ["auth", "status"] => cmd_auth::status(a).await,
        ["project", "list"] => cmd_projects::project_list(a, &p).await,
        ["agent", "list"] => cmd_projects::agent_list(a, &p).await,
        ["machine", "exec"] => cmd_machine::exec(a, &p).await,
        ["session", "start"] => cmd_session::start(a, &p).await,
        ["session", "get"] => cmd_session::get(a, &p).await,
        ["session", "wait"] => cmd_session::wait(a, &p).await,
        ["session", "list"] => cmd_session::list(a, &p).await,
        ["session", "events"] => cmd_session::events(a, &p).await,
        ["session", "answer"] => cmd_session::answer(a, &p).await,
        ["session", v @ ("interrupt" | "archive" | "unarchive")] => cmd_session::verb(a, &p, v).await,
        ["session", "rollback"] => cmd_session::rollback(a, &p).await,
        ["session", "fork"] => cmd_session::fork(a, &p).await,
        ["session", "diff"] => cmd_session::diff(a, &p).await,
        ["session", "insights"] => cmd_session::insights(a, &p).await,
        ["session", "push"] => cmd_session::push(a, &p).await,
        ["message", "send"] => cmd_message::send(a, &p).await,
        ["message", "list"] => cmd_message::list(a, &p).await,
        ["message", "ack"] => cmd_message::ack(a, &p).await,
        ["message", "status"] => cmd_message::status(a, &p).await,
        ["message", "contacts"] => cmd_message::contacts(a, &p).await,
        ["roster"] => cmd_roster::roster(a, &p).await,
        path => Err(Failure::fail(errors::EXIT_GENERIC, format!("aide {}: not in this build yet", path.join(" ")))),
    }
}

/// What Go's execute makes of cobra's errors: "unknown command", "accepts
/// …" and "required flag" are usage errors, the rest stay as they are.
fn usage(e: String) -> Failure {
    if e.contains("unknown command") || e.contains("accepts") || e.contains("required flag") {
        Failure::exit(EXIT_USAGE, "usage", e)
    } else {
        Failure::plain(e)
    }
}
