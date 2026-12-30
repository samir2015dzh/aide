//! Aide updating itself on a person's machines (docs/machine-updates.md),
//! and aided uninstall where it has nothing to do.

use aide_e2e::releases::{Releases, Updatable, VERSIONS};
use aide_e2e::*;
use connectrpc::ErrorCode;

/// The machine id as the app lists it, while it is online with its state.
fn machine(w: &OwnerMac, id: &str) -> Option<lv1::Machine> {
    w.machines()?.into_iter().find(|m| m.machine_id == id && m.online && m.status.is_set())
}

/// Waits until the machine runs version v and can be updated from a device.
fn wait_updatable(w: &OwnerMac, id: &str, v: &str) {
    eventually(&w.t, secs(90), &format!("{id} online on {v}, updatable"), || {
        machine(w, id).is_some_and(|m| {
            let s = &m.status;
            s.version == v && s.self_update.is_set() && s.self_update.unsupported.is_empty()
        })
    });
}

fn update_machine(w: &OwnerMac, id: &str) -> Result<mv1::UpdateMachineResponse, ConnectError> {
    w.app().update_machine(lv1::UpdateMachineRequest { machine_id: id.into(), ..Default::default() })
}

/// 工单 #250, docs/machine-updates.md §8: the owner's app updates Aide on
/// another machine, reached through the relay, and reads the new version
/// back, nobody at that machine. The machine runs as its service would (a
/// systemd user unit, restarted whenever it exits), its automatic updates
/// off so only the device's ask updates it. Nothing newer: nothing happens.
/// B out while a session runs there: the update waits for it, the machine's
/// status says so, and once the session ends the machine restarts on B,
/// which the app reads back, with the same machine id, and which is no
/// longer pending once it connected. The owner's own machine, run by hand,
/// says it can't be updated from a device and why.
pub fn TestMachineUpdateFromDevice(t: &T) {
    if !cfg!(target_os = "linux") {
        t.skip("stands in for systemd");
    }
    let [a, b, ..] = VERSIONS;
    let releases = Releases::new(t);
    releases.add(a);
    releases.add(b);
    releases.publish(a);
    let w = OwnerMac::fake(t);
    let vps = Updatable::new(&w, &releases, "vps-1", a, &["AIDE_FAKE_PROVIDERS=1"]);
    wait_updatable(&w, &vps.id, a);
    let own = machine(&w, &w.machine_id).map(|m| m.status.self_update.unsupported.clone());
    if own.as_deref() != Some("manual") {
        t.error(format_args!("the owner's machine, run by hand: {own:?}"));
    }
    match update_machine(&w, &w.machine_id) {
        Err(e) if e.code == ErrorCode::FailedPrecondition && e.to_string().contains("aided update") => {}
        r => t.error(format_args!("updating the owner's machine: {r:?}")),
    }

    // Nothing newer.
    let r = update_machine(&w, &vps.id).or_fatal(t, "nothing newer");
    if (&*r.outcome, &*r.version, &*r.latest) != ("current", a, a) {
        t.fatal(format_args!("nothing newer: {r:?}"));
    }

    // B while a session runs there.
    w.add_project(&vps.id, "demo", &git_repo(t, &[("README.md", "# vps\n")]));
    let prompt = "sleep 15s\nsay done";
    let r = w.cli(MINUTE, &["session", "start", "--project", "vps-1/demo", "-o", "json", "--prompt", prompt]);
    let session = SessionJson::first(&r.stdout).session_id;
    if r.code != 0 || session.is_empty() {
        t.fatal(format_args!("session start: {r:?}"));
    }
    w.wait_status(&session, "running");
    releases.publish(b);
    let r = update_machine(&w, &vps.id).or_fatal(t, "while a session runs");
    if (&*r.outcome, r.busy, &*r.latest) != ("waiting", 1, b) {
        t.fatal(format_args!("while a session runs: {r:?}"));
    }
    eventually(t, secs(30), "its status says it waits", || {
        machine(&w, &vps.id).is_some_and(|m| m.status.self_update.waiting == b && m.status.self_update.available == b)
    });
    let now = machine(&w, &vps.id).map(|m| m.status.version.clone());
    if now.as_deref() != Some(a) || w.get(&session).status != "running" {
        t.fatal(format_args!("updated under the session: {now:?}"));
    }
    eventually(t, secs(90), "the session done", || w.get(&session).status == "idle");
    wait_updatable(&w, &vps.id, b);
    if vps.starts() < 2 {
        t.error(format_args!("the service started it {} times", vps.starts()));
    }
    let after = machine(&w, &vps.id).or_fatal(t, "vps-1 after the update").status.self_update.clone();
    if !after.waiting.is_empty() || !after.available.is_empty() {
        t.error(format_args!("after the update: {after:?}"));
    }
    let aide = vps.run(t, "aide", &["version"]);
    if !aide.stdout.starts_with(b) {
        t.error(format_args!("aide beside it: {aide:?}"));
    }
    eventually(t, secs(30), "no longer pending once connected", || !vps.state().pending);
    let s = vps.state();
    if (&*s.from, &*s.to, &*s.failed) != (a, b, "") {
        t.error(format_args!("update state: {s:?}"));
    }
    // The session goes on there, on the new version.
    let r = w.send(MINUTE, &session, "say again").1;
    if r.code != 0 {
        t.error(format_args!("a turn after the update: {r:?}"));
    }
}

