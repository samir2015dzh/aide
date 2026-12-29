//! aide-agy's agyapp against Go's internal/agyapp: the Go helper
//! (`testdata/goagyapp`, built from that package) reads the same archive,
//! and each answer must be the same byte for byte: the conversations
//! listed, each one read (session, events and stats, as proto bytes, at
//! several times), the archive searched, an Aide session's stats from its
//! events (merged with the archive or not), and pricing.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agyfixture::{pb_bytes, pb_varint, step};
use aide_agy::agyapp::{self, agyfixture};
use aide_proto::aide::session::v1 as sv1;
use aide_sqlite::rusqlite::{Connection, params};
use buffa::{Message, MessageField};
use buffa_types::google::protobuf::Timestamp;
use serde_json::{Value, json};
use sv1::__buffa::oneof::session_event::Kind;

struct GoAgyApp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl GoAgyApp {
    fn start(dir: &Path) -> GoAgyApp {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let bin = dir.join("goagyapp");
        let st = Command::new("go")
            .current_dir(&repo)
            .args(["build", "-o"])
            .arg(&bin)
            .arg("./rust/crates/aide-agy/tests/testdata/goagyapp")
            .status()
            .expect("go build");
        assert!(st.success(), "go build of goagyapp failed");
        let mut child = Command::new(&bin).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("goagyapp");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        GoAgyApp { child, stdin, stdout }
    }

    fn ask(&mut self, case: &Value) -> Value {
        writeln!(self.stdin, "{case}").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("goagyapp answered {line:?}: {e}"))
    }
}

impl Drop for GoAgyApp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn enc<M: Message>(m: &M) -> String {
    hex(&m.encode_to_vec())
}

fn encs<M: Message>(ms: &[M]) -> Value {
    json!(ms.iter().map(enc).collect::<Vec<_>>())
}

/// Go's answer's field (absent: empty).
fn field<'a>(v: &'a Value, k: &str) -> &'a Value {
    static NULL: Value = Value::Null;
    v.get(k).unwrap_or(&NULL)
}

fn strs(v: &Value) -> Value {
    match v {
        Value::Null => json!([]),
        v => v.clone(),
    }
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn write(path: &Path, body: impl AsRef<[u8]>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

fn nanos(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).unwrap().as_nanos() as i64
}

fn ts(t: SystemTime) -> Timestamp {
    let (seconds, nanos) = agyfixture::unix_parts(t);
    Timestamp { seconds, nanos: nanos as i32, ..Default::default() }
}

const IDS: [&str; 12] = [
    "0f3c2a1e-6b7d-4c8e-9a10-111111111111",
    "1f3c2a1e-6b7d-4c8e-9a10-222222222222",
    "2f3c2a1e-6b7d-4c8e-9a10-333333333333",
    "3f3c2a1e-6b7d-4c8e-9a10-444444444444",
    "4f3c2a1e-6b7d-4c8e-9a10-555555555555",
    "5f3c2a1e-6b7d-4c8e-9a10-666666666666",
    "6f3c2a1e-6b7d-4c8e-9a10-777777777777",
    "7f3c2a1e-6b7d-4c8e-9a10-888888888888",
    "8f3c2a1e-6b7d-4c8e-9a10-999999999999",
    "9f3c2a1e-6b7d-4c8e-9a10-aaaaaaaaaaaa",
    "af3c2a1e-6b7d-4c8e-9a10-bbbbbbbbbbbb",
    "bf3c2a1e-6b7d-4c8e-9a10-cccccccccccc",
];

fn pb_ts(t: SystemTime) -> Vec<u8> {
    let (secs, ns) = agyfixture::unix_parts(t);
    let b = pb_varint(Vec::new(), 1, secs as u64);
    if ns > 0 { pb_varint(b, 2, u64::from(ns)) } else { b }
}

fn pb_dur(ms: u64) -> Vec<u8> {
    pb_varint(pb_varint(Vec::new(), 1, ms / 1000), 2, (ms % 1000) * 1_000_000)
}

/// A step's metadata: created (1), finished (7), completed (8).
fn meta(created: SystemTime, done: Option<SystemTime>) -> Vec<u8> {
    let mut b = pb_bytes(Vec::new(), 1, &pb_ts(created));
    if let Some(d) = done {
        b = pb_bytes(b, 7, &pb_ts(d));
        b = pb_bytes(b, 8, &pb_ts(d + Duration::from_millis(3)));
    }
    b
}

/// A category of the context: label, tokens, children's.
type Cat<'a> = (&'a str, u64, &'a [(&'a str, u64)]);

