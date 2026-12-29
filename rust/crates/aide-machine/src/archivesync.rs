//! `archivesync.go` (M3.4): archived on both sides (工单 #67 rule 6). A
//! session Aide runs is also a conversation in its agent's own app (DSH
//! Desktop's sidebar, the Claude desktop app's list). Archiving or
//! unarchiving it in Aide does the same there (archive_in_agent). The other
//! way, sync_archives looks at those apps every so often: a conversation the
//! owner archived or unarchived there since the last look is archived or
//! unarchived in Aide. What each app said at the last look is kept
//! (archive-sync.json), so a change made while this machine was off is
//! still seen; the first look only learns it.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::SessionStatus;
use tokio_util::sync::CancellationToken;

use crate::machine::Machine;
use crate::sessions::{Principal, Sessions};
use crate::store::SessionRow;

/// `archiveSyncEvery`.
pub(crate) const ARCHIVE_SYNC_EVERY: Duration = Duration::from_secs(30);

impl Sessions {
    /// `archiveSeenPath`.
    pub(crate) fn archive_seen_path(&self) -> String {
        aide_base::paths::join(&[&self.data_dir, "archive-sync.json"])
    }

    /// `SyncArchives`: what the owner archived or unarchived in the agents'
    /// own apps, followed here.
    pub(crate) async fn sync_archives(&self) {
        let Some(n) = self.machine() else { return };
        let Ok(rows) = self.st.sessions("provider_ref != ''", &[]) else { return };
        let mut by_agent: HashMap<String, Vec<SessionRow>> = HashMap::new();
        for r in rows {
            by_agent.entry(r.agent.clone()).or_default().push(r);
        }
        {
            let mut a = n.m3_4.archives.lock().unwrap();
            if !a.read {
                a.read = true;
                if let Ok(b) = std::fs::read(self.archive_seen_path())
                    && let Ok(seen) = serde_json::from_slice::<HashMap<String, bool>>(&b)
                {
                    a.seen = seen;
                }
            }
        }
        let owner = Principal::owner();
        let mut changed = false;
        for (agent, list) in by_agent {
            let there = {
                let Some(p) = n.provider(&agent) else { continue };
                let Some(reader) = p.as_archive_reader() else { continue };
                let refs: Vec<String> = list.iter().map(|r| r.provider_ref.clone()).collect();
                reader.archived(&refs).unwrap_or_default()
            };
            for r in &list {
                let Some(&now) = there.get(&r.provider_ref) else { continue };
                let was = n.m3_4.archives.lock().unwrap().seen.get(&r.provider_ref).copied();
                if was == Some(now) {
                    continue;
                }
                // As the session is now (its stored row may lag a live change).
                let mut in_aide = r.status == SessionStatus::SESSION_STATUS_ARCHIVED;
                if let Ok(cur) = self.get(&owner, &r.id) {
                    in_aide = cur.status == SessionStatus::SESSION_STATUS_ARCHIVED;
                }
                if was.is_some() && now != in_aide {
                    let res = if now { self.archive(&owner, &r.id).await } else { self.unarchive(&owner, &r.id).await };
                    if let Err(e) = res {
                        // A turn in progress, say: tried again at the next look.
                        self.info(
                            "following an archive in the agent's app",
                            &[("session", r.id.clone()), ("archived", now.to_string()), ("err", crate::go_text(&e))],
                        );
                        continue;
                    }
                    self.info(
                        "followed an archive in the agent's app",
                        &[("session", r.id.clone()), ("archived", now.to_string())],
                    );
                }
                n.m3_4.archives.lock().unwrap().seen.insert(r.provider_ref.clone(), now);
                changed = true;
            }
        }
        if changed {
            let b = {
                let a = n.m3_4.archives.lock().unwrap();
                let sorted: std::collections::BTreeMap<_, _> = a.seen.iter().collect();
                serde_json::to_vec(&sorted).unwrap_or_default()
            };
            let _ = aide_base::gofile::write_file(std::path::Path::new(&self.archive_seen_path()), &b, 0o600);
        }
    }
}

impl Machine {
    /// `archiveWatch`: sync_archives every so often until ctx is done.
    pub(crate) async fn archive_watch(self: Arc<Self>, ctx: CancellationToken) {
        let mut t = tokio::time::interval(ARCHIVE_SYNC_EVERY);
        t.tick().await; // the first tick is now
        loop {
            tokio::select! {
                _ = ctx.cancelled() => return,
                _ = t.tick() => {
                    self.sessions.sync_archives().await;
                    self.archive_read_back_dsh(SystemTime::now()).await; // M5.3
                }
            }
        }
    }
}
