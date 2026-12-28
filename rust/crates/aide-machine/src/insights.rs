//! `insights.go`: session insights (docs/session-insights.md), a review of
//! a session worked out from its stored events by rules, never by a model,
//! made when the session is archived or when someone asks, and kept in kv
//! until a newer event comes.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::SystemTime;

use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{
    DiffStat, FailureCount, FailureKind, GetSessionInsightsRequest, InsightFinding, QuestionInsight,
    QuestionResolution, SessionEvent, SessionInsights, ToolCount, TurnInsight, Usage,
};
use buffa::Enumeration as _;
use buffa::{EnumValue, MessageField};
use buffa_types::google::protobuf::Timestamp;

use crate::sessions::{Principal, Sessions};
use crate::store::SessionRow;
use crate::writer::WriteOp;
use crate::{Machine, Result};

/// `insightsKey`.
pub(crate) fn insights_key(id: &str) -> String {
    format!("insights/{id}")
}

/// Unix nanoseconds of a timestamp (Go's AsTime; 1970 for none).
fn nanos(t: Option<&Timestamp>) -> i128 {
    t.map_or(0, |t| t.seconds as i128 * 1_000_000_000 + t.nanos as i128)
}

fn known<T: buffa::Enumeration + Copy + Default>(v: EnumValue<T>) -> T {
    v.as_known().unwrap_or_default()
}

impl Sessions {
    /// `Insights`: the session's review: the one kept, while no event came
    /// since, or a new one, then kept.
    pub(crate) async fn insights(&self, p: &Principal, req: &GetSessionInsightsRequest) -> Result<SessionInsights> {
        let (_, r) = self.find(p, &req.session_id, false)?;
        self.insights_of(&r).await
    }

    /// `insights`.
    pub(crate) async fn insights_of(&self, r: &SessionRow) -> Result<SessionInsights> {
        // Events are stored in batches: wait for those already emitted.
        self.sync(WriteOp::default()).await?;
        let last = self.st.max_seq(&r.id)?;
        let mut kept = SessionInsights::default();
        if let Ok(true) = self.st.get_proto(&insights_key(&r.id), &mut kept)
            && kept.last_event_seq == last
        {
            return Ok(kept);
        }
        let mut evs = Vec::new();
        let mut after = 0;
        loop {
            let page = self.st.events(&r.id, after, 1000)?;
            let n = page.len();
            if let Some(e) = page.last() {
                after = e.seq;
            }
            evs.extend(page);
            if n < 1000 {
                break;
            }
        }
        let diff = r.progress.diff_stat.as_option().cloned();
        let in_ = review_session(&r.id, &r.title, diff.as_ref(), &evs, SystemTime::now());
        if let Ok(None) = self.st.session(&r.id) {
            return Ok(in_); // deleted meanwhile: nothing to keep it for
        }
        if let Err(e) = self.st.set_proto(&insights_key(&r.id), &in_) {
            self.warn("insights not kept", &[("session", r.id.clone()), ("err", crate::go_text(&e))]);
        }
        Ok(in_)
    }

    /// `go s.insights(r)` as a session is archived: its review made and
    /// kept, on a task of its own.
    pub(crate) fn insights_archived(&self, r: &SessionRow) {
        let Some(s) = self.arc() else { return };
        let r = r.clone();
        crate::sessions::go(async move {
            let _ = s.insights_of(&r).await;
        });
    }
}

impl Machine {
    /// SessionService.GetSessionInsights.
    pub(crate) async fn rpc_get_session_insights(
        self: &Arc<Self>,
        p: Principal,
        req: GetSessionInsightsRequest,
    ) -> Result<SessionInsights> {
        self.sessions.insights(&p, &req).await
    }
}

fn diff_of(d: Option<&DiffStat>) -> DiffStat {
    let d = d.cloned().unwrap_or_default();
    DiffStat { files_changed: d.files_changed, insertions: d.insertions, deletions: d.deletions, ..Default::default() }
}

