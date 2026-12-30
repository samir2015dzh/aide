//! A person's own Linux server, in a container (AIDE_DOCKER=1): installed,
//! paired, updated and uninstalled.

use std::io::Write as _;
use std::process::Command;

use aide_e2e::docker::{self, Container, listed};
use aide_e2e::program::start_command;
use aide_e2e::releases::{Releases, VERSIONS};
use aide_e2e::*;

/// A claude CLI signed in only through the CLAUDE_CONFIG_DIR ~/.profile
/// exports, as on a server whose Claude lives in another folder.
const CLAUDE: &str = r#"#!/bin/sh
case "$1" in
--version) echo "2.1.0 (Claude Code)" ;;
auth) if [ -n "$CLAUDE_CONFIG_DIR" ]; then echo '{"loggedIn": true}'; else echo '{"loggedIn": false}'; fi ;;
esac
"#;

/// Whether the program runs on any Linux, needing no library: a release's.
fn is_static(t: &T, program: &str) -> bool {
    run(t, NO_ENV, secs(10), "ldd", &[program]).code != 0
}

/// A Linux aided in a container (standing in for a VPS), with no service:
/// it logs in and runs a session. On Alpine, where a release's aided runs
/// too; one built here (AIDE_E2E_AIDED names none) needs Ubuntu's libraries.
pub fn TestLinuxMachineInDocker(t: &T) {
    docker::needed(t);
    let w = docker::world(t, NO_ENV);
    let dir = t.temp_dir();
    let aided = join(&[&dir, "aided"]);
    std::fs::copy(w.program("aided"), &aided).or_fatal(t, "copy aided");
    let c = if is_static(t, &aided) {
        let c = Container::run(t, "aide-e2e", &["alpine:3", "sleep", "1d"], "");
        c.must("apk add --no-cache git");
        c
    } else {
        Container::server(t, "linux-vps")
    };
    c.must("mkdir -p /opt/aide");
    c.copy(&aided, "/opt/aide/aided");
    c.must(
        "git config --global user.email t@t && git config --global user.name t && mkdir -p /srv/demo && cd /srv/demo && \
         git init -q -b main && echo hi > README.md && git add -A && git commit -qm init",
    );
    let script = format!(
        "/opt/aide/aided login {} --name linux-vps --no-service --data-dir /data && exec /opt/aide/aided run --data-dir /data",
        w.addr
    );
    let mut cmd = Command::new("docker");
    cmd.args(["exec", "-e", "AIDE_FAKE_PROVIDERS=1"]);
    for e in login_env() {
        cmd.args(["-e", &e]);
    }
    let machine = start_command(t, "linux-vps", cmd.args([&c.name, "sh", "-c", &script]));
    w.log(&machine);
    let mut id = String::new();
    eventually(t, MINUTE, "the linux machine online", || {
        id = world::logged_in_machine(&machine.output()).unwrap_or_default();
        w.machines().is_some_and(|l| l.iter().any(|m| m.machine_id == id && m.online && m.status.is_set()))
    });
    w.add_project(&id, "demo", "/srv/demo");
    let prompt = "write from-linux.txt hello\nsay done";
    let r = w.cli(
        2 * MINUTE,
        &["session", "start", "--project", "linux-vps/demo", "--wait", "-o", "json", "--prompt", prompt],
    );
    if r.code != 0 || SessionJson::first(&r.stdout).status != "idle" {
        t.fatal(format_args!("session: {r:?}"));
    }
}

