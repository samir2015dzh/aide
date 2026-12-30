//! claude's own Go tests of what needs no process: the arguments, the
//! result failures, the modes, finding the CLI, the desktop app's record.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::FailureKind;
use serde_json::{Value, json};

use super::desktop::*;
use super::find::*;
use super::session::is_stdin_closed;
use super::*;
use crate::{Error, McpServer, ToolKind};

/// claude's Go testdata, shared with the Go tests.
fn testdata(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../internal/provider/claude/testdata").join(name)
}

fn fixture(name: &str) -> Line {
    serde_json::from_slice(&std::fs::read(testdata(name)).expect("fixture")).expect("a line")
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn joined(a: &[String]) -> String {
    a.join(" ")
}

/// `TestResultFailure`.
#[test]
fn result_failures() {
    let stderr = std::fs::read_to_string(testdata("claude-2.1.292-unknown-model.stderr.txt")).unwrap();
    let line = |subtype: &str, is_error: bool, result: &str| Line {
        subtype: subtype.into(),
        is_error,
        result: result.into(),
        ..Default::default()
    };
    let cases: Vec<(&str, Line, String, FailureKind, &str)> = vec![
        // Real Claude Code 2.1.292 result lines.
        (
            "resume not found",
            fixture("claude-2.1.292-resume-not-found.result.json"),
            String::new(),
            FailureKind::FAILURE_KIND_RESUME_REJECTED,
            "No conversation found",
        ),
        (
            "unknown model",
            fixture("claude-2.1.292-unknown-model.result.json"),
            stderr,
            FailureKind::FAILURE_KIND_MODEL_UNAVAILABLE,
            "issue with the selected model",
        ),
        // Provider result shapes and the CLI's subtypes.
        (
            "context exhausted reported as success",
            Line { terminal_reason: "prompt_too_long".into(), ..line("success", false, "Prompt is too long") },
            String::new(),
            FailureKind::FAILURE_KIND_CONTEXT_OVERFLOW,
            "Prompt is too long",
        ),
        (
            "max turns",
            line("error_max_turns", true, ""),
            String::new(),
            FailureKind::FAILURE_KIND_LIMIT_REACHED,
            "maximum number of turns",
        ),
        (
            "rate limited",
            Line { api_error_status: 429, ..line("", true, "API Error: Request rejected") },
            String::new(),
            FailureKind::FAILURE_KIND_RATE_LIMIT,
            "Request rejected",
        ),
        (
            "login only on stderr",
            line("error_during_execution", true, ""),
            "warn: x\nInvalid API key · Please run /login\n".into(),
            FailureKind::FAILURE_KIND_AUTH,
            "Please run /login",
        ),
        (
            "unrecognized",
            line("error_during_execution", true, ""),
            String::new(),
            FailureKind::FAILURE_KIND_UNKNOWN,
            "error_during_execution",
        ),
    ];
    for (name, l, stderr, want, msg) in cases {
        let f = result_failure(&l, &stderr);
        assert!(
            f.as_ref().is_some_and(|f| f.kind == want && f.message.contains(msg)),
            "{name}: got {f:?}, want {want:?} containing {msg:?}"
        );
    }
    assert_eq!(result_failure(&line("success", false, "done"), ""), None);
}

/// A null where Go's struct has a string leaves it empty, as Go's
/// json.Unmarshal does: the line is still read.
#[test]
fn lines_take_nulls() {
    let l: Line = serde_json::from_str(
        r#"{"type":"assistant","parent_tool_use_id":null,"message":{"content":[]},"usage":null,"errors":null}"#,
    )
    .unwrap();
    assert_eq!((l.r#type.as_str(), l.parent_tool_id.as_str()), ("assistant", ""));
    assert!(serde_json::from_str::<Line>(r#""a string""#).is_err());
}

/// `TestModelArgs`: the model and effort a session runs with go on the
/// command line, for it alone; unset, Claude Code's own settings apply.
#[test]
fn model_args() {
    let a = joined(&args(&StartSpec { model: "opus".into(), effort: "low".into(), ..Default::default() }));
    assert!(a.contains("--model opus") && a.contains("--effort low"), "{a}");
    let a = joined(&args(&StartSpec::default()));
    assert!(
        a.contains(r#"--settings {"crossSessionInbound":"refuse"}"#),
        "Claude Code's own inbox must stay shut: {a}"
    );
    assert!(!a.contains("--model") && !a.contains("--effort"), "{a}");
}

/// `TestInstructionsArgs`.
#[test]
fn instructions_args() {
    let a = args(&StartSpec { instructions: "# 受管工作区\nline two".into(), ..Default::default() });
    let i = a.iter().position(|x| x == "--append-system-prompt").expect("--append-system-prompt");
    assert_eq!(a[i + 1], "# 受管工作区\nline two");
    assert!(!args(&StartSpec::default()).contains(&"--append-system-prompt".to_string()), "added without instructions");
}

/// `TestEphemeralArgs`: a one-off turn (工单 #222) is kept nowhere and has
/// none of the owner's MCP servers; any other keeps its session.
#[test]
fn ephemeral_args() {
    let a = joined(&args(&StartSpec { model: "haiku".into(), ephemeral: true, ..Default::default() }));
    assert!(
        a.contains("--no-session-persistence") && a.contains("--strict-mcp-config") && a.contains("--model haiku"),
        "{a}"
    );
    let a = joined(&args(&StartSpec::default()));
    assert!(!a.contains("--no-session-persistence") && !a.contains("--strict-mcp-config"), "{a}");
}

/// TestAskUserQuestion's and TestDraftsAddUpToMessage's arguments: Aide is
/// the permission host, and the reply streams.
#[test]
fn host_and_stream_args() {
    let a = joined(&args(&StartSpec::default()));
    assert!(a.contains("--permission-prompt-tool stdio") && !a.contains("--permission-prompts"), "{a}");
    assert!(a.contains("--include-partial-messages"), "drafts need --include-partial-messages");
    let a = joined(&args(&StartSpec { resume_ref: "r".into(), new_ref: "n".into(), ..Default::default() }));
    assert!(a.contains("--resume r") && !a.contains("--session-id"), "{a}");
    let a = joined(&args(&StartSpec { new_ref: "n".into(), read_dirs: vec!["/x".into()], ..Default::default() }));
    assert!(a.contains("--session-id n") && a.contains("--add-dir /x"), "{a}");
}

/// `TestAuditMCPConfigFileHidesSecretsFromArgv`: the MCP servers' tokens
/// go in a file only its owner reads, never on the command line.
#[test]
fn mcp_config_file_hides_secrets() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = StartSpec {
        temp_dir: s(tmp.path()),
        mcp_servers: vec![McpServer {
            name: "aide".into(),
            command: "/usr/local/bin/aided".into(),
            args: vec!["message-mcp".into()],
            env: [("AIDE_TOOLS_TOKEN", "super-secret-token"), ("AIDE_TOOLS_SOCKET", "/tmp/s.sock")]
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }],
        ..Default::default()
    };
    let path = write_mcp_config_file(&spec).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let cfg: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        cfg,
        json!({"mcpServers": {"aide": {"type": "stdio", "command": "/usr/local/bin/aided", "args": ["message-mcp"],
            "env": {"AIDE_TOOLS_TOKEN": "super-secret-token", "AIDE_TOOLS_SOCKET": "/tmp/s.sock"}}}})
    );
    let a = args_with_mcp_config(&spec, &path);
    assert!(!joined(&a).contains("super-secret-token"), "argv must not contain AIDE_TOOLS_TOKEN: {a:?}");
    let i = a.iter().position(|x| x == "--mcp-config").expect("--mcp-config");
    assert_eq!(a[i + 1], path);
    assert_eq!(a.iter().filter(|x| *x == "--mcp-config").count(), 1);
    // On the command line (Args alone), as Go writes it: keys sorted.
    let a = args(&spec);
    let i = a.iter().position(|x| x == "--mcp-config").unwrap();
    assert!(
        a[i + 1]
            .starts_with(r#"{"mcpServers":{"aide":{"args":["message-mcp"],"command":"/usr/local/bin/aided","env":{"#)
    );
    std::fs::remove_file(path).unwrap();
}

fn ids(ms: &[crate::Mode]) -> Vec<String> {
    ms.iter().map(|m| m.id.clone()).collect()
}

/// `TestModes`'s list and `TestNativeModeList` (工单 #180 C, #200).
#[test]
fn native_mode_list() {
    assert_eq!(ids(&crate::preset_modes()), ["read-only", "workspace-write", "danger-full-access"]);
    let want = [
        "default",
        "acceptEdits",
        "plan",
        "auto",
        "dontAsk",
        "bypassPermissions",
        "read-only",
        "workspace-write",
        "danger-full-access",
    ];
    assert_eq!(ids(&modes()), want);
    assert_eq!(DEFAULT_MODE, "danger-full-access");
    for m in want {
        assert!(valid_mode(m), "{m} not valid");
    }
    assert!(valid_mode("") && !valid_mode("yolo"));
}

/// `TestNativeModeArgs`: one of its own modes goes to the CLI as
/// --permission-mode, bypass only within reach; a preset, or none, skips
/// every check, Aide's gate deciding.
#[test]
fn native_mode_args() {
    for (mode, want) in [
        ("auto", "--permission-mode auto --allow-dangerously-skip-permissions"),
        ("default", "--permission-mode default --allow-dangerously-skip-permissions"),
        ("plan", "--permission-mode plan --allow-dangerously-skip-permissions"),
        ("bypassPermissions", "--permission-mode bypassPermissions --allow-dangerously-skip-permissions"),
        ("", "--dangerously-skip-permissions"),
        ("workspace-write", "--dangerously-skip-permissions"),
    ] {
        let a = args(&StartSpec { mode: mode.into(), ..Default::default() });
        assert!(joined(&a).contains(&format!("stdio {want} --settings")), "mode {mode:?}: {a:?}");
        if is_native(mode) {
            assert!(!a.contains(&"--dangerously-skip-permissions".to_string()), "mode {mode:?} skips every check");
        }
    }
}

/// `TestWithinCeiling`: a project's preset holds Claude Code's modes by
/// what each lets it do unasked.
#[test]
fn within_ceiling() {
    let all = [
        "",
        "default",
        "acceptEdits",
        "plan",
        "auto",
        "dontAsk",
        "bypassPermissions",
        "read-only",
        "workspace-write",
        "danger-full-access",
    ];
    for (ceiling, want) in [
        ("", &all[..]),
        ("read-only", &["default", "plan", "dontAsk", "read-only"][..]),
        ("workspace-write", &["default", "acceptEdits", "plan", "dontAsk", "read-only", "workspace-write"][..]),
        ("danger-full-access", &all[..]),
    ] {
        let mut got: Vec<&str> = all.iter().copied().filter(|m| within(m, ceiling)).collect();
        let mut want = want.to_vec();
        got.sort();
        want.sort();
        assert_eq!(got, want, "within {ceiling:?}");
    }
}

/// TestNativeModeCanUseToolGate's classification: PowerShell is a shell.
#[test]
fn classify_tools() {
    assert_eq!(classify("PowerShell", &json!({"command": "Get-Process"})).kind, ToolKind::Shell);
    assert_eq!(classify("pwsh", &json!({"command": "ls"})).kind, ToolKind::Shell);
    let a = classify("Grep", &json!({"pattern": "fn", "path": "src"}));
    assert_eq!((a.kind, a.summary.as_str(), a.paths.clone()), (ToolKind::Search, "fn src", vec!["src".to_string()]));
    let a = classify("mcp__aide__send", &json!({"description": "d"}));
    assert_eq!((a.kind, a.summary.as_str()), (ToolKind::Mcp, "d"));
    let a = classify("Write", &json!({"file_path": "/w/x"}));
    assert_eq!(
        (a.kind, a.paths.clone(), a.raw.clone()),
        (ToolKind::Edit, vec!["/w/x".to_string()], br#"{"file_path":"/w/x"}"#.to_vec())
    );
    assert!(classify("Task", &Value::Null).raw.is_empty());
}

/// `TestIsStdinClosed*`: the closed pipe, however its error words it.
#[test]
fn stdin_closed() {
    for e in [
        "write |1: broken pipe",
        "write |1: file already closed",
        "io: read/write on closed pipe",
        "The pipe is being closed.",
    ] {
        assert!(is_stdin_closed(&Error::new(e)), "{e}");
    }
    for e in ["permission denied", "write |1: permission denied"] {
        assert!(!is_stdin_closed(&Error::new(e)), "{e}");
    }
}

#[cfg(unix)]
fn write_exe(p: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// `TestDesktopCLI`: without a CLI install, the newest Claude Code the
/// desktop app keeps is used, and it is the Claude Code it says.
#[cfg(unix)]
#[tokio::test]
async fn desktop_cli_is_the_newest() {
    let home = tempfile::tempdir().unwrap();
    let base = home.path().join("Library/Application Support/Claude/claude-code");
    let mk = |version: &str, build: &str| {
        let bin = base.join(version).join(build).join("claude.app/Contents/MacOS/claude");
        write_exe(&bin, &format!("#!/bin/sh\necho '{version} (Claude Code)'\n"));
        s(&bin)
    };
    mk("2.1.99", "aaa");
    let newest = mk("2.1.299", "bbb");
    std::fs::create_dir_all(base.join("2.1.300").join("ccc")).unwrap(); // a download not finished
    assert_eq!(desktop_cli(&s(home.path())), newest);
    let info = crate::Provider::discover(&Provider::with_binary(newest), crate::Check::default()).await;
    assert!(info.available && info.version == "2.1.299", "{info:?}");
}

/// `TestWindowsDesktopCLI`: the Windows folders the desktop app keeps
/// Claude Code in, found by the rule they follow; the app installed
/// without it.
#[cfg(unix)]
#[test]
fn windows_desktop_cli_layouts() {
    let mk = |user_data: &Path, version: &str, hash: &str| {
        let mut dir = user_data.join("claude-code").join(version);
        if !hash.is_empty() {
            dir = dir.join(hash);
        }
        let bin = dir.join("claude.exe");
        write_exe(&bin, "");
        s(&bin)
    };
    let tmp = || tempfile::tempdir().unwrap();
    // none
    assert_eq!(windows_desktop_cli("", ""), "");
    let (app_data, local) = (tmp(), tmp());
    let (ad, la) = (s(app_data.path()), s(local.path()));
    assert_eq!(windows_desktop_cli(&ad, &la), "");
    assert!(!windows_app(&ad, &la, &[], &[]), "no app: reported installed");
    std::fs::create_dir_all(app_data.path().join("Claude/claude-code/2.1.300")).unwrap();
    assert_eq!(windows_desktop_cli(&ad, &la), "", "empty version folder");
    assert!(!windows_app(&ad, &la, &[], &[]), "the app's data left behind taken for the app");
    let stub = local.path().join("AnthropicClaude").join("claude.exe");
    write_exe(&stub, "");
    assert!(windows_app(&ad, &la, &[], &[]), "app without its CLI: not reported");
    assert_eq!(running_cli(&[s(&stub)]), "", "the installer's claude.exe taken for Claude Code");

    // store package
    let (app_data, local) = (tmp(), tmp());
    let (ad, la) = (s(app_data.path()), s(local.path()));
    let mut resource: Vec<String> =
        vec!["Claude_6.6395.1.0_neutral_split.language-en_pzs8sxrjxfjjc".into(), "ClaudeNotes_1.0.0.0_x64__abc".into()];
    assert!(!windows_app(&ad, &la, &[], &resource), "a resource package, or another app, taken for the app");
    resource.push("Claude_6.6395.1.0_x64__pzs8sxrjxfjjc".into());
    assert!(windows_app(&ad, &la, &[], &resource), "the registered package: not reported");
    std::fs::create_dir_all(local.path().join("Packages/AnthropicPBC.Claude_pzs8sxrjxfjjc/LocalCache")).unwrap();
    assert!(windows_app(&ad, &la, &[], &[]), "the package's folder: not reported");

    // both depths, newest
    let (app_data, local) = (tmp(), tmp());
    let (ad, la) = (s(app_data.path()), s(local.path()));
    let ud = app_data.path().join("Claude");
    mk(&ud, "2.1.99", "");
    let newest = mk(&ud, "2.1.299", "0f3a9c");
    assert_eq!(windows_desktop_cli(&ad, &la), newest);
    let flat = mk(&ud, "2.1.300", "");
    assert_eq!(windows_desktop_cli(&ad, &la), flat);

    // msix and 3p
    let (app_data, local) = (tmp(), tmp());
    let (ad, la) = (s(app_data.path()), s(local.path()));
    mk(&app_data.path().join("Claude"), "2.0.5", "");
    let msix = mk(&local.path().join("Packages/Claude_pzs8sxrjxfjjc/LocalCache/Roaming/Claude"), "2.1.10", "abc");
    assert_eq!(windows_desktop_cli(&ad, &la), msix);
    let three_p = mk(&local.path().join("Claude-3p"), "2.1.11", "");
    assert_eq!(windows_desktop_cli(&ad, &la), three_p);
    assert_eq!(windows_desktop_cli("", &la), three_p, "without APPDATA");

    for user_data in [
        "Packages/Claude_pzs8sxrjxfjjc/LocalCache/Roaming/Claude-3p",
        "Packages/Claude_pzs8sxrjxfjjc/LocalCache/Local/Claude",
        "Packages/Claude_pzs8sxrjxfjjc/LocalCache/Local/Claude-3p",
        "Claude",
        "Claude-Data/claude_pzs8sxrjxfjjc",
    ] {
        let (app_data, local) = (tmp(), tmp());
        let want = mk(&local.path().join(user_data), "2.1.308", "b1f2");
        assert_eq!(windows_desktop_cli(&s(app_data.path()), &s(local.path())), want, "{user_data}");
    }
    // another Claude folder, two down
    let (app_data, local) = (tmp(), tmp());
    let want = mk(&app_data.path().join("claude-next/a/b"), "3.0.1", "");
    assert_eq!(windows_desktop_cli(&s(app_data.path()), &s(local.path())), want);
    // not another app's, nor its VM's
    let (app_data, local) = (tmp(), tmp());
    mk(&local.path().join("OtherApp"), "9.9.9", "");
    write_exe(&local.path().join("Claude/claude-code-vm/2.1.326/claude.exe"), "");
    mk(&local.path().join("Claude/a/b/c"), "2.1.1", ""); // three down
    assert_eq!(windows_desktop_cli(&s(app_data.path()), &s(local.path())), "");
    // the app running, its data not fetched yet
    let (app_data, local, apps) = (tmp(), tmp(), tmp());
    let pkg = s(&apps.path().join("WindowsApps/Claude_6.6395.1.0_x64__pzs8sxrjxfjjc/app/Claude.exe"));
    assert!(!windows_app(&s(app_data.path()), &s(local.path()), &[], &[]));
    assert!(windows_app(&s(app_data.path()), &s(local.path()), std::slice::from_ref(&pkg), &[]));
    assert_eq!(running_cli(&[pkg]), "", "the app taken for Claude Code");
    // roaming 3p
    let (app_data, local) = (tmp(), tmp());
    let want = mk(&app_data.path().join("Claude-3p"), "2.1.308", "");
    assert_eq!(windows_desktop_cli(&s(app_data.path()), &s(local.path())), want);
}

/// `TestRunningCLI`: the Claude Code the app's Code page runs is found by
/// its running program; the app itself (app.asar beside it) is not.
#[cfg(unix)]
#[test]
fn running_cli_is_not_the_app() {
    let root = tempfile::tempdir().unwrap();
    let app = root.path().join("AnthropicClaude/app-1.2.3/claude.exe");
    let cli = root.path().join("Somewhere/claude-code/9.9.9/claude.exe");
    for f in [&app, &cli, &app.parent().unwrap().join("resources/app.asar")] {
        write_exe(f, "");
    }
    assert_eq!(running_cli(&[s(&app)]), "");
    assert_eq!(running_cli(&[s(&app), s(&cli)]), s(&cli));
    assert_eq!(running_cli(&[s(&root.path().join("gone/claude.exe"))]), "");
}

/// `TestWithoutAppAliases`.
#[cfg(unix)]
#[test]
fn without_app_aliases_drops_windowsapps() {
    let path = "C/Users/u/AppData/Local/Microsoft/WindowsApps:C/Users/u/.local/bin:C/Tools/WindowsApps";
    assert_eq!(without_app_aliases(path), "C/Users/u/.local/bin:C/Tools/WindowsApps");
}

fn desktop_fixture(index: &Path, account: &str, org: &str, modified: SystemTime) -> String {
    let dir = index.join(account).join(org);
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join(format!("local_{account}{org}.json"));
    std::fs::write(&f, r#"{"sessionId":"local_x","cliSessionId":"x"}"#).unwrap();
    std::fs::File::options().write(true).open(&f).unwrap().set_modified(modified).unwrap();
    s(&dir)
}

/// `TestDesktopAccountDir`: new records go to the account and organization
/// the desktop app wrote to last, wherever it keeps its data.
#[test]
fn desktop_account_dir_is_the_last_written() {
    let t0 = SystemTime::now() - Duration::from_secs(3600);
    let tmp = || tempfile::tempdir().unwrap();
    let h = tmp();
    assert!(desktop_account_dir(&desktop_indexes(&s(h.path()), "", "")).is_err(), "no app: a folder");
    let (home, app_data, local) = (tmp(), tmp(), tmp());
    std::fs::create_dir_all(app_data.path().join("Claude/claude-code-sessions")).unwrap();
    std::fs::create_dir_all(home.path().join("Library/Application Support/Claude/claude-code-sessions/acct/org"))
        .unwrap();
    assert!(
        desktop_account_dir(&desktop_indexes(&s(home.path()), &s(app_data.path()), &s(local.path()))).is_err(),
        "no record: a folder"
    );
    type Index = fn(&Path, &Path, &Path) -> PathBuf;
    let cases: [(&str, Index); 5] = [
        ("macOS", |h, _, _| h.join("Library/Application Support/Claude/claude-code-sessions")),
        ("macOS 3p", |h, _, _| h.join("Library/Application Support/Claude-3p/claude-code-sessions")),
        ("Windows", |_, a, _| a.join("Claude/claude-code-sessions")),
        ("Windows MSIX", |_, _, l| {
            l.join("Packages/Claude_pzs8sxrjxfjjc/LocalCache/Roaming/Claude/claude-code-sessions")
        }),
        ("Windows 3p", |_, _, l| l.join("Claude-3p/claude-code-sessions")),
    ];
    for (name, index) in cases {
        let (home, app_data, local) = (tmp(), tmp(), tmp());
        let want = desktop_fixture(&index(home.path(), app_data.path(), local.path()), "acct", "org", t0);
        let got = desktop_account_dir(&desktop_indexes(&s(home.path()), &s(app_data.path()), &s(local.path())));
        assert_eq!(got.ok().map(PathBuf::from), Some(PathBuf::from(want)), "{name}");
    }
    let (home, app_data, local) = (tmp(), tmp(), tmp());
    let idx = app_data.path().join("Claude/claude-code-sessions");
    desktop_fixture(&idx, "old-acct", "org", t0 + Duration::from_secs(180)); // signed out since
    desktop_fixture(&idx, "acct", "org-a", t0);
    let want = desktop_fixture(&idx, "acct", "org-b", t0 + Duration::from_secs(300));
    desktop_fixture(
        &local.path().join("Claude-3p/claude-code-sessions"),
        "acct3p",
        "org",
        t0 + Duration::from_secs(60),
    );
    let got = desktop_account_dir(&desktop_indexes(&s(home.path()), &s(app_data.path()), &s(local.path())));
    assert_eq!(got.ok().map(PathBuf::from), Some(PathBuf::from(want)), "several accounts and organizations");
}

/// `TestDesktopRecordGolden`: the record is the one the desktop app writes
/// when it imports a CLI session, with Aide's title; one already there is
/// never replaced.
#[test]
fn desktop_record_golden() {
    let r = new_desktop_record(
        "6f1a3c1e-6c2a-4c55-9a51-1b2f3c4d5e6f",
        r"C:\Users\owner\work\aide",
        &desktop_title("aide", "Muse", "Fix the login page"),
        1789000000123,
    );
    let dir = tempfile::tempdir().unwrap();
    let path = write_desktop_record(&s(dir.path()), &r).unwrap();
    assert!(path.ends_with("local_6f1a3c1e-6c2a-4c55-9a51-1b2f3c4d5e6f.json"), "{path}");
    let got = std::fs::read_to_string(&path).unwrap();
    let want = std::fs::read_to_string(testdata("desktop-record.json")).unwrap();
    assert_eq!(got.trim(), want.trim());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "files left beside the record");
    std::fs::write(&path, "{}").unwrap();
    assert!(write_desktop_record(&s(dir.path()), &r).is_err(), "replaced a record");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "files left beside the record");
}

/// `TestDesktopTitle`.
#[test]
fn desktop_titles() {
    for (project, requester, title, want) in [
        ("aide", "Muse", "Fix the login page", "aide · Muse via Aide · Fix the login page"),
        ("aide", "", "Fix it", "aide · Aide · Fix it"),
        ("", "", "", "Aide"),
    ] {
        assert_eq!(desktop_title(project, requester, title), want);
    }
}

fn write_config(dir: &Path, fields: &Value) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("config.json"), fields.to_string()).unwrap();
}

/// `TestDesktopSignedIn`: signed in in the desktop app is read from its
/// settings wherever the app keeps them; signed out is not signed in, and
/// neither is a config.json elsewhere.
#[test]
fn desktop_signed_in_where_it_keeps_its_settings() {
    let signed_in = json!({"oauth:tokenCacheV2": "opaque", "lastKnownAccountUuid": "00000000-0000-4000-8000-000000000000", "windowSizeWasSignedIn": true, "first_launch_at": 1});
    type Dir = fn(&Path, &Path, &Path) -> PathBuf;
    let cases: [(&str, Dir, bool); 4] = [
        ("MSIX, Claude-Data", |_, _, l| l.join("Claude-Data/claude_pub1hash"), true),
        ("installer, %APPDATA%\\Claude, Code never opened", |_, a, _| a.join("Claude"), false),
        (
            "MSIX, redirected into its package",
            |_, _, l| l.join("Packages/Claude_other9/LocalCache/Roaming/Claude"),
            true,
        ),
        ("macOS", |h, _, _| h.join("Library/Application Support/Claude"), false),
    ];
    for (name, dir, code) in cases {
        let (home, app_data, local) =
            (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dirs = || desktop_user_data(&s(home.path()), &s(app_data.path()), &s(local.path()));
        assert!(!desktop_signed_in(&dirs()), "{name}: no app: signed in");
        let dir = dir(home.path(), app_data.path(), local.path());
        if code {
            std::fs::create_dir_all(dir.join("claude-code/2.1.326/b1")).unwrap();
        }
        write_config(&dir, &signed_in);
        assert!(desktop_signed_in(&dirs()), "{name}: signed in at {dir:?}: not seen in {:?}", dirs());
        write_config(
            &dir,
            &json!({"oauth:tokenCache": "opaque", "lastKnownAccountUuid": "u", "windowSizeWasSignedIn": true}),
        );
        assert!(desktop_signed_in(&dirs()), "{name}: oauth:tokenCache: not signed in");
        for (what, f) in [
            (
                "signed out",
                Some(
                    json!({"oauth:tokenCacheV2": "opaque", "lastKnownAccountUuid": "u", "windowSizeWasSignedIn": false}),
                ),
            ),
            ("no token cache", Some(json!({"lastKnownAccountUuid": "u", "windowSizeWasSignedIn": true}))),
            (
                "empty token",
                Some(json!({"oauth:tokenCacheV2": "", "lastKnownAccountUuid": "u", "windowSizeWasSignedIn": true})),
            ),
            ("no account", Some(json!({"oauth:tokenCacheV2": "opaque", "windowSizeWasSignedIn": true}))),
            ("no window flag", Some(json!({"oauth:tokenCacheV2": "opaque", "lastKnownAccountUuid": "u"}))),
            ("not JSON at all", None),
            ("first launch only", Some(json!({"first_launch_at": 1}))),
        ] {
            match f {
                Some(f) => write_config(&dir, &f),
                None => std::fs::write(dir.join("config.json"), "{oops").unwrap(),
            }
            assert!(!desktop_signed_in(&dirs()), "{name}: {what}: signed in");
            assert!(desktop_state(&dirs()).0, "{name}: {what}: not installed");
        }
    }
    let (home, app_data, local) =
        (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write_config(&local.path().join("SomethingElse"), &signed_in);
    assert!(
        !desktop_signed_in(&desktop_user_data(&s(home.path()), &s(app_data.path()), &s(local.path()))),
        "another app's config.json: signed in"
    );
}

#[test]
fn versions_sort_by_number() {
    assert!(version_key("2.1.300") > version_key("2.1.99"));
    assert_eq!(version_key("x.2"), vec![0, 2]);
}
