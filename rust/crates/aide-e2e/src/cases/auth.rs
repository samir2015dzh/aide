use std::time::{Instant, UNIX_EPOCH};

use aide_e2e::*;

/// Walks an agent's pairing over its life with real binaries: checking it,
/// the owner changing and revoking the grant, the relay going away, asking
/// again without any flag, another owner's address, and forgetting the
/// pairing.
pub fn TestAuth(t: &T) {
    let w = OwnerMac::fake(t);
    let bot = |args: &[&str]| w.cli(MINUTE, args);
    let fresh = [format!("AIDE_HOME={}", join(&[&w.tmp, "fresh"]))];
    let fresh = |args: &[&str]| w.cli_as(&fresh, MINUTE, args);
    let status = ["auth", "status"];
    let status_json = ["auth", "status", "-o", "json"];
    let has = |r: &Out, what: &str, want: &[&str]| {
        for x in want {
            if !r.both().contains(x) {
                fatal!(t, "{what}: no {x:?} in\n{}", r.both());
            }
        }
    };

    // Not paired: status says so and how to pair; logout has nothing to do.
    let r = fresh(&status).must(t, "status, not paired", 3, &[]);
    has(&r, "status, not logged in", &["✗ identity", "not logged in", "aide auth login", "- relay"]);
    let st = json_doc(t, &fresh(&status_json));
    if st["ok"] != false || check(&st, "identity") != "fail" || check(&st, "relay") != "skipped" {
        fatal!(t, "status json, not paired: {st}");
    }
    has(&fresh(&["auth", "logout"]).must(t, "logout, not paired", 0, &[]), "logout, not paired", &["Not logged in"]);
    fresh(&["auth", "login", &w.addr, "--name", &"x".repeat(65)]).must(t, "a long name", 2, &[]);

    // Paired: every check passes, in words a person reads. Approved without
    // a lifetime, the grant doesn't expire (WO #3).
    let r = bot(&status).must(t, "status", 0, &[]);
    let want = [
        "✓ identity",
        r#"client "bot""#,
        "✓ grant",
        "all machines",
        "doesn't expire",
        "✓ relay",
        "✓ grant sync",
        "up to date",
    ];
    has(&r, "status", &want);
    if r.stdout.contains("expires in") {
        fatal!(t, "a long-lived grant counts days:\n{}", r.stdout);
    }
    let st = json_doc(t, &bot(&status_json));
    let identity = &st["auth"]["identity"];
    if st["ok"] != true || st["exit_code"] != 0 || identity["connect_address"] != *w.addr || identity["client"] != "bot"
    {
        fatal!(t, "status json: {st}");
    }

    // Logging in again checks with the relay and does nothing.
    let login = ["auth", "login", &w.addr];
    let r = bot(&login).must(t, "login again", 0, &[]);
    if r.stdout.contains("Pairing code") {
        fatal!(t, "login again: {r:?}");
    }
    has(&r, "login again", &["Already logged in"]);
    // The old spelling still works but is not offered; whoami and --force
    // are gone.
    bot(&["login", &w.addr]).must(t, "old login", 0, &["Already logged in"]);
    let help = bot(&["--help"]).stdout;
    if !help.contains("auth") || help.contains("whoami") || help.contains("\n  login") {
        fatal!(t, "help: {help}");
    }
    bot(&["whoami"]).must(t, "whoami", 2, &[]);
    bot(&["auth", "login", &w.addr, "--force"]).must(t, "--force", 2, &[]);

    // The owner narrows the grant and shortens it: status picks the new one
    // up, and warns that it ends soon.
    let clients = || w.app().list_clients(Default::default()).or_fatal(t, "clients").clients;
    let cs = clients();
    if cs.len() != 1 {
        fatal!(t, "clients: {cs:?}");
    }
    let grant_id = cs[0].grant_id.clone();
    let update = |ttl_days| {
        let spec = lv1::GrantSpec { label: "bot".into(), ttl_days, ..Default::default() };
        let req = lv1::UpdateClientRequest { grant_id: grant_id.clone(), spec: spec.into(), ..Default::default() };
        w.app().update_client(req).or_fatal(t, "update the grant");
    };
    let status_says = |what: &str, says: &str| {
        let mut r = Out::default();
        eventually(t, secs(30), what, || {
            r = bot(&status);
            r.stdout.contains(says)
        });
        r.must(t, what, 0, &[])
    };
    update(3);
    let r = status_says("updated grant", "updated v1 → v2");
    has(&r, "status, short grant", &["! grant", "expires in 3 days", "renew"]);
    let st = json_doc(t, &bot(&status_json));
    if st["auth"]["grant"]["version"] != 2 || check(&st, "grant") != "warn" || check(&st, "grant_sync") != "ok" {
        fatal!(t, "status json, short grant: {st}");
    }

    // The owner makes it long-lived again, as Access → Make long-lived does:
    // no new pairing, and the next status says it doesn't expire.
    update(0);
    let r = status_says("long-lived grant", "updated v2 → v3");
    has(&r, "status, long-lived again", &["✓ grant", "doesn't expire"]);
    let cs = clients();
    let no_expiry = UNIX_EPOCH + secs(aide_identity::NO_EXPIRY_UNIX as u64);
    if cs.len() != 1 || cs[0].spec.ttl_days != 0 || time_of(&cs[0].expires_at) != no_expiry {
        fatal!(t, "listed long-lived: {cs:?}");
    }
    let projects = ["project", "list"];
    bot(&projects).must(t, "projects with the long-lived grant", 0, &["owner-mac/demo"]);

    // The relay goes away: what is known locally still shows.
    w.relay().stop();
    let began = Instant::now();
    let r = bot(&status).must(t, "status, relay down", 4, &[]);
    if began.elapsed() > secs(20) {
        fatal!(t, "status, relay down, took {:?}", began.elapsed());
    }
    has(&r, "status, relay down", &["✓ identity", "✓ grant", "doesn't expire", "✗ relay", "- grant sync"]);
    w.start_relay();

    // Revoked: status says so and gives the command that asks again, and so
    // does any other command.
    let again = format!("aide auth login {}", w.addr);
    let req = lv1::RevokeClientRequest { grant_id: grant_id.clone(), ..Default::default() };
    w.app().revoke_client(req).or_fatal(t, "revoke");
    let mut r = Out::default();
    eventually(t, secs(30), "revocation seen", || {
        r = bot(&status);
        r.code == 3
    });
    has(&r, "status, revoked", &["✗ grant", "revoked", &again]);
    if r.stdout.contains("renew") {
        fatal!(t, "a revoked grant is not to be renewed:\n{}", r.stdout);
    }
    bot(&projects).must_err(t, "projects, revoked", 3, &[&again]);

    // Asking again needs no flag: login sees the revocation and pairs anew.
    let l = start(t, "login again", &concat(&w.cli_env, &login_env()), &w.program("aide"), &login);
    if l.wait(t, secs(30)) != 0 || !l.output().contains("aide project list") {
        fatal!(t, "login after revocation: {}", l.output());
    }
    // The machine reconnects to the restarted relay on its own.
    eventually(t, secs(30), "projects after pairing again", || {
        let r = bot(&projects);
        r.code == 0 && r.stdout.contains("owner-mac/demo")
    });
    bot(&status).must(t, "status after pairing again", 0, &["✓ grant"]);

    // Another server is refused while logged in to this one.
    let r = bot(&["auth", "login", "http://127.0.0.1:1"]).must(t, "login, other server", 2, &[]);
    has(&r, "login, other server", &["already logged in", "aide auth logout"]);

    // Logout forgets the key and the grant, and says the owner still lists
    // the agent until they revoke it.
    has(&bot(&["auth", "logout"]).must(t, "logout", 0, &[]), "logout", &["bot", "revoke"]);
    for f in ["client.key", "state.json"] {
        if exists(&join(&[&w.tmp, "agent", f])) {
            fatal!(t, "{f} is there after logout");
        }
    }
    bot(&projects).must_err(t, "projects after logout", 3, &["aide auth login"]);
}

/// The status of a check in `auth status -o json`.
fn check<'a>(doc: &'a Value, name: &str) -> &'a str {
    let checks = doc["auth"]["checks"].as_array();
    let c = checks.and_then(|l| l.iter().find(|c| c["check"] == name));
    c.and_then(|c| c["status"].as_str()).unwrap_or_default()
}
