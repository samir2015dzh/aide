//! `feed.go`: MachineService.Watch (docs/state-sync.md §3.3): what a
//! watcher may see of this machine, then each change, resumable after a
//! reconnect.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::session::v1::{ListSessionsRequest, SessionView};
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::services_m15::Sender;
use crate::sessions::{Principal, Sessions};
use crate::{Machine, Result, cerr};

/// `changeLogKept`: how many sessions and projects the log keeps the last
/// change of; past it, the older half goes.
pub(crate) const CHANGE_LOG_KEPT: usize = 4096;

/// `statusEvery`: how often a watch compares the machine's state with what
/// it last sent (counts of sessions, pausing, agents checked).
const STATUS_EVERY: Duration = Duration::from_secs(1);

/// `watchEvery` (sessionlist.go): a watch's messages are this far apart,
/// so a busy session costs one message per interval, not one per event.
const WATCH_EVERY: Duration = Duration::from_millis(100);

/// `changeLog`: numbers the changes to this machine's sessions and
/// projects since aided started, keeping each one's last, so a watcher
/// that held what it was sent up to change n gets only what changed after
/// n. A token from another start is refused: the watcher starts again.
pub(crate) struct ChangeLog {
    mu: Mutex<Log>,
    /// Told the change it is at after each change (Go's kicks).
    kick: tokio::sync::watch::Sender<u64>,
}

struct Log {
    /// Random per start.
    start: [u8; 8],
    /// Changes so far.
    n: u64,
    /// Each session's last change (deleted ones too).
    sessions: HashMap<String, u64>,
    /// Each project's last change (removed ones too).
    projects: HashMap<String, u64>,
    /// Changes up to it were let go (CHANGE_LOG_KEPT); a watcher from
    /// before it starts again (work order #40).
    floor: u64,
}

impl Default for ChangeLog {
    fn default() -> Self {
        ChangeLog::new()
    }
}

impl ChangeLog {
    /// `newChangeLog`.
    pub(crate) fn new() -> ChangeLog {
        let mut start = [0u8; 8];
        rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut start);
        ChangeLog {
            mu: Mutex::new(Log { start, n: 0, sessions: HashMap::new(), projects: HashMap::new(), floor: 0 }),
            kick: tokio::sync::watch::channel(0).0,
        }
    }

    fn add(&self, project: bool, id: &str) {
        let n = {
            let mut c = self.mu.lock().unwrap();
            c.n += 1;
            let n = c.n;
            if project {
                c.projects.insert(id.to_string(), n);
            } else {
                c.sessions.insert(id.to_string(), n);
            }
            if c.sessions.len() + c.projects.len() > CHANGE_LOG_KEPT {
                c.prune();
            }
            n
        };
        self.kick.send_replace(n);
    }

    /// `session`: session id changed.
    pub(crate) fn session(&self, id: &str) {
        self.add(false, id);
    }

    /// `project`: project id changed.
    pub(crate) fn project(&self, id: &str) {
        self.add(true, id);
    }

    /// `token`: names change n of this start.
    pub(crate) fn token(&self, n: u64) -> Vec<u8> {
        let mut t = self.mu.lock().unwrap().start.to_vec();
        t.extend_from_slice(&n.to_be_bytes());
        t
    }

    /// `resume`: the change a token names, if it is of this start.
    pub(crate) fn resume(&self, token: &[u8]) -> Option<u64> {
        let c = self.mu.lock().unwrap();
        if token.len() != 16 || token[..8] != c.start {
            return None;
        }
        let n = u64::from_be_bytes(token[8..].try_into().unwrap());
        (n >= c.floor && n <= c.n).then_some(n)
    }

    /// `since`: the sessions and projects changed after change n, and the
    /// change it is at now; None when n is below the floor (what changed
    /// meanwhile may be gone: start again).
    pub(crate) fn since(&self, n: u64) -> std::result::Result<(Vec<String>, Vec<String>, u64), u64> {
        let c = self.mu.lock().unwrap();
        if n < c.floor {
            return Err(c.n);
        }
        let sessions = c.sessions.iter().filter(|(_, at)| **at > n).map(|(id, _)| id.clone()).collect();
        let projects = c.projects.iter().filter(|(_, at)| **at > n).map(|(id, _)| id.clone()).collect();
        Ok((sessions, projects, c.n))
    }

    /// The change it is at.
    pub(crate) fn at(&self) -> u64 {
        self.mu.lock().unwrap().n
    }
}

