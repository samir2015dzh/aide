//! `work.go`: the work counts (docs/work-stats.md §6, §7). This device
//! keeps a copy of every other machine's counts in its store, pulled end to
//! end while it follows the machine, and answers QueryWork from it. Its own
//! machine's are read in process, never copied.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aide_proto::aide::local::v1::{
    QueryWorkRequest, QueryWorkResponse, SessionCount, TurnCount, WorkBucket, WorkDimension, WorkGroup, WorkSource,
};
use aide_proto::aide::machine::v1::{PullWorkRequest, PullWorkResponse};
use aide_sqlite::rusqlite::{Connection, OptionalExtension, params};
use buffa::{EnumValue, MessageField};
use connectrpc::ErrorCode;

use crate::localmachine::LocalMachine;
use crate::owner::Owner;
use crate::replica::{RepState, Sources, kick_locked, ts_of};
use crate::workstats::{self, Bound, Row, WorkKey};
use crate::{Error, Result, go_text, plain};

/// `workMigrations`.
pub(crate) const MIGRATIONS: &str = r#"
CREATE TABLE work_machines (
  m INTEGER PRIMARY KEY,
  machine_id TEXT NOT NULL UNIQUE,
  store BLOB NOT NULL,
  seq INTEGER NOT NULL,
  synced_at INTEGER NOT NULL,
  history INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE work_keys (
  m INTEGER NOT NULL,
  k INTEGER NOT NULL,
  client TEXT NOT NULL,
  agent TEXT NOT NULL,
  project_id TEXT NOT NULL,
  PRIMARY KEY (m, k)
) WITHOUT ROWID;
CREATE TABLE work_sessions (
  m INTEGER NOT NULL,
  n INTEGER NOT NULL,
  k INTEGER NOT NULL,
  status INTEGER NOT NULL,
  failed INTEGER NOT NULL,
  PRIMARY KEY (m, n)
) WITHOUT ROWID;
CREATE TABLE work_quarters (
  q INTEGER NOT NULL,
  m INTEGER NOT NULL,
  k INTEGER NOT NULL,
  n INTEGER NOT NULL,
  PRIMARY KEY (q, m, k, n)
) WITHOUT ROWID;
CREATE TABLE work_measures (
  q INTEGER NOT NULL,
  m INTEGER NOT NULL,
  k INTEGER NOT NULL,
  turns INTEGER NOT NULL,
  failed_turns INTEGER NOT NULL,
  input_tokens INTEGER NOT NULL,
  output_tokens INTEGER NOT NULL,
  busy_seconds INTEGER NOT NULL,
  PRIMARY KEY (q, m, k)
) WITHOUT ROWID;
"#;

/// `workEvery`: after catching up, a machine whose counts moved is pulled
/// at most this often.
const WORK_EVERY: Duration = Duration::from_secs(60);
/// `workRetry`: a pull that failed is tried again after this.
const WORK_RETRY: Duration = Duration::from_secs(30);

fn sql(e: aide_sqlite::rusqlite::Error) -> Error {
    plain(e)
}

fn now_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// `workHeld`: what this device holds of a machine's counts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WorkHeld {
    pub m: i64,
    pub store: Vec<u8>,
    pub seq: u64,
    pub synced: i64,
    pub history: bool,
}

/// `workHeldOf`: what this device holds of a machine's counts; None: none.
pub(crate) fn work_held_of(db: &Connection, machine_id: &str) -> Result<Option<WorkHeld>> {
    db.query_row("SELECT m, store, seq, synced_at, history FROM work_machines WHERE machine_id=?", [machine_id], |r| {
        Ok(WorkHeld {
            m: r.get(0)?,
            store: r.get::<_, Option<Vec<u8>>>(1)?.unwrap_or_default(),
            seq: r.get::<_, i64>(2)? as u64,
            synced: r.get(3)?,
            history: r.get(4)?,
        })
    })
    .optional()
    .map_err(sql)
}

