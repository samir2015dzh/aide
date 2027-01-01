//! What the owner needs of the machine's sessions: session
//! lists page newest first by (updated_at, session_id) and are kept current
//! by watches (SessionService.ListSessions and WatchSessions). Pure
//! helpers, here until the Rust machine (工单 #320 M) takes them.

use std::cmp::Ordering;

use aide_proto::aide::session::v1::unfinished_reason::Kind as UnfinishedKind;
use aide_proto::aide::session::v1::{FailureKind, Session, SessionCursor, SessionStatus};
use buffa::MessageField;
use buffa::message_field::ProtoBox;
use buffa_types::google::protobuf::Timestamp;

/// Go's `ts.AsTime()` as a key: (seconds, nanoseconds), the Unix epoch
/// when unset.
pub fn ts_key<P: ProtoBox<Timestamp>>(t: &MessageField<Timestamp, P>) -> (i64, i32) {
    t.as_option().map(|t| (t.seconds, t.nanos)).unwrap_or((0, 0))
}

/// `Unsettled`: sessions that need the owner or have a turn in progress:
/// queued, preparing, running, waiting for an answer or crashed, or their
/// last turn failed. The first page of a list carries all of them, and the
/// pinned ones with them (工单 #295: on top of every list however old they
/// are); and those whose last turn was stopped or ended with its work not
/// done, until the owner puts it away: the apps list them as unfinished,
/// however long ago (工单 #306). One put off is listed as such, and comes
/// back, however old it is by then.
pub fn unsettled(s: &Session) -> bool {
    let status = s.status.as_known();
    if (s.pinned || s.later.is_set()) && status != Some(SessionStatus::SESSION_STATUS_ARCHIVED) {
        return true;
    }
    match status {
        Some(
            SessionStatus::SESSION_STATUS_QUEUED
            | SessionStatus::SESSION_STATUS_PREPARING
            | SessionStatus::SESSION_STATUS_RUNNING
            | SessionStatus::SESSION_STATUS_WAITING_INPUT
            | SessionStatus::SESSION_STATUS_CRASHED,
        ) => return true,
        Some(SessionStatus::SESSION_STATUS_ARCHIVED) => return false,
        _ => {}
    }
    let failure = s.progress.as_option().and_then(|p| p.last_failure.as_option());
    if let Some(f) = failure
        && f.kind.as_known() != Some(FailureKind::FAILURE_KIND_INTERRUPTED)
    {
        return true;
    }
    let unfinished = s
        .unfinished
        .as_option()
        .is_some_and(|u| u.reasons.iter().any(|r| r.kind.as_known() != Some(UnfinishedKind::KIND_BACKGROUND)));
    !s.interruption_dismissed && (failure.is_some() || unfinished)
}

/// `NewestFirst`: orders sessions as lists page them.
pub fn newest_first(a: &Session, b: &Session) -> Ordering {
    ts_key(&b.updated_at).cmp(&ts_key(&a.updated_at)).then_with(|| b.session_id.cmp(&a.session_id))
}

/// `CursorAt`: names s as where a page ends.
pub fn cursor_at(s: &Session) -> SessionCursor {
    SessionCursor { updated_at: s.updated_at.clone(), session_id: s.session_id.clone(), ..Default::default() }
}