impl Log {
    /// `prune`: lets the older half of the changes go, raising the floor
    /// to the newest of them.
    fn prune(&mut self) {
        let mut all: Vec<u64> = self.sessions.values().chain(self.projects.values()).copied().collect();
        all.sort_unstable();
        let floor = all[all.len() / 2];
        self.sessions.retain(|_, at| *at > floor);
        self.projects.retain(|_, at| *at > floor);
        self.floor = self.floor.max(floor);
    }
}

impl Machine {
    /// `Sessions.changes()`: the machine's change log (a test replaces it
    /// as aided starting again would).
    pub(crate) fn changes(&self) -> Arc<ChangeLog> {
        self.m3_6.changes.lock().unwrap().clone()
    }
}

/// `Sessions.changes().session(id)`: the change log hears that session id
/// changed (after it was stored).
pub(crate) fn session_changed(s: &Sessions, id: &str) {
    if let Some(n) = s.machine() {
        n.changes().session(id);
    }
}

/// `Sessions.changes().project(id)`: the change log hears that project id
/// changed.
pub(crate) fn project_changed(s: &Sessions, id: &str) {
    if let Some(n) = s.machine() {
        n.changes().project(id);
    }
}

/// `deletedFor` (sessionlist.go): id is a deleted session p could read.
fn deleted_for(s: &Sessions, p: &Principal, id: &str) -> bool {
    if !matches!(s.st.session(id), Ok(None)) {
        return false;
    }
    let Ok(deleted) = s.st.deleted_sessions() else { return false };
    deleted.iter().any(|r| r.id == id && s.can_read(p, r))
}

/// `deletedSince`: the sessions p could read that were deleted at or
/// after t.
fn deleted_since(s: &Sessions, p: &Principal, t: SystemTime) -> Vec<String> {
    let Ok(rows) = s.st.deleted_sessions_since(t) else { return Vec::new() };
    rows.into_iter().filter(|r| s.can_read(p, r)).map(|r| r.id).collect()
}

/// A protobuf Timestamp as a time (Go's AsTime).
pub(crate) fn as_time(t: &buffa_types::google::protobuf::Timestamp) -> SystemTime {
    let d = Duration::new(t.seconds.unsigned_abs(), 0);
    let base = if t.seconds >= 0 { SystemTime::UNIX_EPOCH + d } else { SystemTime::UNIX_EPOCH - d };
    base + Duration::from_nanos(t.nanos.max(0) as u64)
}

impl Machine {
    /// `Watch`: sends what p may see of this machine, then each change (see
    /// MachineService.Watch), until the call goes away.
    pub(crate) async fn rpc_watch(
        self: Arc<Self>,
        p: Principal,
        req: mv1::WatchRequest,
        tx: Sender<mv1::WatchResponse>,
    ) -> Result<()> {
        let c = self.changes();
        let mut kick = c.kick.subscribe();
        kick.borrow_and_update();
        let mut at = c.at();
        let view = req.view.as_known().unwrap_or(SessionView::SESSION_VIEW_UNSPECIFIED);
        let mut first = match c.resume(&req.resume_token) {
            Some(from) => {
                let (m, now) = self.changes_since(&c, &p, view, from).await?;
                at = now;
                m
            }
            None => {
                let limit = if req.limit == 0 { 50 } else { req.limit };
                let (sessions, next) = first_page(&self.sessions, &p, limit, req.view)?;
                let projects = self.projects(&p, false).await?;
                let mut m = mv1::WatchResponse {
                    reset: true,
                    sessions,
                    next: next.map(MessageField::some).unwrap_or_default(),
                    projects: projects.projects,
                    ..Default::default()
                };
                if let Some(h) = req.held_at.as_option() {
                    // A watcher from before this start: what went meanwhile.
                    m.deleted_session_ids = deleted_since(&self.sessions, &p, as_time(h));
                }
                m
            }
        };
        let mut status = self.status_for(Some(&p));
        first.status = MessageField::some(status.clone());
        let mut work = self.st.work_seq();
        first.work_seq = work as u64;
        send_watch(&c, at, first, &tx).await?;
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + STATUS_EVERY, STATUS_EVERY);
        loop {
            tokio::select! {
                _ = tx.closed() => return Ok(()),
                r = kick.changed() => { if r.is_err() { return Ok(()) } }
                _ = tick.tick() => {}
            }
            let (mut m, now) = self.changes_since(&c, &p, view, at).await?;
            let st = self.status_for(Some(&p));
            if st != status {
                status = st.clone();
                m.status = MessageField::some(st);
            }
            let ws = self.st.work_seq();
            m.work_seq = ws as u64;
            if now != at || m.status.is_set() || ws != work {
                at = now;
                work = ws;
                send_watch(&c, at, m, &tx).await?;
            }
            // Changes that follow come in the next message.
            tokio::select! {
                _ = tx.closed() => return Ok(()),
                _ = tokio::time::sleep(WATCH_EVERY) => {}
            }
        }
    }

    /// `changesSince`: what p may see of the sessions and projects changed
    /// after change from, and the change it is at.
    async fn changes_since(
        self: &Arc<Self>,
        c: &ChangeLog,
        p: &Principal,
        view: SessionView,
        from: u64,
    ) -> Result<(mv1::WatchResponse, u64)> {
        let Ok((sessions, projects, now)) = c.since(from) else {
            return Err(cerr(ErrorCode::Aborted, "this watch fell behind the change log: watch again"));
        };
        let mut m = mv1::WatchResponse::default();
        for id in &sessions {
            match self.sessions.get(p, id) {
                Ok(s) => {
                    let s = if view == SessionView::SESSION_VIEW_BASIC {
                        aide_session::machineviews::basic_session(&s)
                    } else {
                        s
                    };
                    m.sessions.push(s);
                }
                Err(_) if deleted_for(&self.sessions, p, id) => m.deleted_session_ids.push(id.clone()),
                Err(_) => {}
            }
        }
        m.sessions.sort_by(aide_session::sessionlist::newest_first);
        if !projects.is_empty() {
            let all = self.projects(p, false).await?;
            let by: HashMap<&str, &mv1::Project> = all.projects.iter().map(|x| (x.project_id.as_str(), x)).collect();
            for id in &projects {
                match by.get(id.as_str()) {
                    Some(pr) => m.projects.push((*pr).clone()),
                    None => m.removed_project_ids.push(id.clone()),
                }
            }
        }
        Ok((m, now))
    }
}

