//! service_unix_test.go's cases.

use std::fs;
use std::time::Instant;

use super::*;
use crate::testutil::{Env, TempDir, one_at_a_time, write_exec};

fn s(v: &str) -> String {
    v.to_string()
}

/// The job Install writes and the one the Mac app ships are the same kind,
/// and e2e TestDesktopDaemonUnderLoad runs the app's under launchd.
#[test]
fn launchd_jobs_are_interactive() {
    const WANT: &str = "<key>ProcessType</key><string>Interactive</string>";
    let text = text::plist_text(NEW_LABEL, "/bin/aided", "/data", "/logs", &[]);
    assert!(text.contains(WANT), "the job Install writes has no {WANT}:\n{text}");
    let app = fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../apps/desktop/build/com.aide.app.daemon.plist"),
    )
    .unwrap();
    assert!(app.contains(WANT), "the app's job has no {WANT}:\n{app}");
}

/// The label is the old one while its plist is there.
#[test]
fn label_follows_the_old_job() {
    let _one = one_at_a_time();
    let home = TempDir::new();
    let mut env = Env::new();
    env.set("HOME", &home.str());
    assert_eq!(label(), NEW_LABEL);
    let old = plist_for(legacy::LAUNCH_AGENT);
    fs::create_dir_all(dir(&old)).unwrap();
    fs::write(&old, "").unwrap();
    assert_eq!(label(), legacy::LAUNCH_AGENT);
    assert!(plist_text("/bin/aided", "/d", "/l", &[]).contains(&format!("<string>{}</string>", legacy::LAUNCH_AGENT)));
}

/// InstalledFor finds the service by the data directory Install gave it,
/// and not by another one that only starts the same.
#[test]
fn installed_for_its_data_directory() {
    let _one = one_at_a_time();
    let home = TempDir::new();
    let mut env = Env::new();
    env.set("HOME", &home.str());
    env.set("XDG_CONFIG_HOME", &join_unix(&[&home.str(), ".config"]));
    let data = join_unix(&[&home.str(), "aide"]);
    assert!(!installed_for(&data), "found with nothing installed");
    let (path, text) = if goos() == "linux" {
        (systemd_unit(), text::unit_text("/bin/aided", &data, &[]))
    } else {
        (launchd_plist(), plist_text("/bin/aided", &data, &join_unix(&[&data, "logs"]), &[]))
    };
    fs::create_dir_all(dir(&path)).unwrap();
    fs::write(&path, text).unwrap();
    assert!(installed_for(&data), "not found for its data directory");
    for other in [join_unix(&[&data, "machine"]), data[..data.len() - 1].to_string(), dir(&data)] {
        assert!(!installed_for(&other), "found for {other}");
    }
}

/// A computer whose user manager the fakes stand for: systemctl and
/// loginctl in bin, the manager's socket in run.
struct Fake {
    home: TempDir,
    bin: TempDir,
    _run: TempDir,
    _env: Env,
}

fn fake(user: &str, socket: &str) -> Fake {
    let (home, bin, run) = (TempDir::new(), TempDir::new(), TempDir::new());
    let mut env = Env::new();
    env.set("HOME", &home.str());
    env.set("XDG_CONFIG_HOME", &join_unix(&[&home.str(), ".config"]));
    env.set("XDG_RUNTIME_DIR", &run.str());
    if !user.is_empty() {
        env.set("USER", user);
    }
    env.set("PATH", &format!("{}:{}", bin.str(), std::env::var("PATH").unwrap_or_default()));
    let sock = run.path().join(socket);
    fs::create_dir_all(sock.parent().unwrap()).unwrap();
    fs::write(sock, "").unwrap();
    Fake { home, bin, _run: run, _env: env }
}

