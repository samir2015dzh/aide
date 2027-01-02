//! The store's side of the work counts (docs/work-stats.md §5): the work of this
//! machine's sessions, counted once as it happens, in quarter hours, in the
//! write transactions that store their events. Presence says which session
//! was at work (a turn in progress) in a quarter; measures add up what turns
//! did there; keys name who did it. Owner devices copy them (PullWork,
//! which M3.6 ports with CountWork and the quarter-hour tick's loop).

use std::collections::{BTreeSet, HashMap};

use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{FailureKind, SessionEvent, SessionStatus};
use aide_session::workstats;
use aide_sqlite::Cached as _;
use aide_sqlite::rusqlite::{self, Connection, OptionalExtension, params};

use crate::Result;
use crate::store::{
    ProjectMerge, SESSION_COLS, SessionRow, Store, WriterConn, bytes, decode_event, merges, scan_session, sql,
};

/// `kWorkStore`: 16 random bytes, made with the counts.
pub(crate) const K_WORK_STORE: &str = "work_store";
/// `kWorkSeq`: the last write transaction that changed them.
pub(crate) const K_WORK_SEQ: &str = "work_seq";
/// `workKeepDays` of counts are kept; an owner device takes at most a year.
pub(crate) const WORK_KEEP_DAYS: i64 = 730;
/// `workPageHours`: at most this many changed hours in one PullWork answer.
pub(crate) const WORK_PAGE_HOURS: i64 = 744;

/// `workWho`: who did work: a client, its coding agent and the project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct WorkWho {
    pub client: String,
    pub agent: String,
    pub project: String,
}

/// The counts' place, which belongs to the writer (Go's `Store.workStore`,
/// `workSeq`, `workKeys` and `workMerged`).
#[derive(Debug, Default)]
pub(crate) struct WorkState {
    pub(crate) store: Vec<u8>,
    pub(crate) seq: i64,
    pub(crate) keys: HashMap<WorkWho, i64>,
    /// The projects merged into another (project_merges), for counts still
    /// named by the one merged.
    pub(crate) merged: HashMap<String, String>,
}

/// `workTx`: records counts in a write transaction: each change takes the
/// transaction's seq, and the hours it touched are marked with it.
pub(crate) struct WorkTx<'a> {
    st: &'a mut WorkState,
    tx: &'a Connection,
    seq: i64,
    hours: BTreeSet<i64>,
    new_keys: HashMap<WorkWho, i64>,
    used: bool,
    /// Projects merged in this transaction, whose keys go (merge).
    merged: Vec<String>,
}

/// What a committed transaction makes current (`workTx.done`).
pub(crate) struct WorkDone {
    used: bool,
    seq: i64,
    new_keys: HashMap<WorkWho, i64>,
    merged: Vec<String>,
}

impl WorkDone {
    pub(crate) fn apply(self, st: &mut WorkState) {
        if !self.used {
            return;
        }
        st.keys.extend(self.new_keys);
        if !self.merged.is_empty() {
            // Keys of projects merged are named by the kept one's now (key).
            st.keys.retain(|who, _| !self.merged.contains(&who.project));
        }
        st.seq = self.seq;
    }
}

struct WorkSession {
    n: i64,
    k: i64,
    turns: i64,
    turn_start: i64,
    turn_k: i64,
}

/// A timestamp as Unix nanoseconds (Go's `AsTime` of a nil one: 1970).
fn ts_nanos(ev: &SessionEvent) -> i128 {
    ev.ts.as_option().map(|t| i128::from(t.seconds) * 1_000_000_000 + i128::from(t.nanos)).unwrap_or(0)
}

fn secs(ns: i128) -> i64 {
    ns.div_euclid(1_000_000_000) as i64
}

