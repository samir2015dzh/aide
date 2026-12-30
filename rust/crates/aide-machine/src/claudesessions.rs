//! `claudesessions.go`: the Claude Code sessions the Claude desktop app
//! lists here, beside the ones Aide started (docs/claude-sessions.md): read
//! only, the owner's and, within its grant, an agent's; and going on with
//! one in Aide (工单 #181).

use std::path::Path;
use std::sync::Arc;

use aide_base::goquote::quote;
use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::session::v1 as sv1;
use aide_provider::claude;
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::dshsessions::{with_real, within};
use crate::sessions::{Principal, PrincipalKind, Resumed, StartOpts, reason};
use crate::{Machine, Result, cerr, plain};

fn owner_only(p: &Principal) -> Result<()> {
    if p.kind != PrincipalKind::Owner {
        return Err(cerr(ErrorCode::PermissionDenied, "owner only"));
    }
    Ok(())
}

fn no_session(id: &str) -> crate::Error {
    cerr(ErrorCode::NotFound, format!("the Claude desktop app has no session {} here", quote(id)))
}

/// `claudeContinuedKey` keeps the session of Aide's a Claude Code session
/// goes on in (工单 #181), by Claude Code's id.
fn continued_key(cli_id: &str) -> String {
    format!("claude-continued/{cli_id}")
}

/// `claudeAddresses` gives each session whose conversation this computer's
/// CLI agent's hooks reported its address (convreport); the others none.
fn addresses(ss: &mut [mv1::ClaudeSession]) {
    let r = aide_cli::convreport::load(Path::new(&aide_base::paths::cli_home()));
    for s in ss {
        s.address = aide_identity::normalize_name(&s.cli_session_id).map(|k| r.address(&k)).unwrap_or_default();
    }
}

/// `filepath.EvalSymlinks`, else `filepath.Clean`.
fn real(p: &str) -> String {
    aide_base::paths::real(p).map_or_else(|_| aide_base::paths::clean(p), |r| r.to_string_lossy().into_owned())
}

