use aide_e2e::*;

/// This Mac's coding agents are checked (each CLI run) only when something
/// asks, never in the background: the app reading its state checks them the
/// first time, polling does not check them again, and logging in (e.g. `codex
/// login` run from the app) shows once the app asks for a new check.
pub fn TestAgentsCheckedOnDemand(t: &T) {
    t.unix_only("its fake codex is a shell script");
    let dir = t.temp_dir();
    let (codex, new, runs) = (join(&[&dir, "codex"]), join(&[&dir, "codex.new"]), join(&[&dir, "runs"]));
    let install = |login: &str| {
        let script = format!(
            "#!/bin/sh\necho \"$1\" >> {runs}\ncase \"$1\" in --version) echo \"codex-cli 0.48.0\";; login) {login};; esac\n"
        );
        write_script(t, &new, &script);
        std::fs::rename(&new, &codex).or_fatal(t, "the fake codex");
    };
    install(r#"echo "Not logged in"; exit 1"#);
    let w = OwnerMac::with_agents(t, &[format!("AIDE_CODEX_BIN={codex}")], &["codex"]);
    let checks = || read(t, &runs).matches("--version").count();
    w.wait_agent(secs(30), "codex installed, not logged in", "codex", |a| a.available && !a.logged_in);

    // Polled as the app polls, and logged in meanwhile: not checked again.
    let before = checks();
    install(r#"echo "Logged in using ChatGPT""#);
    for _ in 0..6 {
        if w.agent("codex").logged_in {
            fatal!(t, "checked again without anything asking");
        }
        std::thread::sleep(millis(500));
    }
    if checks() != before {
        fatal!(t, "checked {} times in the background", checks() - before);
    }

    // The app asks (the page waiting for the sign-in): it shows at once.
    w.check_agents();
    w.wait_agent(secs(10), "codex logged in", "codex", |a| a.logged_in);
}

/// Someone with only the Claude desktop app (no CLI on PATH) has Claude Code
/// all the same, the copy the app keeps for itself; the newest one shows as
/// this Mac's Claude Code.
pub fn TestClaudeFromDesktopApp(t: &T) {
    t.unix_only("its fake Claude Code is a shell script");
    // A Claude Code the machine finds first (on the login shell's PATH, as
    // aided looks, or where Homebrew puts it) is the one it shows.
    let path = aide_proc::shellenv::path() + ":/opt/homebrew/bin:/usr/local/bin";
    if let Some(dir) = path.split(':').find(|dir| exists(&join(&[dir, "claude"]))) {
        t.skip(format_args!("{dir}/claude is installed, and is found first"));
    }
    let home = t.temp_dir();
    for v in ["2.1.99", "2.1.299"] {
        let app = "4fa9694b7975/claude.app/Contents/MacOS";
        let dir = join(&[&home, "Library/Application Support/Claude/claude-code", v, app]);
        std::fs::create_dir_all(&dir).or_fatal(t, &dir);
        write_script(t, &join(&[&dir, "claude"]), &claude(v, true));
    }
    let env = [&format!("HOME={home}"), "PATH=/usr/bin:/bin", "SHELL=/bin/sh"];
    let w = OwnerMac::with_agents(t, &env, &["claude"]);
    w.wait_agent(secs(30), "Claude Code 2.1.299, logged in", "claude", |a| {
        a.available && a.logged_in && a.version == "2.1.299"
    });
}

/// The owner uses only the Claude desktop app, signed in there; its Claude
/// Code has no sign-in of its own (`auth status` says logged out). The two
/// are told apart (工单 #44): the app shows signed in (read from its settings,
/// its data folder found as the app keeps it on Windows, here an MSIX
/// package's Claude-Data\claude_<id>), the command line Aide runs does not,
/// since its sessions would fail "Not logged in". Signed out in the app, the
/// app shows so once checked again.
pub fn TestClaudeSignedInInDesktopApp(t: &T) {
    t.unix_only("its fake Claude Code is a shell script");
    let (home, local) = (t.temp_dir(), t.temp_dir());
    let bin = join(&[&t.temp_dir(), "claude"]);
    write_script(t, &bin, &claude("2.1.326", false));
    let data = join(&[&local, "Claude-Data", "claude_somepub"]);
    std::fs::create_dir_all(join(&[&data, "claude-code", "2.1.326"])).or_fatal(t, &data);
    let config = |signed_in: bool| {
        let doc = json!({"oauth:tokenCacheV2": "opaque", "windowSizeWasSignedIn": signed_in,
            "lastKnownAccountUuid": "00000000-0000-4000-8000-000000000000"});
        write(t, &join(&[&data, "config.json"]), doc.to_string());
    };
    config(true);
    let env = [format!("AIDE_CLAUDE_BIN={bin}"), format!("HOME={home}"), format!("LOCALAPPDATA={local}")];
    let w = OwnerMac::with_agents(t, &env, &["claude"]);
    w.wait_agent(secs(30), "the app signed in, its command line not", "claude", |a| {
        a.available && !a.logged_in && a.desktop.signed_in && a.checked_at.is_set()
    });
    config(false);
    w.check_agents();
    w.wait_agent(secs(30), "the app signed out", "claude", |a| a.available && !a.logged_in && !a.desktop.signed_in);
}

fn claude(version: &str, logged_in: bool) -> String {
    format!(
        r#"#!/bin/sh
case "$1" in --version) echo "{version} (Claude Code)";; auth) echo '{{"loggedIn":{logged_in}}}';; esac
"#
    )
}
