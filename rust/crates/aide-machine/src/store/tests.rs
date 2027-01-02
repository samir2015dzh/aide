use std::sync::Arc;

use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{ToolResult, UserMessage};
use sha2::Digest;

use super::*;
use crate::writer::{IdemKey, TurnRec, WriteOp, Writer};

fn open(dir: &tempfile::TempDir) -> Store {
    Store::open(&dir.path().join("aided.db")).unwrap()
}

/// The 24th migration as 0.2.11–0.2.20 had it, and 0.2.20's 24th (工单 #198).
const SENT_MESSAGES_020: &str = "
CREATE TABLE sent_messages (
  client_id TEXT NOT NULL,
  session_id TEXT NOT NULL,
  client_message_id TEXT NOT NULL,
  client_seq INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (client_id, session_id, client_message_id)
);
";
const ACCOUNT_020: &str = "ALTER TABLE sessions ADD COLUMN account TEXT NOT NULL DEFAULT '';";

/// TestMigrationsOpenEveryDatabaseReleasesLeft (工单 #198): every database
/// a release may have left opens, with the table and the sessions' account
/// column.
#[test]
fn migrations_open_every_database_releases_left() {
    let all = migrations();
    assert!(all.len() >= 25, "fewer migrations than released");
    let before: Vec<String> = all[..23].to_vec();
    let with = |extra: &[&str]| -> Vec<String> {
        let mut v = before.clone();
        v.extend(extra.iter().map(|s| s.to_string()));
        v
    };
    for (name, applied, version) in [
        ("0.2.19", Some(with(&[SENT_MESSAGES_020])), 0),
        ("0.2.20", Some(with(&[ACCOUNT_020, SENT_MESSAGES_020])), 0),
        ("mended by hand", Some(with(&[SENT_MESSAGES_020, ACCOUNT_020])), 25),
        ("0.2.20 stopped between", Some(with(&[ACCOUNT_020])), 0),
        ("before both", Some(before.clone()), 0),
        ("new", None, 0),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aided.db");
        if let Some(applied) = applied {
            let db = aide_sqlite::open(&path, &applied).unwrap();
            if version > 0 {
                db.execute_batch("PRAGMA user_version = 25").unwrap();
            }
            drop(db);
        }
        let st = Store::open(&path).unwrap_or_else(|e| panic!("{name}: open: {e:?}"));
        let (v, table, column) = st
            .read(|db| {
                Ok((
                    db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
                    db.query_row(
                        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'sent_messages'",
                        [],
                        |r| r.get::<_, i64>(0),
                    )?,
                    db.query_row(
                        "SELECT count(*) FROM pragma_table_info('sessions') WHERE name = 'account'",
                        [],
                        |r| r.get::<_, i64>(0),
                    )?,
                ))
            })
            .unwrap();
        assert_eq!((v, table, column), (all.len() as i64, 1, 1), "{name}");
        st.with_db(|db| {
            db.execute(
                "INSERT INTO sent_messages (client_id, session_id, client_message_id, created_at) VALUES ('c', 's', 'm', 1)",
                [],
            )
        })
        .unwrap();
        st.close();
    }
}

/// `released`: the machine database's migrations as released, by hash.
const RELEASED: [&str; 26] = [
    "70e674007dd5239f",
    "827a6ebc03c33733",
    "e0f3f7c565cfd251",
    "4ada85f68eec5d78",
    "026f62b6c0082a50",
    "58a81d1cb6d36d4d",
    "504efca3f5fbdff9",
    "f8d479253e48f137",
    "ae71b5c9c5c27cf7",
    "e55545295197da0d",
    "68f5b30abdac6833",
    "4fbb0d22bcbb823c",
    "30888c8b66db6769",
    "03cff618a4d01185",
    "35b5e3666c6fda8a",
    "d72d3c040a14f07a",
    "d95e13ea0538b43c",
    "a637c86a996a0af2",
    "71ed2a0c77300aa3",
    "63869ac8b5e83852",
    "ba22ecfb4c86ea94",
    "4c952f46a3b2f5a3",
    "633e8609ace10897",
    "fff61cff38a655b5",
    "02c89badd291a5e6",
    "fff61cff38a655b5",
];

/// TestMigrationsOnlyAppended: Go's migrations, verbatim, in Go's order, then those since.
#[test]
fn migrations_only_appended() {
    let all = migrations();
    assert!(all.len() >= RELEASED.len());
    for (i, want) in RELEASED.iter().enumerate() {
        let sum = sha2::Sha256::digest(all[i].as_bytes());
        let got: String = sum[..8].iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(&got, want, "migration {} is not the one released", i + 1);
    }
    assert_eq!(all.len(), 29, "Go's 28 (project_merges the 28th), then the side chats' column");
}

