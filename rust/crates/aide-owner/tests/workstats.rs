//! The work counts' days and hours in a time zone, and the queries that add
//! up a range, as Go had them (tests/golden): the buckets, or the words for
//! what is wrong with a range, and the rows from an owner.db's work tables.

use std::path::{Path, PathBuf};

use aide_fakes::golden::Golden;
use aide_owner::workstats::{self, Bound, Row};
use aide_owner::{Config, Device};
use aide_sqlite::rusqlite::{Connection, params};
use serde_json::{Value, json};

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

#[test]
fn buckets_as_go() {
    let mut kept = Golden::open(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/buckets.jsonl"));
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
        let got = match workstats::buckets(tz, first_day, days, hourly) {
            Ok((bs, whole)) => json!({"buckets": bs.iter().map(pair).collect::<Vec<_>>(), "whole": pair(&whole)}),
            Err(e) => json!({"err": e}),
        };
        kept.check(&json!([tz, first_day, days, hourly]), &got);
    }
    kept.done();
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
    let mut kept = Golden::open(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/count.jsonl"));
    for (tz, first_day, days, hourly) in [
        ("America/New_York", "2026-03-06", 4, false),
        ("UTC", "2026-03-07", 2, true),
        ("Asia/Kolkata", "2026-03-07", 1, true),
        ("UTC", "2026-01-01", 2, false), // nothing in it
    ] {
        let (bs, whole) = workstats::buckets(tz, first_day, days, hourly).unwrap();
        let (sessions, turns) = workstats::count(&db, true, &bs, whole).unwrap();
        kept.check(&json!([tz, first_day, days, hourly]), &json!({"sessions": rows(&sessions), "turns": rows(&turns)}));
        if first_day != "2026-01-01" {
            assert!(!sessions.is_empty() && !turns.is_empty(), "nothing counted: {tz} {first_day}");
        }
    }
    kept.done();
}
