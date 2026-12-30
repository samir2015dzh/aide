use std::time::Instant;

use aide_e2e::*;

/// 工单 #239 O-02: the owner's Mac turns its own machine off and on again
/// while the app watches its sessions; the sessions of the machine started
/// again reach the watch.
pub fn TestOwnerLocalMachineRestartWatched(t: &T) {
    let w = OwnerMac::fake(t);
    let watch = w.app().watch_sessions(Default::default()).or_fatal(t, "watch");
    watch.wait(t, secs(30), "first message", |_| true); // the watch is in place

    for enabled in [false, true] {
        let req = lv1::SetLocalMachineRequest { enabled, machine_name: "owner-mac".into(), ..Default::default() };
        w.app().set_local_machine(req).or_fatal(t, "set the local machine");
    }
    eventually(t, secs(30), "owner-mac back online", || {
        w.machines().is_some_and(|ms| ms.len() == 1 && ms[0].online && ms[0].local)
    });

    // A session started on the machine started again reaches the watch: one
    // started before the replica follows the new instance may be missed, so
    // one more until one comes.
    let reached = |id: &str| {
        let end = Instant::now() + secs(5);
        while let Ok(m) = watch.next(end.saturating_duration_since(Instant::now())) {
            if m.sessions.iter().any(|s| s.session_id == id) {
                return true;
            }
        }
        false
    };
    let deadline = Instant::now() + secs(45);
    loop {
        let (s, r) = w.start_session(MINUTE, &["--project", "owner-mac/demo", "--prompt", "say hi", "--wait"]);
        if s.session_id.is_empty() {
            fatal!(t, "start: {r:?}");
        }
        if reached(&s.session_id) {
            return;
        }
        if Instant::now() > deadline {
            t.fatal("the sessions of owner-mac, started again, do not reach the watch");
        }
    }
}

/// 工单 #239 O-03: the Mac adds a second account and switches to it; the
/// account it left stops being online at its relay, and is not connected
/// again by what it still had running (its list of the owner's world).
pub fn TestOwnerSwitchedProfileStaysOffline(t: &T) {
    let w = OwnerMac::fake(t);
    let owners = || metric(t, &w.relay_debug, r#"aide_relay_peers{role="owner"}"#);
    eventually(t, secs(30), "the Mac online as the owner's device", || owners() == 1);
    // Its lists are followed (they were just asked for), as an app window does.
    w.app().list_devices(Default::default()).or_fatal(t, "list the devices");
    w.app().add_profile(Default::default()).or_fatal(t, "add a profile");
    eventually(t, secs(30), "the account left offline", || owners() == 0);
    let end = Instant::now() + secs(10);
    while Instant::now() < end {
        let n = owners();
        if n != 0 {
            fatal!(t, "the account the Mac switched away from is online again ({n} owner devices at its relay)");
        }
        std::thread::sleep(millis(200));
    }
}
