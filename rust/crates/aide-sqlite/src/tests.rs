//! Opening, migrating and checkpointing databases.

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::*;

/// A fresh folder for one test, gone with it.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let p = std::env::temp_dir().join(format!("aide-sqlite-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Events = Arc<Mutex<Vec<(Instant, Duration)>>>;

fn recorder() -> (Events, Observe) {
    let ev: Events = Arc::default();
    let e = ev.clone();
    (ev, Box::new(move |d| e.lock().unwrap().push((Instant::now(), d))))
}

fn since(ev: &Events, i: usize) -> Vec<(Instant, Duration)> {
    ev.lock().unwrap()[i..].to_vec()
}

// The checkpointer looks less often while nothing is written, and at its
// interval again once something is.
#[test]
fn checkpointer_backs_off_while_idle() {
    let dir = TempDir::new("idle");
    let path = dir.0.join("db.sqlite");
    let db = open(&path, &["CREATE TABLE t (v INTEGER)"]).unwrap();
    let (ev, observe) = recorder();
    let c = start_checkpointer(&path, &db, Duration::from_millis(25), Some(observe)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while since(&ev, 0).is_empty() {
        assert!(Instant::now() < deadline, "no initial checkpoint within 10 s");
        std::thread::sleep(Duration::from_millis(10));
    }
    let idle_start = since(&ev, 0).len();
    std::thread::sleep(Duration::from_secs(1));
    // At 25 ms it would be ~40; backing off (25, 50, 100, … ms) it is ~5.
    let idle = since(&ev, idle_start).len();
    assert!(idle <= 10, "{idle} checkpoints in 1 s of nothing written");
    let write = |d: Duration| {
        let stop = Instant::now() + d;
        while Instant::now() < stop {
            db.execute("INSERT INTO t VALUES (1)", []).unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    // Warm-up: until two checkpoints ran after the writes began.
    let started = since(&ev, 0).len();
    let deadline = Instant::now() + Duration::from_secs(10);
    while since(&ev, started).len() < 2 {
        assert!(Instant::now() < deadline, "no checkpoint in 10 s of writes after {idle} idle");
        write(Duration::from_millis(50));
    }
    let before = since(&ev, 0).len();
    let deadline = Instant::now() + Duration::from_secs(10);
    while since(&ev, before).len() < 5 {
        assert!(Instant::now() < deadline, "only {} checkpoints in 10 s of writes", since(&ev, before).len());
        write(Duration::from_millis(50));
    }
    let busy = since(&ev, before);
    // The timer's sleep between checkpoints, not the checkpoints' own I/O.
    let mut waits: Vec<Duration> =
        busy.windows(2).map(|w| (w[1].0 - w[1].1).saturating_duration_since(w[0].0)).collect();
    waits.sort();
    assert!(
        waits.len() >= 4 && waits[waits.len() / 2] <= Duration::from_millis(200),
        "{} checkpoints during writes, timer waits {waits:?} ({idle} in 1 s of nothing)",
        busy.len()
    );
    c.close();
}

// 工单 #253: consecutive WAL cycles that each write the exact same number of
// frames must still reset the checkpointer wait to interval (via WAL header
// checkpoint sequence / salts), never falsely backing off.
#[test]
fn checkpointer_does_not_back_off_on_same_frame_count_cycle() {
    let dir = TempDir::new("cycle");
    let path = dir.0.join("db.sqlite");
    let db = open(&path, &["CREATE TABLE t (v INTEGER)"]).unwrap();
    let (tx, rx) = mpsc::sync_channel::<()>(64);
    let ev: Events = Arc::default();
    let e = ev.clone();
    let c = start_checkpointer(
        &path,
        &db,
        Duration::from_millis(25),
        Some(Box::new(move |d| {
            e.lock().unwrap().push((Instant::now(), d));
            let _ = tx.try_send(());
        })),
    )
    .unwrap();
    rx.recv_timeout(Duration::from_secs(5)).expect("timed out waiting for initial checkpoint");
    for i in 0..9 {
        db.execute("INSERT INTO t VALUES (?)", [i]).unwrap();
        rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| panic!("no checkpoint after write {i}"));
    }
    let ev = ev.lock().unwrap().clone();
    // The shortest of the last three: a wait is never shorter than it was
    // set to, so after a false back-off all three are long (0.8 s and on),
    // while one alone may be, on a machine that stalled.
    let waits: Vec<Duration> =
        ev[ev.len() - 4..].windows(2).map(|w| (w[1].0 - w[1].1).saturating_duration_since(w[0].0)).collect();
    assert!(waits.iter().min() <= Some(&Duration::from_millis(250)), "backed off despite writes: last waits {waits:?}");
    c.close();
}

// 工单 #198: AddColumn adds a column a table lacks, and leaves one it has (no
// "duplicate column"); a migration that fails says which, and where the
// database stood.
#[test]
fn add_column_and_failure_words() {
    let dir = TempDir::new("addcol");
    let add = add_column("t", "b", "TEXT NOT NULL DEFAULT ''");
    let db = open(&dir.0.join("a.db"), &["CREATE TABLE t (a INTEGER)", &add]).unwrap();
    db.execute("INSERT INTO t (a, b) VALUES (1, 'x')", []).unwrap();
    drop(db);
    // Already there (a database that has the column another way): passed over.
    let db = open(&dir.0.join("b.db"), &["CREATE TABLE t (a INTEGER, b TEXT)", &add]).unwrap();
    let v: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
    assert_eq!(v, 2);
    drop(db);
    let e = open(&dir.0.join("c.db"), &["CREATE TABLE t (a INTEGER)", "\n  CREATE TABLE t (a INTEGER);"]).unwrap_err();
    assert!(e.0.contains("migration 2 (database at 0 of 2; CREATE TABLE t (a INTEGER);)"), "failure: {e}");
    // An AddColumn that fails is named by its table and column.
    let e = open(&dir.0.join("d.db"), &[add_column("nope", "b", "TEXT")]).unwrap_err();
    assert!(e.0.starts_with("migration 1 (database at 0 of 1; add column nope.b): "), "failure: {e}");
    assert_eq!(first_line("-- aide:add-column\nt"), "add column t");
}

#[test]
fn special_chars_in_the_path_keep_the_pragmas() {
    let dir = TempDir::new("chars");
    // Go's test names a#b%20.db; ? (a URI's query, here a file's) is added
    // where a file name may have it, which Windows' may not.
    let name = if cfg!(windows) { "a#b%20.db" } else { "a#b%20?.db" };
    let path = dir.0.join("dir#1%20").join(name);
    let db = open(&path, &["CREATE TABLE t (v INTEGER)"]).unwrap();
    assert!(path.exists());
    let mode: String = db.pragma_query_value(None, "journal_mode", |r| r.get(0)).unwrap();
    assert!(mode.eq_ignore_ascii_case("wal"), "journal_mode = {mode}");
    let fk: i64 = db.pragma_query_value(None, "foreign_keys", |r| r.get(0)).unwrap();
    assert_eq!(fk, 1);
    let sync: i64 = db.pragma_query_value(None, "synchronous", |r| r.get(0)).unwrap();
    assert_eq!(sync, 1, "synchronous NORMAL");
    let rd = open_reader(&path).unwrap();
    let qo: i64 = rd.pragma_query_value(None, "query_only", |r| r.get(0)).unwrap();
    assert_eq!(qo, 1);
    assert!(rd.execute("INSERT INTO t VALUES (1)", []).is_err());
}

#[cfg(unix)]
#[test]
fn folders_made_are_the_owners_and_one_there_is_left() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("perm");
    let made = dir.0.join("new").join("deeper");
    open(&made.join("a.db"), &["CREATE TABLE t (v INTEGER)"]).unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&made) & 0o077, 0, "{:o}", mode(&made));
    let there = dir.0.join("there");
    std::fs::create_dir(&there).unwrap();
    std::fs::set_permissions(&there, std::fs::Permissions::from_mode(0o755)).unwrap();
    open(&there.join("a.db"), &["CREATE TABLE t (v INTEGER)"]).unwrap();
    assert_eq!(mode(&there), 0o755, "MkdirAll leaves a folder that is there");
}

