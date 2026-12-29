//! `roomcheck.go`: whether the members picked for a room can be reached now
//! (工单 #159), asked for real rather than read from the roster, which says
//! "online" of an agent whose inbox was never set up and lets a coding
//! agent whose sign-in is not confirmed be picked: a personal agent's grant
//! here and what the post office says of its inbox now; a coding agent of
//! this machine's checked again now.

use std::sync::Arc;
use std::time::SystemTime;

use aide_identity::ContactInfo;
use aide_proto::aide::machine::v1::{
    CheckRoomMembersResponse, CreateRoomMember, RoomMemberCheck, RoomMemberProblem as P,
};
use aide_proto::aide::relay::v1::{ContactsRequest, Presence};
use buffa::MessageField;

use crate::checks::timestamp;
use crate::{Machine, Result, plain};

/// `inboxReach`: what the post office says of a personal agent's inbox now.
#[derive(Clone, Debug, Default)]
pub(crate) struct InboxReach {
    /// Among the owner's contacts, its card verified.
    pub(crate) contact: bool,
    /// Its inbox has a key.
    pub(crate) registered: bool,
    /// Something takes its letters now (taking).
    pub(crate) taking: bool,
    pub(crate) last_seen: Option<SystemTime>,
}

/// `taking`: whether something takes an inbox's letters now, as its
/// registration says it takes them (the CLI's expectation,
/// docs/agent-messages §15): a doorbell or a webhook wakes it; one that
/// takes them in its session or its next turn does while it is connected or
/// was active lately; one that polls only when it checks: an MCP connection
/// checks with its calls (active lately), while a command line connected
/// only carries its commands (the link keeps a connection between them), so
/// being online says nothing of it.
pub(crate) fn taking(info: &ContactInfo, p: Option<&Presence>, woken: bool) -> bool {
    let live = p.is_some_and(|p| p.online || p.recent);
    if woken || info.takes_messages == "webhook" {
        return true;
    }
    if aide_identity::tier_of(&info.takes_messages) != "pull" {
        return live;
    }
    info.kind == "mcp" && live
}

impl Machine {
    /// `reachInbox`: asks the post office of an inbox now (not the contacts
    /// kept for a minute, which it refreshes).
    pub(crate) async fn reach_inbox(&self, inbox: &str) -> Result<InboxReach> {
        let Some(conn) = self.relay_conn() else { return Err(plain("not connected")) };
        let ms = Self::message_service(&conn).await.map_err(plain)?;
        let res = ms.contacts(ContactsRequest::default()).await?.into_owned();
        self.m3_6.contacts.lock().unwrap().keep(&res);
        let trust = self.mu.lock().unwrap().trust.clone();
        let mut r = InboxReach::default();
        let mut info = None;
        for c in &res.contacts {
            if let Some(i) = trust.as_ref().and_then(|t| t.verify_contact(c).ok())
                && i.inbox == inbox
            {
                (r.contact, r.registered) = (true, !i.inbox_key.is_empty());
                info = Some(i);
            }
        }
        let mut presence = None;
        for p in &res.presence {
            if p.inbox == inbox {
                presence = Some(p);
                if let Some(t) = p.last_seen.as_option() {
                    r.last_seen = Some(crate::feed::as_time(t));
                }
            }
        }
        // A room's letter goes to the agent itself: its own doorbell's ("").
        let woken = res.woken.iter().any(|w| w.inbox == inbox && w.names.iter().any(String::is_empty));
        r.taking = info.as_ref().is_some_and(|i| taking(i, presence, woken));
        Ok(r)
    }

    /// The rooms' reach: reach_inbox, or the tests' stand-in.
    async fn reach(&self, inbox: &str) -> Result<InboxReach> {
        let hook = self.m3_2.reach.lock().unwrap().clone();
        match hook {
            Some(f) => f(inbox.to_string()).await,
            None => self.reach_inbox(inbox).await,
        }
    }

