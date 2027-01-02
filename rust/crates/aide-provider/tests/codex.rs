#![cfg(all(unix, feature = "codex"))]

use std::path::Path;
use std::time::Duration;

use aide_provider::codex::Provider;
use aide_provider::conformance::environ;
use aide_provider::{
    AccountReader, Archiver, Check, Homed, McpServer, Problem, Provider as _, StartSpec, USAGE_FAILED,
};

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Writes the fake CLI at dir/codex: a shell script.
fn fake(dir: &Path, script: &str) -> String {
    let bin = dir.join("codex");
    aide_provider::conformance::write_program(&bin, script);
    s(&bin)
}

/// Go's tests set CODEX_HOME to "" for their run; a test process can't
/// change its environment while others run, so these that read it need
/// it unset.
fn codex_home_unset() -> bool {
    let set = std::env::var("CODEX_HOME").is_ok_and(|v| !v.is_empty());
    if set {
        eprintln!("CODEX_HOME is set: skipped");
    }
    !set
}

/// `TestAccountFolderReachesItsCheck` (工单 #191): with an account's
/// folder set, Codex's check (its version, its sign-in) runs with
/// CODEX_HOME naming it, and its sign-in is that folder's.
#[tokio::test]
async fn account_folder_reaches_its_check() {
    if !codex_home_unset() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let seen = dir.path().join("seen");
    // Signed in only in the account's folder, as Codex keeps it there.
    let bin = fake(
        dir.path(),
        &format!(
            "#!/bin/sh\necho \"$1 ${{CODEX_HOME:-none}}\" >> {}\ncase \"$1\" in --version) echo 'codex-cli 0.171.0';; login) [ -e \"$CODEX_HOME/signed-in\" ] && echo 'Logged in using ChatGPT' || {{ echo 'Not logged in'; exit 1; }};; esac\n",
            s(&seen)
        ),
    );
    let p = Provider::with_binary(&bin);
    assert!(!p.discover(Check::default()).await.logged_in, "signed in with no account");
    let account = dir.path().join("accounts/codex/0123456789abcdef");
    std::fs::create_dir_all(&account).unwrap();
    std::fs::write(account.join("signed-in"), "").unwrap();
    std::fs::remove_file(&seen).unwrap();
    p.set_home(&s(&account));
    let info = p.discover(Check::default()).await;
    assert!(info.logged_in, "not signed in with the account's folder: {info:?}");
    assert_eq!(info.version, "0.171.0");
    let got = std::fs::read_to_string(&seen).unwrap();
    assert_eq!(got.trim(), format!("--version {}\nlogin {}", s(&account), s(&account)), "what it ran");
}

/// `TestArchiveInTheThreadsAccount` (工单 #191): a thread is archived by
/// the Codex of the account its session started with (env), not of the
/// account active now; with none, the system default's.
#[tokio::test]
async fn archive_in_the_threads_account() {
    if !codex_home_unset() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let seen = dir.path().join("seen");
    let bin = fake(dir.path(), &format!("#!/bin/sh\necho \"$1 ${{CODEX_HOME:-none}}\" >> {}\nexit 1\n", s(&seen)));
    let p = Provider::with_binary(&bin);
    p.set_home(&s(&dir.path().join("active")));
    let its = dir.path().join("its");
    let _ = p.archive("t1", true, Some(vec![format!("CODEX_HOME={}", s(&its))])).await;
    let _ = p.archive("t2", true, None).await;
    let got = std::fs::read_to_string(&seen).unwrap();
    assert_eq!(got.trim(), format!("app-server {}\napp-server none", s(&its)), "what it ran");
}

/// Archiving twice, or unarchiving a thread that is not archived, is the
/// thread already as asked: no error; anything else Codex refuses is one.
#[tokio::test]
async fn archive_already_so() {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"#!/bin/sh
while read req; do
  id=$(echo "$req" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$req" in
  *'"thread/archive"'*) echo '{"id":'$id',"error":{"code":-32600,"message":"no rollout found for thread id t1"}}';;
  *'"thread/unarchive"'*) echo '{"id":'$id',"error":{"code":-32600,"message":"thread not loaded: t1"}}';;
  *) echo '{"id":'$id',"result":{}}';;
  esac
done
"#;
    let p = Provider::with_binary(fake(dir.path(), script));
    p.archive("t1", true, None).await.unwrap();
    let e = p.archive("t1", false, None).await.unwrap_err();
    assert_eq!(e.to_string(), "thread not loaded: t1");
}

/// `TestVersionProbeIsNoVerdict`: its --version failing is no verdict
/// (工单 #176): found, its version unknown, signed in as `codex login
/// status` says.
#[tokio::test]
async fn version_probe_is_no_verdict() {
    let dir = tempfile::tempdir().unwrap();
    let bin = fake(
        dir.path(),
        "#!/bin/sh\ncase \"$1\" in --version) echo 'error: unexpected argument' >&2; exit 2;; login) echo 'Logged in using ChatGPT';; esac\n",
    );
    let info = Provider::with_binary(&bin).discover(Check::default()).await;
    assert!(
        info.available && info.version.is_empty() && info.problem == Problem::None && info.logged_in,
        "version unknown, found: {info:?}"
    );
    assert!(info.models_skipped && info.models.is_empty(), "{info:?}");
}