/// Install works with systemd 219 (Synology DSM 7): its systemctl has no
/// --now, and its user manager no D-Bus, only its own socket.
#[test]
fn install_systemd_219() {
    if goos() != "linux" {
        return;
    }
    let _one = one_at_a_time();
    let f = fake("root", "systemd/private");
    let calls = f.home.path().join("calls");
    write_exec(&f.bin.path().join("loginctl"), "#!/bin/sh\necho Linger=yes\n");
    write_exec(
        &f.bin.path().join("systemctl"),
        &format!(
            "#!/bin/sh\nfor a; do [ \"$a\" = --now ] && {{ echo \"systemctl: unrecognized option '--now'\" >&2; exit 1; }}; done\necho \"$@\" >> {}\n",
            calls.display()
        ),
    );
    let start = Instant::now();
    install("/bin/aided", &join_unix(&[&f.home.str(), "aide"]), &join_unix(&[&f.home.str(), "logs"]), &[]).unwrap();
    assert!(start.elapsed().as_secs() < 2, "took {:?} waiting for a user D-Bus", start.elapsed());
    assert_eq!(
        fs::read_to_string(calls).unwrap(),
        "--user daemon-reload\n--user enable aided.service\n--user restart aided.service\n"
    );
}

/// A shell without USER (docker exec, cron, cloud-init) still finds that
/// the service starts at boot: lingering is asked about by the account's
/// name.
#[test]
fn at_boot_without_user() {
    if goos() != "linux" {
        return;
    }
    let Some(me) = account_name() else { return };
    let _one = one_at_a_time();
    let f = fake("", "systemd/private");
    let mut env = Env::new();
    env.set("USER", "");
    write_exec(&f.bin.path().join("systemctl"), "#!/bin/sh\nexit 0\n");
    write_exec(&f.bin.path().join("loginctl"), &format!("#!/bin/sh\n[ \"$2\" = \"{me}\" ] && echo Linger=yes\n"));
    assert!(at_boot(), "AtBoot is false for a service that is enabled, with lingering on");
}

#[test]
fn systemd_unit_quoting() {
    if goos() != "linux" {
        return;
    }
    let _one = one_at_a_time();
    let home = TempDir::new();
    let mut env = Env::new();
    env.set("HOME", &home.str());
    env.set("XDG_CONFIG_HOME", &join_unix(&[&home.str(), ".config"]));
    let data = join_unix(&[&home.str(), "my data 100%"]);
    let text = text::unit_text("/opt/my bin/aided", &data, &[]);
    let want = format!("ExecStart=\"/opt/my bin/aided\" run --data-dir \"{}\"", data.replace('%', "%%"));
    assert!(text.contains(&want), "unexpected ExecStart quoting:\n{text}");
    let path = systemd_unit();
    fs::create_dir_all(dir(&path)).unwrap();
    fs::write(&path, &text).unwrap();
    assert!(installed_for(&data), "InstalledFor did not match quoted dataDir");
    let e = install("/bin/aided", "/tmp/bad\nExecStartPost=/bin/evil", "/tmp/logs", &[]).unwrap_err();
    assert_eq!(
        e.to_string(),
        "invalid control character in systemd service argument \"/tmp/bad\\nExecStartPost=/bin/evil\""
    );
}

/// Installed again over the running service, with another program or data
/// directory, the service runs the new command line: systemctl start
/// leaves a running unit as it is (工单 #239 I-L08).
#[test]
fn il08_install_over_running_service() {
    if goos() != "linux" {
        return;
    }
    let _one = one_at_a_time();
    let f = fake("root", "systemd/private");
    write_exec(&f.bin.path().join("loginctl"), "#!/bin/sh\necho Linger=yes\n");
    // A user manager that runs the unit's ExecStart (into running) as
    // systemd does: start leaves a running unit as it is.
    let running = f.home.path().join("running");
    let unit = f.home.path().join(".config/systemd/user/aided.service");
    let (r, u) = (running.display(), unit.display());
    write_exec(
        &f.bin.path().join("systemctl"),
        &format!(
            "#!/bin/sh\ncase \"$2\" in\nstart) [ -f {r} ] || grep ExecStart= {u} > {r} ;;\nrestart) grep ExecStart= {u} > {r} ;;\nesac\n"
        ),
    );
    for data in ["one", "two"] {
        let d = join_unix(&[&f.home.str(), data]);
        install("/bin/aided", &d, &join_unix(&[&f.home.str(), "logs"]), &[]).unwrap();
        let b = fs::read_to_string(&running).unwrap_or_default();
        assert!(b.contains(&d), "installed for {data}, runs {b}");
    }
}