/// `applyWork` keeps a page of a machine's counts: whole hours replaced,
/// keys and sessions upserted, and where it brings this device to. A page
/// of another store first drops what was held of the machine. done: the
/// last page of a pull.
pub(crate) fn apply_work(db: &mut Connection, machine_id: &str, page: &PullWorkResponse, done: bool) -> Result<()> {
    let tx = db.transaction().map_err(sql)?;
    let held: Option<(i64, Vec<u8>)> = tx
        .query_row("SELECT m, store FROM work_machines WHERE machine_id=?", [machine_id], |r| {
            Ok((r.get(0)?, r.get::<_, Option<Vec<u8>>>(1)?.unwrap_or_default()))
        })
        .optional()
        .map_err(sql)?;
    let m = match held {
        None => {
            tx.execute(
                "INSERT INTO work_machines(machine_id, store, seq, synced_at) VALUES(?,?,0,0)",
                params![machine_id, page.store],
            )
            .map_err(sql)?;
            tx.last_insert_rowid()
        }
        Some((m, store)) if store != page.store => {
            for t in ["work_keys", "work_sessions", "work_quarters", "work_measures"] {
                tx.execute(&format!("DELETE FROM {t} WHERE m=?"), [m]).map_err(sql)?;
            }
            tx.execute("UPDATE work_machines SET store=?, history=0 WHERE m=?", params![page.store, m]).map_err(sql)?;
            m
        }
        Some((m, _)) => m,
    };
    for k in &page.keys {
        tx.execute(
            "INSERT OR REPLACE INTO work_keys(m, k, client, agent, project_id) VALUES(?,?,?,?,?)",
            params![m, k.key, k.client, k.agent, k.project_id],
        )
        .map_err(sql)?;
    }
    for x in &page.sessions {
        tx.execute(
            "INSERT OR REPLACE INTO work_sessions(m, n, k, status, failed) VALUES(?,?,?,?,?)",
            params![m, x.session, x.key, x.status.to_i32(), x.failed],
        )
        .map_err(sql)?;
    }
    for h in &page.hours {
        let q0 = h.hour * 4;
        for t in ["work_quarters", "work_measures"] {
            tx.execute(&format!("DELETE FROM {t} WHERE q >= ? AND q < ? AND m = ?"), params![q0, q0 + 4, m])
                .map_err(sql)?;
        }
        for p in &h.presence {
            tx.execute(
                "INSERT OR IGNORE INTO work_quarters(q, m, k, n) VALUES(?,?,?,?)",
                params![q0 + p.quarter as i64, m, p.key, p.session],
            )
            .map_err(sql)?;
        }
        for x in &h.measures {
            tx.execute(
                "INSERT OR REPLACE INTO work_measures(q, m, k, turns, failed_turns, input_tokens, output_tokens, busy_seconds) VALUES(?,?,?,?,?,?,?,?)",
                params![
                    q0 + x.quarter as i64,
                    m,
                    x.key,
                    x.turns,
                    x.failed_turns,
                    x.input_tokens as i64,
                    x.output_tokens as i64,
                    x.busy_seconds
                ],
            )
            .map_err(sql)?;
        }
    }
    let history = if done { ", history=1" } else { "" };
    tx.execute(
        &format!("UPDATE work_machines SET seq=?, synced_at=?{history} WHERE m=?"),
        params![page.seq as i64, now_unix(), m],
    )
    .map_err(sql)?;
    tx.commit().map_err(sql)
}

/// `pruneWork` forgets counts from before keep_days (at now, Unix
/// seconds). Go goes back keep_days on the local calendar; here they are
/// days of 24 hours: a quarter hour's difference at most across a change
/// of clocks, at the far end of what is kept.
pub(crate) fn prune_work(db: &Connection, now: i64, keep_days: i64) -> Result<()> {
    let q = workstats::quarter(now - keep_days * 86_400);
    for stmt in ["DELETE FROM work_quarters WHERE q < ?", "DELETE FROM work_measures WHERE q < ?"] {
        db.execute(stmt, [q]).map_err(sql)?;
    }
    db.execute(
        "DELETE FROM work_sessions WHERE NOT EXISTS (SELECT 1 FROM work_quarters p WHERE p.m = work_sessions.m AND p.n = work_sessions.n)",
        [],
    )
    .map_err(sql)?;
    Ok(())
}

/// `workSource`: a machine whose copy this device holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkSourceHeld {
    pub m: i64,
    pub machine_id: String,
    pub synced: i64,
    pub history: bool,
}

/// What `countWork` adds up: the sessions' and turns' rows, the keys they
/// name (by machine and key), and the machines.
pub(crate) type Counted = (Vec<Row>, Vec<Row>, HashMap<(i64, i64), WorkKey>, Vec<WorkSourceHeld>);

