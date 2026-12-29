//! `handoff.go` (M3.4): a session on this machine handed to another coding
//! engine with a structured handoff note (goal, completed, remaining, key
//! files, workspace state, history summary), the source archived read-only
//! (工单 #266).

use std::sync::Arc;
use std::time::{Duration, Instant};

use aide_identity::pb::Workspace as WsKind;
use aide_proto::aide::session::v1::{
    HandoffSessionRequest, HandoffSessionResponse, HandoffSummary, SessionStatus, StartSessionRequest,
    session_event::Kind,
};
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::rescue::dir_exists;
use crate::sessions::{Live, Principal, PrincipalKind, Sessions, StartOpts, reason};
use crate::store::SessionRow;
use crate::workspace::{Ctx, git, is_commit, resolve_commit, short};
use crate::writer::{WriteOp, clone_row};
use crate::{Result, cerr};

/// `handoffSettle`: how long a handoff waits for the source's turn, once
/// interrupted, to end and its files to be snapshotted.
const HANDOFF_SETTLE: Duration = Duration::from_secs(60);

/// `handoffFiles`: how many files the note to the next engine names.
const HANDOFF_FILES: usize = 40;

/// `handoffFrom`: where a handoff's target goes on from.
#[derive(Clone, Debug, Default)]
pub(crate) struct HandoffFrom {
    /// The commit its worktree starts at, the source's last; "" is the
    /// project's default.
    pub(crate) base_ref: String,
    /// It works in this folder, the source's, instead.
    pub(crate) in_place_dir: String,
    /// A worktree holding changes no commit has, copied over.
    pub(crate) copy_from: String,
    /// What its engine is told is there.
    pub(crate) state: String,
    pub(crate) files: Vec<String>,
}

/// `idleForContinue` (continue.go): the session's turn has ended and
/// nothing is about to start one.
fn settled(l: &Live) -> bool {
    let st = l.mu.lock().unwrap();
    let s = st.row.status;
    (s == SessionStatus::SESSION_STATUS_IDLE || s == SessionStatus::SESSION_STATUS_CRASHED)
        && !st.warming
        && st.rollback.is_none()
        && st.follow_ups.is_empty()
        && st.retry_timer.is_none()
}

