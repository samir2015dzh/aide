//! The machine's database (`aided.db`), with Go's migrations
//! in Go's order, so a database either side made is one the other opens.
//!
//! One writer connection and a pool of readers, as Go's `db` and `rdb`:
//! lookups on the request path don't wait behind batched event writes.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use aide_proto::aide::identity::v1::{AgentSpeed, Workspace};
use aide_proto::aide::session::v1::{
    QueuedMessage, SessionEvent, SessionProgress, SessionSeen, SessionStatus, SteerSupport,
};
use aide_sqlite::Cached as _;
use aide_sqlite::rusqlite::{self, Connection, OptionalExtension, ToSql, params};
use buffa::{EnumValue, Message};

use crate::metrics::M;
use crate::workcount::{WorkState, WorkTx};
use crate::writer::WriteOp;
use crate::{Result, plain};

/// `migrations`: append only (TestMigrationsOnlyAppended). The stored
/// user_version counts those applied.
pub(crate) fn migrations() -> Vec<String> {
    let mut m: Vec<String> = MIGRATIONS_1_24.iter().map(|s| s.to_string()).collect();
    // 工单 #198: 0.2.20 put the column below before the table above, which up to 0.2.19 was the 24th migration; a
    // database those had brought to 24 then ran the table again and failed. The table is the 24th again, as 0.2.19 and
    // before released it, made not to fail where 0.2.20 had made it the 25th; the column comes after it, added where
    // missing. Append new migrations only (TestMigrationsOnlyAppended).
    m.push(aide_sqlite::add_column("sessions", "account", "TEXT NOT NULL DEFAULT ''"));
    // And the table, for a database 0.2.20 stopped between its two (the column, then the table): the 24th, past.
    m.push(SENT_MESSAGES.to_string());
    // 工单 #239 S-01: when the agent's process group leader started, so that
    // recovery tells it from a process that got its number since.
    m.push(aide_sqlite::add_column("sessions", "pgid_start", "INTEGER NOT NULL DEFAULT 0"));
    // 工单 #298: the projects MergeProjects folded into another, and which.
    m.push(
        "
CREATE TABLE IF NOT EXISTS project_merges (
  from_id TEXT PRIMARY KEY,
  to_id TEXT NOT NULL,
  merged_at INTEGER NOT NULL
);
"
        .to_string(),
    );
    // A side chat's row names the session it is beside (sidechat.rs).
    m.push(aide_sqlite::add_column("sessions", "side_of", "TEXT NOT NULL DEFAULT ''"));
    m
}

const SENT_MESSAGES: &str = "
CREATE TABLE IF NOT EXISTS sent_messages (
  client_id TEXT NOT NULL,
  session_id TEXT NOT NULL,
  client_message_id TEXT NOT NULL,
  client_seq INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (client_id, session_id, client_message_id)
);
";