/// `countWork` adds up the copy over a range, with the keys and machines
/// its rows name.
pub(crate) fn count_work(db: &Connection, buckets: &[Bound], whole: Bound) -> Result<Counted> {
    let (sessions, turns) = workstats::count(db, true, buckets, whole).map_err(sql)?;
    let mut keys = HashMap::new();
    let mut q = db.prepare("SELECT m, k, client, agent, project_id FROM work_keys").map_err(sql)?;
    let rows = q
        .query_map([], |r| {
            Ok(((r.get(0)?, r.get(1)?), WorkKey { client: r.get(2)?, agent: r.get(3)?, project: r.get(4)? }))
        })
        .map_err(sql)?;
    for r in rows {
        let (k, w) = r.map_err(sql)?;
        keys.insert(k, w);
    }
    let mut q = db.prepare("SELECT m, machine_id, synced_at, history FROM work_machines").map_err(sql)?;
    let sources = q
        .query_map([], |r| {
            Ok(WorkSourceHeld { m: r.get(0)?, machine_id: r.get(1)?, synced: r.get(2)?, history: r.get(3)? })
        })
        .map_err(sql)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sql)?;
    Ok((sessions, turns, keys, sources))
}

impl Owner {
    /// `workKeepDays` of counts a device keeps: an iPhone what its screens
    /// show (18 weeks and a margin), a computer a year and a margin.
    pub(crate) fn work_keep_days(&self) -> i64 {
        if self.cfg.no_local_machine { 130 } else { 400 }
    }

    // The pull loop, per followed machine (replica.rs's feeds).

    /// `workSeenLocked` notes where a machine's counts are, from its Watch,
    /// and pulls it if this device is behind: at once the first time this
    /// feed sees it, then at most every `WORK_EVERY` (the replica's lock
    /// held).
    pub(crate) fn work_seen_locked(
        self: &Arc<Self>,
        st: &mut RepState,
        s: &Arc<Sources>,
        id: &str,
        generation: u64,
        seq: u64,
    ) {
        if seq != 0
            && let Some(f) = st.feed_mut(s, id, generation)
        {
            f.work_seen = seq;
        }
        self.pull_work_locked(st, s, id, generation);
    }

    /// `pullWorkLocked`.
    pub(crate) fn pull_work_locked(self: &Arc<Self>, st: &mut RepState, s: &Arc<Sources>, id: &str, generation: u64) {
        let Some(f) = st.feed_mut(s, id, generation) else {
            return;
        };
        let Some(conn) = f.conn.clone() else {
            return;
        };
        if f.local || f.work_pulling || f.work_none || f.work_seen == 0 || f.work_seen == f.work_held && f.work_caught {
            return;
        }
        let wait = match (f.work_caught, f.work_last) {
            (true, Some(last)) => WORK_EVERY.saturating_sub(last.elapsed()),
            _ => Duration::ZERO,
        };
        f.work_pulling = true;
        tokio::spawn(self.clone().pull_work(s.clone(), id.to_string(), generation, conn, wait));
    }