/// `reviewSession`: reviews a session from its events, oldest first.
pub(crate) fn review_session(
    id: &str,
    title: &str,
    diff: Option<&DiffStat>,
    evs: &[SessionEvent],
    now: SystemTime,
) -> SessionInsights {
    let mut in_ = SessionInsights {
        session_id: id.into(),
        generated_at: MessageField::some(crate::checks::timestamp(now)),
        usage: MessageField::some(Usage::default()),
        diff_stat: MessageField::some(diff_of(diff)),
        ..Default::default()
    };
    // Turns by their index in in_.turns.
    let mut cur: Option<usize> = None;
    let mut last_at: i128 = 0;
    let mut prev_fail = false;
    let mut last_err = FailureKind::FAILURE_KIND_UNSPECIFIED;
    let mut failures: HashMap<i32, u32> = HashMap::new();
    let mut tools: HashMap<String, ToolCount> = HashMap::new();
    let mut call_kind: HashMap<String, String> = HashMap::new();
    let mut cur_turn: HashMap<String, usize> = HashMap::new();
    let mut questions: HashMap<String, usize> = HashMap::new();
    let mut asked_in: HashMap<String, Option<usize>> = HashMap::new();
    let mut prompts: Vec<String> = Vec::new();
    let mut answers: Vec<String> = Vec::new();
    let (mut reads, mut edits) = (0usize, 0usize);
    let mut edited: Vec<String> = Vec::new();
    for e in evs {
        let at = nanos(e.ts.as_option());
        last_at = at;
        in_.last_event_seq = e.seq;
        match &e.kind {
            Some(Kind::TurnStarted(ts)) => {
                in_.turns.push(TurnInsight {
                    turn: ts.turn,
                    started_at: e.ts.clone(),
                    usage: MessageField::some(Usage::default()),
                    diff_stat: MessageField::some(DiffStat::default()),
                    ..Default::default()
                });
                cur = Some(in_.turns.len() - 1);
                last_err = FailureKind::FAILURE_KIND_UNSPECIFIED;
                if prev_fail {
                    in_.retried_turns += 1;
                }
            }
            Some(Kind::UserMessage(um)) => {
                let t = um.text.trim();
                if !t.is_empty() {
                    prompts.push(t.to_string());
                }
            }
            Some(Kind::Status(st)) => {
                // The machine starting the turn again by itself (retryLater,
                // restartFresh): the turn is queued while it is in progress.
                if let Some(c) = cur
                    && st.status == aide_proto::aide::session::v1::SessionStatus::SESSION_STATUS_QUEUED
                {
                    in_.turns[c].auto_retries += 1;
                    in_.auto_retries += 1;
                    if last_err != FailureKind::FAILURE_KIND_UNSPECIFIED {
                        *failures.entry(last_err as i32).or_default() += 1;
                    }
                    last_err = FailureKind::FAILURE_KIND_UNSPECIFIED;
                }
            }
            Some(Kind::ToolCall(c)) => {
                let kind = if c.kind.is_empty() { "other".to_string() } else { c.kind.clone() };
                let t =
                    tools.entry(kind.clone()).or_insert_with(|| ToolCount { kind: kind.clone(), ..Default::default() });
                t.calls += 1;
                call_kind.insert(c.call_id.clone(), kind.clone());
                match kind.as_str() {
                    "read" | "search" => reads += 1,
                    "edit" => {
                        edits += 1;
                        if !c.summary.is_empty() && !edited.contains(&c.summary) {
                            edited.push(c.summary.clone());
                        }
                    }
                    _ => {}
                }
                if let Some(t) = cur {
                    in_.turns[t].tool_calls += 1;
                    cur_turn.insert(c.call_id.clone(), t);
                }
            }
            Some(Kind::ToolResult(r)) => {
                if !r.is_error {
                    continue;
                }
                if let Some(t) = call_kind.get(&r.call_id).and_then(|k| tools.get_mut(k)) {
                    t.errors += 1;
                }
                if let Some(t) = cur_turn.get(&r.call_id) {
                    in_.turns[*t].tool_errors += 1;
                }
            }
            Some(Kind::QuestionAsked(qa)) => {
                let q = qa.question.as_option().cloned().unwrap_or_default();
                let asked = if q.asked_at.is_set() { q.asked_at.clone() } else { e.ts.clone() };
                let qi = QuestionInsight {
                    question_id: q.question_id.clone(),
                    turn: q.turn,
                    asked_at: asked,
                    texts: q.items.iter().map(|it| it.text.clone()).collect(),
                    ..Default::default()
                };
                in_.questions.push(qi);
                questions.insert(q.question_id.clone(), in_.questions.len() - 1);
                asked_in.insert(q.question_id, cur);
            }
            Some(Kind::QuestionResolved(r)) => {
                let Some(&qi) = questions.get(&r.question_id) else { continue };
                let q = &mut in_.questions[qi];
                q.resolution = r.resolution;
                let w = at - nanos(q.asked_at.as_option());
                if w > 0 {
                    q.wait_ms = (w / 1_000_000) as u64;
                }
                let wait = q.wait_ms;
                in_.question_wait_ms += wait;
                // Its turn, not its number: a rollback numbers turns again.
                if let Some(Some(t)) = asked_in.get(&r.question_id) {
                    in_.turns[*t].question_wait_ms += wait;
                }
                let q = &in_.questions[qi];
                for (i, a) in r.answers.iter().enumerate() {
                    let mut parts = a.selected.clone();
                    parts.push(a.text.clone());
                    let text = parts.join(" ").trim().to_string();
                    if !text.is_empty() && i < q.texts.len() {
                        answers.push(format!("{} → {}", q.texts[i], text));
                    }
                }
            }
            Some(Kind::RolledBack(rb)) => {
                // Turns turn+1 to last_turn, the latest ones of those
                // numbers, are discarded.
                in_.rollbacks += 1;
                for i in (0..in_.turns.len()).rev() {
                    let t = &mut in_.turns[i];
                    if t.turn > rb.turn && t.turn <= rb.last_turn && !t.rolled_back {
                        t.rolled_back = true;
                        in_.discarded_turns += 1;
                    }
                }
            }
            Some(Kind::Error(x)) => {
                // A failure with no turn in progress: the agent could not
                // start. In a turn, it counts if the machine retries the
                // turn for it.
                if let Some(f) = x.failure.as_option() {
                    if cur.is_none() {
                        *failures.entry(f.kind.to_i32()).or_default() += 1;
                        prev_fail = true;
                    } else {
                        last_err = known(f.kind);
                    }
                }
            }
            Some(Kind::TurnCompleted(tc)) => {
                let c = match cur {
                    Some(c) if in_.turns[c].turn == tc.turn => c,
                    _ => {
                        in_.turns.push(TurnInsight { turn: tc.turn, started_at: e.ts.clone(), ..Default::default() });
                        in_.turns.len() - 1
                    }
                };
                let d = tc.diff_stat.as_option();
                let u = tc.usage.as_option().cloned().unwrap_or_default();
                let t = &mut in_.turns[c];
                t.ended_at = e.ts.clone();
                t.diff_stat = MessageField::some(diff_of(d));
                t.usage = MessageField::some(Usage {
                    input_tokens: u.input_tokens,
                    output_tokens: u.output_tokens,
                    cost_usd: u.cost_usd,
                    cost_estimated: u.cost_estimated,
                    context_tokens: u.context_tokens,
                    ..Default::default()
                });
                let total = in_.usage.get_or_insert_default();
                total.input_tokens += u.input_tokens;
                total.output_tokens += u.output_tokens;
                total.cost_usd += u.cost_usd;
                if u.cost_estimated {
                    total.cost_estimated = true;
                }
                if u.context_tokens > 0 {
                    // The latest, as in the session's progress.
                    total.context_tokens = u.context_tokens;
                }
                prev_fail = false;
                if tc.is_error {
                    let mut kind = tc.failure.as_option().map(|f| known(f.kind)).unwrap_or_default();
                    if kind == FailureKind::FAILURE_KIND_UNSPECIFIED {
                        kind = FailureKind::FAILURE_KIND_UNKNOWN;
                    }
                    in_.turns[c].failure = EnumValue::from(kind);
                    *failures.entry(kind as i32).or_default() += 1;
                    in_.failed_turns += 1;
                    // Going on after an interrupt is not asking again.
                    prev_fail = kind != FailureKind::FAILURE_KIND_INTERRUPTED;
                }
                cur = None;
            }
            _ => {}
        }
    }
    for t in &mut in_.turns {
        let end = if t.ended_at.is_set() { nanos(t.ended_at.as_option()) } else { last_at };
        let d = end - nanos(t.started_at.as_option());
        if d > 0 {
            t.duration_ms = (d / 1_000_000) as u64;
        }
        in_.busy_ms += t.duration_ms;
    }
    in_.failures = failures
        .iter()
        .map(|(k, n)| FailureCount { kind: EnumValue::from(*k), count: *n, ..Default::default() })
        .collect();
    in_.failures.sort_by(|a, b| b.count.cmp(&a.count).then(a.kind.to_i32().cmp(&b.kind.to_i32())));
    in_.stalls = failures.get(&(FailureKind::FAILURE_KIND_STALLED as i32)).copied().unwrap_or(0);
    in_.interrupts = failures.get(&(FailureKind::FAILURE_KIND_INTERRUPTED as i32)).copied().unwrap_or(0);
    in_.tools = tools.into_values().collect();
    in_.tools.sort_by(|a, b| b.calls.cmp(&a.calls).then(a.kind.cmp(&b.kind)));
    in_.findings = findings(&in_, prompts.len(), reads, edits);
    in_.suggested_prompt = suggest_prompt(&in_, &prompts, &answers, &edited);
    in_.markdown = insights_markdown(&in_, title);
    in_
}

