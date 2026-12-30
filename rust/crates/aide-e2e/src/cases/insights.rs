use aide_e2e::*;

/// Reviews a session the way a dispatcher does once the work is done: an
/// agent runs a session over the relay whose turns go through a rate limit
/// the machine retries, a failure asked again and a question answered later,
/// then reads `aide session insights` as JSON (the contract, every number
/// right) and as Markdown, and the owner's app reads the same review. Another
/// agent may not read it.
pub fn TestSessionInsights(t: &T) {
    let how = Setup {
        env: strings(&["AIDE_FAKE_PROVIDERS=1"]),
        args: strings(&["--retry-delay", "50ms"]),
        ..Setup::default()
    };
    let w = OwnerMac::with(t, how);
    let id = &w.run_session(MINUTE, &["--prompt", "write a.txt one\nsay one"]).session_id;
    for (text, code) in [
        // Turn 2: the model is at capacity once; the machine retries the turn.
        ("say working\nfail-times 1 Selected model is at capacity. Please try a different model.\nsay two", 0),
        // Turn 3 fails; turn 4 asks again, and asks a question.
        ("fail boom", 5),
        ("ask Env|Deploy where?|staging,prod\nsay three", 8),
    ] {
        let (_, r) = w.send(MINUTE, id, text);
        if r.code != code {
            fatal!(t, "{text}: {r:?}");
        }
    }
    std::thread::sleep(millis(500));
    w.cli_ok(MINUTE, &["session", "answer", id, "--choose", "prod", "--wait", "-o", "json"]);

    let r = w.cli(MINUTE, &["session", "insights", id, "-o", "json"]);
    let doc = json_doc(t, &r);
    if r.code != 0 || doc["ok"] != true {
        fatal!(t, "insights: {r:?}");
    }
    // Every field of the contract, in order.
    let fields = r.stdout.split_once("\n  \"insights\": {\n").map_or("", |(_, rest)| rest);
    let fields = fields.lines().take_while(|l| !l.starts_with("  }")).filter_map(|l| l.strip_prefix("    \""));
    let fields: Vec<_> = fields.filter_map(|l| l.split('"').next()).collect();
    if fields
        != [
            "session_id",
            "last_event_seq",
            "generated_at",
            "turns",
            "busy_ms",
            "question_wait_ms",
            "failed_turns",
            "failures",
            "auto_retries",
            "retried_turns",
            "stalls",
            "interrupts",
            "rollbacks",
            "discarded_turns",
            "questions",
            "tools",
            "diff_stat",
            "usage",
            "findings",
            "suggested_prompt",
            "markdown",
        ]
    {
        fatal!(t, "insights keys {fields:?}");
    }
    let g = &doc["insights"];
    let list = |field: &str| g[field].as_array().cloned().unwrap_or_default();
    let turns = list("turns");
    if g["session_id"] != id.as_str()
        || g["last_event_seq"].as_u64().unwrap_or(0) == 0
        || g["generated_at"].as_str().unwrap_or("").is_empty()
        || turns.len() != 4
        || g["failed_turns"] != 1
        || g["auto_retries"] != 1
        || g["retried_turns"] != 1
        || g["stalls"] != 0
        || g["interrupts"] != 0
    {
        fatal!(t, "totals: {g}");
    }
    let ms = |of: &Value, field: &str| of[field].as_u64().unwrap_or(0);
    let failed = |of: &Value| of["failure"].as_str().unwrap_or("").to_string();
    let [t1, t2, t3, t4] = [&turns[0], &turns[1], &turns[2], &turns[3]];
    if t1["turn"] != 1
        || t1["tool_calls"] != 1
        || t1["tool_errors"].is_null()
        || t1["diff_stat"]["files_changed"] != 1
        || t1["usage"]["input_tokens"] != 10
        || !failed(t1).is_empty()
        || t1["ended_at"].is_null()
        || t2["auto_retries"] != 1
        || !failed(t2).is_empty()
        || failed(t3) != "unknown"
        || ms(&t3["usage"], "input_tokens") != 0
        || ms(t4, "question_wait_ms") < 500
        || ms(t4, "duration_ms") < ms(t4, "question_wait_ms")
    {
        fatal!(t, "turns: {g}");
    }
    if ms(g, "busy_ms") != turns.iter().map(|x| ms(x, "duration_ms")).sum::<u64>()
        || g["question_wait_ms"] != t4["question_wait_ms"]
    {
        fatal!(t, "time: {g}");
    }
    let count = |kind: &str| list("failures").iter().find(|f| f["kind"] == kind).map(|f| f["count"].clone());
    if list("failures").len() != 2 || count("rate_limit") != Some(json!(1)) || count("unknown") != Some(json!(1)) {
        fatal!(t, "failures: {}", g["failures"]);
    }
    let q = &g["questions"][0];
    if list("questions").len() != 1
        || q["turn"] != 4
        || q["resolution"] != "answered"
        || q["wait_ms"] != t4["question_wait_ms"]
        || q["question_id"].as_str().unwrap_or("").is_empty()
        || q["asked_at"].as_str().unwrap_or("").is_empty()
        || q["texts"] != json!(["Deploy where?"])
    {
        fatal!(t, "questions: {}", g["questions"]);
    }
    let tool = &g["tools"][0];
    if list("tools").len() != 1 || tool["kind"] != "edit" || tool["calls"] != 1 || ms(tool, "errors") != 0 {
        fatal!(t, "tools: {}", g["tools"]);
    }
    let (diff, usage) = (&g["diff_stat"], &g["usage"]);
    if diff["files_changed"] != 1 || usage["input_tokens"] != 30 || usage["output_tokens"] != 15 {
        fatal!(t, "changes {diff}, usage {usage}");
    }
    let codes: Vec<_> = list("findings").iter().map(|f| f["code"].clone()).collect();
    if codes != ["clarifying_questions", "follow_ups"] {
        fatal!(t, "findings: {}", g["findings"]);
    }
    let prompt = g["suggested_prompt"].as_str().unwrap_or("");
    if !prompt.starts_with("write a.txt one\nsay one\n")
        || !prompt.contains("- Deploy where? → prod")
        || !prompt.contains("## Done when")
    {
        fatal!(t, "suggested prompt:\n{prompt}");
    }

    // The text is the Markdown, to paste into a delivery record.
    let markdown = g["markdown"].as_str().unwrap_or("");
    let r = w.cli_ok(MINUTE, &["session", "insights", id]);
    let rows = [
        "| Turns | 4 (1 failed) |",
        "| Retries | 1 by the machine, 1 turn(s) asked again |",
        "| Failures | rate_limit ×1, unknown ×1 |",
        "### Suggested prompt",
    ];
    if r.stdout != markdown
        || !markdown.starts_with("## Session insights: ")
        || !rows.iter().all(|x| markdown.contains(x))
    {
        fatal!(t, "text: {r:?}");
    }

    // The owner's app reads the same review, kept by the machine.
    let req = sv1::GetSessionInsightsRequest { session_id: id.clone(), ..Default::default() };
    let app = w.app().get_session_insights(req).or_fatal(t, "the app's review");
    if app.markdown != markdown || g["last_event_seq"] != app.last_event_seq {
        fatal!(t, "the app's review: {app:?}");
    }

    // Another agent, which may not read the session, can't read its review.
    let other = w.add_agent("other", None);
    let r = w.cli_as(&other, MINUTE, &["session", "insights", id, "-o", "json"]);
    let d = json_doc(t, &r);
    if r.code != 2 || d["ok"] != false || d["error"]["kind"] != "not_found" || !d["insights"].is_null() {
        fatal!(t, "another agent: {r:?}");
    }
}

