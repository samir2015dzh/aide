//! `dshsessions.go`: DeepSeek Harness's own sessions (dshnative): those
//! the owner opened in DSH Desktop, or another tool started, beside the
//! ones Aide started. The owner reads them, and sends messages to those
//! they take over (dshtakeover.rs); an agent reads them within its grant.

use aide_identity::pb::TaskVisibility;
use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};
use aide_provider::acp::dshnative;
use connectrpc::ErrorCode;

use crate::sessions::{Principal, PrincipalKind};
use crate::{Machine, Result, cerr};

/// Who may read a DSH session that works in a folder; None: none.
pub(crate) type Visible = Box<dyn Fn(&str) -> bool + Send + Sync>;

/// `withReal`: dir, and where it leads when a symbolic link is on the way.
pub(crate) fn with_real(dir: &str) -> Vec<String> {
    let mut out = vec![dir.to_string()];
    if let Ok(real) = aide_base::paths::real(dir) {
        let real = real.to_string_lossy().into_owned();
        if real != dir {
            out.push(real);
        }
    }
    out
}

/// `within`: cwd (once symlinks are resolved when it exists) is one of
/// roots, or in one.
pub(crate) fn within(roots: &[String], cwd: &str) -> bool {
    if cwd.is_empty() {
        return false;
    }
    let check = match aide_base::paths::real(cwd) {
        Ok(real) => real.to_string_lossy().into_owned(),
        Err(_) => aide_base::paths::clean(cwd),
    };
    roots.iter().any(|root| crate::agysessions::is_path_inside(&check, root))
}

impl Machine {
    /// `dshnative.Home(shellenv.Environ())`: DSH's home, as the login shell
    /// tells it.
    pub(crate) fn dsh_home(&self) -> std::result::Result<String, aide_provider::Error> {
        dshnative::home(&crate::agysessions::shell_environ(&self.sessions.data_dir))
    }

    /// `dshVisible`: whether p may read a DSH session that works in cwd;
    /// None when it may read none.
    pub(crate) fn dsh_visible(&self, p: &Principal) -> Result<Option<Visible>> {
        self.external_visible(p, crate::defaults::DSH_AGENT)
    }

    /// `externalVisible`: whether p may read an external session of agent
    /// (DSH or Claude Code) that works in cwd; None when it may read none.
    /// The owner reads every one. No external session is an agent's own, so
    /// an agent reads them only with a grant that lets it see sessions it
    /// did not start (TASK_VISIBILITY_ALL), allows agent, and covers the
    /// session's project.
    pub(crate) fn external_visible(&self, p: &Principal, agent: &str) -> Result<Option<Visible>> {
        if p.kind == PrincipalKind::Owner {
            return Ok(Some(Box::new(|_| true)));
        }
        let Some(g) = p.grant.as_ref() else { return Ok(None) };
        if p.kind != PrincipalKind::Client
            || g.task_visibility != TaskVisibility::TASK_VISIBILITY_ALL
            || !aide_identity::allows(&g.agents, agent)
        {
            return Ok(None);
        }
        // Never the DSH plugin's install sessions, in its folder, whether its
        // project is registered now or was let go after its install (工单 #283).
        let mut deny = Vec::new();
        if let Ok(Some(proj)) = self.st.project(crate::projectname::AIDE_BRIDGE_PROJECT)
            && !proj.path.is_empty()
        {
            deny.extend(with_real(&proj.path));
        }
        if let Ok(home) = self.dsh_home() {
            deny.extend(with_real(&crate::dshbridge::bridge_dir(&home)));
        }
        if g.project_ids.iter().any(|p| p == "*") {
            if deny.is_empty() {
                return Ok(Some(Box::new(|_| true)));
            }
            return Ok(Some(Box::new(move |cwd| !within(&deny, cwd))));
        }
        let mut roots = Vec::new();
        for pr in self.st.projects()? {
            if pr.id == crate::projectname::AIDE_BRIDGE_PROJECT {
                continue;
            }
            if aide_identity::allows(&g.project_ids, &pr.id) {
                roots.extend(with_real(&pr.path));
            }
        }
        Ok(Some(Box::new(move |cwd| within(&roots, cwd) && !within(&deny, cwd))))
    }