/// `sendWatch`.
async fn send_watch(c: &ChangeLog, at: u64, mut m: mv1::WatchResponse, tx: &Sender<mv1::WatchResponse>) -> Result<()> {
    m.resume_token = c.token(at);
    m.sent_at = MessageField::some(crate::checks::timestamp(SystemTime::now()));
    tx.send(m).await
}

/// The first page of a fresh watch: `Sessions.List` with a limit. Until
/// M3.7 brings pages (listPage), the whole list stands in for a page when
/// it fits in one.
fn first_page(
    s: &Sessions,
    p: &Principal,
    limit: u32,
    view: buffa::EnumValue<SessionView>,
) -> Result<(Vec<aide_proto::aide::session::v1::Session>, Option<aide_proto::aide::session::v1::SessionCursor>)> {
    let req = ListSessionsRequest { limit, view, ..Default::default() };
    match s.list(p, &req) {
        Err(e) if e.code == ErrorCode::Unimplemented => {
            let (mut all, _) = s.list(p, &ListSessionsRequest { view, ..Default::default() })?;
            if all.len() > limit as usize {
                return Err(e);
            }
            all.sort_by(aide_session::sessionlist::newest_first);
            Ok((all, None))
        }
        r => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_resume_this_start_only() {
        let c = ChangeLog::new();
        c.session("s_1");
        let t = c.token(c.at());
        assert_eq!(c.resume(&t), Some(1));
        assert_eq!(ChangeLog::new().resume(&t), None);
        assert_eq!(c.resume(&t[..15]), None);
        c.project("p_1");
        assert_eq!(c.since(1).unwrap(), (vec![], vec!["p_1".to_string()], 2));
    }

    /// TestChangeLogBounded: at most CHANGE_LOG_KEPT entries are kept, a
    /// watcher from before what went starts again, one after it misses
    /// nothing.
    #[test]
    fn prune_raises_the_floor() {
        let c = ChangeLog::new();
        for i in 0..=CHANGE_LOG_KEPT {
            c.session(&format!("s_{i}"));
        }
        let floor = c.mu.lock().unwrap().floor;
        assert!(floor > 0, "pruned");
        assert!(c.since(floor - 1).is_err(), "a watcher from before the floor starts again");
        assert!(c.resume(&c.token(floor - 1)).is_none());
        let (sessions, _, now) = c.since(floor).unwrap();
        assert_eq!(now, CHANGE_LOG_KEPT as u64 + 1);
        assert_eq!(sessions.len() as u64, now - floor);
        for i in 0..2 * CHANGE_LOG_KEPT {
            c.session(&format!("t_{i}"));
        }
        let kept = {
            let m = c.mu.lock().unwrap();
            m.sessions.len() + m.projects.len()
        };
        assert!(kept <= CHANGE_LOG_KEPT, "{kept} entries kept");
        let at = c.at();
        assert_eq!(c.resume(&c.token(at)), Some(at), "a current token");
        c.session("late");
        assert_eq!(c.since(at).unwrap(), (vec!["late".to_string()], vec![], at + 1));
    }
}
