//! agent login (agent.go): signing a coding agent of this computer in.

use std::io::Write;

use futures_util::future::BoxFuture;

use crate::app::App;
use crate::errors::{EXIT_USAGE, Failure, Result};
use crate::flags::Parsed;

/// Signs Antigravity's ACP server in with a method, what the server prints
/// (a sign-in link) going out as it does; the program's, for this library
/// drives no agents. Once stop resolves it gives up, the server stopped.
pub type SignIn = for<'a> fn(
    method: &'a str,
    output: &'a mut (dyn Write + Send),
    stop: BoxFuture<'a, ()>,
) -> BoxFuture<'a, Result<(), String>>;

pub(crate) async fn login(a: &mut App, p: &Parsed) -> Result<()> {
    const OTHERS: &str = "agent login supports antigravity; use other agents' own login commands";
    let (Some("antigravity"), Some(sign_in)) = (p.args.first().map(String::as_str), a.sign_in) else {
        return Err(Failure::fail(EXIT_USAGE, OTHERS));
    };
    a.note("Follow the Antigravity sign-in link below. Press Ctrl+C to cancel.");
    let stop = a.stop.clone();
    let _held = stop.hold();
    let given_up = Box::pin(stop.token.cancelled());
    sign_in(&p.str("method"), &mut a.noted(), given_up).await.map_err(Failure::plain)?;
    if a.text() {
        a.say("Antigravity ACP signed in. Aide can now start its sessions.");
        return Ok(());
    }
    a.report(None, vec![("agent".into(), "antigravity".into()), ("authenticated".into(), true.into())])
}