    /// `DSHSessions`: the DSH sessions in the DSH home this machine's agents
    /// use, but those Aide started: by the DSH session id each recorded
    /// (provider_ref), and by the folder, a session's worktree. The owner
    /// also learns the state of the Aide bridge plugin, and which DSH home
    /// was read.
    pub(crate) async fn dsh_sessions_owner(&self) -> Result<mv1::ListDSHSessionsResponse> {
        let mut res = self.dsh_sessions(&|_| true)?;
        if let Ok(home) = self.dsh_home() {
            res.bridge = buffa::MessageField::some(self.dsh_bridge_state(&home).await);
            res.dsh_home = home;
        }
        Ok(res)
    }

    /// `dshSessions`: DSHSessions, of the sessions that work in a folder
    /// visible takes.
    pub(crate) fn dsh_sessions(&self, visible: &dyn Fn(&str) -> bool) -> Result<mv1::ListDSHSessionsResponse> {
        let home = self.dsh_home().map_err(crate::plain)?;
        let mut refs = self.st.provider_refs()?;
        for k in self.st.with_prefix(crate::dshtidy::DSH_SHELL_PREFIX)?.into_keys() {
            // Aide's too, though no session of its kept the id
            refs.insert(k.trim_start_matches(crate::dshtidy::DSH_SHELL_PREFIX).to_string());
        }
        let roots = with_real(&self.sessions.ws().root);
        let skip = |id: &str, cwd: &str| refs.contains(id) || within(&roots, cwd) || !visible(cwd);
        let mut list = dshnative::list(&home, Some(&skip)).map_err(crate::plain)?;
        for s in &mut list {
            s.takeover = self.dsh_taken_over(&s.session_id);
        }
        Ok(mv1::ListDSHSessionsResponse { sessions: list, ..Default::default() })
    }

    /// `readDSHSession`: ReadDSHSession; with visible, only of a session
    /// dsh_sessions(visible) would list (as far as the session tells: not
    /// whether it is a subagent's).
    pub(crate) fn read_dsh_session(
        &self,
        req: &mv1::ReadDSHSessionRequest,
        visible: Option<&dyn Fn(&str) -> bool>,
    ) -> Result<mv1::ReadDSHSessionResponse> {
        if req.after_seq > 0 && req.before_seq > 0 {
            return Err(cerr(ErrorCode::InvalidArgument, "give after_seq or before_seq, not both"));
        }
        let limit = match req.limit {
            0 => 50,
            l if l > 1000 => return Err(cerr(ErrorCode::InvalidArgument, "at most 1000 events per page")),
            l => l as usize,
        };
        let home = self.dsh_home().map_err(crate::plain)?;
        let sender = |rpc_id: &str| self.dsh_sender(rpc_id);
        let mut got = dshnative::read_as(&home, &req.session_id, Some(&sender));
        if let (Ok((s, _)), Some(visible)) = (&got, visible) {
            let refs = self.st.provider_refs()?;
            if refs.contains(&s.session_id) || within(&with_real(&self.sessions.ws().root), &s.cwd) || !visible(&s.cwd)
            {
                got = Err(aide_provider::Error::new(dshnative::NOT_FOUND));
            }
        }
        let (mut s, evs) = match got {
            Ok(v) => v,
            Err(e) if dshnative::is_not_found(&e) => {
                return Err(cerr(
                    ErrorCode::NotFound,
                    format!("DSH has no session {} here", aide_base::goquote::quote(&req.session_id)),
                ));
            }
            Err(e) => return Err(crate::plain(e)),
        };
        s.takeover = self.dsh_taken_over(&s.session_id);
        let evs = evs.unwrap_or_default();
        let (mut events, more_before, more_after) =
            crate::agysessions::event_page(&evs, req.after_seq, req.before_seq, limit);
        if req.view == sv1::EventView::EVENT_VIEW_BASIC {
            events = events.into_iter().map(aide_session::machineviews::basic_event).collect();
        }
        Ok(mv1::ReadDSHSessionResponse {
            session: buffa::MessageField::some(s),
            events,
            has_more_before: more_before,
            has_more_after: more_after,
            ..Default::default()
        })
    }
}
