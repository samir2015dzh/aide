//! agyapp_test.go and stats_search_test.go.

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, SystemTime};

use aide_sqlite::rusqlite::{Connection, params};

use super::agyfixture::{self, pb_bytes, pb_varint, step};
use super::db::{RawCategoryChild, RawCategoryGroup};
use super::stats::{
    CacheArgs, SpeedSample, annotate_turn_cache_anomalies, build_cache_status, compute_speed_sample, robust_peak_tps,
};
use super::*;

const ID_A: &str = "0f3c2a1e-6b7d-4c8e-9a10-111111111111";
const ID_B: &str = "1f3c2a1e-6b7d-4c8e-9a10-222222222222";
const ID_C: &str = "2f3c2a1e-6b7d-4c8e-9a10-333333333333";
const ID_D: &str = "3f3c2a1e-6b7d-4c8e-9a10-444444444444";
const ID_MERGE: &str = "4f3c2a1e-6b7d-4c8e-9a10-555555555555";
const ID_SPLIT: &str = "5f3c2a1e-6b7d-4c8e-9a10-666666666666";
const ID_CODE: &str = "6f3c2a1e-6b7d-4c8e-9a10-777777777777";

/// A time written RFC 3339.
fn at(s: &str) -> SystemTime {
    let t = transcript::parse_rfc3339(s).flatten().unwrap();
    SystemTime::UNIX_EPOCH + Duration::from_nanos(t as u64)
}

fn nanos(t: SystemTime) -> i128 {
    system_time(t)
}

fn write(path: &Path, s: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, s).unwrap();
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn text(e: &sv1::SessionEvent) -> (String, bool) {
    match &e.kind {
        Some(Kind::UserMessage(u)) => (u.text.clone(), true),
        Some(Kind::AgentMessage(a)) => (a.text.clone(), false),
        _ => (String::new(), false),
    }
}

fn ts_at(t: &TsField) -> i128 {
    as_time(t)
}

#[test]
fn list_and_read() {
    let home = tempfile::tempdir().unwrap();
    let dir = folder(&s(home.path()));
    let d = Path::new(&dir);
    let t0 = at("2026-11-29T09:00:00.5Z");
    let m = Duration::from_secs(60);

    // A: the database, its title in annotations (escaped, Chinese).
    let _a = agyfixture::db(
        d,
        ID_A,
        "file:///home/o/proj%20x",
        &[
            (14, step(19, 2, "帮我看看这个 bug", t0)),
            (7, vec![0xff, 0x01]), // a step of another type, not read
            (15, step(20, 1, "  好的，问题在 main.go  ", t0 + m)),
            (14, step(19, 1, "second ask (text in field 1)", t0 + 2 * m)),
            (15, step(20, 8, "reply in field 8", t0 + 3 * m)),
        ],
    );
    write(&d.join("annotations").join(format!("{ID_A}.pbtxt")), "title: \"\\344\\277\\256 bug \\\"x\\\"\"\nother: 1\n");

    // B: a database it can't read (no table of steps), and a plain log.
    std::fs::create_dir_all(d.join("conversations")).unwrap();
    Connection::open(d.join("conversations").join(format!("{ID_B}.db")))
        .unwrap()
        .execute_batch("CREATE TABLE other (x)")
        .unwrap();
    write(
        &d.join("brain").join(ID_B).join(".system_generated/logs/transcript_full.jsonl"),
        concat!(
            r#"{"type":"SYSTEM_MESSAGE","content":"ignored","workspaces":[{"uri":"file:///home/o/other"}]}"#,
            "\n",
            r#"{"type":"USER_INPUT","source":"USER_EXPLICIT","content":"<ctx>x</ctx><USER_REQUEST>log ask</USER_REQUEST>","created_at":"2026-11-28T10:00:00Z"}"#,
            "\n",
            r#"{"type":"USER_INPUT","source":"SYSTEM","content":"not the owner's"}"#,
            "\n",
            r#"{"type":"PLANNER_RESPONSE","response":{"text":"log reply"},"createdAt":{"seconds":1795860060}}"#,
            "\n\n"
        ),
    );
    // C: an older version's encrypted file only.
    write(&d.join("conversations").join(format!("{ID_C}.pb")), "\u{8a}\u{11}garbage");
    // D: a plain log that isn't JSON.
    write(&d.join("brain").join(ID_D).join(".system_generated/logs/transcript.jsonl"), "not json\n");
    // Not conversations: names that aren't ids.
    write(&d.join("conversations/notes.db"), "");
    write(&d.join("brain/tempmediaStorage/x.png"), "");

    let ss = list(&dir);
    assert_eq!(ss.len(), 4, "{ss:?}");
    let by = |id: &str| ss.iter().find(|x| x.session_id == id).unwrap();
    let a = by(ID_A);
    assert_eq!(
        (a.title.as_str(), a.source.as_str(), a.error.as_str(), a.turns, a.cwd.as_str()),
        ("修 bug \"x\"", "db", "", 4, "/home/o/proj x")
    );
    assert_eq!(ts_at(&a.created_at), nanos(t0));
    let b = by(ID_B);
    assert_eq!(
        (b.source.as_str(), b.title.as_str(), b.turns, b.cwd.as_str(), b.error.as_str()),
        ("transcript", "log ask", 2, "/home/o/other", "")
    );
    let c = by(ID_C);
    assert!(c.source.is_empty() && c.error.contains("encrypted") && c.title.is_empty(), "{c:?}");
    let dd = by(ID_D);
    assert!(dd.source.is_empty() && dd.error.contains("can't be read yet"), "{dd:?}");

    let (_, evs) = read(&dir, ID_A).unwrap();
    let want = [
        ("帮我看看这个 bug", true),
        ("好的，问题在 main.go", false),
        ("second ask (text in field 1)", true),
        ("reply in field 8", false),
    ];
    assert_eq!(evs.len(), want.len());
    for (i, (w, user)) in want.iter().enumerate() {
        assert_eq!(text(&evs[i]), (w.to_string(), *user), "event {i}");
        assert_eq!(evs[i].seq, i as u64 + 1);
    }
    assert_eq!(ts_at(&evs[1].ts), nanos(t0 + m));

    let (_, evs) = read(&dir, ID_B).unwrap();
    assert_eq!(evs.len(), 2);
    assert_eq!(text(&evs[1]).0, "log reply");
    assert_eq!(evs[1].ts.as_option().unwrap().seconds, 1795860060);

    assert_eq!(read(&dir, "../../etc/passwd").unwrap_err(), NoSession);
    assert_eq!(read(&dir, "9f3c2a1e-6b7d-4c8e-9a10-999999999999").unwrap_err(), NoSession);
    assert!(list(&s(&home.path().join("nothing"))).is_empty());
}

