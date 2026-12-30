use aide_e2e::*;
use connectrpc::ErrorCode;
use lv1::ContinueSessionOnProgress as Progress;

/// Moves session id to machine to from the app: the stages it went through,
/// and where it went on.
fn move_session(
    w: &OwnerMac,
    id: &str,
    to: &str,
    mut each: impl FnMut(&Progress),
) -> (Vec<String>, Result<sv1::Session, ConnectError>) {
    let req = lv1::ContinueSessionOnRequest { session_id: id.into(), machine_id: to.into(), ..Default::default() };
    let (mut stages, mut made) = (Vec::<String>::new(), sv1::Session::default());
    let stream = match w.app().continue_session_on(req) {
        Ok(s) => s,
        Err(e) => return (stages, Err(e)),
    };
    loop {
        match stream.next(secs(300)) {
            Ok(p) => {
                each(&p);
                if stages.last() != Some(&p.stage) {
                    stages.push(p.stage.clone());
                }
                if p.stage == "done" {
                    made = p.session.into_option().unwrap_or_default();
                }
            }
            Err(NoMessage::End(None)) => return (stages, Ok(made)),
            Err(NoMessage::End(Some(e))) => return (stages, Err(e)),
            Err(NoMessage::Timeout) => fatal!(w.t, "moving {id} says nothing for five minutes: {stages:?}"),
        }
    }
}

/// The app starts a session of Claude's in demo here, whose first turn ends.
fn session_here(w: &OwnerMac, prompt: &str) -> String {
    let session = sv1::StartSessionRequest {
        project_id: "demo".into(),
        agent: "claude".into(),
        prompt: prompt.into(),
        ..Default::default()
    };
    let id = w.app_start(&w.machine_id, session);
    w.app_idle(MINUTE, &id, 1);
    id
}

/// vps-1 has a clone of demo as its project demo; the clone.
fn demo_on(w: &OwnerMac, vps: &Vps) -> String {
    let clone = join(&[&w.tmp, "vps-demo"]);
    git(&w.t, &w.repo, &["clone", "-q", &w.repo, &clone]);
    w.add_project(&vps.id, "demo", &clone);
    clone
}

fn events(w: &OwnerMac, id: &str) -> Vec<sv1::SessionEvent> {
    let req = lv1::ListSessionEventsRequest { session_id: id.into(), ..Default::default() };
    w.app().list_session_events(req).or_fatal(&w.t, "its events").events
}

