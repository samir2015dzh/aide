//! The rest of the work counts (docs/work-stats.md §5): what owner devices copy
//! of this machine's work counts (`PullWork`), the counts added up in
//! process for the owner's own machine (`CountWork`), and the loop that
//! marks the sessions at work each quarter hour and forgets old counts
//! (`Sessions.CountWork`). The counting itself is the store's
//! (workcount.rs).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aide_proto::aide::machine::v1::{
    PullWorkRequest, PullWorkResponse, WorkHour, WorkKey, WorkMeasure, WorkPresence, WorkSession,
};
use aide_session::workstats::{self, Bound, Row};
use aide_sqlite::rusqlite::{self, Connection};
use tokio_util::sync::CancellationToken;

use crate::sessions::{Principal, Sessions};
use crate::store::{SessionRow, Store, bytes};
use crate::workcount::{K_WORK_SEQ, K_WORK_STORE, WORK_PAGE_HOURS, decode_seq};
use crate::writer::WriteOp;
use crate::{Machine, Result};

/// `txGet` on a reader's transaction.
fn get_kv(tx: &Connection, key: &str) -> rusqlite::Result<Option<Vec<u8>>> {
    use aide_sqlite::rusqlite::OptionalExtension;
    tx.query_row("SELECT value FROM kv WHERE key=?", [key], |r| bytes(r, 0)).optional()
}

/// What of the counts a page carries.
type Counted = (Vec<Row>, Vec<Row>, HashMap<i64, workstats::WorkKey>);

impl Store {
    /// `PullWork`: what changed in the counts since req's after, of the
    /// keys may allows (MachineService.PullWork).
    pub(crate) fn pull_work(
        &self,
        req: &PullWorkRequest,
        may: impl Fn(&str, &str) -> bool,
    ) -> Result<PullWorkResponse> {
        self.read(|c| {
            let tx = c.unchecked_transaction()?;
            let store = get_kv(&tx, K_WORK_STORE)?.unwrap_or_default();
            let mut out = PullWorkResponse { store: store.clone(), ..Default::default() };
            let mut after = req.after as i64;
            if req.store != store {
                after = 0;
            }
            let now = decode_seq(&get_kv(&tx, K_WORK_SEQ)?.unwrap_or_default());
            let mut allowed = HashSet::new();
            {
                let mut q = tx.prepare("SELECT k, client, agent, project_id, seq FROM work_keys")?;
                let mut rows = q.query([])?;
                while let Some(r) = rows.next()? {
                    let (k, seq): (i64, i64) = (r.get(0)?, r.get(4)?);
                    let key = WorkKey { client: r.get(1)?, agent: r.get(2)?, project_id: r.get(3)?, ..Default::default() };
                    if !may(&key.client, &key.project_id) {
                        continue;
                    }
                    allowed.insert(k);
                    if seq > after {
                        out.keys.push(WorkKey { key: k as u32, ..key });
                    }
                }
            }
            {
                let mut q = tx.prepare("SELECT n, k, status, failed FROM work_sessions WHERE seq > ?")?;
                let mut rows = q.query([after])?;
                while let Some(r) = rows.next()? {
                    let (n, k, status, failed): (i64, i64, i64, i64) = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
                    if allowed.contains(&k) {
                        out.sessions.push(WorkSession {
                            session: n as u32,
                            key: k as u32,
                            status: buffa::EnumValue::from(status as i32),
                            failed: failed != 0,
                            ..Default::default()
                        });
                    }
                }
            }
            let from = if after == 0 { req.from_hour } else { 0 };
            let mut marks: Vec<(i64, i64)> = Vec::new();
            {
                let mut q = tx.prepare("SELECT h, seq FROM work_hours WHERE seq > ? AND h >= ? ORDER BY seq, h LIMIT ?")?;
                let rows = q.query_map([after, from, WORK_PAGE_HOURS], |r| Ok((r.get(0)?, r.get(1)?)))?;
                for m in rows {
                    marks.push(m?);
                }
            }
            out.seq = now as u64;
            if marks.len() as i64 == WORK_PAGE_HOURS {
                // The rest of the last transaction's hours come too; then there may be more.
                let last = *marks.last().unwrap();
                {
                    let mut q = tx.prepare("SELECT h, seq FROM work_hours WHERE seq = ? AND h > ? ORDER BY h")?;
                    let rows = q.query_map([last.1, last.0], |r| Ok((r.get(0)?, r.get(1)?)))?;
                    for m in rows {
                        marks.push(m?);
                    }
                }
                let more: i64 =
                    tx.query_row("SELECT count(*) FROM work_hours WHERE seq > ? AND h >= ?", [last.1, from], |r| r.get(0))?;
                if more > 0 {
                    out.seq = last.1 as u64;
                    out.more = true;
                }
            }
            for (h, _) in marks {
                let mut wh = WorkHour { hour: h, ..Default::default() };
                let (q0, q1) = (h * 4, h * 4 + 4);
                {
                    let mut q = tx.prepare("SELECT q, k, n FROM work_quarters WHERE q >= ? AND q < ?")?;
                    let mut rows = q.query([q0, q1])?;
                    while let Some(r) = rows.next()? {
                        let (qq, k, n): (i64, i64, i64) = (r.get(0)?, r.get(1)?, r.get(2)?);
                        if allowed.contains(&k) {
                            wh.presence.push(WorkPresence {
                                quarter: (qq - q0) as u32,
                                key: k as u32,
                                session: n as u32,
                                ..Default::default()
                            });
                        }
                    }
                }
                {
                    let mut q = tx.prepare(
                        "SELECT q, k, turns, failed_turns, input_tokens, output_tokens, busy_seconds FROM work_measures WHERE q >= ? AND q < ?",
                    )?;
                    let mut rows = q.query([q0, q1])?;
                    while let Some(r) = rows.next()? {
                        let (qq, k): (i64, i64) = (r.get(0)?, r.get(1)?);
                        if allowed.contains(&k) {
                            wh.measures.push(WorkMeasure {
                                quarter: (qq - q0) as u32,
                                key: k as u32,
                                turns: r.get::<_, i64>(2)? as u32,
                                failed_turns: r.get::<_, i64>(3)? as u32,
                                input_tokens: r.get::<_, i64>(4)? as u64,
                                output_tokens: r.get::<_, i64>(5)? as u64,
                                busy_seconds: r.get::<_, i64>(6)? as u32,
                                ..Default::default()
                            });
                        }
                    }
                }
                out.hours.push(wh);
            }
            Ok(out)
        })
    }

