use std::path::Path;
use std::process::Command;

use aide_e2e::*;
use sv1::SessionStatus;

/// A session never ends by itself. A turn can be interrupted and the session
/// goes on in the same conversation; archiving makes it read-only and frees
/// its worktree, keeping its work; unarchiving brings both back.
pub fn TestSessionLifecycle(t: &T) {
    let w = OwnerMac::fake(t);
    let cli = |args: &[&str]| w.cli(MINUTE, args);
    let (s, r) = w.start_session(MINUTE, &["--wait", "--prompt", "write one.txt first\nsay one"]);
    if r.code != 0 {
        fatal!(t, "start: {r:?}");
    }
    let (id, resumed) = (s.session_id.as_str(), format!("resumed: {}", s.agent_session_id));
    let status = || {
        let doc = json_doc(t, &cli(&["session", "get", id, "-o", "json"]));
        doc["session"]["status"].as_str().unwrap_or_default().to_string()
    };
    let is = |want: &str, what: &str| eventually(t, secs(30), what, || status() == want);
    // Has a turn run that lasts.
    let send_long = || {
        cli(&["session", "send", id, "--message", "sleep 60s"]).must(t, "send", 0, &[]);
        is("running", "turn running");
    };
    let send = |text: &str, what: &str, says: &[&str]| {
        cli(&["session", "send", id, "--wait", "--message", text]).must(t, what, 0, says);
    };

    // Interrupt: a waiting caller learns who stopped the turn; the session is
    // idle and the next message goes on in the same agent conversation.
    let args = ["session", "send", id, "--wait", "--message", "sleep 60s\nsay late"];
    let waiter = start(t, "waiter", &w.cli_env, &w.program("aide"), &args);
    is("running", "turn running");
    cli(&["session", "interrupt", id]).must(t, "interrupt", 0, &[]);
    let code = waiter.wait(t, secs(30));
    if code != 5 || !waiter.output().contains("interrupted by") {
        fatal!(t, "waiting caller of the interrupted turn: exit {code}\n{}", waiter.output());
    }
    let st = status();
    if st != "idle" {
        fatal!(t, "after interrupt: {st}");
    }
    send("resumed", "after interrupt, same conversation", &[&resumed]);

    // The owner can interrupt too.
    send_long();
    let req = lv1::InterruptSessionRequest { session_id: id.into(), ..Default::default() };
    w.app().interrupt_session(req).or_fatal(t, "the owner's interrupt");
    is("idle", "idle after the owner's interrupt");

    // Archiving waits for no turn: one in progress must be interrupted first.
    send_long();
    cli(&["session", "archive", id]).must_err(t, "archive during a turn", 2, &["interrupt"]);
    cli(&["session", "interrupt", id]);
    is("idle", "idle");

    // The agent's temporary files go in the session's own directory.
    let worktree = w.worktree(id);
    let machine = Path::new(&worktree).ancestors().nth(2).unwrap().display().to_string();
    let tmp = join(&[&machine, "sessions", id, "tmp"]);
    send(&format!("write {tmp}/scratch.txt x"), "send", &[]);
    if !exists(&join(&[&tmp, "scratch.txt"])) {
        t.fatal("the agent's temporary file is not in the session's directory");
    }

    // Archive: read-only, out of the default list, worktree and temporary
    // files gone, work kept.
    cli(&["session", "archive", id]).must(t, "archive", 0, &[]);
    let st = status();
    if st != "archived" || exists(&worktree) || exists(&tmp) {
        fatal!(
            t,
            "after archive: {st}, worktree there: {}, temporary files there: {}",
            exists(&worktree),
            exists(&tmp)
        );
    }
    let shown = Command::new("git").args(["-C", &w.repo, "show", &format!("aide/{id}:one.txt")]).output();
    let shown = shown.or_fatal(t, "git show");
    if !shown.status.success() || shown.stdout != b"first\n" {
        fatal!(t, "the session branch keeps its work: {shown:?}");
    }
    cli(&["session", "diff", id]).must(t, "diff of an archived session", 0, &["+first"]);
    let r = cli(&["session", "send", id, "--message", "say hi"]);
    r.must_err(t, "send to an archived session", 2, &["session unarchive"]);
    let r = cli(&["session", "list"]);
    if r.stdout.contains(id) {
        fatal!(t, "archived session in the default list: {r:?}");
    }
    let r = cli(&["session", "list", "--archived"]);
    if !r.stdout.contains(id) {
        fatal!(t, "archived session not in --archived: {r:?}");
    }

    // Unarchive: the worktree is back with the earlier turns' work, and the
    // agent goes on in the same conversation.
    cli(&["session", "unarchive", id]).must(t, "unarchive", 0, &[]);
    let st = status();
    // Git for Windows checks text out with CRLF (core.autocrlf).
    let one = read(t, &join(&[&worktree, "one.txt"])).replace('\r', "");
    if st != "idle" || one != "first\n" {
        fatal!(t, "after unarchive: {st}, one.txt {one:?}");
    }
    send("write two.txt second\nresumed", "after unarchive, same conversation", &[&resumed]);
    let d = cli(&["session", "diff", id]);
    if !d.stdout.contains("+first") || !d.stdout.contains("+second") {
        fatal!(t, "diff after unarchive: {d:?}");
    }
    if !Path::new(&tmp).is_dir() {
        t.fatal("no temporary directory after unarchive");
    }

    // The old verbs are gone.
    for args in [&["session", "cancel", id][..], &["status"]] {
        cli(args).must(t, args[0], 2, &[]);
    }

    // Revoking the agent stops its running turns; the sessions stay for the
    // owner.
    send_long();
    let clients = w.app().list_clients(Default::default()).or_fatal(t, "clients").clients;
    let [bot] = &clients[..] else { fatal!(t, "clients: {clients:?}") };
    let req = lv1::RevokeClientRequest { grant_id: bot.grant_id.clone(), ..Default::default() };
    w.app().revoke_client(req).or_fatal(t, "revoke");
    eventually(t, secs(30), "turn stopped by the revocation", || {
        let all = w.app().list_sessions(Default::default()).unwrap_or_default().sessions;
        all.len() == 1 && all[0].status == SessionStatus::SESSION_STATUS_IDLE
    });
}