/// TestSessionPorts: each session keeps its own port block across reopening
/// the store; an archived session's block goes to the next session that
/// needs one.
#[test]
fn session_ports() {
    let dir = tempfile::tempdir().unwrap();
    let mut st = open(&dir);
    let a = st.session_ports("a").unwrap();
    let b = st.session_ports("b").unwrap();
    let c = st.session_ports("c").unwrap();
    assert_eq!((a, b, c), (PORT_FIRST, PORT_FIRST + PORT_BLOCK, PORT_FIRST + 2 * PORT_BLOCK));
    assert_eq!(st.session_ports("a").unwrap(), a);
    st.release_ports("b").unwrap();
    assert_eq!(st.session_ports("d").unwrap(), b);
    st.close();
    st = open(&dir);
    assert_eq!(st.session_ports("a").unwrap(), a);
    assert_eq!(st.session_ports("c").unwrap(), c);
    assert_eq!(st.session_ports("d").unwrap(), b);
    assert_eq!(st.session_ports("e").unwrap(), c + PORT_BLOCK);
    for i in 4..PORT_BLOCKS {
        st.session_ports(&format!("s{i}")).unwrap();
    }
    let e = st.session_ports("one-too-many").unwrap_err();
    assert_eq!(crate::text(&e), ERR_NO_PORTS);
    let last = st.session_ports(&format!("s{}", PORT_BLOCKS - 1)).unwrap();
    assert!(last + PORT_BLOCK - 1 < 32768, "last block {last} reaches the ephemeral range");
}

#[test]
fn kv_and_projects() {
    let dir = tempfile::tempdir().unwrap();
    let st = open(&dir);
    assert_eq!(st.get("k").unwrap(), None);
    st.set("k", b"").unwrap();
    assert_eq!(st.get("k").unwrap(), Some(vec![]), "an empty value is a value");
    st.set("p/1", b"one").unwrap();
    st.set("p/2", b"two").unwrap();
    for beside in ["p", "p.", "p0", "P/3"] {
        st.set(beside, b"another's").unwrap();
    }
    let p = |k: &str, v: &[u8]| (k.to_string(), v.to_vec());
    assert_eq!(st.with_prefix("p/").unwrap(), [p("p/1", b"one"), p("p/2", b"two")].into());
    st.delete_if("p/1", b"other").unwrap();
    assert!(st.get("p/1").unwrap().is_some());
    st.delete_if("p/1", b"one").unwrap();
    assert!(st.get("p/1").unwrap().is_none());
    st.delete("p/2").unwrap();
    assert!(st.with_prefix("p/").unwrap().is_empty());

    let p = Project {
        id: "app".into(),
        path: "/srv/app".into(),
        default_base_ref: "HEAD".into(),
        workspace: EnumValue::from(Workspace::WORKSPACE_WORKTREE),
        description: "the app".into(),
        agents: vec!["claude".into(), "codex".into()],
        ..Default::default()
    };
    st.put_project(&p).unwrap();
    let got = st.project("app").unwrap().unwrap();
    assert_eq!((got.path.as_str(), got.agents.clone()), ("/srv/app", p.agents.clone()));
    let created = st.projects().unwrap()[0].created;
    assert!(created > 0 && got.created == 0, "Project reads no age, as Go's; Projects does");
    assert!(got.allows_agent("codex") && !got.allows_agent("pi"));
    assert!(st.set_project_name("app", "App").unwrap());
    assert!(!st.set_project_name("nope", "x").unwrap());
    assert!(st.set_project_dsh_preset("app", "read-only").unwrap());
    // Added again: its name, preset and age stay.
    st.put_project(&Project { description: "again".into(), ..p.clone() }).unwrap();
    let again = st.project("app").unwrap().unwrap();
    assert_eq!(
        (again.name.as_str(), again.dsh_preset.as_str(), again.description.as_str(), st.projects().unwrap()[0].created),
        ("App", "read-only", "again", created)
    );
    assert_eq!(st.projects().unwrap().len(), 1);
    st.delete_project("app").unwrap();
    assert!(st.project("app").unwrap().is_none());
}

