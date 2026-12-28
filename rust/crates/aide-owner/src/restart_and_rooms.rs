//! `restart_and_rooms.go`: restarting a session's engine (工单 #258), the
//! roundtable rooms' runs (工单 #256), and what CreateRoom makes of the
//! members asked for: saved agents looked up, a topic's members taken from
//! its room, and the charter this device signs (工单 #256/#267).

use std::sync::Arc;

use aide_identity::pb::{RoomCharter, RoomCharterMember};
use aide_proto::aide::identity::v1::Persona;
use aide_proto::aide::local::v1 as lv1;
use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::relay::v1::ListPersonasRequest;
use aide_proto::aide::session::v1::{RestartSessionRequest, RestartSessionResponse};
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::features::call;
use crate::owner::Owner;
use crate::{Error, Result, contacts_err, plain};

/// The machine and agent a bot key names ("m:<machine>/<agent>").
pub(crate) fn machine_agent(bot_key: &str) -> Option<(&str, &str)> {
    bot_key.strip_prefix("m:")?.split_once('/')
}

impl Owner {
    /// `RestartSession` ends and starts again a session's engine process on
    /// its machine, keeping the session's history and workspace (工单 #258).
    pub async fn restart_session(self: &Arc<Self>, id: &str) -> Result<RestartSessionResponse> {
        let req = RestartSessionRequest { session_id: id.to_string(), ..Default::default() };
        if let Some(l) = self.local_session(id) {
            return l.restart_session(req).await;
        }
        let n = self.session_machine(id).await?;
        let res = n.session().restart_session(req).await?.into_owned();
        if let Some(s) = res.session.as_option() {
            self.rep.session_written(id, Some(s), false);
        }
        Ok(res)
    }

