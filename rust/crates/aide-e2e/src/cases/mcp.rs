use aide_e2e::http::{ask, get, param, post_json, query};
use aide_e2e::mcp::{McpSession, OauthApp, mcp_address, mcp_request_status};
use aide_e2e::*;
use mv1::ExecOutcome;

use crate::cases::mcp_attach::check_attach;
use crate::cases::mcp_descriptions::check_descriptions;

/// The MCP gateway of a relay serving MCP, as an agent product (Claude,
/// ChatGPT) reaches it:
///   - the consent page connects the app with the owner's account and
///     password, at once, no one approving; a wrong password connects
///     nothing;
///   - the tools are the CLI's commands and answer with its documents, and
///     the connection sees sessions others started but steers only its own;
///   - refresh rotates tokens; a code used twice is refused;
///   - the app disconnecting (RFC 7009) revokes its grant on the relay, and
///     the owner revoking the first one ends it, with no call of the app's.
pub fn TestMCPGateway(t: &T) {
    // A relay serving MCP, and the owner's Mac set up with it.
    let w = OwnerMac::with(
        t,
        Setup {
            env: strings(&["AIDE_FAKE_PROVIDERS=1"]),
            relay_args: strings(&["--mcp"]),
            no_agent: true,
            ..Setup::default()
        },
    );
    let base = &w.server;
    let clients = || w.app().list_clients(Default::default()).map(|l| l.clients);
    // The address, with its key, from the server, and the same on the Mac.
    let relay_data = join(&[&w.tmp, "relay"]);
    let r = run(t, NO_ENV, secs(10), &w.program("aide-relay"), &["mcp-url", "--data-dir", &relay_data]);
    let address = r.stdout.trim();
    if !address.strip_prefix(&format!("{base}/mcp/")).is_some_and(|key| key.len() >= 26) {
        fatal!(t, "mcp-url: {address:?}");
    }
    let on_mac = mcp_address(t, &w.app());
    if on_mac != address {
        fatal!(t, "the address on the Mac {on_mac:?}, the server's {address:?}");
    }

    // --- The app connects with the owner's account ------------------------
    let mut app = OauthApp::new(t, address, "Aide test");
    let page = app.authorize();
    let says = |page: &str, what: &str| page.contains(what);
    if !says(&page, "Connect Aide test to Aide") || !says(&page, r#"name="password""#) || says(&page, "pprove") {
        fatal!(t, "consent page:\n{page}");
    }
    if !says(&page, "127.0.0.1:") || !says(&page, "holds this connection&#39;s key") {
        fatal!(t, "the consent page must say where the app returns to and who holds the key:\n{page}");
    }
    let again = app.connect_as(&page, ACCOUNT, "not the password");
    if !says(&again, "Wrong account or password") || !says(&again, r#"name="password""#) {
        fatal!(t, "a wrong password:\n{again}");
    }
    let l = clients();
    if !l.as_ref().is_ok_and(Vec::is_empty) {
        fatal!(t, "a wrong password connected {l:?}");
    }
    let connected = app.connect(&page);
    if !says(&connected, "Connected") {
        fatal!(t, "after connecting:\n{connected}");
    }
    let tokens = app.finish(&connected);
    let session = app.session(&tokens.access);

    let tools = session.tools();
    let tool = |name: &str| tools.iter().find(|x| x["name"] == name);
    for want in ["aide_status".to_string()].into_iter().chain(aide_cli::tools().into_iter().map(|x| x.name)) {
        if tool(&want).is_none() {
            fatal!(t, "tools {:?} lack {want}", tools.iter().map(|x| &x["name"]).collect::<Vec<_>>());
        }
    }
    check_descriptions(t, &session, &tools);

    // 工单 #245, #282: the page an app sees on connecting and aide_status
    // carry the onboarding checklist and push/token discipline.
    let both = [
        "expires_in=3600",
        "less than 5 minutes",
        "Turning polling off must not turn",
        "202",
        "keepalive alone without listening for pushes does not count as connected",
        "one refresher",
        "woken within seconds",
    ];
    for want in both.iter().chain(&["5–15 minute"]) {
        if !says(&connected, want) {
            error!(t, "the connected page lacks {want:?}:\n{connected}");
        }
    }
    let status = session.call("aide_status", Value::Null);
    for want in both.iter().chain(&["message_ack", "5-15 minutes", "exclusive lock"]) {
        if status["ok"] != true || !status.to_string().contains(want) {
            error!(t, "aide_status onboarding lacks {want:?}: {status}");
        }
    }

    // --- Connected: the tools work at once --------------------------------
    let projects = |s: &McpSession| s.call("project_list", Value::Null);
    let mut doc = Value::Null;
    eventually(t, secs(30), "the tools working", || {
        doc = projects(&session);
        doc["ok"] == true && list(&doc["projects"]).len() == 1
    });
    if doc["projects"][0]["project"] != "owner-mac/demo" {
        fatal!(t, "projects: {doc}");
    }
    // The Mac learns of it from the server's watch.
    let mut seen = vec![];
    eventually(t, secs(30), "the MCP client among the Mac's agents", || {
        seen = clients().unwrap_or_default();
        seen.len() == 1
    });
    let client = seen.remove(0);
    if client.custodian != *base
        || client.label != "Aide test"
        || client.spec.task_visibility != iv1::TaskVisibility::TASK_VISIBILITY_ALL
    {
        fatal!(t, "the MCP client's grant: {client:?}");
    }
    let st = session.status();
    if st["state"] != "active" || !text(&st["next"]).is_empty() {
        fatal!(t, "status once connected: {st}");
    }

    // The ops channel (WO #6): refused until the owner allows it, which
    // leaves the connection as it was; then a command's output comes back.
    let refused = |doc: &Value, kind: &str| doc["ok"] != true && doc["error"]["kind"] == kind;
    let doc = session.call("machine_exec", json!({"machine": "owner-mac", "command": "echo from-mcp"}));
    if !refused(&doc, "denied") || !text(&doc["error"]["hint"]).contains("Run commands") {
        fatal!(t, "machine_exec before it is allowed: {doc}");
    }
    let st = session.status();
    if st["state"] != "active" {
        fatal!(t, "status after a refused machine_exec: {st}");
    }
    let mut spec = client.spec.clone().into_option().unwrap_or_default();
    spec.machine_exec = true;
    let req = lv1::UpdateClientRequest { grant_id: client.grant_id.clone(), spec: spec.into(), ..Default::default() };
    w.app().update_client(req).or_fatal(t, "allow machine_exec");
    let mut doc = Value::Null;
    eventually(t, secs(30), "machine_exec once allowed", || {
        let args = json!({"machine": "owner-mac", "command": "echo from-mcp", "timeout": "20s"});
        doc = session.call("machine_exec", args);
        doc["ok"] == true
    });
    // As the machine's shell wrote it: PowerShell ends lines with CRLF.
    if text(&doc["exec"]["stdout"]).replace("\r\n", "\n") != "from-mcp\n"
        || doc["exec"]["exit_code"].as_i64().unwrap_or(0) != 0
    {
        fatal!(t, "machine_exec: {doc}");
    }
    let log = w.app().list_exec_log(Default::default()).or_fatal(t, "the ops log").entries;
    if log.len() < 2
        || log[0].record.outcome != ExecOutcome::EXEC_OUTCOME_EXITED
        || log[log.len() - 1].record.outcome != ExecOutcome::EXEC_OUTCOME_REFUSED
        || log[0].record.client_id != client.client_id
    {
        fatal!(t, "ops log: {log:?}");
    }

    // The tools are the CLI's commands, with its documents.
    let doc = session.call("agent_list", Value::Null);
    let raw = doc.to_string();
    if doc["ok"] != true || !raw.contains(r#""agent":"claude""#) || !raw.contains(r#""default_effort""#) {
        fatal!(t, "agent_list: {doc}");
    }
    let doc = session.call("session_start", json!({"project": "demo", "effort": "high", "prompt": "hi"}));
    if !refused(&doc, "usage") || !text(&doc["error"]["message"]).contains("takes no reasoning effort") {
        fatal!(t, "session_start with an effort the agent does not take: {doc}");
    }
    let doc = session.call("session_start", json!({"project": "demo"}));
    if !refused(&doc, "usage") {
        fatal!(t, "session_start without a prompt: {doc}");
    }
    let start = |mut args: Value| {
        for (k, v) in [("wait", json!(true)), ("timeout", json!("45s"))] {
            args[k] = v;
        }
        let doc = session.call("session_start", args);
        (SessionJson::of(&doc["session"]), doc)
    };
    let (s, doc) = start(json!({"project": "demo", "prompt": "say hello from mcp"}));
    if doc["ok"] != true || s.status != "idle" || !s.result.contains("hello from mcp") {
        fatal!(t, "session_start --wait: {doc}");
    }
    let id = &s.session_id;
    if s.all["created_by"] != client.client_id {
        fatal!(t, "the session is the MCP client's: {doc}");
    }
    let doc = session.call("message_send", json!({"to": id, "message": "say second turn", "wait": true}));
    if doc["ok"] != true || !doc.to_string().contains("second turn") {
        fatal!(t, "message_send: {doc}");
    }
    let doc = session.call("session_events", json!({"session_id": id, "limit": 5}));
    if doc["ok"] != true || doc.get("page").is_none() {
        fatal!(t, "session_events: {doc}");
    }
    check_attach(t, &session);
    // A timed-out wait does not cancel the turn or require resending input.
    let slow = "sleep 3s\nsay finished after timeout";
    let doc = session.call("message_send", json!({"to": id, "message": slow, "wait": true, "timeout": "1s"}));
    if !refused(&doc, "wait_timeout") || doc["session"]["session_id"] != **id {
        fatal!(t, "message_send wait timeout: {doc}");
    }
    // session_wait picks the wait up again, read-only, without resending.
    let finished = |doc: &Value| {
        doc["ok"] == true
            && doc["session"]["status"] == "idle"
            && text(&doc["session"]["result"]).contains("finished after timeout")
    };
    let doc = session.call("session_wait", json!({"session_id": id, "timeout": "30s"}));
    if !finished(&doc) {
        fatal!(t, "session_wait after wait_timeout: {doc}");
    }
    let session_get = |id: &str| session.call("session_get", json!({"session_id": id}));
    eventually(t, secs(15), "poll the turn after wait_timeout", || finished(&session_get(id)));
    let doc = session_get("s_nope_nope");
    if !refused(&doc, "not_found") {
        fatal!(t, "session_get of no session: {doc}");
    }

    // The Mac is renamed. The gateway keeps its tunnel to it from one call
    // to the next, and the Mac presented its old name on that one: the Mac
    // closes it, so the agent works under the new name at once (it held
    // the Mac to the old one, and was refused, for as long as the tunnel
    // was kept).
    for name in ["the-mac", "owner-mac"] {
        let req = lv1::RenameMachineRequest {
            machine_id: w.machine_id.clone(),
            machine_name: name.into(),
            ..Default::default()
        };
        w.app().rename_machine(req).or_fatal(t, "rename the Mac");
        let project = format!("{name}/demo");
        eventually(t, secs(15), &format!("the agent lists the Mac as {name}"), || {
            list(&projects(&session)["projects"]).iter().any(|p| p["project"] == *project)
        });
        let (_, doc) = start(json!({"project": project, "prompt": "say renamed"}));
        if doc["ok"] != true {
            fatal!(t, "session_start on the Mac renamed {name}: {doc}");
        }
    }

    // A release from a tag: base checks the session's worktree out there,
    // and the ignored signing settings .worktreeinclude names come along,
    // out of the diff.
    let file = |name: &str, text: &str| write(t, &join(&[&w.repo, name]), text);
    let commit = |msg: &str| {
        git(t, &w.repo, &["add", "-A"]);
        git(t, &w.repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", msg]);
    };
    file(".gitignore", "*.local.xcconfig\n");
    file(".worktreeinclude", "Config/Signing.local.xcconfig\n");
    file("Config/Signing.xcconfig", "#include? \"Signing.local.xcconfig\"\n");
    commit("signing");
    git(t, &w.repo, &["tag", "ios-v1.0.0"]);
    file("README.md", "# demo, after the release\n");
    commit("after the release");
    file("Config/Signing.local.xcconfig", "DEVELOPMENT_TEAM = T123\n");
    let (s, doc) =
        start(json!({"project": "demo", "base": "ios-v1.0.0", "prompt": "write notes.txt built\nsay built the tag"}));
    if doc["ok"] != true || !s.result.contains("built the tag") {
        fatal!(t, "session_start at a tag: {doc}");
    }
    let release = &s.session_id;
    let wt = w.worktree(release);
    // As git checks it out: Windows' git (core.autocrlf) writes CRLF.
    let readme = read(t, &join(&[&wt, "README.md"]));
    if readme.replace("\r\n", "\n") != "# demo\n" {
        fatal!(t, "the worktree is not at the tag: README {readme:?}");
    }
    let signing = read(t, &join(&[&wt, "Config", "Signing.local.xcconfig"]));
    if signing != "DEVELOPMENT_TEAM = T123\n" {
        fatal!(t, "signing settings in the worktree: {signing:?}");
    }
    let doc = session.call("session_diff", json!({"session_id": release}));
    let raw = doc.to_string();
    if doc["ok"] != true || !raw.contains("notes.txt") || raw.contains("Signing.local") {
        fatal!(t, "session_diff at a tag: {doc}");
    }
    // session_insights reviews the session, and is read-only.
    if !tool("session_insights").is_some_and(|x| x["annotations"]["readOnlyHint"] == true) {
        fatal!(t, "session_insights is not read-only");
    }
    let doc = session.call("session_insights", json!({"session_id": release}));
    let raw = doc.to_string();
    if doc["ok"] != true || !raw.contains(r#""suggested_prompt""#) || !raw.contains("## Session insights") {
        fatal!(t, "session_insights: {doc}");
    }

    // --- The Mac goes offline ----------------------------------------------
    w.owner().stop();
    eventually(t, secs(30), "the machine listed offline", || {
        let doc = projects(&session);
        let offline = list(&doc["offline"]);
        doc["ok"] == true
            && offline.len() == 1
            && offline[0]["machine"] == "owner-mac"
            && list(&doc["projects"]).is_empty()
    });
    let doc = session_get(id);
    if !refused(&doc, "unreachable") {
        fatal!(t, "session_get with its machine offline: {doc}");
    }
    // An app connected now works as soon as the Mac is back.
    let mut app3 = OauthApp::new(t, address, "Third app");
    let page = app3.authorize();
    let page = app3.connect(&page);
    if !says(&page, "Connected") {
        fatal!(t, "connecting while the Mac is offline:\n{page}");
    }
    let tokens3 = app3.finish(&page);
    let s3 = app3.session(&tokens3.access);
    let doc = projects(&s3);
    if doc["ok"] != true || list(&doc["offline"]).len() != 1 {
        fatal!(t, "a tool while the Mac is offline: {doc}");
    }
    w.start_owner();
    w.connect_app();
    eventually(t, MINUTE, "both apps working with the Mac back", || {
        let (d1, d3) = (projects(&session), projects(&s3));
        d1["ok"] == true
            && d3["ok"] == true
            && list(&d1["offline"]).is_empty()
            && list(&d3["projects"]).len() == 1
            && d3["projects"][0]["project"] == "owner-mac/demo"
    });

    // It sees a session another agent started, and cannot steer it.
    w.login_agent(&w.cli_env, "bot", None);
    let (s, r) = w.start_session(MINUTE, &["--prompt", "say from the cli", "--wait"]);
    let other = &s.session_id;
    if r.code != 0 || other.is_empty() {
        fatal!(t, "cli session: {r:?}");
    }
    let doc = session.call("session_list", Value::Null);
    let raw = doc.to_string();
    if doc["ok"] != true || !raw.contains(other) || !raw.contains(id) {
        fatal!(t, "session_list sees every session: {doc}");
    }
    // Another client's session takes its message as a turn of its own. As a
    // personal agent of the owner's it may stop it for the owner (工单
    // #284), and no more: it still can't roll it back.
    let doc = session.call("message_send", json!({"to": other, "message": "say from the assistant", "wait": true}));
    let raw = doc.to_string();
    if doc["ok"] != true || !raw.contains(r#""delivered":"turn""#) || !raw.contains("from the assistant") {
        fatal!(t, "writing to another client's session: {doc}");
    }
    let doc = session.call("session_interrupt", json!({"session_id": other}));
    if doc["ok"] != true {
        fatal!(t, "a personal agent interrupting another client's session for the owner: {doc}");
    }
    let doc = session.call("session_rollback", json!({"session_id": other, "turn": 0, "yes": true}));
    if !refused(&doc, "denied") {
        fatal!(t, "rolling back another client's session: {doc}");
    }

    // Refresh rotates; the old refresh token is honoured once as a retry,
    // and the tokens it gave before stop working.
    let fresh = app.refresh(&tokens.refresh);
    if fresh.access == tokens.access || fresh.refresh == tokens.refresh {
        fatal!(t, "refresh must rotate both tokens");
    }
    let session2 = app.session(&fresh.access);
    let doc = session2.call("auth_status", Value::Null);
    if doc["ok"] != true {
        fatal!(t, "auth_status with refreshed token: {doc}");
    }

    // --- A second app ------------------------------------------------------
    let mut app2 = OauthApp::new(t, address, "Second app");
    let page = app2.authorize();
    let page = app2.connect(&page);
    let tokens2 = app2.finish(&page);
    let s2 = app2.session(&tokens2.access);
    let doc = projects(&s2);
    if doc["ok"] != true {
        fatal!(t, "second app: {doc}");
    }
    let refuses = |s: &McpSession| s.try_call("project_list", Value::Null).is_err();
    // Its code used again is refused, and what the code gave is revoked.
    let (status, body) = app2.token_request(&[
        ("grant_type", "authorization_code"),
        ("code", &tokens2.code),
        ("redirect_uri", &app2.redirect),
        ("client_id", &app2.client_id),
        ("code_verifier", &tokens2.verifier),
    ]);
    if status != 400 || !body.contains("invalid_grant") {
        fatal!(t, "a code used twice: {status} {body}");
    }
    if !refuses(&s2) {
        fatal!(t, "the tokens of a replayed code must stop working");
    }
    let refreshes = |app: &OauthApp, token: &str| {
        app.token_request(&[("grant_type", "refresh_token"), ("refresh_token", token), ("client_id", &app.client_id)])
    };
    let (status, body) = refreshes(&app2, &tokens2.refresh);
    if status != 400 {
        fatal!(t, "refresh with a replayed code's token: {status} {body}");
    }

    // It disconnects (RFC 7009): its grant is revoked on the relay too.
    let status = app2.revoke(&tokens2.refresh);
    if status != 200 {
        fatal!(t, "revoke: {status}");
    }
    if !refuses(&s2) {
        fatal!(t, "tokens of a disconnected app must stop working");
    }
    eventually(t, secs(30), "the second grant gone from the owner's list", || {
        clients().is_ok_and(|l| l.iter().all(|c| c.label != "Second app" || c.revoked))
    });

    // --- The owner revokes the first connection ---------------------------
    let req = lv1::RevokeClientRequest { grant_id: client.grant_id.clone(), ..Default::default() };
    w.app().revoke_client(req).or_fatal(t, "revoke the first connection");
    // The gateway sees its grant revoked and ends the connection, though the
    // app calls no tool to learn it (工单 #239 G-01, docs/mcp-gateway.md
    // §11): its tokens go, and it no longer counts against the owner's
    // connections.
    eventually(t, secs(30), "the revoked connection's tokens refused", || {
        mcp_request_status(t, address, &fresh.access) == 401
    });
    if !refuses(&session2) {
        fatal!(t, "the tokens of a revoked connection must stop working");
    }
    let (status, _) = refreshes(&app, &fresh.refresh);
    if status != 400 {
        fatal!(t, "refresh after the owner revoked the connection: {status}");
    }
}

/// A self-hosted relay's MCP address has a key in it. Without it a stranger
/// finds nothing to connect to: not the address, not a way to the consent
/// page. With it (the address got out), strangers still connect nothing
/// without the account's password, and don't keep the owner's own app out:
/// it connects with the password and works.
pub fn TestMCPStrangers(t: &T) {
    let env = strings(&["AIDE_FAKE_PROVIDERS=1"]);
    let w = OwnerMac::with(t, Setup { env, no_agent: true, ..Setup::default() });
    let base = &w.server;
    let port = base.rsplit(':').next().unwrap();
    // On every address: the strangers come from 127.0.0.1, the owner's app
    // registers from [::1] (registrations are limited per address).
    w.relay().stop();
    for a in w.relay_args.lock().unwrap().iter_mut().filter(|a| a.ends_with(&format!(":{port}"))) {
        *a = format!(":{port}");
    }
    w.relay_args.lock().unwrap().extend(strings(&["--mcp", "--public-url", base]));
    w.start_relay();
    eventually(t, secs(30), "the Mac on the relay again", || w.app().list_clients(Default::default()).is_ok());
    let elsewhere = format!("http://[::1]:{port}/oauth/register");

    // Without the key.
    let a = post_json(t, &format!("{base}/mcp"), &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
    if a.status != 404 || !a.text().contains("mcp-url") {
        fatal!(t, "the address without its key: {} {}", a.status, a.text());
    }
    let a = get(t, &format!("{base}/.well-known/oauth-protected-resource"));
    if a.status != 404 {
        fatal!(t, "resource metadata without the key: {a:?}");
    }
    let address = &mcp_address(t, &w.app());
    let guess = OauthApp::via(t, address, "Guess", &elsewhere);
    let q = query(&[
        ("response_type", "code"),
        ("client_id", &guess.client_id),
        ("redirect_uri", &guess.redirect),
        ("state", "s"),
        ("code_challenge", &"a".repeat(43)),
        ("code_challenge_method", "S256"),
        ("resource", &format!("{base}/mcp")),
    ]);
    let a = get(t, &format!("{}?{q}", guess.authorize_ep));
    let to = a.header("location");
    if param(to, "error") != "invalid_target" || to.contains(address.as_str()) {
        fatal!(t, "an authorization without the key: {} {to}", a.status);
    }

    // With it, but not the password: nothing is connected. (Four: a fifth
    // wrong password in a row would lock the account for a minute.)
    for i in 0..4 {
        let mut a = OauthApp::new(t, address, &format!("Claude {i}"));
        let page = a.authorize();
        let page = a.connect_as(&page, ACCOUNT, &format!("guess {i} guess"));
        if !page.contains("Wrong account or password") {
            fatal!(t, "stranger {i}:\n{page}");
        }
    }
    let l = w.app().list_clients(Default::default()).or_fatal(t, "list clients").clients;
    if !l.is_empty() {
        fatal!(t, "strangers connected {l:?}");
    }

    let mut app = OauthApp::via(t, address, "Codex", &elsewhere);
    let page = app.authorize();
    let page = app.connect(&page);
    if !page.contains("Connected") {
        fatal!(t, "the owner's own app was kept out:\n{page}");
    }
    let tokens = app.finish(&page);
    let st = app.session(&tokens.access).status();
    if st["state"] != "active" {
        fatal!(t, "the owner's app: {st}");
    }
}

/// A relay serving MCP by itself, with args added: its address and its data.
#[track_caller]
fn relay(t: &T, args: &[&str]) -> (String, String) {
    let listen = format!("127.0.0.1:{}", free_port(t));
    let data = join(&[&t.temp_dir(), "relay"]);
    let args = concat(&["serve", "--mcp", "--data-dir", &data, "--listen", &listen], args);
    let relay = start(t, "relay", NO_ENV, &program(&bin_dir(t), "aide-relay"), &args);
    if !relay.until(secs(20), |out, _| out.contains("relay listening")) {
        fatal!(t, "relay did not start:\n{}", relay.output());
    }
    let of = t.clone();
    t.cleanup(move || {
        if of.failed() {
            of.log(format_args!("==== relay output ====\n{}", relay.output()));
        }
    });
    (format!("http://{listen}"), data)
}

/// Behind a reverse proxy named with --trusted-proxy (工单 #239 G-L06), the
/// gateway's per-address registration limit counts each caller the proxy
/// names in X-Forwarded-For; without it (the default), the header is not
/// believed and every request counts against the peer.
pub fn TestMCPTrustedProxy(t: &T) {
    let register = |base: &str, forwarded: &str| {
        let h = [("Content-Type", "application/json"), ("X-Forwarded-For", forwarded)];
        let body = br#"{"client_name":"T","redirect_uris":["http://127.0.0.1/cb"]}"#;
        ask("POST", &format!("{base}/oauth/register"), &h, body).or_fatal(t, "register").status
    };
    let (proxied, _) = relay(t, &["--trusted-proxy", "127.0.0.1, ::1"]);
    for i in 0..12 {
        let s = register(&proxied, &format!("203.0.113.{i}"));
        if s != 201 {
            fatal!(t, "caller {i} behind the trusted proxy: {s}");
        }
    }
    let (plain, _) = relay(t, &[]);
    for i in 0..10 {
        let s = register(&plain, &format!("203.0.113.{i}"));
        if s != 201 {
            fatal!(t, "registration {i}: {s}");
        }
    }
    let s = register(&plain, "203.0.113.200");
    if s != 429 {
        fatal!(t, "X-Forwarded-For believed without --trusted-proxy: {s}");
    }
}

/// Connects the way ChatGPT does: its real client_id, so the relay fetches
/// ChatGPT's live metadata document, and its real redirect, where the
/// browser stops. It needs chatgpt.com, so it runs only with
/// AIDE_REAL_CHATGPT=1.
pub fn TestMCPChatGPTClient(t: &T) {
    if env("AIDE_REAL_CHATGPT").as_deref() != Some("1") {
        t.skip("set AIDE_REAL_CHATGPT=1");
    }
    let (_, data) = relay(t, &[]);
    let r = run(t, NO_ENV, secs(10), &program(&bin_dir(t), "aide-relay"), &["mcp-url", "--data-dir", &data]);
    let mut app = OauthApp::new(t, r.stdout.trim(), "ChatGPT");
    app.client_id = "https://chatgpt.com/oauth/client.json".into();
    app.redirect = "https://chatgpt.com/connector_platform_oauth_redirect".into();
    let page = app.authorize();
    if !page.contains("Connect ChatGPT to Aide") || !page.contains("Verified app") {
        fatal!(t, "consent page:\n{page}");
    }
    let page = app.connect(&page);
    let tokens = app.finish(&page);
    if app.session(&tokens.access).tools().is_empty() {
        fatal!(t, "no tools");
    }
    app.refresh(&tokens.refresh);
}