/// A machine goes from release to release, each update asked from the
/// owner's device, with the same machine id, data and session all along. B
/// doesn't connect in the time it has: the machine puts A back, and says
/// what it went back from. C comes up, and D after it.
pub fn TestMachineUpdateGoesBack(t: &T) {
    if !cfg!(target_os = "linux") {
        t.skip("stands in for systemd");
    }
    let [a, b, c, d] = VERSIONS;
    let releases = Releases::new(t);
    [a, c, d].iter().for_each(|v| releases.add(v));
    releases.add_hopeless(b);
    releases.publish(a);
    let w = OwnerMac::fake(t);
    let vps = Updatable::new(&w, &releases, "vps-1", a, &["AIDE_FAKE_PROVIDERS=1"]);
    let on = |v: &str| {
        wait_updatable(&w, &vps.id, v);
        for p in ["aided", "aide"] {
            let r = vps.run(t, p, &["version"]);
            if r.stdout.trim() != v {
                t.fatal(format_args!("{p} is not {v}: {r:?}"));
            }
        }
    };
    let ask = |from: &str, to: &str| {
        releases.publish(to);
        let r = vps.run(t, "aided", &["update", "--check", "--data-dir", &vps.data]);
        if r.code != 0 || r.stdout != format!("Aide {to} is available (this computer has {from}).\n") {
            t.fatal(format_args!("{from}'s update --check: {r:?}"));
        }
        let r = update_machine(&w, &vps.id).or_fatal(t, format_args!("{from} to {to}"));
        if (&*r.outcome, &*r.version, &*r.latest) != ("updating", from, to) {
            t.fatal(format_args!("{from} to {to}: {r:?}"));
        }
    };
    on(a);
    w.add_project(&vps.id, "demo", &git_repo(t, &[("README.md", "# vps\n")]));
    let r =
        w.cli(MINUTE, &["session", "start", "--project", "vps-1/demo", "--wait", "-o", "json", "--prompt", "say one"]);
    let session = SessionJson::first(&r.stdout).session_id;
    if r.code != 0 || session.is_empty() {
        t.fatal(format_args!("session start: {r:?}"));
    }

    ask(a, b);
    eventually(t, MINUTE, "B went back", || vps.state().failed == b);
    on(a);
    if vps.starts() != 3 {
        t.error(format_args!("the service started it {} times, not 3: A, B and A", vps.starts()));
    }
    eventually(t, secs(30), "its status says what it went back from", || {
        machine(&w, &vps.id).is_some_and(|m| m.status.problems.iter().any(|p| p.version == b))
    });

    for (from, to) in [(a, c), (c, d)] {
        ask(from, to);
        on(to);
        eventually(t, secs(30), &format!("{to} no longer pending"), || !vps.state().pending);
        let s = vps.state();
        if (&*s.from, &*s.to, &*s.failed, s.off) != (from, to, "", true) {
            t.error(format_args!("update state: {s:?}"));
        }
        let kept = vps.run(t, ".aided.previous", &["version"]);
        if kept.stdout.trim() != from {
            t.error(format_args!("kept to go back to: {kept:?}, not {from}"));
        }
        let r = w.send(MINUTE, &session, &format!("say {to}")).1;
        if r.code != 0 {
            t.error(format_args!("a turn on {to}: {r:?}"));
        }
    }
    if vps.starts() != 5 {
        t.error(format_args!("the service started it {} times, not 5", vps.starts()));
    }
}

/// On one of the owner's devices `aided uninstall` removes nothing: the
/// device is signed out from another first, so it is not left listed.
pub fn TestUninstallTrustedDevice(t: &T) {
    t.unix_only("on Windows, Aide is uninstalled in Settings › Apps");
    let w = OwnerMac::new(t, NO_ENV);
    // A copy: uninstall would remove the aided it runs as.
    let aided = join(&[&t.temp_dir(), "aided"]);
    let r = run(t, NO_ENV, MINUTE, "cp", &["-L", &w.program("aided"), &aided]);
    let data = join(&[&w.tmp, "owner-mac"]);
    let r =
        if r.code == 0 { run(t, NO_ENV, secs(30), &aided, &["uninstall", "--yes", "--data-dir", &data]) } else { r };
    if r.code == 0 || !r.stderr.contains("one of your devices") {
        t.fatal(format_args!("uninstall on one of the owner's devices: {r:?}"));
    }
    if !exists(&aided) || !exists(&join(&[&data, "owner"])) {
        t.fatal("aided or the owner's data removed");
    }
}