/// Not found: its problem says so.
#[tokio::test]
async fn not_found() {
    let dir = tempfile::tempdir().unwrap();
    let info = Provider::with_binary(s(&dir.path().join("codex"))).discover(Check::default()).await;
    assert!(!info.available && info.problem == Problem::NotFound && info.detail == "codex not found", "{info:?}");
}

/// `TestDiscoverAsksRateLimits`: a check on purpose that may ask asks a
/// signed-in Codex its limits on the app-server that lists its models; one
/// that may not ask does not.
#[tokio::test]
async fn discover_asks_rate_limits() {
    let dir = tempfile::tempdir().unwrap();
    let asked = dir.path().join("asked");
    let script = r#"#!/bin/sh
case "$1" in --version) echo "codex-cli 0.171.0"; exit;; login) echo "Logged in using ChatGPT"; exit;; esac
while read req; do
  id=$(echo "$req" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$req" in
  *'"model/list"'*) echo '{"id":'$id',"result":{"data":[{"id":"gpt-fake","displayName":"Fake","isDefault":true}]}}';;
  *'"account/rateLimits/read"'*) echo x >> ASKED; echo '{"id":'$id',"result":{"rateLimits":{"primary":{"usedPercent":61,"windowDurationMins":10080,"resetsAt":1795678770},"secondary":null,"planType":"pro"}}}';;
  *) echo '{"id":'$id',"result":{}}';;
  esac
done
"#
    .replace("ASKED", &s(&asked));
    let bin = fake(dir.path(), &script);
    let info = Provider::with_binary(&bin).discover(Check::default().on_purpose()).await;
    assert!(info.models.len() == 1 && info.plan_usage.is_none(), "not to ask: {info:?}");
    assert!(info.all_models && info.own.model == "gpt-fake", "{info:?}");
    assert!(!asked.exists(), "asked its limits without ask_usage");
    let info = Provider::with_binary(&bin).discover(Check::default().on_purpose().ask_usage()).await;
    let u = info.plan_usage.clone().unwrap_or_default();
    assert!(
        info.models.len() == 1 && u.plan == "pro" && u.windows.len() == 1 && u.windows[0].utilization == 61.0,
        "asked: {info:?}"
    );
}

/// `TestReadAccount` (工单 #294): an account's folder is given to the
/// app-server asked, never set on the provider; it says the email of a
/// ChatGPT sign-in and its windows, none for an API key, signed out for
/// null; an app-server that does not answer says so as a failed usage.
#[tokio::test]
async fn read_account() {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"#!/bin/sh
[ -f "$CODEX_HOME/dead" ] && exit 1
while read req; do
  id=$(echo "$req" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$req" in
  *'"account/read"'*)
    if [ -f "$CODEX_HOME/email" ]; then echo '{"id":'$id',"result":{"account":{"type":"chatgpt","email":"'$(cat "$CODEX_HOME/email")'","planType":"pro"},"requiresOpenaiAuth":true}}'
    elif [ -f "$CODEX_HOME/apikey" ]; then echo '{"id":'$id',"result":{"account":{"type":"apiKey"},"requiresOpenaiAuth":true}}'
    else echo '{"id":'$id',"result":{"account":null,"requiresOpenaiAuth":true}}'; fi;;
  *'"account/rateLimits/read"'*) echo '{"id":'$id',"result":{"rateLimits":{"primary":{"usedPercent":61,"windowDurationMins":10080,"resetsAt":1795678770},"secondary":null,"planType":"pro"}}}';;
  *) echo '{"id":'$id',"result":{}}';;
  esac