/// The app keeps writing while Aide reads: what it writes next is read
/// next time, and reading changes none of its files.
#[test]
fn reads_while_the_app_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = folder(&s(tmp.path()));
    let path = Path::new(&dir).join("conversations").join(format!("{ID_A}.db"));
    let t0 = SystemTime::now() - Duration::from_secs(3600);
    let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(t0.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs());
    let db = agyfixture::db(Path::new(&dir), ID_A, "file:///C:/Users/o/repo", &[(14, step(19, 2, "first", t0))]);
    let ss = list(&dir);
    assert!(ss.len() == 1 && ss[0].turns == 1 && ss[0].cwd == r"C:\Users\o\repo", "{ss:?}");
    let before = std::fs::read(&path).unwrap();
    db.execute("INSERT INTO steps VALUES (5, 15, ?)", params![step(20, 1, "answer", t0 + Duration::from_secs(60))])
        .unwrap();
    std::thread::sleep(Duration::from_millis(10)); // a new modification time
    let (_, evs) = read(&dir, ID_A).unwrap();
    assert_eq!(evs.len(), 2);
    assert_eq!(text(&evs[1]).0, "answer");
    assert_eq!(before, std::fs::read(&path).unwrap(), "reading changed the database file");
    // The app closed: its WAL checkpointed and gone. Still read, read-only.
    drop(db);
    assert!(!Path::new(&format!("{}-wal", path.display())).exists(), "the WAL is still there");
    let (_, evs) = read(&dir, ID_A).unwrap();
    assert_eq!(evs.len(), 2);
    let ss = list(&dir);
    assert!(ss[0].source == "db" && ss[0].error.is_empty(), "{:?}", ss[0]);
    assert!(!Path::new(&format!("{}-wal", path.display())).exists(), "reading left a WAL");
}

#[test]
fn file_path_reads_file_uris() {
    for (input, want) in [
        ("file:///home/o/a%20b", "/home/o/a b"),
        ("file:///c%3A/Users/o/repo", r"c:\Users\o\repo"),
        ("file://server/share/x", r"\\server\share\x"),
        ("https://example.com/x", ""),
        ("", ""),
        ("file:///a%zz", ""),
        ("file://ser ver/x", ""),
        ("file://host", ""),
        ("file:///x/y?q=1#frag", "/x/y"),
        ("file://localhost/x", "/x"),
    ] {
        assert_eq!(db::file_path(input), want, "{input}");
    }
}

/// Listing many conversations neither keeps every one read whole nor
/// reads again those whose files are as they were (工单 #239 I-04).
#[test]
fn i04_list_cache_bounded() {
    let reply = "x".repeat(100 << 10);
    let body = |i: usize, ask: &str| {
        format!(
            "{{\"type\":\"USER_INPUT\",\"source\":\"USER_EXPLICIT\",\"content\":\"<USER_REQUEST>{ask} {i:04}</USER_REQUEST>\",\"created_at\":\"2026-11-28T10:00:00Z\"}}\n{{\"type\":\"PLANNER_RESPONSE\",\"response\":{{\"text\":\"{reply}\"}},\"createdAt\":{{\"seconds\":1795860060}}}}\n"
        )
    };
    let archive = |n: usize, tmp: &Path| -> (String, Vec<std::path::PathBuf>) {
        let dir = folder(&s(tmp));
        let logs: Vec<_> = (0..n)
            .map(|i| {
                let p = Path::new(&dir)
                    .join("brain")
                    .join(format!("0f3c2a1e-6b7d-4c8e-9a10-{i:012}"))
                    .join(".system_generated/logs/transcript.jsonl");
                write(&p, &body(i, "ask"));
                p
            })
            .collect();
        (dir, logs)
    };

    // 400 conversations of 100 KiB: what is kept of them is bounded.
    let t1 = tempfile::tempdir().unwrap();
    let (dir, _) = archive(400, t1.path());
    assert_eq!(list(&dir).len(), 400);
    {
        let c = CONVS.lock().unwrap();
        assert!(c.weight <= c.max + (1 << 20), "kept {} MiB of conversations", c.weight >> 20);
        assert!(c.m.len() < 400);
    }

    // 600: listed again unchanged, none is read again. Each file is
    // rewritten with its size and time: read again, it would say ASK.
    let t2 = tempfile::tempdir().unwrap();
    let (dir, logs) = archive(600, t2.path());
    assert_eq!(list(&dir).len(), 600);
    for (i, p) in logs.iter().enumerate() {
        let mtime = std::fs::metadata(p).unwrap().modified().unwrap();
        write(p, &body(i, "ASK"));
        std::fs::File::options().write(true).open(p).unwrap().set_modified(mtime).unwrap();
    }
    let again = list(&dir).iter().filter(|x| x.title.starts_with("ASK")).count();
    assert_eq!(again, 0, "unchanged conversations read again");
}