fn row(id: &str) -> SessionRow {
    SessionRow {
        id: id.into(),
        project_id: "app".into(),
        agent: "claude".into(),
        status: EnumValue::from(SessionStatus::SESSION_STATUS_IDLE),
        created_by: "c_1".into(),
        grant_id: "g_1".into(),
        title: "fix it".into(),
        branch: "aide/".to_string() + id,
        background: vec!["npm run dev".into()],
        created_at: from_unix(1_772_582_400),
        ..Default::default()
    }
}

#[test]
fn sessions_and_events() {
    let dir = tempfile::tempdir().unwrap();
    let st = Arc::new(open(&dir));
    let w: Writer<()> = Writer::new(st.clone(), Arc::new(|_, _, _| {}), Box::new(|_, _| {}), Box::new(|_| {}));
    let mut r = row("s_1");
    r.provider_ref = "conv-1".into();
    r.progress.turn_count = 2;
    let ev = |seq: u64, kind: Kind| SessionEvent { seq, kind: Some(kind), ..Default::default() };
    let long = "line\n".repeat(5000);
    w.sync_blocking(WriteOp {
        session_id: "s_1".into(),
        row: Some(r.clone()),
        ev: Some(ev(1, Kind::UserMessage(Box::new(UserMessage { text: "hi".into(), ..Default::default() })))),
        idem: Some(IdemKey { client_id: "c_1".into(), key: "k1".into(), session_id: "s_1".into() }),
        turn: Some(TurnRec { session_id: "s_1".into(), turn: 1, commit: "abc".into() }),
        ..Default::default()
    })
    .unwrap();
    w.sync_blocking(WriteOp {
        session_id: "s_1".into(),
        ev: Some(ev(
            2,
            Kind::ToolResult(Box::new(ToolResult {
                call_id: "t1".into(),
                summary: long[..100].into(),
                ..Default::default()
            })),
        )),
        output: long.clone(),
        turn: Some(TurnRec { session_id: "s_1".into(), turn: 2, commit: "def".into() }),
        ..Default::default()
    })
    .unwrap();
    w.close();

    let got = st.session("s_1").unwrap().unwrap();
    // Its background processes are never stored (工单 #276).
    assert_eq!((got.title.as_str(), got.background.len()), ("fix it", 0));
    assert_eq!(got.created_at, from_unix(1_772_582_400));
    assert_eq!(got.progress.turn_count, 2);
    assert_eq!(st.session_by_provider_ref("claude", "conv-1").unwrap(), "s_1");
    assert!(st.provider_refs().unwrap().contains("conv-1"));
    assert_eq!(st.sessions("project_id=?", &[&"app"]).unwrap().len(), 1);
    assert_eq!(st.max_seq("s_1").unwrap(), 2);
    assert_eq!(st.events("s_1", 0, 10).unwrap().len(), 2);
    let (page, before, after) = st.event_page("s_1", 0, 0, 1).unwrap();
    assert_eq!((page[0].seq, before, after), (2, true, false));
    let (page, before, after) = st.event_page("s_1", 1, 0, 5).unwrap();
    assert_eq!((page.len(), before, after), (1, true, false));
    assert_eq!(st.turn_commit("s_1", 2).unwrap(), "def");
    assert_eq!(st.turn_commits("s_1").unwrap(), vec!["abc", "def"]);
    assert_eq!(st.idempotent("c_1", "k1").unwrap(), "s_1");
    assert_eq!(st.idempotent("c_1", "k2").unwrap(), "");
    assert_eq!(st.count_events("s_1", 1).unwrap(), 1);

    // The tool's whole output, from beside its event.
    let mut out = Vec::new();
    crate::views::read_tool_output(&st, "s_1", "t1", |c| {
        if out.is_empty() {
            assert_eq!(c.size, long.len() as u64);
        }
        out.extend(c.data);
        Ok(())
    })
    .unwrap();
    assert_eq!(out, long.as_bytes());
    let e = crate::views::read_tool_output(&st, "s_1", "nope", |_| Ok(())).unwrap_err();
    assert_eq!(e.code, connectrpc::ErrorCode::NotFound);

    assert!(!st.reserve_sent_message("c_1", "s_1", "m1", 1).unwrap());
    assert!(st.reserve_sent_message("c_1", "s_1", "m1", 1).unwrap(), "a second send is a duplicate");
    // TestReserveSentMessagePersistsAcrossStoreReopen: known again after a
    // restart, and free once forgotten.
    w.close();
    st.close();
    let st = open(&dir);
    assert!(st.reserve_sent_message("c_1", "s_1", "m1", 1).unwrap(), "a duplicate after the store opens again");
    st.forget_sent_message("c_1", "s_1", "m1");
    assert!(!st.reserve_sent_message("c_1", "s_1", "m1", 1).unwrap());
    assert_eq!(st.see_grant_version("g_1", 3).unwrap(), 3);
    assert_eq!(st.see_grant_version("g_1", 2).unwrap(), 3);

    st.session_ports("s_1").unwrap();
    st.delete_session(&got).unwrap();
    assert!(st.session("s_1").unwrap().is_none());
    assert!(st.events("s_1", 0, 10).unwrap().is_empty());
    let deleted = st.deleted_sessions().unwrap();
    assert_eq!((deleted.len(), deleted[0].created_by.as_str()), (1, "c_1"));
    assert_eq!(st.deleted_sessions_since(SystemTime::now() + Duration::from_secs(5)).unwrap().len(), 0);
    assert_eq!(st.deleted_session("s_1").unwrap().unwrap().created_by, "c_1");
    assert!(st.deleted_session("s_2").unwrap().is_none());
}