/// Reviews a session that was rolled back: the review counts the rollback,
/// marks the turns it discarded, and says so in its findings, the Markdown
/// and the suggested prompt.
pub fn TestSessionInsightsRollback(t: &T) {
    let w = OwnerMac::fake(t);
    let id = &w.run_session(MINUTE, &["--prompt", "write a.txt one\nsay one"]).session_id;
    w.turn(id, "write b.txt two\nsay two");
    w.turn(id, "write c.txt three\nsay three");
    w.cli_ok(MINUTE, &["session", "rollback", id, "--turn", "1", "--yes", "-o", "json"]);
    w.turn(id, "write d.txt four\nsay four");

    let doc = json_doc(t, &w.cli_ok(MINUTE, &["session", "insights", id, "-o", "json"]));
    let g = &doc["insights"];
    let turns = g["turns"].as_array().into_iter().flatten();
    let turns: Vec<_> = turns.map(|x| (x["turn"].as_u64().unwrap_or(0), x["rolled_back"] == true)).collect();
    if turns != [(1, false), (2, true), (3, true), (2, false)] || g["rollbacks"] != 1 || g["discarded_turns"] != 2 {
        fatal!(t, "turns {turns:?}: {g}");
    }
    let says = |field: &str, what: &str| g[field].as_str().is_some_and(|x| x.contains(what));
    if !g["findings"].as_array().is_some_and(|l| l.iter().any(|f| f["code"] == "rolled_back"))
        || !says("suggested_prompt", "not to take again")
        || !says("markdown", "| Rollbacks | 1 (2 turn(s) discarded) |")
    {
        fatal!(t, "findings {}\n{}", g["findings"], g["markdown"]);
    }
}
