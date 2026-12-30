use std::path::Path;
use std::time::{Duration, SystemTime};

use aide_agy::agyapp::agyfixture::{Turn, conversation};
use aide_agy::agytools::MAX_INLINE_BYTES;
use aide_e2e::*;
use sv1::SessionStatus::SESSION_STATUS_IDLE as IDLE;

/// #206, #208, #209, #210, #211, #212, #213, #214, #216, and #217 end to end
/// across real aide-relay, aided, aide, and fakeacp binaries.
pub fn TestBatch205_219_AntigravitySessionLifecycle(t: &T) {
    let usage = r"### Session Usage\n- **Session total:** 1,200 tokens\n\n### Quota Limits\n- **Gemini Models**\n  - **Weekly Limit Remaining:** 88% remaining (resets Oct 09, 2026, 08:00 UTC)\n- **Claude and GPT models**\n  - **Weekly Limit Remaining:** 95% remaining";
    let more = [
        "FAKE_ACP_AGENT_VERSION=1.5.2",
        &format!("FAKE_ACP_USAGE={usage}"),
        "FAKE_ACP_OPTIONS=1",
        "FAKE_ACP_FORK=1",
        "FAKE_ACP_MODELS=gemini-3.8-pro,claude-sonnet-4-6",
    ];
    let w = antigravity_world(t, &antigravity_home(t), &more, &["--retry-delay", "0"]);
    let machine_id = w.machine_id.as_str();
    let events = |id: &str| w.cli(secs(20), &["session", "events", id, "-o", "json"]).stdout;
    let diff_has = |id: &str, line: &str| w.cli(secs(20), &["session", "diff", id]).must(t, "diff", 0, &[line]);
    let full_events = |id: &str| {
        let view = sv1::EventView::EVENT_VIEW_FULL.into();
        let req = lv1::ListSessionEventsRequest { session_id: id.into(), view, limit: 100, ..Default::default() };
        w.app().list_session_events(req).map(|r| r.events)
    };
    let idle = |within: Duration, what: &str, id: &str| {
        eventually(t, within, &format!("{what} idle"), || w.get(id).status == "idle");
    };
    let start = |what: &str, model: &str, mode: &str, prompt: &str| {
        let session = in_project("demo", "antigravity", prompt);
        let session = sv1::StartSessionRequest { model: model.into(), mode: mode.into(), ..session };
        w.app().start(machine_id, session).or_fatal(t, what).session_id
    };

    // Seed project files so kickoff snapshot, batch_search, quick_outline, apply_edits,
    // tool output slimming (#213), and .antigravityignore (#216) operate on real repo files.
    let letter = |i: u32| char::from(b'a' + (i % 26) as u8);
    let line = |i: u32| {
        let word: String = [letter(i), letter(i / 26), letter(i * 7)].iter().collect();
        format!("SLIM_ANCHOR_{word} entry_{i} alpha-bravo-charlie-delta-echo-foxtrot-golf-hotel-india\n")
    };
    let files = [
        ("main.go", "package demo\n\nfunc ComputeAnswer() int {\n\treturn 42\n}\n".to_string()),
        ("ignored_secret.txt", "ComputeAnswer top-secret-token\n".into()),
        ("big.log", (0..200).map(line).collect()),
    ];
    for (name, content) in files {
        write(t, &join(&[&w.repo, name]), content);
        git(t, &w.repo, &["add", name]);
    }
    git(t, &w.repo, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-m", "seed repo"]);

    // #216: SetProjectIgnore & GetProjectIgnore.
    let content = "ignored_secret.txt\n";
    let (machine, project) = (|| machine_id.to_string(), || "demo".to_string());
    let req = lv1::SetProjectIgnoreRequest {
        machine_id: machine(),
        project_id: project(),
        content: content.into(),
        ..Default::default()
    };
    w.app().set_project_ignore(req).or_fatal(t, "SetProjectIgnore");
    let req = lv1::GetProjectIgnoreRequest { machine_id: machine(), project_id: project(), ..Default::default() };
    let ignore = w.app().get_project_ignore(req).or_fatal(t, "GetProjectIgnore");
    if !ignore.exists || ignore.content != content {
        fatal!(t, "GetProjectIgnore = {ignore:?}");
    }

    // #209 + #208 + #214: Turn 1 injects bounded <antigravity_kickoff_pack> (excluding ignored_secret.txt),
    // records detailed session token/cache stats, and marks prompt cache warm.
    let first = "prompt-has <antigravity_kickoff_pack>\nprompt-has ignored_secret.txt\ntokens 12000 400 9000 1000 150\n\
                 say - [x] inspect snapshot\\n- [ ] edit code";
    let sid = &start("session 1", "claude-sonnet-4-6", "", first);
    idle(secs(30), "session 1", sid);
    let got = events(sid);
    // The pack told, a file of .antigravityignore not leaked.
    for want in ["prompt-has <antigravity_kickoff_pack>: true", "prompt-has ignored_secret.txt: false"] {
        if !got.contains(want) {
            fatal!(t, "turn 1, without {want:?}: {got}");
        }
    }

    // Disabling kickoff_pack via SetAgentKickoffPack yields zero injection on subsequent new sessions (#209).
    let agent = || "antigravity".to_string();
    let req =
        lv1::SetAgentKickoffPackRequest { machine_id: machine(), agent: agent(), enabled: false, ..Default::default() };
    w.app().set_agent_kickoff_pack(req).or_fatal(t, "SetAgentKickoffPack(false)");
    let id = start("no-kickoff session", "", "", "prompt-has <antigravity_kickoff_pack>\nsay clean");
    idle(secs(30), "no-kickoff session", &id);
    let got = events(&id);
    if !got.contains("prompt-has <antigravity_kickoff_pack>: false") {
        fatal!(t, "disabled kickoff_pack still injected prompt: {got}");
    }

    // #208: GetSessionStats returns token/cache breakdown, hit %, context window, and reference cost.
    let req = sv1::GetSessionStatsRequest { session_id: sid.clone(), ..Default::default() };
    let s = w.app().get_session_stats(req).or_fatal(t, "GetSessionStats");
    if s.uncached_input_tokens != 12000
        || s.cache_read_tokens != 9000
        || s.cache_hit_percent <= 40.0
        || s.reference_cost_usd <= 0.0
        || s.context_max_tokens == 0
        || s.turns.len() != 1
    {
        fatal!(t, "unexpected GetSessionStats: {s:?}");
    }

    // #214: WarmSessionCache runs a lightweight warmup turn and increments WarmupCount.
    let req = sv1::WarmSessionCacheRequest { session_id: sid.clone(), ..Default::default() };
    let s = w.app().warm_session_cache(req).or_fatal(t, "WarmSessionCache");
    let c = &s.session.cache_status;
    if !matches!(c.warmth.as_str(), "hot" | "warm") || c.warmup_count != 1 || !c.expires_at.is_set() {
        fatal!(t, "unexpected CacheStatus after WarmSessionCache: {c:?}");
    }

    // #217: Targeted CheckAgents refreshes antigravity usage synchronously and populates FetchedAt / LastAttemptAt.
    let req = lv1::CheckAgentsRequest { machine_id: machine(), agent: agent(), ..Default::default() };
    w.app().check_agents(req).or_fatal(t, "CheckAgents(antigravity)");
    w.wait_agent(secs(20), "antigravity usage FetchedAt populated", "antigravity", |a| {
        a.usage.fetched_at.is_set() && a.usage.windows.len() >= 2
    });

    // #206: Native ACP session/fork (ShareWorkspace=true at latest turn=1) preserves
    // conversation history natively; after advancing sid to turn 2, branching from historical
    // turn=1 honestly uses reconstructed context (ForkNative=false).
    let fork = |what: &str, prompt: &str| {
        let req = lv1::ForkSessionRequest {
            session_id: sid.clone(),
            turn: 1,
            prompt: prompt.into(),
            share_workspace: true,
            ..Default::default()
        };
        let id = w.app().fork_session(req).or_fatal(t, what).session.session_id.clone();
        idle(secs(30), what, &id);
        id
    };
    let id = fork("forked session", "history");
    let mut forked = None;
    eventually(t, secs(10), "forked session replica synced", || {
        forked = w.app_session(&id).filter(|s| s.fork_native);
        forked.is_some()
    });
    if forked.as_ref().is_none_or(|s| s.forked_from_session_id != *sid) {
        fatal!(t, "expected ForkedFromSessionId={sid}, got {forked:?}");
    }
    let got = w.get(&id).result;
    if !got.contains("history:") {
        fatal!(t, "forked session result = {got:?}");
    }

    w.app().send(sid, "say turn-two-done").or_fatal(t, "SendMessage(turn 2)");
    eventually(t, secs(30), "sid turn 2 idle", || {
        let s = w.get(sid);
        s.status == "idle" && s.result.contains("turn-two-done")
    });
    let id = fork("historical fork", "say from-turn-1");
    let s = w.app_session(&id);
    if s.as_ref().is_none_or(|s| s.fork_native || s.forked_from_turn != 1) {
        fatal!(t, "expected ForkNative=false and ForkedFromTurn=1 for historical fork, got {s:?}");
    }

    // #210: Scoped read-only auto-allow ("session") auto-approves read-only tool calls with
    // an explicit reason trace while pausing write calls for interactive approval.
    let auto_allow = |what: &str| {
        let req = lv1::SetProjectAutoAllowRequest {
            machine_id: machine(),
            project_id: project(),
            acp_auto_allow: what.into(),
            ..Default::default()
        };
        w.app().set_project_auto_allow(req).or_fatal(t, format_args!("SetProjectAutoAllow({what:?})"));
    };
    auto_allow("session");
    let gated = "ask-read main.go\nwrite approved.txt ok-written\nsay gate-complete";
    let id = start("auto-allow session", "", "workspace-write", gated);
    let mut q = sv1::Question::default();
    eventually(t, secs(30), "write tool pauses on interactive permission question", || {
        let asked = full_events(&id).unwrap_or_default().into_iter().find_map(|e| match e.kind {
            Some(EventKind::QuestionAsked(a)) => a.question.into_option().filter(|q| !q.items.is_empty()),
            _ => None,
        });
        q = asked.unwrap_or_default();
        !q.question_id.is_empty() && q.items[0].options.first().is_some_and(|o| !o.label.is_empty())
    });
    w.app().answer(&id, &q, &q.items[0].options[0].label).or_fatal(t, "AnswerQuestion(allow_once)");
    idle(secs(30), "gated session, approved,", &id);
    let got = full_events(&id).or_fatal(t, "ListSessionEvents(gated)");
    let auto =
        |e: &sv1::SessionEvent| matches!(&e.kind, Some(EventKind::ToolCall(c)) if c.reason.starts_with("auto-allow:"));
    if !got.iter().any(auto) {
        fatal!(t, "expected ToolCall.Reason starting with auto-allow:, events={got:?}");
    }
    diff_has(&id, "+ok-written");
    // Reset project auto-allow to danger-full-access session for uninterrupted rescue & MCP batch tools tests.
    auto_allow("");

    // #211: RescueSession recovers a failed Antigravity session into a new session while preserving
    // uncommitted edits and keeping the original failed session untouched.
    let broken = "write wip.txt uncommitted-treasure\nfail Requested entity was not found.";
    let broken = &start("broken session", "", "danger-full-access", broken);
    let failed =
        |s: &Option<sv1::Session>| s.as_ref().is_some_and(|s| s.status == IDLE && s.progress.last_failure.is_set());
    eventually(t, secs(30), "broken session fails", || failed(&w.app_session(broken)));
    let req = lv1::RescueSessionRequest {
        session_id: broken.clone(),
        prompt: "prompt-has [Aide Session Rescue]\nread wip.txt\nsay rescue-verified".into(),
        ..Default::default()
    };
    let id = w.app().rescue_session(req).or_fatal(t, "RescueSession").session.session_id.clone();
    idle(secs(30), "rescued session", &id);
    let got = events(&id);
    if !got.contains("prompt-has [Aide Session Rescue]: true") || !got.contains("uncommitted-treasure") {
        fatal!(t, "rescued session missing rescue context or preserved uncommitted file: {got}");
    }
    let original = w.app_session(broken);
    if !failed(&original) {
        fatal!(t, "original session altered after RescueSession: {original:?}");
    }

    // #212, #213, #216: Batch MCP tools (batch_search, quick_outline, apply_edits),
    // .antigravityignore enforcement + explicit override trace, and >8.8 KB output slimming.
    let tools = [
        "mcp-tools",
        r#"mcp-call batch_search {"queries":[{"pattern":"ComputeAnswer"}]}"#,
        r#"mcp-call batch_search {"queries":[{"type":"text","pattern":"ComputeAnswer","path":"ignored_secret.txt"}]}"#,
        r#"mcp-call quick_outline {"paths":["main.go"]}"#,
        r#"mcp-call apply_edits {"edits":[{"path":"main.go","hunks":[{"target":"DOES_NOT_EXIST","replacement":"nope"}]}]}"#,
        r#"mcp-call apply_edits {"edits":[{"path":"main.go","hunks":[{"target":"return 42","replacement":"return 99"}]}]}"#,
        r#"mcp-call batch_search {"queries":[{"type":"text","pattern":"SLIM_ANCHOR_","max_results":200}]}"#,
    ];
    let id = start("mcp batch tools session", "", "danger-full-access", &tools.join("\n"));
    idle(secs(45), "mcp batch tools session", &id);
    let said = full_events(&id).or_fatal(t, "ListSessionEvents(mcp)").into_iter().filter_map(|e| match e.kind {
        Some(EventKind::AgentMessage(m)) => Some(m.text.clone()),
        _ => None,
    });
    let said: Vec<_> = said.collect();
    if said.len() < 7 {
        fatal!(t, "expected >=7 agent messages from mcp batch session, got {said:?}");
    }
    for (i, all_of) in [
        (0, &["apply_edits", "batch_search", "quick_outline"][..]),
        (1, &["main.go"]),
        // The path given overrides .antigravityignore.
        (2, &["top-secret-token"]),
        (3, &["ComputeAnswer"]),
    ] {
        if !all_of.iter().all(|x| said[i].contains(x)) {
            fatal!(t, "{}: want {all_of:?} in {:?}", tools[i], said[i]);
        }
    }
    if said[1].contains("top-secret-token") {
        fatal!(t, "default batch_search did not filter .antigravityignore: {:?}", said[1]);
    }
    let conflict = said[4].to_lowercase();
    if !["not found", "conflict", "miss"].iter().any(|x| conflict.contains(x)) {
        fatal!(t, "conflicting apply_edits did not report conflict: {conflict:?}");
    }
    let slimmed = said.last().unwrap();
    if slimmed.len() > MAX_INLINE_BYTES {
        fatal!(t, "slimmed reply is {} bytes, more than {MAX_INLINE_BYTES}", slimmed.len());
    }
    if !slimmed.contains("[Aide slimmed output:") || !slimmed.contains("Full output saved at:") {
        fatal!(t, "expected explicit non-silent slimming footer with spill file in >8.8 KB reply, got: {slimmed:?}");
    }
    diff_has(&id, "+\treturn 99");
}

/// #207 (archive turns, tool calls, errors, ACP session dedup), #208
/// (cross-machine full-text search), and #215 (Safety Monitor silent burn
/// alert + manual InterruptSession).
pub fn TestBatch205_219_ArchiveSearchAndBurnMonitor(t: &T) {
    let at = jiff::Timestamp::from_second(now_millis() / 1000 - 15 * 60).unwrap();
    let after = |seconds: u64| at + secs(seconds);
    let turn = |user, text, seconds| Turn { user, text, at: SystemTime::from(after(seconds)) };

    let local = antigravity_home(t);
    let id = "11111111-2222-4333-8444-555555555555";
    let app = join(&[&local, "antigravity"]);
    let turns = [turn(true, "网关偶发 504 UniqueGatewayNeedle", 0), turn(false, "已定位连接池耗尽。", 60)];
    let _db = conversation(Path::new(&app), id, "排查网关超时", "file:///srv/gateway", &turns);
    // Enrich transcript.jsonl with tool call + error step (#207).
    let call = json!([{"id": "c1", "name": "grep_search", "args": {"Query": "IdleConnTimeout"}}]);
    let asked = "<USER_REQUEST>排查网关偶发 504 UniqueGatewayNeedle</USER_REQUEST>";
    let steps = [
        (0, json!({"type": "USER_INPUT", "source": "USER_EXPLICIT", "content": asked})),
        (10, json!({"type": "PLANNER_RESPONSE", "content": "", "tool_calls": call})),
        (12, json!({"type": "GENERIC", "content": "proxy.go:42: IdleConnTimeout"})),
        (20, json!({"type": "ERROR_MESSAGE", "content": "upstream reset by peer"})),
        (60, json!({"type": "PLANNER_RESPONSE", "content": "已定位连接池耗尽。"})),
    ];
    let transcript = steps.map(|(seconds, mut step)| {
        step["created_at"] = after(seconds).to_string().into();
        format!("{step}\n")
    });
    let logs = join(&[&app, "brain", id, ".system_generated", "logs"]);
    write(t, &join(&[&logs, "transcript.jsonl"]), transcript.concat());

    let w = antigravity_world(t, &local, &["FAKE_ACP_MODELS=gemini-3.8-pro"], &[]);
    let st = w.app().status(t);
    let remote = t.temp_dir();
    let turns = [turn(true, "检查 UniqueGatewayNeedle 命中率", 120), turn(false, "命中率提升至 92%。", 180)];
    let app = join(&[&remote, "antigravity"]);
    let other = "99999999-2222-4333-8444-666666666666";
    let _other_db = conversation(Path::new(&app), other, "远端缓存调优", "file:///srv/cache", &turns);
    let (work, _) = w.other_mac("work-pc", &[format!("GEMINI_HOME={remote}")]);
    w.log_in_machine_only(&work, &st, "work-pc");
    eventually(t, secs(45), "both machines answer ListAntigravitySessions", || {
        let l = w.app().list_antigravity_sessions(Default::default());
        l.is_ok_and(|l| l.unreachable.is_empty() && l.sessions.len() == 2)
    });

    // #207: ReadAntigravitySession surfaces tool calls and error events from transcript.jsonl.
    let req = lv1::ReadAntigravitySessionRequest {
        machine_id: "owner-mac".into(),
        session_id: id.into(),
        view: sv1::EventView::EVENT_VIEW_FULL.into(),
        ..Default::default()
    };
    let events = w.app().read_antigravity_session(req).or_fatal(t, "ReadAntigravitySession").events;
    let kinds = || events.iter().filter_map(|e| e.kind.as_ref());
    let tool = kinds().any(|k| matches!(k, EventKind::ToolCall(c) if c.name.contains("grep_search")));
    let error = kinds().any(|k| matches!(k, EventKind::Error(e) if e.message.contains("upstream reset")));
    if !tool || !error {
        fatal!(t, "ReadAntigravitySession: tool call {tool}, error {error}: {events:?}");
    }

    // #208: Cross-machine SearchAntigravitySessions finds matches on both owner-mac and work-pc.
    let req = lv1::SearchAntigravitySessionsRequest {
        query: "UniqueGatewayNeedle".into(),
        scope: "all".into(),
        ..Default::default()
    };
    let hits = w.app().search_antigravity_sessions(req).or_fatal(t, "SearchAntigravitySessions").hits;
    if hits.len() < 2 {
        fatal!(t, "expected hits from both machines, got {hits:?}");
    }

    // #215: Write Safety Monitor escalation log lines while an Antigravity session is running,
    // verify SilentBurns surfaces the alert without auto-killing the session, then interrupt manually.
    let running = in_project("demo", "antigravity", "sleep 30s\nsay finished");
    let id = w.app().start(&w.machine_id, running).or_fatal(t, "StartSession(running)").session_id;
    eventually(t, secs(20), "session enters running", || w.get(&id).status == "running");
    let now = jiff::Timestamp::from_second(now_millis() / 1000).unwrap();
    let safety = [
        "WARN parent sir_flash_lite failed, running it anyway",
        "INFO invoking severe_internal_risks_agy check 1",
        "INFO invoking severe_internal_risks_agy check 2",
        "INFO invoking severe_internal_risks_agy check 3",
    ];
    let safety = safety.map(|l| format!("{now} {l}\n")).concat();
    write(t, &join(&[&local, "antigravity-cli", "log", "safety.log"]), safety);
    // Trigger a fresh machine status push via CheckAgents so silentBurns scans immediately.
    let _ = w.app().check_agents(lv1::CheckAgentsRequest {
        machine_id: w.machine_id.clone(),
        agent: "antigravity".into(),
        ..Default::default()
    });
    eventually(t, secs(25), "SilentBurns surfaces 429_avalanche and heavy_burst_or_sticky", || {
        w.app().machine(&w.machine_id).is_some_and(|m| {
            let mut burns = m.status.silent_burns.iter();
            burns.any(|b| b.detail.contains("429_avalanche") && b.detail.contains("heavy_burst_or_sticky"))
        })
    });
    // Never auto-kills: session is still running until owner explicitly interrupts.
    let status = w.get(&id).status;
    if status != "running" {
        fatal!(t, "SilentBurns monitor auto-killed running session (status={status})");
    }
    let req = lv1::InterruptSessionRequest { session_id: id.clone(), ..Default::default() };
    w.app().interrupt_session(req).or_fatal(t, "InterruptSession");
    eventually(t, secs(20), "interrupted session stops running", || w.get(&id).status != "running");
}

/// #218 end to end: DSH probes per-model thought_level across built-in and
/// custom_llm (magpie/*) models, reports own.mode="workspace-write" (CLI
/// default_mode), and runs sessions with chosen custom model + effort.
pub fn TestBatch205_219_DSHMultiModelEffortsAndDefaultMode(t: &T) {
    let model = |id: &str, name: &str| json!({"value": id, "name": name});
    let providers = json!([
        {"id": "llm", "groups": [{"name": "DeepSeek", "models": [
            model("deepseek/deepseek-v4-flash", "deepseek-v4-flash"),
            model("deepseek/deepseek-v4-pro", "deepseek-v4-pro"),
        ]}]},
        {"id": "custom_llm", "groups": [{"name": "magpie", "models": [
            model("magpie/group/deepseek-v4.1", "group/deepseek-v4.1"),
        ]}]},
    ]);
    let efforts = "deepseek/deepseek-v4-flash=low|medium;deepseek/deepseek-v4-pro=low|medium|high;\
                   magpie/group/deepseek-v4.1=low|high";
    let env = strings(&[
        &format!("AIDE_DEEPSEEK_BIN={}", fake(t, "fakeacp")),
        &format!("FAKE_ACP_STATE={}", t.temp_dir()),
        "FAKE_ACP_CONFIG=1",
        "FAKE_ACP_PRESETS=",
        &format!("FAKE_ACP_PROVIDERS={providers}"),
        &format!("FAKE_ACP_EFFORTS={efforts}"),
    ]);
    let w = OwnerMac::with_agents(t, &env, &["deepseek"]);
    w.wait_agent(secs(30), "deepseek probes per-model efforts and own.mode", "deepseek", |a| {
        let custom = a.models.iter().find(|m| m.id == "magpie/group/deepseek-v4.1");
        a.own.mode == "workspace-write" && custom.is_some_and(|m| m.efforts == ["low", "high"])
    });
    let listed = w.agent_list("deepseek");
    if listed["default_mode"] != "workspace-write" {
        fatal!(t, "cli agent list missing default_mode: {listed}");
    }
    let how = ["--agent", "deepseek", "--model", "magpie/group/deepseek-v4.1", "--effort", "high", "--wait"];
    let (s, r) = w.start_session(MINUTE, &concat(&how, &["--prompt", "config"]));
    if r.code != 0 || s.result != "config: magpie/group/deepseek-v4.1 high workspace-write" {
        fatal!(t, "custom model + effort session: result={:?} r={r:?}", s.result);
    }
}

/// The owner's computer whose Antigravity, with its home, is the scripted
/// agent, which keeps its conversations as the app does; more adds to
/// aided's environment, args to its command. The agent sees every session.
#[track_caller]
fn antigravity_world(t: &T, home: &str, more: &[&str], args: &[&str]) -> OwnerMac {
    let env = strings(&[
        format!("GEMINI_HOME={home}"),
        format!("AIDE_ANTIGRAVITY_BIN={}", fake(t, "fakeacp")),
        format!("FAKE_ACP_STATE={}", join(&[&t.temp_dir(), "fakeacp-state"])),
        format!("FAKE_ACP_AGY_STORE={home}"),
    ]);
    let grant = lv1::GrantSpec {
        agents: strings(&["antigravity"]),
        task_visibility: iv1::TaskVisibility::TASK_VISIBILITY_ALL.into(),
        ..Default::default()
    };
    OwnerMac::with(t, Setup { env: concat(&env, more), args: strings(args), grant: Some(grant), ..Setup::default() })
}