struct Gen<'a> {
    steps: &'a [u64],
    model_enum: u64,
    model: &'a str,
    usage: [u64; 5], // input, output, cache read, cache write, thinking
    ttft: u64,
    stream: u64,
    max: u64,
    used: u64,
    cats: &'a [Cat<'a>],
    err: &'a str,
}

const GEN: Gen<'static> = Gen {
    steps: &[],
    model_enum: 0,
    model: "",
    usage: [0; 5],
    ttft: 0,
    stream: 0,
    max: 0,
    used: 0,
    cats: &[],
    err: "",
};

fn gen_blob(g: &Gen<'_>) -> Vec<u8> {
    let mut usage = Vec::new();
    for (n, v) in [2, 3, 5, 6, 9].into_iter().zip(g.usage) {
        if v > 0 {
            usage = pb_varint(usage, n, v);
        }
    }
    let mut chat = Vec::new();
    if g.model_enum > 0 {
        chat = pb_varint(chat, 3, g.model_enum);
    }
    if !g.model.is_empty() {
        chat = pb_bytes(chat, 21, g.model.as_bytes());
    }
    if !usage.is_empty() {
        chat = pb_bytes(chat, 4, &usage);
    }
    if g.ttft > 0 {
        chat = pb_bytes(chat, 11, &pb_dur(g.ttft));
    }
    if g.stream > 0 {
        chat = pb_bytes(chat, 12, &pb_dur(g.stream));
    }
    if g.max > 0 || g.used > 0 || !g.cats.is_empty() {
        let mut bd = Vec::new();
        for (label, tokens, children) in g.cats {
            let mut grp = pb_varint(pb_bytes(Vec::new(), 1, label.as_bytes()), 4, *tokens);
            for (l, t) in *children {
                grp = pb_bytes(grp, 5, &pb_varint(pb_bytes(Vec::new(), 1, l.as_bytes()), 3, *t));
            }
            bd = pb_bytes(bd, 1, &grp);
        }
        let mut ctx = Vec::new();
        if g.used > 0 {
            ctx = pb_varint(ctx, 1, g.used);
        }
        if !bd.is_empty() {
            ctx = pb_bytes(ctx, 3, &bd);
        }
        if g.max > 0 {
            ctx = pb_varint(ctx, 4, g.max);
        }
        chat = pb_bytes(chat, 9, &pb_bytes(Vec::new(), 10, &ctx));
    }
    let mut root = Vec::new();
    if !chat.is_empty() {
        root = pb_bytes(root, 1, &chat);
    }
    for &si in g.steps {
        root = pb_varint(root, 2, si);
    }
    if !g.err.is_empty() {
        root = pb_bytes(root, 5, g.err.as_bytes());
    }
    root
}

fn checkpoint(summary: &str, artifacts: usize, usage: Option<(&str, [u64; 4])>) -> Vec<u8> {
    let mut cp = Vec::new();
    if !summary.is_empty() {
        cp = pb_bytes(cp, 5, summary.as_bytes());
    }
    for _ in 0..artifacts {
        cp = pb_bytes(cp, 14, &pb_bytes(Vec::new(), 1, b"artifact.md"));
    }
    if let Some((model, [i, cr, o, th])) = usage {
        let mut u = pb_bytes(Vec::new(), 1, model.as_bytes());
        for (n, v) in [2, 5, 3, 9].into_iter().zip([i, cr, o, th]) {
            u = pb_varint(u, n, v);
        }
        cp = pb_bytes(cp, 21, &u);
    }
    pb_bytes(Vec::new(), 30, &cp)
}

fn full_db(path: &Path) -> Connection {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TABLE trajectory_metadata_blob (id TEXT PRIMARY KEY, data BLOB);
         CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, status INTEGER, metadata BLOB, step_payload BLOB);
         CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);",
    )
    .unwrap();
    db
}

fn tr_path(folder: &Path, id: &str, full: bool) -> PathBuf {
    let name = if full { "transcript_full.jsonl" } else { "transcript.jsonl" };
    folder.join("brain").join(id).join(".system_generated/logs").join(name)
}

/// A step: idx, type, status, metadata, payload.
type StepRow = (i64, i64, i64, Vec<u8>, Vec<u8>);

