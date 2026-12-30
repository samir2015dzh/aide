//! Continue On (工单 #250, docs/continue-on.md). This device
//! moves a session from its machine to another, carrying the snapshot and
//! the events between them over its own connections to each, through the
//! relay (this device's own machine in process): the machines are never in
//! touch, and nothing is kept on this device but the one piece passing
//! through.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aide_peer::Machine;
use aide_proto::aide::local::v1 as lv1;
use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::machine::v1::__buffa::oneof::continue_chunk::Kind;
use aide_proto::aide::session::v1::Session;
use connectrpc::ErrorCode;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use aide_session::call::while_called;

use crate::localmachine::LocalMachine;
use crate::owner::{K_PENDING_CONTINUES, Owner};
use crate::{Error, Result, go_text};

/// What hears how a move goes.
pub type Progress<'a> = &'a (dyn Fn(lv1::ContinueSessionOnProgress) + Send + Sync);

/// `continueEnd`: one machine of a move, this device's own (`localEnd`) or
/// another over this device's connection to it (`relayEnd`).
#[derive(Clone)]
pub(crate) enum End {
    Local(Arc<dyn LocalMachine>),
    Relay(Machine),
}

/// `olderForContinue`: a machine that does not know a move's calls says so
/// in words.
fn older_for_continue<T>(r: Result<T>) -> Result<T> {
    match r {
        Err(e) if e.code == ErrorCode::Unimplemented => Err(aide_peer::reason::new(
            ErrorCode::Unimplemented,
            "machine_older",
            "Aide on this machine is older and can't move sessions: update it there, then try again",
            &[],
        )),
        r => r,
    }
}

impl End {
    async fn prepare(&self, r: mv1::PrepareContinueRequest) -> Result<mv1::PrepareContinueResponse> {
        match self {
            End::Local(l) => l.prepare_continue(r).await,
            End::Relay(n) => older_for_continue(n.admin().prepare_continue(r).await.map(|x| x.into_owned())),
        }
    }

    async fn check(&self, r: mv1::CheckContinueRequest) -> Result<mv1::CheckContinueResponse> {
        match self {
            End::Local(l) => l.check_continue(r).await,
            End::Relay(n) => older_for_continue(n.admin().check_continue(r).await.map(|x| x.into_owned())),
        }
    }

    /// The snapshot and events, each piece sent on out as it comes (a
    /// closed out ends it).
    async fn read(&self, r: mv1::ReadContinueBundleRequest, out: mpsc::Sender<mv1::ContinueChunk>) -> Result<()> {
        match self {
            End::Local(l) => l.read_continue_bundle(r, out).await,
            End::Relay(n) => {
                let mut stream = n.admin().read_continue_bundle(r).await?;
                while let Some(m) = stream.message::<mv1::ContinueChunk>().await? {
                    if out.send(m.to_owned_message()).await.is_err() {
                        return Err(Error::new(ErrorCode::Canceled, "context canceled"));
                    }
                }
                Ok(())
            }
        }
    }

    /// Makes a session of the pieces, as they come: an error cuts it short
    /// (the machine undoes what it began), the channel's end is all.
    async fn receive(
        &self,
        mut pieces: mpsc::Receiver<Result<mv1::ContinueChunk>>,
    ) -> Result<mv1::ReceiveContinueResponse> {
        let n = match self {
            End::Local(l) => return l.receive_continue(pieces).await,
            End::Relay(n) => n,
        };
        let (tx, rx) = mpsc::channel::<mv1::ContinueChunk>(1);
        let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|c| (c, rx)) });
        let pump = async move {
            while let Some(p) = pieces.recv().await {
                match p {
                    Ok(c) => {
                        if tx.send(c).await.is_err() {
                            break; // its error comes with the answer
                        }
                    }
                    Err(e) => return Some(e),
                }
            }
            None // all sent: the stream ends
        };
        let admin = n.admin();
        let call = older_for_continue_call(admin.receive_continue(stream));
        tokio::pin!(call, pump);
        tokio::select! {
            r = &mut call => r,
            cut = &mut pump => match cut {
                // Cut short: the call goes, and with it the stream, which
                // the machine takes for a move abandoned.
                Some(e) => Err(e),
                None => call.await,
            },
        }
    }

    async fn finish(&self, r: mv1::FinishContinueRequest) -> Result<mv1::FinishContinueResponse> {
        match self {
            End::Local(l) => l.finish_continue(r).await,
            End::Relay(n) => Ok(n.admin().finish_continue(r).await?.into_owned()),
        }
    }

    async fn abort(&self, r: mv1::AbortContinueRequest) -> Result<mv1::AbortContinueResponse> {
        match self {
            End::Local(l) => l.abort_continue(r).await,
            End::Relay(n) => Ok(n.admin().abort_continue(r).await?.into_owned()),
        }
    }

    fn remote(&self) -> bool {
        matches!(self, End::Relay(_))
    }
}

