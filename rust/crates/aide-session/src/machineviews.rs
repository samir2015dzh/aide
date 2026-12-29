//! `internal/machine`'s views (`views.go`, AIP-157, docs/state-sync.md
//! §3.1) and its rooms' ids, as both the owner and the machine use them:
//! BASIC is what lists and conversations show, FULL what callers that
//! predate views get.

use aide_proto::aide::session::v1::{Session, SessionEvent};

/// A tool result's preview: its first `PREVIEW_LINES` lines, at most
/// `PREVIEW_BYTES` bytes.
const PREVIEW_LINES: usize = 3;
const PREVIEW_BYTES: usize = 512;

/// `BasicSession`: s as lists show it: without result,
/// progress.last_message_excerpt and provider_session_ref.
pub fn basic_session(s: &Session) -> Session {
    let excerpt = s.progress.as_option().is_some_and(|p| !p.last_message_excerpt.is_empty());
    let mut b = s.clone();
    if s.result.is_empty() && s.provider_session_ref.is_empty() && !excerpt {
        return b;
    }
    b.result.clear();
    b.provider_session_ref.clear();
    if let Some(p) = b.progress.as_option_mut() {
        p.last_message_excerpt.clear();
    }
    b
}

/// `BasicSessions`: `basic_session` of each.
pub fn basic_sessions(list: &[Session]) -> Vec<Session> {
    list.iter().map(basic_session).collect()
}

/// `BasicEvent`: e as conversations show it: a tool result longer than its
/// preview cut to it, with preview and its whole size set.
pub fn basic_event(e: SessionEvent) -> SessionEvent {
    use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
    let mut e = e;
    if let Some(Kind::ToolResult(r)) = e.kind.as_mut() {
        if r.preview {
            return e;
        }
        let p = preview(&r.summary);
        if p.len() == r.summary.len() {
            return e;
        }
        if r.size == 0 {
            r.size = r.summary.len() as u64;
        }
        r.summary = p.to_string();
        r.preview = true;
    }
    e
}

/// `Preview`: s's first `PREVIEW_LINES` lines, at most `PREVIEW_BYTES`
/// bytes, cut at a UTF-8 boundary.
pub fn preview(s: &str) -> &str {
    let b = s.as_bytes();
    let mut end = b.len();
    let mut n = 0;
    for (i, &c) in b.iter().enumerate() {
        if c == b'\n' {
            n += 1;
            if n == PREVIEW_LINES && i < b.len() - 1 {
                // three lines and more
                end = i;
                break;
            }
        }
    }
    if end > PREVIEW_BYTES {
        end = PREVIEW_BYTES;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
    }
    &s[..end]
}

/// `shadowRoomPrefix`.
const SHADOW_ROOM_PREFIX: &str = "room_shadow_";

/// `IsShadowRoom`: the id is a shadow conversation's, which every one of
/// the owner's machines keeps a copy of (工单 #164).
pub fn is_shadow_room(id: &str) -> bool {
    id.starts_with(SHADOW_ROOM_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aide_proto::aide::session::v1::{SessionProgress, ToolResult};
    use buffa::MessageField;

    #[test]
    fn basic_session_drops_what_lists_leave_out() {
        let s = Session {
            session_id: "s_1".into(),
            result: "done".into(),
            provider_session_ref: "ref".into(),
            progress: MessageField::some(SessionProgress {
                last_message_excerpt: "hi".into(),
                last_event_seq: 4,
                ..Default::default()
            }),
            ..Default::default()
        };
        let b = basic_session(&s);
        assert!(b.result.is_empty() && b.provider_session_ref.is_empty());
        assert!(b.progress.last_message_excerpt.is_empty());
        assert_eq!(b.progress.last_event_seq, 4);
        assert_eq!(s.result, "done", "the original is left as it was");
        let plain = Session { session_id: "s_2".into(), ..Default::default() };
        assert_eq!(basic_session(&plain), plain);
    }

    /// TestPreview.
    #[test]
    fn preview_cuts_at_lines_and_bytes() {
        assert_eq!(preview("a\nb\nc\nd"), "a\nb\nc");
        assert_eq!(preview("a\nb\nc\n"), "a\nb\nc\n", "three lines, nothing after");
        assert_eq!(preview("short"), "short");
        let long = "é".repeat(400); // 800 bytes
        let p = preview(&long);
        assert_eq!(p.len(), 512);
        let odd = format!("x{}", "é".repeat(400));
        assert_eq!(preview(&odd).len(), 511, "cut at a character's start");
        let wide = "界".repeat(300); // 900 bytes, 3 a character
        assert_eq!(preview(&format!("x\n{wide}")), format!("x\n{}", "界".repeat(170)));
    }

    /// TestBasicViews, with `basic_session_drops_what_lists_leave_out`.
    #[test]
    fn basic_event_cuts_a_long_tool_result() {
        use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
        let long = "line\n".repeat(10);
        let e = SessionEvent {
            seq: 3,
            kind: Some(Kind::ToolResult(Box::new(ToolResult {
                call_id: "c".into(),
                summary: long.clone(),
                ..Default::default()
            }))),
            ..Default::default()
        };
        let b = basic_event(e);
        let Some(Kind::ToolResult(r)) = b.kind else { panic!("kind") };
        assert_eq!(r.summary, "line\nline\nline");
        assert!(r.preview);
        assert_eq!(r.size, long.len() as u64);

        let result = |summary: String, size: u64| SessionEvent {
            seq: 7,
            kind: Some(Kind::ToolResult(Box::new(ToolResult {
                call_id: "c".into(),
                summary,
                size,
                ..Default::default()
            }))),
            ..Default::default()
        };
        let short = result("ok\n".into(), 0);
        assert_eq!(basic_event(short.clone()), short, "a short result changed");
        // A 3 MiB output's event holds 16 KiB.
        let Some(Kind::ToolResult(r)) = basic_event(result("y".repeat(16 << 10), 3 << 20)).kind else { panic!("kind") };
        assert_eq!((r.size, r.summary.len()), (3 << 20, 512), "an output kept beside its event");
    }

    #[test]
    fn shadow_rooms_by_id() {
        assert!(is_shadow_room("room_shadow_1"));
        assert!(!is_shadow_room("room_1"));
    }
}