/// Pairs a fresh Linux server as root from a login shell, twice:
///
///  1. ~/.profile exports what signs claude in: the background service's
///     claude is signed in, and pairing says so as the service finds it;
///  2. the service can't be enabled (as `enable --now` on systemd 219):
///     the machine is online all the same, and the last lines say it has
///     no background service and why.
pub fn TestLinuxFirstInstall(t: &T) {
    docker::needed(t);
    let w = docker::world(t, NO_ENV);
    let claude = join(&[&t.temp_dir(), "claude"]);
    write_script(t, &claude, CLAUDE);
    let server = |host: &str, prepare: &str| {
        let c = Container::server(t, host);
        c.must("mkdir -p /root/.local/bin");
        c.copy(&w.program("aided"), "/root/.local/bin/aided");
        c.copy(&claude, "/usr/local/bin/claude");
        c.must(prepare);
        let (said, id) = c.pair(&w, host);
        (c, said, id)
    };

    // 1. What ~/.profile exports reaches the service's agents.
    let (c, said, id) =
        server("srv-1", "mkdir -p /srv/claude && echo 'export CLAUDE_CONFIG_DIR=/srv/claude' >> /root/.profile");
    if !said.contains("✓ Background service on")
        || !said.contains("  claude     2.1.0, signed in\n")
        || said.contains("NOT")
    {
        t.fatal(format_args!("pairing with claude signed in from ~/.profile:\n{said}"));
    }
    eventually(t, secs(30), "srv-1 online", || listed(&w, &id, true));
    let doctor = c.sh("/root/.local/bin/aided doctor");
    if !doctor.contains("claude     2.1.0, signed in") {
        t.error(format_args!("doctor, from the service:\n{doctor}"));
    }

    // 2. No service: online now, and said last.
    let (c, said, id) = server(
        "srv-2",
        r#"printf '#!/bin/sh\ncase " $* " in *" enable "*) echo "Failed to enable unit: simulated" >&2; exit 1 ;; esac\nexec /usr/bin/systemctl "$@"\n' > /usr/local/sbin/systemctl && chmod +x /usr/local/sbin/systemctl"#,
    );
    let lines: Vec<&str> = said.trim().lines().collect();
    let last = lines[lines.len().saturating_sub(2)..].join("\n");
    let why = "⚠ No background service: systemctl --user enable aided.service: exit status 1: Failed to enable unit: simulated";
    if !last.contains(why)
        || !last.contains("aided runs now (pid ")
        || !said.contains("  claude     2.1.0, NOT SIGNED IN")
    {
        t.fatal(format_args!("pairing without a service:\n{said}"));
    }
    eventually(t, secs(30), "srv-2 online", || listed(&w, &id, true));
    std::thread::sleep(secs(3)); // the terminal it was paired from is gone
    if !listed(&w, &id, true) {
        t.fatal("srv-2 went offline after pairing");
    }
    let enabled = c.sh("XDG_RUNTIME_DIR=/run/user/0 /usr/bin/systemctl --user is-enabled aided.service");
    if enabled == "enabled" {
        t.error("the service is enabled");
    }
}