done
"#;
    let p = Provider::with_binary(fake(dir.path(), script));
    let homes: Vec<tempfile::TempDir> = (0..5).map(|_| tempfile::tempdir().unwrap()).collect();
    let home = |i: usize, file: &str| {
        if !file.is_empty() {
            std::fs::write(homes[i].path().join(file), "one@example.com").unwrap();
        }
        s(homes[i].path())
    };
    let c = Check::default();
    let r = p.read_account(c, &home(0, "email"), "", true).await;
    let u = r.usage.clone().unwrap_or_default();
    assert!(
        r.told
            && r.signed_in
            && r.r#as == "one@example.com"
            && u.windows.len() == 1
            && u.windows[0].utilization == 61.0,
        "ChatGPT: {r:?}"
    );
    let r = p.read_account(c, &home(1, "email"), "", false).await;
    assert!(r.r#as == "one@example.com" && r.usage.is_none(), "not asked its usage: {r:?}");
    let r = p.read_account(c, &home(2, "apikey"), "", true).await;
    assert!(r.signed_in && r.r#as.is_empty() && r.usage.is_some(), "an API key: {r:?}");
    let r = p.read_account(c, &home(3, ""), "", true).await;
    assert!(r.told && !r.signed_in && r.usage.is_none(), "signed out: {r:?}");
    let r = p.read_account(c, &home(4, "dead"), "", true).await;
    assert!(!r.told && r.usage.as_ref().is_some_and(|u| u.unavailable == USAGE_FAILED), "no answer: {r:?}");
    assert_eq!(p.home_dir(), "", "the provider's own folder was set");
}

/// `TestP01CodexStartEndsWithContextWhileWriteStuck` (工单 #239, P-01's
/// kind): a Codex that starts the thread and then reads no more is given a
/// first prompt larger than its input holds; Start given up still ends,
/// and so does Codex. The write of the prompt used to keep Start, and so
/// the start of the session, from ending.
#[tokio::test]
async fn start_given_up_while_write_stuck() {
    let dir = tempfile::tempdir().unwrap();
    let pid = dir.path().join("pid");
    // initialize, initialized, thread/start.
    let script = format!(
        "#!/bin/sh\necho $$ > {}\nread l\necho '{{\"id\":1,\"result\":{{}}}}'\nread l\nread l\necho '{{\"id\":2,\"result\":{{\"thread\":{{\"id\":\"t1\"}}}}}}'\nexec sleep 1000\n",
        s(&pid)
    );
    let bin = fake(dir.path(), &script);
    let p = Provider::with_binary(&bin);
    let spec = StartSpec { work_dir: s(dir.path()), prompt: "x".repeat(1 << 20), env: environ(), ..Default::default() };
    assert!(tokio::time::timeout(Duration::from_secs(1), p.start(spec)).await.is_err(), "Start succeeded while stuck");
    let pid: i32 = std::fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    // SAFETY: kill with signal 0 only asks whether the process is there.
    while unsafe { libc::kill(pid, 0) } == 0 {
        assert!(tokio::time::Instant::now() < deadline, "Codex outlived the given-up Start");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A side chat is a fork of the conversation in Codex's read-only sandbox,
/// with none of the user's MCP servers, which the sandbox does not hold;
/// resumed, it runs the same. Where what it has can't be told, it does not
/// start.
#[tokio::test]
async fn side_chat_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    let script = format!(
        r#"#!/bin/sh
while read -r req; do
  echo "$req" >> {}
  id=$(echo "$req" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$req" in
  *'"config/read"'*) [ -e {} ] && echo '{{"id":'$id',"error":{{"code":1,"message":"no"}}}}' ||
    echo '{{"id":'$id',"result":{{"config":{{"mcp_servers":{{"files":{{"command":"x"}}}}}}}}}}';;
  *'"thread/'*) echo '{{"id":'$id',"result":{{"thread":{{"id":"t2"}}}}}}';;
  *'"id":'*) echo '{{"id":'$id',"result":{{}}}}';;
  esac
done
"#,
        s(&log),
        s(&dir.path().join("broken"))
    );
    let p = Provider::with_binary(fake(dir.path(), &script));
    let spec = StartSpec {
        work_dir: s(dir.path()),
        prompt: "hi".into(),
        env: environ(),
        side: true,
        fork_ref: "t1".into(),
        mcp_servers: vec![McpServer { name: "aide".into(), command: "aide".into(), ..Default::default() }],
        ..Default::default()
    };
    let sent = |method: &str| -> serde_json::Value {
        let all = std::fs::read_to_string(&log).unwrap();
        let mut lines = all.lines().map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap());
        lines.find(|l| l["method"] == method).unwrap_or_else(|| panic!("no {method}: {all}"))["params"].clone()
    };
    for (method, thread, spec) in [
        ("thread/fork", "t1", spec.clone()),
        ("thread/resume", "t2", StartSpec { fork_ref: String::new(), resume_ref: "t2".into(), ..spec.clone() }),
    ] {
        let _ = std::fs::remove_file(&log);
        let st = p.start(spec).await.unwrap();
        let got = sent(method);
        assert!(
            got["threadId"] == thread && got["sandbox"] == "read-only" && got["approvalPolicy"] == "never",
            "{got}"
        );
        assert_eq!(got["config"]["mcp_servers"], serde_json::json!({"files": {"enabled": false}}));
        assert_eq!(got["config"]["features"]["apps"], false);
        let _ = st.session.close().await;
    }
    std::fs::write(dir.path().join("broken"), "").unwrap();
    assert!(p.start(spec).await.is_err(), "started without knowing its MCP servers");
}

/// What it takes from the CLI's own updater (工单 #178).
#[tokio::test]
async fn update_command() {
    let p = Provider::with_binary("/opt/codex/bin/codex");
    let u = p.as_updater().expect("an updater");
    assert_eq!(u.update_command(), ("/opt/codex/bin/codex".to_string(), vec!["update".to_string()]));
    assert_eq!(p.as_homed().unwrap().home_var(), "CODEX_HOME");
}
