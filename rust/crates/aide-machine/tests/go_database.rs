//! The machine's database as Go left it: an aided.db Go's machine wrote with
//! every table filled (tests/golden) is read, and the machine's defaults and
//! offers in it, and gone on with: a row into every table.
//!
//! A module of the library's tests (lib.rs), for the store's internals.

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use aide_identity::pb::{AgentDefaults, AgentSpeed, SetWorkspaceRoots, Workspace};
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{
    DiffStat, SessionEvent, SessionStatus, ToolResult, TurnCompleted, TurnStarted, Usage, UserMessage,
};
use aide_provider::{Mode, Model, Offers, Settings};
use buffa::EnumValue;

use crate::defaults::{K_AGENT_OFFERS, KeptOffers};
use crate::machine::{Config, Machine, STORE_NAME};
use crate::store::{Project, ProjectMerge, SessionRow, Store, from_unix, now_unix};
use crate::workcount::WorkWho;
use crate::writer::{IdemKey, TurnRec, WriteOp, Writer};

fn ts(secs: i64) -> buffa_types::google::protobuf::Timestamp {
    buffa_types::google::protobuf::Timestamp { seconds: secs, ..Default::default() }
}

fn quiet() -> crate::machine::Log {
    Arc::new(|_, _, _| {})
}

