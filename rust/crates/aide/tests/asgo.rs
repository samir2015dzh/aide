//! The program beside Go's (cmd/aide), word for word: every command's help,
//! what it completes to, and what it says to a command line it can't take,
//! in English, in Chinese and as JSON. Nothing here is logged in, and no
//! command gets as far as a server; what they do there is e2e's
//! (e2e/rust-cli.txt).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Commands their groups' help does not list.
const HIDDEN: [&[&str]; 4] = [&["login"], &["link"], &["session", "send"], &["message", "watch"]];

/// A Go program of the repository's, built under the test's own name.
fn go_build(name: &str, package: &str) -> PathBuf {
    let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut go = Command::new("go");
    let st = go.current_dir(repo).args(["build", "-o"]).arg(&bin).arg(package).status();
    assert!(st.expect("go is needed for these tests").success(), "go build of {package} failed");
    bin
}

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
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (o.status.code(), text(&o.stdout), text(&o.stderr))
}

/// Every command, by the help Go prints for each.
fn commands(go: &Path, home: &Path) -> Vec<Vec<String>> {
    let mut all = vec![vec![]];
    let mut i = 0;
    while i < all.len() {
        let mut args: Vec<String> = all[i].clone();
        args.push("--help".into());
        let (_, help, _) = run(go, home, &[], &args);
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

#[test]
fn as_go() {
    let (go, rust) = (go_build("aide-go", "./cmd/aide"), PathBuf::from(env!("CARGO_BIN_EXE_aide")));
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let commands = commands(&go, home);
    assert!(commands.len() > 50, "{commands:?}");

    let mut cases: Vec<Vec<String>> = Vec::new();
    let v = |a: &[&str]| -> Vec<String> { a.iter().map(|s| s.to_string()).collect() };
    for c in &commands {
        let with = |before: &[&str], after: &[&str]| [v(before), c.clone(), v(after)].concat();
        cases.extend([
            with(&[], &["--help"]),
            with(&["help"], &[]),
            with(&[], &["--nope"]),
            with(&[], &["-Z", "-o", "json"]),
            with(&[], &["--output", "xml"]),
            with(&[], &["--output"]),
            with(&[], &["--help=maybe"]),
            with(&["__complete"], &[""]),
            with(&["__complete"], &["-"]),
            with(&["__completeNoDesc"], &["--"]),
        ]);
        // `aide automation create x` ends Go's in a nil pointer; `aide
        // update` with words it takes would update.
        if c.join(" ") != "automation create" {
            cases.push(with(&[], &["x", "y", "z", "w"]));
        }
    }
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
        cases.push(line.split(' ').map(String::from).collect());
    }

    let envs: [&[(&str, &str)]; 3] = [&[], &[("LANG", "zh_CN.UTF-8")], &[("AIDE_OUTPUT", "json")]];
    let work: Vec<_> = envs.iter().flat_map(|e| cases.iter().map(move |c| (*e, c))).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let differ = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| {
                while let Some((env, args)) = work.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let (g, r) = (run(&go, home, env, args), run(&rust, home, env, args));
                    if g != r {
                        differ
                            .lock()
                            .unwrap()
                            .push(format!("{env:?} aide {}\n go: {g:?}\nrust: {r:?}", args.join(" ")));
                    }
                }
            });
        }
    });
    let differ = differ.into_inner().unwrap();
    let shown: Vec<&str> = differ.iter().take(5).map(String::as_str).collect();
    assert!(differ.is_empty(), "{} of {} differ:\n{}", differ.len(), work.len(), shown.join("\n"));
}

/// `agent login antigravity` with the fake ACP server in its place: signed
/// in, refused, and given up at an interrupt, the server gone with it.
#[cfg(unix)]
#[test]
fn agent_login_as_go() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let bin = home.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let server = bin.join("agy_acp_server.par");
    std::fs::copy(go_build("fakeacp", "./internal/provider/acp/fakeacp"), &server).unwrap();
    let (state, path) = (home.join("state"), format!("{}:/usr/bin:/bin", bin.display()));
    let env = [
        ("PATH", path.as_str()),
        ("SHELL", "/bin/sh"),
        ("FAKE_ACP_STATE", state.to_str().unwrap()),
        ("FAKE_ACP_AUTH", "oauth-personal"),
    ];
    let (go, rust) = (go_build("aide-go-login", "./cmd/aide"), PathBuf::from(env!("CARGO_BIN_EXE_aide")));
    for line in
        ["agent login antigravity", "agent login antigravity -ojson", "agent login antigravity --method nope --lang zh"]
    {
        let args: Vec<String> = line.split(' ').map(String::from).collect();
        let (g, r) = (run(&go, home, &env, &args), run(&rust, home, &env, &args));
        assert_eq!(g, r, "aide {line}");
    }
    for aide in [&go, &rust] {
        let mut cmd = Command::new(aide);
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
        assert!(std::fs::OpenOptions::new().write(true).open(&server).is_ok(), "{} left its server", aide.display());
    }
}