impl<'a> WorkTx<'a> {
    pub(crate) fn new(st: &'a mut WorkState, tx: &'a Connection) -> WorkTx<'a> {
        let seq = st.seq + 1;
        WorkTx { st, tx, seq, hours: BTreeSet::new(), new_keys: HashMap::new(), used: false, merged: Vec::new() }
    }

    /// `done`'s part, taken before the commit.
    pub(crate) fn into_done(self) -> WorkDone {
        WorkDone { used: self.used, seq: self.seq, new_keys: self.new_keys, merged: self.merged }
    }

    /// `key`: who's key, made the first time. Work in a project merged into
    /// another is the other's (工单 #298): a turn that started before the
    /// merge may end after it.
    fn key(&mut self, who: &WorkWho) -> Result<i64> {
        let mut who = who.clone();
        if let Some(to) = self.st.merged.get(&who.project) {
            who.project = to.clone();
        }
        if let Some(k) = self.st.keys.get(&who).or_else(|| self.new_keys.get(&who)) {
            return Ok(*k);
        }
        let found = self
            .tx
            .query_row_cached(
                "SELECT k FROM work_keys WHERE client=? AND agent=? AND project_id=?",
                [&who.client, &who.agent, &who.project],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .map_err(sql)?;
        let k = match found {
            Some(k) => k,
            None => {
                self.tx
                    .execute_cached(
                        "INSERT INTO work_keys(client, agent, project_id, seq) VALUES(?,?,?,?)",
                        params![who.client, who.agent, who.project, self.seq],
                    )
                    .map_err(sql)?;
                self.used = true;
                self.tx.last_insert_rowid()
            }
        };
        self.new_keys.insert(who, k);
        Ok(k)
    }

    /// `session`: a session's counts row, made the first time with its
    /// creator's key.
    fn session(&mut self, id: &str, who: Option<&WorkWho>) -> Result<Option<WorkSession>> {
        let found = self
            .tx
            .query_row_cached(
                "SELECT n, k, turns, turn_start, turn_k FROM work_sessions WHERE session_id=?",
                [id],
                |r| {
                    Ok(WorkSession {
                        n: r.get(0)?,
                        k: r.get(1)?,
                        turns: r.get(2)?,
                        turn_start: r.get(3)?,
                        turn_k: r.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(sql)?;
        if found.is_some() {
            return Ok(found);
        }
        let Some(who) = who else { return Ok(None) };
        let k = self.key(who)?;
        self.tx
            .execute_cached(
                "INSERT INTO work_sessions(session_id, k, status, seq) VALUES(?,?,?,?)",
                params![id, k, SessionStatus::SESSION_STATUS_RUNNING as i32, self.seq],
            )
            .map_err(sql)?;
        self.used = true;
        Ok(Some(WorkSession { n: self.tx.last_insert_rowid(), k, turns: 0, turn_start: 0, turn_k: 0 }))
    }

    fn presence(&mut self, q: i64, k: i64, n: i64) -> Result<()> {
        let c = self
            .tx
            .execute_cached("INSERT OR IGNORE INTO work_quarters(q, k, n) VALUES(?,?,?)", params![q, k, n])
            .map_err(sql)?;
        if c > 0 {
            self.hours.insert(workstats::hour(q));
            self.used = true;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn measure(&mut self, q: i64, k: i64, turns: i64, failed: i64, input: u64, output: u64, busy: u32) -> Result<()> {
        self.tx
            .execute_cached(
                "INSERT INTO work_measures(q, k, turns, failed_turns, input_tokens, output_tokens, busy_seconds) VALUES(?,?,?,?,?,?,?)
		ON CONFLICT(q, k) DO UPDATE SET turns=turns+excluded.turns, failed_turns=failed_turns+excluded.failed_turns,
		input_tokens=input_tokens+excluded.input_tokens, output_tokens=output_tokens+excluded.output_tokens,
		busy_seconds=busy_seconds+excluded.busy_seconds",
                params![q, k, turns, failed, input as i64, output as i64, busy],
            )
            .map_err(sql)?;
        self.hours.insert(workstats::hour(q));
        self.used = true;
        Ok(())
    }

    /// `event`: counts what a stored event says: a turn that started (with
    /// who asked), one that completed, or a crash that ended a turn in
    /// progress.
    pub(crate) fn event(&mut self, id: &str, who: Option<&WorkWho>, ev: &SessionEvent) -> Result<()> {
        let at = ts_nanos(ev);
        match &ev.kind {
            Some(Kind::TurnStarted(ts)) => {
                let Some(r) = self.session(id, who)? else { return Ok(()) };
                // Go reads who's fields here; a session made before has one.
                let who = who.cloned().unwrap_or_default();
                let asker = if ts.asker.is_empty() { who.client.clone() } else { ts.asker.clone() };
                let tk = self.key(&WorkWho { client: asker, agent: who.agent, project: who.project })?;
                self.tx
                    .execute_cached(
                        "UPDATE work_sessions SET turn_start=?, turn_k=?, seq=? WHERE n=?",
                        params![secs(at), tk, self.seq, r.n],
                    )
                    .map_err(sql)?;
                self.used = true;
                self.presence(workstats::quarter(secs(at)), r.k, r.n)
            }
            Some(Kind::TurnCompleted(tc)) => {
                let Some(r) = self.session(id, who)? else { return Ok(()) };
                if r.turns >= i64::from(tc.turn) {
                    return Ok(()); // counted already: a replayed event
                }
                let start = if r.turn_start > 0 { i128::from(r.turn_start) * 1_000_000_000 } else { at };
                let tk = if r.turn_k > 0 { r.turn_k } else { r.k };
                for (q, s) in workstats::spread(start, at) {
                    self.presence(q, r.k, r.n)?;
                    self.measure(q, tk, 0, 0, 0, 0, s)?;
                }
                let interrupted =
                    tc.failure.as_option().is_some_and(|f| f.kind == FailureKind::FAILURE_KIND_INTERRUPTED);
                let failed = i64::from(tc.is_error && !interrupted);
                let (input, output) =
                    tc.usage.as_option().map(|u| (u.input_tokens, u.output_tokens)).unwrap_or_default();
                self.measure(workstats::quarter(secs(at)), tk, 1, failed, input, output, 0)?;
                self.tx
                    .execute_cached(
                        "UPDATE work_sessions SET turns=?, turn_start=0, turn_k=0, seq=? WHERE n=?",
                        params![tc.turn, self.seq, r.n],
                    )
                    .map_err(sql)?;
                Ok(())
            }
            Some(Kind::Status(s)) if s.status == SessionStatus::SESSION_STATUS_CRASHED => {
                // Its turn ends here without a result: the quarters it was at
                // work in were marked as they began; it adds no measures.
                let c = self
                    .tx
                    .execute_cached(
                        "UPDATE work_sessions SET turn_start=0, turn_k=0, seq=? WHERE session_id=? AND turn_start != 0",
                        params![self.seq, id],
                    )
                    .map_err(sql)?;
                if c > 0 {
                    self.used = true;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Counts a side chat's event: the tokens its turn used, which are used,
    /// but no session and no turn.
    pub(crate) fn side_event(&mut self, who: &WorkWho, ev: &SessionEvent) -> Result<()> {
        let Some(Kind::TurnCompleted(tc)) = &ev.kind else { return Ok(()) };
        let Some(u) = tc.usage.as_option() else { return Ok(()) };
        let k = self.key(who)?;
        self.measure(workstats::quarter(secs(ts_nanos(ev))), k, 0, 0, u.input_tokens, u.output_tokens, 0)
    }

    /// `state`: keeps a session's status and whether its last turn failed,
    /// for "done now": idle without a failure, or archived.
    pub(crate) fn state(&mut self, r: &SessionRow) -> Result<()> {
        let failed = i64::from(
            r.progress.last_failure.as_option().is_some_and(|f| f.kind != FailureKind::FAILURE_KIND_INTERRUPTED),
        );
        let status = r.status.to_i32();
        let c = self
            .tx
            .execute_cached(
                "UPDATE work_sessions SET status=?, failed=?, seq=? WHERE session_id=? AND (status != ? OR failed != ?)",
                params![status, failed, self.seq, r.id, status, failed],
            )
            .map_err(sql)?;
        if c > 0 {
            self.used = true;
        }
        Ok(())
    }

    /// `tick`: marks the sessions with a turn in progress at work in
    /// quarter q.
    pub(crate) fn tick(&mut self, q: i64) -> Result<()> {
        let c = self
            .tx
            .execute_cached(
                "INSERT OR IGNORE INTO work_quarters(q, k, n) SELECT ?, k, n FROM work_sessions WHERE turn_start != 0",
                [q],
            )
            .map_err(sql)?;
        if c > 0 {
            self.hours.insert(workstats::hour(q));
            self.used = true;
        }
        Ok(())
    }

    /// `finish`: marks the hours changed and the transaction's seq; the
    /// commit then makes them current (WorkDone).
    pub(crate) fn finish(&mut self) -> Result<()> {
        if !self.used {
            return Ok(());
        }
        for h in &self.hours {
            self.tx
                .execute_cached(
                    "INSERT INTO work_hours(h, seq) VALUES(?,?) ON CONFLICT(h) DO UPDATE SET seq=excluded.seq",
                    params![h, self.seq],
                )
                .map_err(sql)?;
        }
        self.tx
            .execute_cached(
                "INSERT INTO kv(key, value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![K_WORK_SEQ, encode_seq(self.seq)],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// `merge`: folds the counts of the projects m merges into m's kept one
    /// (工单 #298): a key of a project dropped is the kept one's from now
    /// on, or, when its client and agent have a key there already, its
    /// sessions, quarters and measures go to that key and it is no more.
    /// The hours it was in are marked, so owner devices take them again
    /// whole.
    pub(crate) fn merge(&mut self, m: &ProjectMerge) -> Result<()> {
        for to in self.st.merged.values_mut() {
            if m.from.contains(to) {
                *to = m.to.clone();
            }
        }
        for id in &m.from {
            self.st.merged.insert(id.clone(), m.to.clone());
        }
        self.st.merged.remove(&m.to);
        self.merged.extend(m.from.iter().cloned());
        let mut keys: Vec<(i64, String, String)> = Vec::new();
        for id in &m.from {
            let mut q = self.tx.prepare("SELECT k, client, agent FROM work_keys WHERE project_id=?").map_err(sql)?;
            let rows = q.query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(sql)?;
            for r in rows {
                keys.push(r.map_err(sql)?);
            }
        }
        for (d, client, agent) in keys {
            let e = self
                .tx
                .query_row(
                    "SELECT k FROM work_keys WHERE client=? AND agent=? AND project_id=?",
                    [&client, &agent, &m.to],
                    |r| r.get::<_, i64>(0),
                )
                .optional()
                .map_err(sql)?;
            match e {
                None => {
                    self.tx
                        .execute("UPDATE work_keys SET project_id=?, seq=? WHERE k=?", params![m.to, self.seq, d])
                        .map_err(sql)?;
                    self.used = true;
                }
                Some(e) => self.fold_key(d, e)?,
            }
        }
        Ok(())
    }

    /// `foldKey`: has key e count what key d counted, and forgets d.
    fn fold_key(&mut self, d: i64, e: i64) -> Result<()> {
        {
            let mut q = self
                .tx
                .prepare("SELECT q FROM work_quarters WHERE k=? UNION SELECT q FROM work_measures WHERE k=?")
                .map_err(sql)?;
            let rows = q.query_map([d, d], |r| r.get::<_, i64>(0)).map_err(sql)?;
            for q in rows {
                self.hours.insert(workstats::hour(q.map_err(sql)?));
            }
        }
        for stmt in
            ["UPDATE work_sessions SET k=?, seq=? WHERE k=?", "UPDATE work_sessions SET turn_k=?, seq=? WHERE turn_k=?"]
        {
            self.tx.execute(stmt, params![e, self.seq, d]).map_err(sql)?;
        }
        for stmt in [
            "INSERT OR IGNORE INTO work_quarters(q, k, n) SELECT q, ?, n FROM work_quarters WHERE k=?",
            "INSERT INTO work_measures(q, k, turns, failed_turns, input_tokens, output_tokens, busy_seconds)
			SELECT q, ?, turns, failed_turns, input_tokens, output_tokens, busy_seconds FROM work_measures WHERE k=?
			ON CONFLICT(q, k) DO UPDATE SET turns=turns+excluded.turns, failed_turns=failed_turns+excluded.failed_turns,
			input_tokens=input_tokens+excluded.input_tokens, output_tokens=output_tokens+excluded.output_tokens,
			busy_seconds=busy_seconds+excluded.busy_seconds",
        ] {
            self.tx.execute(stmt, [e, d]).map_err(sql)?;
        }
        for stmt in [
            "DELETE FROM work_quarters WHERE k=?",
            "DELETE FROM work_measures WHERE k=?",
            "DELETE FROM work_keys WHERE k=?",
        ] {
            self.tx.execute(stmt, [d]).map_err(sql)?;
        }
        self.used = true;
        Ok(())
    }
}

/// `encodeSeq`.
pub(crate) fn encode_seq(n: i64) -> Vec<u8> {
    n.to_string().into_bytes()
}

/// `decodeSeq`: 0 for what is no number.
pub(crate) fn decode_seq(b: &[u8]) -> i64 {
    std::str::from_utf8(b).ok().and_then(|s| s.parse().ok()).unwrap_or(0)
}

impl Store {
    /// `openWork`: loads the counts' store and seq, or counts this
    /// machine's stored sessions afresh when there are none yet (the schema
    /// step that made them, or a rebuild).
    pub(crate) fn open_work(&self) -> Result<()> {
        let store = self.with_writer(|w| {
            w.work.keys.clear();
            w.work.merged = merges(&w.db).map_err(sql)?;
            w.db.query_row("SELECT value FROM kv WHERE key=?", [K_WORK_STORE], |r| bytes(r, 0)).optional().map_err(sql)
        })?;
        let Some(store) = store else { return self.rebuild_work() };
        let seq = self.with_writer(|w| {
            // Kept apart from the rows, so it never goes back when old ones are forgotten.
            let b =
                w.db.query_row("SELECT value FROM kv WHERE key=?", [K_WORK_SEQ], |r| bytes(r, 0))
                    .optional()
                    .map_err(sql)?;
            let seq = decode_seq(&b.unwrap_or_default());
            w.work.store = store;
            w.work.seq = seq;
            Ok(seq)
        })?;
        self.work_seq_now.store(seq, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// `rebuildWork`: counts every stored session's turns again from its
    /// events, into empty tables, under a new store: owner devices then
    /// take everything again. The work of deleted sessions, whose events
    /// are gone, is not kept.
    pub(crate) fn rebuild_work(&self) -> Result<()> {
        let seq = self.with_writer(|w| {
            let WriterConn { db, work } = w;
            let tx = db.transaction().map_err(sql)?;
            for t in ["work_keys", "work_sessions", "work_quarters", "work_measures", "work_hours"] {
                tx.execute(&format!("DELETE FROM {t}"), []).map_err(sql)?;
            }
            work.keys.clear();
            work.seq = 0;
            let sessions: Vec<SessionRow> = {
                let mut q =
                    tx.prepare(&format!("SELECT {SESSION_COLS} FROM sessions ORDER BY created_at")).map_err(sql)?;
                let rows = q.query_map([], scan_session).map_err(sql)?;
                rows.collect::<rusqlite::Result<_>>().map_err(sql)?
            };
            let mut wt = WorkTx::new(work, &tx);
            for r in &sessions {
                let who =
                    WorkWho { client: r.created_by.clone(), agent: r.agent.clone(), project: r.project_id.clone() };
                let payloads: Vec<Vec<u8>> = {
                    let mut q = tx
                        .prepare("SELECT payload FROM session_events WHERE session_id=? ORDER BY seq")
                        .map_err(sql)?;
                    let rows = q.query_map([&r.id], |r| bytes(r, 0)).map_err(sql)?;
                    rows.collect::<rusqlite::Result<_>>().map_err(sql)?
                };
                for b in payloads {
                    let Ok(e) = decode_event(&b) else { continue };
                    if matches!(e.kind, Some(Kind::TurnStarted(_) | Kind::TurnCompleted(_) | Kind::Status(_))) {
                        if r.side_of.is_empty() {
                            wt.event(&r.id, Some(&who), &e)?;
                        } else {
                            wt.side_event(&who, &e)?;
                        }
                    }
                }
                wt.state(r)?;
                // A turn still in progress was ended by the restart that follows.
                tx.execute("UPDATE work_sessions SET turn_start=0, turn_k=0 WHERE session_id=?", [&r.id])
                    .map_err(sql)?;
            }
            wt.finish()?;
            let done = wt.into_done();
            // Each hour its own seq, in order, so a first pull can page through them.
            tx.execute(
                "UPDATE work_hours SET seq = (SELECT count(*) FROM work_hours h2 WHERE h2.h <= work_hours.h)",
                [],
            )
            .map_err(sql)?;
            let seq: i64 =
                tx.query_row("SELECT coalesce(max(seq), 1) FROM work_hours", [], |r| r.get(0)).map_err(sql)?;
            let mut store = [0u8; 16];
            rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut store);
            for (k, v) in [(K_WORK_STORE, store.to_vec()), (K_WORK_SEQ, encode_seq(seq))] {
                tx.execute(
                    "INSERT INTO kv(key, value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                    params![k, v],
                )
                .map_err(sql)?;
            }
            tx.commit().map_err(sql)?;
            done.apply(work);
            work.store = store.to_vec();
            work.seq = seq;
            Ok(seq)
        })?;
        self.work_seq_now.store(seq, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// `WorkSeq`: where the counts are now (MachineService.Watch's work_seq).
    pub fn work_seq(&self) -> i64 {
        self.work_seq_now.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// `pruneWork`: forgets counts older than WORK_KEEP_DAYS before now
    /// (Unix seconds), and sessions with nothing left: not in progress, no
    /// quarter of theirs kept. The idempotency keys of a week ago go too:
    /// `Store::idempotent` reads a day's.
    pub(crate) fn prune_work(&self, now: i64) -> Result<()> {
        // now.AddDate(0, 0, -workKeepDays): days of 24 hours in UTC; a
        // zone's DST shift moves it by an hour at most, a quarter or four.
        let q = workstats::quarter(now - WORK_KEEP_DAYS * 24 * 3600);
        self.with_db(|db| {
            for stmt in [
                "DELETE FROM work_quarters WHERE q < ?",
                "DELETE FROM work_measures WHERE q < ?",
                "DELETE FROM work_hours WHERE h < ? / 4",
            ] {
                db.execute(stmt, [q])?;
            }
            db.execute("DELETE FROM idempotency WHERE created_at < ?", [now - 7 * 24 * 3600])?;
            db.execute(
                "DELETE FROM work_sessions WHERE turn_start = 0 AND NOT EXISTS (SELECT 1 FROM work_quarters p WHERE p.n = work_sessions.n)",
                [],
            )
            .map(|_| ())
        })
    }
}