async fn older_for_continue_call<F, V>(call: F) -> Result<mv1::ReceiveContinueResponse>
where
    F: Future<Output = std::result::Result<connectrpc::client::UnaryResponse<buffa::view::OwnedView<V>>, Error>>,
    V: buffa::view::MessageView<'static, Owned = mv1::ReceiveContinueResponse>,
{
    older_for_continue(call.await.map(|r| r.into_owned()))
}

/// `errText` is an error's message without the code before it.
pub(crate) fn err_text(e: &Error) -> String {
    e.message.clone().unwrap_or_default()
}

/// `pendingContinue` is a move the session's machine was not told the end
/// of: that it went on as to_session, or (to_session "") whether it did,
/// which the other machine says once it can be asked.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct PendingContinue {
    pub id: String,
    pub session: String,
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub to_session: String,
}

/// `pendingMu`: one change to the moves pending at a time (in Go, one for
/// the process, whichever profile).
static PENDING_MU: Mutex<()> = Mutex::new(());

impl Owner {
    /// `continueEnd` is machine_id as an end of a move.
    pub(crate) async fn continue_end(self: &Arc<Self>, machine_id: &str) -> Result<End> {
        if let Some(l) = self.local().filter(|l| l.machine_id() == machine_id) {
            return Ok(End::Local(l));
        }
        Ok(End::Relay(self.machine_client(machine_id).await?))
    }

    /// `continueMachines` are the machine of session id and all the
    /// owner's machines.
    async fn continue_machines(self: &Arc<Self>, id: &str) -> Result<(lv1::Machine, Vec<lv1::Machine>)> {
        // onlyMachine: a device that is only a machine of its owner.
        if !self.initialized() && self.machine_only() {
            return Err(aide_peer::reason::new(
                ErrorCode::FailedPrecondition,
                "continue_no_owner",
                "this Mac is only a machine of its owner: move sessions from one of the owner's devices",
                &[],
            ));
        }
        let parts: Vec<&str> = id.splitn(3, '_').collect();
        if parts.len() != 3 || parts[0] != "s" {
            return Err(crate::sessions::bad_session_id());
        }
        let all = self.machines().await?;
        match all.iter().find(|m| crate::replica::owns_session(&m.machine_id, id)) {
            Some(m) => Ok((m.clone(), all)),
            None => Err(crate::sessions::session_no_machine()),
        }
    }

    /// `ListContinueTargets` says on which of the owner's other machines
    /// session id could go on, and why not on the others.
    pub async fn list_continue_targets(self: &Arc<Self>, id: &str) -> Result<lv1::ListContinueTargetsResponse> {
        let (from, all) = self.continue_machines(id).await?;
        let mut res = lv1::ListContinueTargetsResponse::default();
        let mut prep = mv1::PrepareContinueResponse::default();
        if !from.online {
            (res.refused, res.refused_code) = (format!("{} is offline", from.machine_name), "offline".into());
        } else {
            match self.continue_end(&from.machine_id).await {
                Err(e) => (res.refused, res.refused_code) = (go_text(&e), "offline".into()),
                Ok(src) => {
                    let r = mv1::PrepareContinueRequest {
                        session_id: id.to_string(),
                        check_only: true,
                        ..Default::default()
                    };
                    match src.prepare(r).await {
                        Err(e) => {
                            (res.refused, res.refused_code) = (err_text(&e), or(reason_of(&e), "continue_refused"))
                        }
                        Ok(p) => {
                            res.busy = p.busy;
                            prep = p;
                        }
                    }
                }
            }
        }
        let mut tasks = tokio::task::JoinSet::new();
        for m in &all {
            if m.machine_id == from.machine_id {
                continue;
            }
            let mut t = lv1::ContinueTarget {
                machine_id: m.machine_id.clone(),
                machine_name: m.machine_name.clone(),
                ..Default::default()
            };
            if !res.refused.is_empty() {
                (t.reason, t.code) = (res.refused.clone(), res.refused_code.clone());
            } else if !m.online {
                (t.reason, t.code) = (format!("{} is offline", m.machine_name), "offline".into());
            } else {
                let o = self.clone();
                let ask = mv1::CheckContinueRequest {
                    project: prep.project.clone(),
                    agent: prep.agent.clone(),
                    ..Default::default()
                };
                tasks.spawn(async move {
                    let r = tokio::time::timeout(Duration::from_secs(15), async {
                        let to = o.continue_end(&t.machine_id).await?;
                        to.check(ask).await
                    })
                    .await
                    .unwrap_or_else(|_| Err(Error::new(ErrorCode::DeadlineExceeded, "context deadline exceeded")));
                    match r {
                        Err(e) => (t.reason, t.code) = (err_text(&e), or(reason_of(&e), "unreachable")),
                        Ok(_) => t.available = true,
                    }
                    t
                });
                continue;
            }
            res.targets.push(t);
        }
        while let Some(t) = tasks.join_next().await {
            if let Ok(t) = t {
                res.targets.push(t);
            }
        }
        res.targets.sort_by(|a, b| a.machine_name.cmp(&b.machine_name));
        Ok(res)
    }

