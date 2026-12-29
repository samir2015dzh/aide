//! What commands print for a person or a model to read, without -o json
//! (session.go's writeSession, printEvent, writeQuestion).

use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{
    AttachmentInfo, Failure, Question, QuestionResolution, RollbackFile, RollbackPreview, Session, SessionEvent,
};

use crate::cmd_session::first_non_empty;
use crate::flags::go_quote;
use crate::gotime;
use crate::json::Json;
use crate::views::{failure_name, session_view, status_name, turn_in_progress};

/// plural is "1 file", "2 files".
pub(crate) fn plural(n: u64, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

pub(crate) fn suffix(s: &str) -> String {
    if s.is_empty() { String::new() } else { format!(" {s}") }
}

pub(crate) fn suffix_paren(s: &str) -> String {
    if s.is_empty() { String::new() } else { format!(" ({s})") }
}

/// oneLine is s on one line, cut to n characters.
pub(crate) fn one_line(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    match s.char_indices().nth(n) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s,
    }
}

/// short is a commit's first ten characters.
pub(crate) fn short(c: &str) -> &str {
    c.get(..10).unwrap_or(c)
}

/// A string of a document already worked out ("" for none).
pub(crate) fn js<'a>(v: &'a Json, key: &str) -> &'a str {
    match v.get(key) {
        Some(Json::Str(s)) => s,
        _ => "",
    }
}

/// agoOf is how long ago a contract time was.
pub(crate) fn ago_of(v: &Json, key: &str) -> String {
    match js(v, key) {
        "" => "-".into(),
        ts => match gotime::parse_rfc3339(ts) {
            Some(t) => format!("{} ago", gotime::approx(gotime::since(t))),
            None => ts.into(),
        },
    }
}

/// writeSession is a session for reading: a summary line, what is going on
/// now, its last failure; with full, its question or, once the turn is over,
/// the agent's result.
pub(crate) fn session(s: &Session, machine: &str, full: bool) -> String {
    let v = session_view(s, machine);
    let p = s.progress.as_option().cloned().unwrap_or_default();
    let mut w = format!(
        "session {} · {} · {} · {} · {}\n",
        s.session_id,
        js(&v, "state_text"),
        js(&v, "project"),
        s.agent,
        plural(p.turn_count.into(), "turn")
    );
    let active = turn_in_progress(&s.status);
    if !p.current_tool.is_empty() {
        w += &format!("now: {}\n", one_line(&p.current_tool, 120));
    } else if active && !p.last_message_excerpt.is_empty() {
        w += &format!("last: {}\n", one_line(&p.last_message_excerpt, 120));
    }
    if let Some(f) = p.last_failure.as_option() {
        w += &format!("failure: {}: {}{}\n", failure_name(&f.kind), one_line(&f.message, 200), suffix_paren(&f.hint));
    }
    if let Some(d) = p.diff_stat.as_option().filter(|d| d.files_changed > 0) {
        w += &format!(
            "changes: {} changed, +{} -{} (`aide session diff {}`)\n",
            plural(d.files_changed.into(), "file"),
            d.insertions,
            d.deletions,
            s.session_id
        );
    }
    if !full {
        return w;
    }
    if let Some(q) = p.pending_question.as_option() {
        w += "\n";
        w += &question(q);
    } else if !active && !s.result.is_empty() {
        w += &format!("\n{}\n", s.result.trim());
    }
    w
}