/// A client's key is kept for the day `idempotent` reads it, and longer;
/// one of long ago is forgotten with the old work counts.
#[test]
fn old_idempotency_keys_are_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let st = open(&dir);
    let now = now_unix();
    for (key, hours) in [("new", 1), ("read no more", 25), ("old", 8 * 24)] {
        st.with_db(|db| {
            db.execute("INSERT INTO idempotency VALUES('c_1', ?, 's_1', ?)", params![key, now - hours * 3600])
        })
        .unwrap();
    }
    st.prune_work(now).unwrap();
    assert_eq!(st.idempotent("c_1", "new").unwrap(), "s_1");
    assert_eq!(st.idempotent("c_1", "read no more").unwrap(), "");
    let kept = st.read(|db| db.query_row("SELECT count(*) FROM idempotency", [], |r| r.get::<_, i64>(0))).unwrap();
    assert_eq!(kept, 2);
}

#[test]
fn project_merges() {
    let dir = tempfile::tempdir().unwrap();
    let st = Arc::new(open(&dir));
    st.with_db(|db| put_session(db, &row("s_1"))).unwrap();
    let w: Writer<()> = Writer::new(st.clone(), Arc::new(|_, _, _| {}), Box::new(|_, _| {}), Box::new(|_| {}));
    w.sync_blocking(WriteOp {
        merge: Some(ProjectMerge { from: vec!["app".into()], to: "web".into() }),
        ..Default::default()
    })
    .unwrap();
    w.sync_blocking(WriteOp {
        merge: Some(ProjectMerge { from: vec!["web".into()], to: "site".into() }),
        ..Default::default()
    })
    .unwrap();
    w.close();
    assert_eq!(st.merged_into("app").unwrap(), "site", "one merged into a merged one follows it");
    assert_eq!(st.merged_projects().unwrap()["site"].len(), 2);
    st.move_project_sessions(&["app".into()], "site").unwrap();
    assert_eq!(st.session("s_1").unwrap().unwrap().project_id, "site");
    // A project of the name again: no longer merged.
    st.put_project(&Project { id: "app".into(), path: "/x".into(), ..Default::default() }).unwrap();
    assert_eq!(st.merged_into("app").unwrap(), "");
}

/// A Go zero time, stored and read back, is Go's zero time.
#[test]
fn zero_times() {
    assert_eq!(unix(go_zero_time()), GO_ZERO_UNIX);
    assert_eq!(from_unix(GO_ZERO_UNIX), go_zero_time());
    let dir = tempfile::tempdir().unwrap();
    let st = open(&dir);
    st.with_db(|db| put_session(db, &SessionRow { id: "s_0".into(), ..Default::default() })).unwrap();
    let r = st.session("s_0").unwrap().unwrap();
    assert_eq!(r.created_at, go_zero_time());
}

/// As in Go, whose readers are connections of their own: a read does not
/// wait for a write under way.
#[test]
fn reads_do_not_wait_for_a_write() {
    let dir = tempfile::tempdir().unwrap();
    let st = Arc::new(open(&dir));
    st.set("k", b"v").unwrap();
    let (st2, (tx, rx)) = (st.clone(), std::sync::mpsc::channel());
    st.with_writer(|_| {
        std::thread::spawn(move || tx.send(st2.get("k")));
        let got = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("the read waited for the write");
        assert_eq!(got.unwrap().as_deref(), Some(&b"v"[..]));
        Ok(())
    })
    .unwrap();
    st.close();
    assert_eq!(crate::text(&st.get("k").unwrap_err()), "sql: database is closed");
}