/// `gitCommonDir`: the repository dir's checkout shares with its worktrees;
/// "" when dir is no git checkout.
async fn git_common_dir(dir: &str) -> String {
    let out = crate::workspace::git(
        &crate::workspace::Ctx::none(),
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await;
    out.map(|o| real(o.trim())).unwrap_or_default()
}

impl Machine {
    /// `claude.PlacesFor(shellenv.Environ())`.
    fn claude_places(&self) -> claude::Places {
        claude::places_for(&crate::agysessions::shell_environ(&self.sessions.data_dir))
    }

    /// `claudeSkip` leaves out the sessions Aide started, which the app
    /// lists too: by Claude Code's id (provider_ref), and by the folder (one
    /// of Aide's worktrees). One the owner went on with in Aide stays (工单
    /// #181): its earlier conversation is only here.
    fn claude_skip(&self) -> Result<impl Fn(&str, &str) -> bool + '_> {
        let refs = self.st.provider_refs()?;
        let roots = with_real(&self.sessions.ws().root);
        Ok(move |cli_id: &str, cwd: &str| {
            refs.contains(cli_id) && self.claude_continued_in(cli_id).is_empty() || within(&roots, cwd)
        })
    }

    /// `claudeContinuedIn`.
    fn claude_continued_in(&self, cli_id: &str) -> String {
        let b = self.st.get(&continued_key(cli_id)).ok().flatten().unwrap_or_default();
        String::from_utf8_lossy(&b).into_owned()
    }

    /// `claudeContinued` says on each session the session of Aide's it goes
    /// on in, if any.
    fn claude_continued(&self, ss: &mut [mv1::ClaudeSession]) {
        for s in ss.iter_mut().filter(|s| !s.cli_session_id.is_empty()) {
            s.continued_in = self.claude_continued_in(&s.cli_session_id);
        }
    }

    /// `ClaudeSessions` lists the app's Claude Code sessions here, and the
    /// index folders read.
    pub(crate) fn claude_sessions(&self) -> Result<mv1::ListClaudeSessionsResponse> {
        let skip = self.claude_skip()?;
        let p = self.claude_places();
        let mut sessions = claude::list(&p, Some(&skip));
        addresses(&mut sessions);
        self.claude_continued(&mut sessions);
        Ok(mv1::ListClaudeSessionsResponse { sessions, indexes: p.indexes, ..Default::default() })
    }

    /// `ReadClaudeSession` reads one and pages through its conversation as
    /// ListEvents does.
    pub(crate) fn read_claude_session(
        &self,
        req: &mv1::ReadClaudeSessionRequest,
    ) -> Result<mv1::ReadClaudeSessionResponse> {
        if req.after_seq > 0 && req.before_seq > 0 {
            return Err(cerr(ErrorCode::InvalidArgument, "give after_seq or before_seq, not both"));
        }
        let limit = match req.limit {
            0 => 50,
            l if l > 1000 => return Err(cerr(ErrorCode::InvalidArgument, "at most 1000 events per page")),
            l => l as usize,
        };
        let skip = self.claude_skip()?;
        let (s, evs) = claude::read(&self.claude_places(), &req.session_id, Some(&skip))
            .ok_or_else(|| no_session(&req.session_id))?;
        let mut s = [s];
        addresses(&mut s);
        self.claude_continued(&mut s);
        let [s] = s;
        let (mut events, has_more_before, has_more_after) =
            crate::agysessions::event_page(&evs, req.after_seq, req.before_seq, limit);
        if req.view == sv1::EventView::EVENT_VIEW_BASIC {
            events = events.into_iter().map(aide_session::machineviews::basic_event).collect();
        }
        Ok(mv1::ReadClaudeSessionResponse {
            session: MessageField::some(s),
            events,
            has_more_before,
            has_more_after,
            ..Default::default()
        })
    }

    /// `ContinueClaudeSession` goes on with one of the app's Claude Code
    /// sessions in Aide (工单 #181): a session of Aide's that resumes it —
    /// `claude --resume` with its own id, in its own folder, so Claude Code
    /// writes what follows in the same transcript the app shows — the
    /// owner's message its first turn. One already gone on with is that
    /// session (the message is not sent twice: send it there). A folder no
    /// project holds is said so, with the folder, for the owner to add it
    /// or name a project.
    pub(crate) async fn continue_claude_session(
        &self,
        p: &Principal,
        req: &mv1::ContinueClaudeSessionRequest,
    ) -> Result<sv1::Session> {
        if req.session_id.trim().is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, "name the Claude session to go on with"));
        }
        let (places, id) = (self.claude_places(), req.session_id.clone());
        let (cs, _) = tokio::task::spawn_blocking(move || claude::read(&places, &id, None))
            .await
            .map_err(plain)?
            .ok_or_else(|| no_session(&req.session_id))?;
        if cs.cli_session_id.is_empty() || !cs.error.is_empty() {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "claude_no_transcript",
                format!(
                    "Claude Code's conversation of {} is not on this machine ({}), so it can't go on here: go on with it in Claude, or start a new task in Aide",
                    quote(&cs.title),
                    cs.error.trim()
                ),
                &[],
            ));
        }
        let mut id = self.claude_continued_in(&cs.cli_session_id);
        if id.is_empty() {
            id = self.st.session_by_provider_ref("claude", &cs.cli_session_id)?; // Aide's own already (it started it)
        }
        if !id.is_empty() {
            return self.sessions.get(p, &id);
        }
        if !Path::new(&cs.cwd).is_dir() {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "claude_folder_gone",
                format!(
                    "the folder {} it worked in is no longer here, so it can't go on in it: go on with it in Claude, or start a new task in Aide",
                    cs.cwd
                ),
                &[("folder", &cs.cwd)],
            ));
        }
        let mut project = req.project_id.clone();
        if project.is_empty() {
            project = self.project_of_folder(&cs.cwd).await?;
        }
        if project.is_empty() {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "claude_no_project",
                format!(
                    "no project here holds {}, the folder it worked in: add that folder as a project (or name one) to go on with it in Aide",
                    cs.cwd
                ),
                &[("folder", &cs.cwd)],
            ));
        }
        let start = sv1::StartSessionRequest {
            idempotency_key: req.idempotency_key.clone(),
            project_id: project,
            agent: "claude".into(),
            prompt: req.prompt.clone(),
            title: cs.title.clone(),
            ..Default::default()
        };
        let ext = Resumed { r#ref: cs.cli_session_id.clone(), dir: cs.cwd.clone() };
        let ss = self.sessions.start_with(p, &start, StartOpts { ext: Some(ext), ..Default::default() }).await?;
        if let Err(e) = self.st.set(&continued_key(&cs.cli_session_id), ss.session_id.as_bytes()) {
            self.warn(
                "keeping which session goes on with a Claude session",
                &[("session", ss.session_id.clone()), ("err", crate::go_text(&e))],
            );
        }
        Ok(ss)
    }

    /// `projectOfFolder`: the project Claude Code may work in that holds
    /// dir: its folder or one above it, the nearest; else one whose
    /// repository dir is a worktree of (git's common dir is theirs); ""
    /// when none.
    async fn project_of_folder(&self, dir: &str) -> Result<String> {
        let ps: Vec<_> = self.st.projects()?.into_iter().filter(|p| p.allows_agent("claude")).collect();
        let d = real(dir);
        let mut best: Option<(usize, &str)> = None;
        for p in &ps {
            let root = real(&p.path);
            if crate::agysessions::is_path_inside(&d, &root) && best.is_none_or(|(n, _)| root.len() > n) {
                best = Some((root.len(), &p.id));
            }
        }
        if let Some((_, id)) = best {
            return Ok(id.to_string());
        }
        let common = git_common_dir(&d).await;
        if common.is_empty() {
            return Ok(String::new());
        }
        for p in &ps {
            if git_common_dir(&real(&p.path)).await == common {
                return Ok(p.id.clone());
            }
        }
        Ok(String::new())
    }

    // The calls.

    pub(crate) async fn rpc_list_claude_sessions(
        self: &Arc<Self>,
        p: Principal,
        _req: mv1::ListClaudeSessionsRequest,
    ) -> Result<mv1::ListClaudeSessionsResponse> {
        owner_only(&p)?;
        let n = self.clone();
        tokio::task::spawn_blocking(move || n.claude_sessions()).await.map_err(plain)?
    }

    pub(crate) async fn rpc_read_claude_session(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ReadClaudeSessionRequest,
    ) -> Result<mv1::ReadClaudeSessionResponse> {
        owner_only(&p)?;
        let n = self.clone();
        tokio::task::spawn_blocking(move || n.read_claude_session(&req)).await.map_err(plain)?
    }

    pub(crate) async fn rpc_continue_claude_session(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ContinueClaudeSessionRequest,
    ) -> Result<mv1::ContinueClaudeSessionResponse> {
        owner_only(&p)?;
        let ss = self.continue_claude_session(&p, &req).await?;
        Ok(mv1::ContinueClaudeSessionResponse { session: MessageField::some(ss), ..Default::default() })
    }

    /// ListClaudeSessions for an agent: those it may see as it sees DSH's,
    /// for its roster; the index folders are the owner's.
    pub(crate) async fn rpc_machine_list_claude_sessions(
        self: &Arc<Self>,
        p: Principal,
        _req: mv1::ListClaudeSessionsRequest,
    ) -> Result<mv1::ListClaudeSessionsResponse> {
        let n = self.clone();
        tokio::task::spawn_blocking(move || {
            let Some(visible) = n.external_visible(&p, "claude")? else { return Ok(Default::default()) };
            let mut all = n.claude_sessions()?;
            all.sessions.retain(|s| visible(&s.cwd));
            all.indexes.clear();
            Ok(all)
        })
        .await
        .map_err(plain)?
    }
}

#[cfg(test)]
#[path = "claudesessions_tests.rs"]
mod tests;
