//! `restart.go` (M3.4): the session's engine process ended and launched
//! again with the same conversation context, history and workspace
//! (工单 #258), for any agent that can resume a session; an explicit
//! failed precondition when it cannot.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use aide_proto::aide::session::v1::{
    FailureKind, RestartSessionResponse, SessionEvent, SessionRestarted, SessionStatus, session_event::Kind,
};
use connectrpc::ErrorCode;

use crate::Result;
use crate::sessions::{Principal, PrincipalKind, Sessions, go, reason};
use crate::workspacereq::workspace_prompt;

/// How long a restart waits for a start being prepared to stop, and for
/// the old process to end.
const RESTART_WAIT: Duration = Duration::from_secs(5);

impl Sessions {
    /// `Restart`.
    pub(crate) async fn restart(&self, p: &Principal, id: &str) -> Result<RestartSessionResponse> {
        let (l, _) = self.find(p, id, p.kind != PrincipalKind::Owner)?;
        let Some(l) = l else {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "session_archived",
                format!("session {id} is archived"),
                &[],
            ));
        };
        let (agent, project_id, worktree) = {
            let st = l.mu.lock().unwrap();
            (st.row.agent.clone(), st.row.project_id.clone(), st.row.worktree.clone())
        };
        let Some(n) = self.machine() else { return Err(crate::plain("the machine is closed")) };
        let Some(prov) = n.provider(&agent) else {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "restart_unsupported",
                format!(
                    "engine {} is not available on this machine and cannot be restarted",
                    aide_base::goquote::quote(&agent)
                ),
                &[("agent", &agent)],
            ));
        };
        // What it says it can do, else what its kind can (every kind
        // resumes, acpregistry.go's defaultCapabilitiesFor).
        if let Some((caps, _)) = prov.observed_capabilities()
            && !caps.restart
            && !caps.resume
        {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "restart_unsupported",
                format!(
                    "engine {} does not support resuming a session after restart",
                    aide_base::goquote::quote(&agent)
                ),
                &[("agent", &agent)],
            ));
        }

        // The process there is, stopped with its turn.
        let by = format!("restarted by {}", p.id());
        let mut prev_pid = 0i32;
        let mut old: Option<Arc<dyn aide_provider::Session>> = None;
        let mut was_active = false;
        let status = {
            let mut st = l.mu.lock().unwrap();
            if let Some(s) = &st.sess {
                old = Some(s.clone());
                prev_pid = s.pgid();
            } else if st.row.pgid > 0 {
                prev_pid = st.row.pgid as i32;
            }
            let status = st.row.status;
            if status == SessionStatus::SESSION_STATUS_RUNNING || status == SessionStatus::SESSION_STATUS_WAITING_INPUT
            {
                was_active = true;
                st.finishing = true;
            }
            if status != SessionStatus::SESSION_STATUS_QUEUED && status != SessionStatus::SESSION_STATUS_PREPARING {
                st.sess = None;
                st.row.pgid = 0;
                st.row.pgid_start = 0;
            }
            status
        };
        if status == SessionStatus::SESSION_STATUS_QUEUED || status == SessionStatus::SESSION_STATUS_PREPARING {
            self.interrupt(&l, &by);
            let deadline = Instant::now() + RESTART_WAIT;
            while Instant::now() < deadline {
                let cur = {
                    let mut st = l.mu.lock().unwrap();
                    if old.is_none()
                        && let Some(s) = st.sess.take()
                    {
                        prev_pid = s.pgid();
                        old = Some(s);
                        st.row.pgid = 0;
                        st.row.pgid_start = 0;
                    }
                    st.row.status
                };
                if cur != SessionStatus::SESSION_STATUS_QUEUED && cur != SessionStatus::SESSION_STATUS_PREPARING {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        if let Some(ps) = &old {
            let _ = ps.close().await;
            let _ = tokio::time::timeout(RESTART_WAIT, ps.done().wait()).await;
        }
        if was_active {
            let f = aide_provider::Failure::new(FailureKind::FAILURE_KIND_INTERRUPTED, by.clone());
            let e = aide_provider::Event {
                kind: aide_provider::EventKind::TurnCompleted,
                is_error: true,
                text: f.message.clone(),
                failure: Some(f),
                ..Default::default()
            };
            self.finish_turn(&l, e, SessionStatus::SESSION_STATUS_IDLE).await;
        }

        // A crashed or stuck state cleared, so the restarted session is
        // clean and usable.
        let (provider_ref, account, spec0) = {
            let mut st = l.mu.lock().unwrap();
            st.row.error.clear();
            st.row.progress.last_failure = Default::default();
            st.row.progress.pending_question = Default::default();
            st.row.progress.current_tool.clear();
            st.row.progress.phase.clear();
            st.row.progress.turn_started_at = Default::default();
            if st.row.status != SessionStatus::SESSION_STATUS_IDLE {
                self.set_status_locked(&mut st, SessionStatus::SESSION_STATUS_IDLE);
            }
            if !st.row.meta_loaded {
                st.row.meta = self.load_session_meta(id);
                st.row.meta_loaded = true;
            }
            let spec = aide_provider::StartSpec {
                work_dir: worktree.clone(),
                model_scope: format!("{project_id}/{id}"),
                model: st.row.model.clone(),
                effort: st.row.effort.clone(),
                speed: st.row.speed,
                mode: st.row.mode.clone(),
                acp_auto_allow: st.row.meta.acp_auto_allow.clone(),
                title: st.row.title.clone(),
                auto_title: st.row.meta.title_by.is_empty(),
                gate: Some(crate::gate::gate(
                    id.to_string(),
                    st.row.created_by.clone(),
                    st.warm_flag.clone(),
                    Some(n.audit.clone()),
                )),
                resume_ref: st.row.provider_ref.clone(),
                standby: true,
                ..Default::default()
            };
            let saved = (st.row.meta.system_prompt.clone(), st.row.meta.mcp_servers.clone(), st.row.created_by.clone());
            (st.row.provider_ref.clone(), st.row.account.clone(), (spec, saved))
        };

        // The engine relaunched at once, standing by, when the session has
        // a workspace and a conversation to resume, so its process changes
        // without spending a turn or changing its history.
        let mut new_pid = 0i32;
        let proj = self.session_project(&project_id, &worktree).ok().flatten();
        if let Some(proj) = proj.filter(|_| !worktree.is_empty() && !provider_ref.is_empty()) {
            let (mut spec, (system_prompt, saved_mcp, created_by)) = spec0;
            let tmp = aide_base::paths::join(&[&self.data_dir, "sessions", id, "tmp"]);
            let _ = std::fs::create_dir_all(&tmp);
            let files = self.attachments_dir(id);
            let _ = std::fs::create_dir_all(&files);
            let mut env = aide_proc::shellenv::env(&tmp);
            env.extend(aide_base::brandenv::both("SESSION", id));
            let pre = aide_base::brandenv::PREFIX;
            if let Ok(base) = self.st.session_ports(id) {
                env.push(format!("{pre}PORT_BASE={base}"));
                env.push(format!("{pre}PORT_COUNT={}", crate::store::PORT_BLOCK));
            }
            env.push(format!("{pre}WORKTREE={worktree}"));
            spec.env = env;
            spec.temp_dir = tmp;
            spec.read_dirs = vec![files];
            spec.project = proj.id.clone();
            spec.ceiling = crate::defaults::claude_ceiling(&agent, Some(&proj));
            spec.mcp_servers.extend(n.mcp_servers(id));
            spec.mcp_servers.extend(saved_mcp.iter().map(|m| m.server()));
            spec.instructions = combine_instructions(&[&workspace_prompt(&proj.path), &system_prompt]);
            spec.requester = n.known_clients().get(&created_by).map(|c| c.label.clone()).unwrap_or_default();
            let _hold = match n.account_env(&agent, &account) {
                Ok(a) => {
                    spec.env.extend(a.env);
                    a.hold
                }
                Err(_) => Default::default(),
            };
            match prov.start(spec).await {
                Ok(started) => {
                    let ps = started.session.clone();
                    let pg_start = aide_provider::proc_start(ps.pgid());
                    let mine = {
                        let mut st = l.mu.lock().unwrap();
                        if st.sess.is_none() && st.row.status == SessionStatus::SESSION_STATUS_IDLE {
                            st.sess = Some(ps.clone());
                            st.row.pgid = ps.pgid() as i64;
                            st.row.pgid_start = pg_start;
                            st.idle_since = SystemTime::now();
                            new_pid = ps.pgid();
                            true
                        } else {
                            false
                        }
                    };
                    if mine {
                        if let Some(s) = self.arc() {
                            go(s.pump(l.clone(), ps, started.events));
                        }
                    } else {
                        let _ = ps.close().await;
                    }
                }
                Err(e) => self.warn(
                    "standby relaunch after restart deferred to next turn",
                    &[("session", id.into()), ("agent", agent.clone()), ("err", e.to_string())],
                ),
            }
        }

        self.emit(
            &l,
            SessionEvent {
                kind: Some(Kind::SessionRestarted(Box::new(SessionRestarted {
                    previous_pid: prev_pid,
                    new_pid,
                    by: p.id(),
                    ..Default::default()
                }))),
                ..Default::default()
            },
        );
        self.store_row(&l, false);
        self.audit_log(crate::audit::AuditRecord {
            kind: "session.restart".into(),
            subject: p.id(),
            session: id.into(),
            decision: "allow".into(),
            detail: format!("agent={agent} prev_pid={prev_pid} new_pid={new_pid}"),
            ..Default::default()
        });
        let sess = {
            let st = l.mu.lock().unwrap();
            self.to_proto(&st.row)
        };
        Ok(RestartSessionResponse {
            session: buffa::MessageField::some(sess),
            previous_pid: prev_pid,
            new_pid,
            ..Default::default()
        })
    }
}

/// `combineInstructions`: the parts that are set, a blank line apart.
pub(crate) fn combine_instructions(parts: &[&str]) -> String {
    parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join("\n\n")
}
