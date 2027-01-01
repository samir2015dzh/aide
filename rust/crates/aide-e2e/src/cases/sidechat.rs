use aide_e2e::*;

/// A side chat beside a session of Claude Code's and of Codex's: on a copy of
/// its conversation, whose agent can write nothing where the session works,
/// also while the session is in the middle of a turn; the session's state and
/// events stay as they were, no list has the side chat, asking anew takes the
/// earlier one's place, and it is deleted with its session. An agent that can't
/// be held to changing nothing has none, and its machine says so.
pub fn TestSideChat(t: &T) {
    t.unix_only("its fake codex is a shell script");
    let codex = codex_with_threads(t, "0.178.0").0;
    let env = [
        format!("AIDE_CLAUDE_BIN={}", fake(t, "fakeclaude")),
        format!("FAKE_CLAUDE_DIR={}", claude_dir(t)),
        format!("AIDE_CODEX_BIN={codex}"),
        format!("AIDE_DEEPSEEK_BIN={}", fake(t, "fakeacp")),
        format!("FAKE_ACP_STATE={}", t.temp_dir()),
    ];
    let w = OwnerMac::with_agents(t, &env, &["claude", "codex", "deepseek"]);
    let app = w.app();
    let machine = app.status(t).local_machine_id;
    for (agent, has) in [("claude", true), ("codex", true), ("deepseek", false)] {
        if w.agent(agent).capabilities.side_chat != has {
            fatal!(t, "{agent} is said to have side chats: {}", !has);
        }
    }

    let ask = |id: &str, text: &str| {
        let req = sv1::StartSideChatRequest { session_id: id.into(), text: text.into(), ..Default::default() };
        app.start_side_chat(req).map(|r| r.session.into_option().unwrap_or_default())
    };
    // The side chat beside id, once its n turns are over, and its last words.
    let answered = |id: &str, n: u32| {
        let mut s = sv1::Session::default();
        eventually(t, MINUTE, "the side chat's answer", || {
            let req = sv1::GetSideChatRequest { session_id: id.into(), ..Default::default() };
            s = app.get_side_chat(req).unwrap_or_default().session.into_option().unwrap_or_default();
            s.status == sv1::SessionStatus::SESSION_STATUS_IDLE && s.progress.turn_count == n
        });
        let said = talk(&app.session_events(&s.session_id));
        let last = said.rsplit_once("agent: ").map(|(_, l)| l.to_string()).unwrap_or_default();
        (s, last)
    };
    let gone = |id: &str| app.list_session_events(events_of(id)).is_err();

    for agent in ["claude", "codex"] {
        let main = w.app_start(&machine, in_project("demo", agent, "the-word-is-heron write-file a.txt"));
        w.app_idle(MINUTE, &main, 1);
        // Claude Code goes on with a turn that stays open; Codex waits.
        let busy = agent == "claude";
        if busy {
            app.send(&main, "hold-on").or_fatal(t, "a turn that stays open");
            app.wait_session(t, &main, "its turn running", |s| s.status == sv1::SessionStatus::SESSION_STATUS_RUNNING);
        }
        let dir = w.worktree(&main);
        let files = || {
            let all = std::fs::read_dir(&dir).or_fatal(t, "its worktree").flatten().filter(|f| f.path().is_file());
            let mut all: Vec<_> = all.map(|f| (f.file_name(), std::fs::read(f.path()).unwrap_or_default())).collect();
            all.sort();
            all
        };
        let was = (app.session(&main), app.session_events(&main), files());

        let side = ask(&main, "what-was-said").or_fatal(t, "a side chat");
        let (s, last) = answered(&main, 1);
        if s.session_id != side.session_id || s.side_chat_of != main || !last.contains("the-word-is-heron") {
            fatal!(t, "{agent}: {s:?} answered {last:?}");
        }
        app.send(&side.session_id, "write-file b.txt").or_fatal(t, "another question");
        let (_, last) = answered(&main, 2);
        if agent == "claude" && last != "may not write b.txt" {
            fatal!(t, "Claude Code was let write: {last:?}");
        }
        if (app.session(&main), app.session_events(&main), files()) != was {
            fatal!(t, "{agent}: the session, its events or its files changed:\n{:?}\n{was:?}", app.session(&main));
        }

        // In no list: the app's, nor the CLI's, which can't read it either.
        let listed = app.list_sessions(Default::default()).or_fatal(t, "the sessions").sessions;
        let cli = w.cli_ok(secs(30), &["session", "list"]).stdout;
        if listed.iter().any(|s| s.session_id == side.session_id) || cli.contains(&side.session_id) {
            fatal!(t, "{agent}: a list has the side chat:\n{cli}");
        }
        if w.cli(secs(30), &["session", "get", &side.session_id]).code == 0 {
            fatal!(t, "{agent}: the CLI reads the side chat");
        }

        // Asked anew, the earlier one is gone.
        let second = ask(&main, "hello").or_fatal(t, "a new side chat").session_id;
        answered(&main, 1);
        eventually(t, secs(20), "the earlier one gone", || gone(&side.session_id));

        if busy {
            // The turn beside it goes on to its own end.
            app.send(&main, "done now").or_fatal(t, "the turn's last message");
            w.app_idle(MINUTE, &main, 2);
        }
        let req = lv1::DeleteSessionRequest { session_id: main.clone(), ..Default::default() };
        app.delete_session(req).or_fatal(t, "delete the session");
        if !gone(&second) {
            fatal!(t, "{agent}: the side chat outlives its session");
        }
    }

    let dsh = w.app_start(&machine, in_project("demo", "deepseek", "say hi"));
    w.app_idle(MINUTE, &dsh, 1);
    refused(t, "a side chat of DSH", ask(&dsh, "why?"), ErrorCode::FailedPrecondition, "can't be held");
}

fn events_of(id: &str) -> lv1::ListSessionEventsRequest {
    lv1::ListSessionEventsRequest { session_id: id.into(), limit: 1, ..Default::default() }
}