/// Thresholds of the findings.
const MANY_QUESTIONS: usize = 1;
const MANY_FOLLOW_UPS: isize = 2;
const MANY_FAILURES: u32 = 2;
const MANY_READS: usize = 10;

/// `findings`: what the review finds a better prompt would avoid.
fn findings(in_: &SessionInsights, messages: usize, reads: usize, edits: usize) -> Vec<InsightFinding> {
    let mut out = Vec::new();
    let mut add = |code: &str, text: String| out.push(InsightFinding { code: code.into(), text, ..Default::default() });
    let n = in_.questions.len();
    if n >= MANY_QUESTIONS {
        add(
            "clarifying_questions",
            format!(
                "The agent asked {n} question(s) to settle what the prompt left open; the prompt below settles them up front."
            ),
        );
    }
    let n = messages as isize - 1;
    if n >= MANY_FOLLOW_UPS {
        add(
            "follow_ups",
            format!(
                "{n} message(s) after the first prompt added to the task; the goal and what counts as done belong in the first."
            ),
        );
    }
    let failed = in_.failed_turns.wrapping_sub(in_.interrupts);
    if failed >= MANY_FAILURES {
        let kinds: Vec<String> = in_
            .failures
            .iter()
            .filter(|f| f.kind.to_i32() != FailureKind::FAILURE_KIND_INTERRUPTED as i32)
            .map(|f| format!("{} ×{}", failure_name(f.kind), f.count))
            .collect();
        add(
            "repeated_failures",
            format!(
                "{failed} turns failed ({}); fix the cause before dispatching again, or make the task smaller.",
                kinds.join(", ")
            ),
        );
    }
    if in_.stalls > 0 {
        add(
            "stalled",
            format!(
                "The agent went quiet for too long {} time(s); ask for small steps that each report progress, and no long silent commands.",
                in_.stalls
            ),
        );
    }
    if in_.rollbacks > 0 {
        add(
            "rolled_back",
            format!(
                "The work was rolled back {} time(s), discarding {} turn(s); say which approach not to take, and to check in before large changes.",
                in_.rollbacks, in_.discarded_turns
            ),
        );
    }
    if in_.interrupts > 0 {
        add(
            "interrupted",
            format!(
                "Someone stopped the work {} time(s); say where the work stops and what is out of scope.",
                in_.interrupts
            ),
        );
    }
    if reads >= MANY_READS && reads > 3 * edits {
        add(
            "missing_context",
            format!(
                "The agent spent {reads} tool calls reading and searching for {edits} edit(s); name the files, entry points and docs to start from."
            ),
        );
    }
    out
}