#[test]
fn folders_for_and_multi_folder_merge() {
    let gem = tempfile::tempdir().unwrap();
    let primary = gem.path().join("antigravity");
    std::fs::create_dir_all(&primary).unwrap();
    let env = vec![format!("GEMINI_HOME={}", gem.path().display())];
    assert_eq!(folders_for(&env), vec![s(&primary)]);
    let cli = gem.path().join("antigravity-cli");
    std::fs::create_dir_all(&cli).unwrap();
    let got = folders_for(&env);
    assert_eq!(got, vec![s(&primary), s(&cli)]);

    // The .db in primary, transcript_full.jsonl in cli, for one id.
    let t0 = at("2026-11-30T10:00:00Z");
    let _db = agyfixture::db(
        &primary,
        ID_SPLIT,
        "file:///workspace/split-proj",
        &[
            (14, step(19, 2, "<USER_REQUEST>inspect split folders</USER_REQUEST>", t0)),
            (15, step(20, 1, "Split archive answer", t0 + Duration::from_secs(10))),
        ],
    );
    write(
        &cli.join("brain").join(ID_SPLIT).join(".system_generated/logs/transcript_full.jsonl"),
        concat!(
            r#"{"type":"USER_INPUT","source":"USER_EXPLICIT","step_index":0,"content":"<USER_REQUEST>inspect split folders</USER_REQUEST>","created_at":"2026-11-30T10:00:00Z"}"#,
            "\n",
            r#"{"type":"PLANNER_RESPONSE","step_index":1,"model":"gemini-4-neon","input_tokens":5000,"cache_read_tokens":4000,"output_tokens":200,"response":"Split archive answer","tool_calls":[{"call_id":"call-1","name":"view_file","args":{"AbsolutePath":"/workspace/split-proj/app.go"}}],"created_at":"2026-11-30T10:00:05Z"}"#,
            "\n",
            r#"{"type":"GENERIC","step_index":2,"content":"Created At: 2026-11-30T10:00:05Z\nCompleted At: 2026-11-30T10:00:06Z\npackage main\n"}"#,
            "\n"
        ),
    );
    let listed = list_folders(&got);
    assert_eq!(listed.len(), 1);
    let l = &listed[0];
    assert!(
        l.session_id == ID_SPLIT
            && l.tool_calls == 1
            && l.model == "gemini-4-neon"
            && l.user_turns == 1
            && l.turns == 2,
        "{l:?}"
    );
    let (sess, evs, st) = read_folders(&got, ID_SPLIT, t0 + Duration::from_secs(30)).unwrap();
    assert!(sess.cwd == "/workspace/split-proj" && evs.len() == 4, "{sess:?} {}", evs.len());
    assert!(st.cache_read_tokens == 4000 && st.uncached_input_tokens == 5000, "{st:?}");
    assert_eq!(st.cache_status.as_option().unwrap().warmth, "hot");
}

#[test]
fn read_brain_artifacts_safely() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = folder(&s(tmp.path()));
    let base = Path::new(&dir).join("brain").join(ID_MERGE);
    write(&base.join("task.md"), "  # Tasks\n- [x] Ship #207\n");
    write(&base.join("implementation_plan.md"), "# Plan\nDetails");
    write(&base.join("walkthrough.md"), "# Walkthrough\nPassed");
    assert_eq!(
        read_brain_artifacts(&dir, ID_MERGE),
        ("# Tasks\n- [x] Ship #207".into(), "# Plan\nDetails".into(), "# Walkthrough\nPassed".into())
    );
    // Not a path for an id, nor a link.
    assert_eq!(read_brain_artifacts(&dir, &format!("../{ID_MERGE}")), Default::default());
    let other = tempfile::tempdir().unwrap();
    let secret = other.path().join("secret.md");
    write(&secret, "do not read");
    std::fs::remove_file(base.join("walkthrough.md")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&secret, base.join("walkthrough.md")).unwrap();
        assert_eq!(read_brain_artifacts(&dir, ID_MERGE).2, "");
    }
}

/// stats_search_test.go's genFixture.
#[derive(Default)]
pub(crate) struct GenFixture {
    pub step_indices: Vec<u64>,
    pub model_enum: u64,
    pub model_name: &'static str,
    pub in_tok: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub out_tok: u64,
    pub think_tok: u64,
    pub ttft_ms: u64,
    pub stream_ms: u64,
    pub max_tok: u64,
    pub used_tok: u64,
    pub categories: Vec<RawCategoryGroup>,
    pub err_text: &'static str,
}

fn pb_ts(t: SystemTime) -> Vec<u8> {
    let (secs, ns) = agyfixture::unix_parts(t);
    let b = pb_varint(Vec::new(), 1, secs as u64);
    if ns > 0 { pb_varint(b, 2, u64::from(ns)) } else { b }
}

fn pb_duration_ms(ms: u64) -> Vec<u8> {
    let mut b = Vec::new();
    if ms >= 1000 {
        b = pb_varint(b, 1, ms / 1000);
    }
    let rem = (ms % 1000) * 1_000_000;
    if rem > 0 || ms == 0 {
        b = pb_varint(b, 2, rem);
    }
    b
}

fn pb_step_meta(created: Option<SystemTime>, completed: Option<SystemTime>) -> Vec<u8> {
    let mut b = Vec::new();
    if let Some(c) = created {
        b = pb_bytes(b, 1, &pb_ts(c));
    }
    if let Some(c) = completed {
        b = pb_bytes(b, 7, &pb_ts(c));
        b = pb_bytes(b, 8, &pb_ts(c));
    }
    b
}

