//! auth login and logout (auth.go, login.go, applogin.go): with the owner's
//! account and password, or through the Aide app logged in on this computer
//! (work order #39, docs/accounts.md §3.1).

use std::time::{Duration, SystemTime};

use aide_base::connaddr;
use aide_proto::aide::local::v1::{IssueLocalClientGrantRequest, RevokeClientRequest};
use aide_proto::aide::relay::v1::{JoinKind, Joiner};
use buffa::EnumValue;

use crate::app::{App, VERSION};
use crate::cmd_auth::{identity_and_grant, refusal};
use crate::errors::{Class, EXIT_UNAVAILABLE, EXIT_USAGE, Failure, Result};
use crate::flags::{Parsed, go_quote};
use crate::json::Json;
use crate::{obj, owner_app, public, term};

/// The longest name the server takes.
const MAX_LABEL: usize = 64;

pub(crate) async fn login(a: &mut App, p: &Parsed) -> Result<()> {
    let arg = p.args.first().cloned().unwrap_or_default();
    let (name, account, from_stdin) = (p.str("name"), p.str("account"), p.bool("password-stdin"));
    if p.bool("from-app")
        || (arg.is_empty()
            && aide_base::brandenv::get("SERVER").is_empty()
            && account.is_empty()
            && !from_stdin
            && owner_app::logged_in().await.is_some())
    {
        return app_login(a, name).await;
    }
    account_login(a, &arg, account, name, from_stdin).await
}

fn check_label(name: &str) -> Result<()> {
    if name.len() > MAX_LABEL {
        return Err(Failure::fail(EXIT_USAGE, format!("--name is {} bytes long; at most {MAX_LABEL}", name.len())));
    }
    Ok(())
}

/// The name asked for, else the one it had, else this computer's.
fn label(name: String, previous: String) -> String {
    [name, previous].into_iter().find(|n| !n.is_empty()).unwrap_or_else(|| public::host_label("client@"))
}

/// What a login says as it goes on: on stdout, or beside the document.
fn progress(a: &App, line: impl AsRef<str>) {
    if a.text() { a.say(line) } else { a.note(line) }
}

/// Its inbox, so that news and messages can reach it from now on.
async fn open_inbox(a: &App) {
    if let Ok(c) = a.dial(false).await {
        if let Err(e) = a.register_inbox(&c).await {
            a.warn(format!("warning: registering this agent's inbox: {e}"));
        }
        c.close();
    }
}

/// accountLogin logs this agent in to the owner's server with the account
/// and password (docs/accounts.md): the server signs its grant itself, to
/// every machine, project and coding agent, its own tasks, until revoked.
async fn account_login(a: &mut App, arg: &str, account: String, name: String, from_stdin: bool) -> Result<()> {
    let server = connaddr::server(arg);
    if server.is_empty() {
        return Err(Failure::fail(EXIT_USAGE, connaddr::ERR_NO_SERVER));
    }
    let (relay_url, _) = connaddr::parse_any(&server).map_err(|e| Failure::fail(EXIT_USAGE, e))?;
    check_label(&name)?;
    let (done, previous) = already_paired(a, &relay_url, "").await?;
    if done {
        return logged_in(a);
    }
    let mut account = account;
    if account.is_empty() {
        account = aide_base::brandenv::get("ACCOUNT");
    }
    if account.is_empty() {
        account = term::ask(a, "Account: ").await?;
    }
    let password = term::password(a, from_stdin).await?;
    let key = a.load_key()?;
    let name = label(name, previous);
    let j = Joiner {
        kind: EnumValue::from(JoinKind::JOIN_KIND_AGENT),
        public_key: aide_identity::marshal_public_key(&aide_identity::Signer::public(&key)),
        label: name.clone(),
        hostname: public::hostname(),
        platform: public::platform(),
        ..Default::default()
    };
    let res = public::log_in_to(&public::public_client(&a.connector, &relay_url), &account, &password, &j)
        .await
        .map_err(|e| Failure::fail(EXIT_UNAVAILABLE, format!("logging in: {}", public::go_text(&e))))?;
    let grant = res.credential.as_option().cloned().unwrap_or_default();
    a.joined(key, &relay_url, &res.owner_id, res.root_chain.as_option(), &grant)?;
    open_inbox(a).await;
    progress(
        a,
        format!(
            "Logged in to {} as {}. Run `aide project list` to see where it can work.",
            res.account,
            go_quote(&name)
        ),
    );
    for line in CHECKLIST {
        progress(a, line);
    }
    logged_in(a)
}

