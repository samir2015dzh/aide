//! `forward.go`: forwarding a message (and its attachments) from one
//! session to another, on the same machine or another, with where it came
//! from said (工单 #263), and marking the folders a machine lists with who
//! already works in them.

use std::collections::HashMap;
use std::sync::Arc;

use aide_proto::aide::local::v1::{
    ForwardSessionMessageRequest, ForwardSessionMessageResponse, ListSessionsRequest as LocalListSessionsRequest,
};
use aide_proto::aide::machine::v1::{Folder, ListFoldersResponse};
use aide_proto::aide::relay::v1::ListPersonasRequest;
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{
    Attachment, AttachmentInfo, ForwardedInfo, ListEventsRequest, ReadAttachmentRequest, SendMessageRequest,
    SessionEvent, SessionStatus,
};
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::owner::Owner;
use crate::{Error, Result};

/// The source and target session ids of a forward, checked.
pub(crate) fn forward_ids(req: Option<&ForwardSessionMessageRequest>) -> Result<(String, String)> {
    let Some(req) = req else {
        return Err(Error::new(ErrorCode::InvalidArgument, "request required"));
    };
    let (src, dst) = (req.source_session_id.trim(), req.target_session_id.trim());
    if src.is_empty() || dst.is_empty() {
        return Err(Error::new(ErrorCode::InvalidArgument, "source_session_id and target_session_id are required"));
    }
    Ok((src.to_string(), dst.to_string()))
}

/// What a forward takes from its source: the text (the request's, else the
/// event's), who wrote it, and the attachments the owner's message had.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Source {
    pub text: String,
    pub author: String,
    pub attachments: Vec<AttachmentInfo>,
}

/// The source of a forward: text as the request gave it, from the event
/// seq among events when one is named (0: none), the session's agent
/// writing it unless the owner did.
pub(crate) fn forward_source(text: &str, seq: u64, agent: &str, events: &[SessionEvent]) -> Source {
    let mut s = Source { text: text.trim().to_string(), author: agent.to_string(), attachments: Vec::new() };
    if seq == 0 {
        return s;
    }
    let Some(ev) = events.iter().find(|e| e.seq == seq) else {
        return s;
    };
    let from = match &ev.kind {
        Some(Kind::UserMessage(u)) => {
            s.author = "owner".into();
            s.attachments.extend(u.attachments.iter().cloned());
            Some(u.text.as_str())
        }
        Some(Kind::AgentMessage(a)) => Some(a.text.as_str()),
        Some(Kind::TurnCompleted(tc)) => Some(tc.result.as_str()),
        _ => None,
    };
    if let Some(t) = from
        && s.text.is_empty()
    {
        s.text = t.trim().to_string();
    }
    s
}

/// `nothing to forward`: neither text nor attachments.
pub(crate) fn check_source(s: &Source) -> Result<()> {
    if s.text.is_empty() && s.attachments.is_empty() {
        return Err(Error::new(ErrorCode::InvalidArgument, "nothing to forward: message text is empty"));
    }
    Ok(())
}

/// Which attachments are read for a forward: those that name something.
pub(crate) fn readable(refs: &[AttachmentInfo]) -> impl Iterator<Item = &AttachmentInfo> {
    refs.iter().filter(|r| !(r.sha256.is_empty() && r.path.is_empty()))
}

/// What an attachment that can't be read makes the forward say, before
/// anything goes (工单 #297): its code, naming it.
pub(crate) fn unreadable(r: &AttachmentInfo, e: &Error) -> Error {
    let name = [&r.name, &r.sha256, &r.path].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_default();
    Error::new(e.code, format!("attachment {} can't be read: {}", aide_base::goquote::quote(&name), crate::go_text(e)))
}

/// The text a forward sends: the note, then the message, a blank line
/// between.
pub(crate) fn forward_text(text: &str, note: &str) -> String {
    let note = note.trim();
    match (note.is_empty(), text.is_empty()) {
        (true, _) => text.to_string(),
        (false, true) => note.to_string(),
        (false, false) => format!("{note}\n\n{text}"),
    }
}

/// Where a forward came from, for the session it goes to.
pub(crate) struct From<'a> {
    pub session_id: &'a str,
    pub title: &'a str,
    pub machine_id: &'a str,
    pub machine_name: &'a str,
    pub seq: u64,
    pub author: &'a str,
}

/// The message a forward sends to dst.
pub(crate) fn forward_message(
    dst: &str,
    text: String,
    attachments: Vec<Attachment>,
    from: &From<'_>,
    expect_reply: bool,
) -> SendMessageRequest {
    SendMessageRequest {
        session_id: dst.to_string(),
        text,
        attachments,
        forwarded: MessageField::some(ForwardedInfo {
            source_session_id: from.session_id.to_string(),
            source_session_title: from.title.to_string(),
            source_machine_id: from.machine_id.to_string(),
            source_machine_name: from.machine_name.to_string(),
            source_event_seq: from.seq,
            source_author: from.author.to_string(),
            expect_reply,
            ..Default::default()
        }),
        expect_reply: Some(expect_reply),
        ..Default::default()
    }
}