/// A session on the owner's Mac that ran two turns and has changes not
/// committed (staged, not staged, untracked) goes on on vps-1, carried by the
/// owner's app through the relay (工单 #250). vps-1 without the project first:
/// it is not offered, and moving there is refused with nothing frozen. With a
/// clone of the project: the session there has the same files, index and
/// events, its first turn's agent is told what came before, and the Mac's is
/// archived, pointing to it. Nothing of the move stays in either repository.
pub fn TestContinueOn(t: &T) {
    let (w, vps) = OwnerMac::far_with_vps(t, secs(0));
    let id = session_here(&w, "write one.txt first\nsay 1");
    w.app_turn(&id, "write two.txt second\nsay 2");
    let tree = w.worktree(&id);
    write(t, &join(&[&tree, "staged.txt"]), "staged\n");
    git(t, &tree, &["add", "staged.txt"]);
    write(t, &join(&[&tree, "README.md"]), "# changed, not staged\n");
    write(t, &join(&[&tree, "new.txt"]), "untracked\n");
    let status = git(t, &tree, &["status", "--porcelain"]);

    // vps-1 has no such project: not offered, and refused.
    let targets = || {
        let req = lv1::ListContinueTargetsRequest { session_id: id.clone(), ..Default::default() };
        w.app().list_continue_targets(req).or_fatal(t, "the targets")
    };
    let r = targets();
    if !r.refused.is_empty()
        || r.targets.len() != 1
        || r.targets[0].available
        || r.targets[0].code != "continue_no_project"
    {
        fatal!(t, "targets without the project: {r:?}");
    }
    let (_, moved) = move_session(&w, &id, &vps.id, |_| {});
    if !moved.as_ref().is_err_and(|e| {
        e.code == ErrorCode::FailedPrecondition && e.to_string().contains("no project of the same repository")
    }) {
        fatal!(t, "moving where the project is not: {moved:?}");
    }
    let s = w.app_session(&id).or_fatal(t, "the session after the refusal");
    if s.status != sv1::SessionStatus::SESSION_STATUS_IDLE {
        fatal!(t, "after the refusal: {:?}", s.status);
    }

    let clone = demo_on(&w, &vps);
    let r = targets();
    if r.targets.len() != 1 || !r.targets[0].available || r.targets[0].machine_name != "vps-1" {
        fatal!(t, "targets: {r:?}");
    }
    let (stages, made) = move_session(&w, &id, &vps.id, |_| {});
    let made = made.or_fatal(t, format_args!("moving (stages {stages:?})"));
    if stages != ["preparing", "sending", "restoring", "finishing", "done"] {
        error!(t, "stages: {stages:?}");
    }
    if made.machine_id != vps.id
        || made.continued_from_session_id != id
        || made.project_id != "demo"
        || made.progress.turn_count != 2
    {
        fatal!(t, "the session on vps-1: {made:?}");
    }
    let there = &made.session_id;
    eventually(t, secs(30), "the Mac's archived, pointing to it", || {
        w.app_session(&id).is_some_and(|s| {
            s.status == sv1::SessionStatus::SESSION_STATUS_ARCHIVED
                && s.continued_to_session_id == *there
                && s.continued_to_machine_id == vps.id
        })
    });

    // Its worktree on vps-1. The files go as git holds them and come out as
    // git checks them out on vps-1: Git for Windows writes text with CRLF
    // (core.autocrlf).
    let new_tree = find_dir(&join(&[&w.tmp, "vps-1"]), there).or_fatal(t, "no worktree on vps-1");
    for (file, want) in [
        ("one.txt", "first\n"),
        ("two.txt", "second\n"),
        ("staged.txt", "staged\n"),
        ("README.md", "# changed, not staged\n"),
        ("new.txt", "untracked\n"),
    ] {
        let got = std::fs::read_to_string(join(&[&new_tree, file])).unwrap_or_default();
        if got.replace('\r', "") != want {
            error!(t, "{file} on vps-1: {got:?}");
        }
    }
    let got = git(t, &new_tree, &["status", "--porcelain"]);
    if got != status {
        error!(t, "git status on vps-1:\n{got}\non the Mac:\n{status}");
    }

    // Its events, then a turn there that knows what came before.
    let users = events(&w, there).iter().filter(|e| matches!(e.kind, Some(EventKind::UserMessage(_)))).count();
    if users != 2 {
        error!(t, "its conversation on vps-1 has {users} messages of the user's");
    }
    let s = w.app_turn(there, "handoff\nsay 3");
    let handoff = events(&w, there).into_iter().rev().find_map(|e| match e.kind {
        Some(EventKind::AgentMessage(m)) if m.text.starts_with("handoff:") => Some(m.text.clone()),
        _ => None,
    });
    let handoff = handoff.unwrap_or_default();
    for want in [
        r#"moved here from machine "owner-mac""#,
        &id,
        "Turn 1 user: write one.txt first",
        "Turn 2 assistant: 2",
        r#"machine "vps-1""#,
        "processes, servers and ports",
    ] {
        if !handoff.contains(want) {
            error!(t, "the agent on vps-1 was not told {want:?}: {handoff}");
        }
    }
    if s.progress.turn_count != 3 || s.result != "3" {
        error!(t, "the turn on vps-1: {s:?}");
    }
    // A message to the Mac's goes nowhere now.
    let late = lv1::SendMessageRequest { session_id: id.clone(), text: "say 4".into(), ..Default::default() };
    if w.app().send_message(late).is_ok() {
        error!(t, "the Mac's session took a message");
    }
    for repo in [&w.repo, &clone] {
        let refs = git(t, repo, &["for-each-ref", "refs/aide/continue/"]);
        if !refs.is_empty() {
            error!(t, "refs left in {repo}: {refs}");
        }
    }
}

