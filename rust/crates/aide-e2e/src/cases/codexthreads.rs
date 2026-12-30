use aide_e2e::*;

/// The Codex apps list a session's thread by the session's title, not by its
/// worktree's directory (s_…), and only while the session is in use. The
/// title follows a rename, also while the agent runs; archiving the session
/// archives the thread, and unarchiving brings it back. A thread the user
/// archived in the Codex app still resumes, with its conversation, when the
/// session gets a message. A thread the user has open in the Codex app cannot
/// be resumed (Codex 0.169 lets one process write a thread): the session goes
/// on in a copy of it, and says so.
pub fn TestCodexThreads(t: &T) {
    t.unix_only("its fake codex is a shell script");
    let (codex, threads) = codex_with_threads(t, "0.167.0");
    let w = OwnerMac::with_agents(t, &[format!("AIDE_CODEX_BIN={codex}")], &["codex"]);
    let file = |name: &str| join(&[&threads, name]);
    let text = |name: &str| std::fs::read_to_string(file(name)).unwrap_or_default();
    let calls = || text("calls");
    let name = |thread: &str| text(&format!("{thread}.name"));
    let archived = |thread: &str| exists(&file(&format!("{thread}.archived")));

    let prompt = "PR 1251 review: Feishu QR sign-in\nRead the diff and list what breaks.";
    let s = w.run_session(MINUTE, &["--agent", "codex", "--prompt", prompt]);
    let (id, thread) = (&s.session_id, &s.agent_session_id);
    if thread.is_empty() || name(thread) != "PR 1251 review: Feishu QR sign-in" || s.title != name(thread) {
        fatal!(t, "thread {thread} named {:?}, session titled {:?}", name(thread), s.title);
    }

    // Renamed while its agent runs: the thread takes the name at once.
    let rename =
        lv1::RenameSessionRequest { session_id: id.clone(), title: "Feishu QR review".into(), ..Default::default() };
    w.app().rename_session(rename).or_fatal(t, "rename");
    if name(thread) != "Feishu QR review" {
        fatal!(t, "after rename, thread named {:?}; calls:\n{}", name(thread), calls());
    }

    let session = |cmd: &str| w.cli_ok(secs(30), &["session", cmd, id]);
    session("archive");
    if !archived(thread) {
        fatal!(t, "the archived session's thread is not archived");
    }
    session("unarchive");
    if archived(thread) {
        fatal!(t, "the unarchived session's thread is still archived");
    }

    // The user archives the thread in the Codex app; the session's next
    // message resumes the same thread, still named after the session.
    write(t, &file(&format!("{thread}.archived")), "");
    let went_on = |text: &str| {
        let s = w.turn(id, text);
        if s.status != "idle" || s.last_failure.is_some() {
            fatal!(t, "{text}: {s:?}");
        }
        s
    };
    let s = went_on("And the tests?");
    if s.agent_session_id != *thread || archived(thread) || name(thread) != "Feishu QR review" {
        fatal!(t, "archived in Codex: {s:?}; archived {}, named {:?}", archived(thread), name(thread));
    }
    if !calls().contains(&format!("thread/unarchive {thread}\nthread/resume {thread}\n")) {
        fatal!(t, "not unarchived before the resume:\n{}", calls());
    }

    // The session's agent process is gone (as after ten idle minutes), and
    // the user has the thread open in the Codex app, which keeps it to
    // itself: the next message goes on in a copy of the conversation.
    let agent_gone = || {
        session("archive");
        session("unarchive");
    };
    agent_gone();
    write(t, &file(&format!("{thread}.busy")), "");
    let s = went_on("Anything else?");
    let copy = &s.agent_session_id;
    if s.result != "done: Anything else?" || copy.is_empty() || copy == thread || name(copy) != "Feishu QR review" {
        fatal!(t, "open in Codex ({thread}): {s:?}, named {:?}; calls:\n{}", name(copy), calls());
    }
    if !calls().contains(&format!("thread/fork {thread}\n")) {
        fatal!(t, "the thread was not copied:\n{}", calls());
    }
    let events = w.cli(secs(30), &["session", "events", id, "--limit", "1000", "-o", "json"]).stdout;
    if !events.contains("open in another Codex program") {
        fatal!(t, "the session does not say it went on in a copy:\n{events}");
    }
    // From then on the copy is the session's thread.
    agent_gone();
    let s = went_on("Thanks.");
    if s.agent_session_id != *copy {
        fatal!(t, "after the copy {copy}: {s:?}");
    }
}
