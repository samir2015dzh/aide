//! `personas.go`: contacts (docs/personas.md), names the owner hands work
//! to, kept on the owner's server so that every device has the same.
//! Talking to one goes on in the session it talks in, or starts one with
//! its presets.
//!
//! The calls of the local API (`localService`'s ListPersonas, SavePersona,
//! DeletePersona) are the owner's methods here, for O1.7 to serve.
//! TalkToPersona sends to the contact's session, or starts one with its
//! presets when it has none to take the message.

use std::sync::Arc;

use aide_identity::pb::Persona;
use aide_proto::aide::local::v1::{
    DeletePersonaRequest, DeletePersonaResponse, ListPersonasResponse, SavePersonaRequest, SavePersonaResponse,
    TalkToPersonaRequest, TalkToPersonaResponse,
};
use aide_proto::aide::relay::v1 as relay;
use aide_proto::aide::session::v1::{GetSessionRequest, Session, SessionStatus, StartSessionRequest};
use buffa::{EnumValue, MessageField};

use crate::owner::Owner;
use crate::relay::Control;
use connectrpc::ErrorCode;

/// `ContactsUnavailable` starts the message of the error a contacts call
/// answers when the owner's server has no contacts to keep: a relay older
/// than contacts (it answers 404, which the client reads as
/// unimplemented) or one without their store. The apps match it to say so
/// in words, never the raw "404 Not Found".
pub const CONTACTS_UNAVAILABLE: &str = "contacts_unavailable";

/// `contactsErr`: a relay's answer to a contacts call, with "the server has
/// none" said the same way whichever relay said it.
pub fn contacts_err(err: crate::Error) -> crate::Error {
    if err.code != ErrorCode::Unimplemented {
        return err;
    }
    crate::Error::new(
        ErrorCode::Unimplemented,
        format!("{CONTACTS_UNAVAILABLE}: the server does not keep contacts yet; update it ({})", go_error(&err)),
    )
}

/// Why talking to a contact starts a session rather than sending to the
/// one it talks in (`TalkToPersonaResponse.reason`): "first" (it has none
/// yet), "gone", "changed" (its machine or project is not the session's)
/// or "archived". None: its session takes the message.
pub(crate) fn start_reason(
    p: &Persona,
    s: std::result::Result<&Session, &crate::Error>,
) -> crate::Result<Option<&'static str>> {
    if p.session_id.is_empty() {
        return Ok(Some("first"));
    }
    match s {
        Err(e) if e.code == ErrorCode::NotFound => Ok(Some("gone")),
        // Its machine can't be reached: a new session there could not
        // start either, and one elsewhere would split the conversation.
        Err(e) => Err(crate::Error::new(
            ErrorCode::Unavailable,
            format!("{}'s session can't be reached now ({}): nothing was sent", p.name, go_error(e)),
        )),
        Ok(s) if s.machine_id != p.machine_id || s.project_id != p.project_id => Ok(Some("changed")),
        Ok(s) if s.status == EnumValue::from(SessionStatus::SESSION_STATUS_ARCHIVED) => Ok(Some("archived")),
        Ok(_) => Ok(None),
    }
}

impl Owner {
    /// `personaControl` is the relay, for a device of the owner.
    pub(crate) async fn persona_control(self: &Arc<Self>) -> crate::Result<Control> {
        self.require_init()?;
        if self.machine_only() {
            return Err(crate::Error::new(
                ErrorCode::PermissionDenied,
                "this computer is only a machine: keep contacts on one of your devices",
            ));
        }
        Ok(self.control().await?.0)
    }

    /// `ListPersonas`.
    pub async fn list_personas(self: &Arc<Self>) -> crate::Result<ListPersonasResponse> {
        let c = self.persona_control().await?;
        let res = c.list_personas(relay::ListPersonasRequest::default()).await.map_err(contacts_err)?.into_owned();
        Ok(ListPersonasResponse { personas: res.personas, ..Default::default() })
    }

    /// `SavePersona`.
    pub async fn save_persona(self: &Arc<Self>, req: &SavePersonaRequest) -> crate::Result<SavePersonaResponse> {
        let c = self.persona_control().await?;
        let ask = relay::SavePersonaRequest { persona: req.persona.clone(), ..Default::default() };
        let res = c.save_persona(ask).await.map_err(contacts_err)?.into_owned();
        Ok(SavePersonaResponse { persona: res.persona, ..Default::default() })
    }

    /// `DeletePersona`.
    pub async fn delete_persona(self: &Arc<Self>, req: &DeletePersonaRequest) -> crate::Result<DeletePersonaResponse> {
        let c = self.persona_control().await?;
        let ask = relay::DeletePersonaRequest { persona_id: req.persona_id.clone(), ..Default::default() };
        c.delete_persona(ask).await.map_err(contacts_err)?;
        Ok(DeletePersonaResponse::default())
    }

