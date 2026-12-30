use std::collections::BTreeMap;
use std::path::Path;

use aide_e2e::*;
use sv1::RollbackFileChange as Change;

/// The commits of a session's turns still kept, by turn.
fn commits(w: &OwnerMac, id: &str) -> BTreeMap<u64, String> {
    let mut kept = BTreeMap::new();
    for e in w.events(id) {
        match e["type"].as_str().unwrap_or_default() {
            "turn_completed" => {
                kept.insert(e["turn"].as_u64().unwrap(), e["commit"].as_str().unwrap().to_string());
            }
            "rolled_back" => kept.retain(|&turn, _| turn <= e["to_turn"].as_u64().unwrap()),
            _ => {}
        }
    }
    kept
}

/// Rolls a session back with the CLI, as `--yes` or not; its JSON.
fn roll_back(w: &OwnerMac, id: &str, turn: &str, yes: bool) -> Out {
    let mut args = vec!["session", "rollback", id, "--turn", turn, "-o", "json"];
    args.extend(yes.then_some("--yes"));
    w.cli(MINUTE, &args)
}

/// Rolls a session back from the owner's app; how many turns it has then.
fn owner_rolls_back(w: &OwnerMac, req: lv1::RollbackSessionRequest) -> Result<u32, ConnectError> {
    w.app().rollback_session(req).map(|r| r.session.progress.turn_count)
}

/// A session with these prompts done, one after the other.
#[track_caller]
fn with_turns(t: &T, w: &OwnerMac, prompts: &[&str]) -> String {
    let (s, r) = w.start_session(MINUTE, &["--wait", "--prompt", prompts[0]]);
    if r.code != 0 {
        fatal!(t, "start: {r:?}");
    }
    for p in &prompts[1..] {
        w.send(MINUTE, &s.session_id, p).1.must(t, "send", 0, &[]);
    }
    s.session_id
}

