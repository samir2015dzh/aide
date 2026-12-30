//! The command line's words (tests/golden, first Go's): every command's
//! help, what it completes to, and what it says to a command line it can't
//! take, in English, in Chinese and as JSON. Nothing here is logged in, and
//! no command gets as far as a server; what they do there is e2e's
//! (e2e/rust-cli.txt).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use aide_fakes::golden::text;

/// Commands their groups' help does not list.
const HIDDEN: [&[&str]; 4] = [&["login"], &["link"], &["session", "send"], &["message", "watch"]];

/// The exit code and the two streams.
fn run(bin: &Path, home: &Path, env: &[(&str, &str)], args: &[String]) -> (Option<i32>, String, String) {
    let mut cmd = Command::new(bin);
    for (k, _) in std::env::vars_os() {
        let name = k.to_string_lossy();
        if ["AIDE_", "HERMESH_", "LC_", "LANG"].iter().any(|p| name.starts_with(p)) {
            cmd.env_remove(&k);
        }
    }
    cmd.env("HOME", home).env("USERPROFILE", home).env("AIDE_HOME", home.join("cli")).env("AIDE_LINK", "off");
    // No Aide app of this computer's either.
    cmd.env("AIDE_APP_SOCKET", home.join("none.sock"));
    let o = cmd.envs(env.iter().copied()).args(args).stdin(Stdio::null()).output().unwrap();
    let read = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (o.status.code(), read(&o.stdout), read(&o.stderr))
}

/// Every command, by the help printed for each.
fn commands(aide: &Path, home: &Path) -> Vec<Vec<String>> {
    let mut all = vec![vec![]];
    let mut i = 0;
    while i < all.len() {
        let mut args: Vec<String> = all[i].clone();
        args.push("--help".into());
        let (_, help, _) = run(aide, home, &[], &args);
        let listed = help.split_once("Available Commands:\n").map(|(_, l)| l).unwrap_or_default();
        for line in listed.lines().take_while(|l| !l.is_empty()) {
            let mut path = all[i].clone();
            path.push(line.split_whitespace().next().unwrap().into());
            all.push(path);
        }
        i += 1;
    }
    all.extend(HIDDEN.map(|p| p.iter().map(|s| s.to_string()).collect()));
    all
}

/// What each command line prints, one after the other; what an earlier one
/// printed is not told again.
fn told(aide: &Path, home: &Path, env: &[(&str, &str)], lines: &[Vec<String>]) -> String {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let said = std::sync::Mutex::new(vec![(None, String::new(), String::new()); lines.len()]);
    std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(args) = lines.get(i) else { return };
                    let r = run(aide, home, env, args);
                    said.lock().unwrap()[i] = r;
                }
            });
        }
    });
    let mut all = String::new();
    let mut before = std::collections::HashMap::new();
    for (args, (code, out, err)) in lines.iter().zip(said.into_inner().unwrap()) {
        let line = args.join(" ");
        all += &format!("$ aide {line}\n");
        let said = format!("{out}{}{err}", if err.is_empty() { "" } else { "[stderr]\n" });
        let said = format!("{said}[exit {}]\n\n", code.unwrap_or(-1)).replace(home.to_str().unwrap(), "$HOME");
        match before.get(&said) {
            Some(first) => all += &format!("[as aide {first}]\n"),
            None => {
                all += &said;
                before.insert(said, line);
            }
        }
    }
    all
}