/// The unit is on disk, whole, before it takes the place of the one
/// before: written in place, a power loss soon after could leave it empty,
/// and the service would not start at boot (工单 #239, found with I-05).
#[test]
fn unit_synced_before_rename() {
    if goos() != "linux" {
        return;
    }
    let _one = one_at_a_time();
    let f = fake("root", "systemd/private");
    write_exec(&f.bin.path().join("loginctl"), "#!/bin/sh\necho Linger=yes\n");
    write_exec(&f.bin.path().join("systemctl"), "#!/bin/sh\n");
    SYNCED.lock().unwrap().clear();
    install("/bin/aided", &join_unix(&[&f.home.str(), "aide"]), &join_unix(&[&f.home.str(), "logs"]), &[]).unwrap();
    let unit = systemd_unit();
    let b = fs::read(&unit).unwrap();
    let synced = SYNCED.lock().unwrap().clone();
    let n = synced.iter().find(|(name, _)| *name == format!("{unit}.tmp")).map(|(_, n)| *n);
    assert!(n == Some(b.len() as u64) && !b.is_empty(), "the unit synced {n:?}, {} bytes in place", b.len());
}

/// The unit hands aided its cgroup for the agents' memory guard (工单
/// #249); one an older version installed gets it as that service starts,
/// once, and systemd reloads it (it applies from the service's next
/// start). Run by hand, aided leaves the unit alone.
#[test]
fn unit_delegates_memory() {
    if goos() != "linux" {
        return;
    }
    let _one = one_at_a_time();
    let f = fake("", "bus");
    let calls = f.home.path().join("calls");
    write_exec(&f.bin.path().join("systemctl"), &format!("#!/bin/sh\necho \"$@\" >> {}\n", calls.display()));
    let data = join_unix(&[&f.home.str(), "aide"]);
    let text = text::unit_text("/bin/aided", &data, &[]);
    assert!(text.contains("[Service]\nDelegate=memory\nExecStart="), "unit:\n{text}");
    let old = text.replacen("Delegate=memory\n", "", 1);
    let path = systemd_unit();
    fs::create_dir_all(dir(&path)).unwrap();
    fs::write(&path, old).unwrap();

    let mut env = Env::new();
    env.set("INVOCATION_ID", "");
    assert_eq!(delegate_memory(&data), (false, None), "run by hand");
    env.set("INVOCATION_ID", "0123");
    assert_eq!(delegate_memory(&data), (true, None), "the service");
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    assert_eq!(delegate_memory(&data), (false, None), "again");
    assert_eq!(fs::read_to_string(&calls).unwrap(), "--user daemon-reload\n");
}

/// Without systemctl the error is ErrNoSystemd's, and with lingering not
/// to be had, it says how to turn it on.
#[test]
fn no_systemd() {
    if goos() != "linux" {
        return;
    }
    let _one = one_at_a_time();
    let (home, bin) = (TempDir::new(), TempDir::new());
    let mut env = Env::new();
    env.set("HOME", &home.str());
    env.set("USER", "someone");
    env.set("PATH", &bin.str());
    write_exec(&bin.path().join("loginctl"), "#!/bin/sh\nexit 1\n");
    let e = install("/bin/aided", "/d", "/l", &[]).unwrap_err();
    assert!(e.is_no_systemd());
    assert_eq!(
        e.to_string(),
        format!(
            "{}; turn lingering on with `sudo loginctl enable-linger someone` and try again",
            super::super::NO_SYSTEMD
        )
    );
    assert_eq!(s(&restart().unwrap_err().to_string()), super::super::NO_SYSTEMD);
    assert!(!running() && !at_boot());
}
