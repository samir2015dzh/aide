use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use aide_e2e::*;
use sv1::SessionStatus;

/// The owner's app pages through the sessions of two machines newest first,
/// without gaps or repeats, and WatchSessions tells it at once of a new
/// session and of its status changes, and of a machine going away and
/// coming back.
pub fn TestSessionList(t: &T) {
    let env = ["AIDE_FAKE_PROVIDERS=1"];
    let w = OwnerMac::fake(t);

    // A second machine, vps-1, with a project demo as well.
    let data = join(&[&w.tmp, "vps-1"]);
    let vps_id = w.login_machine("vps-1", &data, &env, &[]);
    let vps = w.run_machine("vps-1", &data, &env);
    eventually(t, secs(30), "both machines online", || {
        // vps-1 is listed by its id until it has told the relay its name.
        let ms = w.machines().unwrap_or_default();
        ms.iter().filter(|m| m.online && m.status.is_set()).count() == 2 && ms.iter().any(|m| m.machine_name == "vps-1")
    });
    w.add_project(&vps_id, "demo", &git_repo(t, &[("README.md", "# vps\n")]));

    // Sessions on both machines: first one that failed (unsettled, so it
    // comes with the first page however old), then 15 on each.
    let (_, r) = w.start_session(MINUTE, &["--project", "vps-1/demo", "--prompt", "fail boom", "--wait"]);
    if r.code == 0 {
        fatal!(t, "the failing session: {r:?}");
    }
    let started = Mutex::new(HashSet::new());
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= 30 {
                        return;
                    }
                    let project = ["owner-mac/demo", "vps-1/demo"][i % 2];
                    let (s, r) =
                        w.start_session(MINUTE, &["--project", project, "--prompt", &format!("say {i}"), "--wait"]);
                    if s.status != "idle" {
                        error!(t, "session {i}: {r:?}");
                    }
                    started.lock().unwrap().insert(s.session_id);
                }
            });
        }
    });
    t.stop_if_failed();
    // Each start made its own session (CLIs started together once made the
    // same idempotency key on Windows).
    let n = started.lock().unwrap().len();
    if n != 30 {
        fatal!(t, "30 starts made {n} sessions");
    }
    // The owner's replica hears of the last ones from vps-1's watch, a
    // moment after the agent saw them finish.
    let mut all = lv1::ListSessionsResponse::default();
    eventually(t, secs(15), "all sessions listed", || {
        all = w.app().list_sessions(Default::default()).unwrap_or_default();
        all.sessions.len() == 31
    });
    if !all.unreachable.is_empty() {
        fatal!(t, "all sessions: {:?}", all.unreachable);
    }
    let failed = all.sessions.iter().rfind(|s| s.progress.last_failure.is_set());
    let failed = failed.map(|s| s.session_id.clone()).unwrap_or_default();

    const LIMIT: usize = 7;
    let mut got: Vec<sv1::Session> = vec![];
    let mut before = None;
    for page in 0.. {
        let req = lv1::ListSessionsRequest { limit: LIMIT as u32, before: before.into(), ..Default::default() };
        let res = w.app().list_sessions(req).or_fatal(t, "a page");
        let mut list = res.sessions;
        if page == 0 {
            if list.len() != LIMIT + 1 || list[LIMIT].session_id != failed {
                let last = list.last().map(|s| s.session_id.clone());
                fatal!(
                    t,
                    "first page: {} sessions, the last {last:?}; want {LIMIT} and then the failed {failed}",
                    list.len()
                );
            }
            list.truncate(LIMIT);
        }
        let n = list.len();
        got.extend(list);
        before = res.next.into_option();
        if before.is_none() {
            break;
        }
        if n != LIMIT {
            fatal!(t, "page {page} has {n} sessions and a next one");
        }
    }
    all.sessions.sort_by(aide_session::sessionlist::newest_first);
    let ids = |list: &[sv1::Session]| list.iter().map(|s| s.session_id.clone()).collect::<Vec<_>>();
    if ids(&got) != ids(&all.sessions) {
        fatal!(t, "paged {} sessions, not the {} newest first", got.len(), all.sessions.len());
    }

    // Watching: changes arrive within a second of happening. A session's
    // times are cut to whole seconds (the machine's shownAt), so one that
    // happened late in its second reads up to a second longer ago.
    const LATE: std::time::Duration = secs(2);
    let watch = w.app().watch_sessions(Default::default()).or_fatal(t, "watch");
    let next = |what: &str, ok: &dyn Fn(&lv1::WatchSessionsResponse) -> bool| watch.wait(t, secs(30), what, ok);
    let m = next("first message", &|_| true);
    if !m.machines_changed || !m.unreachable.is_empty() {
        fatal!(t, "first message {m:?}");
    }
    let (s, r) = w.start_session(MINUTE, &["--project", "vps-1/demo", "--prompt", "sleep 2s\nsay done"]);
    if s.session_id.is_empty() {
        fatal!(t, "start: {r:?}");
    }
    let this = |m: &lv1::WatchSessionsResponse| m.sessions.iter().find(|x| x.session_id == s.session_id).cloned();
    let created = this(&next("new session", &|m| this(m).is_some())).unwrap();
    let d = since(SystemTime::now(), &created.created_at);
    if d > LATE {
        fatal!(t, "the new session arrived {d:?} after it started");
    }
    let is_idle =
        |m: &lv1::WatchSessionsResponse| this(m).is_some_and(|s| s.status == SessionStatus::SESSION_STATUS_IDLE);
    let idle = this(&next("idle session", &is_idle)).unwrap();
    let d = since(SystemTime::now(), &idle.updated_at);
    if d > LATE {
        fatal!(t, "the session's idle status arrived {d:?} after it changed");
    }

    // A machine going away, and coming back.
    vps.stop();
    next("vps-1 unreachable", &|m| m.machines_changed && m.unreachable.iter().any(|u| u.machine_name == "vps-1"));
    w.run_machine("vps-1", &data, &env);
    next("vps-1 back", &|m| m.machines_changed && m.unreachable.is_empty());
}