    /// `ContinueSessionOn` moves session id to machine to (工单 #250): the
    /// session's machine freezes it (its turn ended first, or interrupted),
    /// snapshots its worktree; the snapshot and its events go to the other
    /// machine, which makes a session of its own of them; the first is then
    /// archived, pointing to it. Cut short before the other machine made
    /// it (the caller gone among it: the owner called it off), both undo
    /// what they began and the session goes on where it was.
    /// progress hears how it goes.
    pub async fn continue_session_on(
        self: &Arc<Self>,
        id: &str,
        to: &str,
        interrupt: bool,
        progress: Progress<'_>,
    ) -> Result<Session> {
        let (from, all) = self.continue_machines(id).await?;
        let Some(target) = all.iter().find(|m| m.machine_id == to || m.machine_name == to).cloned() else {
            return Err(Error::new(ErrorCode::NotFound, format!("no machine {}", aide_base::goquote::quote(to))));
        };
        if target.machine_id == from.machine_id {
            return Err(aide_peer::reason::new(
                ErrorCode::InvalidArgument,
                "continue_same_machine",
                "the session is on that machine already",
                &[],
            ));
        }
        let src = self.continue_end(&from.machine_id).await?;
        let dst = self.continue_end(&target.machine_id).await?;
        let check = src
            .prepare(mv1::PrepareContinueRequest { session_id: id.to_string(), check_only: true, ..Default::default() })
            .await?;
        let there = dst
            .check(mv1::CheckContinueRequest {
                project: check.project.clone(),
                agent: check.agent.clone(),
                commits: check.commits.clone(),
                ..Default::default()
            })
            .await?;
        let cid = format!("c_{}", crate::ulid::make().to_lowercase());
        let stage = if check.busy && !interrupt { "waiting" } else { "preparing" };
        progress(lv1::ContinueSessionOnProgress { stage: stage.into(), ..Default::default() });
        let prepared = while_called(src.prepare(mv1::PrepareContinueRequest {
            session_id: id.to_string(),
            continue_id: cid.clone(),
            interrupt,
            ..Default::default()
        }))
        .await;
        if let Err(e) = prepared {
            // On an error it undid its own; called off, it is told to.
            if e.code == ErrorCode::Canceled {
                let _ = src.abort(mv1::AbortContinueRequest { continue_id: cid, ..Default::default() }).await;
            }
            return Err(e);
        }
        self.info(
            "moving a session",
            &[
                ("session", id.to_string()),
                ("from", from.machine_name.clone()),
                ("to", target.machine_name.clone()),
                ("continue", cid.clone()),
            ],
        );
        let req =
            mv1::ReadContinueBundleRequest { continue_id: cid.clone(), have: there.have.clone(), ..Default::default() };
        let carried = while_called(carry_continue(
            &src,
            &dst,
            req,
            &there.project_id,
            &from.machine_name,
            &target.machine_name,
            None,
            progress,
        ))
        .await;
        let made = match carried {
            Ok(made) => {
                if dst.remote() {
                    self.rep.session_written(&made.session_id, Some(&made), false);
                }
                made
            }
            Err(err) => {
                // Made there all the same (only its answer was lost)? Then
                // it is done.
                let ab = dst.abort(mv1::AbortContinueRequest { continue_id: cid.clone(), ..Default::default() }).await;
                match ab {
                    Ok(ab) if !ab.session_id.is_empty() => Session {
                        session_id: ab.session_id,
                        machine_id: target.machine_id.clone(),
                        ..Default::default()
                    },
                    Err(_) => {
                        // Unknown: settled once it can be asked.
                        self.add_pending_continue(PendingContinue {
                            id: cid,
                            session: id.to_string(),
                            from: from.machine_id.clone(),
                            to: target.machine_id.clone(),
                            to_session: String::new(),
                        });
                        return Err(err);
                    }
                    Ok(_) => {
                        let _ = src.abort(mv1::AbortContinueRequest { continue_id: cid, ..Default::default() }).await;
                        return Err(err);
                    }
                }
            }
        };
        progress(lv1::ContinueSessionOnProgress {
            stage: "finishing".into(),
            session: buffa::MessageField::some(made.clone()),
            ..Default::default()
        });
        let p = PendingContinue {
            id: cid,
            session: id.to_string(),
            from: from.machine_id.clone(),
            to: target.machine_id.clone(),
            to_session: made.session_id.clone(),
        };
        if let Err(e) = self.finish_continue(&src, &p).await {
            self.warn(
                "the moved session's machine is told later",
                &[("session", id.to_string()), ("err", go_text(&e))],
            );
            self.add_pending_continue(p);
        }
        Ok(made)
    }