/// appLogin logs this agent in through the app (--from-app, or login with
/// no server while the app here is logged in): the app is asked, over its
/// local socket, for a grant for this agent's own key. It is still an agent
/// of its own, revocable on its own.
async fn app_login(a: &mut App, name: String) -> Result<()> {
    let Some((c, st)) = owner_app::logged_in().await else {
        return Err(Failure::exit(
            EXIT_UNAVAILABLE,
            "unavailable",
            "the Aide app on this computer is not running, or not logged in",
        )
        .hint("open the Aide app and log in, or log in with the account: `aide auth login <your server> --account <account>`"));
    };
    check_label(&name)?;
    let (done, previous) = already_paired(a, &st.relay_url, &st.owner_id).await?;
    if done {
        return logged_in(a);
    }
    let key = a.load_key()?;
    let name = label(name, previous);
    let req = IssueLocalClientGrantRequest {
        public_key: aide_identity::marshal_public_key(&aide_identity::Signer::public(&key)),
        label: name.clone(),
        ..Default::default()
    };
    let res = c
        .issue_local_client_grant(req)
        .await
        .map_err(|e| {
            Failure::fail(
                EXIT_UNAVAILABLE,
                format!("logging in through the Aide app: {}", e.message.unwrap_or_default()),
            )
        })?
        .into_owned();
    let grant = res.grant.as_option().cloned().unwrap_or_default();
    a.joined(key, &res.relay_url, &res.owner_id, res.root_chain.as_option(), &grant)?;
    open_inbox(a).await;
    progress(
        a,
        format!(
            "Logged in to {} through the Aide app on this computer, as {}: no password needed. Run `aide project list` to see where it can work.",
            res.account,
            go_quote(&name)
        ),
    );
    logged_in(a)
}

/// alreadyPaired tells login whether there is nothing to do: this agent is
/// logged in to that owner and the server still admits it. Logging in to
/// another owner needs a logout first. When the agent logs in again, the
/// name it had comes too.
async fn already_paired(a: &mut App, relay_url: &str, owner_id: &str) -> Result<(bool, String)> {
    match a.load() {
        Ok(()) => {}
        Err(e) if e.is_class(&Class::NotLoggedIn) => return Ok((false, String::new())),
        Err(e) => {
            return Err(Failure::exit(
                EXIT_USAGE,
                "invalid_state",
                format!("cannot read the login stored in {} ({e})", a.home.dir),
            )
            .hint("run `aide auth logout`, then log in again"));
        }
    }
    let previous = a.l().g.client_label.clone();
    // Asked whatever the owner logged in to now: logging in names the
    // server and the account, not the owner, and a server set up again
    // after erasing everything has a new owner at the same address.
    if public::owner_gone(&a.connector, &a.relay_url, &a.owner_id).await {
        // The owner erased everything, or was reset: nothing to keep, pair
        // with the new one.
        progress(
            a,
            format!(
                "The previous owner {} is gone from its server (it erased everything); logging in to the new one.",
                a.owner_id
            ),
        );
        a.forget()?;
        return Ok((false, previous));
    }
    if (!owner_id.is_empty() && owner_id != a.owner_id) || (owner_id.is_empty() && relay_url != a.relay_url) {
        return Err(Failure::exit(
            EXIT_USAGE,
            "invalid_state",
            format!("already logged in to owner {} ({})", a.owner_id, a.address()),
        )
        .hint("run `aide auth logout` first to log in to another owner"));
    }
    if relay_url != a.relay_url {
        return Ok((false, previous)); // the owner's relay moved
    }
    // A login that no longer works is replaced by a new agent with a new
    // key; the owner keeps the old one revoked.
    if let Err(e) = a.l().trust.verify_grant(&a.grant(), SystemTime::now()) {
        progress(a, format!("The grant is no longer valid ({e}); logging in again as a new client."));
        a.forget()?;
        return Ok((false, previous));
    }
    match a.connect(|_| Vec::new()).await {
        Ok((c, _)) => {
            c.close();
            progress(
                a,
                format!(
                    "Already logged in to owner {} as {}. Run `aide auth status` for details.",
                    a.owner_id,
                    go_quote(&a.l().g.client_label)
                ),
            );
            Ok((true, previous))
        }
        Err(e) if e.is_class(&Class::Revoked) || e.is_class(&Class::Admission) => {
            progress(
                a,
                format!("The owner no longer admits this client ({}); logging in again as a new client.", refusal(&e)),
            );
            a.forget()?;
            Ok((false, previous))
        }
        Err(e) => {
            Err(Failure::fail(EXIT_UNAVAILABLE, format!("cannot reach the server to check the current login: {e}")))
        }
    }
}

