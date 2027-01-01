//! A new session from where a turn of another left it,
//! in a worktree of its own at that turn's snapshot, or (工单 #206) in the
//! workspace as it stands, its agent's own fork used where it has one.

use std::collections::HashMap;

use aide_identity::pb::Workspace as WsKind;
use aide_proto::aide::session::v1::{
    ForkSessionRequest, Session, SessionEvent, SessionStatus, StartSessionRequest, session_event::Kind,
};
use connectrpc::ErrorCode;

use crate::audit::AuditRecord;
use crate::rescue::{dir_exists, one_line_excerpt};
use crate::sessionmeta::SessionMeta;
use crate::sessions::{Principal, PrincipalKind, Sessions, StartOpts, reason};
use crate::sidechat::not_side;
use crate::workspace::{Ctx, git, is_commit};
use crate::writer::WriteOp;
use crate::{Result, cerr};

/// `maxForkHistoryBytes`.
pub(crate) const MAX_FORK_HISTORY_BYTES: usize = 4000;

fn q(s: &str) -> String {
    aide_base::goquote::quote(s)
}

/// `turnActive`: a turn runs or waits for an answer.
fn turn_active(st: buffa::EnumValue<SessionStatus>) -> bool {
    st == SessionStatus::SESSION_STATUS_RUNNING || st == SessionStatus::SESSION_STATUS_WAITING_INPUT
}

