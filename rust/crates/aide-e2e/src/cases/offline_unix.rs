use std::time::{Duration, Instant, SystemTime};

use aide_cli::sessionstate::{DEFAULT_LOST_AFTER, DEFAULT_STALL_AFTER, Limits};
use aide_e2e::*;
use sv1::SessionStatus;

/// How fresh a session on a screen is (docs/session-states.md), as the apps
/// work it out from the session and its machine; "" when it isn't shown.
fn link(s: &sv1::Session, m: &lv1::Machine, limits: Limits) -> &'static str {
    let now = SystemTime::now();
    let heard =
        m.heard_at.as_option().or(if m.unreachable.is_empty() { None } else { m.unreachable_since.as_option() });
    if heard.is_some_and(|at| since(now, at) >= limits.lost_after) || (!m.unreachable.is_empty() && heard.is_none()) {
        return "lost";
    }
    if !m.unreachable.is_empty() {
        return "checking";
    }
    if m.syncing {
        return "syncing";
    }
    if heard.is_some() {
        return "checking";
    }
    let last = s.progress.last_event_at.as_option().or(s.updated_at.as_option());
    let running = s.status == SessionStatus::SESSION_STATUS_RUNNING;
    if running && last.is_some_and(|at| since(now, at) >= limits.stall_after) { "stalled" } else { "live" }
}

