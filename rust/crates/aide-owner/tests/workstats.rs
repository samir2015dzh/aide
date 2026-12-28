//! The work counts' days and hours in a time zone, and the queries that add
//! up a range, against Go's internal/workstats (testdata/goworkstats): the
//! same buckets, or the same words for what is wrong with a range, and the
//! same rows from an owner.db's work tables.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::OnceLock;

use aide_owner::workstats::{self, Bound, Row};
use aide_owner::{Config, Device};
use aide_sqlite::rusqlite::{Connection, params};
use serde_json::{Value, json};

fn helper() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aide-owner-goworkstats");
        let st = Command::new("go")
            .current_dir(&repo)
            .args(["build", "-o"])
            .arg(&bin)
            .arg("./rust/crates/aide-owner/tests/testdata/goworkstats")
            .status()
            .expect("go build");
        assert!(st.success(), "go build of goworkstats failed");
        bin
    })
}

struct Go {
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
}

impl Go {
    fn start() -> Go {
        let mut child =
            Command::new(helper()).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("goworkstats");
        let stdin = child.stdin.take();
        let out = BufReader::new(child.stdout.take().unwrap());
        Go { child, stdin, out }
    }

    fn ask(&mut self, c: Value) -> Value {
        writeln!(self.stdin.as_mut().unwrap(), "{c}").unwrap();
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
    }
}

impl Drop for Go {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.wait();
    }
}

fn pair(b: &Bound) -> Value {
    json!([b.from, b.to])
}

fn rows(rs: &[Row]) -> Vec<Value> {
    let mut out: Vec<Value> = rs
        .iter()
        .map(|r| {
            json!([
                r.bucket,
                r.m,
                r.k,
                r.sessions,
                r.done,
                r.turns,
                r.failed_turns,
                r.input_tokens,
                r.output_tokens,
                r.busy_seconds
            ])
        })
        .collect();
    out.sort_by_key(|v| v.to_string());
    out
}

fn sorted(v: &Value) -> Vec<Value> {
    let mut out = v.as_array().cloned().unwrap_or_default();
    out.sort_by_key(|v| v.to_string());
    out
}

#[test]
fn buckets_as_go() {
    let mut go = Go::start();
    let cases: &[(&str, &str, i64, bool)] = &[
        ("UTC", "2026-01-01", 1, true),
        ("UTC", "2026-01-01", 7, false),
        ("America/New_York", "2026-03-07", 3, false), // clocks forward on the 8th
        ("America/New_York", "2026-03-08", 1, true),
        ("America/New_York", "2026-11-01", 1, true), // and back
        ("America/New_York", "2025-12-30", 400, false),
        ("Europe/London", "2026-03-29", 2, true),
        ("Asia/Kolkata", "2026-06-30", 3, false),
        ("Asia/Kathmandu", "2026-02-28", 2, true),
        ("Australia/Lord_Howe", "2026-04-04", 2, true), // half an hour back
        ("Australia/Lord_Howe", "2026-10-03", 2, false),
        ("Pacific/Apia", "2026-01-01", 31, true),
        ("America/Sao_Paulo", "2026-12-31", 2, false),
        ("Asia/Tokyo", "2028-02-28", 2, false), // a leap day
        // What is wrong with a range, in Go's words.
        ("", "2026-01-01", 1, false),
        ("Nowhere/City", "2026-01-01", 1, false),
        ("UTC", "2026-01-01", 0, false),
        ("UTC", "2026-01-01", 401, false),
        ("UTC", "2026-01-01", 32, true),
        ("UTC", "2026-1-01", 1, false),
        ("UTC", "2026-02-30", 1, false),
        ("UTC", "26-01-01", 1, false),
        ("UTC", "2026-01-01x", 1, false),
        ("UTC", "", 1, false),
    ];
    for &(tz, first_day, days, hourly) in cases {
        let want = go.ask(json!({"op": "buckets", "tz": tz, "first_day": first_day, "days": days, "hourly": hourly}));
        let got = match workstats::buckets(tz, first_day, days, hourly) {
            Ok((bs, whole)) => json!({"buckets": bs.iter().map(pair).collect::<Vec<_>>(), "whole": pair(&whole)}),
            Err(e) => json!({"err": e}),
        };
        assert_eq!(got, want, "{tz} {first_day} {days} {hourly}");
    }
}