#[test]
fn reads_and_goes_on_with_go_s() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join(STORE_NAME);
    let mut to = std::fs::File::create(&db).unwrap();
    std::io::copy(&mut flate2::read::GzDecoder::new(&include_bytes!("golden/go-aided.db.gz")[..]), &mut to).unwrap();

    // An idempotency key holds for a day, and the file is older than that:
    // its row is as fresh here as when Go left it.
    let day = aide_sqlite::rusqlite::Connection::open(&db).unwrap();
    day.execute("UPDATE idempotency SET created_at=?", [now_unix()]).unwrap();
    drop(day);

    let st = Arc::new(Store::open(&db).unwrap());
    let p = st.project("go-app").unwrap().unwrap();
    assert_eq!(
        (p.path.as_str(), p.name.as_str(), p.dsh_preset.as_str(), p.agents.clone(), p.workspace),
        (
            "/srv/code/app",
            "应用",
            "read-only",
            vec!["claude".to_string(), "deepseek".to_string()],
            EnumValue::from(Workspace::WORKSPACE_WORKTREE)
        )
    );
    assert!(st.project("go-old").unwrap().unwrap().in_place());
    assert!(st.projects().unwrap().iter().all(|p| p.created > 0));
    let r = st.session("s_go").unwrap().unwrap();
    assert_eq!(
        (
            r.title.as_str(),
            r.agent.as_str(),
            r.model.as_str(),
            r.provider_ref.as_str(),
            r.effort.as_str(),
            r.mode.as_str()
        ),
        ("修复登录", "claude", "opus", "conv-s_go", "high", "plan")
    );
    assert_eq!(
        (r.status, r.workspace),
        (EnumValue::from(SessionStatus::SESSION_STATUS_IDLE), EnumValue::from(Workspace::WORKSPACE_WORKTREE))
    );
    assert_eq!((r.question_timeout, r.pgid, r.pgid_start), (600, 4242, 99));
    assert_eq!((r.created_at, r.updated_at), (from_unix(1772582400), from_unix(1772586000)));
    assert_eq!(
        (r.agent_model.as_str(), r.agent_effort.as_str(), r.conversation.as_str()),
        ("claude-opus-5-5", "xhigh", "conv")
    );
    assert_eq!(
        (r.repo.as_str(), r.repo_url.as_str(), r.repo_branch.as_str()),
        ("acme/widget", "https://github.com/acme/widget.git", "main")
    );
    assert_eq!(
        (r.seen.turns, r.seen.question_id.as_str(), r.seen.question_present, r.account.as_str()),
        (2, "q_1", true, "acct-1")
    );
    let ds = r.progress.diff_stat.as_option().unwrap();
    assert_eq!(
        (r.progress.turn_count, r.progress.last_message_excerpt.as_str(), ds.files_changed, ds.insertions),
        (3, "done", 2, 5)
    );
    assert_eq!(r.progress.usage.as_option().map(|u| u.input_tokens), Some(100));
    assert_eq!(st.session_by_provider_ref("claude", "conv-s_go").unwrap(), "s_go");
    let evs = st.events("s_go", 0, 10).unwrap();
    assert_eq!(evs.len(), 2);
    assert!(matches!(&evs[0].kind, Some(Kind::UserMessage(m)) if m.text == "hi from Go"));
    let mut whole = String::new();
    crate::views::read_tool_output(&st, "s_go", "go-call", |c| {
        whole.push_str(std::str::from_utf8(&c.data).unwrap());
        Ok(())
    })
    .unwrap();
    assert!(whole.starts_with("line 0\n") && whole.ends_with("line 1999\n"), "Go's DEFLATE, inflated");
    assert_eq!(st.turn_commit("s_go", 1).unwrap(), "c0ffee");
    assert_eq!(st.idempotent("c_go", "k_go").unwrap(), "s_go");
    assert!(st.reserve_sent_message("c_go", "s_go", "m_go", 7).unwrap(), "Go's reservation stands");
    assert_eq!(st.see_grant_version("g_go", 1).unwrap(), 4);
    let go_port = st.session_ports("s_go").unwrap();
    assert_eq!(go_port, crate::store::PORT_FIRST);
    assert_eq!(st.merged_into("go-merged").unwrap(), "go-app");
    let deleted = st.deleted_sessions().unwrap();
    assert_eq!(deleted.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), vec!["s_gone"]);
    assert_eq!(st.get("go-empty").unwrap(), Some(vec![]));
    let mut roots = SetWorkspaceRoots::default();
    assert!(st.get_proto("workspace_roots", &mut roots).unwrap());
    assert_eq!(roots.roots, vec!["/srv/code"]);
    let work_rows: i64 = st
        .read(|db| {
            db.query_row(
                "SELECT (SELECT count(*) FROM work_keys) + (SELECT count(*) FROM work_sessions) + (SELECT count(*) FROM work_quarters)
                 + (SELECT count(*) FROM work_measures) + (SELECT count(*) FROM work_hours)",
                [],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(work_rows, 5);
    // Every table the store has (the plan's 18 less turn_usage, which
    // migration 12 dropped), each with a row.
    let tables: Vec<String> = st
        .read(|db| {
            let mut q = db.prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")?;
            let rows = q.query_map([], |r| r.get(0))?;
            rows.collect()
        })
        .unwrap();
    assert_eq!(tables.len(), 17, "{tables:?}");
    for t in &tables {
        let n: i64 = st.read(|db| db.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0))).unwrap();
        assert!(n > 0, "Go left {t} empty");
    }
    assert_eq!(st.work_seq(), 1);

    // The machine's defaults and offers, from Go's kv (its proto and JSON).
    let providers = ["deepseek", "claude", "rs-agent"]
        .into_iter()
        .map(|n| (n.to_string(), Arc::new(aide_provider::fake::Provider) as Arc<dyn aide_provider::Provider>))
        .collect();
    let n = Machine::assemble(Config { providers, log: Some(quiet()), ..Default::default() }, st.clone(), "m".into());
    assert_eq!(n.agent_defaults("deepseek").effort, "high");
    assert_eq!(n.default_project("deepseek"), "go-app");
    {
        let c = n.mu.lock().unwrap();
        let o = &c.offers["deepseek"];
        assert_eq!(o.models[0].efforts, Some(vec!["high".to_string(), "max".to_string()]));
        assert_eq!((o.models[0].name.as_str(), o.models[0].input_cost_per_million), ("Pro <d>", 0.25));
        assert_eq!(o.models[1].efforts, None, "Go's nil, as nil");
        assert_eq!((o.modes.len(), o.own.mode.as_str()), (1, "ask"));
        assert_eq!(c.offers_at["deepseek"], Some(UNIX_EPOCH + Duration::new(1772582400, 5000)));
    }
    let raw = st.get(&format!("{K_AGENT_OFFERS}deepseek")).unwrap().unwrap();
    let kept = KeptOffers::from_json(&raw).unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("Pro <d>"), "Go escapes HTML in JSON");
    assert!(KeptOffers { at: kept.at, ..kept.clone() }.to_json().contains(r#""Name":"Pro \u003cd\u003e""#));
    // Byte for byte, where the time is in UTC (Go keeps a zone's offset).
    let raw = st.get(&format!("{K_AGENT_OFFERS}claude")).unwrap().unwrap();
    assert_eq!(KeptOffers::from_json(&raw).unwrap().to_json(), String::from_utf8(raw).unwrap());

    // Rust's rows, into every table.
    st.put_project(&Project {
        id: "rs-app".into(),
        path: "/srv/code/rs".into(),
        default_base_ref: "main".into(),
        workspace: EnumValue::from(Workspace::WORKSPACE_WORKTREE),
        description: "the Rust app".into(),
        agents: vec!["claude".into()],
        ..Default::default()
    })
    .unwrap();
    st.set_project_name("rs-app", "Rust 应用").unwrap();
    n.set_agent_defaults(&AgentDefaults {
        agent: "rs-agent".into(),
        model: "m-1".into(),
        speed: EnumValue::from(AgentSpeed::AGENT_SPEED_UNSPECIFIED),
        ..Default::default()
    })
    .unwrap();
    n.offered(
        "rs-agent",
        Offers {
            models: vec![
                Model {
                    id: "m-1".into(),
                    name: "M & 1".into(),
                    efforts: Some(vec!["low".into()]),
                    input_cost_per_million: 1.5,
                    ..Default::default()
                },
                Model { id: "m-2".into(), name: "M 2".into(), ..Default::default() },
            ],
            modes: vec![Mode { id: "code".into(), name: "Code".into() }],
            own: Settings { model: "m-1".into(), mode: "code".into(), ..Default::default() },
        },
    );
    let w: Writer<()> = Writer::new(st.clone(), quiet(), Box::new(|_, _| {}), Box::new(|_| {}));
    let who = WorkWho { client: "c_rs".into(), agent: "claude".into(), project: "rs-app".into() };
    let start = 1772582400;
    let mut row = SessionRow {
        id: "s_rs".into(),
        project_id: "rs-app".into(),
        agent: "claude".into(),
        status: EnumValue::from(SessionStatus::SESSION_STATUS_RUNNING),
        created_by: "c_rs".into(),
        grant_id: "g_rs".into(),
        model: "sonnet".into(),
        effort: "low".into(),
        workspace: EnumValue::from(Workspace::WORKSPACE_WORKTREE),
        question_timeout: -1,
        title: "Rust 的会话".into(),
        repo: "acme/widget".into(),
        account: "acct-2".into(),
        pgid_start: 7,
        created_at: from_unix(start),
        ..Default::default()
    };
    row.seen.turns = 1;
    row.seen.question_id = "q_rs".into();
    row.progress.turn_count = 1;
    row.progress.diff_stat = buffa::MessageField::some(DiffStat { files_changed: 4, ..Default::default() });
    let ev = |seq: u64, at: i64, kind: Kind| SessionEvent {
        seq,
        ts: buffa::MessageField::some(ts(at)),
        kind: Some(kind),
        ..Default::default()
    };
    let long: String = (0..3000).map(|i| format!("rs {i}\n")).collect();
    let ops = vec![
        WriteOp {
            session_id: "s_rs".into(),
            row: Some(row.clone()),
            ev: Some(ev(
                1,
                start,
                Kind::UserMessage(Box::new(UserMessage { text: "hi from Rust".into(), ..Default::default() })),
            )),
            idem: Some(IdemKey { client_id: "c_rs".into(), key: "k_rs".into(), session_id: "s_rs".into() }),
            ..Default::default()
        },
        WriteOp {
            session_id: "s_rs".into(),
            who: Some(who.clone()),
            ev: Some(ev(2, start + 1, Kind::TurnStarted(Box::new(TurnStarted { turn: 1, ..Default::default() })))),
            ..Default::default()
        },
        WriteOp {
            session_id: "s_rs".into(),
            ev: Some(ev(
                3,
                start + 2,
                Kind::ToolResult(Box::new(ToolResult {
                    call_id: "rs-call".into(),
                    summary: long[..64].into(),
                    ..Default::default()
                })),
            )),
            output: long.clone(),
            ..Default::default()
        },
        WriteOp {
            session_id: "s_rs".into(),
            who: Some(who),
            row: Some(SessionRow { status: EnumValue::from(SessionStatus::SESSION_STATUS_IDLE), ..row.clone() }),
            ev: Some(ev(
                4,
                start + 121,
                Kind::TurnCompleted(Box::new(TurnCompleted {
                    turn: 1,
                    result: "ok".into(),
                    usage: buffa::MessageField::some(Usage {
                        input_tokens: 300,
                        output_tokens: 40,
                        ..Default::default()
                    }),
                    ..Default::default()
                })),
            )),
            turn: Some(TurnRec { session_id: "s_rs".into(), turn: 1, commit: "beef".into() }),
            ..Default::default()
        },
        WriteOp {
            merge: Some(ProjectMerge { from: vec!["rs-merged".into()], to: "rs-app".into() }),
            ..Default::default()
        },
    ];
    for op in ops {
        w.sync_blocking(op).unwrap();
    }
    w.close();
    assert!(!st.reserve_sent_message("c_rs", "s_rs", "m_rs", 1).unwrap());
    assert_eq!(st.see_grant_version("g_rs", 9).unwrap(), 9);
    let rs_port = st.session_ports("s_rs").unwrap();
    st.delete_session(&r).unwrap();
    st.close();
    drop(n);

    // All of it there when it is opened again.
    let st = Store::open(&db).unwrap();
    let p = st.project("rs-app").unwrap().unwrap();
    assert_eq!(
        (p.name.as_str(), p.default_base_ref.as_str(), p.agents),
        ("Rust 应用", "main", vec!["claude".to_string()])
    );
    let s = st.session("s_rs").unwrap().unwrap();
    row.status = EnumValue::from(SessionStatus::SESSION_STATUS_IDLE);
    assert_eq!((s.title, s.status, s.model, s.effort), (row.title, row.status, row.model, row.effort));
    assert_eq!((s.created_at, s.workspace, s.question_timeout), (row.created_at, row.workspace, row.question_timeout));
    assert_eq!((s.repo, s.account, s.pgid_start), (row.repo, row.account, row.pgid_start));
    assert_eq!((s.seen.turns, s.seen.question_id, s.progress), (row.seen.turns, row.seen.question_id, row.progress));
    assert!(st.session("s_go").unwrap().is_none(), "Go's session, deleted");
    assert_eq!(st.deleted_sessions().unwrap().iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["s_gone", "s_go"]);
    assert_eq!(st.events("s_rs", 0, 10).unwrap().len(), 4);
    let mut whole = String::new();
    crate::views::read_tool_output(&st, "s_rs", "rs-call", |c| {
        whole.push_str(std::str::from_utf8(&c.data).unwrap());
        Ok(())
    })
    .unwrap();
    assert_eq!(whole, long);
    assert_eq!(st.turn_commit("s_rs", 1).unwrap(), "beef");
    assert_eq!(st.idempotent("c_rs", "k_rs").unwrap(), "s_rs");
    assert!(st.reserve_sent_message("c_rs", "s_rs", "m_rs", 1).unwrap(), "sent already");
    assert_eq!(st.session_ports("s_rs").unwrap(), rs_port);
    assert_eq!(st.merged_into("rs-merged").unwrap(), "rs-app");
    let raw = st.get(&format!("{K_AGENT_OFFERS}rs-agent")).unwrap().unwrap();
    let o = KeptOffers::from_json(&raw).unwrap();
    assert!(String::from_utf8_lossy(&raw).contains(r#""Name":"M \u0026 1""#), "as Go wrote JSON");
    assert!(o.at.unwrap() > UNIX_EPOCH + Duration::from_secs(1772582400));
    let work: (String, i64) = st
        .read(|db| {
            db.query_row(
                "SELECT client, input_tokens FROM work_keys JOIN work_measures USING (k) WHERE project_id = 'rs-app'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        })
        .unwrap();
    assert_eq!(work, ("c_rs".to_string(), 300));
}
