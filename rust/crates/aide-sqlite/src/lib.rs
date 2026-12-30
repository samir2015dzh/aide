//! SQLite databases opened as the Go code opens them
//! (the same pragmas, on every connection), with its ordered migrations
//! counted in `user_version`, and the checkpointer that keeps the WAL out
//! of the writer's commits. Every Rust store opens its database here, so a
//! database either side made is one the other opens.

use std::fmt;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use rusqlite;
use rusqlite::{Connection, OptionalExtension, Params, Row};

/// What failed: Go's words where it has its own (a migration's), else
/// SQLite's or the file system's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error(e.to_string())
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Marks a migration `add_column` wrote (`addColumnPrefix`).
const ADD_COLUMN_PREFIX: &str = "-- aide:add-column\n";

/// `AddColumn`: a migration that adds a column to a table unless the table
/// has it already. SQLite's ALTER TABLE ADD COLUMN has no IF NOT EXISTS; a
/// database a migration's order left with the column (工单 #198) must not
/// fail on it.
pub fn add_column(table: &str, column: &str, decl: &str) -> String {
    format!("{ADD_COLUMN_PREFIX}{table}\n{column}\n{decl}")
}

/// `apply`: runs one migration in tx.
fn apply(tx: &rusqlite::Transaction<'_>, m: &str) -> Result<()> {
    let Some(rest) = m.strip_prefix(ADD_COLUMN_PREFIX) else {
        tx.execute_batch(m)?;
        return Ok(());
    };
    let parts: Vec<&str> = rest.splitn(3, '\n').collect();
    let [table, column, decl] = parts[..] else { return Err(Error("malformed AddColumn migration".into())) };
    let n: i64 =
        tx.query_row("SELECT count(*) FROM pragma_table_info(?) WHERE name = ?", [table, column], |r| r.get(0))?;
    if n > 0 {
        return Ok(());
    }
    tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
    Ok(())
}

/// `firstLine`: a migration's first line of SQL, to name it in an error.
fn first_line(m: &str) -> String {
    if let Some(rest) = m.strip_prefix(ADD_COLUMN_PREFIX) {
        return format!("add column {}", rest.splitn(3, '\n').take(2).collect::<Vec<_>>().join("."));
    }
    m.split('\n').map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string()
}

/// `os.MkdirAll(dir, 0o700)`: the folders it makes are the owner's alone
/// (as the umask lets them be); one already there is left as it is.
fn make_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// `Open`: opens (creating if needed) the database at path and applies the
/// migrations whose index is above the stored user_version, each in its
/// own transaction.
///
/// The stored user_version counts the migrations applied, so migrations are
/// only ever appended: one inserted before others released shifts them, and a
/// database already past it runs a migration it has applied (工单 #198).
///
/// Go's pool for the writer is one connection; here it is that connection.
pub fn open<S: AsRef<str>>(path: &Path, migrations: &[S]) -> Result<Connection> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        make_dir(dir)?;
    }
    let mut db = Connection::open(path)?;
    // The DSN's pragmas, in its order.
    db.busy_timeout(Duration::from_millis(5000))?;
    db.set_prepared_statement_cache_capacity(STATEMENTS);
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "foreign_keys", 1)?;
    db.pragma_update(None, "synchronous", "NORMAL")?;
    let v: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let total = migrations.len();
    for (i, m) in migrations.iter().enumerate().skip(v.max(0) as usize) {
        let m = m.as_ref();
        let tx = db.transaction()?;
        apply(&tx, m)
            .map_err(|e| Error(format!("migration {} (database at {v} of {total}; {}): {e}", i + 1, first_line(m))))?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    Ok(db)
}

/// `OpenReader`: a read-only connection to a database that `open` already
/// created. In WAL mode it reads concurrently with the single writer
/// connection instead of queueing behind its transactions. (Go keeps a pool
/// of them, one a CPU; a caller that wants several opens several.)
pub fn open_reader(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_millis(5000))?;
    db.set_prepared_statement_cache_capacity(STATEMENTS);
    db.pragma_update(None, "query_only", 1)?;
    db.pragma_update(None, "foreign_keys", 1)?;
    Ok(db)
}

/// How many statements a connection keeps compiled: all that a store runs
/// often.
const STATEMENTS: usize = 64;

/// Statements that run often, compiled once a connection: compiling one
/// takes longer than running it.
pub trait Cached {
    /// `Connection::execute`.
    fn execute_cached(&self, sql: &str, params: impl Params) -> rusqlite::Result<usize>;
    /// `Connection::query_row`.
    fn query_row_cached<T>(
        &self,
        sql: &str,
        params: impl Params,
        f: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<T>;
}

impl Cached for Connection {
    fn execute_cached(&self, sql: &str, params: impl Params) -> rusqlite::Result<usize> {
        self.prepare_cached(sql)?.execute(params)
    }

