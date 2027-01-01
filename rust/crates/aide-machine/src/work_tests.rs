//! A machine's work counts, and what of them its owner's
//! devices pull.

use std::collections::BTreeMap;

use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{SessionEvent, SessionStatus, StatusChanged, TurnCompleted, TurnStarted, Usage};
use buffa::MessageField;

use super::*;
use crate::workcount::WorkWho;

/// `totals`: a count's whole-range rows (bucket -1) added up, and its
/// sessions by bucket.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Totals {
    pub(crate) sessions: u32,
    pub(crate) done: u32,
    pub(crate) turns: u32,
    pub(crate) tokens: u64,
    pub(crate) busy: u64,
    pub(crate) by_bucket: BTreeMap<i64, u32>,
    /// Turns, by who asked.
    pub(crate) by_client: BTreeMap<String, u32>,
}

/// `countWork`.
pub(crate) fn count_work(st: &Store, tz: &str, first: &str, days: i64, hourly: bool) -> Totals {
    let (buckets, whole) = aide_cli::zone::buckets(tz, first, days, hourly).unwrap();
    let (ss, ts, keys) = st.count_work(&buckets, whole).unwrap();
    let mut out = Totals::default();
    for r in ss {
        if r.bucket == -1 {
            out.sessions += r.sessions;
            out.done += r.done;
        } else {
            *out.by_bucket.entry(r.bucket).or_default() += r.sessions;
        }
    }
    for r in ts.iter().filter(|r| r.bucket == -1) {
        out.turns += r.turns;
        out.tokens += r.input_tokens + r.output_tokens;
        out.busy += r.busy_seconds;
        *out.by_client.entry(keys[&r.k].client.clone()).or_default() += r.turns;
    }
    out
}

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let st = Store::open(&dir.path().join("aided.db")).unwrap();
    (dir, st)
}

fn who(client: &str) -> Option<WorkWho> {
    Some(WorkWho { client: client.into(), agent: "fake".into(), project: "demo".into() })
}

/// An op of session id's event at t (Unix seconds).
fn op(id: &str, who: Option<WorkWho>, t: i64, kind: Kind) -> Box<WriteOp<()>> {
    let ts = buffa_types::google::protobuf::Timestamp { seconds: t, ..Default::default() };
    let ev = SessionEvent { ts: MessageField::some(ts), kind: Some(kind), ..Default::default() };
    Box::new(WriteOp { session_id: id.into(), who, ev: Some(ev), ..Default::default() })
}

fn started(turn: u32, asker: &str) -> Kind {
    Kind::TurnStarted(Box::new(TurnStarted { turn, asker: asker.into(), ..Default::default() }))
}

fn completed(turn: u32, input_tokens: u64, output_tokens: u64) -> Kind {
    let usage = MessageField::some(Usage { input_tokens, output_tokens, ..Default::default() });
    Kind::TurnCompleted(Box::new(TurnCompleted { turn, usage, ..Default::default() }))
}

/// TestWorkFromEvents: counted from events as they are stored: a turn over
/// midnight in Shanghai is at work in each quarter it touched and counts
/// its busy seconds there, its turn and tokens where it ended, under the
/// agent that asked for it (another than the one that started the session);
/// a replayed completion counts nothing again; a turn cut off by a crash is
/// at work in the quarters marked as they began, and adds no turn.
#[test]
fn work_from_events() {
    let (_dir, st) = store();
    // In March 2026, in Shanghai.
    let at = |day: u32, hour: u32, min: u32| {
        format!("2026-03-{day:02}T{hour:02}:{min:02}:00+08:00").parse::<jiff::Timestamp>().unwrap().as_second()
    };
    let write = |op: Box<WriteOp<()>>| st.write_batch(&[op]).unwrap();
    let w = || who("c_creator");
    write(op("s_a", w(), at(3, 23, 30), started(1, "c_asker")));
    write(op("s_a", w(), at(4, 2, 10), completed(1, 1000, 200)));
    write(op("s_a", w(), at(4, 2, 10), completed(1, 1000, 200))); // replayed
    let row = SessionRow { id: "s_a".into(), status: SessionStatus::SESSION_STATUS_IDLE.into(), ..Default::default() };
    write(Box::new(WriteOp { session_id: "s_a".into(), row: Some(row), ..Default::default() }));

    write(op("s_b", w(), at(4, 10, 0), started(1, "")));
    write(Box::new(WriteOp { work_tick: workstats::quarter(at(4, 10, 15)), ..Default::default() }));
    let crashed = StatusChanged { status: SessionStatus::SESSION_STATUS_CRASHED.into(), ..Default::default() };
    write(op("s_b", None, at(4, 12, 0), Kind::Status(Box::new(crashed))));
    // Nothing in progress any more.
    write(Box::new(WriteOp { work_tick: workstats::quarter(at(4, 10, 30)), ..Default::default() }));

    let day3 = count_work(&st, "Asia/Shanghai", "2026-03-03", 1, true);
    assert!(
        day3.sessions == 1 && day3.by_bucket.get(&23) == Some(&1) && day3.turns == 0 && day3.busy == 1800,
        "the 3rd: {day3:?}"
    );
    let day4 = count_work(&st, "Asia/Shanghai", "2026-03-04", 1, true);
    let hours: Vec<_> = day4.by_bucket.clone().into_iter().collect();
    assert_eq!(hours, [(0, 1), (1, 1), (2, 1), (10, 1)], "the 4th: {day4:?}");
    assert_eq!((day4.sessions, day4.done), (2, 1), "the 4th: {day4:?}");
    assert!(
        day4.turns == 1 && day4.tokens == 1200 && day4.busy == 7800 && day4.by_client.get("c_asker") == Some(&1),
        "the 4th's turn (once, under who asked): {day4:?}"
    );
    let both = count_work(&st, "Asia/Shanghai", "2026-03-03", 2, false);
    assert!(
        both.sessions == 2
            && both.by_bucket.get(&0) == Some(&1)
            && both.by_bucket.get(&1) == Some(&2)
            && both.busy == 9600,
        "two days: {both:?}"
    );
    // In UTC the turn over Shanghai's midnight is all on the 3rd, and the
    // one that crashed (10:00 in Shanghai) on the 4th.
    let utc = count_work(&st, "UTC", "2026-03-03", 1, false);
    assert_eq!((utc.sessions, utc.turns), (1, 1), "UTC: {utc:?}");
}

