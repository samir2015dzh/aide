use std::collections::HashMap;

use aide_e2e::*;
use regex::Regex;

/// Work order #39: on a computer whose Aide app is logged in, the CLI logs
/// in through the app (from a terminal with nothing to type, and from the
/// app's own button) with no account or password; it is an agent of its own,
/// listed in the app under the name the CLI shows. Logging it out (the
/// button, or aide auth logout) revokes it; the app's own login is not
/// touched. No password lands in the CLI's files.
pub fn TestCLILogsInThroughTheApp(t: &T) {
    let app_cli = t.temp_dir(); // the CLI home the app's button logs in
    let app_home = format!("AIDE_HOME={app_cli}");
    let w = OwnerMac::new(t, &["AIDE_FAKE_PROVIDERS=1", &app_home]);
    let clients = || -> HashMap<String, lv1::Client> {
        let all = w.app().list_clients(Default::default()).or_fatal(t, "clients").clients;
        all.into_iter().map(|c| (c.client_id.clone(), c)).collect()
    };
    let revoked = |client_id: &str| {
        eventually(t, secs(30), "revoked in the app", || clients().get(client_id).is_none_or(|c| c.revoked));
    };
    let identity = |env: &[String]| {
        let st = w.cli_as(env, MINUTE, &["auth", "status", "-o", "json"]).json();
        st["auth"]["identity"].clone()
    };

    // From a terminal: `aide auth login`, nothing else, no account, no password.
    let term = [format!("AIDE_HOME={}", t.temp_dir()), format!("AIDE_APP_SOCKET={}", w.sock)];
    let in_term = |args: &[&str]| w.cli_as(&term, MINUTE, args);
    let through = ["through the Aide app on this computer"];
    in_term(&["auth", "login", "--name", "desk CLI"]).must(t, "login from a terminal", 0, &through);
    let me = identity(&term);
    if me["client"] != "desk CLI" {
        fatal!(t, "auth status after: {me}");
    }
    let client_id = me["client_id"].as_str().unwrap_or_default();
    let listed = clients().remove(client_id);
    if !listed.as_ref().is_some_and(|c| c.label == "desk CLI" && !c.revoked) {
        fatal!(t, "the app's list: {listed:?}");
    }
    in_term(&["project", "list"]).must(t, "project list", 0, &["demo"]);
    // Logging out revokes it in the app too.
    in_term(&["auth", "logout"]).must(t, "logout", 0, &["the Aide app revoked"]);
    revoked(client_id);

    // From the app's button: the CLI beside aided, in the user's CLI home.
    let cli = w.app().get_local_cli(Default::default()).or_fatal(t, "the local CLI");
    if !cli.found || cli.logged_in {
        fatal!(t, "before: {cli:?}");
    }
    let cli = w.app().log_in_local_cli(Default::default()).or_fatal(t, "log the local CLI in");
    if !cli.logged_in || !cli.same_owner || cli.grant_id.is_empty() || !cli.label.starts_with("client@") {
        fatal!(t, "logged in from the app: {cli:?}\n{}", w.owner().output());
    }
    let by_cli = identity(&[app_home]);
    if by_cli["client"] != *cli.label {
        fatal!(t, "the CLI says {by_cli}, the app {:?}", cli.label);
    }
    // Again: already logged in, nothing new.
    let again = w.app().log_in_local_cli(Default::default()).or_fatal(t, "log it in again");
    if again.client_id != cli.client_id {
        fatal!(t, "again: {again:?}");
    }
    for f in ["state.json", "client.key"] {
        let b = std::fs::read(join(&[&app_cli, f])).unwrap_or_default();
        let secret = String::from_utf8_lossy(&b).contains(PASSWORD);
        if b.is_empty() || secret {
            fatal!(t, "{f}: {} bytes, password in it: {secret}", b.len());
        }
    }
    let out = w.app().log_out_local_cli(Default::default()).or_fatal(t, "log the local CLI out");
    if out.logged_in {
        fatal!(t, "logged out from the app: {out:?}");
    }
    revoked(&cli.client_id);
    // The app itself is still logged in.
    let st = w.app().get_status(Default::default()).or_fatal(t, "status");
    if st.signed_out || st.owner_id.is_empty() {
        fatal!(t, "the app after: {st:?}");
    }
    if w.owner().output().contains(PASSWORD) {
        t.fatal("the password is in aided's log");
    }
}

/// Work order #38: on a Chinese system the CLI's login and auth status read
/// in Chinese end to end; with the language set to English they read as
/// before; -o json is the same either way, field by field.
pub fn TestCLIInChinese(t: &T) {
    let w = OwnerMac::fake(t);
    let home = [format!("AIDE_HOME={}", t.temp_dir()), format!("AIDE_APP_SOCKET={}", w.sock)];
    let zh_env = concat(&home, &["AIDE_LANG=", "LC_ALL=", "LC_MESSAGES=", "LANG=zh_CN.UTF-8"]);
    let en_env = concat(&home, &["AIDE_LANG=en"]);
    let zh = |args: &[&str]| w.cli_as(&zh_env, MINUTE, args);
    let en = |args: &[&str]| w.cli_as(&en_env, MINUTE, args);
    let status = ["auth", "status"];

    zh(&["auth", "login"]).must(t, "login in Chinese", 0, &["已经由本机 Aide 应用登录到", "无需密码"]);
    let s = zh(&status).stdout;
    let chinese =
        ["配置目录", "✓ 身份", "客户端", "属主", "✓ 授权", "全部机器、全部项目", "✓ 中继", "✓ 授权同步", "已是最新"];
    for want in chinese {
        if !s.contains(want) {
            error!(t, "auth status lacks {want:?}:\n{s}");
        }
    }
    for english in ["identity", "grant ", "relay ", "up to date", "all machines", "doesn't expire", "config "] {
        if s.contains(english) {
            error!(t, "auth status still says {english:?}:\n{s}");
        }
    }
    let e = en(&status).stdout;
    if !e.contains("✓ identity") || !e.contains("up to date") {
        fatal!(t, "auth status in English:\n{e}");
    }
    // The JSON is the same document in both, but for the round trip time.
    let ms = Regex::new(r"· \d+ ms").unwrap();
    let json = ["auth", "status", "-o", "json"];
    let (jz, je) = (zh(&json).stdout, en(&json).stdout);
    if ms.replace_all(&jz, "") != ms.replace_all(&je, "") || !je.contains(r#""check": "identity""#) {
        fatal!(t, "json differs:\n{jz}\n{je}");
    }
    // Tables: the header in Chinese, the columns where they were.
    let p = zh(&["project", "list"]);
    if !p.stdout.contains("项目") || !p.stdout.contains("工作区") || p.stdout.contains("WORKSPACE") {
        fatal!(t, "project list in Chinese: {p:?}");
    }
    let start = ["session", "start", "--project", "demo", "--title", "running", "--prompt", "say hi", "--wait"];
    w.cli_as(&en_env, 2 * MINUTE, &start).must(t, "session start", 0, &[]);
    // Its title, running, stays.
    let l = zh(&["session", "list"]);
    if !["会话", "状态", "已完成", " running "].iter().all(|x| l.stdout.contains(x)) {
        fatal!(t, "session list in Chinese:\n{}", l.stdout);
    }
    let h = zh(&["auth", "--help"]);
    if !h.stdout.contains("可用命令") || !h.stdout.contains("检查本客户端的登录") {
        fatal!(t, "help in Chinese:\n{}", h.stdout);
    }
}