impl Sessions {
    /// `settleForContinue` (continue.go): waits until the session's turn
    /// has ended, interrupting it for the reason by, at most until
    /// deadline.
    async fn settle_for_handoff(&self, l: &Arc<Live>, by: &str, deadline: Instant) -> bool {
        let mut asked: Option<Instant> = None;
        loop {
            if settled(l) {
                return true;
            }
            if asked.is_none_or(|a| a.elapsed() > Duration::from_secs(2)) {
                self.interrupt(l, by);
                asked = Some(Instant::now());
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// `Handoff`.
    pub(crate) async fn handoff(&self, p: &Principal, req: &HandoffSessionRequest) -> Result<HandoffSessionResponse> {
        self.handoff_until(p, req, Instant::now() + HANDOFF_SETTLE).await
    }

    /// Handoff, the source's turn waited for until deadline (Go's ctx).
    pub(crate) async fn handoff_until(
        &self,
        p: &Principal,
        req: &HandoffSessionRequest,
        deadline: Instant,
    ) -> Result<HandoffSessionResponse> {
        if req.session_id.trim().is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, "session_id is required"));
        }
        let target = req.target_agent.trim().to_string();
        if target.is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, "target_agent is required"));
        }
        let (l, mut src) = self.find(p, &req.session_id, p.kind != PrincipalKind::Owner)?;
        // Any active turn on the source is stopped, and its end waited for:
        // the turn's last edits are in the session's files only then, and
        // until then it can't be archived.
        if let Some(l) = &l {
            if !self
                .settle_for_handoff(
                    l,
                    &format!("handed off to {target}"),
                    deadline.min(Instant::now() + HANDOFF_SETTLE),
                )
                .await
            {
                return Err(reason(
                    ErrorCode::FailedPrecondition,
                    "turn_in_progress",
                    format!(
                        "session {}'s turn has not stopped yet, so it was not handed off; try again in a moment",
                        req.session_id
                    ),
                    &[],
                ));
            }
            src = clone_row(&l.mu.lock().unwrap().row);
        }
        self.sync(WriteOp::default()).await?; // what is read below is stored

        let from = self.handoff_workspace(&src).await;
        let summary = self.build_handoff_summary(&src, &from, req.summary.as_option(), &req.user_note);
        let prompt = format_handoff_prompt(&src.title, &src.agent, &target, &summary);
        // The target starts on the same project with the handoff note, its
        // files as the source left them.
        let start = StartSessionRequest {
            idempotency_key: req.idempotency_key.clone(),
            project_id: src.project_id.clone(),
            base_ref: from.base_ref.clone(),
            agent: target.clone(),
            prompt,
            model: req.target_model.clone(),
            effort: req.target_effort.clone(),
            mode: req.target_mode.clone(),
            title: src.title.clone(),
            saved_agent_id: req.saved_agent_id.clone(),
            system_prompt: req.system_prompt.clone(),
            skills: req.skills.clone(),
            mcp_servers: req.mcp_servers.clone(),
            ..Default::default()
        };
        let opts = StartOpts {
            in_place_dir: from.in_place_dir.clone(),
            copy_dirty_from: from.copy_from.clone(),
            ..Default::default()
        };
        let mut target_sess = self.start_with(p, &start, opts).await?;

        // Lineage both ways.
        if let Some(tl) = self.live(&target_sess.session_id) {
            {
                let mut st = tl.mu.lock().unwrap();
                if !st.row.meta_loaded {
                    st.row.meta = self.load_session_meta(&target_sess.session_id);
                    st.row.meta_loaded = true;
                }
                st.row.meta.handed_off_from_session_id = src.id.clone();
                st.row.meta.handed_off_from_agent = src.agent.clone();
                self.save_session_meta(&target_sess.session_id, &st.row.meta);
                target_sess = self.to_proto(&st.row);
            }
            crate::pending_m37::changed(self, &target_sess.session_id);
        }
        if let Some(l) = &l {
            let mut st = l.mu.lock().unwrap();
            if !st.row.meta_loaded {
                st.row.meta = self.load_session_meta(&src.id);
                st.row.meta_loaded = true;
            }
            st.row.meta.handed_off_to_session_id = target_sess.session_id.clone();
            st.row.meta.handed_off_to_agent = target.clone();
            self.save_session_meta(&src.id, &st.row.meta);
        }
        // The source stays read-only, archived (工单 #266).
        let src_proto = match self.archive(p, &src.id).await {
            Ok(s) => s,
            // Already archived, or its worktree not freed: as it is now.
            Err(_) => self.get(p, &src.id).unwrap_or_else(|_| self.to_proto(&src)),
        };
        self.audit_log(crate::audit::AuditRecord {
            kind: "session.handoff".into(),
            subject: p.id(),
            session: src.id.clone(),
            decision: "allow".into(),
            detail: format!("{} -> {target} ({})", src.agent, target_sess.session_id),
            ..Default::default()
        });
        Ok(HandoffSessionResponse {
            source_session: MessageField::some(src_proto),
            target_session: MessageField::some(target_sess),
            summary: MessageField::some(summary),
            ..Default::default()
        })
    }

    /// `handoffWorkspace`: the source session's files. Every turn's edits
    /// are committed to the session's branch as it ends (the snapshot), so
    /// a target started at the project's default base, with only the
    /// uncommitted ones copied, would have none of the work it takes over
    /// (工单 #313).
    pub(crate) async fn handoff_workspace(&self, src: &SessionRow) -> HandoffFrom {
        let Some(proj) = self.st.project(&src.project_id).ok().flatten() else {
            return HandoffFrom::default(); // the start says so
        };
        let ctx = Ctx::none();
        let mut from = HandoffFrom::default();
        if src.workspace == WsKind::WORKSPACE_IN_PLACE || proj.workspace == WsKind::WORKSPACE_IN_PLACE {
            let dir = if src.worktree.is_empty() { proj.path.clone() } else { src.worktree.clone() };
            if dir_exists(&dir) {
                from.in_place_dir = dir.clone();
                from.state =
                    format!("The workspace is the folder the previous session worked in, as it left it: {dir}");
                if let Ok(open) = uncommitted_files(&ctx, &dir).await {
                    let mut sb = from.state.clone();
                    list_files(&mut sb, "Not committed in git", &open);
                    from.state = sb;
                    from.files = file_paths(&[&open]);
                }
            }
            return from;
        }
        if self.ws_none() {
            return from;
        }
        let mut dir = proj.path.clone();
        let mut open = Vec::new(); // the uncommitted ones
        if !src.worktree.is_empty()
            && dir_exists(&src.worktree)
            && let Ok(head) = resolve_commit(&ctx, &src.worktree, "HEAD").await
        {
            dir = src.worktree.clone();
            from.base_ref = head;
            // Clean, there is nothing to copy, and archiving the source
            // frees the worktree; with changes, archiving keeps it.
            match uncommitted_files(&ctx, &dir).await {
                Ok(o) => {
                    if !o.is_empty() {
                        from.copy_from = dir.clone();
                    }
                    open = o;
                }
                Err(_) => from.copy_from = dir.clone(),
            }
        }
        if from.base_ref.is_empty() {
            // Archived, its worktree gone: the last turn's snapshot.
            match self.turn_snapshot(&src.id, &src.base_commit, src.progress.turn_count) {
                Ok(c) if !c.is_empty() && is_commit(&ctx, &proj.path, &c).await => from.base_ref = c,
                _ => return from,
            }
        }
        // Before its first turn base_commit may name a ref, or nothing.
        let mut base = src.base_commit.clone();
        if base.is_empty() || !is_commit(&ctx, &dir, &base).await {
            base = from.base_ref.clone();
        }
        let committed = changed_files(&ctx, &dir, &base, &from.base_ref).await;
        if let Err(e) = &committed {
            self.warn("handoff: the source's changes not listed", &[("session", src.id.clone()), ("err", e.clone())]);
        }
        let mut sb = format!(
            "The workspace starts with the previous session's files, from its last commit {}.",
            short(&from.base_ref)
        );
        let committed_list = committed.as_ref().cloned().unwrap_or_default();
        if committed.is_ok() && committed_list.len() + open.len() == 0 {
            sb.push_str("\nThat session changed no files.");
        }
        list_files(&mut sb, "Changed by that session", &committed_list);
        list_files(&mut sb, "Not committed yet", &open);
        from.state = sb;
        from.files = file_paths(&[&committed_list, &open]);
        from
    }

    /// `buildHandoffSummary`: the given summary's omitted fields filled
    /// from the source session's stored events and the files the target
    /// goes on from (工单 #266).
    pub(crate) fn build_handoff_summary(
        &self,
        src: &SessionRow,
        from: &HandoffFrom,
        given: Option<&HandoffSummary>,
        user_note: &str,
    ) -> HandoffSummary {
        let mut out = HandoffSummary::default();
        if let Some(g) = given {
            out.goal = g.goal.trim().into();
            out.completed = g.completed.clone();
            out.remaining = g.remaining.clone();
            out.key_files = g.key_files.clone();
            out.workspace_state = g.workspace_state.trim().into();
            out.history_summary = g.history_summary.trim().into();
            out.user_note = g.user_note.trim().into();
        }
        if !user_note.trim().is_empty() {
            out.user_note = user_note.trim().into();
        }
        let events = self.all_events(&src.id).unwrap_or_default();
        let mut first_prompt = String::new();
        let mut history: Vec<String> = Vec::new();
        let mut completed: Vec<String> = Vec::new();
        for ev in &events {
            match &ev.kind {
                Some(Kind::UserMessage(u)) => {
                    let txt = u.text.trim();
                    if txt.is_empty() {
                        continue;
                    }
                    if first_prompt.is_empty() {
                        first_prompt = clip_line(txt, 300);
                    }
                    history.push(format!("User: {}", clip_line(txt, 260)));
                }
                Some(Kind::AgentMessage(m)) => {
                    let txt = m.text.trim();
                    if !txt.is_empty() {
                        history.push(format!("Assistant: {}", clip_line(txt, 360)));
                    }
                }
                Some(Kind::TurnCompleted(tc)) if !tc.is_error => {
                    let res = tc.result.trim();
                    if !res.is_empty() {
                        completed.push(format!("Turn {}: {}", tc.turn, clip_line(res, 180)));
                    }
                }
                _ => {}
            }
        }
        if out.goal.is_empty() {
            out.goal = if src.title.trim().is_empty() { first_prompt } else { src.title.trim().to_string() };
            if out.goal.is_empty() {
                out.goal = "Continue the previous coding task in this workspace.".into();
            }
        }
        if out.completed.is_empty() {
            if completed.len() > 6 {
                completed.drain(..completed.len() - 6);
            }
            out.completed = completed;
        }
        if out.remaining.is_empty() {
            out.remaining = if !out.user_note.is_empty() {
                vec![out.user_note.clone()]
            } else {
                vec!["Inspect current workspace changes, verify remaining requirements, and continue from where the previous engine stopped.".into()]
            };
        }
        if out.history_summary.is_empty() {
            if history.len() > 12 {
                history.drain(..history.len() - 12);
            }
            out.history_summary = history.join("\n");
        }
        if out.workspace_state.is_empty() {
            out.workspace_state = from.state.clone();
        }
        if out.key_files.is_empty() {
            out.key_files = from.files.clone();
        }
        out
    }
}

