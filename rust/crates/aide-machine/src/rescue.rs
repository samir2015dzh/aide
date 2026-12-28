//! `rescue.go` (M3.4): an interrupted, crashed or provider-broken session
//! recovered into a new session carrying reconstructed context, completed
//! outputs and workspace changes, the original left untouched (工单 #211).

use aide_identity::pb::Workspace as WsKind;
use aide_proto::aide::session::v1::{
    RescueSessionRequest, Session, SessionEvent, SessionRescued, SessionStatus, StartSessionRequest,
    session_event::Kind,
};
use connectrpc::ErrorCode;

use crate::Result;
use crate::sessionmeta::SessionMeta;
use crate::sessions::{Principal, PrincipalKind, Sessions, StartOpts, reason};
use crate::store::SessionRow;
use crate::workspace::{Ctx, git, is_commit, resolve_commit};
use crate::writer::{WriteOp, clone_row};

/// `MaxRescueBriefBytes`: bounds the reconstructed rescue brief prepended
/// to turn 1 of a rescued session (工单 #211).
pub(crate) const MAX_RESCUE_BRIEF_BYTES: usize = 5800;

/// `DefaultRescuePrompt`.
pub(crate) const DEFAULT_RESCUE_PROMPT: &str =
    "Continue the interrupted task from the recovered state above without repeating completed edits.";

/// `oneLineExcerpt` (fork.go): s on one line, within max bytes, cut at a
/// character and marked so.
pub(crate) fn one_line_excerpt(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.len() <= max {
        return s;
    }
    let mut cut = max;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", s[..cut].trim())
}

/// `dirExists` (fork.go).
pub(crate) fn dir_exists(p: &str) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_dir())
}

fn redact(s: &str) -> String {
    aide_provider::redact(s)
}

/// Keeps the last n of v.
fn keep_last(v: &mut Vec<String>, n: usize) {
    if v.len() > n {
        v.drain(..v.len() - n);
    }
}

impl Sessions {
    /// `Rescue`.
    pub(crate) async fn rescue(&self, p: &Principal, req: &RescueSessionRequest) -> Result<Session> {
        let orig_id = req.session_id.trim().to_string();
        let (l, r) = self.find(p, &orig_id, p.kind != PrincipalKind::Owner)?;
        if !req.idempotency_key.is_empty() {
            let prev = self.st.idempotent(&p.id(), &req.idempotency_key)?;
            if !prev.is_empty() {
                return self.get(p, &prev);
            }
        }
        let Some(proj) = self.st.project(&r.project_id).ok().flatten() else {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "project_gone",
                format!("project {} no longer exists", aide_base::goquote::quote(&r.project_id)),
                &[("project", &r.project_id)],
            ));
        };
        self.sync(WriteOp::default()).await?;
        let (orig, orig_meta) = match &l {
            Some(l) => {
                let mut st = l.mu.lock().unwrap();
                if !st.row.meta_loaded {
                    st.row.meta = self.load_session_meta(&orig_id);
                    st.row.meta_loaded = true;
                }
                (clone_row(&st.row), st.row.meta.clone())
            }
            None => {
                let m = self.meta_of_row(&r);
                (r, m)
            }
        };
        let evs = self.all_events(&orig_id)?;

        // The workspace, without changing orig or its worktree.
        let mut opts = StartOpts {
            meta: Some(SessionMeta {
                rescued_from_session_id: orig_id.clone(),
                acp_auto_allow: orig_meta.acp_auto_allow.clone(),
                auto_warmup: orig_meta.auto_warmup,
                ..Default::default()
            }),
            ..Default::default()
        };
        let ctx = Ctx::none();
        let mut inspect_dir = String::new();
        let mut base_ref = String::new();
        if orig.workspace == WsKind::WORKSPACE_IN_PLACE || proj.workspace == WsKind::WORKSPACE_IN_PLACE {
            inspect_dir = if orig.worktree.is_empty() { proj.path.clone() } else { orig.worktree.clone() };
            opts.in_place_dir = inspect_dir.clone();
        } else if !self.ws_none() {
            if !orig.worktree.is_empty() && dir_exists(&orig.worktree) {
                inspect_dir = orig.worktree.clone();
                if let Ok(head) = resolve_commit(&ctx, &orig.worktree, "HEAD").await
                    && head.len() == 40
                {
                    base_ref = head;
                }
                opts.copy_dirty_from = orig.worktree.clone();
            }
            if base_ref.is_empty() {
                let done = orig.progress.turn_count;
                base_ref = match self.turn_snapshot(&orig_id, &orig.base_commit, done) {
                    Ok(c) if c.len() == 40 && is_commit(&ctx, &proj.path, &c).await => c,
                    _ => proj.default_base_ref.clone(),
                };
                if inspect_dir.is_empty() {
                    inspect_dir = proj.path.clone();
                }
            }
        }
        let folders = match self.machine() {
            Some(n) => n.agy_folders_for_account(&orig.account),
            None => Vec::new(),
        };
        let (brief, rescued) = build_rescue_package(&orig, &evs, &folders, &inspect_dir, &proj.path).await;
        let recovered = rescued.recovered_turns;
        opts.notice = brief;
        opts.rescued_event = Some(rescued);

        let prompt = match req.prompt.trim() {
            "" => DEFAULT_RESCUE_PROMPT.to_string(),
            t => t.to_string(),
        };
        let model = match req.model.trim() {
            "" => orig.model.clone(),
            m => m.to_string(),
        };
        let title = match req.title.trim() {
            "" => orig.title.clone(),
            t => t.to_string(),
        };
        let auto_allow =
            if orig_meta.acp_auto_allow.is_empty() { "off".to_string() } else { orig_meta.acp_auto_allow.clone() };
        let mut start = StartSessionRequest {
            idempotency_key: req.idempotency_key.clone(),
            project_id: orig.project_id.clone(),
            agent: orig.agent.clone(),
            prompt,
            title,
            base_ref,
            model,
            effort: orig.effort.clone(),
            mode: orig.mode.clone(),
            acp_auto_allow: auto_allow,
            auto_warmup: orig_meta.auto_warmup,
            ..Default::default()
        };
        if !opts.in_place_dir.is_empty() {
            start.base_ref.clear();
        }
        if orig.question_timeout >= 0 {
            start.question_timeout_seconds = Some(orig.question_timeout as u32);
        }
        let ss = self.start_with(p, &start, opts).await?;
        self.audit_log(crate::audit::AuditRecord {
            kind: "session.rescue".into(),
            subject: p.id(),
            session: ss.session_id.clone(),
            action: format!("{} {}", orig.agent, orig.project_id),
            decision: "allow".into(),
            detail: format!("from={orig_id} recovered_turns={recovered}"),
            ..Default::default()
        });
        Ok(ss)
    }
}