pub(crate) fn encode_gen_metadata_blob(g: &GenFixture) -> Vec<u8> {
    let mut usage = Vec::new();
    for (n, v) in [(2, g.in_tok), (3, g.out_tok), (5, g.cache_read), (6, g.cache_write), (9, g.think_tok)] {
        if v > 0 {
            usage = pb_varint(usage, n, v);
        }
    }
    let mut chat = Vec::new();
    if g.model_enum > 0 {
        chat = pb_varint(chat, 3, g.model_enum);
    }
    if !g.model_name.is_empty() {
        chat = pb_bytes(chat, 21, g.model_name.as_bytes());
    }
    if !usage.is_empty() {
        chat = pb_bytes(chat, 4, &usage);
    }
    if g.ttft_ms > 0 {
        chat = pb_bytes(chat, 11, &pb_duration_ms(g.ttft_ms));
    }
    if g.stream_ms > 0 {
        chat = pb_bytes(chat, 12, &pb_duration_ms(g.stream_ms));
    }
    if g.max_tok > 0 || g.used_tok > 0 || !g.categories.is_empty() {
        let mut bd = Vec::new();
        for cat in &g.categories {
            let mut grp = pb_varint(pb_bytes(Vec::new(), 1, cat.label.as_bytes()), 4, cat.tokens);
            for ch in &cat.children {
                grp = pb_bytes(grp, 5, &pb_varint(pb_bytes(Vec::new(), 1, ch.label.as_bytes()), 3, ch.tokens));
            }
            bd = pb_bytes(bd, 1, &grp);
        }
        let mut ctx = Vec::new();
        if g.used_tok > 0 {
            ctx = pb_varint(ctx, 1, g.used_tok);
        }
        if !bd.is_empty() {
            ctx = pb_bytes(ctx, 3, &bd);
        }
        if g.max_tok > 0 {
            ctx = pb_varint(ctx, 4, g.max_tok);
        }
        chat = pb_bytes(chat, 9, &pb_bytes(Vec::new(), 10, &ctx));
    }
    let mut root = Vec::new();
    if !chat.is_empty() {
        root = pb_bytes(root, 1, &chat);
    }
    for &si in &g.step_indices {
        root = pb_varint(root, 2, si);
    }
    if !g.err_text.is_empty() {
        root = pb_bytes(root, 5, g.err_text.as_bytes());
    }
    root
}

fn encode_checkpoint_payload(summary: &str, artifacts: usize) -> Vec<u8> {
    let mut cp = Vec::new();
    if !summary.is_empty() {
        cp = pb_bytes(cp, 5, summary.as_bytes());
    }
    for _ in 0..artifacts {
        cp = pb_bytes(cp, 14, &pb_bytes(Vec::new(), 1, b"artifact.md"));
    }
    pb_bytes(Vec::new(), 30, &cp)
}

fn cat(label: &str, tokens: u64, children: &[(&str, u64)]) -> RawCategoryGroup {
    RawCategoryGroup {
        key: String::new(),
        label: label.into(),
        tokens,
        children: children.iter().map(|(l, t)| RawCategoryChild { label: (*l).into(), tokens: *t }).collect(),
    }
}

/// A step: idx, type, status, metadata, payload.
type StepRow = (i64, i64, i64, Vec<u8>, Vec<u8>);

