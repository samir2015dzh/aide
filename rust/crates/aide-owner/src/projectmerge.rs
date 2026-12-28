//! `projectmerge.go`: merging projects (工单 #297) leaves what the owner
//! signed or keeps on the relay naming the old ids: an agent's grant lists
//! the project it may use, and a contact or Saved Agent says which project
//! its sessions start in. The machine starts a session asked for in a
//! merged project in the one kept (工单 #298), but a grant is checked
//! against the kept project and a grant can only be widened by the owner,
//! so the owner's devices set them to the kept project: once after a
//! merge, and again when a project list shows a merge whose grants and
//! contacts were not looked at yet (one made on another device, or one
//! this device could not finish).
//!
//! With `FolderIsProject` (internal/machine/projectmerge.go), how the owner
//! reads the project a folder already was from what AddProject answered.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aide_proto::aide::relay::v1::{BindPersonaSessionRequest, ListPersonasRequest, SavePersonaRequest};
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::localmachine::BoxFuture;
use crate::owner::Owner;
use crate::{Error, Result, go_text, plain};

/// `folderIsProject` opens what adding a folder that is a project already
/// says; the owner reads the project from it (`folder_is_project`), since
/// the machine answers with the message alone.
pub(crate) const FOLDER_IS_PROJECT: &str = "the folder is project ";

/// `FolderIsProject` is the project an AddProject's result says the
/// folder is already, if it says so.
pub(crate) fn folder_is_project(result: &str) -> Option<&str> {
    let rest = result.strip_prefix(FOLDER_IS_PROJECT)?;
    let (id, _) = rest.split_once(' ')?;
    (!id.is_empty()).then_some(id)
}

/// `repointRetry` is how soon a merge whose grants and contacts could not
/// all be decided on (the relay or a machine away) is looked at again.
const REPOINT_RETRY: Duration = Duration::from_secs(60);

/// `errRepointUnsure`: a grant may be used on a machine that did not
/// answer, which may have a project with the same id.
const ERR_REPOINT_UNSURE: &str = "a machine the grant may use did not answer";

/// Go's `errors.Join` of what failed: their texts a line each; none: no
/// error.
fn join(errs: Vec<Error>) -> Result<()> {
    if errs.is_empty() {
        return Ok(());
    }
    Err(plain(errs.iter().map(go_text).collect::<Vec<_>>().join("\n")))
}

/// The projects on each other machine.
type Others = HashMap<String, HashSet<String>>;

/// `mayUseMachine`.
pub(crate) fn may_use_machine(machines: &[String], m: &str) -> bool {
    machines.iter().any(|x| x == "*" || x == m)
}

/// `hasAnyOf`.
pub(crate) fn has_any_of(ids: &[String], of: &[String]) -> bool {
    ids.iter().any(|id| of.contains(id))
}

/// `repointedIDs` is a grant's project ids (ids, on machines) once the
/// projects drops on machine_id are merged into keep: others are the
/// projects on the other machines, away the machines that did not answer.
/// clash: keep is a project on another machine the grant may use, so it is
/// not added (nor a merged id taken out); unsure: a machine it may use did
/// not answer, so what that machine may have is left as it was.
pub(crate) fn repointed_ids(
    ids: &[String],
    machines: &[String],
    machine_id: &str,
    keep: &str,
    drops: &[String],
    others: &HashMap<String, HashSet<String>>,
    away: &HashSet<String>,
) -> (Vec<String>, bool, bool) {
    let elsewhere = |id: &str| -> (bool, bool) {
        for (m, there) in others {
            if m != machine_id && may_use_machine(machines, m) && there.contains(id) {
                return (true, false);
            }
        }
        for m in away {
            if m != machine_id && may_use_machine(machines, m) {
                return (false, true);
            }
        }
        (false, false)
    };
    let (mut clash, mut unsure) = (false, false);
    let mut out = ids.to_vec();
    if !out.iter().any(|id| id == keep) {
        match elsewhere(keep) {
            (_, true) => unsure = true,
            (true, _) => clash = true,
            _ => out.push(keep.to_string()),
        }
    }
    if out.iter().any(|id| id == keep) {
        out.retain(|id| {
            if !drops.contains(id) {
                return true;
            }
            let (has, u) = elsewhere(id);
            unsure = unsure || u;
            has || u
        });
    }
    (out, clash, unsure)
}

