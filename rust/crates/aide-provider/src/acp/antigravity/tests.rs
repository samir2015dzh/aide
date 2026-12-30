//! Antigravity
//! against Go's fakeacp, as the fake plays it.

use std::time::{Duration, Instant};

use super::*;
use crate::acp::agents::antigravity_agent;
use crate::acp::tests::{fake_bin, fixture, kind, of, real, start_with, tmp};
use crate::acp::{Agent, Provider};
use crate::{Check, Decision, EventKind, Provider as _, StartSpec, ToolAction, ToolKind};

/// The fake as Antigravity, its account's folder home and env added to
/// what it runs.
pub(crate) fn agy(home: &str, env: &[String]) -> Provider {
    let p = Provider {
        agent: Agent { env: env.to_vec(), ..antigravity_agent("darwin") },
        binary: fake_bin(),
        ..Default::default()
    };
    p.home.set_home(home);
    p
}

fn allow() -> Option<Gate> {
    Some(Gate::new(|_| Decision::allow()))
}

async fn decide(g: &Gate, a: ToolAction) -> Decision {
    g.decide(a).await
}

/// `TestAntigravityDiscovery`.
#[tokio::test]
async fn antigravity_discovery() {
    for goos in ["darwin", "linux", "windows"] {
        let a = antigravity_agent(goos);
        let want = if goos == "windows" { "agy_acp_server.exe" } else { "agy_acp_server.par" };
        assert!(
            a.command == want
                && a.paths[0] == format!(".local/share/antigravity-acp/{want}")
                && (goos == "linux") == (a.args == ["--uid="])
                && a.auth.is_empty(),
            "{goos}: {a:?}"
        );
    }
    let (d, state) = (tmp(), tmp());
    let dir = real(&d);
    let p = agy(&dir, &[format!("FAKE_ACP_STATE={}", real(&state))]);
    // No settings.json: signed in inside the app, or never: unconfirmed,
    // never a confirmed sign-out (工单 #180).
    let i = p.discover(Check::default()).await;
    assert!(i.available && !i.logged_in && i.login_unconfirmed, "without settings.json: {i:?}");
    // The app's own data there is no sign-out either.
    std::fs::create_dir_all(format!("{dir}/antigravity/conversations")).unwrap();
    let i = p.discover(Check::default()).await;
    assert!(i.available && !i.logged_in && i.login_unconfirmed, "app data without ACP settings: {i:?}");
    std::fs::create_dir(format!("{dir}/antigravity-acp")).unwrap();
    let file = format!("{dir}/antigravity-acp/settings.json");
    for (config, ready, unconfirmed) in [
        ("{}", false, false),
        ("invalid", false, true),
        (r#"{"auth":{"type":""}}"#, false, false),
        (r#"{"auth":{"type":"oauth-personal"}}"#, true, false),
        (r#"{"auth":{"type":"oauth-business"}}"#, true, false),
    ] {
        std::fs::write(&file, config).unwrap();
        let i = p.discover(Check::default()).await;
        assert!(i.available && i.logged_in == ready && i.login_unconfirmed == unconfirmed, "{config}: {i:?}");
    }
    // Its auth emptied after login is a sign-out (工单 #111) ...
    std::fs::write(&file, r#"{"auth":{"type":""}}"#).unwrap();
    let i = p.discover(Check::default()).await;
    assert!(i.available && !i.logged_in && !i.login_unconfirmed, "after logout: {i:?}");
    // ... settings.json gone is not: unconfirmed (工单 #180).
    std::fs::remove_file(&file).unwrap();
    let i = p.discover(Check::default()).await;
    assert!(i.available && !i.logged_in && i.login_unconfirmed, "settings removed: {i:?}");
}

/// `TestAntigravityPermissionModeAndResume`.
#[tokio::test]
async fn antigravity_permission_mode_and_resume() {
    let mut f = fixture(&["FAKE_ACP_REQUIRE_MODE=1", "FAKE_ACP_RESUME=resume"]);
    f.p.agent = antigravity_agent("darwin");
    let mut s = f.start("write hello.txt yes", "", "").await.expect("start");
    let (evs, done) = s.collect().await;
    assert!(!done.is_error, "{done:?}");
    let r#ref = of(&evs, EventKind::Ref)[0].r#ref.clone();
    s.close().await;
    let mut s = f.start("history", &r#ref, "").await.expect("resume");
    let (_, done) = s.collect().await;
    assert!(!done.is_error && done.text == "history: 2 turns", "{done:?}");
    s.close().await;
}

/// `TestACPLogin`.
#[tokio::test]
async fn acp_login() {
    let state = tmp();
    let p = agy("", &[]);
    let env = vec!["FAKE_ACP_AUTH=oauth-personal".to_string(), format!("FAKE_ACP_STATE={}", real(&state))];
    let mut out = Vec::new();
    p.login("oauth-personal", &mut out, &env, None).await.expect("login");
    assert_eq!(std::fs::read_dir(state.path()).unwrap().count(), 0, "login must not create a model session");
    let err = p.login("not-offered", &mut out, &env, None).await.expect_err("method validation");
    assert!(err.to_string().contains("oauth-personal"), "method validation: {err}");
    let mut env = env;
    env.push("FAKE_ACP_AUTH_WAIT=1".into());
    let mut out = Vec::new();
    let err = p
        .login("oauth-personal", &mut out, &env, Some(Instant::now() + Duration::from_secs(2)))
        .await
        .expect_err("given up");
    assert!(err.to_string().contains("deadline exceeded"), "cancel: {err}");
    let out = String::from_utf8_lossy(&out);
    assert!(out.contains("https://example.test/login"), "login link was not forwarded: {out}");
}

/// `TestAntigravityAuthHint`.
#[tokio::test]
async fn antigravity_auth_hint() {
    let mut f = fixture(&["FAKE_ACP_AUTH=oauth-personal"]);
    f.p.agent = antigravity_agent("darwin");
    let err = f.start("say never", "", "").await.err().expect("not signed in");
    assert!(err.to_string().contains("aide agent login antigravity"), "auth hint: {err}");
}

/// `TestAntigravityPermissionPresetsAndNaming` (工单 #111, #117).
#[tokio::test]
async fn antigravity_permission_presets_and_naming() {
    let (d, state) = (tmp(), tmp());
    let dir = real(&d);
    let p = agy(&dir, &[format!("FAKE_ACP_STATE={}", real(&state))]);
    let info = p.discover(Check::default()).await;
    let ids: Vec<&str> = info.modes.iter().map(|m| m.id.as_str()).collect();
    assert!(
        info.available
            && ids == ["read-only", "workspace-write", "danger-full-access"]
            && info.own.mode == "workspace-write",
        "antigravity modes: {info:?}"
    );
    // read-only allows reads, blocks edits and shell commands.
    let ro = permission_gate("read-only", &dir, allow());
    assert!(decide(&ro, ToolAction { kind: ToolKind::Read, ..Default::default() }).await.allow);
    let edit = ToolAction { kind: ToolKind::Edit, paths: vec!["a.txt".into()], ..Default::default() };
    assert!(!decide(&ro, edit).await.allow, "read-only must deny edit");
    let rm = ToolAction { kind: ToolKind::Shell, command: "rm -rf /".into(), ..Default::default() };
    assert!(!decide(&ro, rm).await.allow, "read-only must deny shell");
    // workspace-write allows in-workspace edits, blocks path escapes.
    let ww = permission_gate("workspace-write", &dir, allow());
    let inside = ToolAction { kind: ToolKind::Edit, paths: vec![format!("{dir}/ok.txt")], ..Default::default() };
    assert!(decide(&ww, inside).await.allow, "workspace-write must allow inside");
    let escape = ToolAction { kind: ToolKind::Edit, paths: vec!["../escape.txt".into()], ..Default::default() };
    assert!(!decide(&ww, escape).await.allow, "workspace-write must deny escape");
    // An invalid mode fails fast, naming the presets.
    let mut f = fixture(&["FAKE_ACP_REQUIRE_MODE=1"]);
    f.p.agent = antigravity_agent("darwin");
    let spec = StartSpec { work_dir: dir.clone(), prompt: "say hi".into(), mode: "yolo".into(), ..f.spec("say hi") };
    let err = start_with(&f.p, spec).await.err().expect("an invalid mode");
    assert!(
        err.to_string().contains("read-only, workspace-write, danger-full-access")
            && kind(&err) == aide_proto::aide::session::v1::FailureKind::FAILURE_KIND_INVALID_REQUEST,
        "invalid mode error: {err}"
    );
    // #117 names on real vendor models and grouped options.
    let raw = br#"{"configOptions":[{"id":"model","category":"model","type":"select","currentValue":"gemini-2.5-pro","options":[{"value":"gemini-2.5-pro","name":"Gemini 2.5 Pro"},{"value":"claude-sonnet-4-5","name":"Claude Sonnet 4.5"},{"name":"Google","options":[{"value":"gemini-3-flash","name":"Gemini 3 Flash"}]}]}]}"#;
    let (ms, cur, state) = crate::acp::models::model_options(raw);
    assert!(state == "known" && cur == "gemini-2.5-pro" && ms.len() == 3, "{state} {cur} {ms:?}");
    let names: Vec<&str> = ms.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["Google · gemini-2.5-pro", "Anthropic · claude-sonnet-4-5", "Google · gemini-3-flash"]);
}

/// `TestAntigravityEmptyModeIsWorkspaceWrite` (审计 C): a session started
/// without a mode gets the advertised default, which denies shell commands.
#[tokio::test]
async fn antigravity_empty_mode_is_workspace_write() {
    let mut f = fixture(&["FAKE_ACP_REQUIRE_MODE=1"]);
    f.p.agent = antigravity_agent("darwin");
    let mut s = f.start("shell echo should-not-run\nwrite inside.txt ok", "", "").await.expect("start");
    let (evs, _) = s.collect().await;
    let calls = of(&evs, EventKind::ToolCall);
    let d: Vec<&Decision> = calls.iter().filter_map(|c| c.decision.as_ref()).collect();
    assert!(
        d.len() == 2 && !d[0].allow && d[0].reason.contains("workspace-write") && d[1].allow,
        "empty mode must enforce workspace-write: {calls:?}"
    );
    for r in of(&evs, EventKind::ToolResult) {
        assert!(!r.summary.contains("should-not-run"), "denied shell command ran: {r:?}");
    }
    assert!(std::path::Path::new(&f.dir).join("inside.txt").exists(), "an in-workspace edit must be allowed");
    s.close().await;
}

/// `TestAntigravityWorkspaceWriteGate`.
#[tokio::test]
async fn antigravity_workspace_write_gate() {
    let (w, o) = (tmp(), tmp());
    let (ws, outside) = (real(&w), real(&o));
    for mode in ["", "workspace-write"] {
        let g = permission_gate(mode, &ws, allow());
        let cases = [
            ("shell", ToolAction { kind: ToolKind::Shell, command: "rm -rf ~".into(), ..Default::default() }, false),
            (
                "network",
                ToolAction {
                    kind: ToolKind::Network,
                    summary: "fetch https://example.com".into(),
                    ..Default::default()
                },
                false,
            ),
            ("edit without paths", ToolAction { kind: ToolKind::Edit, ..Default::default() }, false),
            (
                "edit named in input",
                ToolAction { kind: ToolKind::Edit, raw: br#"{"TargetFile":"a.txt"}"#.to_vec(), ..Default::default() },
                true,
            ),
            (
                "edit outside in input",
                ToolAction {
                    kind: ToolKind::Edit,
                    raw: format!(r#"{{"file_path":"{outside}/x"}}"#).into_bytes(),
                    ..Default::default()
                },
                false,
            ),
            ("read", ToolAction { kind: ToolKind::Read, paths: vec![outside.clone()], ..Default::default() }, true),
            (
                "new file in new folder",
                ToolAction { kind: ToolKind::Edit, paths: vec!["new/dir/a.txt".into()], ..Default::default() },
                true,
            ),
        ];
        for (name, a, want) in cases {
            let d = decide(&g, a).await;
            assert!(d.allow == want && (want || !d.reason.is_empty()), "mode {mode:?}, {name}: {d:?}");
        }
    }
    let g = permission_gate("", &ws, allow());
    // A symlink in the workspace to a folder outside it: writes through it
    // land outside.
    std::os::unix::fs::symlink(&outside, format!("{ws}/link")).unwrap();
    let a = ToolAction { kind: ToolKind::Edit, paths: vec!["link/new.txt".into()], ..Default::default() };
    assert!(!decide(&g, a).await.allow, "edit through a symlink out of the workspace");
    // A dangling symlink pointing outside.
    std::os::unix::fs::symlink(format!("{outside}/missing.txt"), format!("{ws}/dangling")).unwrap();
    let a = ToolAction { kind: ToolKind::Edit, paths: vec![format!("{ws}/dangling")], ..Default::default() };
    assert!(!decide(&g, a).await.allow, "edit through a dangling symlink out of the workspace");
    // The workspace itself reached through a symlink still counts as inside.
    let alias = format!("{outside}/ws-alias");
    std::os::unix::fs::symlink(&ws, &alias).unwrap();
    let g = permission_gate("", &alias, allow());
    let a = ToolAction { kind: ToolKind::Edit, paths: vec![format!("{ws}/ok.txt")], ..Default::default() };
    assert!(decide(&g, a).await.allow, "workspace via symlink");
    let g = permission_gate("danger-full-access", &ws, allow());
    assert!(decide(&g, ToolAction { kind: ToolKind::Shell, ..Default::default() }).await.allow, "danger-full-access");
}

/// A mode changed while the session runs decides its next call (工单 #170):
/// set_mode changes Aide's own gate, and takes only the presets.
#[tokio::test]
async fn antigravity_live_mode() {
    let mut f = fixture(&["FAKE_ACP_REQUIRE_MODE=1"]);
    f.p.agent = antigravity_agent("darwin");
    let mut spec = f.spec("say hi");
    spec.mode = "read-only".into();
    let mut s = start_with(&f.p, spec).await.expect("start");
    s.collect().await;
    let session = s.s.clone();
    let setter = session.as_mode_setter().expect("a mode setter");
    assert!(setter.set_mode("yolo").await.is_err(), "a mode it does not offer");
    s.send("write ro.txt no").await;
    let (evs, _) = s.collect().await;
    assert!(
        of(&evs, EventKind::ToolCall).iter().all(|c| c.decision.as_ref().is_some_and(|d| !d.allow)),
        "read-only: {evs:?}"
    );
    setter.set_mode("workspace-write").await.expect("set mode");
    s.send("write ww.txt yes").await;
    let (evs, _) = s.collect().await;
    assert!(
        of(&evs, EventKind::ToolCall).iter().all(|c| c.decision.as_ref().is_some_and(|d| d.allow)),
        "workspace-write: {evs:?}"
    );
    assert!(std::path::Path::new(&f.dir).join("ww.txt").exists());
    s.close().await;
}

/// `TestAntigravityAccountFolder` (工单 #191): with an account's folder
/// set, its check reads its sign-in from there, and a sign-in to an account
/// has its server write there, not in the home folder; another ACP agent
/// takes no folder.
#[tokio::test]
async fn antigravity_account_folder() {
    let (h, state, a) = (tmp(), tmp(), tmp());
    let home = real(&h);
    let fake = [
        format!("FAKE_ACP_STATE={}", real(&state)),
        "FAKE_ACP_AUTH=oauth-personal".to_string(),
        "FAKE_ACP_AUTH_HOME=1".to_string(),
    ];
    let p = Provider {
        agent: Agent {
            name: "antigravity".into(),
            command: "fakeacp".into(),
            args: vec!["acp".into()],
            env: fake.to_vec(),
            ..Default::default()
        },
        binary: fake_bin(),
        ..Default::default()
    };
    p.home.set_home(&home);
    let gemini = Provider { agent: Agent { name: "gemini".into(), ..Default::default() }, ..Default::default() };
    assert!(p.home_var() == "GEMINI_HOME" && gemini.home_var().is_empty(), "only Antigravity takes an account folder");
    let account = format!("{}/accounts/antigravity/0123456789abcdef", real(&a));
    std::fs::create_dir_all(&account).unwrap();
    let mut env = fake.to_vec();
    env.push(format!("GEMINI_HOME={account}"));
    p.login("oauth-personal", &mut Vec::new(), &env, None).await.expect("login");
    assert!(
        std::path::Path::new(&account).join("antigravity-acp/settings.json").exists(),
        "its server kept no sign-in in the account's folder"
    );
    assert!(
        !std::path::Path::new(&home).join("antigravity-acp").exists(),
        "a sign-in to an account wrote in the home folder"
    );
    let i = p.discover(Check::default()).await;
    assert!(!i.logged_in, "the home folder has no sign-in: {i:?}");
    p.home.set_home(&account);
    let i = p.discover(Check::default()).await;
    assert!(i.logged_in && !i.login_unconfirmed, "the account's folder has its sign-in: {i:?}");
}

/// `TestAntigravityEphemeralSessionForgotten` (工单 #222): a one-off turn
/// is forgotten by its server as it closes; one that is not keeps its
/// files.
#[tokio::test]
async fn antigravity_ephemeral_session_forgotten() {
    for ephemeral in [true, false] {
        let (h, state, d, t) = (tmp(), tmp(), tmp(), tmp());
        let home = real(&h);
        let mut env = crate::acp::tests::environ();
        env.extend([
            format!("GEMINI_HOME={home}"),
            format!("FAKE_ACP_AGY_STORE={home}"),
            format!("FAKE_ACP_STATE={}", real(&state)),
        ]);
        let p = agy("", &[]);
        let spec = StartSpec {
            work_dir: real(&d),
            temp_dir: real(&t),
            prompt: "say hi".into(),
            env,
            ephemeral,
            gate: Some(Gate::new(|_| Decision::deny("no tools"))),
            ..Default::default()
        };
        let mut s = start_with(&p, spec).await.expect("start");
        let (_, done) = s.collect().await;
        assert!(!done.is_error, "its turn failed: {done:?}");
        s.close().await;
        let count = |sub: &str| std::fs::read_dir(format!("{home}/antigravity-acp/{sub}")).map_or(0, |d| d.count());
        if ephemeral {
            assert!(count("conversations") == 0 && count("brain") == 0, "one-off: left files");
        } else {
            assert!(count("conversations") > 0, "a session that is not one-off was forgotten");
        }
    }
}

/// `antigravityAuthState`'s readings of settings.json.
#[test]
fn auth_states() {
    let d = tmp();
    let dir = real(&d);
    let env = [format!("GEMINI_HOME={dir}")];
    assert_eq!(auth_state(&env), AuthState::Unconfirmed);
    std::fs::create_dir(format!("{dir}/antigravity-acp")).unwrap();
    for (text, want) in [
        ("null", AuthState::Unconfigured),
        (r#"{"auth":null}"#, AuthState::Unconfigured),
        (r#"{"auth":{"type":null}}"#, AuthState::Unconfigured),
        (r#"{"auth":{"type":" "}}"#, AuthState::Configured),
        (r#"{"auth":"x"}"#, AuthState::Unconfirmed),
        ("[]", AuthState::Unconfirmed),
    ] {
        std::fs::write(format!("{dir}/antigravity-acp/settings.json"), text).unwrap();
        assert_eq!(auth_state(&env), want, "{text}");
    }
}

/// 工单 #246: the registry's antigravity-acp may come as an Antigravity CLI
/// release (on Windows the download itself, named for its platform). Where
/// Aide puts the server, the CLI is looked for before the older server, and
/// each runs with its own arguments.
#[test]
fn antigravity_cli_layout() {
    for (goos, files) in [
        ("darwin", &["antigravity"][..]),
        ("linux", &["antigravity"]),
        ("windows", &["cli_windows_x64.exe", "cli_windows_arm64.exe"]),
    ] {
        let agent = antigravity_agent(goos);
        let dir = crate::acp::agents::antigravity_dir("/home/u", goos);
        let at = |rel: &str| format!("/home/u/{rel}").replace('\\', "/");
        let dir = dir.replace('\\', "/");
        let clis: Vec<String> = agent.layouts.iter().map(|l| at(&l.path)).collect();
        assert_eq!(clis, files.iter().map(|f| format!("{dir}/{f}")).collect::<Vec<_>>(), "{goos}");
        let server = at(agent.paths.last().unwrap());
        assert_eq!(server, format!("{dir}/{}", agent.command), "{goos}");
        let p = Provider { agent: agent.clone(), ..Default::default() };
        assert_eq!(p.args(&server, &[]), agent.args, "{goos}: the older server");
        for cli in clis {
            assert_eq!(p.args(&cli, &["pre".into()]), ["pre", "acp", "--process-per-session"], "{cli}");
        }
    }
}