/// `filepath.Clean` as the occupancy compares folders.
fn clean(p: &str) -> String {
    aide_base::paths::clean(p.trim())
}

/// Who works in which folder of a machine (工单 #263): the agents of its
/// projects, of its live sessions, its Bots and Saved Agents.
#[derive(Default)]
pub(crate) struct Occupancy {
    by_path: HashMap<String, Vec<String>>,
}

impl Occupancy {
    /// `addUser`: label works in folder p.
    pub(crate) fn add(&mut self, p: &str, label: &str) {
        let (p, label) = (clean(p), label.trim());
        if p.is_empty() || p == "." || label.is_empty() {
            return;
        }
        let users = self.by_path.entry(p).or_default();
        if !users.iter().any(|u| u == label) {
            users.push(label.to_string());
        }
    }

    /// Marks each folder with who works in it, by name.
    pub(crate) fn mark(&self, folders: &mut [Folder]) {
        for f in folders {
            if let Some(users) = self.by_path.get(&clean(&f.path))
                && !users.is_empty()
            {
                let mut users = users.clone();
                users.sort();
                f.used_by = users;
            }
        }
    }
}

impl Owner {
    /// `ForwardSessionMessage` forwards a message (and its attachments)
    /// from one session to another, on the same machine or another, over
    /// the relay, saying where it came from and whether a reply is
    /// expected (工单 #263).
    pub async fn forward_session_message(
        self: &Arc<Self>,
        req: Option<&ForwardSessionMessageRequest>,
    ) -> Result<ForwardSessionMessageResponse> {
        let (src_id, dst_id) = forward_ids(req)?;
        let req = req.expect("checked");
        let src = self.get_session(&src_id).await.map_err(|e| {
            let mut w = Error::new(e.code, format!("source session {src_id}: {}", crate::go_text(&e)));
            w.details = e.details.clone();
            w
        })?;
        let mut src_machine_name = src.machine_id.clone();
        if let Ok(machines) = self.list_machines().await
            && let Some(m) = machines.iter().find(|m| m.machine_id == src.machine_id && !m.machine_name.is_empty())
        {
            src_machine_name = m.machine_name.clone();
        }
        let mut events = Vec::new();
        if req.source_event_seq > 0 {
            let ask = ListEventsRequest {
                session_id: src_id.clone(),
                after_seq: req.source_event_seq - 1,
                limit: 5,
                ..Default::default()
            };
            if let Ok(r) = self.list_session_events(ask).await {
                events = r.events;
            }
        }
        let source = forward_source(&req.text, req.source_event_seq, &src.agent, &events);
        check_source(&source)?;
        let mut atts = Vec::new();
        if req.include_attachments {
            for r in readable(&source.attachments) {
                let ask = ReadAttachmentRequest {
                    session_id: src_id.clone(),
                    sha256: r.sha256.clone(),
                    path: r.path.clone(),
                    ..Default::default()
                };
                let got = self.read_attachment(ask).await.map_err(|e| unreadable(r, &e))?;
                atts.push(Attachment {
                    name: if got.name.is_empty() { r.name.clone() } else { got.name },
                    media_type: if got.media_type.is_empty() { r.media_type.clone() } else { got.media_type },
                    data: got.data,
                    ..Default::default()
                });
            }
        }
        let text = forward_text(&source.text, &req.note);
        let from = From {
            session_id: &src_id,
            title: &src.title,
            machine_id: &src.machine_id,
            machine_name: &src_machine_name,
            seq: req.source_event_seq,
            author: &source.author,
        };
        let count = atts.len() as u32;
        let ask = forward_message(&dst_id, text.clone(), atts, &from, req.expect_reply);
        let target = self.send_message_with_request(ask).await?;
        Ok(ForwardSessionMessageResponse {
            target_session: MessageField::some(target),
            forwarded_text: text,
            attachment_count: count,
            ..Default::default()
        })
    }