/// The relay goes away while the snapshot is on its way to vps-1 (工单
/// #250). Nothing is made there, and once the relay is back the owner's app
/// settles it: the session on the Mac takes turns again, and neither machine
/// keeps anything of the move.
pub fn TestContinueOnRelayLost(t: &T) {
    let (w, vps) = OwnerMac::far_with_vps(t, millis(20));
    let clone = demo_on(&w, &vps);
    let id = session_here(&w, "say 1");
    // Big enough to be on its way a while: data that does not compress.
    let mut big = vec![0; 48 << 20];
    getrandom::fill(&mut big).or_fatal(t, "random data");
    write(t, &join(&[&w.worktree(&id), "big.bin"]), big);

    let mut stopped = false;
    let (stages, moved) = move_session(&w, &id, &vps.id, |p| {
        if p.stage == "sending" && p.sent > 0 && p.sent < p.total && !stopped {
            stopped = true;
            w.relay().stop();
        }
    });
    if !stopped || moved.is_ok() {
        fatal!(t, "the move went on without the relay: {stages:?} {moved:?}");
    }
    w.start_relay();
    eventually(t, secs(90), "the session on the Mac takes turns again", || {
        let msg = lv1::SendMessageRequest { session_id: id.clone(), text: "say 2".into(), ..Default::default() };
        w.app().send_message(msg).is_ok()
    });
    if !w.app_idle(MINUTE, &id, 2).continued_to_session_id.is_empty() {
        fatal!(t, "the session on the Mac still says it went on elsewhere");
    }
    let on_vps = lv1::ListSessionsRequest { machine_id: vps.id.clone(), ..Default::default() };
    let left = w.app().list_sessions(on_vps).or_fatal(t, "vps-1's sessions").sessions;
    if !left.is_empty() {
        error!(t, "sessions on vps-1: {left:?}");
    }
    for (repo, refs) in [(&clone, &["refs/aide/", "refs/heads/aide/"][..]), (&w.repo, &["refs/aide/continue/"])] {
        let left = git(t, repo, &[&["for-each-ref"], refs].concat());
        if !left.is_empty() {
            error!(t, "refs left in {repo}: {left}");
        }
    }
    if let Some(dir) = find_dir(&join(&[&w.tmp, "vps-1"]), "worktrees")
        && std::fs::read_dir(&dir).is_ok_and(|d| d.count() > 0)
    {
        error!(t, "worktrees left on vps-1, in {dir}");
    }
}

/// The app goes away in the middle of a move (工单 #250): Cancel, or its
/// window closed. While the snapshot is on its way, both machines undo what
/// they began and the Mac's session takes turns again at once; once vps-1
/// has the session, the move is finished all the same, not left with the
/// session on both.
pub fn TestContinueOnAppLeaves(t: &T) {
    let (w, vps) = OwnerMac::far_with_vps(t, millis(20));
    let clone = demo_on(&w, &vps);
    let id = session_here(&w, "say 1");
    let big = join(&[&w.worktree(&id), "big.bin"]);
    let mut data = vec![0; 48 << 20]; // on its way a while: it does not compress
    getrandom::fill(&mut data).or_fatal(t, "random data");
    write(t, &big, data);
    let leave_when = |stage: &str, at: fn(&Progress) -> bool| {
        let req =
            lv1::ContinueSessionOnRequest { session_id: id.clone(), machine_id: vps.id.clone(), ..Default::default() };
        let stream = w.app().continue_session_on(req).or_fatal(t, "moving it");
        stream.wait(t, MINUTE, stage, |p| p.stage == stage && at(p));
    };
    let on_vps = || {
        let req = lv1::ListSessionsRequest { machine_id: vps.id.clone(), ..Default::default() };
        w.app().list_sessions(req).or_fatal(t, "vps-1's sessions").sessions
    };

    leave_when("sending", |p| p.sent > 0 && p.sent < p.total);
    eventually(t, secs(20), "the session on the Mac takes turns again", || {
        let msg = lv1::SendMessageRequest { session_id: id.clone(), text: "say 2".into(), ..Default::default() };
        w.app().send_message(msg).is_ok()
    });
    w.app_idle(MINUTE, &id, 2);
    eventually(t, secs(20), "nothing of the move left", || {
        on_vps().is_empty()
            && git(t, &clone, &["for-each-ref", "refs/aide/", "refs/heads/aide/"]).is_empty()
            && git(t, &w.repo, &["for-each-ref", "refs/aide/continue/"]).is_empty()
    });

    std::fs::remove_file(&big).or_fatal(t, "removing the big file");
    leave_when("finishing", |_| true);
    eventually(t, secs(20), "the Mac's archived, pointing to the one on vps-1", || {
        let there = on_vps();
        there.len() == 1
            && w.app_session(&id).is_some_and(|s| {
                s.status == sv1::SessionStatus::SESSION_STATUS_ARCHIVED
                    && s.continued_to_session_id == there[0].session_id
            })
    });
}
