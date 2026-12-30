use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use aide_e2e::*;

/// How many events the apps ask for at a time (eventSegment in the
/// desktop's session/segments.ts and in Android's SessionFeed.kt).
const SEGMENT: usize = 200;

/// Opens a conversation of a few thousand events as the apps do (工单 #308),
/// from a phone 150 ms away from the relay: the last segment first, the
/// earlier ones page by page, and, through a network that goes away three
/// times while the agent writes, only what was missed. Every event comes
/// once and in order. It logs what the first screen costs, whole (as it was
/// read before) and by segment.
pub fn TestLongSessionSegments(t: &T) {
    let one_way = millis(150);
    let w = OwnerMac::with(t, Setup { env: strings(&["AIDE_FAKE_PROVIDERS=1"]), one_way, ..Setup::default() });
    let turn = |n: u32| -> String {
        let step = |i| {
            format!(
                "say turn {n}, step {i}: looking at the next part of the change, which is long enough to read like a real reply\nshell go test ./internal/part{i}\n"
            )
        };
        (0..150).map(step).collect()
    };
    let app = w.app();
    let st = app.status(t);
    let id = &app.start(&st.local_machine_id, in_project("demo", "claude", &turn(0))).or_fatal(t, "start").session_id;
    let done = |n: u32| {
        eventually(t, MINUTE, &format!("turn {n} done"), || {
            app.session(id)
                .is_some_and(|s| s.status == sv1::SessionStatus::SESSION_STATUS_IDLE && s.progress.turn_count >= n)
        })
    };
    for n in 1..8 {
        done(n);
        app.send(id, &turn(n)).or_fatal(t, "send");
    }
    done(8);

    let network = CutProxy::to_relay(t, &st.relay_url, 4 * one_way);
    let phone = Phone::join(&w, &network.url(), &t.temp_dir(), "test-iphone", "ios");
    let scr = Screen::watch(t, &phone.app);
    let last_seq = || scr.see(|s| s.sessions.get(id).map_or(0, |s| s.progress.last_event_seq));
    eventually(t, MINUTE, "the session on the phone", || last_seq() > 3000);
    let last = last_seq();
    std::thread::sleep(secs(1)); // what the world still sends is not counted below

    let view = sv1::EventView::EVENT_VIEW_BASIC;
    let follow = |after_seq: u64| {
        phone.app.stream_session_events(lv1::StreamSessionEventsRequest {
            session_id: id.clone(),
            after_seq,
            follow: true,
            partial: true,
            view: view.into(),
            ..Default::default()
        })
    };
    let page = |before_seq: u64| {
        let req = lv1::ListSessionEventsRequest {
            session_id: id.clone(),
            before_seq,
            limit: SEGMENT as u32,
            view: view.into(),
            ..Default::default()
        };
        phone.app.list_session_events(req).or_fatal(t, "a page")
    };

    // The whole conversation, as it was read before; the phone gets 1 Mbit/s,
    // a weak mobile network's.
    network.set_rate(128 << 10);
    let (down, began) = (network.down(), Instant::now());
    let n = Cell::new(0);
    let stream = follow(0).or_fatal(t, "the whole conversation");
    stream.wait(t, 5 * MINUTE, "last event", |e| {
        n.set(n.get() + (e.seq > 0) as usize);
        e.seq >= last
    });
    drop(stream);
    let (whole_took, whole_bytes) = (began.elapsed(), network.down() - down);
    std::thread::sleep(secs(1));

    // Its last segment: the first screen.
    let (down, began) = (network.down(), Instant::now());
    let first = page(0);
    let (first_took, first_bytes) = (began.elapsed(), network.down() - down);
    t.log(format_args!("whole:         {:4} events, {:4} KB, {whole_took:?}", n.get(), whole_bytes >> 10));
    t.log(format_args!("first segment: {:4} events, {:4} KB, {first_took:?}", first.events.len(), first_bytes >> 10));
    let ends = first.events.last().map_or(0, |e| e.seq);
    if first.events.len() != SEGMENT || !first.has_more_before || ends != last {
        let more = first.has_more_before;
        fatal!(t, "first segment: {} events up to {ends} of {last}, more before: {more}", first.events.len());
    }
    if first_bytes * 5 > whole_bytes {
        error!(t, "the first segment cost {first_bytes} bytes of the whole's {whole_bytes}");
    }

    network.set_rate(0);

    // Scrolled up to the start: the pages join on, back to the first event.
    let mut held = first.events;
    let mut more = true;
    while more {
        let mut p = page(held[0].seq);
        p.events.append(&mut held);
        (held, more) = (p.events, p.has_more_before);
    }

    // The agent writes on while the network goes away and comes back.
    let text: String = (0..60).map(|i| format!("say more {i}\nsleep 200ms\n")).collect();
    app.send(id, &text).or_fatal(t, "send");
    let mut cuts = 0;
    let end = Instant::now() + 2 * MINUTE;
    let mut over = false;
    while !over {
        let at = held.last().map_or(0, |e| e.seq);
        if Instant::now() > end {
            fatal!(t, "the turn's end did not come; at {at}");
        }
        // Set once the network is back: the app follows anew.
        let broke = AtomicBool::new(false);
        std::thread::scope(|s| {
            let Ok(stream) = follow(at) else { return };
            let mut got = 0;
            while !over && !broke.load(Ordering::SeqCst) && Instant::now() < end {
                let e = match stream.next(millis(50)) {
                    Ok(e) if e.seq > 0 => e,
                    Ok(_) | Err(NoMessage::Timeout) => continue,
                    Err(NoMessage::End(_)) => return,
                };
                over = matches!(e.kind, Some(EventKind::TurnCompleted(_)));
                held.push(e);
                got += 1;
                if got == 8 && cuts < 3 {
                    cuts += 1;
                    network.set_cut(true);
                    s.spawn(|| {
                        std::thread::sleep(secs(2));
                        network.set_cut(false);
                        phone.tell("network");
                        broke.store(true, Ordering::SeqCst);
                    });
                }
            }
        });
        std::thread::sleep(millis(100));
    }
    if cuts != 3 {
        error!(t, "the network was cut {cuts} times, want 3");
    }
    if let Some((i, e)) = held.iter().enumerate().find(|(i, e)| e.seq != *i as u64 + 1) {
        fatal!(t, "event {} has seq {}: one was lost, doubled or out of order", i + 1, e.seq);
    }
    t.log(format_args!("{} events, each once and in order, after {cuts} cuts", held.len()));
}