/// `buildRescuePackage`: the brief a rescued session's first turn is
/// given, and the event that says what was recovered.
pub(crate) async fn build_rescue_package(
    orig: &SessionRow,
    evs: &[SessionEvent],
    agy_folders: &[String],
    inspect_dir: &str,
    proj_path: &str,
) -> (String, SessionRescued) {
    let mut initial_prompt = String::new();
    let mut recent_user: Vec<String> = Vec::new();
    let mut conclusions: Vec<String> = Vec::new();
    let mut tool_summaries: Vec<String> = Vec::new();
    let mut modified: Vec<String> = Vec::new();
    let mut recovered_items: Vec<String> = Vec::new();
    let mut missing_items: Vec<String> = Vec::new();
    let mut last_tool = String::new();
    let mut last_failure = String::new();
    let (mut recovered_turns, mut started_turns, mut completed_turns) = (0u32, 0u32, 0u32);
    let mut interrupted = false;
    let add_modified = |m: &mut Vec<String>, p: &str| {
        let p = p.trim();
        if !p.is_empty() && !m.iter().any(|x| x == p) && m.len() < 40 {
            m.push(p.to_string());
        }
    };
    for ev in evs {
        match &ev.kind {
            Some(Kind::TurnStarted(_)) => started_turns += 1,
            Some(Kind::UserMessage(u)) => {
                let txt = one_line_excerpt(&redact(&u.text), 360);
                if !txt.is_empty() {
                    if initial_prompt.is_empty() {
                        initial_prompt = txt.clone();
                    }
                    recent_user.push(txt);
                    keep_last(&mut recent_user, 4);
                }
            }
            Some(Kind::ToolCall(tc)) => {
                let mut desc = tc.name.trim().to_string();
                let sum = one_line_excerpt(&redact(&tc.summary), 90);
                if !sum.is_empty() {
                    desc = format!("{desc}: {sum}");
                }
                if !desc.is_empty() {
                    last_tool = desc.clone();
                    tool_summaries.push(desc);
                    keep_last(&mut tool_summaries, 8);
                }
                if tc.kind == "edit" && tc.decision != "deny" {
                    for part in tc.summary.split(',') {
                        let cand = part.trim();
                        if !cand.is_empty() && !cand.contains([' ', '\t', '\n']) {
                            add_modified(&mut modified, cand);
                        }
                    }
                }
            }
            Some(Kind::AgentMessage(m)) => {
                let txt = one_line_excerpt(&redact(&m.text), 360);
                if !txt.is_empty() {
                    conclusions.push(txt);
                    keep_last(&mut conclusions, 4);
                }
            }
            Some(Kind::Error(e)) => {
                let msg = one_line_excerpt(&redact(&e.message), 280);
                if !msg.is_empty() {
                    last_failure = msg;
                }
            }
            Some(Kind::TurnCompleted(tc)) => {
                completed_turns += 1;
                if !tc.is_error {
                    recovered_turns += 1;
                    let res = one_line_excerpt(&redact(&tc.result), 360);
                    if !res.is_empty() {
                        conclusions.push(format!("Turn {}: {res}", tc.turn));
                        keep_last(&mut conclusions, 4);
                    }
                } else {
                    interrupted = true;
                    if let Some(f) = tc.failure.as_option().filter(|f| !f.message.is_empty()) {
                        last_failure = one_line_excerpt(&redact(&f.message), 280);
                    } else if !tc.result.is_empty() {
                        last_failure = one_line_excerpt(&redact(&tc.result), 280);
                    }
                }
            }
            _ => {}
        }
    }
    if last_failure.is_empty() && !orig.error.is_empty() {
        last_failure = one_line_excerpt(&redact(&orig.error), 280);
    }
    if last_failure.is_empty()
        && let Some(f) = orig.progress.last_failure.as_option().filter(|f| !f.message.is_empty())
    {
        last_failure = one_line_excerpt(&redact(&f.message), 280);
    }
    if started_turns > completed_turns
        || orig.status == SessionStatus::SESSION_STATUS_CRASHED
        || crate::pending_m35::turn_active(orig.status)
    {
        interrupted = true;
    }
    if !evs.is_empty() {
        recovered_items.push("session event timeline".into());
    } else {
        missing_items.push("session event timeline was empty".into());
    }
    if interrupted {
        missing_items.push("unstreamed mid-turn model thoughts/output from interrupted turn".into());
    }

    // The local Antigravity archive and brain artifacts (#207).
    let mut archive_summary = String::new();
    let mut brain = Vec::new();
    let rf = orig.provider_ref.trim();
    if orig.agent == "antigravity" {
        if rf.is_empty() {
            missing_items.push("provider conversation reference unavailable; local archive not linked".into());
        } else {
            match aide_agy::agyapp::read_folders(agy_folders, rf, std::time::SystemTime::now()) {
                Ok((s, aevs, _)) => {
                    recovered_items.push("local Antigravity conversation archive".into());
                    let model = if s.model.is_empty() { "unknown" } else { s.model.as_str() };
                    archive_summary = format!("model={model} turns={} tools={}", s.turns, s.tool_calls);
                    if conclusions.is_empty() {
                        for e in aevs.iter().rev() {
                            if conclusions.len() >= 2 {
                                break;
                            }
                            if let Some(Kind::AgentMessage(m)) = &e.kind {
                                let txt = one_line_excerpt(&redact(&m.text), 300);
                                if !txt.is_empty() {
                                    conclusions.insert(0, txt);
                                }
                            }
                        }
                    }
                }
                Err(_) => missing_items.push("local Antigravity conversation archive not found on disk".into()),
            }
            let (mut task, mut plan, mut walk) = (String::new(), String::new(), String::new());
            for folder in agy_folders {
                let (t, pl, w) = aide_agy::agyapp::read_brain_artifacts(folder, rf);
                if task.is_empty() && !t.is_empty() {
                    task = t;
                }
                if plan.is_empty() && !pl.is_empty() {
                    plan = pl;
                }
                if walk.is_empty() && !w.is_empty() {
                    walk = w;
                }
            }
            if !task.is_empty() {
                brain.push(format!("- brain task.md: {}", one_line_excerpt(&redact(&task), 450)));
            }
            if !plan.is_empty() {
                brain.push(format!("- brain implementation_plan.md: {}", one_line_excerpt(&redact(&plan), 450)));
            }
            if !walk.is_empty() {
                brain.push(format!("- brain walkthrough.md: {}", one_line_excerpt(&redact(&walk), 350)));
            }
            if !brain.is_empty() {
                recovered_items.push("brain artifacts".into());
            } else {
                missing_items.push("no brain artifacts (task.md / implementation_plan.md) on disk".into());
            }
        }
    }

    // The workspace's git status and diff --stat HEAD, read only.
    let (mut status_summary, mut diff_summary) = (String::new(), String::new());
    if !inspect_dir.is_empty() && dir_exists(inspect_dir) {
        let g = Ctx::none().timeout(std::time::Duration::from_secs(3));
        if let Ok(out) = git(&g, inspect_dir, &["-c", "core.quotepath=false", "status", "--porcelain=v1"]).await {
            recovered_items.push("workspace git status".into());
            let mut lines = Vec::new();
            for line in out.trim_end_matches(['\r', '\n']).split('\n') {
                let line = line.trim_end_matches('\r');
                if line.len() < 4 {
                    continue;
                }
                let mut p = line.get(3..).unwrap_or("").trim();
                if let Some(i) = p.find(" -> ") {
                    p = &p[i + 4..];
                }
                add_modified(&mut modified, p);
                if lines.len() < 12 {
                    lines.push(line.trim().to_string());
                }
            }
            status_summary = if lines.is_empty() { "clean".into() } else { redact(&lines.join("; ")) };
        }
        if let Ok(out) = git(&g, inspect_dir, &["diff", "--stat", "HEAD"]).await {
            diff_summary = one_line_excerpt(&redact(&out), 320);
        }
    }
    // The files changed across committed turns of a worktree session.
    if orig.workspace == WsKind::WORKSPACE_WORKTREE
        && orig.base_commit.len() == 40
        && !proj_path.is_empty()
        && !inspect_dir.is_empty()
    {
        let d = Ctx::none().timeout(std::time::Duration::from_secs(2));
        let args = ["-c", "core.quotepath=false", "diff", "--name-only", &orig.base_commit, "HEAD"];
        if let Ok(out) = git(&d, inspect_dir, &args).await {
            for f in out.split('\n') {
                add_modified(&mut modified, f);
            }
        }
    }

    let mut b = format!("[Aide Session Rescue] Recovered from session {}", orig.id);
    if !orig.title.is_empty() {
        b.push_str(&format!(" ({})", one_line_excerpt(&redact(&orig.title), 80)));
    }
    b.push_str(":\n");
    if !initial_prompt.is_empty() {
        b.push_str(&format!("- Initial request: {initial_prompt}\n"));
    }
    if recent_user.len() > 1 {
        b.push_str(&format!("- Recent user messages: {}\n", recent_user.join(" || ")));
    }
    b.push_str(&format!("- Completed turns recovered: {recovered_turns}\n"));
    if !conclusions.is_empty() {
        b.push_str(&format!("- Prior assistant progress: {}\n", conclusions.join(" || ")));
    }
    if !tool_summaries.is_empty() {
        b.push_str(&format!("- Recent tool calls: {}\n", tool_summaries.join("; ")));
    }
    if !last_tool.is_empty() {
        b.push_str(&format!("- Last tool before failure: {last_tool}\n"));
    }
    if !last_failure.is_empty() {
        b.push_str(&format!("- Interruption / failure: {last_failure}\n"));
    }
    if !archive_summary.is_empty() {
        b.push_str(&format!("- Local archive telemetry: {archive_summary}\n"));
    }
    for s in &brain {
        b.push_str(s);
        b.push('\n');
    }
    if !status_summary.is_empty() {
        b.push_str(&format!("- Workspace git status: {status_summary}\n"));
    }
    if !diff_summary.is_empty() {
        b.push_str(&format!("- Uncommitted diff stat: {diff_summary}\n"));
    }
    if !modified.is_empty() {
        let j = serde_json::to_string(&modified)
            .unwrap_or_default()
            .replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('&', "\\u0026");
        b.push_str(&format!("- Modified files: {}\n", redact(&j)));
    }
    if !missing_items.is_empty() {
        b.push_str(&format!("- Unrecovered / missing context: {}\n", missing_items.join("; ")));
    }
    let mut brief = redact(&b);
    if brief.len() > MAX_RESCUE_BRIEF_BYTES - 2 {
        brief = crate::kickoff::truncate_lines_utf8(&brief, (MAX_RESCUE_BRIEF_BYTES - 2) as isize) + "\n";
    }
    brief.push('\n');
    let rescued = SessionRescued {
        from_session_id: orig.id.clone(),
        from_title: orig.title.clone(),
        recovered_turns,
        modified_files: modified,
        recovered_items,
        missing_items,
        ..Default::default()
    };
    (brief, rescued)
}
