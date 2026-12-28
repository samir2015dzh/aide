//! The machine's database against Go's (the M plan §3): the Go helper
//! (`testdata/gostore`, built from internal/machine) writes an aided.db
//! with every table filled; the Rust store reads it, and the machine its
//! defaults and offers, then writes rows of its own into every table; the
//! Go helper reads those back through internal/machine's store.
//!
//! A module of the library's tests (lib.rs), for the store's internals.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use aide_identity::pb::{AgentDefaults, AgentSpeed, SetWorkspaceRoots, Workspace};
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{
    DiffStat, SessionEvent, SessionStatus, ToolResult, TurnCompleted, TurnStarted, Usage, UserMessage,
};
use buffa::EnumValue;
use serde_json::Value;

use crate::defaults::{K_AGENT_OFFERS, KeptOffers};
use crate::machine::{Config, Machine, STORE_NAME};
use crate::pending_m12::{Mode, Model, Offers, Provider, Settings};
use crate::store::{Project, ProjectMerge, SessionRow, Store, from_unix};
use crate::workcount::WorkWho;
use crate::writer::{IdemKey, TurnRec, WriteOp, Writer};

fn go_helper(dir: &Path) -> PathBuf {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let bin = dir.join("gostore");
    let st = Command::new("go")
        .current_dir(&repo)
        .args(["build", "-o"])
        .arg(&bin)
        .arg("./rust/crates/aide-machine/tests/testdata/gostore")
        .status()
        .expect("go build");
    assert!(st.success(), "go build of gostore failed");
    bin
}

fn run(bin: &Path, cmd: &str, db: &Path) -> Vec<u8> {
    let out = Command::new(bin).arg(cmd).arg(db).output().expect("gostore");
    assert!(out.status.success(), "gostore {cmd}: {}", String::from_utf8_lossy(&out.stderr));
    out.stdout
}

fn ts(secs: i64) -> buffa_types::google::protobuf::Timestamp {
    buffa_types::google::protobuf::Timestamp { seconds: secs, ..Default::default() }
}

fn quiet() -> crate::machine::Log {
    Arc::new(|_, _, _| {})
}

#[test]
fn go_store_rust_store_go_store() {
    let dir = tempfile::tempdir().unwrap();
    let bin = go_helper(dir.path());
    let db = dir.path().join(STORE_NAME);
    run(&bin, "write", &db);

    // Go's rows, read by Rust.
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
    let providers =
        [("deepseek", Provider::default()), ("claude", Provider::default()), ("rs-agent", Provider::default())]
            .into_iter()
            .map(|(n, p)| (n.to_string(), p))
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

    // Rust's rows, read by Go.
    let out: Value = serde_json::from_slice(&run(&bin, "read", &db)).unwrap();
    let p = &out["project"];
    assert_eq!(
        (p["ID"].as_str(), p["Name"].as_str(), p["DefaultBaseRef"].as_str()),
        (Some("rs-app"), Some("Rust 应用"), Some("main"))
    );
    assert_eq!(p["Agents"], serde_json::json!(["claude"]));
    let s = &out["session"];
    assert_eq!(s["title"], "Rust 的会话");
    assert_eq!(s["status"], "SESSION_STATUS_IDLE");
    assert_eq!(
        (s["model"].as_str(), s["effort"].as_str(), s["created"].as_i64()),
        (Some("sonnet"), Some("low"), Some(start))
    );
    assert_eq!((s["turns"].as_u64(), s["files"].as_u64(), s["seen_turns"].as_u64()), (Some(1), Some(4), Some(1)));
    assert_eq!(
        (s["seen_question"].as_str(), s["repo"].as_str(), s["account"].as_str()),
        (Some("q_rs"), Some("acme/widget"), Some("acct-2"))
    );
    assert_eq!(
        (s["pgid_start"].as_i64(), s["workspace"].as_str(), s["question_timeout"].as_i64()),
        (Some(7), Some("WORKSPACE_WORKTREE"), Some(-1))
    );
    assert_eq!(out["go_session_left"], false, "Rust deleted Go's session");
    assert_eq!(out["events"].as_array().map(Vec::len), Some(4));
    let t = &out["tool_output"];
    assert_eq!(
        (t["size"].as_u64(), t["len"].as_u64(), t["tail"].as_str()),
        (Some(long.len() as u64), Some(long.len() as u64), Some("8\nrs 2999\n"))
    );
    assert_eq!(out["commits"], serde_json::json!(["beef"]));
    assert_eq!(out["idem"], "s_rs");
    assert_eq!(out["sent_duplicate"], true);
    assert_eq!(out["grant_version"], 9);
    assert_eq!(out["port"].as_i64(), Some(rs_port));
    assert_eq!(out["merged_into"], "rs-app");
    assert_eq!(out["deleted"], serde_json::json!(["s_gone", "s_go"]));
    let o = &out["offers"];
    assert_eq!((o["models"].as_u64(), o["name"].as_str(), o["cost"].as_f64()), (Some(2), Some("M & 1"), Some(1.5)));
    assert_eq!((o["efforts"].clone(), o["efforts_nil"].clone()), (serde_json::json!(["low"]), Value::Bool(true)));
    assert_eq!((o["modes"].as_u64(), o["own_mode"].as_str(), o["format"].as_i64()), (Some(1), Some("code"), Some(4)));
    assert!(o["at"].as_str().is_some_and(|a| a.starts_with("20")), "{o}");
    assert_eq!(out["defaults"], serde_json::json!({"ok": true, "model": "m-1", "speed": "AGENT_SPEED_UNSPECIFIED"}));
    // The work Rust counted, as Go's PullWork gives it.
    let work = &out["work"];
    let keys = work["keys"].as_array().cloned().unwrap_or_default();
    assert!(
        keys.iter().any(|k| k["client"] == "c_rs" && k["agent"] == "claude" && k["projectId"] == "rs-app"),
        "{work}"
    );
    assert!(work["store"].as_str().is_some_and(|s| !s.is_empty()), "{work}");
    let text = work.to_string();
    assert!(
        text.contains("\"inputTokens\":\"300\"") || text.contains("\"inputTokens\":300"),
        "the turn's tokens: {work}"
    );
}