/// writeQuestion is a question as an agent (or a person) reads it.
pub(crate) fn question(q: &Question) -> String {
    let mut w = String::new();
    for it in &q.items {
        let h = if it.header.is_empty() { String::new() } else { format!("[{}] ", it.header) };
        w += &format!("? {h}{}\n", it.text.trim());
        for (i, o) in it.options.iter().enumerate() {
            let d = if o.description.is_empty() { String::new() } else { format!(" — {}", o.description) };
            w += &format!("  {}. {}{d}\n", i + 1, o.label);
        }
        let mut notes = Vec::new();
        if it.multi_select {
            notes.push("choose one or more".to_string());
        }
        if it.allow_other && !it.options.is_empty() {
            notes.push("or answer in your own words".into());
        }
        if it.secret {
            notes.push("secret: passed to the agent, not recorded".into());
        }
        if q.items.len() > 1 {
            notes.push(format!("item {}", it.id));
        }
        if !notes.is_empty() {
            w += &format!("  ({})\n", notes.join("; "));
        }
    }
    w
}

fn kind_note(f: Option<&Failure>) -> String {
    f.map(|f| suffix_paren(&failure_name(&f.kind))).unwrap_or_default()
}

fn attached(files: &[AttachmentInfo]) -> String {
    files.iter().map(|f| format!("  attached: {} ({}, {} bytes)\n", f.name, f.media_type, f.size)).collect()
}

/// deliveredText says what became of a message a session received.
pub(crate) fn delivered(d: &str) -> &str {
    match d {
        "turn" => "it started a turn",
        "joined" => "it joined your turn",
        "answer" => "it answered the question",
        "queued" => "it waits for a turn of its own",
        "already" => "the session had it already (sent again)",
        "handed" => "handed to DSH Desktop",
        "held" => "held for the owner: it reaches the session if they release it within a day",
        d => d,
    }
}

/// printEvent is an event on a line (or more), "" for one a reader has no
/// use for.
pub(crate) fn event(e: &SessionEvent) -> String {
    match &e.kind {
        Some(Kind::Status(k)) => format!("[{}]{}\n", status_name(&k.status), suffix(&k.reason)),
        Some(Kind::TurnStarted(k)) => format!("── turn {} ──\n", k.turn),
        Some(Kind::MessageReceived(m)) => format!(
            "✉ from {} ({}, {}): {}\n{}",
            first_non_empty(&[&m.from_name, &m.from]),
            m.message_id,
            delivered(&m.delivered),
            one_line(&m.text, 200),
            attached(&m.attachments)
        ),
        Some(Kind::MessageSent(m)) => {
            format!("✉ to {} ({}): {}\n", first_non_empty(&[&m.to_name, &m.to]), m.message_id, one_line(&m.text, 200))
        }
        Some(Kind::WorkspaceRequest(r)) => format!(
            "⚑ workspace request {} ({} {}): {}, by {}{}\n",
            r.request_id,
            r.kind,
            one_line(&r.item, 80),
            r.status,
            first_non_empty(&[&r.from_name, &r.from]),
            suffix(&one_line(&r.note, 200))
        ),
        Some(Kind::UserMessage(m)) => {
            let who = if m.from == "owner" {
                "[owner] ".to_string()
            } else if !m.from_name.is_empty() {
                format!("[{}] ", m.from_name)
            } else {
                String::new()
            };
            format!("> {who}{}\n{}", one_line(&m.text, 200), attached(&m.attachments))
        }
        Some(Kind::AgentMessage(m)) => format!("{}\n", m.text.trim()),
        Some(Kind::ToolCall(c)) => {
            let d = if c.decision == "deny" { format!("  [denied: {}]", c.reason) } else { String::new() };
            format!("• {}: {}{d}\n", c.name, one_line(&c.summary, 120))
        }
        Some(Kind::ToolResult(r)) if r.is_error => format!("  ↳ error: {}\n", one_line(&r.summary, 160)),
        Some(Kind::TurnCompleted(tc)) => {
            let st = match tc.diff_stat.as_option() {
                Some(d) if d.files_changed > 0 => {
                    format!(", {} +{} -{}", plural(d.files_changed.into(), "file"), d.insertions, d.deletions)
                }
                _ => String::new(),
            };
            if !tc.is_error {
                return format!("✓ turn {} done{st}\n", tc.turn);
            }
            let f = tc.failure.as_option();
            let msg = first_non_empty(&[f.map(|f| f.message.as_str()).unwrap_or(""), &tc.result]);
            let mut w = format!("✗ turn {} failed{}: {}{st}\n", tc.turn, kind_note(f), one_line(msg, 200));
            if let Some(f) = f.filter(|f| !f.hint.is_empty()) {
                w += &format!("  ↳ {}\n", f.hint);
            }
            w
        }
        Some(Kind::RolledBack(r)) => format!(
            "↺ rolled back to turn {} by {}: turns {} to {} discarded (were at {})\n",
            r.turn,
            r.by,
            r.turn + 1,
            r.last_turn,
            short(&r.discarded_commit)
        ),
        Some(Kind::Error(k)) => format!("!{} {}\n", kind_note(k.failure.as_option()), k.message),
        Some(Kind::QuestionAsked(k)) => k.question.as_option().map(question).unwrap_or_default(),
        Some(Kind::QuestionResolved(r)) => match r.resolution.as_known() {
            Some(QuestionResolution::QUESTION_RESOLUTION_ANSWERED) => {
                let answer = |x: &aide_proto::aide::session::v1::Answer| {
                    let text = Some(x.text.trim().to_string()).filter(|t| !t.is_empty());
                    x.selected.iter().cloned().chain(text).collect::<Vec<_>>().join(", ")
                };
                let parts: Vec<String> = r.answers.iter().map(answer).collect();
                format!("  ↳ answered by {}: {}\n", r.by, one_line(&parts.join("; "), 200))
            }
            Some(QuestionResolution::QUESTION_RESOLUTION_DECLINED) => format!("  ↳ declined by {}\n", r.by),
            Some(QuestionResolution::QUESTION_RESOLUTION_TIMED_OUT) => {
                "  ↳ no answer: the agent continues on its own\n".into()
            }
            _ => "  ↳ no longer asked\n".into(),
        },
        _ => String::new(),
    }
}

