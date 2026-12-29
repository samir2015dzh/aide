//! `agysessions.go`: the conversations the Antigravity app keeps here
//! (工单 #184, #207, #208; docs/antigravity-sessions.md), beside the
//! sessions Aide started with Antigravity, which are the ACP server's and
//! kept apart; owner only, read only. And an Aide session's detailed
//! stats (SessionStats, 工单 #208, #214).

use std::collections::HashSet;
use std::time::SystemTime;

use aide_agy::agyapp;
use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::sessions::{Principal, Sessions};
use crate::writer::WriteOp;
use crate::{Machine, Result, cerr};

/// `sameCleanPath`.
fn same_clean_path(a: &str, b: &str) -> bool {
    let (ca, cb) = (aide_base::paths::clean(a), aide_base::paths::clean(b));
    if cfg!(windows) { fold(&ca) == fold(&cb) } else { ca == cb }
}

/// Windows' paths compared as `strings.EqualFold` compares them (its
/// simple folding, to lower case here).
fn fold(s: &str) -> String {
    s.chars().map(aide_base::unicode::to_lower).collect()
}

/// `isPathInside`: child is root or under it.
pub(crate) fn is_path_inside(child: &str, root: &str) -> bool {
    if child.trim().is_empty() || root.trim().is_empty() {
        return false;
    }
    let (mut cc, mut cr) = (aide_base::paths::clean(child), aide_base::paths::clean(root));
    if cfg!(windows) {
        cc = fold(&cc);
        cr = fold(&cr);
    }
    if cc == cr {
        return true;
    }
    let sep = std::path::MAIN_SEPARATOR_STR;
    if !cr.ends_with(sep) {
        cr.push_str(sep);
    }
    cc.starts_with(&cr)
}

/// `existingAgyFolders`: the folders there, each once.
fn existing_agy_folders(candidates: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for dir in candidates {
        if dir.is_empty() || !std::fs::metadata(&dir).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        if !out.iter().any(|x| same_clean_path(x, &dir)) {
            out.push(dir);
        }
    }
    out
}

/// Tests' stand-in for the login shell's environment (Go's tests set the
/// process's, `t.Setenv`), by the machine's data folder.
#[cfg(test)]
pub(crate) static TEST_ENV: std::sync::Mutex<Vec<(String, Vec<String>)>> = std::sync::Mutex::new(Vec::new());

/// `shellenv.Environ()`, as the machine of data_dir sees it.
fn shell_environ(_data_dir: &str) -> Vec<String> {
    #[cfg(test)]
    if let Some((_, env)) = TEST_ENV.lock().unwrap().iter().find(|(d, _)| d == _data_dir) {
        return env.clone();
    }
    aide_proc::shellenv::environ()
}

/// `eventPage` (dshsessions.go): up to limit of evs (in seq order), those
/// right after after when it is set, else those right before before (0:
/// the latest); and whether there are more before and after them.
pub(crate) fn event_page(
    evs: &[sv1::SessionEvent],
    after: u64,
    before: u64,
    limit: usize,
) -> (Vec<sv1::SessionEvent>, bool, bool) {
    let (i, j) = if after > 0 {
        let i = evs.partition_point(|e| e.seq <= after);
        (i, (i + limit).min(evs.len()))
    } else {
        let j = if before > 0 { evs.partition_point(|e| e.seq < before) } else { evs.len() };
        (j.saturating_sub(limit), j)
    };
    (evs[i..j].to_vec(), i > 0, j < evs.len())
}

impl Machine {
    /// `agyFolders`: the archive folders there, from the active Antigravity
    /// account's environment and the login shell's (工单 #207).
    pub(crate) fn agy_folders(&self) -> Vec<String> {
        self.agy_folders_for_account(&crate::pending_m42::active_account("antigravity"))
    }

    /// `agyFoldersForAccount`.
    pub(crate) fn agy_folders_for_account(&self, account: &str) -> Vec<String> {
        let shell = shell_environ(&self.sessions.data_dir);
        let mut candidates = Vec::new();
        if let Ok(Some(env)) = crate::pending_m42::account_env("antigravity", account)
            && !env.is_empty()
        {
            let mut merged = shell.clone();
            merged.extend(env);
            candidates.extend(agyapp::folders_for(&merged));
        }
        candidates.extend(agyapp::folders_for(&shell));
        existing_agy_folders(candidates)
    }