/// An agent rolls its session back with the CLI as a user would, after three
/// turns, to the first: the worktree and branch are as turn 1 left them, the
/// discarded turns stay in the timeline with a rolled_back event after them,
/// and the session goes on from turn 2. It is refused without confirmation,
/// while a turn runs, and in place; the owner's app rolls back through the
/// local API.
pub fn TestSessionRollback(t: &T) {
    let w = OwnerMac::fake(t);
    let third = "write a.txt changed\nwrite c.txt three\nsay third";
    let id = &with_turns(t, &w, &["write a.txt one\nsay first", "write b.txt two\nsay second", third]);
    let turns = commits(&w, id);
    let branch = w.get(id).all["branch"].as_str().unwrap_or_default().to_string();
    let head = || git(t, &w.repo, &["rev-parse", &branch]);
    if turns.len() != 3 || head() != turns[&3] {
        fatal!(t, "after three turns: {turns:?}, branch {branch}");
    }

    // Without --yes it says what would be lost and does nothing.
    let refused_as = |r: Out, what: &str, kind: &str, message: &str| {
        let e = r.json()["error"].take();
        let hint = kind != "usage" || e["hint"].as_str().is_some_and(|h| h.contains("--yes"));
        if r.code != 2 || e["kind"] != kind || !hint || !e["message"].as_str().is_some_and(|m| m.contains(message)) {
            fatal!(t, "{what}: {r:?}");
        }
    };
    let lost = "discards every message and change after it (turns 2 to 3)";
    refused_as(roll_back(&w, id, "1", false), "rollback without --yes", "usage", lost);
    if head() != turns[&3] {
        t.fatal("rolled back without --yes");
    }

    let r = roll_back(&w, id, "1", true).must(t, "rollback", 0, &[]);
    let got = SessionJson::first(&r.stdout);
    if got.status != "idle" || got.all["turns"] != 1 || got.result != "first" {
        fatal!(t, "session after the rollback: {got:?}");
    }
    let wt = w.worktree(id);
    let file = |name: &str| join(&[&wt, name]);
    // Checked out again, with the line endings git gives files here (CRLF on
    // Windows).
    let a = read(t, &file("a.txt")).replace("\r\n", "\n");
    if a != "one\n" || exists(&file("b.txt")) || exists(&file("c.txt")) {
        fatal!(
            t,
            "after the rollback: a.txt {a:?}, b.txt {}, c.txt {}",
            exists(&file("b.txt")),
            exists(&file("c.txt"))
        );
    }
    if head() != turns[&1] {
        fatal!(t, "branch at {}, want turn 1's {}", head(), turns[&1]);
    }
    let st = git(t, &wt, &["status", "--porcelain"]);
    if !st.is_empty() {
        fatal!(t, "worktree not clean: {st}");
    }
    if git(t, &w.repo, &["rev-parse", "HEAD"]) != w.repo_head {
        t.fatal("the rollback moved the project's own HEAD");
    }
    let ev = w.cli(MINUTE, &["session", "events", id]).stdout;
    if !ev.split_once("third").is_some_and(|(_, after)| after.contains("rolled back to turn 1")) {
        fatal!(t, "timeline after the rollback:\n{ev}");
    }

    // The session goes on from turn 2, in a fresh conversation told why.
    let (s, r) = w.send(MINUTE, id, "write d.txt four\nsay fourth");
    if r.code != 0 || s.result != "fourth" {
        fatal!(t, "after the rollback: {r:?}");
    }
    let turns = commits(&w, id);
    if turns.len() != 2
        || head() != turns[&2]
        || git(t, &w.repo, &["rev-parse", &format!("{}^", turns[&2])]) != turns[&1]
    {
        fatal!(t, "turns after going on: {turns:?}");
    }
    let d = read(t, &file("d.txt"));
    if d != "four\n" {
        fatal!(t, "d.txt: {d:?}");
    }
    let r = w.cli(MINUTE, &["session", "diff", id, "--turn", "3"]);
    if r.code == 0 {
        fatal!(t, "a discarded turn's diff: {r:?}");
    }

    // Not while a turn runs.
    w.cli(MINUTE, &["session", "send", id, "--message", "sleep 60s"]).must(t, "send", 0, &[]);
    w.wait_status(id, "running");
    refused_as(roll_back(&w, id, "1", true), "rollback during a turn", "invalid_state", "interrupt it first");
    w.cli(MINUTE, &["session", "interrupt", id]);
    w.wait_status(id, "idle");

    // The owner's app names the turn by the message that began it (工单
    // #248): its event's seq, which the rollback above did not renumber as it
    // did turn 2. The discarded turn 2's prompt names nothing any more.
    let req = lv1::ListSessionEventsRequest {
        session_id: id.clone(),
        view: sv1::EventView::EVENT_VIEW_FULL.into(),
        limit: 500,
        ..Default::default()
    };
    let events = w.app().list_session_events(req).or_fatal(t, "its events").events;
    let before = |prompt: &str| {
        let is = |e: &&sv1::SessionEvent| matches!(&e.kind, Some(EventKind::UserMessage(m)) if m.text.lines().next() == Some(prompt));
        let e = events.iter().rfind(is).or_fatal(t, format_args!("no message {prompt:?}"));
        let req = lv1::RollbackSessionRequest { session_id: id.clone(), message_seq: e.seq, ..Default::default() };
        owner_rolls_back(&w, req)
    };
    let r = before("write b.txt two");
    refused(t, "rollback to a discarded turn's prompt", r, ErrorCode::FailedPrecondition, "discarded");
    let kept = before("write d.txt four").or_fatal(t, "rollback to before turn 2's prompt");
    if kept != 1 || head() != turns[&1] || exists(&file("d.txt")) {
        fatal!(t, "before turn 2's prompt: {kept} turns, branch at {}, d.txt {}", head(), exists(&file("d.txt")));
    }
    // The owner's app, through the local API: back to the base.
    let req = lv1::RollbackSessionRequest { session_id: id.clone(), ..Default::default() };
    let kept = owner_rolls_back(&w, req).or_fatal(t, "owner rollback");
    if kept != 0 || head() != w.repo_head || exists(&file("a.txt")) {
        fatal!(t, "every turn rolled back: {kept} turns, branch at {}, a.txt {}", head(), exists(&file("a.txt")));
    }

    // In place: refused, saying why, and the directory is left alone.
    let dir = git_repo(t, &[("notes.md", "mine\n")]);
    let req = lv1::AddProjectRequest {
        machine_id: w.machine_id.clone(),
        project_id: "live".into(),
        path: dir.clone(),
        workspace: iv1::Workspace::WORKSPACE_IN_PLACE.into(),
        ..Default::default()
    };
    w.app().add_project(req).or_fatal(t, "a project in place");
    let args = ["--project", "live", "--wait", "--prompt", "write todo.txt x\nsay x"];
    let (s, r) = w.start_session(MINUTE, &args);
    if r.code != 0 {
        fatal!(t, "start in place: {r:?}");
    }
    w.send(MINUTE, &s.session_id, "say y").1.must(t, "send in place", 0, &[]);
    let r = roll_back(&w, &s.session_id, "1", true);
    refused_as(r, "rollback in place", "invalid_state", "works in place");
    let todo = read(t, &join(&[&dir, "todo.txt"]));
    if todo != "x\n" {
        fatal!(t, "todo.txt in place: {todo:?}");
    }
}