/// The archive: conversations of every kind the app leaves, and broken ones.
fn archive(home: &Path, t0: SystemTime) -> (String, String) {
    let primary = agyapp::folder(&s(home));
    let dir = Path::new(&primary);
    let cli = home.join(".gemini").join("antigravity-cli");
    std::fs::create_dir_all(&cli).unwrap();
    let sec = |n: u64| Duration::from_secs(n);
    let ms = |n: u64| Duration::from_millis(n);

    // 0: steps of every kind, a step of no known type, payloads cut short.
    let c0 = agyfixture::db(
        dir,
        IDS[0],
        "file:///home/o/proj%20x",
        &[
            (14, step(19, 2, "帮我看看这个 bug\n```go\nfunc Broken() {}\n```", t0)),
            (7, vec![0xff, 0x01]),
            (15, step(20, 1, "  好的，问题在 main.go  ", t0 + sec(60))),
            (14, step(19, 1, "second ask (text in field 1)", t0 + sec(120) + ms(250))),
            (15, step(20, 8, "reply in field 8", t0 + sec(180))),
            (15, vec![0xa2, 0x01, 0x05, 0x01]),
            (14, Vec::new()),
        ],
    );
    write(
        &dir.join("annotations").join(format!("{}.pbtxt", IDS[0])),
        "title: \"\\344\\277\\256 bug \\\"x\\\" \\n\\t\"\nother: 1\n",
    );
    drop(c0);

    // 1: a database with no table of steps, and a plain log.
    std::fs::create_dir_all(dir.join("conversations")).unwrap();
    Connection::open(dir.join("conversations").join(format!("{}.db", IDS[1])))
        .unwrap()
        .execute_batch("CREATE TABLE other (x)")
        .unwrap();
    write(
        &tr_path(dir, IDS[1], true),
        [
            r#"{"type":"SYSTEM_MESSAGE","content":"ignored","workspaces":[{"uri":"file:///home/o/other"}]}"#,
            r#"{"type":"USER_INPUT","source":"USER_EXPLICIT","content":"<ctx>x</ctx><USER_REQUEST>log ask</USER_REQUEST>","created_at":"2026-11-28T10:00:00Z"}"#,
            r#"{"type":"USER_INPUT","source":"SYSTEM","content":"not the owner's"}"#,
            r#"{"type":"PLANNER_RESPONSE","response":{"text":"log reply"},"createdAt":{"seconds":1795860060,"nanos":5}}"#,
            "",
            "   ",
        ]
        .join("\n"),
    );

    // 2: an older version's encrypted file only; 3: a log that isn't JSON.
    write(&dir.join("conversations").join(format!("{}.pb", IDS[2])), "\u{8a}\u{11}garbage");
    write(&tr_path(dir, IDS[3], false), "not json\n");

    // 4: database and log, checkpoints, generations: the detailed stats.
    let db4 = full_db(&dir.join("conversations").join(format!("{}.db", IDS[4])));
    db4.execute(
        "INSERT INTO trajectory_metadata_blob VALUES ('main', ?)",
        params![pb_bytes(Vec::new(), 7, b"file:///workspace/merge-app")],
    )
    .unwrap();
    let (t1, tc, t2, t3) = (t0 + sec(15), t0 + sec(40), t0 + sec(60), t0 + sec(90));
    let rows: Vec<StepRow> = vec![
        (0, 14, 3, meta(t0, Some(t0)), step(19, 2, "<ctx>meta</ctx><USER_REQUEST>run unit tests</USER_REQUEST>", t0)),
        (1, 15, 3, meta(t1, Some(t1 + sec(4))), step(20, 1, "Running tests and checking results.", t1)),
        (4, 23, 4, meta(tc - sec(5), Some(tc - sec(4))), checkpoint("Older summary text for earlier turn.", 1, None)),
        (
            5,
            23,
            3,
            meta(tc, Some(tc + sec(1))),
            checkpoint(
                &"Compacted conversation summary ".repeat(80),
                2,
                Some(("gemini-4-carbon", [3000, 1000, 200, 50])),
            ),
        ),
        (6, 14, 3, meta(t2, Some(t2)), step(19, 2, "<USER_REQUEST>fix failing check</USER_REQUEST>", t2)),
        (7, 15, 3, meta(t3, Some(t3 + sec(5))), step(20, 1, "Fixed the failing check cleanly.", t3)),
        (8, 23, 3, meta(t3 + sec(9), None), checkpoint("", 0, None)),
    ];
    for r in &rows {
        db4.execute("INSERT INTO steps VALUES (?, ?, ?, ?, ?)", params![r.0, r.1, r.2, r.3, r.4]).unwrap();
    }
    let gens = [
        gen_blob(&Gen {
            steps: &[1],
            model_enum: 1427,
            usage: [20_000, 400, 80_000, 0, 150],
            ttft: 600,
            stream: 2_000,
            max: 1_000_000,
            used: 100_000,
            ..GEN
        }),
        gen_blob(&Gen {
            steps: &[7],
            model_enum: 1427,
            usage: [105_000, 600, 0, 0, 250],
            ttft: 1_000,
            stream: 3_000,
            max: 1_000_000,
            used: 105_000,
            cats: &[
                ("System Prompt", 333, &[("Core", 222), ("Skills", 111)]),
                ("Tools", 333, &[]),
                ("Chat Messages", 333, &[]),
            ],
            ..GEN
        }),
        gen_blob(&Gen { err: "upstream overloaded", ..GEN }),
    ];
    for (i, g) in gens.iter().enumerate() {
        db4.execute("INSERT INTO gen_metadata VALUES (?, ?)", params![i as i64, g]).unwrap();
    }
    write(
        &tr_path(&cli, IDS[4], true),
        [
            r#"{"type":"USER_INPUT","source":"USER_EXPLICIT","step_index":0,"content":"<ctx>meta</ctx><USER_REQUEST>run unit tests</USER_REQUEST>","created_at":"2026-11-30T11:00:00Z"}"#,
            r#"{"type":"PLANNER_RESPONSE","step_index":1,"response":"Running tests and checking results.","tool_calls":[{"id":"tc-shell-1","name":"run_command","args":{"CommandLine":"go test ./...","toolSummary":"Run unit tests"}}],"created_at":"2026-11-30T11:00:15Z"}"#,
            r#"{"type":"GENERIC","step_index":2,"content":"Created At: 2026-11-30T11:00:16Z\nCompleted At: 2026-11-30T11:00:18Z\nThe command exited with code 1\nFAIL\texample/pkg\t0.12s"}"#,
            r#"{"type":"ERROR_MESSAGE","step_index":3,"error":{"message":"Transient upstream stream glitch"},"created_at":"2026-11-30T11:00:25Z"}"#,
            r#"{"type":"USER_INPUT","source":"USER_EXPLICIT","step_index":6,"content":"<USER_REQUEST>fix failing check</USER_REQUEST>","created_at":"2026-11-30T11:01:00Z"}"#,
            r#"{"type":"PLANNER_RESPONSE","step_index":7,"response":"Fixed the failing check cleanly.","tool_calls":[{"call_id":"tc-edit-2","name":"apply_edits","args":{"TargetFile":"/workspace/merge-app/check.go"}}],"created_at":"2026-11-30T11:01:30Z"}"#,
            r#"{"type":"GENERIC","step_index":8,"content":"Created At: 2026-11-30T11:01:31Z\nCompleted At: 2026-11-30T11:01:32Z\nApplied 1 hunk to check.go"}"#,
        ]
        .join("\n")
            + "\n",
    );
    drop(db4);
    write(&dir.join("brain").join(IDS[4]).join("task.md"), "  # Tasks\n- [x] Ship\n");
    write(&dir.join("brain").join(IDS[4]).join("walkthrough.md"), "# Walkthrough\n");

    // 5: a log only, with tokens, models, tools, errors and times of every form.
    write(
        &tr_path(&cli, IDS[5], true),
        [
            r#"{"type":"SYSTEM_MESSAGE","workspaces":[{"uri":"file:///c%3A/Users/o/repo"},{"uri":"file:///second"}]}"#,
            r#"{"type":"USER_INPUT","source":"USER_EXPLICIT","stepIndex":0,"content":"<USER_REQUEST>🚀 请检查 AlphaTokenValidator 的边界条件</USER_REQUEST>\n<MODEL_SELECTION>Claude Sonnet 5.5 (Thinking)</MODEL_SELECTION>","created_at":"2026-11-30T14:00:00.123456789+08:00"}"#,
            "{\"type\":\"PLANNER_RESPONSE\",\"step_index\":1,\"model\":\"claude-sonnet-5-5\",\"input_tokens\":\"5000\",\"cache_read_tokens\":4000,\"cache_write_tokens\":1e3,\"output_tokens\":\"0x10\",\"thinking_tokens\":-1,\"response\":\"Here is the fix MentionedProseMarker:\\n```go\\nfunc VerifyQuantumSignature(sig []byte) bool { return len(sig) == 64 }\\n```\",\"tool_calls\":[{\"call_id\":\"cmd-1\",\"name\":\"run_command\",\"args\":{\"CommandLine\":\"pytest tests/test_quantum_gate.py -k smoke\",\"Cwd\":\"/r\"}},{\"id\":\"v-2\",\"name\":\"view_file\",\"args\":\"{\\\"AbsolutePath\\\":\\\"/r/a.go\\\"}\"},{\"name\":\"grep_search\",\"args\":[1,2]}],\"created_at\":{\"seconds\":1796090410}}",
            r#"{"type":"GENERIC","step_index":2,"content":"Created At: 2026-11-30T14:00:11Z\nCompleted At: 2026-11-30T14:00:12Z\nCommand output:\ncollected 1 item — QuantumSentinelPassed in 0.03s"}"#,
            r#"{"type":"GENERIC","step_index":3,"content":"exit code: 2\nboom","created_at":1796090413}"#,
            r#"{"type":"ERROR_MESSAGE","step_index":4,"error":"plain error text","created_at":"not a time"}"#,
            r#"{"type":"PLANNER_RESPONSE","step_index":5,"model":5,"response":"bad model type"}"#,
            r#"{"type":"PLANNER_RESPONSE","step_index":6,"Model":"gemini-4-neon","INPUT_TOKENS":120000,"output_tokens":3000,"response":[{"text":"part one "},{"text":"part two"}],"createdAt":"2026-11-30T14:05:00Z"}"#,
            r#"{"type":"USER_INPUT","source":"USER_EXPLICIT","step_index":7,"content":["array","content"],"created_at":"2026-11-30T14:06:00Z"}"#,
            r#"{"type":"USER_INPUT","source":"USER_EXPLICIT","step_index":8,"content":"third ask","created_at":"2026-11-30T14:06:30Z"}"#,
            r#"{"type":"PLANNER_RESPONSE","step_index":9,"model":"gemini-4-neon","input_tokens":20000,"cache_read_tokens":100000,"output_tokens":800,"response":"done","created_at":"2026-11-30T14:06:40Z"}"#,
            r#"{"type":"UNKNOWN_KIND","step_index":10,"content":"skipped"}"#,
            "{\"type\":\"PLANNER_RESPONSE\",\"step_index\":11,\"response\":\"\\u00e9\\ud83d\\ude80 tail\",\"created_at\":\"2026-11-30T14:07:00Z\"} ",
        ]
        .join("\n"),
    );
    write(&dir.join("annotations").join(format!("{}.pbtxt", IDS[5])), "title:\"Quantum \\u00e9 \\x41\\101\"");

    // 6: a database with no steps, its log elsewhere; 7: an empty file; 8: not SQLite.
    let c6 = agyfixture::db(dir, IDS[6], "file://server/share/x", &[]);
    drop(c6);
    write(&dir.join("conversations").join(format!("{}.db", IDS[7])), "");
    write(
        &dir.join("conversations").join(format!("{}.db", IDS[8])),
        "this is not a database at all, not even close....",
    );

    // 9: generations only, by enum and by name, no log.
    let db9 = full_db(&cli.join("conversations").join(format!("{}.db", IDS[9])));
    let at = |n: u64| t0 + sec(3600 + n);
    for (i, kind, text) in [(0, 14, "q1"), (1, 15, "a1"), (2, 14, "q2"), (3, 15, "a2"), (4, 15, "a2 more")] {
        let nested = if kind == 14 { 19 } else { 20 };
        let text_field = if kind == 14 { 2 } else { 1 };
        db9.execute(
            "INSERT INTO steps VALUES (?, ?, 3, ?, ?)",
            params![
                i,
                kind,
                meta(at(i as u64 * 20), Some(at(i as u64 * 20 + 7))),
                step(nested, text_field, text, at(i as u64 * 20))
            ],
        )
        .unwrap();
    }
    for (i, g) in [
        Gen {
            steps: &[1],
            model: "Claude Opus 5.5 (High)",
            usage: [3000, 2500, 20000, 4000, 0],
            ttft: 900,
            stream: 10_000,
            ..GEN
        },
        Gen {
            steps: &[3, 4],
            model: "claude-opus-5.5",
            usage: [1000, 700, 26000, 0, 300],
            ttft: 300,
            stream: 400,
            ..GEN
        },
        Gen { steps: &[], model_enum: 9999, usage: [10, 10, 0, 0, 0], ..GEN },
        Gen { steps: &[4], model_enum: 1427, usage: [500, 9000, 30000, 0, 0], stream: 150, ..GEN },
    ]
    .iter()
    .enumerate()
    {
        db9.execute("INSERT INTO gen_metadata VALUES (?, ?)", params![i as i64, gen_blob(g)]).unwrap();
    }
    drop(db9);

    // 10: in both folders, the newer one's; a file named as no id.
    write(&tr_path(dir, IDS[10], false), r#"{"type":"USER_INPUT","source":"USER_EXPLICIT","content":"older copy"}"#);
    write(
        &tr_path(&cli, IDS[10], false),
        r#"{"type":"USER_INPUT","source":"USER_EXPLICIT","content":"newer copy matrix"}"#,
    );
    write(&dir.join("conversations/notes.db"), "");
    write(&dir.join("brain/tempmediaStorage/x.png"), "");

    // 11: steps with group wire types and huge field numbers.
    let mut odd = Vec::new();
    odd.extend_from_slice(&[0x0b, 0x08, 0x01, 0x0c]); // group 1 { 1: 1 }
    odd = pb_bytes(odd, 19, &pb_bytes(Vec::new(), 2, "odd but read".as_bytes()));
    odd.extend_from_slice(&[0xf9, 0xff, 0xff, 0xff, 0x0f, 1, 2, 3, 4, 5, 6, 7, 8]); // a fixed64 field 536870911
    let c11 = agyfixture::db(dir, IDS[11], "file:///odd", &[(14, odd), (15, vec![0x0c])]);
    drop(c11);

    (primary, s(&cli))
}

fn acp_events(t0: SystemTime) -> Vec<sv1::SessionEvent> {
    let sec = |n: u64| t0 + Duration::from_secs(n);
    let usage = |i, cr, cw, o, th, ttft, st, cost| sv1::Usage {
        input_tokens: i,
        cache_read_tokens: cr,
        cache_write_tokens: cw,
        output_tokens: o,
        thinking_tokens: th,
        ttft_ms: ttft,
        streaming_ms: st,
        cost_usd: cost,
        ..Default::default()
    };
    let ev = |seq: u64, at: Option<SystemTime>, kind: Kind| sv1::SessionEvent {
        seq,
        ts: at.map_or_else(MessageField::none, |a| MessageField::some(ts(a))),
        kind: Some(kind),
        ..Default::default()
    };
    let done = |turn, u: sv1::Usage| {
        Kind::TurnCompleted(Box::new(sv1::TurnCompleted { turn, usage: MessageField::some(u), ..Default::default() }))
    };
    vec![
        ev(1, Some(sec(0)), Kind::TurnStarted(Box::new(sv1::TurnStarted { turn: 1, ..Default::default() }))),
        ev(
            2,
            Some(sec(1)),
            Kind::UserMessage(Box::new(sv1::UserMessage {
                text: "Optimize MatrixKernel please".into(),
                ..Default::default()
            })),
        ),
        ev(
            3,
            Some(sec(2)),
            Kind::AgentMessage(Box::new(sv1::AgentMessage {
                text: "Updated:\n```rust\npub fn matrix_kernel_fast() {}\n```".into(),
                ..Default::default()
            })),
        ),
        ev(
            4,
            Some(sec(3)),
            Kind::ToolCall(Box::new(sv1::ToolCall {
                call_id: "c1".into(),
                kind: "shell".into(),
                name: "run_command".into(),
                summary: r#"{"command":"cargo bench matrix_kernel_fast","n":1e400}"#.into(),
                title: "bench".into(),
                ..Default::default()
            })),
        ),
        ev(
            5,
            None,
            Kind::ToolResult(Box::new(sv1::ToolResult {
                call_id: "c1".into(),
                summary: "  matrix_kernel_fast: 12ns  ".into(),
                ..Default::default()
            })),
        ),
        ev(6, Some(sec(5)), done(1, usage(50_000, 40_000, 0, 500, 100, 400, 2500, 0.0))),
        ev(
            7,
            Some(sec(240)),
            Kind::CacheWarmup(Box::new(sv1::CacheWarmupEvent {
                auto: true,
                hit: true,
                usage: MessageField::some(usage(50_000, 0, 0, 5, 0, 0, 0, 0.0)),
                ..Default::default()
            })),
        ),
        ev(
            8,
            Some(sec(250)),
            Kind::CacheWarmup(Box::new(sv1::CacheWarmupEvent {
                error: "failed".into(),
                usage: MessageField::some(usage(100, 0, 0, 0, 0, 0, 0, 0.01)),
                ..Default::default()
            })),
        ),
        ev(
            9,
            Some(sec(260)),
            Kind::UserMessage(Box::new(sv1::UserMessage { text: "next".into(), ..Default::default() })),
        ),
        ev(10, Some(sec(290)), done(0, usage(60_000, 0, 2_000, 3_000, 0, 700, 300, 0.0))),
        ev(11, Some(sec(300)), done(0, usage(9_000, 1_000, 0, 50, 0, 0, 0, 0.25))),
    ]
}

/// Compares one read; the number of its events.
fn compare_read(go: &mut GoAgyApp, what: &str, got: Result<agyapp::Detailed, agyapp::NoSession>, case: Value) -> usize {
    let want = go.ask(&case);
    match got {
        Ok((sess, evs, st)) => {
            assert_eq!(field(&want, "err"), &Value::Null, "{what}: Go says {want}");
            assert_eq!(json!(enc(&sess)), want["session"], "{what}: session\n{sess:?}");
            let evs_hex: Vec<String> = evs.iter().map(enc).collect();
            let want_evs: Vec<String> = serde_json::from_value(strs(field(&want, "events"))).unwrap();
            assert_eq!(evs_hex.len(), want_evs.len(), "{what}: events");
            for (i, (g, w)) in evs_hex.iter().zip(&want_evs).enumerate() {
                assert_eq!(g, w, "{what}: event {i}: {:?}", evs[i]);
            }
            assert_eq!(json!(enc(&st)), want["stats"], "{what}: stats\n{st:?}");
            evs.len()
        }
        Err(e) => {
            assert_eq!(json!(e.to_string()), want["err"], "{what}");
            0
        }
    }
}

#[test]
fn agyapp_reads_as_go_does() {
    let tmp = tempfile::tempdir().unwrap();
    let mut go = GoAgyApp::start(tmp.path());
    let home = tmp.path().join("home");
    let t0 = UNIX_EPOCH + Duration::from_secs(1_796_036_400); // 2026-11-30T11:00:00Z
    let (primary, cli) = archive(&home, t0);
    let folders = vec![primary.clone(), cli.clone()];

    // Where the archive is.
    let gem = tmp.path().join("gem");
    std::fs::create_dir_all(gem.join("antigravity-cli")).unwrap();
    for env in [
        vec![format!("HOME={}", home.display())],
        vec![format!("GEMINI_HOME={}", gem.display()), format!("HOME={}", home.display())],
        vec![format!("GEMINI_HOME={}", gem.display()), "GEMINI_HOME=".into()],
        vec!["HOME=relative".into()],
        vec![],
    ] {
        let want = go.ask(&json!({"op": "folders", "env": env}));
        assert_eq!(json!(agyapp::folders_for(&env)), strs(field(&want, "texts")), "folders_for {env:?}");
        assert_eq!(json!(agyapp::folder_for(&env)), *field(&want, "folderFor"), "folder_for {env:?}");
    }

    // Listed.
    assert_eq!(agyapp::list(&primary).len(), 10);
    assert_eq!(agyapp::list_folders(&folders).len(), 12);
    let want = go.ask(&json!({"op": "list", "folder": primary}));
    assert_eq!(encs(&agyapp::list(&primary)), strs(field(&want, "sessions")), "list\n{:#?}", agyapp::list(&primary));
    let want = go.ask(&json!({"op": "listFolders", "folders": folders}));
    assert_eq!(
        encs(&agyapp::list_folders(&folders)),
        strs(field(&want, "sessions")),
        "list_folders\n{:#?}",
        agyapp::list_folders(&folders)
    );

    // Read, at times the cache is hot, warm and cold, and ids not there.
    let mut ids: Vec<String> = IDS.iter().map(|s| s.to_string()).collect();
    ids.extend(["../../etc/passwd".into(), "ffffffff-6b7d-4c8e-9a10-999999999999".into(), String::new()]);
    let mut read = 0;
    for id in &ids {
        for off in [0u64, 30, 150, 400, 7200] {
            let now = t0 + Duration::from_secs(off + 90);
            read += compare_read(
                &mut go,
                &format!("read {id} +{off}"),
                agyapp::read_detailed(&primary, id, now),
                json!({"op": "read", "folder": primary, "id": id, "now": nanos(now)}),
            );
            read += compare_read(
                &mut go,
                &format!("read_folders {id} +{off}"),
                agyapp::read_folders(&folders, id, now),
                json!({"op": "readFolders", "folders": folders, "id": id, "now": nanos(now)}),
            );
        }
        let want = go.ask(&json!({"op": "artifacts", "folder": primary, "id": id}));
        let (a, b, c) = agyapp::read_brain_artifacts(&primary, id);
        assert_eq!(json!([a, b, c]), want["texts"], "artifacts {id}");
    }

    assert!(read > 150, "{read} events read");

    // Searched.
    let mut hits = 0;
    let none: Vec<String> = Vec::new();
    for (q, scope, limit, exclude) in [
        ("alphatokenvalidator", "text", 10, &none),
        ("AlphaTokenValidator", "all", 0, &none),
        ("VerifyQuantumSignature", "code", 10, &none),
        ("test_quantum_gate.py", "CODE", 10, &none),
        ("test_quantum_gate.py", "text", 10, &none),
        ("QuantumSentinelPassed", " code ", 10, &none),
        ("MentionedProseMarker", "code", 10, &none),
        ("bug", "", 300, &none),
        ("  the   ", "all", 2, &none),
        ("e", "all", 500, &none),
        ("matrix", "all", 10, &none),
        ("请检查", "text", 10, &none),
        ("é🚀", "all", 10, &none),
        ("check", "all", 3, &vec![IDS[4].to_string()]),
        ("", "all", 10, &none),
        ("nothing-matches-this", "all", 10, &none),
    ] {
        let want = go.ask(&json!({"op": "search", "folders": folders, "query": q, "scope": scope, "limit": limit, "exclude": exclude}));
        let ex = exclude.iter().cloned().collect();
        let got = agyapp::search_archive(&folders, q, scope, limit, &ex);
        assert_eq!(encs(&got), strs(field(&want, "hits")), "search {q:?} {scope:?} {limit}\n{got:#?}");
        hits += got.len();
    }
    assert!(hits > 15, "{hits} hits");

    // An Aide session's events: searched, and its stats.
    let evs = acp_events(t0);
    let sess = sv1::Session {
        session_id: "s_managed_99".into(),
        title: "Managed Antigravity Session".into(),
        updated_at: MessageField::some(ts(t0)),
        ..Default::default()
    };
    let evs_hex = encs(&evs);
    for (q, scope, max) in [
        ("matrix_kernel_fast", "code", 5),
        ("matrix", "all", 0),
        ("matrix", "all", 1),
        ("next", "text", 5),
        ("", "all", 5),
    ] {
        let want = go.ask(&json!({"op": "searchEvents", "session": enc(&sess), "events": evs_hex, "query": q, "scope": scope, "limit": max}));
        let got = agyapp::search_session_events(&sess, &evs, q, scope, max);
        assert_eq!(encs(&got), strs(field(&want, "hits")), "search_session_events {q:?}\n{got:#?}");
    }
    for (n, model, folders, ref_id, auto, off) in [
        (evs.len(), "claude-sonnet-5-5", vec![], "", true, 270u64),
        (evs.len(), "", folders.clone(), IDS[4], false, 270),
        (7, "", folders.clone(), IDS[4], true, 245),
        (7, "", folders.clone(), IDS[9], true, 4000),
        (3, "gemini-4-neon", folders.clone(), "", false, 10),
        (evs.len(), "unknown-model", folders.clone(), "not-an-id", false, 100_000),
        (0, "", vec![], "", false, 0),
    ] {
        let now = t0 + Duration::from_secs(off);
        let want = go.ask(&json!({"op": "stats", "id": "s_1", "model": model, "events": encs(&evs[..n]), "folders": folders, "ref": ref_id, "auto": auto, "now": nanos(now)}));
        let got = agyapp::compute_stats_from_events("s_1", model, &evs[..n], &folders, ref_id, auto, now);
        assert_eq!(json!(enc(&got)), want["stats"], "stats {n} {model:?} {ref_id:?}\n{got:#?}");
        if n > 0 {
            assert!(got.cache_status.is_set() && !got.source.is_empty(), "{got:?}");
        }
    }

    // Pricing and context windows.
    for model in [
        "gemini-4-carbon",
        "Gemini 4 Carbon (High)",
        "Gemini 3.8 Flash (Medium)",
        "gemini-2.5-pro-preview",
        "gemini-3",
        "gemini4-x",
        "provider::gpt-6-preview",
        "openai/gpt-5.4-turbo",
        "gpt-4.1-mini",
        "gpt-5-high",
        "Claude Opus 5.5 (High)",
        "claude-sonnet-5.5-thinking",
        "claude-haiku-5-5-max",
        "claude-opus-4.6",
        "claude-sonnet-4",
        "claude-sonnet-45",
        "Orchestrator (Claude Sonnet 4.6)",
        "Orchestrator (claude-opus-5-5)",
        "Orchestrator gemini 3.5 flash",
        "Orchestrator (Argon)",
        "orchestrator-hydrogen",
        "o3-mini",
        "o4",
        "deepseek-chat",
        "deepseek3",
        "qwen3-coder",
        "qwen2",
        "glm-5",
        "glm-4",
        "kimi-k2",
        "minimax-m1",
        "gpt-4o-2026",
        "custom-unknown-llm",
        "",
        "  ",
        "a/b::c",
    ] {
        let tokens = [1_234_567u64, 2_000_001, 333, 98_765];
        let want = go.ask(&json!({"op": "cost", "model": model, "tokens": tokens}));
        let got = agyapp::estimate_reference_cost(model, tokens[0], tokens[1], tokens[2], tokens[3]);
        assert_eq!(got.is_some(), want["ok"].as_bool().unwrap(), "cost {model:?}");
        if let Some(g) = got {
            assert_eq!(g.to_bits(), want["cost"].as_f64().unwrap().to_bits(), "cost {model:?}");
        }
        assert_eq!(json!(agyapp::estimate_model_context_window(model)), want["window"], "window {model:?}");
    }
}