    /// `continueSessionWithHandoff` moves session id to machine to_machine
    /// as Continue On does, the other machine taking it up with
    /// target_agent (and model) and the summary: no
    /// progress, never interrupting, and a move cut short undone at the
    /// session's machine only.
    pub(crate) async fn continue_session_with_handoff(
        self: &Arc<Self>,
        id: &str,
        to_machine: &str,
        target_agent: &str,
        target_model: &str,
        summary: &aide_proto::aide::session::v1::HandoffSummary,
    ) -> Result<Session> {
        let (from, all) = self.continue_machines(id).await?;
        let Some(target) = all.iter().find(|m| m.machine_id == to_machine || m.machine_name == to_machine).cloned()
        else {
            return Err(Error::new(
                ErrorCode::NotFound,
                format!("no machine {}", aide_base::goquote::quote(to_machine)),
            ));
        };
        let src = self.continue_end(&from.machine_id).await?;
        let dst = self.continue_end(&target.machine_id).await?;
        let check = src
            .prepare(mv1::PrepareContinueRequest { session_id: id.to_string(), check_only: true, ..Default::default() })
            .await?;
        // The other machine must have target_agent, not necessarily the
        // session's.
        let there = dst
            .check(mv1::CheckContinueRequest {
                project: check.project.clone(),
                agent: target_agent.to_string(),
                commits: check.commits.clone(),
                ..Default::default()
            })
            .await?;
        let cid = format!("c_{}", crate::ulid::make().to_lowercase());
        src.prepare(mv1::PrepareContinueRequest {
            session_id: id.to_string(),
            continue_id: cid.clone(),
            ..Default::default()
        })
        .await?;
        let req =
            mv1::ReadContinueBundleRequest { continue_id: cid.clone(), have: there.have.clone(), ..Default::default() };
        let ho = Handoff { agent: target_agent.to_string(), model: target_model.to_string(), summary: summary.clone() };
        let carried = carry_continue(
            &src,
            &dst,
            req,
            &there.project_id,
            &from.machine_name,
            &target.machine_name,
            Some(&ho),
            &|_| {},
        )
        .await;
        let made = match carried {
            Ok(made) => made,
            Err(err) => {
                let _ = src.abort(mv1::AbortContinueRequest { continue_id: cid, ..Default::default() }).await;
                return Err(err);
            }
        };
        if dst.remote() {
            self.rep.session_written(&made.session_id, Some(&made), false);
        }
        let p = PendingContinue {
            id: cid,
            session: id.to_string(),
            from: from.machine_id.clone(),
            to: target.machine_id.clone(),
            to_session: made.session_id.clone(),
        };
        if self.finish_continue(&src, &p).await.is_err() {
            self.add_pending_continue(p);
        }
        Ok(made)
    }