/// `changedFiles`: what differs between two commits, as "M path".
async fn changed_files(ctx: &Ctx, dir: &str, from: &str, to: &str) -> std::result::Result<Vec<String>, String> {
    let out = git(ctx, dir, &["diff", "--name-status", "--no-renames", "--no-ext-diff", "-z", from, to, "--"])
        .await
        .map_err(|e| e.text)?;
    let f: Vec<&str> = out.split('\0').collect();
    let mut files = Vec::new();
    let mut i = 0;
    while i + 1 < f.len() {
        files.push(format!("{} {}", f[i], f[i + 1]));
        i += 2;
    }
    Ok(files)
}

/// `uncommittedFiles`: what git status says of dir, as "?? path".
async fn uncommitted_files(ctx: &Ctx, dir: &str) -> std::result::Result<Vec<String>, String> {
    let out = git(
        ctx,
        dir,
        &["status", "--porcelain=v1", "--no-renames", "-z", "--untracked-files=all", "--ignore-submodules=none"],
    )
    .await
    .map_err(|e| e.text)?;
    Ok(out.split('\0').filter(|e| e.len() > 3).map(|e| format!("{} {}", e[..2].trim(), &e[3..])).collect())
}

/// `listFiles`: files under title, the first HANDOFF_FILES of them.
fn list_files(sb: &mut String, title: &str, files: &[String]) {
    if files.is_empty() {
        return;
    }
    let shown = &files[..files.len().min(HANDOFF_FILES)];
    sb.push_str(&format!("\n{title} ({}):\n{}", files.len(), shown.join("\n")));
    if files.len() > HANDOFF_FILES {
        sb.push_str(&format!("\n… and {} more", files.len() - HANDOFF_FILES));
    }
}

