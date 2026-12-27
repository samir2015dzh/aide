//! `personas.go`: the owner's contacts (docs/personas.md), kept for its
//! trusted devices. The relay always has its SQLite store, so the calls
//! never answer "this relay keeps no contacts".

use std::sync::Arc;
use std::time::SystemTime;

use aide_identity::pb::Persona;
use aide_proto::aide::relay::v1::*;
use buffa::MessageField;
use connectrpc::{ConnectError, ErrorCode};

use crate::fanout::timestamp;
use crate::rpc::{Call, errf, unknown};
use crate::server::Server;

/// `ownerPersonas`: only a trusted device of the owner keeps contacts.
fn owner_device(c: &Call) -> Result<(), ConnectError> {
    if c.peer().device_cert.is_none() {
        return Err(errf(ErrorCode::PermissionDenied, "only one of the owner's devices keeps contacts"));
    }
    Ok(())
}

pub(crate) async fn list_personas(
    s: &Arc<Server>,
    c: &Call,
    _req: ListPersonasRequest,
) -> Result<ListPersonasResponse, ConnectError> {
    owner_device(c)?;
    list(s)
}

pub(crate) async fn save_persona(
    s: &Arc<Server>,
    c: &Call,
    req: SavePersonaRequest,
) -> Result<SavePersonaResponse, ConnectError> {
    owner_device(c)?;
    save(s, req)
}

pub(crate) async fn delete_persona(
    s: &Arc<Server>,
    c: &Call,
    req: DeletePersonaRequest,
) -> Result<DeletePersonaResponse, ConnectError> {
    owner_device(c)?;
    delete(s, req)
}

pub(crate) async fn bind_persona_session(
    s: &Arc<Server>,
    c: &Call,
    req: BindPersonaSessionRequest,
) -> Result<BindPersonaSessionResponse, ConnectError> {
    owner_device(c)?;
    bind(s, req)
}

fn list(s: &Server) -> Result<ListPersonasResponse, ConnectError> {
    let personas = s.store.personas().map_err(unknown)?;
    Ok(ListPersonasResponse { personas, ..Default::default() })
}

/// `presetsOf`: what a contact's (a saved agent's) sessions start with. A
/// change to it forgets the contact's bound session, so that the next one
/// starts with the new recipe (工单 #267).
fn presets_of(p: &Persona) -> String {
    [
        p.machine_id.as_str(),
        &p.project_id,
        &p.agent,
        &p.model,
        &p.effort,
        &p.mode,
        &p.role_prompt,
        &p.default_workspace,
        &p.skills.join("\x1f"),
        &p.mcp_servers.join("\x1f"),
    ]
    .join("\x1e")
}

/// `colorRE`: `^(#[0-9a-fA-F]{6})?$`.
fn good_color(c: &str) -> bool {
    c.is_empty() || (c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit()))
}

fn save(s: &Server, req: SavePersonaRequest) -> Result<SavePersonaResponse, ConnectError> {
    let Some(p) = req.persona.as_option() else {
        return Err(errf(ErrorCode::InvalidArgument, "no contact"));
    };
    let mut p = p.clone();
    p.name = p.name.trim().to_string();
    if p.name.is_empty() || p.name.chars().count() > 64 {
        return Err(errf(ErrorCode::InvalidArgument, "a contact's name is 1 to 64 characters"));
    }
    if p.machine_id.is_empty() || p.project_id.is_empty() || p.agent.is_empty() {
        return Err(errf(ErrorCode::InvalidArgument, "a contact needs a machine, a project and a coding agent"));
    }
    if p.icon.len() > 32 || !good_color(&p.color) {
        return Err(errf(ErrorCode::InvalidArgument, "bad icon or colour"));
    }
    p.session_id = String::new();
    let _g = s.persona_mu.lock().unwrap();
    if p.persona_id.is_empty() {
        p.persona_id = format!("p_{}", aide_identity::random_code(16).to_ascii_lowercase());
    } else {
        let Some(old) = s.store.persona(&p.persona_id).map_err(unknown)? else {
            return Err(errf(ErrorCode::NotFound, "no such contact"));
        };
        if presets_of(&old) == presets_of(&p) {
            p.session_id = old.session_id;
        }
    }
    p.updated_at = timestamp(SystemTime::now());
    s.store.put_persona(&p).map_err(unknown)?;
    Ok(SavePersonaResponse { persona: MessageField::some(p), ..Default::default() })
}

fn delete(s: &Server, req: DeletePersonaRequest) -> Result<DeletePersonaResponse, ConnectError> {
    let _g = s.persona_mu.lock().unwrap();
    s.store.delete_persona(&req.persona_id).map_err(unknown)?;
    Ok(DeletePersonaResponse::default())
}