    /// `CountWork`: this machine's counts added up over buckets and the
    /// whole range (workstats::count), with the keys they name.
    pub(crate) fn count_work(&self, buckets: &[Bound], whole: Bound) -> Result<Counted> {
        self.read(|c| {
            let (sessions, turns) = workstats::count(c, false, buckets, whole)?;
            let mut keys = HashMap::new();
            let mut q = c.prepare("SELECT k, client, agent, project_id FROM work_keys")?;
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                keys.insert(
                    r.get::<_, i64>(0)?,
                    workstats::WorkKey { client: r.get(1)?, agent: r.get(2)?, project: r.get(3)? },
                );
            }
            Ok((sessions, turns, keys))
        })
    }
}

impl Sessions {
    /// `PullWork`: what changed in the work counts that p may read: the
    /// keys of the sessions it may read.
    pub(crate) fn pull_work(&self, p: &Principal, req: &PullWorkRequest) -> Result<PullWorkResponse> {
        self.st.pull_work(req, |client, project| {
            let r = SessionRow { created_by: client.into(), project_id: project.into(), ..Default::default() };
            self.can_read(p, &r)
        })
    }

    /// `CountWork`: keeps the counts current while aided runs: at each
    /// quarter hour the sessions with a turn in progress are marked at work
    /// in the new quarter, and once a day old counts are forgotten.
    pub(crate) async fn count_work(self: Arc<Self>, ctx: CancellationToken) {
        let mut pruned: Option<SystemTime> = None;
        loop {
            let now = SystemTime::now();
            let secs = now.duration_since(UNIX_EPOCH).unwrap_or_default();
            let next_q = workstats::quarter(secs.as_secs() as i64) + 1;
            let next = UNIX_EPOCH + Duration::from_secs(workstats::quarter_start(next_q).max(0) as u64);
            let wait = next.duration_since(now).unwrap_or_default();
            tokio::select! {
                _ = ctx.cancelled() => return,
                _ = tokio::time::sleep(wait) => {}
            }
            self.w.put(WriteOp { work_tick: next_q, ..Default::default() });
            if pruned.is_none_or(|t| t.elapsed().unwrap_or_default() > Duration::from_secs(24 * 3600)) {
                let t = SystemTime::now();
                pruned = Some(t);
                let unix = t.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
                if let Err(e) = self.st.prune_work(unix) {
                    self.warn("forgetting old work counts", &[("err", crate::go_text(&e))]);
                }
            }
        }
    }
}

impl Machine {
    /// MachineService.PullWork.
    pub(crate) async fn rpc_pull_work(
        self: &Arc<Self>,
        p: Principal,
        req: PullWorkRequest,
    ) -> Result<PullWorkResponse> {
        let s = self.sessions.clone();
        tokio::task::spawn_blocking(move || s.pull_work(&p, &req)).await.map_err(crate::plain)?
    }

    /// `Local.CountWork`: this machine's counts for its owner's own app
    /// (QueryWork), read on a blocking thread.
    pub(crate) async fn count_work_local(&self, buckets: &[Bound], whole: Bound) -> Result<Counted> {
        let st = self.st.clone();
        let buckets = buckets.to_vec();
        tokio::task::spawn_blocking(move || st.count_work(&buckets, whole)).await.map_err(crate::plain)?
    }
}

#[cfg(test)]
#[path = "work_tests.rs"]
pub(crate) mod tests;