    /// `PauseRoom` pauses a roundtable room's discussion under way (工单
    /// #256).
    pub async fn pause_room(self: &Arc<Self>, req: &lv1::RoomRef) -> Result<mv1::Room> {
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, pause_room, mv1::PauseRoomRequest { room_id: req.room_id.clone(), ..Default::default() })
    }

    /// `ResumeRoom` resumes a paused roundtable room's discussion (工单
    /// #256).
    pub async fn resume_room(self: &Arc<Self>, req: &lv1::RoomRef) -> Result<mv1::Room> {
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, resume_room, mv1::ResumeRoomRequest { room_id: req.room_id.clone(), ..Default::default() })
    }

    /// `RevealIndependentRound` shows the answers held back in a blind
    /// review room's round, and posts their summary (工单 #256).
    pub async fn reveal_independent_round(self: &Arc<Self>, req: &lv1::RoomRef) -> Result<mv1::Room> {
        let t = self.on_machine(&req.machine_id).await?;
        let r = mv1::RevealIndependentRoundRequest { room_id: req.room_id.clone(), ..Default::default() };
        call!(t, admin, reveal_independent_round, r)
    }

    /// `lookupSavedAgent` is a saved agent's recipe, from the relay (工单
    /// #267); none for no id.
    pub(crate) async fn lookup_saved_agent(self: &Arc<Self>, id: &str) -> Result<Option<Persona>> {
        let id = id.trim();
        if id.is_empty() {
            return Ok(None);
        }
        let c = self.persona_control().await?;
        let res = c.list_personas(ListPersonasRequest::default()).await.map_err(contacts_err)?.into_owned();
        if let Some(p) = res.personas.into_iter().find(|p| p.persona_id == id) {
            return Ok(Some(p));
        }
        // Go wraps the reason error in another not_found error, which goes
        // without its details: its text has the code twice.
        let inner = aide_peer::reason::new(
            ErrorCode::NotFound,
            "saved_agent_not_found",
            format!("saved agent not found: {id}"),
            &[],
        );
        Err(Error::new(ErrorCode::NotFound, crate::go_text(&inner)))
    }

    /// `prepareCreateRoom`: the machine to make the room on, and what to ask
    /// it. A member naming a saved agent takes what it leaves unsaid from
    /// the agent's recipe; a topic (parent_room_id) with no members asked
    /// for takes its room's, on its room's host; and when coding agents are
    /// members, this device signs the room's charter, which they are woken
    /// with.
    pub(crate) async fn prepare_create_room(
        self: &Arc<Self>,
        req: &lv1::CreateRoomRequest,
        machines: &[lv1::Machine],
    ) -> Result<(lv1::Machine, mv1::CreateRoomRequest)> {
        let mut host = machines[0].clone();
        let want = req.host_machine_id.trim();
        if !want.is_empty()
            && let Some(m) = machines.iter().find(|m| m.machine_id == want)
        {
            host = m.clone();
        }

        let mut members = Vec::with_capacity(req.members.len());
        for m in &req.members {
            let mut cp = mv1::CreateRoomMember {
                bot_key: m.bot_key.clone(),
                name: m.name.clone(),
                project_id: m.project_id.clone(),
                saved_agent_id: m.saved_agent_id.clone(),
                ..Default::default()
            };
            if !cp.saved_agent_id.is_empty()
                && let Ok(Some(sa)) = self.lookup_saved_agent(&cp.saved_agent_id).await
            {
                if cp.bot_key.is_empty() && !sa.machine_id.is_empty() && !sa.agent.is_empty() {
                    cp.bot_key = format!("m:{}/{}", sa.machine_id, sa.agent);
                }
                if cp.name.is_empty() {
                    cp.name = sa.name;
                }
                if cp.project_id.is_empty() {
                    cp.project_id = sa.project_id;
                }
            }
            members.push(cp);
        }

        // A topic under a room, with no members asked for, takes its room's
        // members and host (工单 #256).
        let parent = req.parent_room_id.trim();
        if !parent.is_empty()
            && members.is_empty()
            && let Ok(listed) = self.list_rooms().await
            && let Some(rm) = listed.rooms.iter().find(|r| r.room_id == parent)
        {
            if let Some(m) = machines.iter().find(|m| m.machine_id == rm.host_machine_id) {
                host = m.clone();
            }
            for pm in &rm.members {
                members.push(mv1::CreateRoomMember {
                    bot_key: pm.bot_key.clone(),
                    name: pm.name.clone(),
                    project_id: pm.project_id.clone(),
                    saved_agent_id: pm.saved_agent_id.clone(),
                    ..Default::default()
                });
            }
        }

        let mut r = mv1::CreateRoomRequest {
            name: req.name.clone(),
            members,
            mode: req.mode,
            max_rounds: req.max_rounds,
            default_speaker: req.default_speaker.clone(),
            speaker_order: req.speaker_order.clone(),
            parent_room_id: req.parent_room_id.clone(),
            topic_title: req.topic_title.clone(),
            ..Default::default()
        };
        let owner_id = self.state.lock().unwrap().owner_id.clone();
        let mut c = RoomCharter {
            owner_id,
            room_id: format!("room_{}", crate::ulid::make().to_lowercase()),
            host_machine_id: host.machine_id.clone(),
            issued_at: MessageField::some(crate::login::now_ts()),
            ..Default::default()
        };
        for m in &r.members {
            if let Some((mid, agent)) = machine_agent(&m.bot_key) {
                c.members.push(RoomCharterMember {
                    machine_id: mid.to_string(),
                    agent: agent.to_string(),
                    project_id: m.project_id.clone(),
                    ..Default::default()
                });
            }
        }
        if !c.members.is_empty() {
            let (dev, cert) = {
                let s = self.state.lock().unwrap();
                (s.device.clone(), s.device_cert.clone())
            };
            let Some(dev) = dev else {
                return Err(aide_peer::reason::new(
                    ErrorCode::FailedPrecondition,
                    "cannot_sign_charter",
                    "this device can't sign a room's charter: it is not one of the owner's devices",
                    &[],
                ));
            };
            let signed = aide_identity::sign(&c, &*dev).map_err(plain)?;
            r.charter = MessageField::some(signed);
            r.charter_device_cert = cert.map(MessageField::some).unwrap_or_default();
        }
        Ok((host, r))
    }
}

#[cfg(test)]
mod tests {
    use super::machine_agent;

    #[test]
    fn bot_keys_name_machine_agents() {
        assert_eq!(machine_agent("m:m_1/claude"), Some(("m_1", "claude")));
        assert_eq!(machine_agent("c:c_bot"), None);
        assert_eq!(machine_agent("m:m_1"), None);
    }
}