    /// The moves pending, as kept (`pendingContinues`): None for none kept
    /// (Go's nil, kept as `null`).
    pub(crate) fn pending_continues(&self) -> Option<Vec<PendingContinue>> {
        let b = self.st.get_or_empty(K_PENDING_CONTINUES);
        if b.is_empty() {
            return None;
        }
        serde_json::from_slice::<Option<Vec<PendingContinue>>>(&b).ok().flatten()
    }

    /// `addPendingContinue` keeps p, in place of a move of its id.
    pub(crate) fn add_pending_continue(&self, p: PendingContinue) {
        let _g = PENDING_MU.lock().unwrap();
        let mut ps = self.pending_continues().unwrap_or_default();
        ps.retain(|q| q.id != p.id);
        ps.push(p);
        let b = serde_json::to_vec(&ps).unwrap_or_default();
        if let Err(e) = self.st.set(K_PENDING_CONTINUES, &b) {
            self.warn("storing a move to finish later", &[("err", go_text(&e))]);
        }
    }

    /// `dropPendingContinue`.
    pub(crate) fn drop_pending_continue(&self, id: &str) {
        let _g = PENDING_MU.lock().unwrap();
        let ps = self.pending_continues().map(|mut ps| {
            ps.retain(|q| q.id != id);
            ps
        });
        let b = serde_json::to_vec(&ps).unwrap_or_default();
        let _ = self.st.set(K_PENDING_CONTINUES, &b);
    }

    /// `finishContinue` tells the session's machine the end of a move: it
    /// archives the session, pointing to where it went on.
    async fn finish_continue(&self, src: &End, p: &PendingContinue) -> Result<()> {
        let req = mv1::FinishContinueRequest {
            continue_id: p.id.clone(),
            session_id: p.session.clone(),
            to_session_id: p.to_session.clone(),
            to_machine_id: p.to.clone(),
            ..Default::default()
        };
        let res = tokio::time::timeout(Duration::from_secs(60), src.finish(req))
            .await
            .unwrap_or_else(|_| Err(Error::new(ErrorCode::DeadlineExceeded, "context deadline exceeded")))?;
        if src.remote() {
            self.rep.session_written(&p.session, res.session.as_option(), false);
        }
        Ok(())
    }

    /// `settleContinues` tells the machines the ends of the moves they were
    /// not told, as they come back (the session's machine archives it,
    /// idempotently), every 10 s until ctx ends.
    pub(crate) async fn settle_continues(self: &Arc<Self>, ctx: CancellationToken) {
        loop {
            tokio::select! {
                _ = ctx.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_secs(10)) => {}
            }
            tokio::select! {
                _ = ctx.cancelled() => return,
                _ = self.settle_continues_once() => {}
            }
        }
    }

    /// One round of settleContinues.
    pub(crate) async fn settle_continues_once(self: &Arc<Self>) {
        for mut p in self.pending_continues().unwrap_or_default() {
            if !self.initialized() {
                break;
            }
            let Ok(src) = self.continue_end(&p.from).await else {
                continue;
            };
            if p.to_session.is_empty() {
                let Ok(dst) = self.continue_end(&p.to).await else {
                    continue;
                };
                let Ok(ab) =
                    dst.abort(mv1::AbortContinueRequest { continue_id: p.id.clone(), ..Default::default() }).await
                else {
                    continue;
                };
                if ab.session_id.is_empty() {
                    // Not made there: it goes on where it was.
                    if src
                        .abort(mv1::AbortContinueRequest { continue_id: p.id.clone(), ..Default::default() })
                        .await
                        .is_ok()
                    {
                        self.drop_pending_continue(&p.id);
                    }
                    continue;
                }
                p.to_session = ab.session_id;
                self.add_pending_continue(p.clone());
            }
            if self.finish_continue(&src, &p).await.is_ok() {
                self.info(
                    "a moved session's machine told",
                    &[("session", p.session.clone()), ("to", p.to_session.clone())],
                );
                self.drop_pending_continue(&p.id);
            }
        }
    }
}

/// `cmp.Or`.
fn or(a: String, b: &str) -> String {
    if a.is_empty() { b.to_string() } else { a }
}

/// `reason.Of`: an error's reason key, "" for none.
fn reason_of(e: &Error) -> String {
    aide_peer::reason::of(e).to_string()
}