    /// `managedProviderRefs`: the provider conversations of Aide's sessions,
    /// stored and live.
    fn managed_provider_refs(&self) -> HashSet<String> {
        let mut refs = self.st.provider_refs().unwrap_or_default();
        let ls: Vec<_> = self.sessions.mu.lock().unwrap().values().cloned().collect();
        for l in ls {
            let st = l.mu.lock().unwrap();
            if !st.row.provider_ref.is_empty() {
                refs.insert(st.row.provider_ref.clone());
            }
        }
        refs
    }

    /// `isManagedAgyWorktree`: cwd is in Aide's worktrees.
    fn is_managed_agy_worktree(&self, cwd: &str) -> bool {
        let data = &self.sessions.data_dir;
        !cwd.is_empty() && !data.is_empty() && is_path_inside(cwd, &aide_base::paths::join(&[data, "worktrees"]))
    }

    /// `AntigravitySessions`: the app's conversations here, less those of
    /// Aide's sessions (by provider_ref) and those in Aide's worktrees
    /// (工单 #184, #207).
    pub(crate) fn antigravity_sessions(&self) -> mv1::ListAntigravitySessionsResponse {
        let folders = self.agy_folders();
        if folders.is_empty() {
            return mv1::ListAntigravitySessionsResponse::default();
        }
        let refs = self.managed_provider_refs();
        let sessions = agyapp::list_folders(&folders)
            .into_iter()
            .filter(|s| !refs.contains(&s.session_id) && !self.is_managed_agy_worktree(&s.cwd))
            .collect();
        mv1::ListAntigravitySessionsResponse { sessions, folder: folders[0].clone(), ..Default::default() }
    }

    /// `ReadAntigravitySession`: one, its conversation paged as ListEvents
    /// pages, with its detailed stats (工单 #207, #208).
    pub(crate) fn read_antigravity_session(
        &self,
        req: &mv1::ReadAntigravitySessionRequest,
    ) -> Result<mv1::ReadAntigravitySessionResponse> {
        if req.after_seq > 0 && req.before_seq > 0 {
            return Err(cerr(ErrorCode::InvalidArgument, "give after_seq or before_seq, not both"));
        }
        let limit = match req.limit {
            0 => 50,
            n if n > 1000 => return Err(cerr(ErrorCode::InvalidArgument, "at most 1000 events per page")),
            n => n as usize,
        };
        let folders = self.agy_folders();
        if folders.is_empty() {
            return Err(cerr(ErrorCode::NotFound, "the Antigravity app keeps no conversations on this machine"));
        }
        let Ok((s, evs, stats)) = agyapp::read_folders(&folders, &req.session_id, SystemTime::now()) else {
            return Err(cerr(
                ErrorCode::NotFound,
                format!("the Antigravity app has no conversation {} here", aide_base::goquote::quote(&req.session_id)),
            ));
        };
        let (mut events, has_more_before, has_more_after) = event_page(&evs, req.after_seq, req.before_seq, limit);
        if req.view == sv1::EventView::EVENT_VIEW_BASIC {
            events = events.into_iter().map(aide_session::machineviews::basic_event).collect();
        }
        Ok(mv1::ReadAntigravitySessionResponse {
            session: MessageField::some(s),
            events,
            has_more_before,
            has_more_after,
            stats: MessageField::some(stats),
            ..Default::default()
        })
    }

    /// `SearchAntigravitySessions`: the app's archives here and Aide's
    /// Antigravity sessions searched (工单 #208); the sessions' events
    /// written so far stored first (the caller's `sync`).
    pub(crate) fn search_antigravity_sessions(
        &self,
        req: &mv1::SearchAntigravitySessionsRequest,
    ) -> mv1::SearchAntigravitySessionsResponse {
        let query = req.query.trim();
        if query.is_empty() {
            return mv1::SearchAntigravitySessionsResponse::default();
        }
        let limit = match req.limit {
            0 => 40,
            n => n.min(200),
        };
        let folders = self.agy_folders();
        let refs = self.managed_provider_refs();
        let mut hits = Vec::new();
        if !folders.is_empty() {
            for h in agyapp::search_archive(&folders, query, &req.scope, i64::from(limit), &refs) {
                if !self.is_managed_agy_worktree(&h.cwd) {
                    hits.push(h);
                }
            }
        }
        let rows = self.st.sessions("agent = ?", &[&"antigravity"]).unwrap_or_default();
        for r in rows {
            let evs = match self.sessions.all_events(&r.id) {
                Ok(evs) if !evs.is_empty() => evs,
                _ => continue,
            };
            let sp = self.sessions.to_proto(&r);
            for mut h in agyapp::search_session_events(&sp, &evs, query, &req.scope, 5) {
                if h.cwd.is_empty() {
                    h.cwd = r.worktree.clone();
                }
                hits.push(h);
            }
        }
        let at = |h: &mv1::AntigravitySearchHit| h.timestamp.as_option().map_or((0, 0), |t| (t.seconds, t.nanos));
        hits.sort_by(|a, b| {
            at(b).cmp(&at(a)).then_with(|| a.session_id.cmp(&b.session_id)).then_with(|| b.event_seq.cmp(&a.event_seq))
        });
        hits.truncate(limit as usize);
        mv1::SearchAntigravitySessionsResponse { hits, ..Default::default() }
    }
}

