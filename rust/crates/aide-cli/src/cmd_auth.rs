//! auth status (auth.go).

use std::time::{Duration, Instant, SystemTime};

use aide_identity::pb::{Grant, TaskVisibility};

use crate::app::{App, VERSION};
use crate::errors::{Class, EXIT_DENIED, EXIT_UNAVAILABLE, Failure, Result};
use crate::flags::go_quote;
use crate::gotime;
use crate::json::Json;
use crate::obj;

/// One step of `auth status`.
struct Check {
    check: &'static str,
    /// ok, warn, fail or skipped.
    status: &'static str,
    detail: String,
    hint: String,
    code: i32,
}

impl Check {
    fn new(check: &'static str) -> Check {
        Check { check, status: "", detail: String::new(), hint: String::new(), code: 0 }
    }

    fn set(&mut self, status: &'static str, detail: impl Into<String>, hint: impl Into<String>, code: i32) {
        (self.status, self.detail, self.hint, self.code) = (status, detail.into(), hint.into(), code);
    }

    fn json(&self) -> Json {
        obj! {"check" => self.check, "status" => self.status, "detail" => &self.detail, "hint" => &self.hint}
    }
}

pub(crate) fn visibility_name(v: i32) -> &'static str {
    if v == TaskVisibility::TASK_VISIBILITY_ALL as i32 { "all" } else { "own" }
}

/// identityAndGrant: this client's identity and grant as the contract
/// shows them.
pub(crate) fn identity_and_grant(a: &App) -> (Json, Json) {
    let g = &a.l().g;
    let id = obj! {"client" => &g.client_label, "client_id" => &g.client_id, "owner_id" => &a.owner_id, "relay" => &a.relay_url, "connect_address" => a.address()};
    let grant = obj! {
        "version" => g.version,
        "machines" => g.machine_ids.clone(),
        "projects" => g.project_ids.clone(),
        "agents" => g.agents.clone(),
        "visibility" => visibility_name(g.task_visibility.to_i32()),
        "max_sessions" => g.max_concurrent_sessions,
        "expires_at" => gotime::ts_json(g.expires_at.as_option()),
        "personal_agent" => aide_identity::personal_agent(g),
    };
    (id, grant)
}

/// grantSummary: a grant in words.
fn grant_summary(g: &Grant) -> String {
    let star = |l: &[String]| l.iter().any(|x| x == "*");
    let machines =
        if star(&g.machine_ids) { "all machines".to_string() } else { format!("{} machines", g.machine_ids.len()) };
    let projects = if star(&g.project_ids) {
        "all projects".to_string()
    } else {
        format!("projects {}", g.project_ids.join(", "))
    };
    let agents = if star(&g.agents) { "all agents".to_string() } else { g.agents.join(", ") };
    let mut parts = vec![
        format!("v{}", g.version),
        format!("{machines}, {projects}"),
        agents,
        format!("sees {} sessions", visibility_name(g.task_visibility.to_i32())),
    ];
    if g.max_concurrent_sessions > 0 {
        parts.push(format!("at most {} sessions", g.max_concurrent_sessions));
    }
    parts.join(" · ")
}

/// refusal: why the relay refused this client ("grant revoked").
fn refusal(err: &Failure) -> String {
    let msg = err.msg.clone();
    match msg.split_once("relay refused admission: ") {
        Some((_, why)) => why.to_string(),
        None => msg,
    }
}

/// A signed difference of times, in seconds.
fn secs_between(later: SystemTime, earlier: SystemTime) -> f64 {
    match later.duration_since(earlier) {
        Ok(d) => d.as_secs_f64(),
        Err(e) => -e.duration().as_secs_f64(),
    }
}