/// loggedIn ends a login: in JSON mode the document with the login.
fn logged_in(a: &mut App) -> Result<()> {
    if a.text() {
        return Ok(());
    }
    let (identity, grant) = identity_and_grant(a);
    let auth = obj! {
        "identity" => identity, "grant" => grant, "checks" => Json::Arr(Vec::new()), "home" => &a.home.dir,
        "version" => VERSION,
    };
    a.report(None, vec![("auth".into(), auth)])
}

pub(crate) async fn logout(a: &mut App) -> Result<()> {
    let paired = a.load().is_ok();
    let mut revoked = false;
    if paired {
        match revoke_through_app(a).await {
            Ok(r) => revoked = r,
            Err(e) => a.note(format!("warning: the Aide app could not revoke this client: {e}")),
        }
    }
    let removed = a.forget()?;
    if !a.text() {
        let id = if paired { identity_and_grant(a).0 } else { Json::Null };
        return a.report(
            None,
            vec![("logout".into(), obj! {"removed" => removed, "revoked" => revoked, "identity" => id})],
        );
    }
    if !removed {
        a.say("Not logged in: nothing to forget.");
    } else if paired {
        let (client, id) = (go_quote(&a.l().g.client_label), &a.l().g.client_id);
        a.say(if revoked {
            format!(
                "Logged out: the Aide app revoked client {client} ({id}), and its key and grant here are forgotten."
            )
        } else {
            format!(
                "Forgot this client's key and grant. Owner {} still lists client {client} ({id}) until they revoke it in the Aide app or the console.",
                a.owner_id
            )
        });
    } else {
        a.say(format!("Removed the login files in {}.", a.home.dir));
    }
    Ok(())
}

/// revokeThroughApp has the app here revoke this agent's grant, when the
/// app answers and is the same owner's: logging out ends the agent, not
/// only its files here. It says whether it did.
async fn revoke_through_app(a: &App) -> std::result::Result<bool, String> {
    let Some((c, st)) = owner_app::logged_in().await else { return Ok(false) };
    if st.owner_id != a.owner_id {
        return Ok(false);
    }
    let call = c.revoke_client(RevokeClientRequest { grant_id: a.l().g.grant_id.clone(), ..Default::default() });
    match tokio::time::timeout(Duration::from_secs(30), call).await {
        Ok(Ok(_)) => Ok(true),
        Ok(Err(e)) => Err(e.message.unwrap_or_default()),
        Err(_) => Err("context deadline exceeded".into()),
    }
}

const CHECKLIST: [&str; 4] = [
    "Onboarding checklist (setup is NOT complete until both keepalive and push/inbox watching are wired and verified; keepalive alone without listening for pushes does not count as connected):",
    "  1. Keepalive & token discipline: keep an MCP session open and send a request at least every 5 minutes (MCP ping or any tool call; each keeps you online for 10 minutes), or keep periodic CLI activity running. Over MCP the access token lasts 1 hour (expires_in=3600) and refresh tokens rotate on every use: once less than 5 minutes are left before expires_at, refresh it and reopen the session (and push subscription); allow only one refresher per token store (if multiple processes share a store, take an exclusive lock and re-read the latest stored token before refreshing so a rotation race never revokes the whole token family); reset your reconnect backoff when a connection succeeds.",
    "  2. Push & inbox watching, the first your platform can do (declare which): first choice, a doorbell via `aide message wake` (a webhook-woken routine, or a daemon/gateway with a reachable HTTPS endpoint), or equally over MCP 2026-07-28+, subscribe to messages.push.uri from aide_status (subscriptions/listen) to receive notifications/resources/updated within seconds for incoming messages and session turn completions, keeping polling only as a 5–15 minute fallback; else internal cron calling `aide message list`; last resort, for a session-based platform, an external poll hook calling `aide message list` and waking on unseen ids. Acknowledge handled items with `aide message ack` (--held for owner-held items). Turning polling off must not turn handling off: a job your doorbell runs stays enabled, with only its schedule off.",
    "  3. Acceptance: done only when the owner sends a real message from the Aide app and you are woken within seconds, pick it up, reply and `aide message ack` it without reminders elsewhere. Showing online, a taken status or a 202 from your endpoint do not count; check again this way after changing any keepalive, push, wake or schedule setting.",
];