const MIGRATIONS_1_24: [&str; 24] = [
    "
CREATE TABLE kv (key TEXT PRIMARY KEY, value BLOB NOT NULL);
CREATE TABLE projects (
  project_id TEXT PRIMARY KEY,
  path TEXT NOT NULL,
  default_base_ref TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE TABLE sessions (
  session_id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  agent TEXT NOT NULL,
  preset INTEGER NOT NULL,
  status INTEGER NOT NULL,
  created_by TEXT NOT NULL,
  grant_id TEXT NOT NULL,
  model TEXT NOT NULL,
  provider_ref TEXT NOT NULL,
  base_commit TEXT NOT NULL,
  branch TEXT NOT NULL,
  worktree TEXT NOT NULL,
  pgid INTEGER NOT NULL,
  progress BLOB,
  error TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE TABLE session_events (
  session_id TEXT NOT NULL,
  seq INTEGER NOT NULL,
  payload BLOB NOT NULL,
  PRIMARY KEY (session_id, seq)
);
CREATE TABLE turns (
  session_id TEXT NOT NULL,
  turn INTEGER NOT NULL,
  commit_sha TEXT NOT NULL,
  PRIMARY KEY (session_id, turn)
);
CREATE TABLE idempotency (
  client_id TEXT NOT NULL,
  key TEXT NOT NULL,
  session_id TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (client_id, key)
);
CREATE TABLE grants_seen (grant_id TEXT PRIMARY KEY, version INTEGER NOT NULL);
",
    "
ALTER TABLE projects ADD COLUMN workspace INTEGER NOT NULL DEFAULT 1;
ALTER TABLE sessions ADD COLUMN workspace INTEGER NOT NULL DEFAULT 1;
",
    "
ALTER TABLE sessions ADD COLUMN question_timeout INTEGER NOT NULL DEFAULT -1;
",
    "
ALTER TABLE projects ADD COLUMN description TEXT NOT NULL DEFAULT '';
",
    "
ALTER TABLE sessions ADD COLUMN result TEXT NOT NULL DEFAULT '';
",
    "
ALTER TABLE sessions DROP COLUMN preset;
",
    "
ALTER TABLE sessions ADD COLUMN title TEXT NOT NULL DEFAULT '';
",
    "
CREATE INDEX sessions_by_update ON sessions(updated_at, session_id);
",
    "
ALTER TABLE projects ADD COLUMN agents TEXT NOT NULL DEFAULT '';
",
    "
CREATE TABLE turn_usage (
  session_id TEXT NOT NULL,
  turn INTEGER NOT NULL,
  ended_at INTEGER NOT NULL,
  input_tokens INTEGER NOT NULL,
  output_tokens INTEGER NOT NULL,
  PRIMARY KEY (session_id, turn)
);
CREATE INDEX turn_usage_by_end ON turn_usage(ended_at);
",
    "
CREATE TABLE deleted_sessions (
  session_id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  agent TEXT NOT NULL,
  created_by TEXT NOT NULL,
  grant_id TEXT NOT NULL,
  deleted_at INTEGER NOT NULL
);
",
    "
CREATE TABLE tool_outputs (
  session_id TEXT NOT NULL,
  call_id TEXT NOT NULL,
  size INTEGER NOT NULL,
  data BLOB NOT NULL,
  PRIMARY KEY (session_id, call_id)
);
",
    "
ALTER TABLE sessions ADD COLUMN effort TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN speed INTEGER NOT NULL DEFAULT 0;
",
    "
ALTER TABLE turn_usage ADD COLUMN started_at INTEGER NOT NULL DEFAULT 0;
",
    "
ALTER TABLE sessions ADD COLUMN conversation TEXT NOT NULL DEFAULT '';
",
    "
ALTER TABLE sessions ADD COLUMN agent_model TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN agent_effort TEXT NOT NULL DEFAULT '';
",
    "
DROP INDEX turn_usage_by_end;
DROP TABLE turn_usage;
DELETE FROM kv WHERE key = 'turn_usage_backfilled';
CREATE TABLE work_keys (
  k INTEGER PRIMARY KEY,
  client TEXT NOT NULL,
  agent TEXT NOT NULL,
  project_id TEXT NOT NULL,
  seq INTEGER NOT NULL,
  UNIQUE (client, agent, project_id)
);
CREATE TABLE work_sessions (
  n INTEGER PRIMARY KEY,
  session_id TEXT NOT NULL UNIQUE,
  k INTEGER NOT NULL,
  status INTEGER NOT NULL,
  failed INTEGER NOT NULL DEFAULT 0,
  turns INTEGER NOT NULL DEFAULT 0,
  turn_start INTEGER NOT NULL DEFAULT 0,
  turn_k INTEGER NOT NULL DEFAULT 0,
  seq INTEGER NOT NULL
);
CREATE INDEX work_sessions_by_seq ON work_sessions(seq);
CREATE TABLE work_quarters (
  q INTEGER NOT NULL,
  k INTEGER NOT NULL,
  n INTEGER NOT NULL,
  PRIMARY KEY (q, k, n)
) WITHOUT ROWID;
CREATE TABLE work_measures (
  q INTEGER NOT NULL,
  k INTEGER NOT NULL,
  turns INTEGER NOT NULL DEFAULT 0,
  failed_turns INTEGER NOT NULL DEFAULT 0,
  input_tokens INTEGER NOT NULL DEFAULT 0,
  output_tokens INTEGER NOT NULL DEFAULT 0,
  busy_seconds INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (q, k)
) WITHOUT ROWID;
CREATE TABLE work_hours (
  h INTEGER PRIMARY KEY,
  seq INTEGER NOT NULL
);
CREATE INDEX work_hours_by_seq ON work_hours(seq);
",
    "
ALTER TABLE sessions ADD COLUMN repo TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN repo_url TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN repo_branch TEXT NOT NULL DEFAULT '';
",
    "
ALTER TABLE sessions ADD COLUMN mode TEXT NOT NULL DEFAULT '';
",
    "
CREATE TABLE session_ports (
  session_id TEXT PRIMARY KEY,
  base INTEGER NOT NULL UNIQUE
);
",
    "
ALTER TABLE sessions ADD COLUMN seen_turns INTEGER NOT NULL DEFAULT -1;
ALTER TABLE sessions ADD COLUMN seen_question TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN seen_present INTEGER NOT NULL DEFAULT 0;
",
    "
ALTER TABLE projects ADD COLUMN name TEXT NOT NULL DEFAULT '';
",
    "
ALTER TABLE projects ADD COLUMN dsh_preset TEXT NOT NULL DEFAULT '';
",
    SENT_MESSAGES,
];

/// How often the checkpointer looks at the WAL.
const CHECKPOINT_EVERY: Duration = Duration::from_millis(200);

/// The writer's connection and what belongs to it: the work counts' place
/// (`workStore`, `workSeq`, `workKeys`, `workMerged`).
pub(crate) struct WriterConn {
    pub(crate) db: Connection,
    pub(crate) work: WorkState,
}

/// `Store`.
pub struct Store {
    path: PathBuf,
    w: Mutex<Option<WriterConn>>,
    /// `close` was called. A reader looks here, not at `w`, which a write
    /// under way holds: reads do not wait for writes.
    closed: AtomicBool,
    readers: Mutex<Vec<Connection>>,
    ckpt: Mutex<Option<aide_sqlite::Checkpointer>>,
    /// Held by a test: the store takes no batch.
    #[cfg(test)]
    pub(crate) batches: Mutex<()>,
    /// `workSeqNow`: read by watchers.
    pub(crate) work_seq_now: AtomicI64,
}

/// A column as Go's `Scan` into a `[]byte` takes it: a blob, or text as its
/// bytes (what an older Aide, or SQL by hand, wrote as text), or NULL as
/// none.
pub(crate) fn bytes(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<Vec<u8>> {
    use rusqlite::types::ValueRef;
    match r.get_ref(i)? {
        ValueRef::Blob(b) | ValueRef::Text(b) => Ok(b.to_vec()),
        ValueRef::Null => Ok(Vec::new()),
        ValueRef::Integer(n) => Ok(n.to_string().into_bytes()),
        ValueRef::Real(f) => Ok(f.to_string().into_bytes()),
    }
}

pub(crate) fn sql(e: rusqlite::Error) -> crate::Error {
    plain(e)
}

/// `sql: database is closed`, as Go's driver says it after Close.
fn closed() -> crate::Error {
    plain("sql: database is closed")
}

/// Unix seconds of t, before 1970 too (Go's `Time.Unix`).
pub(crate) fn unix(t: SystemTime) -> i64 {
    aide_base::unixtime::to_unix(t).0
}

/// `time.Unix(s, 0)`.
pub(crate) fn from_unix(s: i64) -> SystemTime {
    aide_base::unixtime::from_unix(s, 0)
}

/// Go's zero `time.Time` (year 1), which a row never stamped holds.
pub(crate) use aide_base::unixtime::{GO_ZERO as GO_ZERO_UNIX, go_zero as go_zero_time};

pub(crate) fn now_unix() -> i64 {
    unix(SystemTime::now())
}

/// A session's id, its agent's id for it, and whether it is archived.
pub type AgentRef = (String, String, bool);

impl Store {
    /// `OpenStore`.
    pub fn open(path: &Path) -> Result<Store> {
        let db = aide_sqlite::open(path, &migrations()).map_err(plain)?;
        let reader = aide_sqlite::open_reader(path).map_err(plain)?;
        let ckpt =
            aide_sqlite::start_checkpointer(path, &db, CHECKPOINT_EVERY, Some(Box::new(|d| M.checkpoint.observe(d))))
                .map_err(plain)?;
        static WAL: std::sync::Once = std::sync::Once::new();
        let mut wal = path.as_os_str().to_owned();
        wal.push("-wal");
        WAL.call_once(|| {
            aide_base::metrics::DEFAULT.gauge_fn("aide_machine_wal_bytes", move || {
                std::fs::metadata(&wal).map(|m| m.len() as i64).unwrap_or(0)
            })
        });
        let st = Store {
            path: path.to_path_buf(),
            w: Mutex::new(Some(WriterConn { db, work: WorkState::default() })),
            closed: AtomicBool::new(false),
            readers: Mutex::new(vec![reader]),
            ckpt: Mutex::new(Some(ckpt)),
            #[cfg(test)]
            batches: Mutex::new(()),
            work_seq_now: AtomicI64::new(0),
        };
        if let Err(e) = st.open_work().and_then(|()| st.name_by_folder()) {
            st.close();
            return Err(e);
        }
        Ok(st)
    }

    /// `Close`.
    pub fn close(&self) {
        if let Some(c) = self.ckpt.lock().unwrap().take() {
            c.close();
        }
        self.closed.store(true, Ordering::SeqCst);
        self.readers.lock().unwrap().clear();
        self.w.lock().unwrap().take();
    }

    /// The database's file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Runs f on the writer connection (Go's `db`) and what belongs to it.
    pub(crate) fn with_writer<T>(&self, f: impl FnOnce(&mut WriterConn) -> Result<T>) -> Result<T> {
        let mut g = self.w.lock().unwrap();
        match g.as_mut() {
            Some(w) => f(w),
            None => Err(closed()),
        }
    }

    /// Runs f on the writer connection.
    pub(crate) fn with_db<T>(&self, f: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> Result<T> {
        self.with_writer(|w| f(&mut w.db).map_err(sql))
    }

    /// Runs f on a reader (Go's `rdb`): one idle, or a new one.
    pub(crate) fn read<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(closed());
        }
        let c = self.readers.lock().unwrap().pop();
        let c = match c {
            Some(c) => c,
            None => aide_sqlite::open_reader(&self.path).map_err(plain)?,
        };
        let r = f(&c).map_err(sql);
        let mut idle = self.readers.lock().unwrap();
        if idle.len() < 8 && !self.closed.load(Ordering::SeqCst) {
            idle.push(c);
        }
        r
    }

    pub fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.read(|db| db.query_row_cached("SELECT value FROM kv WHERE key=?", [key], |r| bytes(r, 0)).optional())
    }

    pub fn set(&self, key: &str, v: &[u8]) -> Result<()> {
        self.with_db(|db| {
            db.execute_cached(
                "INSERT INTO kv(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![key, v],
            )
            .map(|_| ())
        })
    }

    /// `Delete`: removes key (none is no error).
    pub fn delete(&self, key: &str) -> Result<()> {
        self.with_db(|db| db.execute_cached("DELETE FROM kv WHERE key=?", [key]).map(|_| ()))
    }

    /// `deleteIf`: removes key while it still holds v, so a value set
    /// meanwhile stays.
    pub(crate) fn delete_if(&self, key: &str, v: &[u8]) -> Result<()> {
        self.with_db(|db| db.execute_cached("DELETE FROM kv WHERE key=? AND value=?", params![key, v]).map(|_| ()))
    }

    /// `WithPrefix`: every key that starts with prefix, and its value.
    pub fn with_prefix(&self, prefix: &str) -> Result<HashMap<String, Vec<u8>>> {
        self.read(|db| {
            let mut q =
                db.prepare_cached("SELECT key, value FROM kv WHERE key >= ?1 AND key < ?1 || char(0x10ffff)")?;
            let rows = q.query_map([prefix], |r| Ok((r.get::<_, String>(0)?, bytes(r, 1)?)))?;
            rows.collect()
        })
    }

    /// `GetProto`: false when there is none.
    pub fn get_proto<M: Message>(&self, key: &str, m: &mut M) -> Result<bool> {
        let Some(b) = self.get(key)? else { return Ok(false) };
        *m = M::decode_from_slice(&b).map_err(|e| plain(format!("proto: {e}")))?;
        Ok(true)
    }

    pub fn set_proto<M: Message>(&self, key: &str, m: &M) -> Result<()> {
        self.set(key, &m.encode_to_vec())
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        self.read(|db| {
            let mut q = db.prepare_cached(
                "SELECT project_id, path, default_base_ref, workspace, description, agents, name, dsh_preset, created_at FROM projects ORDER BY project_id",
            )?;
            let rows = q.query_map([], |r| {
                Ok(Project {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    default_base_ref: r.get(2)?,
                    workspace: EnumValue::from(r.get::<_, i32>(3)?),
                    description: r.get(4)?,
                    agents: split_agents(&r.get::<_, String>(5)?),
                    name: r.get(6)?,
                    dsh_preset: r.get(7)?,
                    created: r.get(8)?,
                })
            })?;
            rows.collect()
        })
    }

    /// `Project`: None when there is none. (Its `Created` is not read, as
    /// Go's is not.)
    pub fn project(&self, id: &str) -> Result<Option<Project>> {
        self.read(|db| {
            db.query_row_cached(
                "SELECT project_id, path, default_base_ref, workspace, description, agents, name, dsh_preset FROM projects WHERE project_id=?",
                [id],
                |r| {
                    Ok(Project {
                        id: r.get(0)?,
                        path: r.get(1)?,
                        default_base_ref: r.get(2)?,
                        workspace: EnumValue::from(r.get::<_, i32>(3)?),
                        description: r.get(4)?,
                        agents: split_agents(&r.get::<_, String>(5)?),
                        name: r.get(6)?,
                        dsh_preset: r.get(7)?,
                        created: 0,
                    })
                },
            )
            .optional()
        })
    }

    /// `PutProject`: its name is set when it is added; adding it again
    /// keeps the name it has.
    pub fn put_project(&self, p: &Project) -> Result<()> {
        self.with_db(|db| {
            db.execute(
                "INSERT INTO projects(project_id,path,default_base_ref,workspace,description,agents,name,created_at) VALUES(?,?,?,?,?,?,?,?)
		ON CONFLICT(project_id) DO UPDATE SET path=excluded.path, default_base_ref=excluded.default_base_ref, workspace=excluded.workspace, description=excluded.description, agents=excluded.agents",
                params![
                    p.id,
                    p.path,
                    p.default_base_ref,
                    p.workspace.to_i32(),
                    p.description,
                    join_agents(&p.agents),
                    p.name,
                    now_unix()
                ],
            )
            .map(|_| ())
        })
    }

    /// `SetProjectName`: names a project as the owner knows it; false: no
    /// such project.
    pub fn set_project_name(&self, id: &str, name: &str) -> Result<bool> {
        self.with_db(|db| db.execute("UPDATE projects SET name=? WHERE project_id=?", [name, id]).map(|n| n > 0))
    }

    /// `SetProjectDSHPreset`: false: no such project.
    pub fn set_project_dsh_preset(&self, id: &str, preset: &str) -> Result<bool> {
        self.with_db(|db| {
            db.execute("UPDATE projects SET dsh_preset=? WHERE project_id=?", [preset, id]).map(|n| n > 0)
        })
    }

    pub fn delete_project(&self, id: &str) -> Result<()> {
        self.with_db(|db| {
            db.execute("DELETE FROM kv WHERE key=?", [project_auto_allow_key(id)])?;
            db.execute("DELETE FROM projects WHERE project_id=?", [id]).map(|_| ())
        })
    }

    /// `Session`: None when there is none.
    pub fn session(&self, id: &str) -> Result<Option<SessionRow>> {
        self.read(|db| {
            db.query_row_cached(&format!("SELECT {SESSION_COLS} FROM sessions WHERE session_id=?"), [id], scan_session)
                .optional()
        })
    }

    /// `Sessions`: those that match where ("" for all), newest first.
    pub fn sessions(&self, where_: &str, args: &[&dyn ToSql]) -> Result<Vec<SessionRow>> {
        let mut q = format!("SELECT {SESSION_COLS} FROM sessions");
        if !where_.is_empty() {
            q += " WHERE ";
            q += where_;
        }
        q += " ORDER BY created_at DESC";
        self.read(|db| {
            let mut s = db.prepare(&q)?;
            let rows = s.query_map(args, scan_session)?;
            rows.collect()
        })
    }

    /// The sessions their agents know by an id of their own, by agent.
    pub fn refs_by_agent(&self) -> Result<HashMap<String, Vec<AgentRef>>> {
        let archived = SessionStatus::SESSION_STATUS_ARCHIVED as i32;
        self.read(|db| {
            let mut s = db.prepare_cached(
                "SELECT agent, session_id, provider_ref, status = ? FROM sessions WHERE provider_ref != '' ORDER BY created_at DESC",
            )?;
            let mut rows = s.query([archived])?;
            let mut out: HashMap<String, Vec<_>> = HashMap::new();
            while let Some(r) = rows.next()? {
                out.entry(r.get(0)?).or_default().push((r.get(1)?, r.get(2)?, r.get(3)?));
            }
            Ok(out)
        })
    }

    /// `SessionByProviderRef`: the session of agent with the agent's own id
    /// ref; "" when none.
    pub fn session_by_provider_ref(&self, agent: &str, r: &str) -> Result<String> {
        self.read(|db| {
            db.query_row(
                "SELECT session_id FROM sessions WHERE agent=? AND provider_ref=? ORDER BY created_at DESC LIMIT 1",
                [agent, r],
                |r| r.get::<_, String>(0),
            )
            .optional()
        })
        .map(Option::unwrap_or_default)
    }

    /// `ProviderRefs`: the agents' own ids of the stored sessions.
    pub fn provider_refs(&self) -> Result<std::collections::HashSet<String>> {
        self.read(|db| {
            let mut q = db.prepare("SELECT provider_ref FROM sessions WHERE provider_ref != ''")?;
            let rows = q.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect()
        })
    }

    /// `DeleteSession`: removes a session's record, events, turns and
    /// idempotency keys, and keeps who started it, where and with which
    /// agent in deleted_sessions (for the watchers that held it). Its work
    /// stays counted.
    pub fn delete_session(&self, r: &SessionRow) -> Result<()> {
        self.with_db(|db| {
            let tx = db.transaction()?;
            if r.side_of.is_empty() {
                // No watcher ever held a side chat.
                tx.execute_cached(
                    "INSERT OR REPLACE INTO deleted_sessions(session_id, project_id, agent, created_by, grant_id, deleted_at) VALUES(?,?,?,?,?,?)",
                    params![r.id, r.project_id, r.agent, r.created_by, r.grant_id, now_unix()],
                )?;
            }
            for table in ["sessions", "session_events", "turns", "idempotency", "tool_outputs", "sent_messages"] {
                tx.execute_cached(&format!("DELETE FROM {table} WHERE session_id=?"), [&r.id])?;
            }
            for key in [
                insights_key(&r.id),
                session_meta_key(&r.id),
                unsent_key(&r.id),
                asked_key(&r.id), // 工单 #239 S-L10
                fyi_key(&r.id),
                start_notes_key(&r.id),
            ] {
                tx.execute_cached("DELETE FROM kv WHERE key=?", [key])?;
            }
            tx.commit()
        })
    }

    /// `SessionPorts`: the first port of the session's block, the one it was
    /// given before or else the lowest free one, kept until ReleasePorts.
    pub fn session_ports(&self, id: &str) -> Result<i64> {
        self.with_writer(|w| {
            let tx = w.db.transaction().map_err(sql)?;
            if let Some(base) = tx
                .query_row("SELECT base FROM session_ports WHERE session_id=?", [id], |r| r.get::<_, i64>(0))
                .optional()
                .map_err(sql)?
            {
                return Ok(base);
            }
            let mut base = PORT_FIRST;
            {
                let mut q = tx.prepare("SELECT base FROM session_ports ORDER BY base").map_err(sql)?;
                let mut rows = q.query([]).map_err(sql)?;
                while let Some(r) = rows.next().map_err(sql)? {
                    let b: i64 = r.get(0).map_err(sql)?;
                    if b != base {
                        break;
                    }
                    base += PORT_BLOCK;
                }
            }
            if base >= PORT_FIRST + PORT_BLOCK * PORT_BLOCKS {
                return Err(plain(ERR_NO_PORTS));
            }
            tx.execute("INSERT INTO session_ports(session_id, base) VALUES(?,?)", params![id, base]).map_err(sql)?;
            tx.commit().map_err(sql)?;
            Ok(base)
        })
    }

    /// `ReleasePorts`: frees the session's port block for another session.
    pub fn release_ports(&self, id: &str) -> Result<()> {
        self.with_db(|db| db.execute("DELETE FROM session_ports WHERE session_id=?", [id]).map(|_| ()))
    }

    /// `DeletedSessionsSince`: what is kept of the sessions deleted at or
    /// after t (to the second).
    pub fn deleted_sessions_since(&self, t: SystemTime) -> Result<Vec<SessionRow>> {
        self.deleted("WHERE deleted_at >= ?", &[&unix(t)])
    }

    /// `DeletedSessions`: what is kept of the deleted sessions.
    pub fn deleted_sessions(&self) -> Result<Vec<SessionRow>> {
        self.deleted("", &[])
    }

    /// What is kept of session id, deleted.
    pub(crate) fn deleted_session(&self, id: &str) -> Result<Option<SessionRow>> {
        self.deleted("WHERE session_id = ?", &[&id]).map(|mut v| v.pop())
    }

    fn deleted(&self, where_: &str, args: &[&dyn ToSql]) -> Result<Vec<SessionRow>> {
        let q = format!("SELECT session_id, project_id, agent, created_by, grant_id FROM deleted_sessions {where_}");
        self.read(|db| {
            let mut s = db.prepare(q.trim_end())?;
            let rows = s.query_map(args, |r| {
                Ok(SessionRow {
                    id: r.get(0)?,
                    project_id: r.get(1)?,
                    agent: r.get(2)?,
                    created_by: r.get(3)?,
                    grant_id: r.get(4)?,
                    ..SessionRow::default()
                })
            })?;
            rows.collect()
        })
    }

    /// `EachSession`: calls f with each stored session that matches where
    /// (which may end with ORDER BY), until f returns false.
    pub fn each_session(&self, where_: &str, args: &[&dyn ToSql], mut f: impl FnMut(SessionRow) -> bool) -> Result<()> {
        let q = format!("SELECT {SESSION_COLS} FROM sessions WHERE {where_}");
        self.read(|db| {
            let mut s = db.prepare_cached(&q)?;
            let mut rows = s.query(args)?;
            while let Some(r) = rows.next()? {
                if !f(scan_session(r)?) {
                    break;
                }
            }
            Ok(())
        })
    }

    /// `WriteBatch`: persists events and the latest version of each session
    /// row in one transaction. Its statements can be run again.
    pub(crate) fn write_batch<L>(&self, ops: &[Box<WriteOp<L>>]) -> Result<()> {
        #[cfg(test)]
        let _held = self.batches.lock().unwrap();
        let begin = Instant::now();
        let committed = self.with_writer(|w| {
            let WriterConn { db, work } = w;
            let tx = db.transaction().map_err(sql)?;
            M.batch_begin.since(begin);
            let now = now_unix();
            let mut wt = WorkTx::new(work, &tx);
            let mut rows: Vec<&SessionRow> = Vec::new();
            {
                let mut ins = tx
                    .prepare_cached("INSERT OR REPLACE INTO session_events(session_id, seq, payload) VALUES(?,?,?)")
                    .map_err(sql)?;
                for op in ops {
                    if let Some(m) = &op.merge {
                        record_merge(&tx, m).map_err(sql)?;
                        wt.merge(m)?;
                    }
                    if op.work_tick != 0 {
                        wt.tick(op.work_tick)?;
                    }
                    if let Some(t) = &op.turn {
                        tx.execute_cached(
                            "INSERT OR REPLACE INTO turns(session_id, turn, commit_sha) VALUES(?,?,?)",
                            params![t.session_id, t.turn, t.commit],
                        )
                        .map_err(sql)?;
                    }
                    if let Some(t) = &op.drop_turns {
                        tx.execute_cached(
                            "DELETE FROM turns WHERE session_id=? AND turn>?",
                            params![t.session_id, t.turn],
                        )
                        .map_err(sql)?;
                    }
                    if let Some(k) = &op.idem {
                        tx.execute_cached(
                            "INSERT OR REPLACE INTO idempotency(client_id,key,session_id,created_at) VALUES(?,?,?,?)",
                            params![k.client_id, k.key, k.session_id, now],
                        )
                        .map_err(sql)?;
                    }
                    if let Some(ev) = &op.ev {
                        ins.execute(params![op.session_id, ev.seq as i64, ev.encode_to_vec()]).map_err(sql)?;
                        match &op.who {
                            Some(who) if op.side => wt.side_event(who, ev)?,
                            who => wt.event(&op.session_id, who.as_ref(), ev)?,
                        }
                        if !op.output.is_empty() {
                            put_tool_output(&tx, &op.session_id, &call_id_of(ev), &op.output).map_err(sql)?;
                        }
                    }
                    if let Some(r) = &op.row {
                        match rows.iter().position(|x| x.id == r.id) {
                            Some(i) => rows[i] = r,
                            None => rows.push(r),
                        }
                        wt.state(r)?;
                    }
                }
            }
            for r in rows {
                put_session(&tx, r).map_err(sql)?;
            }
            wt.finish()?;
            let done = wt.into_done();
            let commit = Instant::now();
            tx.commit().map_err(sql)?;
            M.batch_commit.since(commit);
            done.apply(work);
            Ok(work.seq)
        })?;
        self.work_seq_now.store(committed, Ordering::SeqCst);
        Ok(())
    }

    /// `AppendEvent`.
    pub fn append_event(&self, session_id: &str, e: &SessionEvent) -> Result<()> {
        self.with_db(|db| {
            db.execute_cached(
                "INSERT INTO session_events(session_id, seq, payload) VALUES(?,?,?)",
                params![session_id, e.seq as i64, e.encode_to_vec()],
            )
            .map(|_| ())
        })
    }

    /// `Events`: up to limit events after after_seq, in order.
    pub fn events(&self, session_id: &str, after_seq: u64, limit: i64) -> Result<Vec<SessionEvent>> {
        let payloads = self.read(|db| {
            let mut q = db.prepare_cached(
                "SELECT payload FROM session_events WHERE session_id=? AND seq>? ORDER BY seq LIMIT ?",
            )?;
            let rows = q.query_map(params![session_id, after_seq as i64, limit], |r| bytes(r, 0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })?;
        payloads.iter().map(|b| decode_event(b)).collect()
    }

    /// `EventPage`: up to limit events, oldest first: those right after
    /// after_seq when it is set, else those right before before_seq (0: the
    /// latest); and whether there are more before and after them.
    pub fn event_page(
        &self,
        session_id: &str,
        after_seq: u64,
        before_seq: u64,
        limit: i64,
    ) -> Result<(Vec<SessionEvent>, bool, bool)> {
        let exists = |cond: &str, seq: u64| -> Result<bool> {
            self.read(|db| {
                db.query_row_cached(
                    &format!("SELECT 1 FROM session_events WHERE session_id=? AND {cond} LIMIT 1"),
                    params![session_id, seq as i64],
                    |_| Ok(()),
                )
                .optional()
                .map(|o| o.is_some())
            })
        };
        if after_seq > 0 {
            let mut evs = self.events(session_id, after_seq, limit + 1)?;
            let more_after = evs.len() as i64 > limit;
            if more_after {
                evs.truncate(limit.max(0) as usize);
            }
            let more_before = exists("seq<=?", after_seq)?;
            return Ok((evs, more_before, more_after));
        }
        let upper = if before_seq == 0 { i64::MAX } else { before_seq as i64 };
        let payloads = self.read(|db| {
            let mut q = db.prepare_cached(
                "SELECT payload FROM session_events WHERE session_id=? AND seq<? ORDER BY seq DESC LIMIT ?",
            )?;
            let rows = q.query_map(params![session_id, upper, limit + 1], |r| bytes(r, 0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })?;
        let mut evs = payloads.iter().map(|b| decode_event(b)).collect::<Result<Vec<_>>>()?;
        let more_before = evs.len() as i64 > limit;
        if more_before {
            evs.truncate(limit.max(0) as usize);
        }
        evs.reverse();
        let more_after = if before_seq > 0 { exists("seq>=?", before_seq)? } else { false };
        Ok((evs, more_before, more_after))
    }

    /// `MaxSeq`.
    pub fn max_seq(&self, session_id: &str) -> Result<u64> {
        self.read(|db| {
            db.query_row_cached("SELECT max(seq) FROM session_events WHERE session_id=?", [session_id], |r| {
                r.get::<_, Option<i64>>(0)
            })
        })
        .map(|n| n.unwrap_or(0) as u64)
    }

    /// `TurnCommit`: "" when none is recorded.
    pub fn turn_commit(&self, session_id: &str, turn: u32) -> Result<String> {
        self.read(|db| {
            db.query_row_cached(
                "SELECT commit_sha FROM turns WHERE session_id=? AND turn=?",
                params![session_id, turn],
                |r| r.get::<_, String>(0),
            )
            .optional()
        })
        .map(Option::unwrap_or_default)
    }

    /// `TurnCommits`: the snapshots recorded for the session's turns, in
    /// order.
    pub fn turn_commits(&self, session_id: &str) -> Result<Vec<String>> {
        self.read(|db| {
            let mut q =
                db.prepare_cached("SELECT commit_sha FROM turns WHERE session_id=? AND commit_sha<>'' ORDER BY turn")?;
            let rows = q.query_map([session_id], |r| r.get::<_, String>(0))?;
            rows.collect()
        })
    }

    /// `Idempotent`: the session a client's key started in the last day;
    /// "" when none.
    pub fn idempotent(&self, client_id: &str, key: &str) -> Result<String> {
        self.read(|db| {
            db.query_row_cached(
                "SELECT session_id FROM idempotency WHERE client_id=? AND key=? AND created_at>?",
                params![client_id, key, now_unix() - 24 * 3600],
                |r| r.get::<_, String>(0),
            )
            .optional()
        })
        .map(Option::unwrap_or_default)
    }

    /// `ReserveSentMessage`: records a client_message_id for weak-network
    /// resend deduplication (工单 #115); true when the same client already
    /// delivered this message to the session.
    pub fn reserve_sent_message(
        &self,
        client_id: &str,
        session_id: &str,
        client_msg_id: &str,
        client_seq: u64,
    ) -> Result<bool> {
        if client_msg_id.is_empty() {
            return Ok(false);
        }
        self.with_db(|db| {
            db.execute_cached(
                "INSERT OR IGNORE INTO sent_messages(client_id, session_id, client_message_id, client_seq, created_at) VALUES(?,?,?,?,?)",
                params![client_id, session_id, client_msg_id, client_seq as i64, now_unix()],
            )
            .map(|n| n == 0)
        })
    }

    /// `ForgetSentMessage`: removes a reserved client_message_id if delivery
    /// failed before the session accepted the message.
    pub fn forget_sent_message(&self, client_id: &str, session_id: &str, client_msg_id: &str) {
        if client_msg_id.is_empty() {
            return;
        }
        let _ = self.with_db(|db| {
            db.execute_cached(
                "DELETE FROM sent_messages WHERE client_id=? AND session_id=? AND client_message_id=?",
                [client_id, session_id, client_msg_id],
            )
        });
    }

    /// `SeeGrantVersion`: records v and returns the highest version seen.
    pub fn see_grant_version(&self, grant_id: &str, v: u64) -> Result<u64> {
        self.with_db(|db| {
            db.execute_cached(
                "INSERT INTO grants_seen(grant_id,version) VALUES(?,?)
		ON CONFLICT(grant_id) DO UPDATE SET version=max(version, excluded.version)",
                params![grant_id, v as i64],
            )?;
            db.query_row_cached("SELECT version FROM grants_seen WHERE grant_id=?", [grant_id], |r| r.get::<_, i64>(0))
                .map(|n| n as u64)
        })
    }

    /// `ToolOutput`: a tool's whole output as kept beside its event, and its
    /// size, decompressed as it is read; None when none is (its event holds
    /// it whole).
    pub fn tool_output(&self, session_id: &str, call_id: &str) -> Result<Option<(u64, Box<dyn Read + Send>)>> {
        let row = self.read(|db| {
            db.query_row_cached(
                "SELECT size, data FROM tool_outputs WHERE session_id=? AND call_id=?",
                [session_id, call_id],
                |r| Ok((r.get::<_, i64>(0)?, bytes(r, 1)?)),
            )
            .optional()
        })?;
        Ok(row.map(|(size, data)| {
            let r: Box<dyn Read + Send> = Box::new(flate2::read::DeflateDecoder::new(std::io::Cursor::new(data)));
            (size as u64, r)
        }))
    }

    /// `ImportEvents`: stores events another machine sent of a session
    /// (Continue On, 工单 #250) under id, numbered as they came.
    pub fn import_events(&self, id: &str, evs: &[SessionEvent]) -> Result<()> {
        self.with_db(|db| {
            let tx = db.transaction()?;
            for e in evs {
                tx.execute_cached(
                    "INSERT OR REPLACE INTO session_events(session_id, seq, payload) VALUES(?,?,?)",
                    params![id, e.seq as i64, e.encode_to_vec()],
                )?;
            }
            tx.commit()
        })
    }

    /// `DropEvents`: forgets what ImportEvents stored of a session never made.
    pub fn drop_events(&self, id: &str) -> Result<()> {
        self.with_db(|db| db.execute("DELETE FROM session_events WHERE session_id=?", [id]).map(|_| ()))
    }

    /// `CountEvents`: how many events the session has up to seq.
    pub fn count_events(&self, id: &str, up_to: u64) -> Result<u64> {
        self.read(|db| {
            db.query_row_cached(
                "SELECT COUNT(*) FROM session_events WHERE session_id=? AND seq<=?",
                params![id, up_to as i64],
                |r| r.get::<_, i64>(0),
            )
        })
        .map(|n| n as u64)
    }

    /// `PutTurn`: records the snapshot commit of a session's turn.
    pub fn put_turn(&self, id: &str, turn: u32, commit: &str) -> Result<()> {
        self.with_db(|db| {
            db.execute(
                "INSERT OR REPLACE INTO turns(session_id, turn, commit_sha) VALUES(?,?,?)",
                params![id, turn, commit],
            )
            .map(|_| ())
        })
    }

    /// `MergedInto`: the project that project id was
    /// merged into (工单 #298), when id is no project here itself; ""
    /// otherwise.
    pub fn merged_into(&self, id: &str) -> Result<String> {
        if id.is_empty() {
            return Ok(String::new());
        }
        self.read(|db| {
            db.query_row_cached(
                "SELECT to_id FROM project_merges WHERE from_id=? AND NOT EXISTS (SELECT 1 FROM projects WHERE project_id=?)",
                [id, id],
                |r| r.get::<_, String>(0),
            )
            .optional()
        })
        .map(Option::unwrap_or_default)
    }

    /// `MergedProjects`: for each project, the ids of those merged into it.
    pub fn merged_projects(&self) -> Result<HashMap<String, Vec<String>>> {
        let pairs = self.read(|db| {
            let mut q = db.prepare_cached("SELECT from_id, to_id FROM project_merges ORDER BY merged_at, from_id")?;
            let rows = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })?;
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for (from, to) in pairs {
            out.entry(to).or_default().push(from);
        }
        Ok(out)
    }

    /// `MoveProjectSessions`: has the stored and deleted sessions of
    /// projects from be of project to. (A session's row, stored again,
    /// keeps the project it has stored: put_session never changes it.)
    pub fn move_project_sessions(&self, from: &[String], to: &str) -> Result<()> {
        self.with_db(|db| {
            let tx = db.transaction()?;
            for id in from {
                for t in ["sessions", "deleted_sessions"] {
                    tx.execute(&format!("UPDATE {t} SET project_id=? WHERE project_id=?"), [to, id])?;
                }
            }
            tx.commit()
        })
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.close();
    }
}

fn call_id_of(ev: &SessionEvent) -> String {
    use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
    match &ev.kind {
        Some(Kind::ToolResult(r)) => r.call_id.clone(),
        _ => String::new(),
    }
}

pub(crate) fn decode_event(b: &[u8]) -> Result<SessionEvent> {
    SessionEvent::decode_from_slice(b).map_err(|e| plain(format!("proto: {e}")))
}

/// `merges`: project_merges, read as the counts open.
pub(crate) fn merges(db: &Connection) -> rusqlite::Result<HashMap<String, String>> {
    let mut q = db.prepare("SELECT from_id, to_id FROM project_merges")?;
    let rows = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    rows.collect()
}

/// `projectMerge`: projects from were merged into project
/// to (a writer op).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectMerge {
    pub from: Vec<String>,
    pub to: String,
}

/// `recordMerge`: keeps, in tx, that projects from were merged into to: a
/// project merged into one of them before is now merged into to.
pub(crate) fn record_merge(tx: &Connection, m: &ProjectMerge) -> rusqlite::Result<()> {
    let now = now_unix();
    for id in &m.from {
        tx.execute("UPDATE project_merges SET to_id=? WHERE to_id=?", [&m.to, id])?;
        tx.execute(
            "INSERT INTO project_merges(from_id, to_id, merged_at) VALUES(?,?,?)
			ON CONFLICT(from_id) DO UPDATE SET to_id=excluded.to_id, merged_at=excluded.merged_at",
            params![id, m.to, now],
        )?;
    }
    tx.execute("DELETE FROM project_merges WHERE from_id=?", [&m.to])?;
    Ok(())
}

/// `putToolOutput`: keeps a tool's whole output, compressed, beside its
/// event (docs/state-sync.md §3.5). Raw DEFLATE, as Go's compress/flate.
fn put_tool_output(tx: &Connection, session_id: &str, call_id: &str, output: &str) -> rusqlite::Result<()> {
    let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = z.write_all(output.as_bytes());
    let data = z.finish().unwrap_or_default();
    tx.execute_cached(
        "INSERT OR REPLACE INTO tool_outputs(session_id, call_id, size, data) VALUES(?,?,?,?)",
        params![session_id, call_id, output.len() as i64, data],
    )
    .map(|_| ())
}

/// A session's ports (docs/cli.md "Ports for dev servers"): PORT_BLOCKS
/// blocks of PORT_BLOCK ports from PORT_FIRST, that is 20000-26999, above
/// the usual development ports (3000, 5173, 8080...) and below every
/// system's ephemeral range (Linux 32768+, macOS and Windows 49152+).
pub(crate) const PORT_FIRST: i64 = 20000;
pub(crate) const PORT_BLOCK: i64 = 10;
pub(crate) const PORT_BLOCKS: i64 = 700;

/// `errNoPorts`.
pub(crate) const ERR_NO_PORTS: &str = "every port block is taken";

/// The kv keys a session's deletion forgets, each named where the Go code
/// names it.
pub(crate) fn insights_key(id: &str) -> String {
    format!("insights/{id}")
}
pub(crate) fn session_meta_key(id: &str) -> String {
    format!("session_meta/{id}")
}
pub(crate) fn project_auto_allow_key(id: &str) -> String {
    format!("project_auto_allow/{id}")
}
pub(crate) fn asked_key(id: &str) -> String {
    format!("asked/{id}")
}
pub(crate) fn fyi_key(id: &str) -> String {
    format!("fyi/{id}")
}
pub(crate) fn start_notes_key(id: &str) -> String {
    format!("startnotes/{id}")
}
pub(crate) fn unsent_key(id: &str) -> String {
    format!("unsent/{id}")
}

/// `Project`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Project {
    pub id: String,
    pub path: String,
    pub default_base_ref: String,
    pub workspace: EnumValue<Workspace>,
    pub description: String,
    /// The coding agents that may work in it; empty: all.
    pub agents: Vec<String>,
    /// What the owner calls it (SetProjectName); empty: its id.
    pub name: String,
    /// The DSH permission preset its DSH sessions start with when none is
    /// chosen for the session (SetProjectPermission); empty: DSH's own
    /// configuration. Antigravity's sessions take it too where Antigravity
    /// has a mode of that name.
    pub dsh_preset: String,
    /// When it was added (Unix seconds): of two projects that are one
    /// folder, the older is kept (工单 #297).
    pub created: i64,
}

impl Project {
    /// `InPlace`: sessions work directly in the project directory.
    pub fn in_place(&self) -> bool {
        self.workspace == Workspace::WORKSPACE_IN_PLACE
    }

    /// `AllowsAgent`: the coding agent may work in the project.
    pub fn allows_agent(&self, agent: &str) -> bool {
        self.agents.is_empty() || self.agents.iter().any(|a| a == agent)
    }
}

/// The agents column: names joined by commas ("" for all).
pub(crate) fn join_agents(a: &[String]) -> String {
    a.join(",")
}

pub(crate) fn split_agents(s: &str) -> Vec<String> {
    if s.is_empty() { Vec::new() } else { s.split(',').map(str::to_string).collect() }
}

/// `sessionRow`: the persisted part of a session, and what its live session
/// keeps beside it.
#[derive(Clone, Debug)]
pub struct SessionRow {
    pub id: String,
    pub project_id: String,
    pub agent: String,
    pub status: EnumValue<SessionStatus>,
    pub created_by: String,
    pub grant_id: String,
    pub model: String,
    pub provider_ref: String,
    /// Effort, speed and mode (ACP agents) are fixed when the session
    /// starts, like model.
    pub effort: String,
    pub speed: EnumValue<AgentSpeed>,
    pub mode: String,
    pub base_commit: String,
    pub branch: String,
    /// The directory the agent works in: its own worktree, or the project
    /// directory itself for an in-place session.
    pub worktree: String,
    pub workspace: EnumValue<Workspace>,
    /// In seconds; -1: the default, 0: nobody answers.
    pub question_timeout: i64,
    pub pgid: i64,
    pub progress: SessionProgress,
    pub error: String,
    /// When the leader of pgid, the agent's process group, started
    /// (provider.ProcStart; 0: unknown), so that recovery kills only that
    /// agent (工单 #239 S-01).
    pub pgid_start: i64,
    /// The session it is a side chat beside ("": it is none).
    pub side_of: String,
    /// The agent's full reply in the last turn that finished.
    pub result: String,
    /// The work its agent process leaves running in the background now
    /// (工单 #276): while that process runs, never stored.
    pub background: Vec<String>,
    /// The running turn's steer and the messages waiting for the next one
    /// (工单 #302): kept with the live session, never stored here.
    pub steer: EnumValue<SteerSupport>,
    pub queued: Vec<QueuedMessage>,
    /// For lists: the one it was started with, else the first line of the
    /// starting prompt, until it is renamed or its agent names it.
    pub title: String,
    pub created_at: SystemTime,
    pub updated_at: SystemTime,
    /// The creator's own conversation, where its news and the session's
    /// messages to it go (docs/agent-messages.md §7.3).
    pub conversation: String,
    /// What the agent said it runs with when it last started, as far as it
    /// says.
    pub agent_model: String,
    pub agent_effort: String,
    /// The GitHub repository ("owner/repo") the session was started in,
    /// what its clone fetches, and the branch its worktree starts from;
    /// "" for a project's session.
    pub repo: String,
    pub repo_url: String,
    pub repo_branch: String,
    /// What the owner has seen of it (MarkSessionSeen). A session from
    /// before seen was kept reads as seen up to its turns then.
    pub seen: SessionSeen,
    /// The agent's account it runs with, fixed when it starts (工单 #191):
    /// "" the system default.
    pub account: String,
    /// Auxiliary per-session state kept in kv ("session_meta/<id>").
    pub meta_loaded: bool,
    pub meta: crate::sessionmeta::SessionMeta,
    /// This write records only what the owner saw, which is not activity:
    /// updated_at stays, so lists keep their order (MarkSeen).
    pub seen_only: bool,
}

impl Default for SessionRow {
    fn default() -> Self {
        SessionRow {
            id: String::new(),
            project_id: String::new(),
            agent: String::new(),
            status: EnumValue::default(),
            created_by: String::new(),
            grant_id: String::new(),
            model: String::new(),
            provider_ref: String::new(),
            effort: String::new(),
            speed: EnumValue::default(),
            mode: String::new(),
            base_commit: String::new(),
            branch: String::new(),
            worktree: String::new(),
            workspace: EnumValue::default(),
            question_timeout: 0,
            pgid: 0,
            progress: SessionProgress::default(),
            error: String::new(),
            pgid_start: 0,
            side_of: String::new(),
            result: String::new(),
            background: Vec::new(),
            steer: EnumValue::default(),
            queued: Vec::new(),
            title: String::new(),
            created_at: go_zero_time(),
            updated_at: go_zero_time(),
            conversation: String::new(),
            agent_model: String::new(),
            agent_effort: String::new(),
            repo: String::new(),
            repo_url: String::new(),
            repo_branch: String::new(),
            seen: SessionSeen::default(),
            account: String::new(),
            meta_loaded: false,
            meta: Default::default(),
            seen_only: false,
        }
    }
}

/// `sessionCols`.
pub(crate) const SESSION_COLS: &str = "session_id, project_id, agent, status, created_by, grant_id, model, provider_ref, base_commit, branch, worktree, workspace, question_timeout, pgid, progress, error, result, title, created_at, updated_at, effort, speed, conversation, agent_model, agent_effort, repo, repo_url, repo_branch, mode, seen_turns, seen_question, seen_present, account, pgid_start, side_of";

/// `putSession`: stamps r updated now, unless it records only what the
/// owner saw.
pub(crate) fn put_session(db: &Connection, r: &SessionRow) -> rusqlite::Result<()> {
    let updated = if r.seen_only { r.updated_at } else { SystemTime::now() };
    db.execute_cached(
        &format!(
            "INSERT INTO sessions({SESSION_COLS}) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
		ON CONFLICT(session_id) DO UPDATE SET status=excluded.status, model=excluded.model, provider_ref=excluded.provider_ref,
		base_commit=excluded.base_commit, branch=excluded.branch, worktree=excluded.worktree, pgid=excluded.pgid, pgid_start=excluded.pgid_start,
		progress=excluded.progress, error=excluded.error, result=excluded.result, title=excluded.title, updated_at=excluded.updated_at,
		effort=excluded.effort, speed=excluded.speed, mode=excluded.mode, account=excluded.account,
		agent_model=excluded.agent_model, agent_effort=excluded.agent_effort,
		seen_turns=excluded.seen_turns, seen_question=excluded.seen_question, seen_present=excluded.seen_present"
        ),
        params![
            r.id,
            r.project_id,
            r.agent,
            r.status.to_i32(),
            r.created_by,
            r.grant_id,
            r.model,
            r.provider_ref,
            r.base_commit,
            r.branch,
            r.worktree,
            r.workspace.to_i32(),
            r.question_timeout,
            r.pgid,
            r.progress.encode_to_vec(),
            r.error,
            r.result,
            r.title,
            unix(r.created_at),
            unix(updated),
            r.effort,
            r.speed.to_i32(),
            r.conversation,
            r.agent_model,
            r.agent_effort,
            r.repo,
            r.repo_url,
            r.repo_branch,
            r.mode,
            i64::from(r.seen.turns),
            r.seen.question_id,
            r.seen.question_present,
            r.account,
            r.pgid_start,
            r.side_of,
        ],
    )
    .map(|_| ())
}

/// `scanSession`.
pub(crate) fn scan_session(r: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRow> {
    let prog: Option<Vec<u8>> = r.get(14)?;
    let progress = SessionProgress::decode_from_slice(prog.as_deref().unwrap_or_default()).unwrap_or_default();
    let mut seen_turns: i64 = r.get(29)?;
    if seen_turns < 0 {
        // stored before seen was kept
        seen_turns = i64::from(progress.turn_count);
    }
    let seen = SessionSeen {
        turns: seen_turns as u32,
        question_id: r.get(30)?,
        question_present: r.get(31)?,
        ..Default::default()
    };
    Ok(SessionRow {
        id: r.get(0)?,
        project_id: r.get(1)?,
        agent: r.get(2)?,
        status: EnumValue::from(r.get::<_, i32>(3)?),
        created_by: r.get(4)?,
        grant_id: r.get(5)?,
        model: r.get(6)?,
        provider_ref: r.get(7)?,
        base_commit: r.get(8)?,
        branch: r.get(9)?,
        worktree: r.get(10)?,
        workspace: EnumValue::from(r.get::<_, i32>(11)?),
        question_timeout: r.get(12)?,
        pgid: r.get(13)?,
        progress,
        error: r.get(15)?,
        result: r.get(16)?,
        title: r.get(17)?,
        created_at: from_unix(r.get(18)?),
        updated_at: from_unix(r.get(19)?),
        effort: r.get(20)?,
        speed: EnumValue::from(r.get::<_, i32>(21)?),
        conversation: r.get(22)?,
        agent_model: r.get(23)?,
        agent_effort: r.get(24)?,
        repo: r.get(25)?,
        repo_url: r.get(26)?,
        repo_branch: r.get(27)?,
        mode: r.get(28)?,
        seen,
        account: r.get(32)?,
        pgid_start: r.get(33)?,
        side_of: r.get(34)?,
        ..SessionRow::default()
    })
}

#[cfg(test)]
mod tests;
