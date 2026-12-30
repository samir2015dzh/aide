//! Aide on a person's Windows computer: install.ps1, and its updates.

use aide_e2e::releases::{Releases, VERSIONS, asset, install_script, new_key, sign};
use aide_e2e::*;

const POWERSHELL: [&str; 4] = ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"];

/// Runs install.ps1 as a person would, against a release signed by a key of
/// the test's own: it installs the agents' CLI, installs it again over
/// itself, and refuses a checksum list another key signed. A machine's
/// install over one from a version with Her removes her and her console.
pub fn TestWindowsInstall(t: &T) {
    let release = t.temp_dir();
    // Every program is the CLI: a machine's install ends by pairing, which
    // the CLI refuses at once, leaving what was installed to look at.
    let cli = std::fs::read(program(&bin_dir(t), "aide")).or_fatal(t, "aide.exe");
    for name in ["aide", "aided", "aidedw"] {
        write(t, &join(&[&release, &asset(name)]), &cli);
    }
    let key = new_key(t);
    sign(t, &release, &key);
    let script = join(&[&t.temp_dir(), "install.ps1"]);
    write(t, &script, install_script(t, "install.ps1", &key));
    let files = release.clone();
    let url = http::serve(t, move |path| {
        std::fs::read(join(&[&files, path.trim_start_matches('/')])).map_or(404.into(), |b| http::Answer::of(200, b))
    });
    let install = |dir: &str, args: &[&str]| {
        let env = [format!("AIDE_DOWNLOAD_BASE={url}"), format!("AIDE_BIN_DIR={dir}"), "AIDE_NO_PATH=1".into()];
        run(t, &env, 3 * MINUTE, "powershell", &concat(&concat(&POWERSHELL, &[&*script]), args))
    };

    let dir = t.temp_dir();
    for i in 1..=2 {
        let r = install(&dir, &["-Cli"]);
        if r.code != 0 {
            t.fatal(format_args!("install {i}: {r:?}"));
        }
        let r = run(t, NO_ENV, MINUTE, &join(&[&dir, "aide.exe"]), &["version"]);
        if r.code != 0 {
            t.fatal(format_args!("installed CLI: {r:?}"));
        }
    }

    // A machine, over one from a version with Her: aided, and nothing of
    // hers left beside it, twice.
    let dir = t.temp_dir();
    let file = |name: &str| join(&[&dir, name]);
    write(t, &file("her.exe"), &cli);
    write(t, &join(&[&dir, "her-console", "index.html"]), "<title>Her</title>");
    for i in 1..=2 {
        let r = install(&dir, &["-Name", "test-pc"]);
        if let Some(f) = ["aided.exe", "aidedw.exe"].iter().find(|f| !exists(&file(f))) {
            t.fatal(format_args!("install {i} of a machine: no {f}: {r:?}"));
        }
        if let Some(f) = ["her.exe", "her-console"].iter().find(|f| exists(&file(f))) {
            t.fatal(format_args!("install {i} of a machine: {f} left: {r:?}"));
        }
    }

    sign(t, &release, &new_key(t));
    let dir = t.temp_dir();
    let r = install(&dir, &["-Cli"]);
    if r.code == 0 || !r.both().contains("verification FAILED") {
        t.fatal(format_args!("installed from a list another key signed: {r:?}"));
    }
    if exists(&join(&[&dir, "aide.exe"])) {
        t.fatal("the CLI is there all the same");
    }
}

/// docs/machine-updates.md §7 on a Windows machine that install.ps1 set up,
/// with its logon task, and three signed releases A < B < C:
///
///  1. install.ps1 installs A and pairs the machine;
///  2. B is published: the machine finds it, installs it beside its running
///     programs, and its supervisor starts B;
///  3. with automatic updates off, C is published: nothing happens until
///     `aided update --yes`, which installs C and restarts the task.
pub fn TestWindowsUpdate(t: &T) {
    let [a, b, c, _] = VERSIONS;
    let releases = Releases::new(t);
    [a, b, c].iter().for_each(|v| releases.add(v));
    releases.publish(a);
    let w = OwnerMac::new(t, NO_ENV);

    // 1. install.ps1, as a person runs it: A, with its logon task.
    let (bin, data) = (join(&[&w.tmp, "bin"]), join(&[&w.tmp, "machine"]));
    let env = [
        format!("AIDE_DOWNLOAD_BASE={}/latest/download", releases.url),
        format!("AIDE_BIN_DIR={bin}"),
        "AIDE_NO_PATH=1".into(),
        format!("AIDE_DATA_DIR={data}"),
    ];
    let env = concat(&env, &login_env());
    let aided = join(&[&bin, "aided.exe"]);
    let (of, service, log) = (t.clone(), aided.clone(), join(&[&data, "logs", "aided.log"]));
    t.cleanup(move || {
        if of.failed() {
            of.log(format_args!("==== the machine's log ====\n{}", std::fs::read_to_string(&log).unwrap_or_default()));
        }
        if exists(&service) {
            run(&of, NO_ENV, MINUTE, &service, &["service", "uninstall"]);
        }
    });
    let script = join(&[&releases.dir(a), "install.ps1"]);
    let r = run(t, &env, 3 * MINUTE, "powershell", &concat(&POWERSHELL, &[&*script, &w.server, "-Name", "win-1"]));
    let id = world::logged_in_machine(&r.stdout).filter(|_| r.code == 0);
    let id = id.or_fatal(t, format_args!("install: {r:?}"));
    let version = || {
        let l = w.machines().unwrap_or_default();
        let m = l.into_iter().find(|m| m.machine_id == id && m.online && m.status.is_set());
        m.map(|m| m.status.version.clone()).unwrap_or_default()
    };
    let on = |v: &str| eventually(t, 2 * MINUTE, &format!("the machine online on {v}"), || version() == v);
    on(a);

    // 2. B: the machine updates itself, and its supervisor starts B.
    releases.publish(b);
    on(b);
    let r = run(t, NO_ENV, MINUTE, &join(&[&bin, "aide.exe"]), &["version"]);
    if r.stdout.trim() != b {
        t.error(format_args!("aide after the update: {r:?}"));
    }
    if !exists(&join(&[&bin, ".aided.previous.exe"])) {
        t.error("the previous aided is not kept");
    }

    // 3. Automatic updates off.
    let r = run(t, &env, MINUTE, &aided, &["update", "auto", "off"]);
    if r.code != 0 || !r.stdout.contains("off") {
        t.fatal(format_args!("auto off: {r:?}"));
    }
    releases.publish(c);
    std::thread::sleep(secs(8)); // several checks' time
    if version() != b {
        t.fatal(format_args!("updated to {:?} with automatic updates off", version()));
    }
    let r = run(t, &env, MINUTE, &aided, &["update", "--check"]);
    if !r.stdout.contains(&format!("{c} is available")) {
        t.error(format_args!("--check: {r:?}"));
    }
    let r = run(t, &env, 2 * MINUTE, &aided, &["update", "--yes"]);
    if r.code != 0 || !r.stdout.contains(&format!("the service restarted on {c}")) {
        t.fatal(format_args!("update: {r:?}"));
    }
    on(c);
}