pub(crate) async fn status(a: &mut App) -> Result<()> {
    let (mut id, mut grant, mut relay, mut sync) =
        (Check::new("identity"), Check::new("grant"), Check::new("relay"), Check::new("grant_sync"));
    let mut identity = (Json::Null, Json::Null);
    let skip = |why: &str, cs: &mut [&mut Check]| {
        for c in cs {
            c.set("skipped", why, "", 0);
        }
    };
    match a.load() {
        Err(e) if e.is_class(&Class::NotLoggedIn) => {
            id.set("fail", "not logged in", "run `aide auth login`: with the Aide app logged in on this computer there is nothing to type; elsewhere `aide auth login <your server> --account <account>` logs in with the owner's account and password", EXIT_DENIED);
            skip("not logged in", &mut [&mut grant, &mut relay, &mut sync]);
        }
        Err(e) => {
            id.set(
                "fail",
                format!("cannot read the login stored in : {e}"),
                "run `aide auth logout`, then `aide auth login <server>`",
                EXIT_DENIED,
            );
            skip("no identity", &mut [&mut grant, &mut relay, &mut sync]);
        }
        Ok(()) => {
            let relogin = format!("run `aide auth login {}` to ask the owner again", a.address());
            {
                let g = &a.l().g;
                id.set(
                    "ok",
                    format!("client {} ({}), owner {}", go_quote(&g.client_label), g.client_id, a.owner_id),
                    "",
                    0,
                );
            }
            // The relay may hold a newer grant, so it is asked before the
            // grant is judged.
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            let mut refused = String::new();
            let began = Instant::now();
            let dialed = match tokio::time::timeout_at(deadline, a.dial(false)).await {
                Ok(r) => r,
                Err(_) => Err(aide_peer::Error::Timeout.into()),
            };
            let ms = || format!("{} · {} ms", a.relay_url, began.elapsed().as_millis());
            match dialed {
                Err(e) if e.is_class(&Class::Admission) => {
                    relay.set("ok", ms(), "", 0);
                    refused = format!("refused by the relay: {}", refusal(&e));
                    skip("the relay refused this client", &mut [&mut sync]);
                }
                Err(e) => {
                    relay.set(
                        "fail",
                        format!("{} is unreachable: {e}", a.relay_url),
                        "check the network; if the owner moved the relay, run `aide auth login <new address>`",
                        EXIT_UNAVAILABLE,
                    );
                    skip("relay unreachable", &mut [&mut sync]);
                }
                Ok(c) => {
                    relay.set("ok", ms(), "", 0);
                    let from = match tokio::time::timeout_at(deadline, a.sync_grant(&c)).await {
                        Ok(r) => r,
                        Err(_) => Err(aide_peer::Error::Timeout.into()),
                    };
                    c.close();
                    match from {
                        Err(e) if e.is_class(&Class::Revoked) => {
                            refused = "revoked by the owner".into();
                            sync.set("fail", refused.clone(), "", EXIT_DENIED);
                        }
                        Err(e) => sync.set("warn", format!("could not check for a newer grant: {e}"), "", 0),
                        Ok(0) => sync.set("ok", "up to date", "", 0),
                        Ok(from) => sync.set("ok", format!("updated v{from} → v{}", a.l().g.version), "", 0),
                    }
                }
            }
            identity = crate::cmd_auth::identity_and_grant(a);
            let g = a.l().g.clone();
            let now = SystemTime::now();
            let summary = grant_summary(&g);
            let verr = a.l().trust.verify_grant(&a.grant(), now).err();
            let expires = gotime::of_ts(&g.expires_at);
            let left = secs_between(expires, now);
            let approx = |s: f64| gotime::approx(Duration::from_secs_f64(s.max(0.0)));
            if !refused.is_empty() {
                grant.set("fail", format!("{summary} · {refused}"), relogin, EXIT_DENIED);
            } else if left <= 0.0 {
                grant.set("fail", format!("{summary} · expired {} ago", approx(-left)), relogin, EXIT_DENIED);
            } else if gotime::of_ts(&g.not_before) > now {
                let nb = gotime::format_millis(gotime::of_ts(&g.not_before));
                grant.set(
                    "fail",
                    format!("{summary} · not valid until {} {}", &nb[..10], &nb[11..19]),
                    "check this computer's clock",
                    EXIT_DENIED,
                );
            } else if let Some(e) = verr {
                grant.set("fail", format!("{summary} · invalid: {e}"), relogin, EXIT_DENIED);
            } else if g.expires_at.seconds == aide_identity::NO_EXPIRY_UNIX && g.expires_at.nanos == 0 {
                grant.set("ok", format!("{summary} · doesn't expire"), "", 0);
            } else if left < 7.0 * 24.0 * 3600.0 {
                grant.set(
                    "warn",
                    format!("{summary} · expires in {}", approx(left)),
                    "ask the owner to renew it in the Aide app",
                    0,
                );
            } else {
                grant.set("ok", format!("{summary} · expires in {}", approx(left)), "", 0);
            }
        }
    }
    let checks = [&id, &grant, &relay, &sync];
    let mut err = None;
    if let Some(c) = checks.iter().find(|c| c.status == "fail") {
        let kind = match c.check {
            "identity" => "not_paired",
            "relay" => "unreachable",
            _ => "revoked",
        };
        err = Some(Failure::exit(c.code, kind, format!("{}: {}", c.check, c.detail)).hint(c.hint.clone()));
    }
    let auth = obj! {
        "identity" => identity.0,
        "grant" => identity.1,
        "checks" => Json::Arr(checks.iter().map(|c| c.json()).collect()),
        "home" => "",
        "version" => VERSION,
    };
    a.report(err, vec![("auth".into(), auth)])
}
