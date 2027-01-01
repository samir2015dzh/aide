//! The owner's calls on sessions, each on the
//! machine that owns it (by the session id's prefix): this device's own in
//! process, another end to end. ListSessions answers a followed machine's
//! first page from the replica; a change to another machine's session is
//! kept there (`written`), so the next list shows it.

use std::sync::{Arc, Mutex};

use aide_proto::aide::local::v1::{
    CreateHookRequest, HookRef, ListHooksRequest as LocalListHooksRequest,
    ListSessionsRequest as LocalListSessionsRequest, ListSessionsResponse as LocalListSessionsResponse,
    Machine as LocalMachineView, ReadToolOutputRequest as LocalReadToolOutputRequest, StreamSessionEventsRequest,
};
use aide_proto::aide::machine::v1::{
    CreateHookRequest as MachineCreateHookRequest, DeleteHookResponse, HookRef as MachineHookRef, HookSecret,
    ListHooksRequest, ListHooksResponse, TestHookResult,
};
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind as EventKind;
use aide_proto::aide::session::v1::{
    AnswerQuestionRequest, AntigravitySessionStats, ArchiveSessionRequest, Attachment, ClearCheckpointsRequest,
    ClearCheckpointsResponse, DeleteSessionRequest, EventView, ForkSessionRequest, GetDiffRequest, GetDiffResponse,
    GetSessionInsightsRequest, GetSessionPullRequestRequest, GetSessionStatsRequest, GetSideChatRequest,
    GetSideChatResponse, InterruptSessionRequest, ListCheckpointsRequest, ListCheckpointsResponse, ListEventsRequest,
    ListEventsResponse, ListSessionsRequest, ListSessionsResponse, MarkSessionSeenRequest, PreviewRollbackRequest,
    PushSessionRequest, PushSessionResponse, ReadAttachmentRequest, ReadAttachmentResponse, ReadToolOutputRequest,
    RenameSessionRequest, RescueSessionRequest, RollbackPreview, RollbackSessionRequest, SendMessageRequest, Session,
    SessionCursor, SessionEvent, SessionInsights, SessionPullRequest, SessionView, SetInterruptionDismissedRequest,
    SetSessionAutoAllowRequest, SetSessionAutoWarmupRequest, SetSessionDraftRequest, SetSessionLaterRequest,
    SetSessionModeRequest, SetSessionModelRequest, SetSessionPinnedRequest, StartSessionRequest, StartSideChatRequest,
    StreamEventsRequest, ToolOutputChunk, UnarchiveSessionRequest, WarmSessionCacheRequest,
};
use connectrpc::ErrorCode;

use crate::localmachine::{BoxFuture, LocalMachine};
use crate::machines::{MACHINE_WITHIN, unreached};
use crate::machineviews::{basic_event, basic_sessions};
use crate::owner::Owner;
use crate::replica::{KEEP_SESSIONS, held, owns_session};
use crate::sessionlist::{cursor_at, newest_first, past, ts_key, unsettled};
use crate::{Error, Result};

/// A session id that is not one.
pub(crate) fn bad_session_id() -> Error {
    aide_peer::reason::new(ErrorCode::InvalidArgument, "bad_session_id", "bad session id", &[])
}

/// A session id no machine of the owner's made.
pub(crate) fn session_no_machine() -> Error {
    aide_peer::reason::new(ErrorCode::NotFound, "session_no_machine", "no machine owns this session", &[])
}

pub use aide_session::Sender;

/// `onePage` cuts the machines' pages (each machine's newest past before,
/// a first page with its unsettled sessions too) to the newest limit
/// across them, plus on a first page the unsettled ones, and says where
/// the next page starts: just past the last one kept, when some machine
/// has more or some were cut. A machine too old to page answers with all
/// its sessions.
pub(crate) fn one_page(
    mut sessions: Vec<Session>,
    limit: usize,
    before: Option<&SessionCursor>,
    mut more: bool,
) -> (Vec<Session>, Option<SessionCursor>) {
    sessions.sort_by(newest_first);
    let (mut page, mut unsettled_ones) = (Vec::new(), Vec::new());
    for s in sessions {
        if !past(&s, before) {
            continue;
        }
        if page.len() < limit {
            page.push(s);
            continue;
        }
        more = true; // the next page brings it
        if before.is_none() && unsettled(&s) {
            unsettled_ones.push(s);
        }
    }
    let next = if more { page.last().map(cursor_at) } else { None };
    page.extend(unsettled_ones);
    (page, next)
}