/// A session's machine drops in the middle of a turn: it loses its network
/// (frozen: it answers nothing), and later its aided stops. While it is away
/// nothing shows its session as at work (docs/session-states.md): within the
/// lost limit of its last heartbeat, the owner's screens hold the session as
/// it last was, its machine's heartbeat time with it, and work it out as lost
/// (last known running); the agent's CLI lists it under lost_sessions, lost,
/// with its heartbeat's age, and session get fails as unreachable with the
/// session as last read, lost. Once the machine is back every one of them
/// shows the session as it is now, by itself: its turn done, or, where aided
/// stopped, crashed; and the screens keep the time it was lost. Before it
/// drops, a turn quiet past the stall limit reads stalled.
pub fn TestSessionsOfAnOfflineMachine(t: &T) {
    let (w, vps) = OwnerMac::far_with_vps(t, millis(0));
    w.add_project(&vps.id, "demo", &git_repo(t, &[("README.md", "# vps\n")]));
    let scr = Screen::watch(t, &w.app());
    let machine = || scr.see(|s| s.machines.get(&vps.id).cloned()).unwrap_or_default();
    let session = |id: &str| scr.see(|s| s.sessions.get(id).cloned());
    let link_now = |id: &str, limits| link(&session(id).unwrap_or_default(), &machine(), limits);
    let start = |script: &str| {
        let (s, r) = w.start_session(MINUTE, &["--project", "vps-1/demo", "--prompt", script]);
        if s.session_id.is_empty() {
            fatal!(t, "start: {r:?}");
        }
        eventually(t, secs(30), "the session at work, on the CLI and the screen", || {
            w.get(&s.session_id).status == "running"
                && session(&s.session_id).is_some_and(|s| s.status == SessionStatus::SESSION_STATUS_RUNNING)
                && machine().unreachable.is_empty()
        });
        s.session_id
    };

    // Checks what each surface shows of session id while vps-1 is away.
    let away = |id: &str| {
        let gone = Instant::now();
        eventually(t, secs(60), "vps-1 offline to the owner and the screen", || {
            w.app().machine(&vps.id).is_some_and(|m| !m.online && m.last_seen.is_set())
                && machine().unreachable == "offline"
        });
        // The screen keeps the session as it last was, with its time, its
        // machine unreachable: the apps show its state as unknown.
        let s = session(id).or_fatal(t, format_args!("the screen dropped {id}"));
        let m = machine();
        if !s.updated_at.is_set() || !m.heard_at.is_set() || !m.unreachable_since.is_set() {
            fatal!(t, "the screen has no time for {id}, or no heartbeat time for vps-1: {s:?} {m:?}");
        }
        // Lost within the lost limit of its last heartbeat, never running.
        eventually(t, DEFAULT_LOST_AFTER + secs(10), &format!("{id} lost on the screen"), || {
            let l = link_now(id, Limits::default());
            if l == "live" || l == "stalled" {
                fatal!(t, "the screen shows {id} {l} while vps-1 is offline");
            }
            l == "lost"
        });
        let s = session(id).unwrap_or_default();
        if s.status != SessionStatus::SESSION_STATUS_RUNNING {
            fatal!(t, "the session last known, on the screen: {s:?}");
        }
        t.log(format_args!("screen: {id} lost {:.0?} after this test saw vps-1 offline", gone.elapsed()));

        // The owner's list: not among the sessions, its machine unreachable.
        let list = w.app().list_sessions(Default::default()).or_fatal(t, "the owner's sessions");
        if list.sessions.iter().any(|s| s.session_id == id)
            || !list.unreachable.iter().any(|u| u.machine_id == vps.id && u.error == "offline")
        {
            fatal!(t, "the owner's list: {list:?}");
        }

        // The agent's list: the machine offline since when; not the session.
        // Lost once its own last word from the machine is that old, which can
        // be a moment after the screen's; until then checking, never live.
        let find = |l: &Value| l.as_array().and_then(|l| l.iter().find(|s| s["session_id"] == id).cloned());
        eventually(t, secs(10), &format!("{id} lost in the CLI's list"), || {
            let r = w.cli(MINUTE, &["session", "list", "-o", "json"]);
            let doc = r.json();
            let offline = &doc["offline"];
            let lost = find(&doc["lost_sessions"]);
            if r.code != 0
                || find(&doc["sessions"]).is_some()
                || offline.as_array().map(Vec::len) != Some(1)
                || offline[0]["machine"] != "vps-1"
                || offline[0]["last_seen"].is_null()
                || lost.is_none()
            {
                fatal!(t, "session list: {r:?}");
            }
            let l = SessionJson::of(&lost.unwrap());
            let age = l.heartbeat_age_seconds;
            if l.state != "running" || !["checking", "lost"].contains(&l.link.as_str()) || !l.stale || age.is_none() {
                fatal!(t, "session list: lost_sessions: {r:?}");
            }
            if l.link == "lost" && age < Some(DEFAULT_LOST_AFTER.as_secs() as i64) {
                fatal!(t, "lost after {age:?} s: {r:?}");
            }
            l.link == "lost"
        });
        let texts = ["offline: vps-1 (last seen ", "lost · last known running · "];
        let r = w.cli(MINUTE, &["session", "list"]);
        if !texts.iter().all(|x| r.stdout.contains(x)) {
            fatal!(t, "session list (text): {r:?}");
        }
        t.log(format_args!("session list:\n{}", r.stdout));
        if let Some(l) = r.stdout.lines().find(|l| l.contains(id) && !l.contains("lost · ")) {
            fatal!(t, "session list (text) shows {id} as other than lost: {l:?}");
        }

        // session get: unreachable, with the session last known, lost.
        let texts = [r#""kind": "unreachable""#, "machine vps-1 is offline (last seen "];
        let r = w.cli(MINUTE, &["session", "get", id, "-o", "json"]).must(t, "session get", 4, &texts);
        let got = SessionJson::first(&r.stdout);
        if got.state != "running" || got.link != "lost" || !got.stale {
            fatal!(t, "session get: {r:?}");
        }
    };
    // Checks that the screen keeps the time vps-1 was lost, ended.
    let back = || {
        eventually(t, secs(30), "vps-1's lost span closed on the screen", || {
            let m = machine();
            m.lost_spans.last().is_some_and(|s| s.to.is_set()) && !m.heard_at.is_set()
        });
    };

    // The machine loses its network in the middle of a turn.
    let id = start("sleep 40s\nsay finished");
    let limits = scr.see(|s| s.status.clone()).unwrap_or_default().state_limits;
    if u64::from(limits.lost_after_seconds) != DEFAULT_LOST_AFTER.as_secs()
        || u64::from(limits.stall_after_seconds) != DEFAULT_STALL_AFTER.as_secs()
    {
        fatal!(t, "the core's state limits: {limits:?}");
    }
    // Quiet past a (short) stall limit: stalled, to the CLI and the screen.
    std::thread::sleep(secs(6));
    let short = concat(&w.cli_env, &["AIDE_STALL_AFTER=5"]);
    let stalled = SessionJson::first(&w.cli_as(&short, MINUTE, &["session", "get", &id, "-o", "json"]).stdout);
    if stalled.state != "running"
        || stalled.link != "stalled"
        || stalled.stalled_seconds < 5
        || stalled.last_event_at.is_none()
        || stalled.stale
    {
        fatal!(t, "a quiet turn, stall limit 5s: {stalled:?}");
    }
    let l = link_now(&id, Limits { stall_after: Duration::from_secs(5), ..Limits::default() });
    if l != "stalled" {
        fatal!(t, "a quiet turn on the screen, stall limit 5s: {l}");
    }
    let l = w.get(&id).link;
    if l != "live" {
        fatal!(t, "under the default stall limit, {l}, not live");
    }

    vps.proc().signal(libc::SIGSTOP);
    let frozen = Instant::now();
    // Before the relay notices, the CLI can't reach it and says so.
    let r = w.cli(2 * MINUTE, &["session", "get", &id, "-o", "json"]);
    let error = &r.json()["error"];
    t.log(format_args!("session get right after vps-1 froze: exit {} after {:.0?}: {error}", r.code, frozen.elapsed()));
    if r.code == 0 {
        fatal!(t, "session get of a frozen machine's session: {r:?}");
    }
    away(&id);
    vps.proc().signal(libc::SIGCONT);
    eventually(t, 2 * MINUTE, "vps-1 back, the turn done, on the screen and the CLI", || {
        let (m, got) = (machine(), w.get(&id));
        m.unreachable.is_empty()
            && m.online
            && session(&id).is_some_and(|s| s.status == SessionStatus::SESSION_STATUS_IDLE)
            && (got.status.as_str(), got.result.as_str()) == ("idle", "finished")
            && (got.state.as_str(), got.link.as_str(), got.stale) == ("done_unseen", "live", false)
    });
    back();

    // aided stops in the middle of a turn, and starts again.
    let id = start("sleep 10m");
    vps.stop();
    away(&id);
    vps.restart(&w);
    eventually(t, MINUTE, "vps-1 back, the session crashed, on the screen and the CLI", || {
        let got = w.get(&id);
        machine().unreachable.is_empty()
            && session(&id).is_some_and(|s| s.status == SessionStatus::SESSION_STATUS_CRASHED)
            && (got.status.as_str(), got.state.as_str(), got.link.as_str()) == ("crashed", "failed", "live")
    });
    back();
    let got = w.get(&id);
    if !got.last_failure.as_ref().is_some_and(|f| f.kind == "agent_crashed" && f.retryable) {
        fatal!(t, "after the restart: {got:?}");
    }
}