    fn query_row_cached<T>(
        &self,
        sql: &str,
        params: impl Params,
        f: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<T> {
        self.prepare_cached(sql)?.query_row(params, f)
    }
}

/// Past it the checkpointer runs RESTART, and journal_size_limit trims the
/// WAL to it (`walLimit`).
pub const WAL_LIMIT: u64 = 64 << 20;

/// `idleCheckpoint`: the longest wait between checkpoints of a database
/// that nothing writes; the first write after it waits at most that long
/// for its checkpoint, the WAL keeping it meanwhile.
pub const IDLE_CHECKPOINT: Duration = Duration::from_secs(10);

/// `Checkpointer`: moves WAL content into the database file from its own
/// connection, so that the writer never does it inside a commit (SQLite's
/// automatic checkpoint runs in the committing connection).
///
/// PASSIVE checkpoints never block anyone, but while readers keep coming
/// they never let the WAL wrap around, so under a steady event stream it
/// grew to 3.7 GB and I/O on it stalled the writer for over a minute. Past
/// `WAL_LIMIT` the checkpointer therefore runs RESTART, which waits briefly
/// for readers and makes the next commit start the WAL from the
/// beginning; journal_size_limit then trims the file.
pub struct Checkpointer {
    stop: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

/// What the checkpointer reports, each checkpoint: how long it took.
pub type Observe = Box<dyn Fn(Duration) + Send>;

/// `walStamp`: bytes 12..24 of the WAL header (checkpoint sequence number
/// plus salt-1 and salt-2). SQLite changes these whenever a new write
/// restarts the WAL from frame 1 after a full checkpoint, so two
/// consecutive cycles with identical frame counts are never mistaken for
/// idle (工单 #253).
fn wal_stamp(wal: &Path) -> [u8; 12] {
    use std::io::{Read, Seek, SeekFrom};
    let mut b = [0u8; 12];
    if let Ok(mut f) = std::fs::File::open(wal)
        && f.seek(SeekFrom::Start(12)).is_ok()
    {
        // As ReadAt: what is there of the 12 bytes.
        let mut n = 0;
        while n < b.len() {
            match f.read(&mut b[n..]) {
                Ok(0) | Err(_) => break,
                Ok(k) => n += k,
            }
        }
    }
    b
}

fn wal_path(path: &Path) -> std::path::PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push("-wal");
    p.into()
}

/// `StartCheckpointer`: turns off automatic checkpoints on writer and
/// checkpoints path every interval; observe, if set, gets each duration.
pub fn start_checkpointer(
    path: &Path,
    writer: &Connection,
    interval: Duration,
    observe: Option<Observe>,
) -> Result<Checkpointer> {
    writer.pragma_update(None, "wal_autocheckpoint", 0)?;
    writer.pragma_update(None, "journal_size_limit", WAL_LIMIT as i64)?;
    // RESTART holds the writer's lock while it waits for readers, for as
    // long as its busy_timeout, twice: well within the writer's own 5 s,
    // or a write meanwhile fails with SQLITE_BUSY (工单 #239 I-L09).
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_millis(1000))?;
    let stop = Arc::new((Mutex::new(false), Condvar::new()));
    let wal = wal_path(path);
    let thread = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let checkpoint = |mode: &str| {
                db.query_row(&format!("PRAGMA wal_checkpoint({mode})"), [], |r| {
                    Ok((r.get::<_, i64>(0)?, [r.get::<_, i64>(1)?, r.get::<_, i64>(2)?]))
                })
                .optional()
            };
            // Idle (no frame written since the last look), it looks less and
            // less often, up to IDLE_CHECKPOINT: a daemon that waits wakes for
            // it a few times a minute, not five times a second
            // (docs/resident.md §4).
            let mut wait = interval;
            let mut last = [0i64; 2];
            let mut last_stamp = [0u8; 12];
            loop {
                {
                    let (m, cv) = &*stop;
                    let deadline = Instant::now() + wait;
                    let mut stopped = m.lock().unwrap_or_else(|e| e.into_inner());
                    while !*stopped {
                        let now = Instant::now();
                        if now >= deadline {
                            break;
                        }
                        stopped = cv.wait_timeout(stopped, deadline - now).unwrap_or_else(|e| e.into_inner()).0;
                    }
                    if *stopped {
                        let _ = checkpoint("TRUNCATE");
                        return;
                    }
                }
                let mode =
                    if std::fs::metadata(&wal).is_ok_and(|m| m.len() > WAL_LIMIT) { "RESTART" } else { "PASSIVE" };
                let start = Instant::now();
                let r = checkpoint(mode);
                let stamp = wal_stamp(&wal);
                if let Some(f) = &observe {
                    f(start.elapsed());
                }
                let (ok, frames) = match r {
                    Ok(Some((busy, frames))) => (busy == 0, frames),
                    _ => (false, [0, 0]),
                };
                if ok && frames == last && stamp == last_stamp && frames[0] == frames[1] {
                    wait = (2 * wait).min(interval.max(IDLE_CHECKPOINT));
                } else {
                    wait = interval;
                }
                last = frames;
                last_stamp = stamp;
            }
        })
    };
    Ok(Checkpointer { stop, thread: Some(thread) })
}

impl Checkpointer {
    /// `Close`: runs a final checkpoint (call it before closing the writer).
    pub fn close(mut self) {
        self.finish();
    }

    fn finish(&mut self) {
        if let Some(t) = self.thread.take() {
            let (m, cv) = &*self.stop;
            *m.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
            let _ = t.join();
        }
    }
}

impl Drop for Checkpointer {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests;