/// 工单 #246, after entireio/cli 0.13.7's checkpoint reads: rolling back with
/// the CLI to a turn whose snapshot is not in the repository says so; to one
/// whose snapshot is there but whose files cannot be read says that instead
/// (never "not found" for a snapshot that exists), and neither changes the
/// session.
pub fn TestSessionRollbackSnapshotErrors(t: &T) {
    let w = OwnerMac::fake(t);
    let prompts =
        ["write a.txt one-246\nsay first", "write b.txt two-246\nsay second", "write a.txt three-246\nsay third"];
    let id = &with_turns(t, &w, &prompts);
    let turns = commits(&w, id);
    if turns.len() != 3 {
        fatal!(t, "turn commits: {turns:?}");
    }
    let branch = w.get(id).all["branch"].as_str().unwrap_or_default().to_string();
    let objects = Path::new(&w.repo).join(git(t, &w.repo, &["rev-parse", "--git-path", "objects"]));
    let drop_object = |oid: &str| {
        std::fs::remove_file(objects.join(&oid[..2]).join(&oid[2..])).or_fatal(t, format_args!("remove {oid}"));
    };
    let fails = |turn: &str, want: &str| {
        let r = roll_back(&w, id, turn, true);
        let e = r.json()["error"].take();
        let message = e["message"].as_str().unwrap_or_default();
        if r.code == 0 || !message.contains(want) {
            fatal!(t, "rollback to turn {turn}: {r:?}");
        }
        t.log(format_args!("rollback to turn {turn}: {message}"));
        let got = w.get(id);
        if got.status != "idle" || git(t, &w.repo, &["rev-parse", &branch]) != turns[&3] {
            fatal!(t, "changed by a failed rollback: {got:?}");
        }
        let st = git(t, &w.worktree(id), &["status", "--porcelain"]);
        if !st.is_empty() {
            fatal!(t, "worktree changed by a failed rollback: {st}");
        }
    };
    drop_object(&turns[&2]);
    fails("2", "is not in the project's repository any more");
    drop_object(&git(t, &w.repo, &["rev-parse", &format!("{}:a.txt", turns[&1])]));
    fails("1", "is in the project's repository, but its files could not be read there");
}

