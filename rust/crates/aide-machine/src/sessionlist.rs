//! Session lists page newest first by (updated_at,
//! session_id) and are kept current by watches (SessionService.ListSessions
//! and WatchSessions). The pure helpers are aide-session's.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::{ListSessionsRequest, Session, SessionCursor, WatchSessionsResponse};
use aide_session::sessionlist::{cursor_at, newest_first, past, unsettled};
use aide_sqlite::rusqlite::ToSql;

use crate::Result;
use crate::services_m15::Sender;
use crate::sessions::{Principal, Sessions};
use crate::store::SessionRow;

/// `watcher`: one WatchSessions stream: the sessions changed since it last
/// sent, and a kick when that set grows.
#[derive(Default)]
pub(crate) struct Watcher {
    dirty: Mutex<HashSet<String>>,
    kick: tokio::sync::Notify,
}

/// The watches of a machine's sessions (`watchMu`, `watchers`).
#[derive(Default)]
pub(crate) struct Watchers {
    next: AtomicU64,
    all: Mutex<HashMap<u64, Arc<Watcher>>>,
}

/// `watchEvery` spaces a watch's messages, so a busy session costs one
/// message per interval, not one per event.
pub(crate) const WATCH_EVERY: Duration = Duration::from_millis(100);

impl Watchers {
    /// The watches running.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.all.lock().unwrap().len()
    }
}

impl Sessions {
    /// `changed`: the watches are told that session id changed (after it
    /// was stored), but of a side chat, which none of them lists.
    pub(crate) fn changed(&self, id: &str) {
        if self.live(id).is_some_and(|l| !l.side_of.is_empty()) {
            return;
        }
        // `s.changes().session(id)`: the machine's change log (M3.6).
        crate::feed::session_changed(self, id);
        let Some(n) = self.machine() else { return };
        let all = n.m3_7.watchers.all.lock().unwrap();
        for w in all.values() {
            w.dirty.lock().unwrap().insert(id.to_string());
            w.kick.notify_one();
        }
    }

    /// `listPage`: List with a limit: live sessions come from memory,
    /// archived ones from the store; both show updated_at in whole seconds,
    /// as the store keeps it (shownAt). A cursor finer than a second is an
    /// older machine's.
    pub(crate) fn list_page(
        &self,
        p: &Principal,
        req: &ListSessionsRequest,
    ) -> Result<(Vec<Session>, Option<SessionCursor>)> {
        let since = req.since.as_option().and_then(|t| SystemTime::try_from(t.clone()).ok());
        let keep = |r: &SessionRow| {
            r.side_of.is_empty()
                && self.can_read(p, r)
                && (req.status.to_i32() == 0 || r.status == req.status)
                && since.is_none_or(|s| r.updated_at >= s)
        };
        let limit = req.limit as usize;
        let before = req.before.as_option();
        let mut page = Vec::new();
        let mut unsettled_ones = Vec::new();
        let mut live_ids = HashSet::new();
        for l in self.all_live() {
            live_ids.insert(l.id.clone());
            let sess = {
                let st = l.mu.lock().unwrap();
                keep(&st.row).then(|| self.to_proto(&st.row))
            };
            let Some(sess) = sess else { continue };
            if before.is_none() && unsettled(&sess) {
                unsettled_ones.push(sess.clone());
            }
            if past(&sess, before) {
                page.push(sess);
            }
        }
        // The stored sessions past the cursor, newest first, until limit+1
        // of them are not live (those are read from memory above).
        let (q, args): (&str, Vec<Box<dyn ToSql>>) = match before {
            None => ("1", vec![]),
            Some(c) => {
                let (secs, nanos) = aide_session::sessionlist::ts_key(&c.updated_at);
                if nanos > 0 {
                    ("updated_at <= ?1", vec![Box::new(secs)])
                } else {
                    (
                        "updated_at < ?1 OR (updated_at = ?1 AND session_id < ?2)",
                        vec![Box::new(secs), Box::new(c.session_id.clone())],
                    )
                }
            }
        };
        let args: Vec<&dyn ToSql> = args.iter().map(|a| a.as_ref()).collect();
        let mut stored = 0;
        self.st.each_session(&format!("({q}) ORDER BY updated_at DESC, session_id DESC"), &args, |r| {
            if !live_ids.contains(&r.id) && keep(&r) {
                page.push(self.to_proto(&r));
                stored += 1;
            }
            stored <= limit
        })?;
        page.sort_by(newest_first);
        let mut next = None;
        if page.len() > limit {
            page.truncate(limit);
            next = page.last().map(cursor_at);
        }
        for u in unsettled_ones {
            if !page.iter().any(|x| x.session_id == u.session_id) {
                page.push(u);
            }
        }
        Ok((page, next))
    }

    /// `deletedFor`: whether id is a deleted session p could read.
    pub(crate) fn deleted_for(&self, p: &Principal, id: &str) -> bool {
        if !matches!(self.st.session(id), Ok(None)) {
            return false;
        }
        matches!(self.st.deleted_session(id), Ok(Some(r)) if self.can_read(p, &r))
    }

    /// `Watch`: sends the sessions p can read as they change (see
    /// SessionService.WatchSessions) until the call goes away; in the
    /// basic view when basic (the service's `BasicSessions`).
    pub(crate) async fn watch(&self, p: &Principal, basic: bool, tx: &Sender<WatchSessionsResponse>) -> Result<()> {
        let send = async |mut m: WatchSessionsResponse| {
            if basic {
                m.sessions = aide_session::machineviews::basic_sessions(&m.sessions);
            }
            tx.send(m).await
        };
        let Some(n) = self.machine() else { return Ok(()) };
        let w = Arc::new(Watcher::default());
        let key = n.m3_7.watchers.next.fetch_add(1, Ordering::Relaxed);
        n.m3_7.watchers.all.lock().unwrap().insert(key, w.clone());
        struct Gone<'a>(&'a Watchers, u64);
        impl Drop for Gone<'_> {
            fn drop(&mut self) {
                self.0.all.lock().unwrap().remove(&self.1);
            }
        }
        let _gone = Gone(&n.m3_7.watchers, key);
        let closed = tx.closed();
        tokio::pin!(closed);
        send(WatchSessionsResponse::default()).await?;
        loop {
            tokio::select! {
                _ = &mut closed => return Ok(()),
                _ = w.kick.notified() => {}
            }
            let ids = std::mem::take(&mut *w.dirty.lock().unwrap());
            let mut res = WatchSessionsResponse::default();
            for id in ids {
                match self.get(p, &id) {
                    Ok(s) => res.sessions.push(s),
                    // Not found: not the caller's to read, or deleted.
                    Err(_) if self.deleted_for(p, &id) => res.deleted_session_ids.push(id),
                    Err(_) => {}
                }
            }
            if !res.sessions.is_empty() || !res.deleted_session_ids.is_empty() {
                res.sessions.sort_by(newest_first);
                send(res).await?;
            }
            tokio::select! {
                _ = &mut closed => return Ok(()),
                _ = tokio::time::sleep(WATCH_EVERY) => {}
            }
        }
    }
}
