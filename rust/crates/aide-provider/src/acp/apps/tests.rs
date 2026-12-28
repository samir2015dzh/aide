//! appversion_test.go and acp_test.go's desktop apps, Windows' own record
//! of where they are installed stood in for.

use std::collections::BTreeMap;

use serde_json::json;
use std::path::Path;
use std::time::{Duration, SystemTime};

use super::*;
use crate::acp::tests::{fake_bin, fixture, of, real, tmp};
use crate::acp::{AGENTS, Agent};
use crate::{Check, EventKind, Problem, Provider as _};

/// `writeAsar`: an asar archive holding files at its root, and a lib
/// folder, as an app's does; unpacked names files kept beside it.
fn write_asar(path: &str, files: &[(&str, &str)], unpacked: &[&str]) {
    let mut entries = BTreeMap::new();
    entries.insert("lib".to_string(), json!({"files": {"cli.js": {"size": 0, "offset": "0"}}}));
    let mut data = Vec::new();
    for (name, body) in files {
        let e = if unpacked.contains(name) {
            std::fs::create_dir_all(format!("{path}.unpacked")).unwrap();
            std::fs::write(format!("{path}.unpacked/{name}"), body).unwrap();
            json!({"size": body.len(), "unpacked": true})
        } else {
            let e = json!({"size": body.len(), "offset": data.len().to_string()});
            data.extend_from_slice(body.as_bytes());
            e
        };
        entries.insert(name.to_string(), e);
    }
    let js = serde_json::to_vec(&json!({ "files": entries })).unwrap();
    let padded = (js.len() + 3) & !3;
    // A pickle: its payload's size, the string's length, the string, padded to 4.
    let mut header = Vec::new();
    header.extend_from_slice(&((4 + padded) as u32).to_le_bytes());
    header.extend_from_slice(&(js.len() as u32).to_le_bytes());
    header.extend_from_slice(&js);
    header.resize(8 + padded, 0);
    let mut out = Vec::new();
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&(header.len() as u32).to_le_bytes());
    out.extend_from_slice(&header);
    out.extend_from_slice(&data);
    std::fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
    std::fs::write(path, out).unwrap();
}