/// `suggestPrompt`: a better prompt to dispatch such work with.
fn suggest_prompt(in_: &SessionInsights, prompts: &[String], answers: &[String], edited: &[String]) -> String {
    let has = |code: &str| in_.findings.iter().any(|f| f.code == code);
    let mut b = String::new();
    match prompts.first() {
        None => b.push_str("<the task>\n"),
        Some(p) => {
            b.push_str(p);
            b.push('\n');
        }
    }
    let section = |b: &mut String, title: &str, lines: &[String]| {
        if lines.is_empty() {
            return;
        }
        b.push_str(&format!("\n## {title}\n"));
        for l in lines {
            b.push_str(&format!("- {}\n", l.replace('\n', "\n  ")));
        }
    };
    let mut later: Vec<String> = Vec::new();
    for p in prompts.iter().skip(1) {
        if !later.contains(p) && *p != prompts[0] {
            later.push(p.clone());
        }
    }
    section(&mut b, "Also (said in later messages)", &later);
    section(&mut b, "Decisions already made", answers);
    let mut done = Vec::new();
    if has("follow_ups") || has("clarifying_questions") {
        done.push("<what done looks like: the behaviour, the tests that pass>".to_string());
    }
    section(&mut b, "Done when", &done);
    let mut context = Vec::new();
    if has("missing_context") {
        for e in edited.iter().take(10) {
            context.push(format!("start from {e}"));
        }
        context.push("<the files, entry points and docs to read first>".to_string());
    }
    section(&mut b, "Context", &context);
    let mut rules = Vec::new();
    if has("stalled") {
        rules.push(
            "work in small steps and report after each; no command that runs for minutes without output".to_string(),
        );
    }
    if has("rolled_back") {
        rules.push("<the approach that was rolled back, not to take again>; check in before large changes".to_string());
    }
    if has("interrupted") {
        rules.push("<where to stop, and what is out of scope>".to_string());
    }
    if has("repeated_failures") {
        rules.push("if the same failure comes back, stop and say why instead of trying again".to_string());
    }
    section(&mut b, "Constraints", &rules);
    b.trim_end_matches('\n').to_string()
}