const KEPT_FILES: &str = "New files kept (no snapshot holds them)";

/// printRollbackPreview says what a rollback does to the worktree's files
/// (工单 #310), before it is asked for.
pub(crate) fn rollback_preview(p: &RollbackPreview) -> String {
    let list = |title: &str, files: &[RollbackFile], count: u32| {
        if count == 0 {
            return String::new();
        }
        let mut w = format!("{title} ({count}):\n");
        for f in files {
            let note = if f.in_the_way {
                "  in the way: move it out of the worktree first"
            } else if f.uncommitted && title != KEPT_FILES {
                "  changes never committed are lost"
            } else {
                ""
            };
            w += &format!("  {}{note}\n", go_quote(&f.path));
        }
        let more = (count as usize).saturating_sub(files.len());
        if more > 0 {
            w += &format!("  and {more} more\n");
        }
        w
    };
    list("Tracked files put back", &p.changed, p.changed_count)
        + &list("Untracked files deleted (a snapshot of the session holds them)", &p.removed, p.removed_count)
        + &list(KEPT_FILES, &p.new_files, p.new_count)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TestRollbackPreviewShown: what a rollback does to the files is said
    /// before it is asked for, each name quoted.
    #[test]
    fn rollback_preview_shown() {
        let f = |path: &str, uncommitted: bool, in_the_way: bool| RollbackFile {
            path: path.into(),
            uncommitted,
            in_the_way,
            ..Default::default()
        };
        let p = RollbackPreview {
            changed: vec![f("a.txt", true, false), f("b.txt", false, false)],
            changed_count: 5,
            new_files: vec![f("new\nline", true, false), f("c", true, true)],
            new_count: 2,
            ..Default::default()
        };
        let want = r#"Tracked files put back (5):
  "a.txt"  changes never committed are lost
  "b.txt"
  and 3 more
New files kept (no snapshot holds them) (2):
  "new\nline"
  "c"  in the way: move it out of the worktree first
"#;
        assert_eq!(rollback_preview(&p), want);
    }
}