#[test]
fn words() {
    let aide = PathBuf::from(env!("CARGO_BIN_EXE_aide"));
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let commands = commands(&aide, home);
    assert!(commands.len() > 50, "{commands:?}");
    let v = |a: &[&str]| -> Vec<String> { a.iter().map(|s| s.to_string()).collect() };
    let each = |before: &[&str], after: &[&str]| -> Vec<Vec<String>> {
        commands.iter().map(|c| [v(before), c.clone(), v(after)].concat()).collect()
    };
    let helps = each(&[], &["--help"]);
    let mut wrong = [
        each(&["help"], &[]),
        each(&[], &["--nope"]),
        each(&[], &["-Z", "-o", "json"]),
        each(&[], &["--output", "xml"]),
        each(&[], &["--output"]),
        each(&[], &["--help=maybe"]),
        each(&["__complete"], &[""]),
        each(&["__completeNoDesc"], &["--"]),
        each(&[], &["x", "y", "z", "w"]),
    ]
    .concat();
    // `aide automation create x` ended Go's in a nil pointer.
    wrong.retain(|c| !c.join(" ").starts_with("automation create x"));
    for line in [
        "nosuch",
        "sesion",
        "session lst",
        "help nosuch",
        "help session nosuch",
        "completion bash",
        "completion zsh --no-descriptions",
        "completion fish",
        "completion powershell",
        "completion tcsh",
        "version",
        "version -ojson",
        "-oyaml version",
        "--as= version",
        "--as a/b version",
        "session wait --timeout x s",
        "session events --limit 99999999999 s",
        "session list --archived=maybe",
        "message send",
        "message send --to x",
        "message hook other",
        "message watch",
        "message wake --authorization-file /none",
        "session start",
        "session start --wait=3",
        "login --yes",
        "auth login",
        "auth login --from-app",
        "auth logout",
        "auth status",
        "session list",
        "session get a b",
        "session push s_1",
        "machine exec --timeout -3",
        "message contacts",
        "roster",
        "agent list",
        "agent login other",
        "project list",
        "usage",
        "work",
        "automation list",
        "link",
        "update -ojson",
    ] {
        wrong.push(line.split(' ').map(String::from).collect());
    }

    let golden = |name: &str| format!("{}/tests/golden/{name}.txt", env!("CARGO_MANIFEST_DIR"));
    let flags = each(&["__complete"], &["-"]);
    text(&golden("en"), &told(&aide, home, &[], &[helps.clone(), wrong.clone(), flags].concat()));
    text(&golden("zh"), &told(&aide, home, &[("LANG", "zh_CN.UTF-8")], &[helps, wrong.clone()].concat()));
    text(&golden("json"), &told(&aide, home, &[("AIDE_OUTPUT", "json")], &wrong[commands.len()..]));
}

/// JSON is never translated: the same bytes in any language, where the text
/// is in the person's.
#[test]
fn json_is_not_translated() {
    let aide = PathBuf::from(env!("CARGO_BIN_EXE_aide"));
    let home = tempfile::tempdir().unwrap();
    let status = |lang: &str, more: &str| {
        let args: Vec<String> = format!("auth status{more}").split(' ').map(String::from).collect();
        let (_, out, err) = run(&aide, home.path(), &[("AIDE_LANG", lang)], &args);
        (out, err)
    };
    let en = status("en", " -o json").0;
    assert_eq!(en, status("zh-CN", " -o json").0);
    assert!(en.contains("not logged in"), "{en}");
    let (out, err) = status("zh-CN", "");
    let text = out + &err;
    assert!(text.contains("未登录") && !text.contains("not logged in"), "{text}");
}

/// `agent login antigravity` with the fake ACP server in its place: signed
/// in, refused, and given up at an interrupt, the server gone with it.
#[cfg(unix)]
#[test]
fn agent_login() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let bin = home.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let server = bin.join("agy_acp_server.par");
    std::fs::copy(aide_fakes::program("fakeacp"), &server).unwrap();
    let (state, path) = (home.join("state"), format!("{}:/usr/bin:/bin", bin.display()));
    let env = [
        ("PATH", path.as_str()),
        ("SHELL", "/bin/sh"),
        ("FAKE_ACP_STATE", state.to_str().unwrap()),
        ("FAKE_ACP_AUTH", "oauth-personal"),
    ];
    let aide = PathBuf::from(env!("CARGO_BIN_EXE_aide"));
    let lines = [
        "agent login antigravity",
        "agent login antigravity -ojson",
        "agent login antigravity --method nope --lang zh",
    ]
    .map(|l| l.split(' ').map(String::from).collect());
    text(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/login.txt"), &told(&aide, home, &env, &lines));
    let mut cmd = Command::new(&aide);
    cmd.env("HOME", home).envs(env).env("FAKE_ACP_AUTH_WAIT", "1").env("AIDE_LANG", "en");
    let child = cmd.args(["agent", "login", "antigravity"]).stderr(Stdio::piped()).spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_secs(2));
    let int = Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
    assert!(int.success());
    let o = child.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&o.stderr).into_owned();
    assert_eq!(o.status.code(), Some(1), "{said}");
    assert!(said.ends_with("Open https://example.test/login to sign in\nerror: context canceled\n"), "{said}");
    // No process runs from the server's file: it can be written.
    assert!(std::fs::OpenOptions::new().write(true).open(&server).is_ok(), "the server is left");
}
