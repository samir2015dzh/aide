use std::time::SystemTime;

use aide_e2e::dsh::{DshHost, dsh_home, dsh_session, put_dsh_plugin};
use aide_e2e::program::{Talk, talk};
use aide_e2e::*;
use aide_machine::dshbridgeinstall::{InstallRecord, report, shipped_version, start_install};
use mv1::{DSHBridgeInstallState as Install, DSHBridgeOffline as Offline, DSHBridgeState as State};

use super::dsh_bridge283::{bridge, checked_bridge, deepseek_env};

/// 工单 #307, end to end: an old plugin that never comes up in an open DSH
/// Desktop, restarted since it was put in, is said to be just that, not to
/// wait for a restart; installed again from there, it waits for a restart
/// while DSH Desktop runs on from before, is said to be shut in while DSH
/// Desktop is closed, and is online once DSH Desktop has it.
pub fn TestDSHBridgeSilent(t: &T) {
    let app = "DSH Desktop e2e silent";
    let home = dsh_home(t);
    let log = dsh_session(t, &home);
    let ago = |hours: u32| SystemTime::now() - hours * 60 * MINUTE;
    put_dsh_plugin(t, &home, "0.3.0", ago(600));
    // As on the owner's computer: DSH had reported it installed.
    let started_at = jiff::Timestamp::try_from(ago(601)).unwrap().to_string();
    let install = InstallRecord { session_id: "s_long_gone".into(), started_at, ..Default::default() };
    start_install(&home, &install).or_fatal(t, "the last install");
    report(&home, true, "", ago(600)).or_fatal(t, "its report");
    let desktop = desktop_app(t, app);
    let looks = [format!("AIDE_DSH_DESKTOP_APP={app}"), "AIDE_DSH_SILENT_AFTER=1s".into()];
    let w = OwnerMac::with(t, Setup { env: concat(&deepseek_env(t, &home), &looks), ..Setup::default() });

    // The machine's page and the DSH sessions' say the same, from the one field.
    let becomes = |what: &str, seen: fn(&OwnerMac) -> mv1::DSHBridge, want: Offline| {
        let mut b = mv1::DSHBridge::default();
        eventually(t, MINUTE, what, || {
            b = seen(&w);
            b.state != State::DSH_BRIDGE_STATE_UNSPECIFIED && b.offline == want
        });
        let l = w.app().list_dsh_sessions(Default::default()).or_fatal(t, "the sessions").bridges;
        if l.len() != 1 || l[0].bridge.offline != want {
            fatal!(t, "{what}: the sessions' page says {l:?}");
        }
        b
    };
    let latest = shipped_version();
    let b = becomes("the old plugin silent", checked_bridge, Offline::DSH_BRIDGE_OFFLINE_SILENT);
    if b.state != State::DSH_BRIDGE_STATE_NOT_RUNNING || b.installed_version != "0.3.0" || b.latest_version != latest {
        fatal!(t, "silent: {b:?}");
    }
    // An older app reads the install: failed, which offers it again; no restart.
    if b.install.state != Install::DSH_BRIDGE_INSTALL_STATE_FAILED || !b.install.reason.contains("重新安装") {
        fatal!(t, "an older app is told: {:?}", b.install);
    }
    let status = |says: &[&str]| {
        let env = concat(&[format!("DSH_HOME={home}")], &looks);
        let r = run(t, &env, MINUTE, &w.program("aided"), &["dsh-bridge", "status"]);
        if r.code != 0 || !says.iter().all(|s| r.both().contains(s)) {
            fatal!(t, "aided dsh-bridge status: {r:?}, want {says:?}");
        }
    };
    status(&["too old", &format!("version 0.3.0; this Aide brings {latest}")]);

    // Installed again from there: DSH at it, then in, DSH Desktop still the one from before.
    let req = lv1::InstallDSHBridgeRequest { machine_id: w.machine_id.clone(), ..Default::default() };
    let session_id = w.app().install_dsh_bridge(req).or_fatal(t, "install").session_id;
    let backups = join(&[&home, "aide-bridge", "backups"]);
    let backups = std::fs::read_dir(&backups).or_fatal(t, &backups).count();
    if backups != 1 {
        fatal!(t, "DSH's configuration backed up {backups} times");
    }
    std::thread::sleep(secs(2)); // a process's start is told to the second
    put_dsh_plugin(t, &home, &latest, SystemTime::now());
    report(&home, true, "没能重启 DSH Desktop", SystemTime::now()).or_fatal(t, "report");
    let b = becomes("installed, waiting for a restart", bridge, Offline::DSH_BRIDGE_OFFLINE_RESTART);
    if b.install.state != Install::DSH_BRIDGE_INSTALL_STATE_RESTART
        || b.install.session_id != session_id
        || b.installed_version != latest
    {
        fatal!(t, "waiting for a restart: {b:?}");
    }

    // Closed: told apart where the app's name is known for sure (not on
    // Linux: just installed, and no more to see).
    desktop.close();
    let closed = match cfg!(target_os = "linux") {
        true => Offline::DSH_BRIDGE_OFFLINE_RESTART,
        false => Offline::DSH_BRIDGE_OFFLINE_DSH_CLOSED,
    };
    becomes("DSH Desktop closed", checked_bridge, closed);

    // Opened again with it: online.
    std::thread::sleep(secs(2));
    let _desktop = desktop_app(t, app);
    let _host = DshHost::start(t, &home, &log);
    let mut b = becomes("online", bridge, Offline::DSH_BRIDGE_OFFLINE_UNSPECIFIED);
    eventually(t, MINUTE, "the plugin answers", || {
        b = bridge(&w);
        b.state == State::DSH_BRIDGE_STATE_RUNNING
    });
    if b.version != latest || b.outdated || b.install.state != Install::DSH_BRIDGE_INSTALL_STATE_DONE {
        fatal!(t, "online: {b:?}");
    }
    status(&[&format!("runs, version {latest}")]);
}

/// A stand-in for DSH Desktop's own process, a program named name that does
/// nothing, until it is closed. aided takes it for DSH Desktop with
/// AIDE_DSH_DESKTOP_APP=name: one name a test, for aided looks at every
/// process of the computer.
#[track_caller]
pub fn desktop_app(t: &T, name: &str) -> Talk {
    let (from, to) = (fake(t, "fakeacp"), program(&t.temp_dir(), name));
    // Another process writes it (see write_script).
    #[cfg(unix)]
    let copied = std::process::Command::new("cp").args([&from, &to]).status().is_ok_and(|s| s.success());
    #[cfg(not(unix))]
    let copied = std::fs::copy(&from, &to).is_ok();
    if !copied {
        fatal!(t, "{to}: not written");
    }
    // It runs while its input is open.
    talk(t, name, &mut command(NO_ENV, &to, &[] as &[&str]))
}