/// `Past`: whether s comes after the cursor c (always, without one).
pub fn past(s: &Session, c: Option<&SessionCursor>) -> bool {
    match c {
        None => true,
        Some(c) => {
            let at =
                Session { updated_at: c.updated_at.clone(), session_id: c.session_id.clone(), ..Default::default() };
            newest_first(&at, s) == Ordering::Less
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aide_proto::aide::session::v1::{Failure, SessionProgress, TurnUnfinished, UnfinishedReason};
    use buffa::Enumeration as _;

    fn at(id: &str, secs: i64) -> Session {
        Session {
            session_id: id.into(),
            updated_at: MessageField::some(Timestamp { seconds: secs, ..Default::default() }),
            ..Default::default()
        }
    }

    #[test]
    fn newest_first_then_by_id() {
        let mut list = [at("s_a", 1), at("s_b", 3), at("s_c", 3), at("s_d", 2)];
        list.sort_by(newest_first);
        let ids: Vec<_> = list.iter().map(|s| s.session_id.as_str()).collect();
        assert_eq!(ids, ["s_c", "s_b", "s_d", "s_a"]);
        let c = cursor_at(&list[1]);
        assert!(!past(&list[0], Some(&c)) && !past(&list[1], Some(&c)));
        assert!(past(&list[2], Some(&c)) && past(&list[3], Some(&c)) && past(&list[0], None));
    }

    /// TestInterruptionsAreUnsettled306: what the apps list as unfinished
    /// work (the table they share with this) is on a list's first page; an
    /// idle session they do not list is not there for it.
    #[test]
    fn interruptions_are_unsettled() {
        let table: serde_json::Value = serde_json::from_str(include_str!("../testdata/interruptions.json")).unwrap();
        let cases = table["cases"].as_array().unwrap();
        assert!(!cases.is_empty());
        for c in cases {
            let s = &c["session"];
            let word = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
            let mut got = Session {
                interruption_dismissed: s["dismissed"].as_bool().unwrap_or_default(),
                status: SessionStatus::from_proto_name(&format!("SESSION_STATUS_{}", word(&s["status"])))
                    .unwrap()
                    .into(),
                ..Default::default()
            };
            if s["failure"].is_string() {
                let kind = FailureKind::from_proto_name(&format!("FAILURE_KIND_{}", word(&s["failure"]))).unwrap();
                got.progress = MessageField::some(SessionProgress {
                    last_failure: MessageField::some(Failure { kind: kind.into(), ..Default::default() }),
                    ..Default::default()
                });
            }
            if let Some(kinds) = s["unfinished"].as_array() {
                let reason = |k| UnfinishedReason {
                    kind: UnfinishedKind::from_proto_name(&format!("KIND_{}", word(k))).unwrap().into(),
                    ..Default::default()
                };
                let reasons = kinds.iter().map(reason).collect();
                got.unfinished = MessageField::some(TurnUnfinished { reasons, ..Default::default() });
            }
            let name = &c["name"];
            if !c["want"].is_null() {
                assert!(unsettled(&got), "{name}: listed as unfinished, but not on the first page");
            } else if got.status == SessionStatus::SESSION_STATUS_IDLE {
                assert!(!unsettled(&got), "{name}: not listed, yet on the first page");
            }
        }
    }

    #[test]
    fn unsettled_sessions() {
        let with = |status: SessionStatus| Session { status: status.into(), ..Default::default() };
        assert!(unsettled(&with(SessionStatus::SESSION_STATUS_RUNNING)));
        assert!(unsettled(&with(SessionStatus::SESSION_STATUS_WAITING_INPUT)));
        assert!(!unsettled(&with(SessionStatus::SESSION_STATUS_IDLE)));
        let mut pinned = with(SessionStatus::SESSION_STATUS_IDLE);
        pinned.pinned = true;
        assert!(unsettled(&pinned));
        pinned.status = SessionStatus::SESSION_STATUS_ARCHIVED.into();
        assert!(!unsettled(&pinned));
        let mut later = with(SessionStatus::SESSION_STATUS_IDLE);
        later.later = MessageField::some(Default::default());
        assert!(unsettled(&later));
        let failed = |kind: FailureKind, dismissed: bool| Session {
            status: SessionStatus::SESSION_STATUS_IDLE.into(),
            interruption_dismissed: dismissed,
            progress: MessageField::some(SessionProgress {
                last_failure: MessageField::some(Failure { kind: kind.into(), ..Default::default() }),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(unsettled(&failed(FailureKind::FAILURE_KIND_UNSPECIFIED, true)));
        assert!(unsettled(&failed(FailureKind::FAILURE_KIND_INTERRUPTED, false)));
        assert!(!unsettled(&failed(FailureKind::FAILURE_KIND_INTERRUPTED, true)));
        let unfinished = |kind: UnfinishedKind| Session {
            status: SessionStatus::SESSION_STATUS_IDLE.into(),
            unfinished: MessageField::some(TurnUnfinished {
                reasons: vec![UnfinishedReason { kind: kind.into(), ..Default::default() }],
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(!unsettled(&unfinished(UnfinishedKind::KIND_BACKGROUND)));
        assert!(unsettled(&unfinished(UnfinishedKind::KIND_UNSPECIFIED)));
    }
}