fn write_file(path: &str, body: &str) {
    std::fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

fn exec_file(path: &str, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    write_file(path, body);
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// `TestAppVersion` (工单 #225): an app's version is its own
/// package.json's, however its code is packed; the CLI script's own
/// package is not the app.
#[test]
fn app_versions() {
    const SCRIPT: &str = "resources/app.asar/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js";
    const PKG: &str = r#"{"name": "deepseek-harness", "version": "0.2.2-rc.5"}"#;
    // Unpacked.
    let d = tmp();
    let app = real(&d);
    write_file(&format!("{app}/resources/app/package.json"), PKG);
    write_file(
        &format!("{app}/resources/app/dsh/node_modules/@deepseek-ai/dsh/package.json"),
        r#"{"version": "0.0.1"}"#,
    );
    assert_eq!(app_version(&format!("{app}/resources/app/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js")), "0.2.2-rc.5");
    // In app.asar, and its script in app.asar.unpacked: the same app.
    let d = tmp();
    let app = real(&d);
    write_asar(&format!("{app}/resources/app.asar"), &[("main.js", "x"), ("package.json", PKG)], &[]);
    assert_eq!(app_version(&format!("{app}/{SCRIPT}")), "0.2.2-rc.5");
    assert_eq!(app_version(&format!("{app}/resources/app.asar.unpacked/lib/cli.js")), "0.2.2-rc.5");
    // In app.asar, package.json unpacked.
    let d = tmp();
    let app = real(&d);
    write_asar(&format!("{app}/resources/app.asar"), &[("package.json", PKG)], &["package.json"]);
    assert_eq!(app_version(&format!("{app}/{SCRIPT}")), "0.2.2-rc.5");
    // A Mac's.
    let d = tmp();
    let app = format!("{}/DSH Desktop.app", real(&d));
    write_asar(&format!("{app}/Contents/Resources/app.asar"), &[("package.json", r#"{"version":"0.2.3"}"#)], &[]);
    assert_eq!(app_version(&format!("{app}/Contents/Resources/app.asar.unpacked/lib/desktop-cli.js")), "0.2.3");
    // As Electron looks: app before app.asar.
    let d = tmp();
    let app = real(&d);
    write_file(&format!("{app}/resources/app/package.json"), r#"{"version":"1.0.0"}"#);
    write_asar(&format!("{app}/resources/app.asar"), &[("package.json", r#"{"version":"2.0.0"}"#)], &[]);
    assert_eq!(app_version(&format!("{app}/{SCRIPT}")), "1.0.0");
    // None that is a version: none, never a stand-in.
    for (name, at, pkg) in [
        ("not in an app", "lib/bin.js", PKG),
        ("no version", SCRIPT, r#"{"name": "deepseek-harness"}"#),
        ("not a version", SCRIPT, r#"{"version": "latest"}"#),
        ("not JSON", SCRIPT, "version: 0.2.2"),
        ("a folder of that name", SCRIPT, ""),
    ] {
        let d = tmp();
        let app = real(&d);
        if pkg.is_empty() {
            std::fs::create_dir_all(format!("{app}/resources/app.asar/package.json")).unwrap();
        } else {
            write_asar(&format!("{app}/resources/app.asar"), &[("package.json", pkg)], &[]);
        }
        assert_eq!(app_version(&format!("{app}/{at}")), "", "{name}");
    }
    // Not an archive.
    let d = tmp();
    let app = real(&d);
    write_file(&format!("{app}/resources/app.asar"), "PK\x03\x04 not asar at all");
    assert_eq!(app_version(&format!("{app}/{SCRIPT}")), "");
}

/// `TestAuditModelNameAndAsarBounds`'s asar (Bug 1.38d): a tiny archive
/// that claims a huge header fails before anything that size is read.
#[test]
fn asar_bounds() {
    let d = tmp();
    let bad = format!("{}/bad.asar", real(&d));
    let mut hdr = Vec::new();
    for v in [4u32, 60 << 20, (60 << 20) - 4, (60 << 20) - 8] {
        hdr.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::write(&bad, hdr).unwrap();
    assert!(asar_file(&bad, "package.json").is_err(), "a truncated huge-header asar");
    // A file's offset past the archive's end.
    let p = format!("{}/off.asar", real(&d));
    write_asar(&p, &[("package.json", r#"{"version":"1.0.0"}"#)], &[]);
    assert_eq!(asar_file(&p, "package.json").unwrap(), br#"{"version":"1.0.0"}"#);
    let mut b = std::fs::read(&p).unwrap();
    b.truncate(b.len() - 2);
    std::fs::write(&p, b).unwrap();
    assert!(asar_file(&p, "package.json").is_err(), "a file past the archive's end");
    assert!(asar_file(&p, "lib").is_err(), "a folder is no file");
}

/// `fakeApp`: a desktop app in dir whose executable, run as Node on its
/// CLI script, is fakeacp (anything else fails).
fn fake_app(dir: &str, a: &App) {
    let app = format!("{dir}/{}", a.bundle);
    let script = format!("{app}/{}", a.script);
    write_file(&script, "");
    exec_file(
        &format!("{app}/{}", a.exec),
        &format!(
            "#!/bin/sh\n[ \"$ELECTRON_RUN_AS_NODE\" = 1 ] && [ \"$1\" = {} ] || exit 3\nshift\nexec {} \"$@\"\n",
            super::super::go_quote(&script),
            super::super::go_quote(&fake_bin())
        ),
    );
}

/// `TestDesktopAppCLI`: without the CLI on PATH, the copy inside the
/// agent's desktop app is used.
#[tokio::test]
async fn desktop_app_cli() {
    let a = App {
        bundle: "Fake Desktop.app".into(),
        exec: "Contents/MacOS/Fake Desktop".into(),
        script: "Contents/Resources/lib/cli.js".into(),
        ..Default::default()
    };
    let (apps, path) = (tmp(), tmp());
    let dir = format!("{}/Applications", real(&apps));
    fake_app(&dir, &a);
    let mut f = fixture(&[]);
    f.p = Provider {
        agent: Agent {
            name: "fake".into(),
            command: "aide-no-such-agent".into(),
            args: vec!["acp".into()],
            apps: vec![a],
            env: vec![format!("FAKE_ACP_STATE={}", f.state)],
            ..Default::default()
        },
        path_env: real(&path),
        app_dirs: vec![dir],
        ..Default::default()
    };
    let info = f.p.discover(Check::default()).await;
    assert!(info.available && info.version == "1.2.3", "info: {info:?}");
    let mut s = f.start("say hello from the app", "", "").await.expect("start");
    let (evs, _) = s.collect().await;
    let msgs = of(&evs, EventKind::AgentMessage);
    assert!(msgs.len() == 1 && msgs[0].text == "hello from the app", "events: {evs:?}");
    s.close().await;
}

/// `TestDesktopAppCLIAsar`: a Windows app installs under the user's
/// Programs, its script inside the app.asar archive, which only the app's
/// own Node reads.
#[test]
fn desktop_app_cli_asar() {
    let (l, path) = (tmp(), tmp());
    let programs = format!("{}/Programs", real(&l));
    let a = App {
        bundle: "Fake Harness".into(),
        exec: "Fake Harness.exe".into(),
        script: "resources/app.asar/dsh/lib/bin.js".into(),
        ..Default::default()
    };
    let app = format!("{programs}/{}", a.bundle);
    write_file(&format!("{app}/resources/app.asar"), "");
    let exe = format!("{app}/{}", a.exec);
    exec_file(&exe, ""); // look_path on Linux needs the execute bit
    let p = Provider {
        agent: Agent {
            name: "fake".into(),
            command: "aide-no-such-agent".into(),
            args: vec!["acp".into()],
            apps: vec![a],
            ..Default::default()
        },
        path_env: real(&path),
        app_dirs: vec![programs],
        ..Default::default()
    };
    let (bin, pre, env) = p.command();
    assert!(
        bin == exe && pre == [format!("{app}/resources/app.asar/dsh/lib/bin.js")] && env == ["ELECTRON_RUN_AS_NODE=1"],
        "command: {bin:?} {pre:?} {env:?}"
    );
}

/// `TestDesktopAppWhereWindowsSays`: DSH Desktop installed in a folder of
/// the user's choosing, which Windows records (2026-11-20: installed and
/// in use, and not found in the two folders looked in): found where
/// Windows says, with either of its program names.
#[test]
fn desktop_app_where_windows_says() {
    let (l, path, d) = (tmp(), tmp(), tmp());
    let app = format!("{}/D/Tools/DSH", real(&d));
    let a = App {
        bundle: "Fake Harness".into(),
        exec: "Fake Harness.exe".into(),
        script: "resources/app.asar/dsh/lib/bin.js".into(),
        windows: crate::WindowsApp {
            names: vec!["Fake Harness".into()],
            exes: vec!["Fake Harness.exe".into(), "Fake Desktop.exe".into()],
            ..Default::default()
        },
    };
    write_file(&format!("{app}/resources/app.asar"), "");
    let exe = format!("{app}/Fake Desktop.exe");
    exec_file(&exe, "");
    let elsewhere = tmp();
    let mut p = Provider {
        agent: Agent {
            name: "fake".into(),
            command: "aide-no-such-agent".into(),
            args: vec!["acp".into()],
            apps: vec![a],
            ..Default::default()
        },
        path_env: real(&path),
        app_dirs: vec![format!("{}/Programs", real(&l))],
        windows_dirs: Some(vec![format!("{}/elsewhere", real(&elsewhere)), app.clone()]),
        ..Default::default()
    };
    let (bin, pre, env) = p.command();
    assert!(
        bin == exe && pre == [format!("{app}/resources/app.asar/dsh/lib/bin.js")] && env.len() == 1,
        "command: {bin:?} {pre:?} {env:?}"
    );
    // Not there, or its script missing: not found.
    p.windows_dirs = Some(vec![real(&elsewhere)]);
    assert_eq!(p.command().0, "", "found in a folder without the app");
}

/// The DSH app where Windows says: found there, and without its CLI (a
/// build that keeps it elsewhere) the agent says the app is there without
/// it, with the app's folder, not that nothing was found
/// (TestDesktopAppScriptHoweverPacked's Windows cases).
#[tokio::test]
async fn dsh_where_windows_says() {
    let (l, path, d) = (tmp(), tmp(), tmp());
    let app = format!("{}/DSH", real(&d));
    exec_file(&format!("{app}/DeepSeek Harness.exe"), "");
    let mut dsh = AGENTS.iter().find(|a| a.name == "deepseek").expect("deepseek").clone();
    dsh.command = "aide-no-such-agent".into();
    let p = Provider {
        agent: dsh,
        path_env: real(&path),
        app_dirs: vec![format!("{}/Programs", real(&l))],
        windows_dirs: Some(vec![app.clone()]),
        ..Default::default()
    };
    let info = p.discover(Check::default()).await;
    assert!(
        info.problem == Problem::AppWithoutCli && info.detail == format!("DeepSeek Harness ({app})"),
        "info: {info:?}"
    );
    let p = Provider { windows_dirs: Some(Vec::new()), ..p };
    assert_eq!(p.discover(Check::default()).await.problem, Problem::NotFound, "no app");

    let bin = format!("{app}/resources/app/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js");
    exec_file(&bin, "");
    let p = Provider { windows_dirs: Some(vec![app.clone()]), ..p };
    let (got, pre, _) = p.command();
    assert!(got == format!("{app}/DeepSeek Harness.exe") && pre == [bin.clone()], "command: {got:?} {pre:?}");
}

/// `TestDesktopAppScriptHoweverPacked`: the app's code unpacked, in
/// app.asar.unpacked, or moved within it: its CLI's script is found by the
/// same package path, and another package's bin.js beside it is not taken
/// for it.
#[test]
fn desktop_app_script_however_packed() {
    const SCRIPT: &str = "resources/app.asar/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js";
    for (name, at) in [
        ("unpacked", "resources/app/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js"),
        ("asar.unpacked", "resources/app.asar.unpacked/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js"),
        ("moved", "resources/app/harness/runtime/node_modules/@deepseek-ai/dsh/lib/bin.js"),
    ] {
        let d = tmp();
        let app = real(&d);
        exec_file(&format!("{app}/resources/app/dsh/node_modules/@deepseek-ai/cordis/bin.js"), "");
        let want = format!("{app}/{at}");
        exec_file(&want, "");
        assert_eq!(app_script(&app, SCRIPT), want, "{name}");
    }
    let d = tmp();
    let app = real(&d);
    exec_file(&format!("{app}/resources/app/dsh/node_modules/@deepseek-ai/cordis/bin.js"), "");
    assert_eq!(app_script(&app, SCRIPT), "", "none");
}

/// `TestVersionNotInHandshake` (工单 #225): DSH's handshake names 0.0.1
/// whatever DSH's version: the version shown is its app's, read again when
/// the app changes; else its CLI's --version; else none, never the
/// handshake's.
#[tokio::test]
async fn version_not_in_handshake() {
    assert!(
        AGENTS.iter().find(|a| a.name == "deepseek").is_some_and(|a| a.version_not_in_handshake),
        "DSH's handshake version is taken for its own"
    );
    let a = App {
        bundle: "Fake Harness.app".into(),
        exec: "Contents/MacOS/Fake Harness".into(),
        script: "Contents/Resources/app.asar.unpacked/lib/cli.js".into(),
        ..Default::default()
    };
    let (apps, path, state) = (tmp(), tmp(), tmp());
    let dir = format!("{}/Applications", real(&apps));
    fake_app(&dir, &a);
    let asar = format!("{dir}/{}/Contents/Resources/app.asar", a.bundle);
    write_asar(&asar, &[("package.json", r#"{"version":"0.2.2-rc.5"}"#)], &[]);
    let fake = |more: &[&str]| {
        let mut env = vec!["FAKE_ACP_AGENT_VERSION=0.0.1".to_string(), format!("FAKE_ACP_STATE={}", real(&state))];
        env.extend(more.iter().map(|s| s.to_string()));
        env
    };
    let mut p = Provider {
        agent: Agent {
            name: "fake".into(),
            command: "aide-no-such-agent".into(),
            args: vec!["acp".into()],
            apps: vec![a],
            version_not_in_handshake: true,
            env: fake(&[]),
            ..Default::default()
        },
        path_env: real(&path),
        app_dirs: vec![dir],
        ..Default::default()
    };
    let info = p.discover(Check::default()).await;
    assert!(info.available && info.version == "0.2.2-rc.5", "the app's version: {info:?}");
    // The app updated: the next check says so.
    write_asar(&asar, &[("package.json", r#"{"version":"0.2.2-rc.10"}"#)], &[]);
    let later = SystemTime::now() + Duration::from_secs(60);
    std::fs::File::options().write(true).open(&asar).unwrap().set_modified(later).unwrap();
    let info = p.discover(Check::default()).await;
    assert_eq!(info.version, "0.2.2-rc.10", "after its update: {info:?}");
    // The app's own unreadable: what its CLI's --version says.
    std::fs::remove_file(&asar).unwrap();
    p.agent.env = fake(&["FAKE_ACP_CLI_VERSION=0.2.2-rc.9"]);
    let info = p.discover(Check::default()).await;
    assert!(info.available && info.version == "0.2.2-rc.9", "its CLI's version: {info:?}");
    p.agent.env = fake(&["FAKE_ACP_CLI_VERSION=0.2.2-rc.9", "FAKE_ACP_NO_VERSION_FLAG=1"]);
    let info = p.discover(Check::default()).await;
    assert!(info.available && info.version.is_empty(), "none to read: {info:?}");
    // Its CLI on its own, not an app's: its --version, or none.
    let mut cli = Provider {
        agent: Agent {
            name: "fake".into(),
            command: "fakeacp".into(),
            version_not_in_handshake: true,
            env: fake(&["FAKE_ACP_CLI_VERSION=0.2.2-rc.9"]),
            ..Default::default()
        },
        binary: fake_bin(),
        ..Default::default()
    };
    let info = cli.discover(Check::default()).await;
    assert!(info.available && info.version == "0.2.2-rc.9", "its CLI's version: {info:?}");
    cli.agent.env = fake(&["FAKE_ACP_CLI_VERSION=0.2.2-rc.9", "FAKE_ACP_NO_VERSION_FLAG=1"]);
    let info = cli.discover(Check::default()).await;
    assert!(info.available && info.version.is_empty(), "none to read: {info:?}");
    // Any other agent's handshake names its own.
    let other = Provider {
        agent: Agent { name: "fake".into(), command: "fakeacp".into(), env: fake(&[]), ..Default::default() },
        binary: fake_bin(),
        ..Default::default()
    };
    assert_eq!(other.discover(Check::default()).await.version, "0.0.1", "another agent");
}