impl Sessions {
    /// `Fork`: a new session from where turn of session id left it (0: its
    /// base), as ForkSession says. Without share_workspace, a worktree at
    /// the turn's snapshot, told forkNotice. With it (工单 #206), the
    /// workspace files as they stand now, the agent's native fork when
    /// branching from the latest completed turn of an agent that has one,
    /// else a structured history of turns 1..turn.
    pub(crate) async fn fork(&self, p: &Principal, req: &ForkSessionRequest) -> Result<Session> {
        let (id, turn) = (req.session_id.clone(), req.turn);
        let (l, r) = self.find(p, &id, p.kind != PrincipalKind::Owner)?;
        not_side(&r)?;
        if !req.idempotency_key.is_empty() {
            // The fork a first try started.
            let prev = self.st.idempotent(&p.id(), &req.idempotency_key)?;
            if !prev.is_empty() {
                return self.get(p, &prev);
            }
        }
        if !req.share_workspace && (r.workspace == WsKind::WORKSPACE_IN_PLACE || self.ws_none()) {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "fork_in_place",
                format!(
                    "session {id} works in place, in the project's own directory: Aide takes no per-turn snapshots there, so it cannot be forked"
                ),
                &[("session", &id)],
            ));
        }
        if !req.share_workspace && req.prompt.trim().is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, "prompt is empty: say what the new session should do"));
        }
        let Some(proj) = self.st.project(&r.project_id).ok().flatten() else {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "project_gone",
                format!("project {} no longer exists", q(&r.project_id)),
                &[("project", &r.project_id)],
            ));
        };
        // The turns that have ended, their snapshots stored.
        self.sync(WriteOp::default()).await?;
        let (done, src, src_meta) = match &l {
            Some(l) => {
                let mut st = l.mu.lock().unwrap();
                if !st.row.meta_loaded {
                    st.row.meta = self.load_session_meta(&id);
                    st.row.meta_loaded = true;
                }
                let mut done = st.turn;
                if turn_active(st.row.status) && done > 0 {
                    done -= 1; // this one is still going
                }
                (done, crate::writer::clone_row(&st.row), st.row.meta.clone())
            }
            None => {
                let m = self.meta_of_row(&r);
                (r.progress.turn_count, r.clone(), m)
            }
        };
        if turn > done {
            let msg = if done == 0 {
                format!("session {id} has no completed turn to fork from yet")
            } else {
                format!("turn {turn} of session {id} has not completed: fork from a turn from 0 to {done}")
            };
            return Err(reason(ErrorCode::FailedPrecondition, "fork_turn_not_completed", msg, &[("session", &id)]));
        }
        let meta = SessionMeta {
            forked_from_session_id: id.clone(),
            forked_from_turn: turn,
            acp_auto_allow: src_meta.acp_auto_allow.clone(),
            auto_warmup: src_meta.auto_warmup,
            ..Default::default()
        };
        let auto_allow =
            if src_meta.acp_auto_allow.is_empty() { "off".to_string() } else { src_meta.acp_auto_allow.clone() };
        let ctx = Ctx::none();
        let timeout = (src.question_timeout >= 0).then_some(src.question_timeout as u32);

        if !req.share_workspace {
            let commit = self.turn_snapshot(&id, &src.base_commit, turn)?;
            if commit.len() != 40 || !is_commit(&ctx, &proj.path, &commit).await {
                // (Go's: given up on by its caller is not that it is missing.)
                let e = reason(
                    ErrorCode::FailedPrecondition,
                    "fork_snapshot_missing",
                    format!(
                        "the snapshot of turn {turn} of session {id} is not in project {}'s repository any more, so it cannot be forked from",
                        q(&r.project_id)
                    ),
                    &[("session", &id)],
                );
                return Err(e);
            }
            let start = StartSessionRequest {
                idempotency_key: req.idempotency_key.clone(),
                project_id: r.project_id.clone(),
                agent: src.agent.clone(),
                prompt: req.prompt.clone(),
                title: req.title.clone(),
                base_ref: commit,
                model: src.model.clone(),
                effort: src.effort.clone(),
                mode: src.mode.clone(),
                acp_auto_allow: auto_allow,
                auto_warmup: src_meta.auto_warmup,
                question_timeout_seconds: timeout,
                ..Default::default()
            };
            let opts = StartOpts { notice: fork_notice(&id, turn), meta: Some(meta), ..Default::default() };
            let ss = self.start_with(p, &start, opts).await?;
            self.audit_log(AuditRecord {
                kind: "session.fork".into(),
                subject: p.id(),
                session: ss.session_id.clone(),
                action: format!("{} {}", src.agent, r.project_id),
                decision: "allow".into(),
                detail: format!("from={id} turn={turn}"),
                ..Default::default()
            });
            return Ok(ss);
        }

        // Shared-workspace branch / inline edit-and-resend (工单 #206): the
        // workspace folder as it stands now, nothing rolled back and no
        // worktree of its own.
        let mut opts = StartOpts { meta: Some(meta), ..Default::default() };
        let mut base_ref = String::new();
        if !src.worktree.is_empty() && dir_exists(&src.worktree) {
            opts.in_place_dir = src.worktree.clone();
        } else if src.workspace == WsKind::WORKSPACE_IN_PLACE || proj.in_place() || self.ws_none() || done == 0 {
            opts.in_place_dir = proj.path.clone();
        } else {
            base_ref = match self.turn_snapshot(&id, &src.base_commit, done) {
                Ok(c) if c.len() == 40 && is_commit(&ctx, &proj.path, &c).await => c,
                _ => proj.default_base_ref.clone(),
            };
        }
        let native =
            turn == done && done > 0 && !src.provider_ref.is_empty() && self.supports_native_fork(&src.agent).await;
        if native {
            opts.fork_ref = src.provider_ref.clone();
        } else {
            let evs = self.all_events(&id).unwrap_or_default();
            opts.notice = build_fork_history_notice(&id, turn, &evs);
        }
        let (mut prompt, mut title) = (req.prompt.clone(), req.title.clone());
        if prompt.trim().is_empty() {
            prompt = if turn > 0 {
                format!("Branch from turn {turn} and confirm you are ready for my next instruction.")
            } else {
                "Start a fresh branch here and confirm you are ready for my next instruction.".into()
            };
            if title.trim().is_empty() {
                title = r.title.clone();
            }
        }
        let mut start = StartSessionRequest {
            idempotency_key: req.idempotency_key.clone(),
            project_id: r.project_id.clone(),
            agent: src.agent.clone(),
            prompt,
            title,
            base_ref,
            model: src.model.clone(),
            effort: src.effort.clone(),
            mode: src.mode.clone(),
            acp_auto_allow: auto_allow,
            auto_warmup: src_meta.auto_warmup,
            question_timeout_seconds: timeout,
            ..Default::default()
        };
        if !opts.in_place_dir.is_empty() {
            start.base_ref.clear();
        }
        let ss = self.start_with(p, &start, opts).await?;
        self.audit_log(AuditRecord {
            kind: "session.fork".into(),
            subject: p.id(),
            session: ss.session_id.clone(),
            action: format!("{} {}", src.agent, r.project_id),
            decision: "allow".into(),
            detail: format!("from={id} turn={turn} share_workspace=true native_try={native}"),
            ..Default::default()
        });
        Ok(ss)
    }

    /// `supportsNativeFork`: the agent forks a conversation of its own, by
    /// its check or by what its live processes negotiated.
    pub(crate) async fn supports_native_fork(&self, agent: &str) -> bool {
        let Some(n) = self.machine() else { return false };
        if n.provider_info(agent).await.capabilities.is_some_and(|c| c.fork) {
            return true;
        }
        n.provider(agent).and_then(|p| p.observed_capabilities()).is_some_and(|(c, _)| c.fork)
    }
}