#[test]
fn db_and_transcript_merge_and_detailed_stats() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = folder(&s(tmp.path()));
    let db_path = Path::new(&dir).join("conversations").join(format!("{ID_MERGE}.db"));
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    let db = Connection::open(&db_path).unwrap();
    db.execute_batch(
        "CREATE TABLE trajectory_metadata_blob (id TEXT PRIMARY KEY, data BLOB);
         CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, status INTEGER, metadata BLOB, step_payload BLOB);
         CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);",
    )
    .unwrap();
    db.execute(
        "INSERT INTO trajectory_metadata_blob VALUES ('main', ?)",
        params![pb_bytes(Vec::new(), 7, b"file:///workspace/merge-app")],
    )
    .unwrap();
    let t0 = at("2026-11-30T11:00:00Z");
    let sec = |n: u64| Duration::from_secs(n);
    let (t1, t_comp, t2, t3) = (t0 + sec(15), t0 + sec(40), t0 + sec(60), t0 + sec(90));
    let rows: Vec<StepRow> = vec![
        (
            0,
            14,
            3,
            pb_step_meta(Some(t0), Some(t0)),
            step(19, 2, "<ctx>meta</ctx><USER_REQUEST>run unit tests</USER_REQUEST>", t0),
        ),
        (1, 15, 3, pb_step_meta(Some(t1), Some(t1 + sec(4))), step(20, 1, "Running tests and checking results.", t1)),
        // A cleared checkpoint (status 4), then the active compaction (status 3).
        (
            4,
            23,
            4,
            pb_step_meta(Some(t_comp - sec(5)), Some(t_comp - sec(4))),
            encode_checkpoint_payload("Older summary text for earlier turn.", 1),
        ),
        (
            5,
            23,
            3,
            pb_step_meta(Some(t_comp), Some(t_comp + sec(1))),
            encode_checkpoint_payload(&"Compacted conversation summary ".repeat(80), 2),
        ),
        (6, 14, 3, pb_step_meta(Some(t2), Some(t2)), step(19, 2, "<USER_REQUEST>fix failing check</USER_REQUEST>", t2)),
        (7, 15, 3, pb_step_meta(Some(t3), Some(t3 + sec(5))), step(20, 1, "Fixed the failing check cleanly.", t3)),
    ];
    for r in &rows {
        db.execute(
            "INSERT INTO steps (idx, step_type, status, metadata, step_payload) VALUES (?, ?, ?, ?, ?)",
            params![r.0, r.1, r.2, r.3, r.4],
        )
        .unwrap();
    }
    // Turn 1: 80% from the cache. Turn 2, 75 s later on about as much context:
    // none from it ("cleared"); its categories (333 each) apportioned to
    // 105,000 exactly, Skills out of System Prompt.
    let gen1 = encode_gen_metadata_blob(&GenFixture {
        step_indices: vec![1],
        model_enum: 1427,
        in_tok: 20_000,
        cache_read: 80_000,
        out_tok: 400,
        think_tok: 150,
        ttft_ms: 600,
        stream_ms: 2_000,
        max_tok: 1_000_000,
        used_tok: 100_000,
        ..Default::default()
    });
    let gen2 = encode_gen_metadata_blob(&GenFixture {
        step_indices: vec![7],
        model_enum: 1427,
        in_tok: 105_000,
        out_tok: 600,
        think_tok: 250,
        ttft_ms: 1_000,
        stream_ms: 3_000,
        max_tok: 1_000_000,
        used_tok: 105_000,
        categories: vec![
            cat("System Prompt", 333, &[("Core", 222), ("Skills", 111)]),
            cat("Tools", 333, &[]),
            cat("Chat Messages", 333, &[]),
        ],
        ..Default::default()
    });
    db.execute("INSERT INTO gen_metadata (idx, data) VALUES (0, ?), (1, ?)", params![gen1, gen2]).unwrap();
    let lines = [
        r#"{"type":"USER_INPUT","source":"USER_EXPLICIT","step_index":0,"content":"<ctx>meta</ctx><USER_REQUEST>run unit tests</USER_REQUEST>","created_at":"2026-11-30T11:00:00Z"}"#,
        r#"{"type":"PLANNER_RESPONSE","step_index":1,"response":"Running tests and checking results.","tool_calls":[{"id":"tc-shell-1","name":"run_command","args":{"CommandLine":"go test ./...","toolSummary":"Run unit tests"}}],"created_at":"2026-11-30T11:00:15Z"}"#,
        r#"{"type":"GENERIC","step_index":2,"content":"Created At: 2026-11-30T11:00:16Z\nCompleted At: 2026-11-30T11:00:18Z\nThe command exited with code 1\nFAIL\texample/pkg\t0.12s"}"#,
        r#"{"type":"ERROR_MESSAGE","step_index":3,"error":{"message":"Transient upstream stream glitch"},"created_at":"2026-11-30T11:00:25Z"}"#,
        r#"{"type":"USER_INPUT","source":"USER_EXPLICIT","step_index":6,"content":"<USER_REQUEST>fix failing check</USER_REQUEST>","created_at":"2026-11-30T11:01:00Z"}"#,
        r#"{"type":"PLANNER_RESPONSE","step_index":7,"response":"Fixed the failing check cleanly.","tool_calls":[{"call_id":"tc-edit-2","name":"apply_edits","args":{"TargetFile":"/workspace/merge-app/check.go"}}],"created_at":"2026-11-30T11:01:30Z"}"#,
        r#"{"type":"GENERIC","step_index":8,"content":"Created At: 2026-11-30T11:01:31Z\nCompleted At: 2026-11-30T11:01:32Z\nApplied 1 hunk to check.go"}"#,
    ];
    write(
        &Path::new(&dir).join("brain").join(ID_MERGE).join(".system_generated/logs/transcript_full.jsonl"),
        &(lines.join("\n") + "\n"),
    );

    let (sess, evs, st) = read_detailed(&dir, ID_MERGE, t3 + sec(120)).unwrap();
    assert!(sess.source == "db" && sess.cwd == "/workspace/merge-app", "{sess:?}");
    assert_eq!(sess.model, "Gemini 4 Carbon (High)");
    // #184: Turns counts user and agent messages (4), UserTurns the user's (2).
    assert_eq!((sess.turns, sess.user_turns, sess.tool_calls, sess.error_count), (4, 2, 2, 1));
    assert_eq!(evs.len(), 9);
    for (i, ev) in evs.iter().enumerate() {
        assert_eq!(ev.seq, i as u64 + 1);
    }
    let Some(Kind::ToolCall(tc1)) = &evs[2].kind else { panic!("{:?}", evs[2]) };
    assert!(tc1.call_id == "tc-shell-1" && tc1.kind == "shell" && tc1.title == "Run unit tests", "{tc1:?}");
    let Some(Kind::ToolResult(tr1)) = &evs[3].kind else { panic!("{:?}", evs[3]) };
    assert!(
        tr1.call_id == "tc-shell-1"
            && tr1.is_error
            && !tr1.summary.contains("Created At:")
            && tr1.summary.contains("FAIL\texample/pkg"),
        "{tr1:?}"
    );
    let Some(Kind::Error(e)) = &evs[4].kind else { panic!("{:?}", evs[4]) };
    assert_eq!(e.message, "Transient upstream stream glitch");

    assert!(
        st.source == "archive_db" && st.context_used_tokens == 105_000 && st.context_max_tokens == 1_000_000,
        "{st:?}"
    );
    assert_eq!(st.context_categories.len(), 4, "{:?}", st.context_categories);
    assert!(st.context_categories.iter().all(|c| c.key != "free"));
    assert!(st.context_categories.iter().any(|c| c.key == "skills" && c.label == "Skills"));
    assert_eq!(st.context_categories.iter().map(|c| c.tokens).sum::<u64>(), st.context_used_tokens);
    let cp = &st.compactions;
    assert!(cp.len() == 2 && !cp[0].active && cp[1].active && cp[1].summary_tokens_est >= 500, "{cp:?}");
    assert_eq!(st.compaction_count, 2);
    assert_eq!(
        (st.uncached_input_tokens, st.cache_read_tokens, st.output_tokens, st.thinking_tokens),
        (125_000, 80_000, 1_000, 400)
    );
    assert_eq!((st.avg_ttft_ms, st.tokens_per_second, st.peak_tokens_per_second), (800, 200.0, 200.0));
    // gemini-4-carbon: (125000*4 + 80000*0.2 + 1000*20) / 1e6 = 0.536 USD.
    assert!((st.reference_cost_usd - 0.536).abs() < 1e-6, "{}", st.reference_cost_usd);
    assert!(st.cache_anomaly_count == 1 && st.turns[1].cache_anomaly == "cleared", "{:?}", st.turns);
    let cs = st.cache_status.as_option().unwrap();
    assert_eq!(
        (cs.warmth.as_str(), cs.last_drop_cause.as_str(), cs.last_drop_wasted_tokens),
        ("warm", "cleared", 80_000)
    );
    // Cold past the 300 s TTL.
    let cold = read_stats(&dir, ID_MERGE, t3 + sec(305)).unwrap();
    assert_eq!(cold.cache_status.as_option().unwrap().warmth, "cold");
}