/// `insightsMarkdown`: the review as Markdown for a delivery record.
fn insights_markdown(in_: &SessionInsights, title: &str) -> String {
    let mut b = String::new();
    let name = if title.is_empty() { in_.session_id.clone() } else { format!("{title} ({})", in_.session_id) };
    let _ = write!(b, "## Session insights: {name}\n\n");
    b.push_str("| | |\n|---|---|\n");
    let _ = writeln!(b, "| Turns | {} ({} failed) |", in_.turns.len(), in_.failed_turns);
    let _ = writeln!(b, "| Time | {} (waiting for answers {}) |", ms(in_.busy_ms), ms(in_.question_wait_ms));
    let fails: Vec<String> = in_.failures.iter().map(|f| format!("{} ×{}", failure_name(f.kind), f.count)).collect();
    let fails = if fails.is_empty() { "none".to_string() } else { fails.join(", ") };
    let _ = writeln!(b, "| Failures | {fails} |");
    let _ = writeln!(b, "| Retries | {} by the machine, {} turn(s) asked again |", in_.auto_retries, in_.retried_turns);
    let _ = writeln!(b, "| Stalls / interrupts | {} / {} |", in_.stalls, in_.interrupts);
    let _ = writeln!(b, "| Rollbacks | {} ({} turn(s) discarded) |", in_.rollbacks, in_.discarded_turns);
    let _ = writeln!(b, "| Questions | {}, waited {} |", in_.questions.len(), ms(in_.question_wait_ms));
    let tools: Vec<String> = in_
        .tools
        .iter()
        .map(|t| {
            let mut s = format!("{} {}", t.kind, t.calls);
            if t.errors > 0 {
                s += &format!(" ({} failed)", t.errors);
            }
            s
        })
        .collect();
    let tools = if tools.is_empty() { "none".to_string() } else { tools.join(", ") };
    let _ = writeln!(b, "| Tool calls | {tools} |");
    let _ = writeln!(b, "| Changes | {} |", diff_text(in_.diff_stat.as_option()));
    let u = in_.usage.as_option().cloned().unwrap_or_default();
    let _ = writeln!(b, "| Tokens | {} in, {} out{} |", u.input_tokens, u.output_tokens, cost(&u));
    if !in_.turns.is_empty() {
        b.push_str("\n### Turns\n\n| Turn | Started | Took | Waited | Tools | Retries | Result | Changes | Tokens in/out |\n|---|---|---|---|---|---|---|---|---|\n");
        for t in &in_.turns {
            let mut result = if !t.ended_at.is_set() {
                "running".to_string()
            } else if t.failure.to_i32() != FailureKind::FAILURE_KIND_UNSPECIFIED as i32 {
                failure_name(t.failure)
            } else {
                "ok".to_string()
            };
            if t.rolled_back {
                result += ", rolled back";
            }
            let mut tools = t.tool_calls.to_string();
            if t.tool_errors > 0 {
                tools += &format!(" ({} failed)", t.tool_errors);
            }
            let tu = t.usage.as_option().cloned().unwrap_or_default();
            let _ = writeln!(
                b,
                "| {} | {} | {} | {} | {} | {} | {} | {} | {}/{} |",
                t.turn,
                utc_seconds(nanos(t.started_at.as_option())),
                ms(t.duration_ms),
                ms(t.question_wait_ms),
                tools,
                t.auto_retries,
                result,
                diff_text(t.diff_stat.as_option()),
                tu.input_tokens,
                tu.output_tokens
            );
        }
    }
    if !in_.questions.is_empty() {
        b.push_str("\n### Questions\n\n");
        for q in &in_.questions {
            let res = match q.resolution.as_known() {
                Some(QuestionResolution::QUESTION_RESOLUTION_UNSPECIFIED) => "waiting".to_string(),
                Some(r) => format!(
                    "{} after {}",
                    r.proto_name().trim_start_matches("QUESTION_RESOLUTION_").to_lowercase(),
                    ms(q.wait_ms)
                ),
                None => format!("{} after {}", q.resolution.to_i32(), ms(q.wait_ms)),
            };
            let _ = writeln!(b, "- Turn {}: {} ({res})", q.turn, q.texts.join(" / "));
        }
    }
    if !in_.findings.is_empty() {
        b.push_str("\n### Findings\n\n");
        for f in &in_.findings {
            let _ = writeln!(b, "- `{}`: {}", f.code, f.text);
        }
    }
    let mut fence = "```".to_string();
    while in_.suggested_prompt.contains(&fence) {
        fence.push('`');
    }
    let _ = write!(b, "\n### Suggested prompt\n\n{fence}text\n{}\n{fence}\n", in_.suggested_prompt);
    b
}

