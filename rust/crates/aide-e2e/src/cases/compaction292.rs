use aide_e2e::dsh::write_dsh_session;
use aide_e2e::phone::app_json;
use aide_e2e::*;
use sv1::{EventView::EVENT_VIEW_BASIC, SessionEvent, SessionStatus};

/// When an agent compacts its context mid-turn (工单 #292 条目 4), the
/// session's conversation says so where it happened, as the phone streams it:
/// Claude Code (its compact_boundary line), Codex (its contextCompaction item
/// and the older thread/compacted beside it: told once) and DeepSeek Harness,
/// which says nothing of it over ACP and writes it in its session's log,
/// where Aide finds it once the context it reports drops. A DSH session of
/// the owner's own, read from its log, says its compaction the same way. What
/// the phone read is recorded for the app's CompactionUiTest
/// (AIDE_ANDROID_COMPACTION_RECORD names the file;
/// apps/android/app/src/test/resources/compaction292-recorded.json holds one).
pub fn TestCompactionNotice(t: &T) {
    t.unix_only("its fake codex is a shell script");
    let dsh_home = t.temp_dir();
    let machine = [
        format!("AIDE_CLAUDE_BIN={}", fake(t, "fakeclaude")),
        format!("FAKE_CLAUDE_DIR={}", claude_dir(t)),
        format!("AIDE_CODEX_BIN={}", codex(t, "0.178.0", |_| "FAKE_CODEX_COMMANDS=1".into()).0),
        format!("AIDE_DEEPSEEK_BIN={}", fake(t, "fakeacp")),
        format!("FAKE_ACP_STATE={}", t.temp_dir()),
        format!("DSH_HOME={dsh_home}"),
    ];
    let w = OwnerMac::with_agents(t, &machine, &["claude", "codex", "deepseek"]);
    let (phone, st) = Phone::pixel(&w);

    // A session started from the phone, done with its first turn; its events
    // as its page streams them, with so many compactions told, between the
    // prompt and the reply.
    let run = |agent: &str, title: &str, prompt: &str, compactions: usize| {
        let session = sv1::StartSessionRequest {
            idempotency_key: title.into(),
            project_id: "demo".into(),
            agent: agent.into(),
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
        eventually(t, MINUTE, &format!("a {agent} session started from the phone"), || {
            id = phone.app.start_session(req.clone()).map(|r| r.session.session_id.clone()).unwrap_or_default();
            !id.is_empty()
        });
        let mut s = None;
        eventually(t, secs(120), &format!("{agent}'s turn done"), || {
            let list = phone.app.list_sessions(Default::default()).unwrap_or_default().sessions;
            s = list.into_iter().find(|s| s.session_id == id);
            s.as_ref().is_some_and(|s| s.status == SessionStatus::SESSION_STATUS_IDLE && s.progress.turn_count == 1)
        });
        let req =
            lv1::StreamSessionEventsRequest { session_id: id, view: EVENT_VIEW_BASIC.into(), ..Default::default() };
        let events = phone.app.stream_session_events(req).or_fatal(t, "its events").all(t, MINUTE);
        let kinds = events.iter().filter_map(|e| match &e.kind {
            Some(EventKind::Status(s)) if s.reason == "compacted" => {
                if s.status != SessionStatus::SESSION_STATUS_UNSPECIFIED || e.seq == 0 {
                    fatal!(t, "{title}: a compaction changes no status, and is kept: {e:?}");
                }
                Some("compacted")
            }
            Some(EventKind::UserMessage(_)) => Some("user"),
            Some(EventKind::AgentMessage(_)) => Some("agent"),
            _ => None,
        });
        let kinds: Vec<_> = kinds.collect();
        let told = kinds.iter().filter(|k| **k == "compacted").count();
        let between = kinds.first() == Some(&"user") && kinds.last() == Some(&"agent");
        if told != compactions || told > 0 && !between {
            fatal!(t, "{title}: want {compactions} compactions between the prompt and the reply: {kinds:?}");
        }
        (s.unwrap(), events)
    };

    let prompt = "请把这个工单拆成几步做完，做完前先把上下文压一下\ncompact-now";
    let (claude, claude_events) = run("claude", "压缩 · Claude Code", prompt, 1);
    let (_, codex_events) = run("codex", "压缩 · Codex", prompt, 1);
    let long = "context-size 131072\nsay 先看一遍\ncompact\nsay 压缩后接着做完了";
    let (dsh, dsh_events) = run("deepseek", "压缩 · DSH", long, 1);
    // A turn that does not compact says nothing of it.
    run("claude", "不压缩", "hello", 0);

    // The owner's own DSH session, read from its log on this machine.
    write_dsh_session(t, &dsh_home, "desktop-c1", now_millis(), &own_session(now_millis()));
    let req = lv1::ReadDSHSessionRequest {
        machine_id: st.local_machine_id.clone(),
        session_id: "desktop-c1".into(),
        view: EVENT_VIEW_BASIC.into(),
        ..Default::default()
    };
    let native = phone.app.read_dsh_session(req).or_fatal(t, "read the DSH session");

    // As the app reads them (api/Models.kt: SessionEvent.status,
    // StatusChanged.reason).
    let of = |text: String| serde_json::from_str::<Value>(&text).unwrap();
    let all = |events: &[SessionEvent]| Value::from_iter(events.iter().map(|e| of(app_json(e))));
    let doc = json!({
        "claude": of(app_json(&claude)),
        "claudeEvents": all(&claude_events),
        "codexEvents": all(&codex_events),
        "dsh": of(app_json(&dsh)),
        "dshEvents": all(&dsh_events),
        "dshNative": of(app_json(&native.session.into_option())),
        "nativeEvents": all(&native.events),
    });
    for key in ["claudeEvents", "codexEvents", "dshEvents", "nativeEvents"] {
        let told = |e: &Value| e["status"] == json!({"reason": "compacted"});
        if !doc[key].as_array().unwrap().iter().any(told) {
            fatal!(t, "the app reads no compaction in {key}: {}", doc[key]);
        }
    }
    if let Some(out) = env("AIDE_ANDROID_COMPACTION_RECORD") {
        // No test machine's folder in the app's fixture.
        let text = serde_json::to_string_pretty(&doc).unwrap();
        let text = text.replace(&w.repo, "/work/demo").replace(&join(&[&dsh_home, "work", "app"]), "/work/demo");
        write(t, &out, text + "\n");
    }
}

/// A turn of DSH's own, a prompt, a tool call and its result, a reply, and a
/// compaction after it.
fn own_session(at: i64) -> Vec<Value> {
    let said = |role: &str, kind: &str, text: &str| {
        json!({"id": "m", "role": role, "content": [{"type": "text", "text": text}], "source": {"kind": kind},
            "toolCallId": "c"})
    };
    let events = [
        ("turn/start", json!({"turn": 1})),
        ("user/message", said("user", "user", "整理一下这个仓库的文档")),
        (
            "tool/call",
            json!({"turn": 1, "step": 0, "callId": "c", "name": "bash", "arguments": "{\"command\":\"ls\"}"}),
        ),
        ("tool/result", json!({"turn": 1, "step": 0, "message": said("tool", "tool", "README.md")})),
        (
            "assistant/message",
            json!({"turn": 1, "step": 1, "message": said("assistant", "model", "整理好了。"), "stream": []}),
        ),
        ("turn/end", json!({"turn": 1, "reason": {"kind": "completed"}})),
        ("compaction/start", json!({"compactionId": "k", "turn": 1})),
        ("compaction/end", json!({"compactionId": "k", "turn": 1})),
    ];
    let numbered = events.into_iter().enumerate().map(|(i, (kind, data))| {
        let mut e = json!({"type": kind, "seq": i, "time": at + i as i64 * 1000, "data": data});
        if kind.ends_with("/message") || kind == "tool/result" {
            e["surfaceOp"] = "append".into();
        }
        e
    });
    numbered.collect()
}