#[test]
fn model_context_window_and_pricing() {
    for (model, want) in [
        ("gemini-4-carbon", 1_000_000),
        ("Gemini 3.8 Flash (Medium)", 1_000_000),
        ("provider::gpt-6-preview", 1_000_000),
        ("openai/gpt-5.4-turbo", 1_000_000),
        ("gpt-4.1-mini", 1_000_000),
        ("gpt-5-high", 400_000),
        ("Claude Opus 5.5 (High)", 200_000),
        ("o3-mini", 200_000),
        ("o4-mini", 200_000),
        ("Orchestrator (Claude Sonnet 4.6)", 200_000),
        ("Orchestrator (Argon)", 1_000_000),
        ("deepseek-chat", 128_000),
        ("gpt-4o-2026", 128_000),
        ("custom-unknown-llm", 200_000),
    ] {
        assert_eq!(estimate_model_context_window(model), want, "{model}");
    }
    let m = 1_000_000;
    for (model, (u, cr, cw, o), want) in [
        ("Gemini 4 Carbon (High)", (m, m, m, m), Some(4.0 + 0.2 + 4.0 + 20.0)),
        ("gemini-4-argon", (500_000, 2_000_000, 0, 100_000), Some(2.0 + 0.4 + 2.0)),
        ("Gemini 4 Neon (Medium)", (m, m, m, m), Some(3.0 + 0.15 + 3.0 + 15.0)),
        ("gemini-4-hydrogen-xhigh", (m, m, m, m), Some(1.5 + 0.075 + 1.5 + 7.5)),
        ("Claude Opus 5.5 (High)", (m, m, m, m), Some(4.0 + 0.2 + 5.0 + 20.0)),
        ("claude-sonnet-5.5", (m, m, m, m), Some(2.0 + 0.1 + 2.5 + 10.0)),
        ("unknown-local-model", (100_000, 50_000, 0, 10_000), None),
    ] {
        let got = estimate_reference_cost(model, u, cr, cw, o);
        assert_eq!(got.is_some(), want.is_some(), "{model}");
        if let (Some(g), Some(w)) = (got, want) {
            assert!((g - w).abs() < 1e-6, "{model}: {g} want {w}");
        }
    }
}

#[test]
fn speed_guards_tukey_iqr_and_cache_anomalies() {
    // A buffered tail: 800 tokens flushed in 200 ms after 10 s (2% streaming).
    let sp = compute_speed_sample(800, 9800, 200, 10_000, true, true);
    assert!(!sp.is_streamed);
    assert_eq!(sp.tps, 80.0);

    // Tukey's fences over five or more sustained samples.
    let samples: Vec<SpeedSample> = vec![
        compute_speed_sample(300, 500, 4000, 4500, true, true),
        compute_speed_sample(320, 500, 4000, 4500, true, true),
        compute_speed_sample(340, 500, 4000, 4500, true, true),
        compute_speed_sample(360, 500, 4000, 4500, true, true),
        compute_speed_sample(380, 500, 4000, 4500, true, true),
        compute_speed_sample(3000, 25000, 3000, 28000, true, true), // a 1000 tok/s spike
    ];
    assert_eq!(robust_peak_tps(&samples), 95.0);

    // "dropped", "missed", and no anomaly over a compaction.
    let base = nanos(at("2026-11-30T12:00:00Z"));
    let turn = |turn: u32, step: u32, unc: u64, cr: u64, ctx: u64, hit: f64, off: i128| sv1::AntigravityTurnStat {
        turn,
        step_index: step,
        model: "gemini-4-carbon".into(),
        uncached_input_tokens: unc,
        cache_read_tokens: cr,
        context_tokens: ctx,
        cache_hit_percent: hit,
        timestamp: MessageField::some(ts_of(base + off * 1_000_000_000)),
        ..Default::default()
    };
    let mut turns = vec![
        turn(1, 1, 10_000, 90_000, 100_000, 90.0, 0),
        turn(2, 3, 90_000, 10_000, 100_000, 10.0, 60),
        turn(3, 5, 105_000, 0, 105_000, 0.0, 120),
        turn(4, 7, 10_000, 90_000, 100_000, 90.0, 150),
        turn(5, 9, 30_000, 0, 30_000, 0.0, 180),
    ];
    let (cnt, last, _) = annotate_turn_cache_anomalies(&mut turns, &HashSet::new());
    assert_eq!(
        (
            cnt,
            turns[1].cache_anomaly.as_str(),
            turns[2].cache_anomaly.as_str(),
            turns[4].cache_anomaly.as_str(),
            last.as_str()
        ),
        (2, "dropped", "missed", "", "missed")
    );

    let under = build_cache_status(
        CacheArgs { context_tokens: 2500, last_req_at: Some(base), ..Default::default() },
        base + 10_000_000_000,
    );
    assert_eq!(under.warmth, "under_threshold");
    let unk = build_cache_status(CacheArgs::default(), base);
    assert!(unk.warmth == "unknown" && !unk.unavailable_reason.is_empty());
}