    /// `pullWork` takes a machine's changed counts, page by page, into the
    /// store.
    async fn pull_work(
        self: Arc<Self>,
        s: Arc<Sources>,
        id: String,
        generation: u64,
        n: aide_peer::Machine,
        wait: Duration,
    ) {
        tokio::select! {
            _ = s.ctx.cancelled() => return,
            _ = tokio::time::sleep(wait) => {}
        }
        let err = tokio::select! {
            r = self.pull_work_pages(&id, &n) => r.err(),
            _ = s.ctx.cancelled() => Some(Error::new(ErrorCode::Canceled, "context canceled")),
        };
        let held = if err.is_none() { self.st.with(|db| work_held_of(db, &id)).ok().flatten() } else { None };
        let mut st = self.rep.mu.lock().unwrap();
        let cur = st.is_cur(&s);
        let Some(f) = st.feed_mut(&s, &id, generation) else {
            return;
        };
        f.work_pulling = false;
        f.work_last = Some(Instant::now());
        match err {
            Some(e) if e.code == ErrorCode::Unimplemented => f.work_none = true, // a machine from before counts were pulled
            Some(e) => {
                if !s.ctx.is_cancelled() {
                    self.debug("pulling work counts", &[("machine", id.clone()), ("err", go_text(&e))]);
                    let o = self.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(WORK_RETRY).await;
                        let mut st = o.rep.mu.lock().unwrap();
                        if st.is_cur(&s) {
                            o.pull_work_locked(&mut st, &s, &id, generation);
                        }
                    });
                }
            }
            None => {
                if let Some(h) = held {
                    f.work_held = h.seq;
                }
                f.work_caught = true;
                st.work_version += 1;
                kick_locked(&st);
                if cur {
                    self.pull_work_locked(&mut st, &s, &id, generation); // moved on meanwhile
                }
            }
        }
    }

    async fn pull_work_pages(self: &Arc<Self>, machine_id: &str, n: &aide_peer::Machine) -> Result<()> {
        let held = self.st.with(|db| work_held_of(db, machine_id))?;
        let mut req = PullWorkRequest::default();
        if let Some(h) = &held {
            (req.store, req.after) = (h.store.clone(), h.seq);
        }
        if held.as_ref().is_none_or(|h| !h.history) {
            req.from_hour = workstats::hour(workstats::quarter(now_unix() - self.work_keep_days() * 86_400));
        }
        loop {
            let page = n.info().pull_work(req).await?.into_owned();
            self.st.with(|db| apply_work(db, machine_id, &page, !page.more))?;
            if !page.more {
                self.prune_work_due();
                return Ok(());
            }
            req = PullWorkRequest { store: page.store, after: page.seq, ..Default::default() };
        }
    }

    /// `pruneWork` forgets old counts, once a day at most.
    fn prune_work_due(&self) {
        let due = {
            let mut st = self.rep.mu.lock().unwrap();
            let due = st.work_pruned.is_none_or(|t| t.elapsed() > Duration::from_secs(24 * 3600));
            if due {
                st.work_pruned = Some(Instant::now());
            }
            due
        };
        if due && let Err(e) = self.st.with(|db| prune_work(db, now_unix(), self.work_keep_days())) {
            self.warn("forgetting old work counts", &[("err", go_text(&e))]);
        }
    }

    /// `workVersion` moves when the counts this device answers from
    /// changed: a page kept, or its own machine's counts (LocalService.Watch's
    /// work_version).
    pub(crate) fn work_version(&self) -> u64 {
        let l = self.local();
        let mut st = self.rep.mu.lock().unwrap();
        if let Some(l) = l {
            let seq = l.work_seq();
            if seq != st.local_work {
                st.local_work = seq;
                st.work_version += 1;
            }
        }
        st.work_version
    }

    /// `screenWorkVersion` is work_version for a screen: on a computer that
    /// is only a machine, its own machine's seq.
    pub(crate) fn screen_work_version(&self, mode: &str) -> u64 {
        if mode == "machine" {
            return match self.only_machine() {
                Some(Ok(l)) => l.work_seq() as u64,
                _ => 0,
            };
        }
        self.work_version()
    }

    /// `QueryWork` counts the work over a range (LocalService.QueryWork):
    /// the other machines from this device's copy, its own in process.
    pub async fn query_work(self: &Arc<Self>, req: QueryWorkRequest) -> Result<QueryWorkResponse> {
        let (buckets, whole) = work_buckets(&req)?;
        let (sessions, turns, keys, sources) = self.st.with(|db| count_work(db, &buckets, whole))?;
        let l = self.local();
        let local_id = l.as_ref().map(|l| l.machine_id()).unwrap_or_default();
        let machines: HashMap<i64, String> = sources.iter().map(|x| (x.m, x.machine_id.clone())).collect();
        let mut parts = vec![WorkPart {
            sessions,
            turns,
            name: Box::new(|r: &Row| {
                let id = machines.get(&r.m).cloned().unwrap_or_default();
                let keep = id != local_id;
                (keys.get(&(r.m, r.k)).cloned().unwrap_or_default(), id, keep)
            }),
        }];
        if let Some(l) = &l {
            let (ls, lt, lk) = l.count_work(&buckets, whole).await?;
            let id = local_id.clone();
            parts.push(WorkPart {
                sessions: ls,
                turns: lt,
                name: Box::new(move |r: &Row| (lk.get(&r.k).cloned().unwrap_or_default(), id.clone(), true)),
            });
        }
        let mut out = group_work(&req.group_by, parts);
        {
            let st = self.rep.mu.lock().unwrap();
            for x in &sources {
                if x.machine_id == local_id {
                    continue;
                }
                let mut src = WorkSource {
                    machine_id: x.machine_id.clone(),
                    synced_at: MessageField::some(ts_of(UNIX_EPOCH + Duration::from_secs(x.synced.max(0) as u64))),
                    syncing: !x.history,
                    ..Default::default()
                };
                if let Some(f) = st.cur.as_ref().and_then(|(_, d)| d.feeds.get(&x.machine_id)) {
                    src.live = f.ready && f.work_caught && !f.work_pulling && f.work_seen == f.work_held;
                }
                out.sources.push(src);
            }
        }
        if l.is_some() {
            out.sources.push(WorkSource { machine_id: local_id, live: true, ..Default::default() });
        }
        Ok(out)
    }
}

