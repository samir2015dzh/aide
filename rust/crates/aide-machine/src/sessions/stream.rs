//! `sessions.go` 2997–3220 and repo.go's Push: what a session's screens
//! read of it: its events (Stream, ListEvents) and its diff, and its
//! branch pushed.

use std::sync::atomic::Ordering;

use aide_proto::aide::session::v1::{
    AgentDraft, EventView, GetDiffRequest, GetDiffResponse, ListEventsRequest, ListEventsResponse, PushSessionResponse,
    StreamEventsRequest,
};
use aide_session::machineviews::basic_event;

use super::*;
use crate::checkpoints::{snapshot_of, snapshot_read_err};
use crate::diffbinary::diff_commands;
use crate::inplacediff::{repo_of, review_err};
use crate::services_m15::Sender;
use crate::workspace::{Ctx, diff_stat, git, git_pages, git_remote};

/// `maxDiff`: the largest page of a diff.
pub(crate) const MAX_DIFF: usize = 10 << 20;

/// What a stream following a session may fall behind by before it is let
/// go.
const SUB_BUFFER: usize = 256;

/// Removes a stream's Sub when the stream ends (Go's deferred delete).
struct Unsub<'a> {
    l: &'a Live,
    n: u64,
}

impl Drop for Unsub<'_> {
    fn drop(&mut self) {
        self.l.mu.lock().unwrap().subs.remove(&self.n);
    }
}

impl Sessions {
    /// `Stream`: sends a session's events after req.after_seq, and with
    /// follow the ones it emits from then on, until its terminal status;
    /// with partial, the reply its agent is writing too (drafts).
    pub(crate) async fn stream(
        &self,
        p: &Principal,
        req: &StreamEventsRequest,
        tx: &Sender<SessionEvent>,
    ) -> Result<()> {
        let basic = req.view == EventView::EVENT_VIEW_BASIC;
        let send = |e: SessionEvent| async move { tx.send(if basic { basic_event(e) } else { e }).await };
        let (l, _) = self.find(p, &req.session_id, false)?;
        let mut sub = None;
        let mut up_to = 0;
        let mut draft = String::new();
        if req.follow
            && let Some(l) = &l
        {
            let mut st = l.mu.lock().unwrap();
            if !st.ended {
                // Else retired since it was found: what is stored is all
                // (工单 #239 S-L07).
                let (stx, srx) = tokio::sync::mpsc::channel(SUB_BUFFER);
                let n = self.next_sub.fetch_add(1, Ordering::Relaxed);
                st.subs.insert(n, Sub { tx: stx, partial: req.partial, who: p.id() });
                up_to = st.persisted_seq;
                if req.partial {
                    draft = st.draft.clone();
                }
                sub = Some((srx, n));
            }
        }
        let _unsub = match (&l, &sub) {
            (Some(l), Some((_, n))) => Some(Unsub { l, n: *n }),
            _ => None,
        };
        // Without what is live after them, the events already emitted are
        // waited for, as ListEvents does.
        if sub.is_none() {
            self.sync(WriteOp::default()).await?;
        }
        let following = sub.is_some();
        let mut last = req.after_seq;
        loop {
            let evs = self.st.events(&req.session_id, last, 500)?;
            let n = evs.len();
            for e in evs {
                if following && e.seq > up_to {
                    break;
                }
                last = e.seq;
                send(e).await?;
            }
            if n < 500 || following && last >= up_to {
                break;
            }
        }
        let Some((mut rx, _)) = sub else { return Ok(()) };
        // A stream that starts mid-reply gets the draft so far, then its
        // pieces.
        if !draft.is_empty() {
            send(event(Kind::AgentDraft(Box::new(AgentDraft { text: draft, whole: true, ..Default::default() }))))
                .await?;
        }
        loop {
            tokio::select! {
                _ = tx.closed() => return Ok(()),
                e = rx.recv() => {
                    let Some(e) = e else {
                        return Err(cerr(
                            ErrorCode::ResourceExhausted,
                            format!("event stream fell behind; resume with after_seq={last}"),
                        ));
                    };
                    if matches!(e.kind, Some(Kind::AgentDraft(_))) {
                        send(e).await?;
                        continue;
                    }
                    if e.seq <= last {
                        continue;
                    }
                    last = e.seq;
                    let end = matches!(&e.kind, Some(Kind::Status(s)) if is_terminal(s.status));
                    send(e).await?;
                    if end {
                        return Ok(());
                    }
                }
            }
        }
    }