fn usage(input: u64, cache_read: u64, output: u64, thinking: u64, ttft: u64, streaming: u64) -> sv1::Usage {
    sv1::Usage {
        input_tokens: input,
        cache_read_tokens: cache_read,
        output_tokens: output,
        thinking_tokens: thinking,
        ttft_ms: ttft,
        streaming_ms: streaming,
        ..Default::default()
    }
}

pub(crate) fn acp_events(t0: i128) -> Vec<sv1::SessionEvent> {
    let s = 1_000_000_000;
    vec![
        sv1::SessionEvent {
            seq: 1,
            ts: MessageField::some(ts_of(t0)),
            kind: Some(Kind::TurnStarted(Box::new(sv1::TurnStarted { turn: 1, ..Default::default() }))),
            ..Default::default()
        },
        sv1::SessionEvent {
            seq: 2,
            ts: MessageField::some(ts_of(t0 + 5 * s)),
            kind: Some(Kind::TurnCompleted(Box::new(sv1::TurnCompleted {
                turn: 1,
                usage: MessageField::some(usage(50_000, 40_000, 500, 100, 400, 2500)),
                ..Default::default()
            }))),
            ..Default::default()
        },
        // A warmup four minutes later keeps the cache's 5 minutes going.
        sv1::SessionEvent {
            seq: 3,
            ts: MessageField::some(ts_of(t0 + 240 * s)),
            kind: Some(Kind::CacheWarmup(Box::new(sv1::CacheWarmupEvent {
                auto: true,
                hit: true,
                usage: MessageField::some(usage(50_000, 0, 5, 0, 0, 0)),
                ..Default::default()
            }))),
            ..Default::default()
        },
    ]
}

#[test]
fn compute_stats_from_events_acp_and_merged() {
    let t0 = at("2026-11-30T13:00:00Z");
    let evs = acp_events(nanos(t0));
    let now = t0 + Duration::from_secs(270);
    let st = compute_stats_from_events("s_acp_1", "claude-sonnet-5-5", &evs, &[], "", true, now);
    assert!(
        st.source == "acp"
            && st.uncached_input_tokens == 10_000
            && st.cache_read_tokens == 40_000
            && st.context_used_tokens == 50_000,
        "{st:?}"
    );
    assert_eq!((st.cache_hit_percent, st.context_max_tokens), (80.0, 200_000));
    assert_eq!((st.warmup_count, st.warmup_input_tokens, st.warmup_output_tokens), (1, 50_000, 5));
    let cs = st.cache_status.as_option().unwrap();
    assert!(cs.warmth == "hot" && cs.auto_warmup, "{cs:?}");

    // Merged: the archive's categories and window when providerRef is there.
    let tmp = tempfile::tempdir().unwrap();
    let arch = folder(&s(tmp.path()));
    let db_path = Path::new(&arch).join("conversations").join(format!("{ID_MERGE}.db"));
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    let db = Connection::open(&db_path).unwrap();
    db.execute_batch(
        "CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, step_payload BLOB);
         CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);",
    )
    .unwrap();
    db.execute(
        "INSERT INTO steps VALUES (0, 14, ?), (1, 15, ?)",
        params![step(19, 2, "prompt", t0), step(20, 1, "reply", t0 + Duration::from_secs(1))],
    )
    .unwrap();
    let g = encode_gen_metadata_blob(&GenFixture {
        step_indices: vec![1],
        model_name: "claude-sonnet-5-5",
        in_tok: 10_000,
        cache_read: 40_000,
        out_tok: 500,
        max_tok: 200_000,
        used_tok: 50_000,
        categories: vec![cat("System Prompt", 20_000, &[]), cat("Chat Messages", 30_000, &[])],
        ..Default::default()
    });
    db.execute("INSERT INTO gen_metadata VALUES (0, ?)", params![g]).unwrap();
    let merged = compute_stats_from_events("s_acp_merged", "", &evs, &[arch], ID_MERGE, false, now);
    assert!(
        merged.source == "merged" && merged.context_categories.len() == 2 && merged.model == "claude-sonnet-5-5",
        "{merged:?}"
    );
}

/// The UTF-16 slice [index, index+length) of snippet, as text.
fn utf16_slice(snippet: &str, index: u32, length: u32) -> String {
    let units: Vec<u16> = snippet.encode_utf16().collect();
    let end = (index + length) as usize;
    assert!(end <= units.len(), "[{index}:{end}] out of {} in {snippet:?}", units.len());
    String::from_utf16(&units[index as usize..end]).unwrap()
}

fn assert_match(h: &mv1::AntigravitySearchHit, want: &str) {
    assert_eq!(go_lower(&utf16_slice(&h.snippet, h.match_index, h.match_length)), go_lower(want), "{h:?}");
}