/// The cross-engine overlay a handoff to another machine puts on a move's
/// header (工单 #266 over #250).
pub(crate) struct Handoff {
    pub agent: String,
    pub model: String,
    pub summary: aide_proto::aide::session::v1::HandoffSummary,
}

/// `carryContinue` passes the snapshot and events from src to dst, the
/// header completed with what only this device knows.
#[allow(clippy::too_many_arguments)]
async fn carry_continue(
    src: &End,
    dst: &End,
    req: mv1::ReadContinueBundleRequest,
    project_id: &str,
    from_name: &str,
    to_name: &str,
    handoff: Option<&Handoff>,
    progress: Progress<'_>,
) -> Result<Session> {
    let (raw_tx, mut raw_rx) = mpsc::channel::<mv1::ContinueChunk>(1);
    let (piece_tx, piece_rx) = mpsc::channel::<Result<mv1::ContinueChunk>>(1);
    let feed = async move {
        let read = src.read(req, raw_tx);
        tokio::pin!(read);
        let mut read_end: Option<Result<()>> = None;
        let (mut total, mut sent) = (0u64, 0u64);
        let mut told: Option<Instant> = None;
        loop {
            tokio::select! {
                r = &mut read, if read_end.is_none() => read_end = Some(r),
                c = raw_rx.recv() => {
                    let Some(mut c) = c else {
                        let r = match read_end.take() {
                            Some(r) => r,
                            None => (&mut read).await,
                        };
                        match r {
                            Err(e) => {
                                let _ = piece_tx.send(Err(e)).await;
                            }
                            Ok(()) => progress(lv1::ContinueSessionOnProgress { stage: "restoring".into(), sent, total, ..Default::default() }),
                        }
                        return; // the end of the pieces
                    };
                    match &mut c.kind {
                        Some(Kind::Header(h)) => {
                            h.project_id = project_id.to_string();
                            h.from_machine_name = from_name.to_string();
                            h.to_machine_name = to_name.to_string();
                            if let Some(ho) = handoff {
                                h.target_agent = ho.agent.clone();
                                h.target_model = ho.model.clone();
                                h.handoff = buffa::MessageField::some(ho.summary.clone());
                            }
                            total = h.bundle_size;
                            progress(lv1::ContinueSessionOnProgress { stage: "sending".into(), total, ..Default::default() });
                        }
                        Some(Kind::Bundle(b)) => {
                            sent += b.len() as u64;
                            if told.is_none_or(|t| t.elapsed() > Duration::from_millis(250)) || sent == total {
                                told = Some(Instant::now());
                                progress(lv1::ContinueSessionOnProgress { stage: "sending".into(), sent, total, ..Default::default() });
                            }
                        }
                        _ => {}
                    }
                    if piece_tx.send(Ok(c)).await.is_err() {
                        return; // dst ended: the read goes
                    }
                }
            }
        }
    };
    let (res, ()) = tokio::join!(dst.receive(piece_rx), feed);
    Ok(res?.session.as_option().cloned().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The moves pending are kept as Go keeps them: JSON, to_session left
    /// out when empty, and none kept read back as none.
    #[test]
    fn pending_continues_kept_as_go_keeps_them() {
        let dir = tempfile::tempdir().unwrap();
        let o = Owner::open_profile(crate::owner::Config::new(dir.path())).unwrap();
        assert_eq!(o.pending_continues(), None);
        o.drop_pending_continue("c_x");
        assert_eq!(o.st.get_or_empty(K_PENDING_CONTINUES), b"null");
        let p = PendingContinue {
            id: "c_1".into(),
            session: "s_a_1".into(),
            from: "m_a".into(),
            to: "m_b".into(),
            to_session: "".into(),
        };
        o.add_pending_continue(p.clone());
        assert_eq!(
            String::from_utf8(o.st.get_or_empty(K_PENDING_CONTINUES)).unwrap(),
            r#"[{"id":"c_1","session":"s_a_1","from":"m_a","to":"m_b"}]"#
        );
        let mut q = p.clone();
        q.to_session = "s_b_2".into();
        o.add_pending_continue(q.clone());
        assert_eq!(o.pending_continues(), Some(vec![q]));
        o.drop_pending_continue("c_1");
        assert_eq!(o.st.get_or_empty(K_PENDING_CONTINUES), b"[]");
        assert_eq!(o.pending_continues(), Some(vec![]));
        o.close();
    }
}