impl Owner {
    /// `repointMerged` sets what names the projects drops merged into keep
    /// on machine_id to keep: the grants (`repoint_grants`) and the
    /// contacts (`repoint_personas`). now runs it even when it ran lately.
    pub(crate) fn repoint_merged(
        self: &Arc<Self>,
        machine_id: &str,
        keep: &str,
        drops: &[String],
        now: bool,
    ) -> BoxFuture<'static, ()> {
        let o = self.clone();
        let (machine_id, keep) = (machine_id.to_string(), keep.to_string());
        let mut d = drops.to_vec();
        Box::pin(async move {
            if machine_id.is_empty() || keep.is_empty() || d.is_empty() || o.machine_only() {
                return;
            }
            d.sort();
            let key = format!("{machine_id}\x00{keep}\x00{}", d.join("\x00"));
            {
                let mut s = o.state.lock().unwrap();
                if let Some(next) = s.repointed.get(&key)
                    && !now
                    && Instant::now() < *next
                {
                    return;
                }
                // running, then done
                let forever = Instant::now()
                    .checked_add(Duration::from_secs(100 * 365 * 24 * 3600))
                    .unwrap_or_else(|| Instant::now() + Duration::from_secs(365 * 24 * 3600));
                s.repointed.insert(key.clone(), forever);
            }
            let work = async {
                let a = o.repoint_grants(&machine_id, &keep, &d).await;
                let b = o.repoint_personas(&machine_id, &keep, &d).await;
                join([a.err(), b.err()].into_iter().flatten().collect())
            };
            let err = match tokio::time::timeout(Duration::from_secs(30), work).await {
                Ok(r) => r.err(),
                Err(_) => Some(plain("context deadline exceeded")),
            };
            if let Some(e) = err {
                o.state.lock().unwrap().repointed.insert(key, Instant::now() + REPOINT_RETRY);
                o.warn(
                    "owner: merged projects: grants and contacts not all set to the kept project",
                    &[
                        ("machine", machine_id),
                        ("keep", keep),
                        ("merged", format!("[{}]", d.join(" "))),
                        ("err", go_text(&e)),
                    ],
                );
            }
        })
    }

    /// `repointGrants` signs again each grant that may use one of drops on
    /// machine_id with keep in its place. Project ids are one list for all
    /// the machines a grant may use, so:
    ///   - keep is added only if no other machine the grant may use has a
    ///     project keep (that would give the agent that project too); then
    ///     the grant is left as it is, and the owner decides.
    ///   - a merged id is taken out only if no other machine the grant may
    ///     use has a project with it (the agent keeps that one).
    ///
    /// A grant that may use every project, or Her's, is left as it is.
    async fn repoint_grants(self: &Arc<Self>, machine_id: &str, keep: &str, drops: &[String]) -> Result<()> {
        let clients = self.list_clients().await?;
        // The other machines' projects, and the machines that did not
        // answer; asked once, when a grant needs them.
        let mut looked: Option<(Others, HashSet<String>)> = None;
        let mut errs = Vec::new();
        for c in &clients {
            let ids = c.spec.as_option().map(|s| s.project_ids.clone()).unwrap_or_default();
            if c.revoked || !c.her_machine_id.is_empty() || !has_any_of(&ids, drops) {
                continue;
            }
            let g = match self.latest_grant(&c.grant_id).await {
                Ok(g) => g,
                Err(e) => {
                    errs.push(e);
                    continue;
                }
            };
            if !g.her_machine_id.is_empty()
                || g.project_ids.iter().any(|p| p == "*")
                || !may_use_machine(&g.machine_ids, machine_id)
                || !has_any_of(&g.project_ids, drops)
            {
                continue;
            }
            if looked.is_none() {
                let res = self.list_projects("").await?;
                let mut others: Others = HashMap::new();
                let mut away = HashSet::new();
                for p in &res.projects {
                    if p.machine_id == machine_id {
                        continue;
                    }
                    let there = others.entry(p.machine_id.clone()).or_default();
                    there.insert(p.project_id.clone());
                    // another machine's merged id is still asked for there
                    there.extend(p.merged_project_ids.iter().cloned());
                }
                for u in &res.unreachable {
                    if u.machine_id != machine_id {
                        away.insert(u.machine_id.clone());
                    }
                }
                looked = Some((others, away));
            }
            let (others, away) = looked.as_ref().unwrap();
            let (ids, clash, unsure) =
                repointed_ids(&g.project_ids, &g.machine_ids, machine_id, keep, drops, others, away);
            if clash {
                self.warn(
                    "owner: merged projects: a grant left as it is, the kept project's id is also a project on another machine it may use",
                    &[("grant", g.grant_id.clone()), ("client", g.client_label.clone()), ("keep", keep.to_string())],
                );
            }
            if unsure {
                errs.push(plain(format!("grant {}: {ERR_REPOINT_UNSURE}", g.grant_id)));
            }
            if ids == g.project_ids {
                continue;
            }
            let mut next = g.clone();
            next.project_ids = ids;
            if let Err(e) = self.publish_grant(next, g.version).await {
                errs.push(plain(format!("grant {}: {}", g.grant_id, go_text(&e))));
            }
        }
        join(errs)
    }

    /// `repointPersonas` sets each contact and Saved Agent whose sessions
    /// start in one of drops on machine_id to keep. Saving another project
    /// clears the session it talks in, which the machine moved to keep: it
    /// is bound again, so the conversation goes on.
    async fn repoint_personas(self: &Arc<Self>, machine_id: &str, keep: &str, drops: &[String]) -> Result<()> {
        let c = self.persona_control().await?;
        let res = match c.list_personas(ListPersonasRequest::default()).await {
            Ok(r) => r.into_owned(),
            // a relay without contacts has none to change
            Err(e) if e.code == ErrorCode::Unimplemented => return Ok(()),
            Err(e) => return Err(e),
        };
        let mut errs = Vec::new();
        for p in &res.personas {
            if p.machine_id != machine_id || !drops.contains(&p.project_id) {
                continue;
            }
            let mut next = p.clone();
            next.project_id = keep.to_string();
            let saved = match c
                .save_persona(SavePersonaRequest { persona: MessageField::some(next), ..Default::default() })
                .await
            {
                Ok(s) => s.into_owned(),
                Err(e) => {
                    errs.push(plain(format!("contact {}: {}", p.persona_id, go_text(&e))));
                    continue;
                }
            };
            let saved_session = saved.persona.as_option().map(|s| s.session_id.clone()).unwrap_or_default();
            if !p.session_id.is_empty() && saved_session != p.session_id {
                let req = BindPersonaSessionRequest {
                    persona_id: p.persona_id.clone(),
                    session_id: p.session_id.clone(),
                    ..Default::default()
                };
                if let Err(e) = c.bind_persona_session(req).await {
                    errs.push(plain(format!("contact {}: {}", p.persona_id, go_text(&e))));
                }
            }
        }
        join(errs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    /// TestRepointedIDs (工单 #298): a grant's project ids after a merge on
    /// work-mac of acme-2 into acme. Project ids are one list for all the
    /// machines a grant may use, so the kept id is added only when no
    /// other of them has a project by that id, and a merged id is taken
    /// out only when no other of them still has it.
    #[test]
    fn repointed_ids_cases() {
        let others: HashMap<String, HashSet<String>> = [
            ("build-box".to_string(), ["acme-2", "tools"].iter().map(|s| s.to_string()).collect()),
            ("lab-pc".to_string(), ["acme"].iter().map(|s| s.to_string()).collect()),
        ]
        .into_iter()
        .collect();
        let none = HashSet::new();
        let old_laptop: HashSet<String> = ["old-laptop".to_string()].into_iter().collect();
        struct Case<'a> {
            name: &'a str,
            ids: Vec<String>,
            machines: Vec<String>,
            away: &'a HashSet<String>,
            want: Vec<String>,
            clash: bool,
            unsure: bool,
        }
        let cases = [
            Case {
                name: "this machine only",
                ids: v(&["acme-2", "tools"]),
                machines: v(&["work-mac"]),
                away: &none,
                want: v(&["tools", "acme"]),
                clash: false,
                unsure: false,
            },
            Case {
                name: "kept already",
                ids: v(&["acme", "acme-2"]),
                machines: v(&["work-mac"]),
                away: &none,
                want: v(&["acme"]),
                clash: false,
                unsure: false,
            },
            Case {
                name: "another machine still has the old id",
                ids: v(&["acme-2"]),
                machines: v(&["work-mac", "build-box"]),
                away: &none,
                want: v(&["acme-2", "acme"]),
                clash: false,
                unsure: false,
            },
            Case {
                name: "another machine has the kept id",
                ids: v(&["acme-2"]),
                machines: v(&["*"]),
                away: &none,
                want: v(&["acme-2"]),
                clash: true,
                unsure: false,
            },
            Case {
                name: "a machine it may use is away",
                ids: v(&["acme-2"]),
                machines: v(&["work-mac", "old-laptop"]),
                away: &old_laptop,
                want: v(&["acme-2"]),
                clash: false,
                unsure: true,
            },
            Case {
                name: "a machine it may not use is away",
                ids: v(&["acme-2"]),
                machines: v(&["work-mac"]),
                away: &old_laptop,
                want: v(&["acme"]),
                clash: false,
                unsure: false,
            },
            Case {
                name: "several merged",
                ids: v(&["acme-2", "acme-3"]),
                machines: v(&["work-mac"]),
                away: &none,
                want: v(&["acme"]),
                clash: false,
                unsure: false,
            },
        ];
        for c in cases {
            let before = c.ids.clone();
            let (got, clash, unsure) =
                repointed_ids(&c.ids, &c.machines, "work-mac", "acme", &v(&["acme-2", "acme-3"]), &others, c.away);
            assert_eq!((got, clash, unsure), (c.want, c.clash, c.unsure), "{}", c.name);
            assert_eq!(c.ids, before, "{}: changed the grant's own list", c.name);
        }
    }

    /// What adding a folder that is a project already answers, read.
    #[test]
    fn folder_is_project_reads_the_answer() {
        assert_eq!(folder_is_project("the folder is project acme already: its agents are claude, codex"), Some("acme"));
        assert_eq!(folder_is_project("the folder is project acme already: its agents are all"), Some("acme"));
        assert_eq!(folder_is_project("the folder is project "), None);
        assert_eq!(folder_is_project("the folder is project  already"), None);
        assert_eq!(folder_is_project("added acme"), None);
        assert_eq!(folder_is_project(""), None);
    }

    #[test]
    fn grant_machines_and_ids() {
        assert!(may_use_machine(&v(&["*"]), "m"));
        assert!(may_use_machine(&v(&["a", "m"]), "m"));
        assert!(!may_use_machine(&v(&["a"]), "m"));
        assert!(has_any_of(&v(&["a", "b"]), &v(&["b"])));
        assert!(!has_any_of(&v(&["a"]), &v(&["b"])));
        assert!(join(Vec::new()).is_ok());
        let e = join(vec![plain("one"), Error::new(ErrorCode::NotFound, "two")]).unwrap_err();
        assert_eq!(go_text(&e), "one\nnot_found: two");
    }
}