/// `QueryWorkOnly` is QueryWork for a computer that is only a machine: its
/// own counts.
pub async fn query_work_only(l: &dyn LocalMachine, req: QueryWorkRequest) -> Result<QueryWorkResponse> {
    let (buckets, whole) = work_buckets(&req)?;
    let (ls, lt, lk) = l.count_work(&buckets, whole).await?;
    let id = l.machine_id();
    let i2 = id.clone();
    let mut out = group_work(
        &req.group_by,
        vec![WorkPart {
            sessions: ls,
            turns: lt,
            name: Box::new(move |r: &Row| (lk.get(&r.k).cloned().unwrap_or_default(), i2.clone(), true)),
        }],
    );
    out.sources = vec![WorkSource { machine_id: id, live: true, ..Default::default() }];
    Ok(out)
}

/// `workBuckets`.
pub(crate) fn work_buckets(req: &QueryWorkRequest) -> Result<(Vec<Bound>, Bound)> {
    let bucket = req.bucket.as_known();
    if bucket != Some(WorkBucket::WORK_BUCKET_HOUR) && bucket != Some(WorkBucket::WORK_BUCKET_DAY) {
        return Err(Error::new(ErrorCode::InvalidArgument, "bucket must be HOUR or DAY"));
    }
    workstats::buckets(&req.time_zone, &req.first_day, req.days as i64, bucket == Some(WorkBucket::WORK_BUCKET_HOUR))
        .map_err(|e| Error::new(ErrorCode::InvalidArgument, e))
}

/// `workPart`: counted rows from one store, and what each names: its key,
/// its machine, and whether to keep it.
pub(crate) struct WorkPart<'a> {
    pub sessions: Vec<Row>,
    pub turns: Vec<Row>,
    #[allow(clippy::type_complexity)]
    pub name: Box<dyn Fn(&Row) -> (WorkKey, String, bool) + Send + 'a>,
}