/// A side chat's turn counts its tokens, which were used, but it is no
/// session at work and no turn; counted again from the events, the same.
#[test]
fn side_chat_counts_tokens_alone() {
    let (_dir, st) = store();
    let row = SessionRow {
        id: "s_side".into(),
        side_of: "s_main".into(),
        created_by: "owner".into(),
        agent: "fake".into(),
        project_id: "demo".into(),
        ..Default::default()
    };
    st.write_batch::<()>(&[Box::new(WriteOp { row: Some(row), ..Default::default() })]).unwrap();
    for (i, kind) in [started(1, "owner"), completed(1, 1000, 200)].into_iter().enumerate() {
        let mut op = op("s_side", who("owner"), 1_772_500_000 + i as i64, kind);
        op.side = true;
        op.ev.as_mut().unwrap().seq = 1 + i as u64;
        st.write_batch(&[op]).unwrap();
    }
    for what in ["as it happened", "counted again"] {
        let got = count_work(&st, "UTC", "2026-03-03", 1, false);
        assert_eq!((got.sessions, got.turns, got.tokens, got.busy), (0, 0, 1200, 0), "{what}: {got:?}");
        st.rebuild_work().unwrap();
    }
}

/// TestPullWork: everything to a caller holding another store; then only
/// what changed; the keys a client may read; pages that never split the
/// hours one transaction changed.
#[test]
fn pull_work() {
    let (_dir, st) = store();
    let base = "2026-03-01T00:00:00Z".parse::<jiff::Timestamp>().unwrap().as_second();
    let turn = |id: &str, i: u32| {
        let start = base + i64::from(i) * 3600;
        [op(id, who("c_a"), start, started(i + 1, "")), op(id, who("c_a"), start + 300, completed(i + 1, 10, 0))]
    };
    let pull = |store: &[u8], after: u64, from_hour: i64| {
        let req = PullWorkRequest { store: store.to_vec(), after, from_hour, ..Default::default() };
        st.pull_work(&req, |_, _| true).unwrap()
    };
    // One transaction touching 800 hours: one session's turns, an hour apart.
    let ops: Vec<_> = (0..800).flat_map(|i| turn("s_one", i)).collect();
    st.write_batch(&ops).unwrap();
    let first = pull(b"another", 0, 0);
    let own = st.with_writer(|w| Ok(w.work.store.clone())).unwrap();
    assert!(first.store == own && !first.more && first.seq as i64 == st.work_seq(), "first pull: seq {}", first.seq);
    assert_eq!((first.hours.len(), first.keys.len(), first.sessions.len()), (800, 1, 1), "first pull");
    let h = &first.hours[0];
    assert!(
        h.presence.len() == 1
            && h.measures.len() == 1
            && h.measures[0].turns == 1
            && h.measures[0].input_tokens == 10
            && h.measures[0].busy_seconds == 300,
        "an hour: {h:?}"
    );
    let again = pull(&first.store, first.seq, 0);
    assert!(
        again.hours.is_empty() && again.keys.is_empty() && again.sessions.is_empty() && again.seq == first.seq,
        "nothing new: {again:?}"
    );

    // 800 more hours, each its own transaction: pages of WORK_PAGE_HOURS.
    for i in 0..800 {
        st.write_batch(&turn("s_two", i)).unwrap();
    }
    let page = pull(&first.store, first.seq, 0);
    assert!(page.more && page.hours.len() as i64 == WORK_PAGE_HOURS, "a page: {} hours", page.hours.len());
    let rest = pull(&first.store, page.seq, 0);
    assert!(
        !rest.more && rest.hours.len() as i64 == 800 - WORK_PAGE_HOURS && rest.seq as i64 == st.work_seq(),
        "the rest: {} hours",
        rest.hours.len()
    );
    // A first pull from an hour on takes only those.
    assert_eq!(pull(b"", 0, base / 3600 + 700).hours.len(), 100, "from an hour");
    // A client that may read nothing of c_a's gets nothing.
    let none = st.pull_work(&PullWorkRequest::default(), |client, _| client == "c_other").unwrap();
    assert!(
        none.keys.is_empty()
            && none.sessions.is_empty()
            && !none.hours.is_empty()
            && none.hours[0].presence.is_empty()
            && none.hours[0].measures.is_empty(),
        "another client: {none:?}"
    );
}