// A RESTART checkpoint holds the writer's lock while it waits for readers:
// the checkpointer waits for readers briefly, so a write meanwhile gets in
// well within the writer's 5 s (工单 #239 I-L09).
#[test]
fn il09_restart_checkpoint_lets_the_writer_in() {
    let dir = TempDir::new("il09");
    let path = dir.0.join("db.sqlite");
    let db = open(&path, &["CREATE TABLE t (b BLOB)"]).unwrap();
    db.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    let blob = vec![0u8; 1 << 20];
    for _ in 0..(WAL_LIMIT >> 20) + 2 {
        db.execute("INSERT INTO t VALUES (?)", [&blob]).unwrap();
    }
    let rdb = open_reader(&path).unwrap();
    // A snapshot, held, on the reader's own thread until told (or 8 s).
    let (release, held) = mpsc::channel::<()>();
    let (ready_tx, ready) = mpsc::channel::<()>();
    let reader = std::thread::spawn(move || {
        rdb.execute_batch("BEGIN").unwrap();
        let _: i64 = rdb.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap();
        ready_tx.send(()).unwrap();
        let _ = held.recv_timeout(Duration::from_secs(8));
        rdb.execute_batch("ROLLBACK").unwrap();
    });
    ready.recv().unwrap();
    db.execute("INSERT INTO t VALUES (x'00')", []).unwrap(); // newer than it
    let (tx, rx) = mpsc::sync_channel::<()>(1);
    let ck = start_checkpointer(
        &path,
        &db,
        Duration::from_millis(200),
        Some(Box::new(move |_| {
            let _ = tx.try_send(());
        })),
    )
    .unwrap();
    rx.recv().unwrap(); // the first is done: the next, RESTART, waits for the reader
    std::thread::sleep(Duration::from_millis(300));
    let start = Instant::now();
    let r = db.execute("INSERT INTO t VALUES (x'01')", []);
    let waited = start.elapsed();
    let _ = release.send(());
    reader.join().unwrap();
    assert!(r.is_ok() && waited <= Duration::from_secs(3), "write during the checkpoint: {r:?} after {waited:?}");
    ck.close();
}

// A cached statement left before its last row holds no snapshot: readers
// keep such statements for as long as they are open, and the WAL could never
// start again.
#[test]
fn cached_statements_hold_no_snapshot() {
    let dir = TempDir::new("cached");
    let path = dir.0.join("db.sqlite");
    let db = open(&path, &["CREATE TABLE t (v INTEGER)"]).unwrap();
    for v in 0..3 {
        db.execute_cached("INSERT INTO t(v) VALUES(?)", [v]).unwrap();
    }
    let r = open_reader(&path).unwrap();
    for _ in 0..2 {
        assert_eq!(r.query_row_cached("SELECT v FROM t ORDER BY v", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }
    db.execute_cached("INSERT INTO t(v) VALUES(?)", [3]).unwrap();
    let busy: i64 = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0)).unwrap();
    assert_eq!(busy, 0, "the reader holds the WAL");
}