/// `copyWorkingTreeChanges`: uncommitted modifications, untracked files,
/// and working-tree deletions of src copied onto dst, src left as it is.
pub(crate) async fn copy_working_tree_changes(ctx: &Ctx, src: &str, dst: &str) -> Result<()> {
    let out = git(
        ctx,
        src,
        &[
            "-c",
            "core.quotepath=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )
    .await?;
    let inside = crate::agysessions::is_path_inside;
    let entries: Vec<&str> = out.split('\0').collect();
    let mut i = 0;
    while i < entries.len() {
        let e = entries[i];
        i += 1;
        if e.len() < 4 || !e.is_char_boundary(3) {
            continue;
        }
        let (x, y) = (e.as_bytes()[0], e.as_bytes()[1]);
        let rel = &e[3..];
        if (x == b'R' || x == b'C') && i < entries.len() {
            let old = entries[i];
            i += 1;
            if x == b'R' && !old.is_empty() {
                let old_dst = aide_base::paths::join(&[dst, old]);
                if inside(&old_dst, dst) {
                    let _ = std::fs::remove_file(&old_dst);
                }
            }
        }
        if rel.is_empty() {
            continue;
        }
        if rel == aide_agy::agyignore::FILE_NAME && x == b'?' && y == b'?' {
            // Left to the .antigravityignore copy and info/exclude, so an
            // untracked one never dirties git status.
            continue;
        }
        let src_path = aide_base::paths::join(&[src, rel]);
        let dst_path = aide_base::paths::join(&[dst, rel]);
        if !inside(&src_path, src) || !inside(&dst_path, dst) {
            continue;
        }
        let st = match std::fs::symlink_metadata(&src_path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let _ = std::fs::remove_file(&dst_path);
                continue;
            }
            Err(_) => continue,
            Ok(st) => st,
        };
        let parent = std::path::Path::new(&dst_path).parent().map(|p| p.to_path_buf());
        if st.file_type().is_symlink() {
            let Ok(target) = std::fs::read_link(&src_path) else { continue };
            if target.is_absolute() {
                continue;
            }
            let base = parent.clone().unwrap_or_default();
            let resolved = aide_base::paths::clean(&base.join(&target).to_string_lossy());
            if !inside(&resolved, dst) {
                continue;
            }
            if let Some(p) = &parent {
                let _ = std::fs::create_dir_all(p);
            }
            let _ = std::fs::remove_file(&dst_path);
            #[cfg(unix)]
            let _ = std::os::unix::fs::symlink(&target, &dst_path);
            #[cfg(windows)]
            let _ = std::os::windows::fs::symlink_file(&target, &dst_path);
            continue;
        }
        if !st.is_file() || st.len() > 32 << 20 {
            continue;
        }
        let Ok(data) = std::fs::read(&src_path) else { continue };
        if let Some(p) = &parent
            && std::fs::create_dir_all(p).is_err()
        {
            continue;
        }
        if std::fs::write(&dst_path, data).is_ok() {
            let _ = std::fs::set_permissions(&dst_path, st.permissions());
        }
    }
    Ok(())
}

/// `buildForkHistoryNotice`: a bounded, secret-redacted structured summary
/// of turns 1..up_to when the agent's own fork is not used.
pub(crate) fn build_fork_history_notice(from: &str, up_to: u32, evs: &[SessionEvent]) -> String {
    if up_to == 0 {
        return format!(
            "[Aide] This session branches from session {from} before turn 1, sharing its current workspace files (native session/fork is not used; no prior turns are carried over). Proceed with the request below.\n\n"
        );
    }
    let mut body = format!(
        "[Aide] This session branches from session {from} at turn {up_to}, sharing the current workspace files (structured turn summary; native session/fork was not available for this branch):\n"
    );
    body.push_str(&turn_summary_lines(up_to, evs));
    if body.len() > MAX_FORK_HISTORY_BYTES - 4 {
        body = crate::kickoff::truncate_lines_utf8(&body, (MAX_FORK_HISTORY_BYTES - 4) as isize) + "\n";
    }
    body + "\n"
}

/// `turnSummaryLines`: turns 1..up_to of evs, a line for each one's user
/// message, tools and reply, secrets redacted, each line cut short.
pub(crate) fn turn_summary_lines(up_to: u32, evs: &[SessionEvent]) -> String {
    #[derive(Default)]
    struct Turn {
        num: u32,
        user: String,
        reply: String,
        tools: Vec<String>,
    }
    let mut turns: Vec<Turn> = Vec::new();
    let mut by_num: HashMap<u32, usize> = HashMap::new();
    let mut cur = 0u32;
    let ensure = |turns: &mut Vec<Turn>, by_num: &mut HashMap<u32, usize>, n: u32| -> usize {
        let n = n.max(1);
        *by_num.entry(n).or_insert_with(|| {
            turns.push(Turn { num: n, ..Default::default() });
            turns.len() - 1
        })
    };
    let redact = aide_provider::redact;
    for ev in evs {
        match &ev.kind {
            Some(Kind::TurnStarted(ts)) => {
                if ts.turn > 0 {
                    cur = ts.turn;
                }
            }
            Some(Kind::RolledBack(rb)) => {
                cur = rb.turn;
                turns.retain(|t| t.num <= rb.turn);
                by_num = turns.iter().enumerate().map(|(i, t)| (t.num, i)).collect();
            }
            Some(Kind::UserMessage(u)) => {
                if cur == 0 {
                    cur = 1;
                }
                if cur > up_to {
                    continue;
                }
                let i = ensure(&mut turns, &mut by_num, cur);
                let txt = one_line_excerpt(&redact(&u.text), 320);
                let t = &mut turns[i];
                if t.user.is_empty() {
                    t.user = txt;
                } else if !txt.is_empty() {
                    t.user = one_line_excerpt(&format!("{} / {txt}", t.user), 320);
                }
            }
            Some(Kind::ToolCall(tc)) => {
                if cur == 0 || cur > up_to {
                    continue;
                }
                let i = ensure(&mut turns, &mut by_num, cur);
                let t = &mut turns[i];
                if t.tools.len() < 5 {
                    let mut label = tc.name.trim().to_string();
                    let sum = one_line_excerpt(&redact(&tc.summary), 80);
                    if !sum.is_empty() {
                        label = format!("{label}({sum})");
                    }
                    if !label.is_empty() {
                        t.tools.push(label);
                    }
                }
            }
            Some(Kind::AgentMessage(m)) => {
                if cur == 0 || cur > up_to {
                    continue;
                }
                let i = ensure(&mut turns, &mut by_num, cur);
                let txt = one_line_excerpt(&redact(&m.text), 360);
                if !txt.is_empty() {
                    turns[i].reply = txt;
                }
            }
            Some(Kind::TurnCompleted(tc)) => {
                let t = if tc.turn == 0 { cur } else { tc.turn };
                if t > 0 && t <= up_to {
                    let i = ensure(&mut turns, &mut by_num, t);
                    let res = one_line_excerpt(&redact(&tc.result), 360);
                    if !res.is_empty() {
                        turns[i].reply = res;
                    }
                }
                cur = t;
            }
            _ => {}
        }
    }
    let mut b = String::new();
    for t in turns.iter().filter(|t| t.num <= up_to) {
        if !t.user.is_empty() {
            b += &format!("- Turn {} user: {}\n", t.num, t.user);
        }
        if !t.tools.is_empty() {
            b += &format!("- Turn {} tools: {}\n", t.num, t.tools.join(", "));
        }
        if !t.reply.is_empty() {
            b += &format!("- Turn {} assistant: {}\n", t.num, t.reply);
        }
    }
    b
}

/// `forkNotice`: tells a fork's first, fresh agent conversation where its
/// workspace comes from.
pub(crate) fn fork_notice(from: &str, turn: u32) -> String {
    let at = if turn == 0 {
        format!("as session {from} started, before its first turn")
    } else {
        format!("as session {from}'s turn {turn} left it")
    };
    format!(
        "[Aide] This session is a fork of session {from}: its worktree is {at}, on a branch of its own. \
That session's conversation is not carried over; check `git log` and `git diff` to see what was done, \
then go on with the request below.\n\n"
    )
}