/// 工单 #310: aided dies in the middle of a turn, whose files no snapshot
/// holds. The owner's app asks what a rollback would do, a file changes, and
/// the rollback on that preview is refused; on a new one it does what the
/// preview said, the crashed turn's new files kept. Then an app without
/// previews (no token) keeps them too, and only the owner's word, on a
/// preview, deletes them.
pub fn TestSessionRollbackPreview(t: &T) {
    let w = OwnerMac::fake(t);
    let id = &with_turns(
        t,
        &w,
        &["write a.txt one\nsay first", "write b.txt two\nsay second", "write a.txt three\nsay third"],
    );
    let wt = w.worktree(id);
    let (a, left) = (join(&[&wt, "a.txt"]), join(&[&wt, "半成品", "c.txt"]));
    let last = "write a.txt half\nwrite 半成品/c.txt four\nsleep 60s";
    w.cli(MINUTE, &["session", "send", id, "--message", last]).must(t, "send", 0, &[]);
    eventually(t, secs(30), "the turn's file", || std::fs::read(&left).is_ok_and(|b| b == b"four\n"));
    w.restart_owner(true);
    eventually(t, secs(30), "the session crashed", || w.get(id).status == "crashed");

    let preview = |turn: u32| {
        let req = sv1::PreviewRollbackRequest { session_id: id.clone(), turn, ..Default::default() };
        w.app().preview_session_rollback(req).or_fatal(t, "preview")
    };
    let to = |turn: u32, preview_token: String, delete_new_files: bool| {
        let req = lv1::RollbackSessionRequest {
            session_id: id.clone(),
            turn,
            preview_token,
            delete_new_files,
            ..Default::default()
        };
        owner_rolls_back(&w, req)
    };
    let is = |files: &[sv1::RollbackFile], want: &[(&str, Change)]| {
        files.len() == want.len()
            && files.iter().zip(want).all(|(f, (path, change))| f.path == *path && f.change == *change)
    };
    let (reverted, deleted) = (Change::ROLLBACK_FILE_CHANGE_REVERTED, Change::ROLLBACK_FILE_CHANGE_DELETED);
    let status = |args: &[&str]| {
        git(t, &wt, &concat(args, &["status", "--porcelain", "-uall"]).iter().map(String::as_str).collect::<Vec<_>>())
    };

    let p = preview(1);
    if !is(&p.changed, &[("a.txt", reverted), ("b.txt", deleted)])
        || p.uncommitted_count != 1
        || !p.changed[0].uncommitted
        || p.removed_count != 0
        || !is(&p.new_files, &[("半成品/c.txt", deleted)])
    {
        fatal!(t, "back to turn 1: {p:?}");
    }
    // The file changes after the preview: refused, nothing touched.
    write(t, &left, "FOUR\n");
    refused(t, "on a stale preview", to(1, p.token, true), ErrorCode::FailedPrecondition, "changed since the preview");
    let now = read(t, &a);
    if now != "half\n" {
        fatal!(t, "a.txt after the refused rollback: {now:?}");
    }

    // On a new one, to turn 2: as it said.
    let p = preview(2);
    if !is(&p.changed, &[("a.txt", reverted)]) {
        fatal!(t, "back to turn 2: {p:?}");
    }
    let kept = to(2, p.token, false).or_fatal(t, "rollback");
    let (st, now) = (status(&["-c", "core.quotepath=false"]), read(t, &a));
    if kept != 2 || st != "?? 半成品/c.txt" || now.trim() != "one" {
        fatal!(t, "after the rollback: {kept} turns, a.txt {now:?}, {st}");
    }

    // The CLI, as an app without previews: kept.
    roll_back(&w, id, "1", true).must(t, "rollback", 0, &[]);
    let now = read(t, &left);
    if now != "FOUR\n" {
        fatal!(t, "the crashed turn's file: {now:?}");
    }

    // The owner says so: deleted.
    let kept = to(0, preview(0).token, true).or_fatal(t, "rollback with the new files");
    let st = status(&[]);
    if kept != 0 || !st.is_empty() || exists(&join(&[&wt, "半成品"])) {
        fatal!(t, "after the last rollback: {kept} turns, {st:?}");
    }
}