/// An owner.db, made by the owner's own migrations, with a few machines'
/// copies in its work tables.
fn owner_db(dir: &Path) -> PathBuf {
    let dev = Device::open(Config::new(dir)).unwrap();
    dev.close();
    let cur = std::fs::read_to_string(dir.join("current")).unwrap();
    let path = dir.join("profiles").join(cur.trim()).join("owner.db");
    let db = Connection::open(&path).unwrap();
    let q0 = workstats::quarter(1_772_928_000); // 2026-03-08T00:00:00Z
    for m in [1i64, 2] {
        db.execute(
            "INSERT INTO work_machines(m, machine_id, store, seq, synced_at, history) VALUES(?,?,?,?,?,1)",
            params![m, format!("m_{m}"), vec![m as u8], 9, 100],
        )
        .unwrap();
        for k in 1..=3i64 {
            db.execute(
                "INSERT INTO work_keys(m, k, client, agent, project_id) VALUES(?,?,?,?,?)",
                params![m, k, format!("c{k}"), "claude", format!("p{m}")],
            )
            .unwrap();
        }
        // Sessions: archived, idle, idle having failed, running.
        for (n, status, failed) in [(1i64, 7, 0), (2, 1, 0), (3, 1, 1), (4, 3, 0), (5, 1, 0)] {
            db.execute(
                "INSERT INTO work_sessions(m, n, k, status, failed) VALUES(?,?,?,?,?)",
                params![m, n, (n % 3) + 1, status, failed],
            )
            .unwrap();
        }
        // Quarters over three days, some sessions at work in several.
        for i in 0..(3 * 96) {
            let q = q0 - 96 + i;
            let n = (i * 7 + m) % 6; // 0: no such session
            if n == 0 {
                continue;
            }
            db.execute(
                "INSERT OR IGNORE INTO work_quarters(q, m, k, n) VALUES(?,?,?,?)",
                params![q, m, (n % 3) + 1, n],
            )
            .unwrap();
            if i % 5 == 0 {
                db.execute(
                    "INSERT OR REPLACE INTO work_measures(q, m, k, turns, failed_turns, input_tokens, output_tokens, busy_seconds) VALUES(?,?,?,?,?,?,?,?)",
                    params![q, m, (n % 3) + 1, 1 + i % 4, i % 2, 1000 * i, 10 * i + m, 900 - i % 900],
                )
                .unwrap();
            }
        }
    }
    path
}

#[test]
fn count_as_go() {
    let dir = tempfile::tempdir().unwrap();
    let path = owner_db(dir.path());
    let db = Connection::open(&path).unwrap();
    let mut go = Go::start();
    for (tz, first_day, days, hourly) in [
        ("America/New_York", "2026-03-06", 4, false),
        ("UTC", "2026-03-07", 2, true),
        ("Asia/Kolkata", "2026-03-07", 1, true),
        ("UTC", "2026-01-01", 2, false), // nothing in it
    ] {
        let (bs, whole) = workstats::buckets(tz, first_day, days, hourly).unwrap();
        let (sessions, turns) = workstats::count(&db, true, &bs, whole).unwrap();
        let want = go.ask(json!({
            "op": "count",
            "db": path.to_str().unwrap(),
            "with_machine": true,
            "buckets": bs.iter().map(pair).collect::<Vec<_>>(),
            "whole": pair(&whole),
        }));
        assert!(want.get("err").is_none(), "{want}");
        assert_eq!(rows(&sessions), sorted(&want["sessions"]), "sessions, {tz} {first_day} {days} {hourly}");
        assert_eq!(rows(&turns), sorted(&want["turns"]), "turns, {tz} {first_day} {days} {hourly}");
        if first_day != "2026-01-01" {
            assert!(!sessions.is_empty() && !turns.is_empty(), "nothing counted: {tz} {first_day}");
        }
    }
}
