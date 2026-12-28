//! `titles.go`: who titled a session, and the name its agent gives its
//! conversation (所有者 2026-12-18 裁定，工单 #292 跟进): a rename is the
//! session's title, whoever titled it before; a title the agent made up
//! replaces only Aide's default. Like the owner's rename it is not
//! activity: the session keeps its place in lists.
//!
//! M1.4 calls [`take_agent_title`] in `Sessions.agentTitle`, under the
//! session row's change (changeRow), and audits what it took.

use aide_provider::{Event, clean_title};

use crate::pending_m14::SessionMeta;

/// `titleSet`: whoever started it named it, or the owner renamed it.
pub(crate) const TITLE_SET: &str = "set";
/// `titleAgent`: its agent named it.
pub(crate) const TITLE_AGENT: &str = "agent";

/// What taking the agent's title did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TookTitle {
    /// The title it had.
    pub(crate) from: String,
    /// The meta changed (title_by is the agent now): to be saved.
    pub(crate) meta_changed: bool,
}

/// The change of `agentTitle`: the session's title and meta take the
/// agent's title e; None: they keep theirs (no title, or a made-up one over
/// a title someone set).
pub(crate) fn take_agent_title(title: &mut String, meta: &mut SessionMeta, e: &Event) -> Option<TookTitle> {
    let t = clean_title(&e.text);
    if t.is_empty() || e.generated && !meta.title_by.is_empty() {
        return None;
    }
    let from = std::mem::replace(title, t);
    let meta_changed = meta.title_by != TITLE_AGENT;
    if meta_changed {
        meta.title_by = TITLE_AGENT.into();
    }
    Some(TookTitle { from, meta_changed })
}

/// The audit detail of a title the agent gave.
pub(crate) fn title_detail(generated: bool) -> String {
    format!("by=agent generated={generated}")
}

#[cfg(test)]
mod tests {
    use aide_provider::EventKind;

    use super::*;

    #[test]
    fn agent_titles() {
        let mut title = "fix the bug".to_string();
        let mut meta = SessionMeta::default();
        let made = Event { kind: EventKind::Title, text: "Fix login".into(), generated: true, ..Default::default() };
        let took = take_agent_title(&mut title, &mut meta, &made).unwrap();
        assert_eq!(
            (took.from.as_str(), title.as_str(), meta.title_by.as_str()),
            ("fix the bug", "Fix login", TITLE_AGENT)
        );
        // A made-up title does not replace one set (by anyone).
        meta.title_by = TITLE_SET.into();
        assert!(take_agent_title(&mut title, &mut meta, &made).is_none());
        // A rename does.
        let rename = Event { kind: EventKind::Title, text: "Renamed".into(), ..Default::default() };
        let took = take_agent_title(&mut title, &mut meta, &rename).unwrap();
        assert!(took.meta_changed);
        assert_eq!(title, "Renamed");
        assert!(take_agent_title(&mut title, &mut meta, &Event::default()).is_none());
        assert_eq!(title_detail(true), "by=agent generated=true");
    }
}