fn bind(s: &Server, req: BindPersonaSessionRequest) -> Result<BindPersonaSessionResponse, ConnectError> {
    let _g = s.persona_mu.lock().unwrap();
    let Some(mut p) = s.store.persona(&req.persona_id).map_err(unknown)? else {
        return Err(errf(ErrorCode::NotFound, "no such contact"));
    };
    p.session_id = req.session_id;
    p.updated_at = timestamp(SystemTime::now());
    s.store.put_persona(&p).map_err(unknown)?;
    Ok(BindPersonaSessionResponse { persona: MessageField::some(p), ..Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Config;

    fn persona(name: &str, machine: &str, project: &str, agent: &str) -> Persona {
        Persona {
            name: name.into(),
            machine_id: machine.into(),
            project_id: project.into(),
            agent: agent.into(),
            ..Default::default()
        }
    }

    fn save_req(p: Persona) -> SavePersonaRequest {
        SavePersonaRequest { persona: MessageField::some(p), ..Default::default() }
    }

    fn bind_req(id: &str, session: &str) -> BindPersonaSessionRequest {
        BindPersonaSessionRequest { persona_id: id.into(), session_id: session.into(), ..Default::default() }
    }

    /// `TestPersonas`: a change to what a contact's sessions start with
    /// forgets its session, a new name or icon keeps it; erasing the owner
    /// forgets them. (That an agent can't touch them: only an owner's
    /// connection is served OwnerControlService, and one without a device
    /// cert is refused by `owner_device`.)
    #[test]
    fn personas() {
        let dir = tempfile::tempdir().unwrap();
        let s = Server::open(Config { data_dir: dir.path().to_path_buf(), ..Default::default() }).unwrap();

        let mut bad = vec![
            persona(" ", "m_1", "p", "claude"),
            persona("A", "", "p", "claude"),
            Persona { color: "red".into(), ..persona("A", "m_1", "p", "claude") },
            Persona { persona_id: "p_none".into(), ..persona("A", "m_1", "p", "claude") },
            Persona { icon: "x".repeat(33), ..persona("A", "m_1", "p", "claude") },
            persona(&"名".repeat(65), "m_1", "p", "claude"),
        ];
        let want = [
            (ErrorCode::InvalidArgument, "a contact's name is 1 to 64 characters"),
            (ErrorCode::InvalidArgument, "a contact needs a machine, a project and a coding agent"),
            (ErrorCode::InvalidArgument, "bad icon or colour"),
            (ErrorCode::NotFound, "no such contact"),
            (ErrorCode::InvalidArgument, "bad icon or colour"),
            (ErrorCode::InvalidArgument, "a contact's name is 1 to 64 characters"),
        ];
        for (p, (code, msg)) in bad.drain(..).zip(want) {
            let e = save(&s, save_req(p.clone())).err().unwrap_or_else(|| panic!("saved {p:?}"));
            assert_eq!((e.code, e.message.as_deref()), (code, Some(msg)));
        }
        let e = save(&s, SavePersonaRequest::default()).err().unwrap();
        assert_eq!(e.message.as_deref(), Some("no contact"));
        // 64 characters (not bytes) is a name.
        save(&s, save_req(persona(&"名".repeat(64), "m_1", "p", "claude"))).unwrap();
        s.store.delete_persona(&s.store.personas().unwrap()[0].persona_id).unwrap();

        let saved = save(
            &s,
            save_req(Persona {
                icon: "robot".into(),
                color: "#112233".into(),
                model: "gpt".into(),
                effort: "high".into(),
                session_id: "s_forged".into(),
                ..persona(" Reviewer ", "m_1", "demo", "codex")
            }),
        )
        .unwrap();
        let mut p = saved.persona.as_option().unwrap().clone();
        assert!(p.persona_id.starts_with("p_") && p.persona_id.len() == 18, "{}", p.persona_id);
        assert_eq!(p.persona_id, p.persona_id.to_ascii_lowercase());
        assert_eq!(p.name, "Reviewer");
        assert_eq!(p.session_id, "");
        assert!(p.updated_at.is_set());
        bind(&s, bind_req(&p.persona_id, "s_m1_a")).unwrap();
        // A new name and colour keep the session; a session_id sent is ignored.
        p.name = "Code reviewer".into();
        p.color = "#445566".into();
        p.session_id = "s_other".into();
        let res = save(&s, save_req(p.clone())).unwrap();
        assert_eq!(res.persona.as_option().unwrap().session_id, "s_m1_a");
        // Each preset forgets it.
        let changes: Vec<fn(&mut Persona)> = vec![
            |p| p.machine_id = "m_2".into(),
            |p| p.project_id = "other".into(),
            |p| p.agent = "claude".into(),
            |p| p.model = "gpt-mini".into(),
            |p| p.effort = "low".into(),
            |p| p.mode = "plan".into(),
            |p| p.role_prompt = "review".into(),
            |p| p.default_workspace = "w".into(),
            |p| p.skills = vec!["a".into()],
            |p| p.mcp_servers = vec!["b".into()],
        ];
        for change in changes {
            bind(&s, bind_req(&p.persona_id, "s_m1_a")).unwrap();
            change(&mut p);
            let res = save(&s, save_req(p.clone())).unwrap();
            assert_eq!(res.persona.as_option().unwrap().session_id, "", "changed presets kept the session");
        }
        let second = save(&s, save_req(persona("B", "m_1", "demo", "claude"))).unwrap();
        let list = list(&s).unwrap();
        let ids: Vec<_> = list.personas.iter().map(|p| p.persona_id.clone()).collect();
        assert_eq!(ids, [p.persona_id.clone(), second.persona.as_option().unwrap().persona_id.clone()]);
        delete(&s, DeletePersonaRequest { persona_id: p.persona_id.clone(), ..Default::default() }).unwrap();
        let e = bind(&s, bind_req(&p.persona_id, "s")).err().unwrap();
        assert_eq!((e.code, e.message.as_deref()), (ErrorCode::NotFound, Some("no such contact")));
        s.store.erase_owner("o_x", "e1", &Default::default(), &Default::default(), SystemTime::now()).unwrap();
        assert!(s.store.personas().unwrap().is_empty(), "kept after erasing");
    }

    #[test]
    fn colors() {
        for (c, ok) in [
            ("", true),
            ("#a1B2c3", true),
            ("#12345", false),
            ("#1234567", false),
            ("112233#", false),
            ("#gg0000", false),
            ("#１２３", false),
        ] {
            assert_eq!(good_color(c), ok, "{c:?}");
        }
    }
}