#[test]
fn search_archive_and_search_session_events() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = folder(&s(tmp.path()));
    let lines = [
        r#"{"type":"SYSTEM_MESSAGE","workspaces":[{"uri":"file:///workspace/search-demo"}]}"#,
        r#"{"type":"USER_INPUT","source":"USER_EXPLICIT","step_index":0,"content":"<USER_REQUEST>🚀 请检查 AlphaTokenValidator 的边界条件</USER_REQUEST>","created_at":"2026-11-30T14:00:00Z"}"#,
        "{\"type\":\"PLANNER_RESPONSE\",\"step_index\":1,\"response\":\"Here is the fix in prose MentionedProseMarker and code:\\n```go\\nfunc VerifyQuantumSignature(sig []byte) bool { return len(sig) == 64 }\\n```\",\"tool_calls\":[{\"call_id\":\"cmd-1\",\"name\":\"run_command\",\"args\":{\"CommandLine\":\"pytest tests/test_quantum_gate.py -k smoke\"}}],\"created_at\":\"2026-11-30T14:00:10Z\"}",
        r#"{"type":"GENERIC","step_index":2,"content":"Created At: 2026-11-30T14:00:11Z\nCompleted At: 2026-11-30T14:00:12Z\nCommand output:\ncollected 1 item — QuantumSentinelPassed in 0.03s"}"#,
    ];
    write(
        &Path::new(&dir).join("brain").join(ID_CODE).join(".system_generated/logs/transcript_full.jsonl"),
        &(lines.join("\n") + "\n"),
    );
    let (_, evs) = read(&dir, ID_CODE).unwrap();
    let folders = [dir.clone()];
    let none = HashSet::new();
    let kind_at = |seq: u64| evs[seq as usize - 1].kind.clone();

    // A prompt hit after an astral emoji (2 UTF-16 units) and CJK.
    let hits = search_archive(&folders, "alphatokenvalidator", "text", 10, &none);
    assert!(hits.len() == 1 && hits[0].kind == "prompt" && hits[0].turn == 1, "{hits:?}");
    assert_match(&hits[0], "AlphaTokenValidator");
    assert!(matches!(kind_at(hits[0].event_seq), Some(Kind::UserMessage(_))));

    // Scopes: code finds fenced code, commands and output; not prose.
    assert!(search_archive(&folders, "MentionedProseMarker", "code", 10, &none).is_empty());
    assert!(search_archive(&folders, "test_quantum_gate.py", "text", 10, &none).is_empty());
    let code = search_archive(&folders, "VerifyQuantumSignature", "code", 10, &none);
    assert!(code.len() == 1 && code[0].kind == "code", "{code:?}");
    assert_match(&code[0], "VerifyQuantumSignature");
    assert!(matches!(kind_at(code[0].event_seq), Some(Kind::AgentMessage(_))));
    let cmd = search_archive(&folders, "test_quantum_gate.py", "code", 10, &none);
    assert!(cmd.len() == 1 && cmd[0].kind == "command", "{cmd:?}");
    assert_match(&cmd[0], "test_quantum_gate.py");
    assert!(matches!(kind_at(cmd[0].event_seq), Some(Kind::ToolCall(_))));
    let out = search_archive(&folders, "QuantumSentinelPassed", "code", 10, &none);
    assert!(out.len() == 1 && out[0].kind == "output", "{out:?}");
    assert_match(&out[0], "QuantumSentinelPassed");
    assert!(matches!(kind_at(out[0].event_seq), Some(Kind::ToolResult(_))));

    // Excluded sessions are skipped.
    let ex: HashSet<String> = [ID_CODE.to_string()].into();
    assert!(search_archive(&folders, "VerifyQuantumSignature", "all", 10, &ex).is_empty());

    // An Aide-managed session's events.
    let t0 = nanos(at("2026-11-30T14:00:00Z"));
    let sess = sv1::Session {
        session_id: "s_managed_99".into(),
        title: "Managed Antigravity Session".into(),
        updated_at: MessageField::some(ts_of(t0)),
        ..Default::default()
    };
    let ev = |seq: u64, off: i128, kind: Kind| sv1::SessionEvent {
        seq,
        ts: MessageField::some(ts_of(t0 + off * 1_000_000_000)),
        kind: Some(kind),
        ..Default::default()
    };
    let managed = vec![
        ev(
            1,
            0,
            Kind::UserMessage(Box::new(sv1::UserMessage {
                text: "Optimize MatrixKernel".into(),
                ..Default::default()
            })),
        ),
        ev(
            2,
            1,
            Kind::AgentMessage(Box::new(sv1::AgentMessage {
                text: "Updated:\n```rust\npub fn matrix_kernel_fast() {}\n```".into(),
                ..Default::default()
            })),
        ),
        ev(
            3,
            2,
            Kind::ToolCall(Box::new(sv1::ToolCall {
                call_id: "c1".into(),
                kind: "shell".into(),
                name: "run_command".into(),
                summary: r#"{"command":"cargo bench matrix_kernel_fast"}"#.into(),
                ..Default::default()
            })),
        ),
    ];
    let m = search_session_events(&sess, &managed, "matrix_kernel_fast", "code", 5);
    assert!(
        m.len() == 2
            && !m[0].is_app_session
            && m[0].kind == "command"
            && m[0].event_seq == 3
            && m[1].kind == "code"
            && m[1].event_seq == 2,
        "{m:?}"
    );
}

#[test]
fn transcript_lines_read_as_go_reads_them() {
    // Names fold; a type error is the whole line's; null is a line of nothing.
    let s = transcript_step(r#"{"TYPE":"USER_INPUT","StepIndex":3,"Content":"hi"}"#).unwrap();
    assert_eq!((s.0.as_str(), s.1), ("USER_INPUT", Some(3)));
    assert!(transcript_step(r#"{"type":5}"#).is_none());
    assert!(transcript_step(r#"{"step_index":"3"}"#).is_none());
    assert!(transcript_step(r#"{"step_index":1.0}"#).is_none());
    assert!(transcript_step("[1]").is_none());
    assert_eq!(transcript_step("null").unwrap().0, "");
    assert!(transcript_step(r#"{"tool_calls":[{"id":1}]}"#).is_none());
}

fn transcript_step(line: &str) -> Option<(String, Option<i64>)> {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("t.jsonl");
    std::fs::write(&p, format!("{line}\n{{\"type\":\"USER_INPUT\",\"content\":\"probe\"}}\n")).unwrap();
    let tr = transcript::read_transcript_full(&s(&p), None).ok()?;
    let first = tr.items.first()?;
    // The probe's step index is its line's, the second's, unless the first line's kind was a user's.
    let t = if first.text == "probe" { String::new() } else { "USER_INPUT".to_string() };
    Some((t, (first.text != "probe").then_some(first.step_idx)))
}