/// `filePaths`: the paths listed, each once, the first HANDOFF_FILES.
fn file_paths(lists: &[&[String]]) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for f in lists.iter().flat_map(|l| l.iter()) {
        let p = f.split_once(' ').map_or("", |(_, p)| p);
        if paths.len() < HANDOFF_FILES && !paths.iter().any(|x| x == p) {
            paths.push(p.to_string());
        }
    }
    paths
}

/// `FormatHandoffPrompt`: the structured handoff note passed to the
/// receiving engine on turn 1 (工单 #266).
pub(crate) fn format_handoff_prompt(title: &str, from_agent: &str, to_agent: &str, h: &HandoffSummary) -> String {
    let mut sb = format!("[Aide 跨引擎移交 / Session Handoff: {from_agent} → {to_agent}]\n");
    if !title.is_empty() {
        sb.push_str(&format!("会话标题: {title}\n"));
    }
    if !h.goal.is_empty() {
        sb.push_str(&format!("\n## 目标 (Goal)\n{}\n", h.goal));
    }
    let list = |sb: &mut String, head: &str, items: &[String]| {
        if !items.is_empty() {
            sb.push_str(head);
            for i in items {
                sb.push_str(&format!("- {i}\n"));
            }
        }
    };
    list(&mut sb, "\n## 已完成 (Completed)\n", &h.completed);
    list(&mut sb, "\n## 未完成 (Remaining)\n", &h.remaining);
    list(&mut sb, "\n## 关键文件 (Key Files)\n", &h.key_files);
    if !h.workspace_state.is_empty() {
        sb.push_str(&format!("\n## 当前工作区状态 (Workspace State)\n{}\n", h.workspace_state));
    }
    if !h.history_summary.is_empty() {
        sb.push_str(&format!("\n## 会话历史摘要 (History Summary)\n{}\n", h.history_summary));
    }
    if !h.user_note.is_empty() {
        sb.push_str(&format!("\n## 补充说明 (Note)\n{}\n", h.user_note));
    }
    sb.push_str("\n请先核对当前工作区文件现状，然后接续完成剩余任务。");
    sb
}

/// `clipLine`: s on one line, its first max bytes.
fn clip_line(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.len() <= max {
        return s;
    }
    // Go cuts at the byte; a cut character would not be UTF-8 here.
    let mut cut = max;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &s[..cut])
}
