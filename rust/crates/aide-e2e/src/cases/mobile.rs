use std::fmt::Write;
use std::time::{Duration, Instant};

use aide_e2e::*;
use buffa::Message;

/// Measures, in round trips to a relay 150 ms away (the Mac as far on the
/// other side, as from a phone on a mobile network to an owner's Mac at home
/// through a hosted center), how long the iPhone's core takes to answer the
/// app: its status at launch, the first world it shows, the world complete
/// (the Mac followed), a long conversation opened, the world again after a
/// minute in the background while the phone's network went away (the
/// connections it had are dead after that) and a session was deleted on the
/// Mac, and after a minute and a half in the background with the network kept
/// (they still work: the relay waits five minutes for an owner device's
/// answer). A new connection from the phone costs TCP's and TLS's round trips
/// before its first byte.
pub fn TestMobileNetwork(t: &T) {
    const ONE_WAY: Duration = millis(150);
    const RTT: Duration = millis(300);
    let env = strings(&["AIDE_FAKE_PROVIDERS=1"]);
    let w = OwnerMac::with(t, Setup { env, one_way: ONE_WAY, ..Setup::default() });
    let session = |within, prompt: &str| {
        let args = ["--project", "demo", "--prompt", prompt, "--wait"];
        let (s, r) = w.start_session(within, &args);
        if s.status != "idle" {
            fatal!(t, "session: {r:?}");
        }
        s.session_id
    };
    let delete = |id: &str| {
        let req = lv1::DeleteSessionRequest { session_id: id.into(), ..Default::default() };
        w.app().delete_session(req).or_fatal(t, "delete a session");
    };
    let mut script = String::new();
    for i in 0..120 {
        let _ = writeln!(
            script,
            "say step {i}: looking at the next part of the change, which is long enough to read like a real reply\n\
             shell go test ./internal/part{i}"
        );
        if i % 10 == 0 {
            script += "output 20000\n";
        }
    }
    let long = session(2 * MINUTE, &script);
    let short: Vec<String> = (0..11).map(|i| session(MINUTE, &format!("say short {i}"))).collect();
    let mut sessions = 12;
    let network = CutProxy::to_relay(t, &w.app().status(t).relay_url, 2 * RTT);
    let dir = t.temp_dir();
    Phone::join(&w, &network.url(), &dir, "test-iphone", "ios").kill();

    // Launch: the app starts its core and asks for the status, then watches.
    let phone = Phone::start(t, &w.bin, &dir);
    if !phone.app.status(t).initialized {
        t.fatal("launched, the phone is no longer logged in");
    }
    let status = phone.started.elapsed();
    let scr = Screen::default();
    let front = scr.in_front(t, &phone.app);
    took(MINUTE, || scr.has(|_| true)).or_fatal(t, "the first world did not come");
    let first = phone.started.elapsed();
    let complete = |s: &Shown, sessions: usize| {
        let whole = |m: &lv1::Machine| m.online && m.unreachable.is_empty() && !m.syncing && m.status.is_set();
        s.sessions.len() >= sessions && s.machines.len() == 1 && s.machines.values().all(whole)
    };
    took(MINUTE, || scr.has(|s| complete(s, sessions))).or_fatal(t, "the world did not complete");
    let whole = phone.started.elapsed();

    // A long conversation opened: everything up to its last event.
    let last = scr.see(|s| s.sessions[&long].progress.last_event_seq);
    let (mut events, mut bytes) = (0, 0);
    let opened = timed(|| {
        let req = lv1::StreamSessionEventsRequest {
            session_id: long.clone(),
            follow: true,
            partial: true,
            view: sv1::EventView::EVENT_VIEW_BASIC.into(),
            ..Default::default()
        };
        let stream = phone.app.stream_session_events(req).or_fatal(t, "open the conversation");
        loop {
            let e = stream.wait(t, MINUTE, "event", |_| true);
            events += 1;
            bytes += e.encode_to_vec().len();
            if e.seq >= last {
                break;
            }
        }
    });

    // The app leaves the front; the phone's network goes away for a minute,
    // while a session is deleted on the Mac; then the app comes back.
    drop(front);
    phone.tell("pause");
    // Paused, it listens no more (as Apple asks of a suspended app, whose
    // listening socket iOS may take back without a word): calls are refused.
    if phone.app.within(secs(2)).get_status(Default::default()).is_ok() {
        t.error("LocalService answered while paused");
    }
    std::thread::sleep(secs(3)); // iOS suspends the app a few seconds after it left the front
    phone.signal(libc::SIGSTOP);
    network.set_cut(true);
    delete(&short[0]);
    let away = session(MINUTE, "say while the phone was away");
    std::thread::sleep(secs(65));
    network.set_cut(false);
    phone.signal(libc::SIGCONT);
    phone.tell("resume");
    let back = Instant::now();
    // The Mac stayed online: it is not shown as unreachable on the way.
    let forget_unreachable = || {
        scr.see(|s| {
            s.shown_unreachable.clear();
            s.resets
        })
    };
    let never_unreachable = |when: &str| {
        let shown = scr.see(|s| s.shown_unreachable.clone());
        if !shown.is_empty() {
            error!(t, "{when}, shown unreachable: {shown:?}");
        }
    };
    // A whole world after so many others, with a session in it.
    let fresh = |after: usize, show: &str, sessions: usize| {
        scr.has(|s| s.resets > after && s.sessions.contains_key(show) && complete(s, sessions))
    };
    let gone = |id: &str| scr.has(|s| !s.sessions.contains_key(id));
    let resets = forget_unreachable();
    let front = scr.in_front(t, &phone.app);
    took(secs(90), || fresh(resets, &away, sessions)).or_fatal(t, "the world after the background did not come");
    let resumed = back.elapsed();
    let left = secs(10).saturating_sub(back.elapsed());
    let forgotten = took(left, || gone(&short[0])).map(|_| back.elapsed());
    never_unreachable("after the background");

    // Back and forth quickly: the app leaves the front while it is still
    // reading the world again, a few times, and stays in front at last. It
    // shows the world, never the Mac unreachable.
    drop(front);
    phone.tell("pause");
    forget_unreachable();
    for _ in 0..3 {
        phone.tell("resume");
        let quick = scr.in_front(t, &phone.app);
        std::thread::sleep(RTT / 2);
        drop(quick);
        phone.tell("pause");
    }
    phone.tell("resume");
    let resets = scr.see(|s| s.resets);
    let front = scr.in_front(t, &phone.app);
    eventually(t, secs(30), "the world after quick switches", || fresh(resets, &away, sessions));
    std::thread::sleep(secs(1));
    never_unreachable("switching back and forth");
    drop(front);

    // A trip to the background of a minute and a half (another app used, and
    // back), while a session starts on the Mac: past the 30 to 45 s a
    // machine's connection would last unanswered, the connections it had
    // still work.
    phone.tell("pause");
    std::thread::sleep(secs(3));
    phone.signal(libc::SIGSTOP);
    let stopped = Instant::now();
    let brief = session(MINUTE, "say while the phone was away briefly");
    sessions += 1;
    std::thread::sleep(secs(90).saturating_sub(stopped.elapsed()));
    phone.signal(libc::SIGCONT);
    phone.tell("resume");
    let resets = forget_unreachable();
    let front = scr.in_front(t, &phone.app);
    let briefly = took(secs(30), || fresh(resets, &brief, sessions));
    std::thread::sleep(secs(1));
    never_unreachable("after 90 s in the background");
    drop(front);

    // The app is closed from the switcher (it left the front first), a
    // session is deleted on the Mac, and the app launched again: the screen
    // still holds what it showed (the app keeps it), and loses the deleted
    // one.
    drop(scr.in_front(t, &phone.app));
    phone.tell("pause");
    phone.kill();
    delete(&short[1]);
    sessions -= 1;
    let phone = Phone::start(t, &w.bin, &dir);
    let resets = scr.see(|s| s.resets);
    let _front = scr.in_front(t, &phone.app);
    let relaunched = took(MINUTE, || fresh(resets, &away, sessions) && gone(&short[1]));

    let rounds = |d: Duration| d.as_secs_f64() / RTT.as_secs_f64();
    t.log(format_args!("the long conversation: {events} events, {} KB", bytes >> 10));
    // The floor: TCP, TLS and the WebSocket upgrade to the relay (3), the
    // end-to-end handshake and one call through it to the Mac, as far again
    // behind it (2 each), at the first launch after the relay's list (1), as
    // this core never saw the Mac online; after 90 s away, a ping on the
    // relay connection kept (1) and the call.
    for (what, took, max) in [
        ("status at launch", Some(status), 0.2),
        ("first world", Some(first), f64::INFINITY),
        ("world complete", Some(whole), 9.0),
        ("long conversation opened", Some(opened), 3.0),
        ("world after background", Some(resumed), 8.5),
        ("deleted session forgotten after the background", forgotten, 8.5),
        ("world after 90 s away", briefly, 3.5),
        ("deleted session forgotten after a relaunch", relaunched, 10.0),
    ] {
        let Some(d) = took else {
            error!(t, "{what}: never, want at most {max:.1} round trips");
            continue;
        };
        t.log(format_args!("{what:<46} {:5.1} round trips ({d:.0?})", rounds(d)));
        if rounds(d) > max {
            error!(t, "{what}: {:.1} round trips ({d:.0?}), want at most {max:.1}", rounds(d));
        }
    }
}
