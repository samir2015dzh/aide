use aide_e2e::*;

/// A Claude session an agent starts through Aide is listed in the Claude
/// desktop app's own index of Claude Code sessions (WO #8), in the account
/// the app uses, pointing at the session's transcript and directory, and
/// named for its project and who started it. The app's own records are left
/// as they are.
pub fn TestClaudeSessionListedInDesktopApp(t: &T) {
    t.unix_only("the stand-in Claude Code is a shell script");
    let home = t.temp_dir();
    let account = join(&[&home, "Library", "Application Support", "Claude", "claude-code-sessions", "acct-1", "org-1"]);
    let own = join(&[&account, "local_aaaaaaaa-0000-4000-8000-000000000000.json"]);
    let own_record = r#"{"sessionId":"local_aaaaaaaa-0000-4000-8000-000000000000","cliSessionId":"11111111-0000-4000-8000-000000000000","title":"mine"}"#;
    write(t, &own, own_record);
    // Claude Code as it starts a new session: it names the session it was
    // given and answers each message.
    let claude = join(&[&t.temp_dir(), "claude"]);
    let script = r#"#!/bin/sh
case "$1" in
--version) echo "2.1.312 (Claude Code)"; exit 0;;
auth) echo '{"loggedIn": true}'; exit 0;;
esac
id=
while [ $# -gt 0 ]; do case "$1" in --session-id|--resume) id=$2;; esac; shift; done
read init
echo '{"type":"system","subtype":"init","session_id":"'$id'","model":"claude-haiku-5-5"}'
while read prompt; do
	echo '{"type":"user","message":{"role":"user","content":"x"},"isReplay":true}'
	echo '{"type":"assistant","message":{"content":[{"type":"text","text":"done"}]}}'
	echo '{"type":"result","subtype":"success","result":"done"}'
done
"#;
    write_script(t, &claude, script);
    let w = OwnerMac::new(t, &[format!("AIDE_CLAUDE_BIN={claude}"), format!("HOME={home}")]);

    let s = w.run_session(secs(120), &["--agent", "claude", "--prompt", "hello"]);
    let id = &s.agent_session_id;
    if id.is_empty() {
        fatal!(t, "no session of Claude Code's: {s:?}");
    }
    let record = join(&[&account, &format!("local_{id}.json")]);
    if !exists(&record) {
        fatal!(t, "not listed\n{}", w.owner().output());
    }
    let rec: Value = serde_json::from_str(&read(t, &record)).or_fatal(t, "its record");
    let cwd = aide_base::paths::real(w.worktree(&s.session_id)).or_fatal(t, "the session's worktree");
    let want = json!({"sessionId": format!("local_{id}"), "cliSessionId": id, "cwd": cwd, "originCwd": cwd,
        "title": "demo · bot via Aide · hello", "titleSource": "user", "isArchived": false,
        "permissionMode": "default"});
    for (k, want) in want.as_object().unwrap() {
        if rec[k] != *want {
            error!(t, "{k}: got {}, want {want}\n{rec}", rec[k]);
        }
    }
    if now_millis() - rec["createdAt"].as_i64().unwrap_or(0) > 5 * 60_000 {
        error!(t, "createdAt {}", rec["createdAt"]);
    }
    let now = read(t, &own);
    if now != own_record {
        fatal!(t, "the app's own record changed: {now}");
    }
    let two_files = || {
        let files: Vec<_> = std::fs::read_dir(&account).or_fatal(t, &account).flatten().map(|e| e.path()).collect();
        if files.len() != 2 {
            fatal!(t, "files in the account folder: {files:?}");
        }
    };
    two_files();
    let out = w.owner().output();
    if !out.contains(r#"msg="session listed in the Claude desktop app"#) {
        fatal!(t, "not in the machine's log:\n{out}");
    }

    // The session goes on in the same Claude session: listed once.
    let s2 = w.turn(&s.session_id, "again");
    if s2.agent_session_id != *id {
        fatal!(t, "the next turn: {s2:?}");
    }
    two_files();
}