    /// `ListEvents`: one page of a session's stored events, oldest first.
    pub(crate) async fn list_events(&self, p: &Principal, req: &ListEventsRequest) -> Result<ListEventsResponse> {
        self.find(p, &req.session_id, false)?;
        if req.after_seq > 0 && req.before_seq > 0 {
            return Err(cerr(ErrorCode::InvalidArgument, "give after_seq or before_seq, not both"));
        }
        let limit = match req.limit {
            0 => 50,
            n if n > 1000 => return Err(cerr(ErrorCode::InvalidArgument, "at most 1000 events per page")),
            n => n as i64,
        };
        // Events are stored in batches: wait for those already emitted, so
        // a caller that saw a turn end (session get) reads that turn's last
        // events.
        self.sync(WriteOp::default()).await?;
        let (mut events, has_more_before, has_more_after) =
            self.st.event_page(&req.session_id, req.after_seq, req.before_seq, limit)?;
        if req.view == EventView::EVENT_VIEW_BASIC {
            events = events.into_iter().map(basic_event).collect();
        }
        Ok(ListEventsResponse { events, has_more_before, has_more_after, ..Default::default() })
    }

    /// `Diff`: what a session changed: from its base to its last snapshot,
    /// or one turn's; a page of it, from req.offset.
    pub(crate) async fn diff(&self, p: &Principal, req: &GetDiffRequest) -> Result<GetDiffResponse> {
        let (l, mut r) = self.find(p, &req.session_id, false)?;
        if let Some(l) = l {
            r = clone_row(&l.mu.lock().unwrap().row);
        }
        let in_place = r.workspace == Workspace::WORKSPACE_IN_PLACE;
        if in_place && p.kind != PrincipalKind::Owner {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!(
                    "session {} works in place in its project directory, so it has no diff of its own; the changes are in the directory (ask the agent, e.g. for `git status`)",
                    r.id
                ),
            ));
        }
        let Some(proj) = self.st.project(&r.project_id).ok().flatten() else {
            return Err(super::control::project_gone(&r.project_id));
        };
        if in_place {
            return self.in_place_diff(&r, &proj, req).await;
        }
        if r.base_commit.len() != 40 {
            return Ok(GetDiffResponse::default());
        }
        let (mut from, mut to) = (r.base_commit.clone(), r.base_commit.clone());
        let turns = r.progress.turn_count;
        if req.turn > 0 {
            if req.turn > turns {
                return Err(cerr(ErrorCode::InvalidArgument, format!("session has {turns} turns")));
            }
            to = match self.st.turn_commit(&r.id, req.turn) {
                Ok(c) if !c.is_empty() => c,
                _ => return Err(cerr(ErrorCode::NotFound, format!("turn {} has no snapshot", req.turn))),
            };
            if req.turn > 1
                && let Ok(prev) = self.st.turn_commit(&r.id, req.turn - 1)
                && !prev.is_empty()
            {
                from = prev;
            }
        } else {
            for t in (1..=turns).rev() {
                if let Ok(c) = self.st.turn_commit(&r.id, t)
                    && !c.is_empty()
                {
                    to = c;
                    break;
                }
            }
        }
        // Why, whatever it is, is said where the changes would show (工单
        // #314).
        let unread = async |err: Error| {
            if repo_of(&proj.path).is_empty() {
                return review_err(&proj.path, None);
            }
            let e = snapshot_read_err(&proj.path, &snapshot_of(req.turn), err, &[&from, &to]).await;
            review_err(&proj.path, Some(e))
        };
        let stat = match diff_stat(&proj.path, &from, &to).await {
            Ok(s) => s,
            Err(e) => return Err(unread(e).await),
        };
        let mut resp = GetDiffResponse {
            stat: MessageField::some(stat),
            base_commit: from.clone(),
            head_commit: to.clone(),
            ..Default::default()
        };
        if req.stat_only {
            return Ok(resp);
        }
        let cmds = match diff_commands(&Ctx::none(), &proj.path, &[&from, &to]).await {
            Ok(c) => c,
            Err(e) => return Err(unread(e).await),
        };
        let (d, more) = match git_pages(&proj.path, req.offset, MAX_DIFF, &cmds).await {
            Ok(x) => x,
            Err(e) => return Err(unread(e).await),
        };
        if more {
            resp.truncated = true;
            resp.next_offset = req.offset + d.len() as u64;
        }
        resp.diff = d;
        Ok(resp)
    }

    /// `Push`: pushes the session's branch to its project's remote origin,
    /// with this machine's git login; a GitHub origin's page to open a pull
    /// request of it with.
    pub(crate) async fn push(&self, p: &Principal, id: &str) -> Result<PushSessionResponse> {
        let (l, mut r) = self.find(p, id, p.kind != PrincipalKind::Owner)?;
        if let Some(l) = l {
            r = clone_row(&l.mu.lock().unwrap().row);
        }
        if r.workspace == Workspace::WORKSPACE_IN_PLACE {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("session {id} works in its project's folder: it has no branch of its own to push"),
            ));
        }
        if r.branch.is_empty() {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("session {id} has no branch yet: it gets one when its worktree is made"),
            ));
        }
        let Some(proj) = self.st.project(&r.project_id)? else {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("project {} no longer exists on this machine", q(&r.project_id)),
            ));
        };
        // As configured: get-url would expand insteadOf.
        let ctx = Ctx::none();
        let res = match git(&ctx, &proj.path, &["config", "--get", "remote.origin.url"]).await {
            Err(_) => Err(None),
            Ok(origin) => {
                let rf = format!("refs/heads/{}", r.branch);
                // In the login shell's environment: its ssh agent and
                // credential helper are this machine's git login.
                match git_remote(&ctx, &proj.path, &["push", "--quiet", "origin", &format!("{rf}:{rf}")]).await {
                    Ok(_) => Ok(origin),
                    Err(e) => Err(Some(e.text)),
                }
            }
        };
        let origin = match res {
            Ok(o) => o,
            Err(None) => {
                return Err(cerr(
                    ErrorCode::FailedPrecondition,
                    format!("project {} has no remote origin to push to", q(&r.project_id)),
                ));
            }
            Err(Some(e)) => {
                self.audit_log(AuditRecord {
                    kind: "session.push".into(),
                    subject: p.id(),
                    session: id.into(),
                    action: r.branch.clone(),
                    decision: "error".into(),
                    reason: e.clone(),
                    ..Default::default()
                });
                return Err(cerr(
                    ErrorCode::FailedPrecondition,
                    format!(
                        "pushing {} to the remote origin of project {} with this machine's git login: {e}",
                        r.branch,
                        q(&r.project_id)
                    ),
                ));
            }
        };
        self.audit_log(AuditRecord {
            kind: "session.push".into(),
            subject: p.id(),
            session: id.into(),
            action: r.branch.clone(),
            decision: "allow".into(),
            ..Default::default()
        });
        let mut res = PushSessionResponse { branch: r.branch.clone(), ..Default::default() };
        if let Ok(gh) = crate::repo::parse_github_repo(&origin) {
            res.pull_request_url = crate::repo::pull_request_url(&gh, &r.repo_branch, &r.branch);
        }
        Ok(res)
    }
}

/// `diffPage`: d's first max bytes, ended before a character cut in two: a
/// page is a proto string, which must be valid UTF-8, and the next page
/// starts where this one ends.
#[cfg(test)]
pub(crate) fn diff_page(d: &str, max: usize) -> &str {
    if max >= d.len() {
        return d;
    }
    let mut cut = max;
    while cut > 0 && !d.is_char_boundary(cut) {
        cut -= 1;
    }
    &d[..cut]
}