/// A unary call on a session's machine: in process when it is this
/// device's own, else end to end (the machine's response, owned).
macro_rules! on_session {
    ($o:expr, $id:expr, $call:ident($req:expr)) => {{
        let req = $req;
        match $o.local_session($id) {
            Some(l) => l.$call(req).await,
            None => {
                let n = $o.session_machine($id).await?;
                n.session().$call(req).await.map(|r| r.into_owned())
            }
        }
    }};
}

/// A change to a session that answers it: kept in the replica when it
/// was another machine's (`written`).
macro_rules! change {
    ($o:expr, $id:expr, $call:ident($req:expr)) => {{
        let req = $req;
        match $o.local_session($id) {
            Some(l) => l.$call(req).await,
            None => {
                let n = $o.session_machine($id).await?;
                let s = n.session().$call(req).await.map(|r| r.into_owned());
                $o.written($id, s)
            }
        }
    }};
}

impl Owner {
    /// `ListSessions` takes the sessions of every reachable machine (or
    /// one), or its page of them, and merges the pages into one. In the
    /// BASIC view a followed machine's first page is in the replica (its
    /// newest `KEEP_SESSIONS`, all of them when it has no more); the others
    /// are asked.
    pub async fn list_sessions(self: &Arc<Self>, req: LocalListSessionsRequest) -> Result<LocalListSessionsResponse> {
        let (on, off) = self.online_machines(&req.machine_id).await?;
        let mut out = LocalListSessionsResponse { unreachable: off, ..Default::default() };
        let mut more = false;
        let basic = req.view.as_known() == Some(SessionView::SESSION_VIEW_BASIC);
        let first = req.before.is_unset();
        let mut ask: Vec<LocalMachineView> = Vec::new();
        self.rep.with_feeds(|feeds| {
            for n in on {
                let f = feeds.and_then(|f| f.get(&n.machine_id));
                if !n.local && held() && f.is_none_or(|f| !f.ready) {
                    continue; // a screen's: those it does not follow now come with what it held of them
                }
                match f {
                    Some(f)
                        if !n.local
                            && f.ready
                            && basic
                            && first
                            && !(f.more && (req.limit == 0 || req.limit as usize > KEEP_SESSIONS)) =>
                    {
                        out.sessions.extend(f.sessions.iter().flat_map(|s| s.values().cloned()));
                        more = more || f.more;
                    }
                    _ => ask.push(n),
                }
            }
        });
        let page =
            ListSessionsRequest { limit: req.limit, before: req.before.clone(), view: req.view, ..Default::default() };
        let got: Arc<Mutex<(Vec<Session>, bool)>> = Arc::default();
        let add = {
            let got = got.clone();
            move |mut res: ListSessionsResponse| {
                if basic {
                    res.sessions = basic_sessions(&res.sessions); // a machine from before views sends them whole
                }
                let mut g = got.lock().unwrap();
                g.0.extend(res.sessions);
                g.1 = g.1 || res.next.is_set();
            }
        };
        let (a1, p1) = (add.clone(), page.clone());
        let (bad, err) = self
            .fan_out(
                &ask,
                move |l: Arc<dyn LocalMachine>, _: LocalMachineView| -> BoxFuture<'static, Result<()>> {
                    let (add, page) = (a1.clone(), p1.clone());
                    Box::pin(async move {
                        add(l.list_sessions(page).await?);
                        Ok(())
                    })
                },
                move |n: aide_peer::Machine, _: LocalMachineView| {
                    let (add, page) = (add.clone(), page.clone());
                    async move {
                        add(n.session().list_sessions(page).await?.into_owned());
                        Ok(())
                    }
                },
            )
            .await;
        out.unreachable.extend(bad);
        let (sessions, asked_more) = std::mem::take(&mut *got.lock().unwrap());
        out.sessions.extend(sessions);
        more = more || asked_more;
        if req.limit > 0 {
            let (sessions, next) =
                one_page(std::mem::take(&mut out.sessions), req.limit as usize, req.before.as_option(), more);
            out.sessions = sessions;
            out.next = next.map(Into::into).unwrap_or_default();
        } else {
            out.sessions.sort_by_key(|s| std::cmp::Reverse(ts_key(&s.updated_at)));
        }
        match err {
            Some(e) => Err(e),
            None => Ok(out),
        }
    }

    /// `localSession` is this device's own machine when it owns the session
    /// (by the session id's prefix), else None.
    pub(crate) fn local_session(&self, session_id: &str) -> Option<Arc<dyn LocalMachine>> {
        self.local().filter(|l| owns_session(&l.machine_id(), session_id))
    }

    /// `sessionMachine` finds the machine that owns a session from its id
    /// prefix.
    pub(crate) async fn session_machine(self: &Arc<Self>, session_id: &str) -> Result<aide_peer::Machine> {
        let parts: Vec<&str> = session_id.splitn(3, '_').collect();
        if parts.len() != 3 || parts[0] != "s" {
            return Err(bad_session_id());
        }
        let machines = self.machines().await?;
        for n in machines {
            if owns_session(&n.machine_id, session_id) {
                let c = self.relay().await?;
                let name = n.machine_name.clone();
                return c
                    .machine(&n.machine_id, MACHINE_WITHIN)
                    .await
                    .map_err(|e| unreached(e, |w| format!("{name} is unreachable: {w}")));
            }
        }
        Err(session_no_machine())
    }

    /// `localSession`, else `sessionMachine`: where a session's calls go.
    pub(crate) async fn reach_session(self: &Arc<Self>, session_id: &str) -> Result<crate::features::Target> {
        if let Some(l) = self.local_session(session_id) {
            return Ok(crate::features::Target::Local(l));
        }
        Ok(crate::features::Target::Remote(self.session_machine(session_id).await?))
    }

    /// `StreamSessionEvents`.
    pub async fn stream_session_events(
        self: &Arc<Self>,
        req: StreamSessionEventsRequest,
        tx: Sender<SessionEvent>,
    ) -> Result<()> {
        let ask = StreamEventsRequest {
            session_id: req.session_id.clone(),
            after_seq: req.after_seq,
            follow: req.follow,
            partial: req.partial,
            view: req.view,
            ..Default::default()
        };
        if let Some(l) = self.local_session(&req.session_id) {
            return l.stream_events(ask, tx).await;
        }
        let n = self.session_machine(&req.session_id).await?;
        let basic = req.view.as_known() == Some(EventView::EVENT_VIEW_BASIC); // a machine from before views sends events whole
        let mut stream = n.session().stream_events(ask).await?;
        while let Some(m) = stream.message::<SessionEvent>().await? {
            let e = m.to_owned_message();
            tx.send(if basic { basic_event(e) } else { e }).await?;
        }
        Ok(())
    }

    /// `ListSessionEvents` pages through a session's events on its machine.
    pub async fn list_session_events(self: &Arc<Self>, req: ListEventsRequest) -> Result<ListEventsResponse> {
        if let Some(l) = self.local_session(&req.session_id) {
            return l.list_events(req).await;
        }
        let n = self.session_machine(&req.session_id).await?;
        let basic = req.view.as_known() == Some(EventView::EVENT_VIEW_BASIC);
        let mut res = n.session().list_events(req).await?.into_owned();
        if basic {
            res.events = std::mem::take(&mut res.events).into_iter().map(basic_event).collect();
        }
        Ok(res)
    }

    /// `written` keeps in the replica what a change to another machine's
    /// session returned, and passes it on.
    fn written(&self, id: &str, s: Result<Session>) -> Result<Session> {
        if let Ok(s) = &s {
            self.rep.session_written(id, Some(s), false);
        }
        s
    }

    /// `SetSessionMode` changes a session's mode on its machine (工单 #170).
    pub async fn set_session_mode(self: &Arc<Self>, req: SetSessionModeRequest) -> Result<Session> {
        let id = req.session_id.clone();
        change!(self, &id, set_session_mode(req))
    }

    /// `SetSessionModel` changes a session's model and reasoning effort on
    /// its machine (工单 #296).
    pub async fn set_session_model(self: &Arc<Self>, req: SetSessionModelRequest) -> Result<Session> {
        let id = req.session_id.clone();
        change!(self, &id, set_session_model(req))
    }

    /// `ReadAttachment` gives back a file a session keeps, from its machine
    /// (工单 #156). A machine too old for it says Unimplemented: the apps
    /// then show the file by its name, as before.
    pub async fn read_attachment(self: &Arc<Self>, req: ReadAttachmentRequest) -> Result<ReadAttachmentResponse> {
        let id = req.session_id.clone();
        on_session!(self, &id, read_attachment(req))
    }

    /// `ReadToolOutput` streams a tool's whole output from its session's
    /// machine. One from before ReadToolOutput gives it as the event at
    /// req.seq recorded it (its first 16 KiB).
    pub async fn read_tool_output(
        self: &Arc<Self>,
        req: LocalReadToolOutputRequest,
        tx: Sender<ToolOutputChunk>,
    ) -> Result<()> {
        let ask = ReadToolOutputRequest {
            session_id: req.session_id.clone(),
            call_id: req.call_id.clone(),
            ..Default::default()
        };
        if let Some(l) = self.local_session(&req.session_id) {
            return l.read_tool_output(ask, tx).await;
        }
        let n = self.session_machine(&req.session_id).await?;
        let end = async {
            let mut stream = n.session().read_tool_output(ask).await?;
            while let Some(m) = stream.message::<ToolOutputChunk>().await? {
                tx.send(m.to_owned_message()).await?;
            }
            Ok::<(), Error>(())
        }
        .await;
        match end {
            Err(e) if e.code == ErrorCode::Unimplemented && req.seq != 0 => {}
            end => return end,
        }
        let res = n
            .session()
            .list_events(ListEventsRequest {
                session_id: req.session_id.clone(),
                after_seq: req.seq - 1,
                limit: 1,
                ..Default::default()
            })
            .await?
            .into_owned();
        for e in res.events {
            if let Some(EventKind::ToolResult(r)) = e.kind
                && r.call_id == req.call_id
            {
                let size = r.summary.len() as u64;
                return tx.send(ToolOutputChunk { data: r.summary.into_bytes(), size, ..Default::default() }).await;
            }
        }
        Err(Error::new(ErrorCode::NotFound, format!("no output of {} at {}", req.call_id, req.seq)))
    }

    /// `StartSession` starts a session on a machine as the owner: this
    /// device's own in process, another end to end.
    pub async fn start_session(self: &Arc<Self>, machine_id: &str, req: StartSessionRequest) -> Result<Session> {
        if let Some(l) = self.local().filter(|l| l.machine_id() == machine_id) {
            return Ok(l.start_session(req).await?.session.into_option().unwrap_or_default());
        }
        let n = self.machine_client(machine_id).await?;
        let s = n.session().start_session(req).await?.into_owned().session.into_option().unwrap_or_default();
        let id = s.session_id.clone();
        self.written(&id, Ok(s))
    }

    /// `SendMessage` sends a message to a session the owner started.
    pub async fn send_message(self: &Arc<Self>, id: &str, text: &str, atts: Vec<Attachment>) -> Result<Session> {
        self.send_message_with_request(SendMessageRequest {
            session_id: id.into(),
            text: text.into(),
            attachments: atts,
            ..Default::default()
        })
        .await
    }

    /// `SendMessageWithRequest` sends a message with an optional
    /// weak-network deduplication id and sequence (工单 #115), into the
    /// running turn or the next one (工单 #302).
    pub async fn send_message_with_request(self: &Arc<Self>, req: SendMessageRequest) -> Result<Session> {
        let id = req.session_id.clone();
        if let Some(l) = self.local_session(&id) {
            return Ok(l.send_message(req).await?.session.into_option().unwrap_or_default());
        }
        let n = self.session_machine(&id).await?;
        let s = n.session().send_message(req).await?.into_owned().session.into_option().unwrap_or_default();
        self.written(&id, Ok(s))
    }

    pub async fn interrupt_session(self: &Arc<Self>, id: &str) -> Result<Session> {
        let req = InterruptSessionRequest { session_id: id.into(), ..Default::default() };
        change!(self, id, interrupt_session(req))
    }

    pub async fn archive_session(self: &Arc<Self>, id: &str) -> Result<Session> {
        let req = ArchiveSessionRequest { session_id: id.into(), ..Default::default() };
        change!(self, id, archive_session(req))
    }

    pub async fn unarchive_session(self: &Arc<Self>, id: &str) -> Result<Session> {
        let req = UnarchiveSessionRequest { session_id: id.into(), ..Default::default() };
        change!(self, id, unarchive_session(req))
    }

    /// `DeleteSession` deletes a session for good on its machine.
    pub async fn delete_session(self: &Arc<Self>, id: &str) -> Result<()> {
        let req = DeleteSessionRequest { session_id: id.into(), ..Default::default() };
        if let Some(l) = self.local_session(id) {
            return l.delete_session(req).await.map(|_| ());
        }
        let n = self.session_machine(id).await?;
        n.session().delete_session(req).await?;
        self.rep.session_written(id, None, true);
        Ok(())
    }

    /// `RenameSession` changes a session's title on its machine.
    pub async fn rename_session(self: &Arc<Self>, id: &str, title: &str) -> Result<Session> {
        let req = RenameSessionRequest { session_id: id.into(), title: title.into(), ..Default::default() };
        change!(self, id, rename_session(req))
    }

    /// `RollbackSession` rolls a session back to an earlier turn on its
    /// machine: turn, or the turn the message at message_seq began (工单
    /// #248).
    pub async fn rollback_session(self: &Arc<Self>, req: RollbackSessionRequest) -> Result<Session> {
        let id = req.session_id.clone();
        change!(self, &id, rollback_session(req))
    }

    /// `PreviewSessionRollback` asks a session's machine what rolling it
    /// back would do to its files (工单 #310).
    pub async fn preview_session_rollback(self: &Arc<Self>, req: PreviewRollbackRequest) -> Result<RollbackPreview> {
        let id = req.session_id.clone();
        on_session!(self, &id, preview_rollback(req))
    }

    /// `ForkSession` starts a session from an earlier turn of another, on
    /// that session's machine.
    pub async fn fork_session(self: &Arc<Self>, req: ForkSessionRequest) -> Result<Session> {
        let id = req.session_id.clone();
        if let Some(l) = self.local_session(&id) {
            return l.fork_session(req).await;
        }
        let n = self.session_machine(&id).await?;
        let s = n.session().fork_session(req).await?.into_owned();
        let new = s.session_id.clone();
        self.written(&new, Ok(s))
    }

    /// Starts a side chat beside a session, on that session's machine. It is
    /// none of the sessions this device keeps.
    pub async fn start_side_chat(self: &Arc<Self>, req: StartSideChatRequest) -> Result<Session> {
        let id = req.session_id.clone();
        on_session!(self, &id, start_side_chat(req))
    }

    /// The side chat beside a session.
    pub async fn get_side_chat(self: &Arc<Self>, req: GetSideChatRequest) -> Result<GetSideChatResponse> {
        let id = req.session_id.clone();
        on_session!(self, &id, get_side_chat(req))
    }

    /// `ListSessionCheckpoints` returns a session's hidden git ref
    /// checkpoints.
    pub async fn list_session_checkpoints(self: &Arc<Self>, id: &str) -> Result<ListCheckpointsResponse> {
        on_session!(self, id, list_checkpoints(ListCheckpointsRequest { session_id: id.into(), ..Default::default() }))
    }

    /// `ClearSessionCheckpoints` removes hidden git ref checkpoints for a
    /// session.
    pub async fn clear_session_checkpoints(
        self: &Arc<Self>,
        id: &str,
        keep_latest: u32,
    ) -> Result<ClearCheckpointsResponse> {
        on_session!(
            self,
            id,
            clear_checkpoints(ClearCheckpointsRequest { session_id: id.into(), keep_latest, ..Default::default() })
        )
    }

    /// `MarkSessionSeen` records on a session's machine what the owner has
    /// seen of it.
    pub async fn mark_session_seen(self: &Arc<Self>, req: MarkSessionSeenRequest) -> Result<Session> {
        let id = req.session_id.clone();
        change!(self, &id, mark_session_seen(req))
    }

    /// `SetSessionPinned` pins a session, or unpins it, on its machine
    /// (工单 #295).
    pub async fn set_session_pinned(self: &Arc<Self>, req: SetSessionPinnedRequest) -> Result<Session> {
        let id = req.session_id.clone();
        change!(self, &id, set_session_pinned(req))
    }

    /// `SetInterruptionDismissed` puts away what a session's last turn left
    /// broken off, or brings it back, on its machine (工单 #306).
    pub async fn set_interruption_dismissed(self: &Arc<Self>, req: SetInterruptionDismissedRequest) -> Result<Session> {
        let id = req.session_id.clone();
        change!(self, &id, set_interruption_dismissed(req))
    }

    /// `SetSessionLater` puts a session off until a time, or takes that
    /// back, on its machine.
    pub async fn set_session_later(self: &Arc<Self>, req: SetSessionLaterRequest) -> Result<Session> {
        let id = req.session_id.clone();
        change!(self, &id, set_session_later(req))
    }

    /// `SetSessionDraft` keeps on a session's machine the words the owner
    /// is writing to it (工单 #296).
    pub async fn set_session_draft(self: &Arc<Self>, req: SetSessionDraftRequest) -> Result<Session> {
        let id = req.session_id.clone();
        change!(self, &id, set_session_draft(req))
    }

    /// `AnswerQuestion` answers a session's question as the owner.
    pub async fn answer_question(self: &Arc<Self>, req: AnswerQuestionRequest) -> Result<Session> {
        let id = req.session_id.clone();
        change!(self, &id, answer_question(req))
    }

    pub async fn get_diff(self: &Arc<Self>, req: GetDiffRequest) -> Result<GetDiffResponse> {
        let id = req.session_id.clone();
        on_session!(self, &id, get_diff(req))
    }

    /// `GetSessionInsights` reviews a session (docs/session-insights.md),
    /// as the owner.
    pub async fn get_session_insights(self: &Arc<Self>, id: &str) -> Result<SessionInsights> {
        on_session!(
            self,
            id,
            get_session_insights(GetSessionInsightsRequest { session_id: id.into(), ..Default::default() })
        )
    }

    /// `GetSessionPullRequest` reads a session's pull request on GitHub with
    /// its machine's gh (docs/pull-requests.md), as the owner.
    pub async fn get_session_pull_request(
        self: &Arc<Self>,
        req: GetSessionPullRequestRequest,
    ) -> Result<SessionPullRequest> {
        let id = req.session_id.clone();
        on_session!(self, &id, get_session_pull_request(req))
    }

    /// `PushSession` pushes a session's branch to its repository's remote,
    /// as the owner asked.
    pub async fn push_session(self: &Arc<Self>, id: &str) -> Result<PushSessionResponse> {
        on_session!(self, id, push_session(PushSessionRequest { session_id: id.into(), ..Default::default() }))
    }

    pub async fn set_session_auto_allow(self: &Arc<Self>, req: SetSessionAutoAllowRequest) -> Result<Session> {
        let id = req.session_id.clone();
        change!(self, &id, set_session_auto_allow(req))
    }

    pub async fn rescue_session(self: &Arc<Self>, req: RescueSessionRequest) -> Result<Session> {
        let id = req.session_id.clone();
        if let Some(l) = self.local_session(&id) {
            return l.rescue_session(req).await;
        }
        let n = self.session_machine(&id).await?;
        let s = n.session().rescue_session(req).await?.into_owned();
        let new = s.session_id.clone();
        self.written(&new, Ok(s))
    }

    pub async fn warm_session_cache(self: &Arc<Self>, req: WarmSessionCacheRequest) -> Result<Session> {
        let id = req.session_id.clone();
        change!(self, &id, warm_session_cache(req))
    }

    pub async fn set_session_auto_warmup(self: &Arc<Self>, req: SetSessionAutoWarmupRequest) -> Result<Session> {
        let id = req.session_id.clone();
        change!(self, &id, set_session_auto_warmup(req))
    }

    pub async fn get_session_stats(self: &Arc<Self>, id: &str) -> Result<AntigravitySessionStats> {
        on_session!(self, id, get_session_stats(GetSessionStatsRequest { session_id: id.into(), ..Default::default() }))
    }

    // Inbound webhooks into a room, on its host (工单 #281 A).

    pub async fn list_hooks(self: &Arc<Self>, req: LocalListHooksRequest) -> Result<ListHooksResponse> {
        let ask = ListHooksRequest { room_id: req.room_id, ..Default::default() };
        let t = self.on_machine(&req.machine_id).await?;
        crate::features::call!(t, admin, list_hooks, ask)
    }

    pub async fn create_hook(self: &Arc<Self>, req: CreateHookRequest) -> Result<HookSecret> {
        let r: MachineCreateHookRequest = req.hook.into_option().unwrap_or_default();
        let t = self.on_machine(&req.machine_id).await?;
        crate::features::call!(t, admin, create_hook, r)
    }

    pub async fn renew_hook_secret(self: &Arc<Self>, req: HookRef) -> Result<HookSecret> {
        let ask = MachineHookRef { hook_id: req.hook_id, ..Default::default() };
        let t = self.on_machine(&req.machine_id).await?;
        crate::features::call!(t, admin, renew_hook_secret, ask)
    }

    pub async fn delete_hook(self: &Arc<Self>, req: HookRef) -> Result<DeleteHookResponse> {
        let ask = MachineHookRef { hook_id: req.hook_id, ..Default::default() };
        let t = self.on_machine(&req.machine_id).await?;
        crate::features::call!(t, admin, delete_hook, ask)
    }

    pub async fn test_hook(self: &Arc<Self>, req: HookRef) -> Result<TestHookResult> {
        let ask = MachineHookRef { hook_id: req.hook_id, ..Default::default() };
        let t = self.on_machine(&req.machine_id).await?;
        crate::features::call!(t, admin, test_hook, ask)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aide_proto::aide::session::v1::SessionStatus;
    use buffa::MessageField;
    use buffa_types::google::protobuf::Timestamp;

    fn at(id: &str, minute: i64, status: SessionStatus) -> Session {
        Session {
            session_id: id.into(),
            status: status.into(),
            updated_at: MessageField::some(Timestamp { seconds: 1_000_000 + minute * 60, ..Default::default() }),
            ..Default::default()
        }
    }

    fn ids(s: &[Session]) -> Vec<&str> {
        s.iter().map(|s| s.session_id.as_str()).collect()
    }

    /// TestOnePageAcrossMachines: the machines' pages merge into the newest
    /// limit across them, the unsettled ones beyond it come along on a first
    /// page, and the next page starts just past the last one kept.
    #[test]
    fn one_page_across_machines() {
        let idle = SessionStatus::SESSION_STATUS_IDLE;
        let waiting = SessionStatus::SESSION_STATUS_WAITING_INPUT;
        // Two machines' first pages of three.
        let a = vec![at("a9", 9, idle), at("a7", 7, idle), at("a1", 1, waiting)];
        let b = vec![at("b8", 8, idle), at("b6", 6, idle), at("b5", 5, idle)];
        let all: Vec<Session> = a.into_iter().chain(b).collect();

        let (page, next) = one_page(all.clone(), 3, None, false);
        assert_eq!(ids(&page), ["a9", "b8", "a7", "a1"]);
        let next = next.expect("no next page");
        assert_eq!(next.session_id, "a7");

        // The second page: each machine's newest past the cursor.
        let (page, next2) = one_page(all.clone(), 3, Some(&next), false);
        assert_eq!(ids(&page), ["b6", "b5", "a1"]);
        assert!(next2.is_none(), "a last page says where a next starts");

        // A page of all of them has no next, unless a machine has more.
        let (page, next) = one_page(all.clone(), 10, None, false);
        assert_eq!(page.len(), 6);
        assert!(next.is_none());
        let (_, next) = one_page(all, 10, None, true);
        assert_eq!(next.expect("a machine with more").session_id, "a1");
    }
}