/// A Linux server paired as root, as the install command pairs it, with its
/// data on another disk (a Synology volume's link), its systemd user service
/// and the agents' CLI. In a terminal, `aided uninstall` says what goes and
/// asks: Enter keeps everything; y unpairs it (its owner's devices stop
/// listing it) and leaves nothing of Aide's for root: no service, process,
/// data, link, CLI settings or programs.
pub fn TestLinuxUninstall(t: &T) {
    docker::needed(t);
    let w = docker::world(t, NO_ENV);
    let c = Container::server(t, "srv-u");
    // As the installer leaves it: the programs in ~/.local/bin, the data
    // entry linked to a volume, the CLI's settings.
    c.must(
        "mkdir -p /root/.local/bin /root/.local/share /volume1/@aide-0 /root/.config/aide && \
         ln -s /volume1/@aide-0 /root/.local/share/aide && echo '{}' > /root/.config/aide/state.json",
    );
    for p in ["aided", "aide"] {
        c.copy(&w.program(p), &format!("/root/.local/bin/{p}"));
    }
    let (said, id) = c.pair(&w, "srv-u");
    if !said.contains("✓ Background service on") {
        t.fatal(format_args!("pair:\n{said}"));
    }
    eventually(t, secs(30), "srv-u online", || listed(&w, &id, true));

    // It answers in a terminal, as a person at an SSH prompt.
    let uninstall = |answer: &str| {
        c.sh(&format!(
            r"printf '{answer}\n' | XDG_RUNTIME_DIR=/run/user/0 USER=root script -qec '/root/.local/bin/aided uninstall' /dev/null 2>&1"
        ))
    };
    let service = || c.sh("XDG_RUNTIME_DIR=/run/user/0 systemctl --user is-active aided.service");

    // Enter: nothing changes.
    let owner = w.app().get_status(Default::default()).or_fatal(t, "the owner's status").owner_id;
    let said = uninstall("");
    for want in [
        "This removes Aide for root on this computer:",
        &format!("its machine “srv-u” (owner {owner}): logged out, and gone from your machines"),
        "the background service",
        "its data: /root/.local/share/aide → /volume1/@aide-0",
        "the agents' CLI key and settings: /root/.config/aide",
        "stays listed on your devices until you revoke it there",
        "the programs: /root/.local/bin/aide, /root/.local/bin/aided",
        "Worktrees with uncommitted changes move to /root/aide-kept-worktrees",
        "This can't be undone. Uninstall? [y/N]",
        "not uninstalled",
    ] {
        if !said.contains(want) {
            t.error(format_args!("uninstall, Enter: lacks {want:?}:\n{said}"));
        }
    }
    if service() != "active" {
        t.fatal(format_args!("after Enter the service is {:?}", service()));
    }
    if !listed(&w, &id, true) {
        t.fatal("after Enter srv-u is offline");
    }

    // y: all of it goes.
    let said = uninstall("y");
    if !said.contains("✓ Aide is uninstalled for root.")
        || !said.contains("Lingering stays on for root")
        || said.contains("warning")
    {
        t.fatal(format_args!("uninstall, y:\n{said}"));
    }
    eventually(t, secs(30), "srv-u gone from the owner's machines", || {
        w.machines().is_some_and(|l| l.iter().all(|m| m.machine_id != id))
    });
    if service() != "inactive" {
        t.error(format_args!("the service after uninstalling: {}", service()));
    }
    let left = c
        .sh("pgrep -l aided; ls -d /root/.config/systemd/user/aided.service /volume1/@aide-0 /root/.local/share/aide \
         /root/.config/aide /root/.local/bin/aided /root/.local/bin/aide /root/aide-kept-worktrees 2>/dev/null");
    if !left.is_empty() {
        t.error(format_args!("left after uninstalling:\n{left}"));
    }
}