    /// `enrichFoldersWithOccupancy` marks each folder a machine listed
    /// with the Bots, Saved Agents and live sessions that already work in
    /// it (工单 #263).
    pub(crate) async fn enrich_folders_with_occupancy(
        self: &Arc<Self>,
        machine_id: &str,
        res: &mut ListFoldersResponse,
    ) {
        if res.folders.is_empty() {
            return;
        }
        let mut occ = Occupancy::default();
        let mut project_path: HashMap<String, String> = HashMap::new();
        if let Ok(projs) = self.list_projects(machine_id).await {
            for pr in projs.projects {
                if pr.path.is_empty() {
                    continue;
                }
                let p = clean(&pr.path);
                project_path.insert(pr.project_id.clone(), p.clone());
                for ag in &pr.agents {
                    occ.add(&p, ag);
                }
            }
        }
        let ask = LocalListSessionsRequest { machine_id: machine_id.to_string(), limit: 80, ..Default::default() };
        if let Ok(list) = self.list_sessions(ask).await {
            for s in list.sessions {
                if s.status.as_known() == Some(SessionStatus::SESSION_STATUS_ARCHIVED) {
                    continue;
                }
                if let Some(p) = project_path.get(&s.project_id)
                    && !s.agent.is_empty()
                {
                    occ.add(p, &s.agent);
                }
            }
        }
        if let Ok((c, _)) = self.control().await
            && let Ok(personas) = c.list_personas(ListPersonasRequest::default()).await
        {
            for p in personas.into_owned().personas {
                if p.machine_id != machine_id {
                    continue;
                }
                let label = if p.name.is_empty() { p.agent.clone() } else { p.name.clone() };
                if !p.default_workspace.is_empty() {
                    occ.add(&p.default_workspace, &label);
                }
                if let Some(fp) = project_path.get(&p.project_id) {
                    occ.add(fp, &label);
                }
            }
        }
        occ.mark(&mut res.folders);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aide_proto::aide::session::v1::{AgentMessage, TurnCompleted, UserMessage};

    fn ev(seq: u64, kind: Kind) -> SessionEvent {
        SessionEvent { seq, kind: Some(kind), ..Default::default() }
    }

    #[test]
    fn forward_checks_its_request() {
        assert_eq!(crate::text(&forward_ids(None).unwrap_err()), "request required");
        let req = ForwardSessionMessageRequest { source_session_id: " a ".into(), ..Default::default() };
        let e = forward_ids(Some(&req)).unwrap_err();
        assert_eq!(
            (e.code, crate::text(&e)),
            (ErrorCode::InvalidArgument, "source_session_id and target_session_id are required".into())
        );
        let req = ForwardSessionMessageRequest {
            source_session_id: " a ".into(),
            target_session_id: "b".into(),
            ..Default::default()
        };
        assert_eq!(forward_ids(Some(&req)).unwrap(), ("a".into(), "b".into()));
    }

    /// The source event's text, unless the request gave one; the owner's
    /// message with its attachments, the agent's words, a turn's result.
    #[test]
    fn forward_takes_from_the_event() {
        let att = AttachmentInfo { name: "a.png".into(), sha256: "ab".into(), ..Default::default() };
        let events = vec![
            ev(3, UserMessage { text: " hi ".into(), attachments: vec![att.clone()], ..Default::default() }.into()),
            ev(4, AgentMessage { text: "done".into(), ..Default::default() }.into()),
            ev(5, TurnCompleted { result: " all good ".into(), ..Default::default() }.into()),
        ];
        assert_eq!(
            forward_source("", 3, "claude", &events),
            Source { text: "hi".into(), author: "owner".into(), attachments: vec![att] }
        );
        assert_eq!(
            forward_source("", 4, "claude", &events),
            Source { text: "done".into(), author: "claude".into(), attachments: vec![] }
        );
        assert_eq!(forward_source(" mine ", 5, "claude", &events).text, "mine");
        assert_eq!(forward_source("", 5, "claude", &events).text, "all good");
        assert_eq!(
            forward_source("", 9, "claude", &events),
            Source { text: "".into(), author: "claude".into(), attachments: vec![] }
        );
        let e = check_source(&Source::default()).unwrap_err();
        assert_eq!(crate::text(&e), "nothing to forward: message text is empty");
    }

    #[test]
    fn forward_text_and_message() {
        assert_eq!(forward_text("hello", ""), "hello");
        assert_eq!(forward_text("hello", " see this "), "see this\n\nhello");
        assert_eq!(forward_text("", "only a note"), "only a note");
        let from = From { session_id: "s1", title: "t", machine_id: "m1", machine_name: "pc", seq: 3, author: "owner" };
        let m = forward_message("s2", "x".into(), vec![], &from, true);
        assert_eq!((m.session_id.as_str(), m.expect_reply), ("s2", Some(true)));
        assert_eq!(m.forwarded.source_machine_name, "pc");
        assert!(m.forwarded.expect_reply);
        let r = AttachmentInfo { path: "/x/y".into(), ..Default::default() };
        let e = unreadable(&r, &Error::new(ErrorCode::NotFound, "gone"));
        assert_eq!(
            (e.code, crate::text(&e)),
            (ErrorCode::NotFound, "attachment \"/x/y\" can't be read: not_found: gone".into())
        );
        assert_eq!(readable(&[r, AttachmentInfo::default()]).count(), 1);
    }

    #[test]
    fn occupancy_marks_folders() {
        let mut o = Occupancy::default();
        o.add("/w/acme/", "codex");
        o.add("/w/acme", "claude");
        o.add("/w/acme", "codex");
        o.add(" ", "x");
        o.add("/w/tools", " ");
        let mut folders = vec![
            Folder { path: "/w/acme".into(), ..Default::default() },
            Folder { path: "/w/tools".into(), ..Default::default() },
        ];
        o.mark(&mut folders);
        assert_eq!(folders[0].used_by, vec!["claude".to_string(), "codex".to_string()]);
        assert!(folders[1].used_by.is_empty());
    }
}