impl Sessions {
    /// `agyFoldersFor`: the archive folders account's sessions see.
    fn agy_folders_for(&self, account: &str) -> Vec<String> {
        match self.machine() {
            Some(n) => n.agy_folders_for_account(account),
            None => existing_agy_folders(agyapp::folders_for(&shell_environ(&self.data_dir))),
        }
    }

    /// `allEvents`: all of a session's stored events, 1000 a read.
    pub(crate) fn all_events(&self, session_id: &str) -> Result<Vec<sv1::SessionEvent>> {
        let mut all = Vec::new();
        let mut after = 0;
        loop {
            let batch = self.st.events(session_id, after, 1000)?;
            let n = batch.len();
            if let Some(last) = batch.last() {
                after = last.seq;
            }
            all.extend(batch);
            if n < 1000 {
                return Ok(all);
            }
        }
    }

    /// `SessionStats`: an Aide session's detailed stats, with the archive's
    /// and its metadata's warm-ups (工单 #208, #214).
    pub(crate) async fn session_stats(&self, p: &Principal, id: &str) -> Result<sv1::AntigravitySessionStats> {
        let (l, r) = self.find(p, id, false)?;
        let _ = self.sync(WriteOp::default()).await;
        let pick = |r: &crate::store::SessionRow| {
            let model = if r.agent_model.is_empty() { r.model.clone() } else { r.agent_model.clone() };
            let ctx = r.progress.usage.as_option().map_or(0, |u| u.context_tokens);
            (model, r.provider_ref.clone(), r.account.clone(), r.agent.clone(), ctx)
        };
        let (meta, (model, provider_ref, account, agent, ctx_tok)) = match &l {
            Some(l) => {
                let mut st = l.mu.lock().unwrap();
                if !st.row.meta_loaded {
                    st.row.meta = self.load_session_meta(id);
                    st.row.meta_loaded = true;
                }
                (st.row.meta.clone(), pick(&st.row))
            }
            None => (self.meta_of_row(&r), pick(&r)),
        };
        let evs = self.all_events(id)?;
        let now = SystemTime::now();
        let folders = self.agy_folders_for(&account);
        let mut stats =
            agyapp::compute_stats_from_events(id, &model, &evs, &folders, &provider_ref, meta.auto_warmup, now);
        stats.warmup_count = stats.warmup_count.max(meta.warmup_count);
        stats.warmup_input_tokens = stats.warmup_input_tokens.max(meta.warmup_input_tokens);
        stats.warmup_output_tokens = stats.warmup_output_tokens.max(meta.warmup_output_tokens);
        if agent == "antigravity" {
            let eff_ctx = ctx_tok.max(stats.context_used_tokens).max(meta.prev_context_tokens);
            if !meta.last_cache_at.is_zero() || !stats.cache_status.is_set() {
                // buildLiveCacheStatus is M4.1's: none before it.
                if let Some(cs) = crate::pending_m41::live_cache_status(eff_ctx, &meta, now) {
                    stats.cache_status = MessageField::some(cs);
                }
            } else if let Some(cs) = stats.cache_status.as_option_mut() {
                cs.auto_warmup = meta.auto_warmup;
                cs.warmup_count = cs.warmup_count.max(meta.warmup_count);
                cs.warmup_input_tokens = cs.warmup_input_tokens.max(meta.warmup_input_tokens);
                cs.warmup_output_tokens = cs.warmup_output_tokens.max(meta.warmup_output_tokens);
                if !meta.last_drop_cause.is_empty() {
                    cs.last_drop_cause = meta.last_drop_cause.clone();
                    cs.last_drop_wasted_tokens = meta.last_drop_wasted_tokens;
                }
            }
        }
        Ok(stats)
    }
}

#[cfg(test)]
#[path = "agysessions_tests.rs"]
mod tests;