/// docs/machine-updates.md §7 on a Linux server logged in as root, with its
/// systemd user service, and three signed releases A < B < C:
///
///  1. the install command installs A and pairs the machine;
///  2. B is published while a session runs: the machine finds it and stays
///     on A; once the session ends it restarts itself on B, with the same
///     machine ID;
///  3. the install command runs again: no pairing, the service restarts;
///  4. with automatic updates off, C is published: nothing happens until
///     `aided update --yes`, which installs C and restarts the service.
pub fn TestLinuxUpdate(t: &T) {
    docker::needed(t);
    let [a, b, c, _] = VERSIONS;
    let releases = Releases::at(t, &docker::host(t));
    [a, b, c].iter().for_each(|v| releases.add(v));
    releases.publish(a);
    let w = docker::world(t, NO_ENV);
    let vps = Container::server(t, "vps-1");
    // A project, and the scripted coding agents for the service.
    vps.must(
        "git config --global user.email t@t && git config --global user.name t && \
         mkdir -p /srv/demo && cd /srv/demo && git init -q -b main && echo hi > README.md && git add -A && git commit -qm init && \
         mkdir -p /root/.config/systemd/user/aided.service.d && \
         printf '[Service]\\nEnvironment=AIDE_FAKE_PROVIDERS=1\\n' > /root/.config/systemd/user/aided.service.d/fake.conf",
    );

    // 1. The piped install command in a terminal: accept root and choose
    // a data folder with spaces. Later commands and updates must find it
    // without an environment variable or a --data-dir argument.
    let install = releases.install_command(&format!("{} --name vps-1", w.addr));
    let mut cmd = Command::new("docker");
    cmd.args(["exec", "-i", &vps.name, "script", "-q", "-e", "-c", &install, "/dev/null"]);
    // Its input stays open: at its end the terminal would hang up.
    let (from, mut to) = std::io::pipe().or_fatal(t, "a pipe");
    to.write_all(b"\n/srv/aide data\n").or_fatal(t, "the answers");
    let said = run_command(t, 3 * MINUTE, cmd.stdin(from));
    drop(to);
    let id = world::logged_in_machine(&said.stdout).filter(|_| said.code == 0);
    let id = id.or_fatal(t, format_args!("install: {said:?}"));
    let link = vps.must("readlink /root/.local/share/aide; test -f '/srv/aide data/machine/aided.db'");
    if link != "/srv/aide data" {
        t.fatal(format_args!("selected data directory: {link}"));
    }
    let version = || {
        let l = w.machines().unwrap_or_default();
        let m = l.into_iter().find(|m| m.machine_id == id && m.online && m.status.is_set());
        m.map(|m| m.status.version.clone()).unwrap_or_default()
    };
    let on = |v: &str| eventually(t, MINUTE, &format!("the machine online on {v}"), || version() == v);
    on(a);
    w.add_project(&id, "demo", "/srv/demo");

    // 2. B while a session runs.
    let prompt = "sleep 40s\nsay done";
    let r = w.cli(MINUTE, &["session", "start", "--project", "vps-1/demo", "-o", "json", "--prompt", prompt]);
    let session = SessionJson::first(&r.stdout).session_id;
    if r.code != 0 || session.is_empty() {
        t.fatal(format_args!("session start: {r:?}"));
    }
    w.wait_status(&session, "running");
    releases.publish(b);
    eventually(t, secs(30), "the machine finds B", || {
        vps.sh("cat /root/.local/share/aide/update/update.json").contains(&format!(r#""available": "{b}""#))
    });
    std::thread::sleep(secs(5)); // more checks, still under the session
    let (v, status) = (version(), w.get(&session).status);
    if v != a || status != "running" {
        t.fatal(format_args!("while the session runs: machine on {v:?}, session {status:?}"));
    }
    eventually(t, secs(90), "the session done", || w.get(&session).status == "idle");
    on(b);
    let programs = vps.sh("/root/.local/bin/aide version; ls -a /root/.local/bin");
    if !programs.starts_with(b) || !programs.contains(".aided.previous") {
        t.error(format_args!("the programs after the update: {programs}"));
    }

    // 3. The install command again: it updates without pairing.
    let again = vps.must(&install);
    if !again.contains("already logged in")
        || !again.contains("Keeping this location")
        || again.contains("Logged in as")
    {
        t.fatal(format_args!("install again:\n{again}"));
    }
    on(b);

    // 4. Automatic updates off.
    let off = vps.must("/root/.local/bin/aided update auto off");
    if !off.contains("off") {
        t.fatal(format_args!("auto off: {off}"));
    }
    releases.publish(c);
    std::thread::sleep(secs(8)); // several checks' time
    if version() != b {
        t.fatal(format_args!("updated to {:?} with automatic updates off", version()));
    }
    let check = vps.sh("/root/.local/bin/aided update --check");
    if !check.contains(&format!("{c} is available")) {
        t.error(format_args!("--check: {check}"));
    }
    let update = vps.must("/root/.local/bin/aided update --yes");
    if !update.contains(&format!("the service restarted on {c}")) {
        t.fatal(format_args!("update:\n{update}"));
    }
    on(c);
    let status = vps.sh("/root/.local/bin/aided status");
    if !status.contains("updates      off") {
        t.error(format_args!("status: {status}"));
    }

    // A missing data volume must not create a new machine at the old
    // entry point. Restored, it keeps the original identity.
    vps.must(
        "XDG_RUNTIME_DIR=/run/user/0 systemctl --user stop aided.service && mv '/srv/aide data' '/srv/aide data.offline'",
    );
    let status = vps.script("/root/.local/bin/aided status");
    if status.code == 0 {
        t.fatal(format_args!("status succeeded without the data volume: {status:?}"));
    }
    vps.must(
        "test ! -e '/srv/aide data' && mv '/srv/aide data.offline' '/srv/aide data' && \
         XDG_RUNTIME_DIR=/run/user/0 systemctl --user start aided.service",
    );
    on(c);
}