/// Go's `Format("2006-01-02 15:04:05Z")` of a time in UTC.
fn utc_seconds(ns: i128) -> String {
    let secs = ns.div_euclid(1_000_000_000) as i64;
    match jiff::Timestamp::from_second(secs) {
        Ok(t) => t.strftime("%Y-%m-%d %H:%M:%SZ").to_string(),
        Err(_) => String::new(),
    }
}

/// `ms`: a duration in milliseconds as people read it: 850ms, 12.3s,
/// 4m05s.
pub(crate) fn ms(n: u64) -> String {
    if n < 1000 {
        return format!("{n}ms");
    }
    if n < 60_000 {
        return format!("{:.1}s", n as f64 / 1000.0);
    }
    if n < 3_600_000 {
        return format!("{}m{:02}s", n / 60_000, (n / 1000) % 60);
    }
    format!("{}h{:02}m", n / 3_600_000, (n / 60_000) % 60)
}

fn diff_text(d: Option<&DiffStat>) -> String {
    match d {
        Some(d) if d.files_changed > 0 => format!("{} file(s), +{} −{}", d.files_changed, d.insertions, d.deletions),
        _ => "none".into(),
    }
}

fn cost(u: &Usage) -> String {
    if u.cost_usd == 0.0 {
        return String::new();
    }
    if u.cost_estimated { format!(" (~${:.2} est.)", u.cost_usd) } else { format!(" (${:.2})", u.cost_usd) }
}

/// `failureName`: the contract's name of a failure kind: "rate_limit".
pub(crate) fn failure_name(k: EnumValue<FailureKind>) -> String {
    match k.as_known() {
        Some(k) => k.proto_name().trim_start_matches("FAILURE_KIND_").to_lowercase(),
        None => k.to_i32().to_string(),
    }
}