    /// `TalkToPersona` sends a message to a contact (docs/personas.md §3):
    /// to the session it talks in, else to a new one with its presets,
    /// which the contact is then bound to.
    pub async fn talk_to_persona(self: &Arc<Self>, req: &TalkToPersonaRequest) -> crate::Result<TalkToPersonaResponse> {
        let c = self.persona_control().await?;
        let list = c.list_personas(relay::ListPersonasRequest::default()).await.map_err(contacts_err)?.into_owned();
        let Some(p) = list.personas.into_iter().rev().find(|x| x.persona_id == req.persona_id) else {
            return Err(crate::Error::new(ErrorCode::NotFound, "no such contact"));
        };
        let s = if p.session_id.is_empty() { None } else { Some(self.get_session(&p.session_id).await) };
        let reason = start_reason(&p, s.as_ref().map_or(Ok(&Session::default()), |r| r.as_ref()))?;
        let Some(reason) = reason else {
            let sent = self.send_message(&p.session_id, &req.text, req.attachments.clone()).await?;
            return Ok(TalkToPersonaResponse {
                session: MessageField::some(sent),
                persona: MessageField::some(p),
                ..Default::default()
            });
        };
        let started = self
            .start_session(
                &p.machine_id,
                StartSessionRequest {
                    idempotency_key: req.idempotency_key.clone(),
                    project_id: p.project_id.clone(),
                    agent: p.agent.clone(),
                    model: p.model.clone(),
                    effort: p.effort.clone(),
                    mode: p.mode.clone(),
                    prompt: req.text.clone(),
                    attachments: req.attachments.clone(),
                    saved_agent_id: p.persona_id.clone(),
                    system_prompt: p.role_prompt.clone(),
                    skills: p.skills.clone(),
                    mcp_servers: p.mcp_servers.clone(),
                    ..Default::default()
                },
            )
            .await?;
        let bind = relay::BindPersonaSessionRequest {
            persona_id: p.persona_id.clone(),
            session_id: started.session_id.clone(),
            ..Default::default()
        };
        let mut p = p;
        match c.bind_persona_session(bind).await {
            // The session runs; the next message starts another.
            Err(e) => self.warn(
                "contact: keeping its session",
                &[
                    ("persona", p.persona_id.clone()),
                    ("session", started.session_id.clone()),
                    ("err", crate::go_text(&e)),
                ],
            ),
            Ok(b) => p = b.into_owned().persona.into_option().unwrap_or_default(),
        }
        Ok(TalkToPersonaResponse {
            session: MessageField::some(started),
            started: true,
            reason: reason.to_string(),
            persona: MessageField::some(p),
            ..Default::default()
        })
    }
}

impl Owner {
    /// `getSession` is one session from its machine.
    pub(crate) async fn get_session(self: &Arc<Self>, id: &str) -> crate::Result<Session> {
        if let Some(l) = self.local_session(id) {
            return l.get_session(GetSessionRequest { session_id: id.to_string(), ..Default::default() }).await;
        }
        let n = self.session_machine(id).await?;
        let req = GetSessionRequest { session_id: id.to_string(), ..Default::default() };
        Ok(n.session().get_session(req).await?.into_owned())
    }
}

/// connect-go's `Error.Error()`: "code: message".
pub(crate) fn go_error(e: &crate::Error) -> String {
    match e.message.as_deref() {
        Some(m) if !m.is_empty() => format!("{}: {m}", e.code.as_str()),
        _ => e.code.as_str().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Why talking to a contact starts a session (TalkToPersona): none
    /// yet, its session gone, moved or archived; a session that can't be
    /// reached sends nothing; else it takes the message.
    #[test]
    fn talking_starts_or_sends() {
        let p = Persona {
            name: "Rev".into(),
            session_id: "s_a_1".into(),
            machine_id: "m_a".into(),
            project_id: "p".into(),
            ..Default::default()
        };
        let s = Session { machine_id: "m_a".into(), project_id: "p".into(), ..Default::default() };
        let first = Persona { session_id: String::new(), ..p.clone() };
        assert_eq!(start_reason(&first, Ok(&s)).unwrap(), Some("first"));
        assert_eq!(start_reason(&p, Ok(&s)).unwrap(), None);
        let gone = crate::Error::new(ErrorCode::NotFound, "no such session");
        assert_eq!(start_reason(&p, Err(&gone)).unwrap(), Some("gone"));
        let moved = Session { project_id: "q".into(), ..s.clone() };
        assert_eq!(start_reason(&p, Ok(&moved)).unwrap(), Some("changed"));
        let archived = Session { status: EnumValue::from(SessionStatus::SESSION_STATUS_ARCHIVED), ..s.clone() };
        assert_eq!(start_reason(&p, Ok(&archived)).unwrap(), Some("archived"));
        let off = crate::Error::new(ErrorCode::Unavailable, "mac is unreachable: gone");
        let e = start_reason(&p, Err(&off)).unwrap_err();
        assert_eq!(e.code, ErrorCode::Unavailable);
        assert_eq!(
            crate::text(&e),
            "Rev's session can't be reached now (unavailable: mac is unreachable: gone): nothing was sent"
        );
    }

    /// TestContactsErr (工单 #42): a relay older than contacts answers 404,
    /// which the client reads as unimplemented "404 Not Found"; one without
    /// their store says it keeps none. Both reach the apps as
    /// contacts_unavailable, which they say in words; any other error
    /// passes as it was.
    #[test]
    fn contacts_err_says_unavailable() {
        for e in [
            crate::Error::new(ErrorCode::Unimplemented, "404 Not Found"),
            crate::Error::new(ErrorCode::Unimplemented, "this relay keeps no contacts"),
        ] {
            let msg = e.message.clone().unwrap();
            let got = contacts_err(e);
            assert_eq!(got.code, ErrorCode::Unimplemented);
            let m = crate::text(&got);
            assert!(m.starts_with(CONTACTS_UNAVAILABLE), "{m}");
            assert_eq!(
                m,
                format!(
                    "contacts_unavailable: the server does not keep contacts yet; update it (unimplemented: {msg})"
                )
            );
        }
        let other = contacts_err(crate::Error::new(ErrorCode::Unavailable, "offline"));
        assert_eq!((other.code, crate::text(&other)), (ErrorCode::Unavailable, "offline".to_string()));
    }
}