/// The work keys kept, as "client/agent/project".
pub(crate) fn work_keys(st: &Store) -> Vec<String> {
    let q = "SELECT client || '/' || agent || '/' || project_id FROM work_keys ORDER BY client, agent, project_id";
    st.read(|c| c.prepare(q)?.query_map([], |r| r.get(0))?.collect()).unwrap()
}

/// TestMergeWorkCounts (工单 #298): merging a project folds its work counts
/// into the kept one's: a key with no twin there is renamed, one with a
/// twin is folded into it, and nothing is counted twice or lost; owner
/// devices are sent the renamed key, the moved sessions and the hours
/// again; a turn counted afterwards under the merged id (it began before)
/// is the kept project's, after a restart too; merges chain.
#[test]
fn merge_work_counts() {
    let (dir, st) = store();
    let at = "2026-03-04T10:00:00Z".parse::<jiff::Timestamp>().unwrap().as_second();
    let turn = |st: &Store, id: &str, client: &str, project: &str, n: u32, start: i64| {
        let who = || Some(WorkWho { client: client.into(), agent: "fake".into(), project: project.into() });
        let ops = [op(id, who(), start, started(n, "")), op(id, who(), start + 600, completed(n, 100, 10))];
        st.write_batch(&ops).unwrap();
    };
    let merge = |st: &Store, from: &str, to: &str| {
        let m = crate::store::ProjectMerge { from: vec![from.into()], to: to.into() };
        st.write_batch(&[Box::new(WriteOp::<()> { merge: Some(m), ..Default::default() })]).unwrap();
    };
    let pull = |st: &Store, store: &[u8], after: u64| {
        st.pull_work(&PullWorkRequest { store: store.to_vec(), after, ..Default::default() }, |_, _| true).unwrap()
    };
    turn(&st, "s_a", "c_a", "acme", 1, at);
    turn(&st, "s_b", "c_a", "acme-2", 1, at);
    turn(&st, "s_c", "c_b", "acme", 1, at + 3600);
    let whole = |st: &Store| count_work(st, "UTC", "2026-03-04", 1, false);
    let before = whole(&st);
    assert_eq!((before.turns, before.sessions), (3, 3), "before: {before:?}");
    let first = pull(&st, b"another", 0);

    merge(&st, "acme", "acme-2");
    assert_eq!(work_keys(&st), ["c_a/fake/acme-2", "c_b/fake/acme-2"]);
    assert_eq!(whole(&st), before, "the counts changed");
    // s_a and s_b were at work in the same quarter under one key now: two
    // rows (one a session); their measures one row.
    let count =
        |t: &str| -> i64 { st.read(|c| c.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0))).unwrap() };
    assert_eq!((count("work_quarters"), count("work_measures")), (3, 2), "quarters, measures");
    let page = pull(&st, &first.store, first.seq);
    assert!(
        page.keys.len() == 1 && page.keys[0].client == "c_b" && page.keys[0].project_id == "acme-2",
        "keys sent again: {:?}",
        page.keys
    );
    assert!(
        page.sessions.len() == 1 && page.hours.len() == 1 && page.hours[0].hour == at / 3600,
        "sessions {:?}, hours {:?} sent again",
        page.sessions,
        page.hours
    );

    // A turn that began before the merge, counted after it.
    turn(&st, "s_a", "c_a", "acme", 2, at + 2 * 3600);
    assert_eq!(work_keys(&st), ["c_a/fake/acme-2", "c_b/fake/acme-2"], "after a late turn");
    // Merged again, into a third: the first merge follows.
    merge(&st, "acme-2", "acme-3");
    st.close();
    let st = Store::open(&dir.path().join("aided.db")).unwrap();
    turn(&st, "s_a", "c_a", "acme", 3, at + 3 * 3600);
    assert_eq!(work_keys(&st), ["c_a/fake/acme-3", "c_b/fake/acme-3"], "after a restart");
    let end = whole(&st);
    assert_eq!((end.turns, end.sessions), (5, 3), "at the end: {end:?}");
    for (id, want) in [("acme", "acme-3"), ("acme-2", "acme-3"), ("acme-3", ""), ("other", "")] {
        assert_eq!(st.merged_into(id).unwrap(), want, "{id}");
    }
    let merged = st.merged_projects().unwrap();
    assert!(merged.len() == 1 && merged["acme-3"] == ["acme", "acme-2"], "{merged:?}");
    // A project again under a merged id is that project, not the merge.
    let again = crate::Project { id: "acme".into(), path: "/w/acme".into(), ..Default::default() };
    st.put_project(&again).unwrap();
    assert_eq!(st.merged_into("acme").unwrap(), "", "acme is a project again");
}