/// `groupWork` adds rows up by the dimensions asked (exact: a session has
/// one client, agent, machine and project).
pub(crate) fn group_work(dims: &[EnumValue<WorkDimension>], parts: Vec<WorkPart<'_>>) -> QueryWorkResponse {
    #[derive(Clone, PartialEq, Eq, Hash)]
    struct Sk {
        bucket: i64,
        client: String,
        agent: String,
        machine: String,
        project: String,
    }
    let key_of = |bucket: i64, w: WorkKey, machine_id: String| {
        let mut k =
            Sk { bucket, client: String::new(), agent: String::new(), machine: String::new(), project: String::new() };
        for d in dims {
            match d.as_known() {
                Some(WorkDimension::WORK_DIMENSION_CLIENT) => k.client = w.client.clone(),
                Some(WorkDimension::WORK_DIMENSION_AGENT) => k.agent = w.agent.clone(),
                Some(WorkDimension::WORK_DIMENSION_MACHINE) => k.machine = machine_id.clone(),
                Some(WorkDimension::WORK_DIMENSION_PROJECT) => k.project = w.project.clone(),
                _ => {}
            }
        }
        k
    };
    let group_of = |k: &Sk| {
        MessageField::some(WorkGroup {
            client: k.client.clone(),
            agent: k.agent.clone(),
            machine_id: k.machine.clone(),
            project_id: k.project.clone(),
            ..Default::default()
        })
    };
    let mut sessions: HashMap<Sk, SessionCount> = HashMap::new();
    let mut turns: HashMap<Sk, TurnCount> = HashMap::new();
    for p in &parts {
        for r in &p.sessions {
            let (w, id, ok) = (p.name)(r);
            if !ok {
                continue;
            }
            let k = key_of(r.bucket, w, id);
            let x = sessions.entry(k.clone()).or_insert_with(|| SessionCount {
                bucket: r.bucket.max(0) as u32,
                group: group_of(&k),
                ..Default::default()
            });
            x.sessions += r.sessions;
            x.done += r.done;
        }
        for r in &p.turns {
            let (w, id, ok) = (p.name)(r);
            if !ok {
                continue;
            }
            let k = key_of(r.bucket, w, id);
            let x = turns.entry(k.clone()).or_insert_with(|| TurnCount {
                bucket: r.bucket.max(0) as u32,
                group: group_of(&k),
                ..Default::default()
            });
            x.turns += r.turns;
            x.failed_turns += r.failed_turns;
            x.input_tokens += r.input_tokens;
            x.output_tokens += r.output_tokens;
            x.busy_seconds += r.busy_seconds;
        }
    }
    let mut out = QueryWorkResponse::default();
    for (k, x) in sessions {
        if k.bucket < 0 { out.range_sessions.push(x) } else { out.sessions.push(x) }
    }
    for (k, x) in turns {
        if k.bucket < 0 { out.range_turns.push(x) } else { out.turns.push(x) }
    }
    fn order(bucket: u32, g: &WorkGroup) -> (u32, &str, &str, &str, &str) {
        (bucket, &g.client, &g.agent, &g.machine_id, &g.project_id)
    }
    for l in [&mut out.sessions, &mut out.range_sessions] {
        l.sort_by(|a, b| order(a.bucket, &a.group).cmp(&order(b.bucket, &b.group)));
    }
    for l in [&mut out.turns, &mut out.range_turns] {
        l.sort_by(|a, b| order(a.bucket, &a.group).cmp(&order(b.bucket, &b.group)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use aide_proto::aide::machine::v1::{WorkHour, WorkKey as PbKey, WorkMeasure, WorkPresence, WorkSession};
    use aide_proto::aide::session::v1::SessionStatus;

    fn page(store: &[u8], seq: u64, hour: i64, sessions: &[(u32, u32)], more: bool) -> PullWorkResponse {
        PullWorkResponse {
            store: store.to_vec(),
            seq,
            more,
            keys: vec![PbKey {
                key: 1,
                client: "c".into(),
                agent: "claude".into(),
                project_id: "p".into(),
                ..Default::default()
            }],
            sessions: sessions
                .iter()
                .map(|&(n, k)| WorkSession {
                    session: n,
                    key: k,
                    status: SessionStatus::SESSION_STATUS_IDLE.into(),
                    ..Default::default()
                })
                .collect(),
            hours: vec![WorkHour {
                hour,
                presence: sessions
                    .iter()
                    .map(|&(n, k)| WorkPresence { quarter: n % 4, key: k, session: n, ..Default::default() })
                    .collect(),
                measures: vec![WorkMeasure {
                    quarter: 0,
                    key: 1,
                    turns: 2,
                    input_tokens: 10,
                    busy_seconds: 60,
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn count(db: &Connection, table: &str) -> i64 {
        db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).unwrap()
    }

    fn open() -> (tempfile::TempDir, Arc<crate::profiles::Device>, Arc<Owner>) {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = crate::owner::Config::new(dir.path());
        cfg.log = Arc::new(|_, _, _| {});
        let dev = crate::profiles::Device::open(cfg).unwrap();
        let o = dev.owner();
        (dir, dev, o)
    }

    /// A machine's pages kept: whole hours replaced, keys and sessions
    /// upserted, where it brings this device to; another store drops what
    /// was held; old counts are forgotten.
    #[test]
    fn apply_and_prune() {
        let (_dir, dev, o) = open();
        let hour = 490_000; // 2025-11-24
        o.st.with(|db| apply_work(db, "m_1", &page(b"a", 5, hour, &[(1, 1), (2, 1)], true), false)).unwrap();
        o.st.with(|db| {
            let h = work_held_of(db, "m_1")?.expect("held");
            assert_eq!((h.store.as_slice(), h.seq, h.history), (b"a".as_slice(), 5, false));
            assert_eq!((count(db, "work_sessions"), count(db, "work_quarters"), count(db, "work_measures")), (2, 2, 1));
            Ok(())
        })
        .unwrap();
        // The same hour again, from the same store: replaced, the pull done.
        o.st.with(|db| apply_work(db, "m_1", &page(b"a", 6, hour, &[(3, 1)], false), true)).unwrap();
        o.st.with(|db| {
            let h = work_held_of(db, "m_1")?.expect("held");
            assert_eq!((h.seq, h.history), (6, true));
            assert_eq!((count(db, "work_sessions"), count(db, "work_quarters")), (3, 1), "the hour was not replaced");
            Ok(())
        })
        .unwrap();
        // Another store (the machine's started afresh): what was held goes.
        o.st.with(|db| apply_work(db, "m_1", &page(b"b", 1, hour + 1, &[(1, 1)], false), false)).unwrap();
        o.st.with(|db| {
            let h = work_held_of(db, "m_1")?.expect("held");
            assert_eq!((h.store.as_slice(), h.seq, h.history), (b"b".as_slice(), 1, false));
            assert_eq!((count(db, "work_sessions"), count(db, "work_quarters")), (1, 1));
            assert!(work_held_of(db, "m_2")?.is_none());
            // Forgetting from before that hour keeps it; from after, not.
            prune_work(db, (hour + 1) * 3600, 0)?;
            assert_eq!(count(db, "work_quarters"), 1);
            prune_work(db, (hour + 2) * 3600, 0)?;
            assert_eq!((count(db, "work_quarters"), count(db, "work_measures"), count(db, "work_sessions")), (0, 0, 0));
            Ok(())
        })
        .unwrap();
        dev.close();
    }

    /// QueryWork from this device's copy: the counts by the dimensions
    /// asked, and each machine copied, syncing until a pull was done.
    #[tokio::test]
    async fn query_from_the_copy() {
        let (_dir, dev, o) = open();
        let hour = 491_000; // 2026-01-05T08:00:00Z
        o.st.with(|db| apply_work(db, "m_1", &page(b"a", 5, hour, &[(1, 1), (2, 1)], false), true)).unwrap();
        o.st.with(|db| apply_work(db, "m_2", &page(b"z", 2, hour, &[(1, 1)], true), false)).unwrap();
        let req = QueryWorkRequest {
            time_zone: "UTC".into(),
            first_day: "2026-01-05".into(),
            days: 1,
            bucket: WorkBucket::WORK_BUCKET_DAY.into(),
            group_by: vec![WorkDimension::WORK_DIMENSION_MACHINE.into()],
            ..Default::default()
        };
        let out = o.query_work(req.clone()).await.unwrap();
        let by: Vec<(&str, u32, u32)> =
            out.range_sessions.iter().map(|x| (x.group.machine_id.as_str(), x.sessions, x.done)).collect();
        assert_eq!(by, [("m_1", 2, 2), ("m_2", 1, 1)]);
        assert_eq!(out.sessions.len(), 2);
        let turns: Vec<(&str, u32, u64)> =
            out.range_turns.iter().map(|x| (x.group.machine_id.as_str(), x.turns, x.busy_seconds)).collect();
        assert_eq!(turns, [("m_1", 2, 60), ("m_2", 2, 60)]);
        let sources: Vec<(&str, bool, bool)> =
            out.sources.iter().map(|s| (s.machine_id.as_str(), s.syncing, s.live)).collect();
        assert_eq!(sources, [("m_1", false, false), ("m_2", true, false)]);

        // Not grouped: one count of everything.
        let out = o.query_work(QueryWorkRequest { group_by: Vec::new(), ..req.clone() }).await.unwrap();
        assert_eq!(out.range_sessions.len(), 1);
        assert_eq!(out.range_sessions[0].sessions, 3);

        let e = o
            .query_work(QueryWorkRequest { bucket: WorkBucket::WORK_BUCKET_UNSPECIFIED.into(), ..req.clone() })
            .await
            .unwrap_err();
        assert_eq!((e.code, crate::text(&e)), (ErrorCode::InvalidArgument, "bucket must be HOUR or DAY".to_string()));
        let e = o.query_work(QueryWorkRequest { time_zone: "Nowhere/City".into(), ..req }).await.unwrap_err();
        assert_eq!(crate::text(&e), "unknown time zone \"Nowhere/City\"");
        assert_eq!(o.work_version(), 0);
        assert_eq!(o.screen_work_version("owner"), 0);
        dev.close();
    }
}