/// Archiving a session whose worktree holds changes no turn's snapshot has
/// keeps the worktree, and the app sees the session say so, in what archiving
/// returns and in its list; unarchiving goes on in it, changes and all.
pub fn TestArchiveKeepsUnsavedWorktree(t: &T) {
    let w = OwnerMac::fake(t);
    let (s, r) = w.start_session(MINUTE, &["--wait", "--prompt", "write one.txt first\nsay one"]);
    if r.code != 0 {
        fatal!(t, "start: {r:?}");
    }
    let id = s.session_id.as_str();
    let by_hand = join(&[&w.worktree(id), "by-hand.txt"]);
    write(t, &by_hand, "mine\n");
    let req = lv1::ArchiveSessionRequest { session_id: id.into(), ..Default::default() };
    let s = w.app().archive_session(req).or_fatal(t, "archive").session;
    if s.status != SessionStatus::SESSION_STATUS_ARCHIVED || !s.workspace_kept {
        fatal!(t, "archive: {s:?}");
    }
    let kept = read(t, &by_hand);
    if kept != "mine\n" {
        fatal!(t, "the kept change after archive: {kept:?}");
    }
    eventually(t, secs(30), "the app's list says the worktree is kept", || {
        let req = lv1::ListSessionsRequest { view: sv1::SessionView::SESSION_VIEW_BASIC.into(), ..Default::default() };
        let all = w.app().list_sessions(req).unwrap_or_default().sessions;
        all.len() == 1 && all[0].workspace_kept
    });

    let req = lv1::UnarchiveSessionRequest { session_id: id.into(), ..Default::default() };
    let s = w.app().unarchive_session(req).or_fatal(t, "unarchive").session;
    if s.status != SessionStatus::SESSION_STATUS_IDLE || s.workspace_kept {
        fatal!(t, "unarchive: {s:?}");
    }
    let r = w.cli(MINUTE, &["session", "send", id, "--wait", "--message", "write two.txt second\nsay two"]);
    r.must(t, "send after unarchive", 0, &[]);
    let d = w.cli(MINUTE, &["session", "diff", id]);
    if !d.stdout.contains("+mine") || !d.stdout.contains("+second") {
        fatal!(t, "the kept change is not in the next turn's snapshot: {d:?}");
    }
}
