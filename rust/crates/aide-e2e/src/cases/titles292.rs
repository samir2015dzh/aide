use aide_e2e::*;

/// Claude Code names its session itself (所有者 2026-12-18 裁定，工单 #292
/// 跟进：让 Claude Code 自己改名), as the phone sees it, with a stand-in
/// Claude Code that names its conversations as Claude Code does: a session
/// Aide titled by default takes the title Claude Code makes up from its first
/// prompt; a /rename in the conversation renames it; the owner's rename from
/// the phone goes to Claude Code too and stays; a session started with a
/// title keeps it, and Claude Code is given it instead of making one up.
pub fn TestClaudeNamesItsSession(t: &T) {
    t.unix_only("the stand-in Claude Code is started by path");
    let dir = claude_dir(t);
    let env = [format!("AIDE_CLAUDE_BIN={}", fake(t, "fakeclaude")), format!("FAKE_CLAUDE_DIR={dir}")];
    let w = OwnerMac::with_agents(t, &env, &["claude"]);
    let (phone, st) = Phone::pixel(&w);

    let session = |id: &str| {
        let list = phone.app.list_sessions(Default::default()).unwrap_or_default().sessions;
        list.into_iter().find(|s| s.session_id == id).unwrap_or_default()
    };
    let start = |key: &str, title: &str, prompt: &str| {
        let session = sv1::StartSessionRequest {
            idempotency_key: key.into(),
            project_id: "demo".into(),
            agent: "claude".into(),
            title: title.into(),
            prompt: prompt.into(),
            ..Default::default()
        };
        let req = lv1::StartSessionRequest {
            machine_id: st.local_machine_id.clone(),
            session: session.into(),
            ..Default::default()
        };
        let mut id = String::new();
        eventually(t, MINUTE, "a Claude Code session started from the phone", || {
            id = phone.app.start_session(req.clone()).map(|r| r.session.session_id.clone()).unwrap_or_default();
            !id.is_empty()
        });
        id
    };
    let turns = |id: &str, n: u32| {
        eventually(t, secs(120), "the turn done", || {
            let s = session(id);
            s.status == sv1::SessionStatus::SESSION_STATUS_IDLE && s.progress.turn_count == n
        });
    };
    let titled = |id: &str, want: &str| {
        eventually(t, secs(30), &format!("titled {want}"), || session(id).title == want);
    };
    let send = |id: &str, text: &str| {
        let msg = lv1::SendMessageRequest { session_id: id.into(), text: text.into(), ..Default::default() };
        phone.app.send_message(msg).or_fatal(t, text);
    };
    // Whether the stand-in Claude Code holds a conversation named title.
    let claude_has = |title: &str| {
        let files = std::fs::read_dir(&dir).or_fatal(t, &dir).flatten();
        files
            .filter(|f| f.file_name().to_string_lossy().starts_with("title-"))
            .any(|f| std::fs::read_to_string(f.path()).is_ok_and(|x| x == title))
    };

    let id = start("by-default", "", "把登录页的按钮颜色改成蓝色，并补上测试");
    turns(&id, 1);
    titled(&id, "标题：把登录页的按钮颜色改");

    send(&id, "/rename 修登录页按钮");
    turns(&id, 2);
    titled(&id, "修登录页按钮");

    let owners = "所有者起的名";
    let rename = lv1::RenameSessionRequest { session_id: id.clone(), title: owners.into(), ..Default::default() };
    phone.app.rename_session(rename).or_fatal(t, "rename");
    titled(&id, owners);
    eventually(t, secs(30), "Claude Code renamed too", || claude_has(owners));
    send(&id, "say again");
    turns(&id, 3);
    let s = session(&id);
    if s.title != owners {
        fatal!(t, "the owner's name after a turn: {:?}", s.title);
    }

    let given = "我起的名";
    let id = start("named", given, "把设置页的开关文案统一一下");
    turns(&id, 1);
    let s = session(&id);
    if s.title != given {
        fatal!(t, "a given title: {:?}", s.title);
    }
    if !claude_has(given) {
        fatal!(t, "Claude Code was not given the session's title");
    }
    let requests = read(t, &join(&[&dir, "requests"]));
    let asked = requests.matches("generate_session_title").count();
    if asked != 1 {
        fatal!(t, "asked Claude Code for a title {asked} times:\n{requests}");
    }
}
