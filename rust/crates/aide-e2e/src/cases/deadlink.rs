use std::time::Instant;

use aide_e2e::*;

/// Whether the screen follows the machine: online, reachable, with its state.
fn followed(scr: &Screen, id: &str) -> bool {
    let is = |m: &lv1::Machine| m.online && m.unreachable.is_empty() && !m.syncing && m.status.is_set();
    scr.has(|s| s.machines.get(id).is_some_and(is))
}

/// A machine stops answering while its connection to the relay stands (frozen
/// here; a Mac that fell asleep is the same). The owner's app says it cannot
/// be reached about 20 s later: the tunnel it follows the machine through
/// checks for that, and so does the relay for the machine's connection
/// (either took 30 to 45 s, by yamux's keepalive). The app follows the
/// machine again once it answers.
pub fn TestFrozenMachineNoticed(t: &T) {
    let (w, vps) = OwnerMac::far_with_vps(t, millis(0));
    let scr = Screen::watch(t, &w.app());
    eventually(t, secs(15), "the machine followed", || followed(&scr, &vps.id));

    vps.proc().signal(libc::SIGSTOP);
    let frozen = Instant::now();
    let mut seen = lv1::Machine::default();
    eventually(t, secs(27), "the frozen machine shown as unreachable", || {
        seen = scr.see(|s| s.machines.get(&vps.id).cloned()).unwrap_or_default();
        !seen.unreachable.is_empty()
    });
    let (after, why) = (frozen.elapsed(), &seen.unreachable);
    t.log(format_args!("noticed after {after:.1?}: {why:?} (the relay lists it online: {})", seen.online));

    vps.proc().signal(libc::SIGCONT);
    eventually(t, secs(60), "the machine followed again", || followed(&scr, &vps.id));
}

/// The path between a machine and the relay dies without a word (the machine
/// changed networks; or it slept, and its connection was gone when it woke).
/// The machine notices by itself and connects again: within the time an
/// unanswered ping takes while it runs (yamux's keepalive took 30 to 45 s),
/// and at once after it did not run for a while. The owner's app then follows
/// it again. With no network at all, the relay shows the machine as offline
/// about 20 s after it last heard from it.
pub fn TestMachineBackAfterDeadLink(t: &T) {
    let env = strings(&["AIDE_FAKE_PROVIDERS=1"]);
    let w = OwnerMac::new(t, &env);
    let st = w.app().status(t);
    // The machine reaches the relay over a network of its own.
    let network = CutProxy::to_relay(t, &st.relay_url, millis(0));
    let data = join(&[&w.tmp, "vps-1"]);
    let addr = format!("{}/{}", network.url(), st.owner_id);
    let args = ["login", &addr, "--name", "vps-1", "--no-service", "--data-dir", &data];
    let r = run(t, &concat(&env, &login_env()), secs(30), &w.program("aided"), &args).must(t, "log in", 0, &[]);
    let id = world::logged_in_machine(&r.stdout).or_fatal(t, format_args!("no machine id: {}", r.stdout));
    let vps = w.run_machine("vps-1", &data, &env);
    let connections = || vps.output().matches("connected to relay").count();
    let scr = Screen::watch(t, &w.app());
    eventually(t, secs(30), "the machine followed", || followed(&scr, &id));

    // The path dies while the machine runs: what it had goes nowhere, a new
    // connection gets through.
    network.drop_connections();
    let took = timed(|| eventually(t, secs(29), "the machine connected again", || connections() == 2));
    t.log(format_args!("a dead path: connected again after {took:.1?}"));
    eventually(t, secs(20), "the machine followed again", || followed(&scr, &id));

    // The machine sleeps, and its connection is gone when it wakes.
    vps.signal(libc::SIGSTOP);
    network.drop_connections();
    std::thread::sleep(secs(10));
    vps.signal(libc::SIGCONT);
    let again = "the machine connected again after its sleep";
    let took = timed(|| eventually(t, secs(9), again, || connections() == 3));
    t.log(format_args!("after a sleep: connected again after {took:.1?}"));
    eventually(t, secs(20), "the machine followed again", || followed(&scr, &id));

    // The machine's network goes away for good: the relay, hearing nothing
    // from it, says it is offline (within 30 to 45 s before), and online
    // again once the network is back.
    network.set_cut(true);
    let offline = || scr.has(|s| s.machines.get(&id).is_some_and(|m| !m.online));
    let took = timed(|| eventually(t, secs(26), "the machine shown as offline", offline));
    t.log(format_args!("no network: shown as offline after {took:.1?}"));
    network.set_cut(false);
    eventually(t, secs(90), "the machine followed again", || followed(&scr, &id));
}