    /// `CheckRoomMembers`: says of each member whether it can be reached
    /// now (工单 #159). Members of other machines are not this one's to
    /// say: they are asked of their own machine.
    pub(crate) async fn check_room_members(self: &Arc<Self>, members: &[CreateRoomMember]) -> CheckRoomMembersResponse {
        let mut res = CheckRoomMembersResponse::default();
        let mut checked = false;
        for m in members {
            let mut c = RoomMemberCheck { bot_key: m.bot_key.clone(), ..Default::default() };
            if let Some(id) = m.bot_key.strip_prefix("c:") {
                self.check_inbox(id, &mut c).await;
                res.members.push(c);
                continue;
            }
            let rest = m.bot_key.strip_prefix("m:");
            let (machine_id, agent) = rest.and_then(|r| r.split_once('/')).unwrap_or((rest.unwrap_or(""), ""));
            if rest.is_none() || machine_id != self.machine_id {
                c.problem = P::ROOM_MEMBER_PROBLEM_AGENT_MISSING.into();
                c.detail = "not on this machine".into();
                res.members.push(c);
                continue;
            }
            if !checked {
                // every coding agent here checked once, now
                self.discover_all().await;
                checked = true;
            }
            let paused = self.sessions.agent_paused_until(agent).0 || self.is_paused();
            let info = self.mu.lock().unwrap().infos.get(agent).cloned();
            let hidden = crate::pending_m26::is_hidden(self, agent);
            match info {
                Some(i) if i.available && !hidden => {
                    if paused {
                        c.problem = P::ROOM_MEMBER_PROBLEM_AGENT_PAUSED.into();
                    } else if i.login_unconfirmed {
                        c.problem = P::ROOM_MEMBER_PROBLEM_AGENT_UNCONFIRMED.into();
                    } else if !i.logged_in {
                        c.problem = P::ROOM_MEMBER_PROBLEM_AGENT_SIGNED_OUT.into();
                    }
                }
                i => {
                    c.problem = P::ROOM_MEMBER_PROBLEM_AGENT_MISSING.into();
                    c.detail = i.map(|i| i.detail).unwrap_or_default();
                }
            }
            res.members.push(c);
        }
        res
    }

    /// `checkInbox`: a personal agent has a grant here, and an inbox the
    /// post office says something takes letters from now.
    async fn check_inbox(&self, client_id: &str, c: &mut RoomMemberCheck) {
        if self.grant_name(client_id).is_empty() {
            c.problem = P::ROOM_MEMBER_PROBLEM_NO_GRANT.into();
            return;
        }
        let r = self.reach(client_id).await;
        c.problem = match &r {
            Err(_) => P::ROOM_MEMBER_PROBLEM_RELAY_UNREACHABLE,
            Ok(r) if !r.contact => P::ROOM_MEMBER_PROBLEM_NOT_CONTACT,
            Ok(r) if !r.registered => P::ROOM_MEMBER_PROBLEM_NO_INBOX,
            Ok(r) if !r.taking => P::ROOM_MEMBER_PROBLEM_NOT_TAKING,
            Ok(_) => P::ROOM_MEMBER_PROBLEM_UNSPECIFIED,
        }
        .into();
        if let Ok(InboxReach { last_seen: Some(t), .. }) = r {
            c.last_seen = MessageField::some(timestamp(t));
        }
    }
}

impl Machine {
    /// `CheckRoomMembers` (the admin service's, owner only).
    pub(crate) async fn rpc_check_room_members(
        self: &Arc<Self>,
        p: crate::sessions::Principal,
        req: aide_proto::aide::machine::v1::CheckRoomMembersRequest,
    ) -> Result<CheckRoomMembersResponse> {
        if p.kind != crate::sessions::PrincipalKind::Owner {
            return Err(crate::cerr(connectrpc::ErrorCode::PermissionDenied, "owner only"));
        }
        Ok(self.check_room_members(&req.members).await)
    }
}
