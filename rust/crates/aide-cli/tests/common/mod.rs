//! The Go CLI's side of the tests (testdata/cligo), built once per test
//! binary.

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::BufRead;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;

use aide_identity::SoftwareKey;
use aide_identity::pb::{RootChain, Signed};
use base64::Engine as _;
use buffa::Message;
use serde_json::Value;

pub fn cligo() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aide-cli-cligo");
        let st = Command::new("go")
            .current_dir(&repo)
            .args(["build", "-o"])
            .arg(&bin)
            .arg("./rust/crates/aide-cli/tests/testdata/cligo")
            .status()
            .expect("go is needed for these tests");
        assert!(st.success(), "go build of cligo failed");
        bin
    })
    .clone()
}

/// A running `cligo world`: what it printed, and the process (ended on drop).
pub struct World {
    pub child: Child,
    pub info: serde_json::Value,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl World {
    pub fn start() -> World {
        let mut child = Command::new(cligo())
            .arg("world")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("cligo world");
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let info = serde_json::from_str(&line).unwrap_or_else(|e| panic!("world said {line:?}: {e}"));
        World { child, info }
    }

    pub fn s(&self, k: &str) -> String {
        self.info[k].as_str().unwrap().to_string()
    }
}

pub fn identity(w: &World) -> aide_cli::Identity {
    identity_of(w, "")
}

/// The identity of one of the world's agents: "" (no inbox), "a" or "b"
/// (inboxes the owner's cards make writable).
pub fn identity_of(w: &World, who: &str) -> aide_cli::Identity {
    let b = |k: &str| base64::engine::general_purpose::STANDARD.decode(w.s(&format!("{who}{k}"))).unwrap();
    let inbox_key = b("inboxKey");
    aide_cli::Identity {
        relay_url: w.s("url"),
        owner_id: w.s("ownerId"),
        key: SoftwareKey::from_pkcs8_der(&b("key")).unwrap(),
        root_chain: RootChain::decode_from_slice(&b("rootChain")).unwrap(),
        grant: Some(Signed::decode_from_slice(&b("grant")).unwrap()),
        takes_messages: if inbox_key.is_empty() { String::new() } else { "poll".into() },
        inbox_key,
        inbox_registered: String::new(),
    }
}

pub async fn go_exec(w: &World, args: &[&str]) -> (String, i32) {
    go_exec_as(w, "", args).await
}

pub async fn go_exec_as(w: &World, who: &str, args: &[&str]) -> (String, i32) {
    let url = format!("{}?who={who}", w.s("exec"));
    let body = serde_json::to_vec(args).unwrap();
    let res: Value = tokio::task::spawn_blocking(move || {
        let (host, path) = url.trim_start_matches("http://").split_once('/').unwrap();
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(host).unwrap();
        write!(
            s,
            "POST /{path} HTTP/1.1\r\nHost: {host}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        s.write_all(&body).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        let (_, body) = out.split_once("\r\n\r\n").unwrap();
        // Chunked or not, the JSON is the one line that starts with {.
        let line = body.lines().find(|l| l.starts_with('{')).unwrap();
        serde_json::from_str(line).unwrap()
    })
    .await
    .unwrap();
    (res["doc"].as_str().unwrap().to_string(), res["code"].as_i64().unwrap() as i32)
}

/// Each world's ids, in the order they appear, as placeholders.
#[derive(Default)]
pub struct Names {
    seen: HashMap<String, String>,
    count: HashMap<String, usize>,
}

impl Names {
    pub fn token(&mut self, t: &str) -> String {
        if let Some(p) = self.seen.get(t) {
            return p.clone();
        }
        let k = t.split('_').next().unwrap().to_string();
        let n = self.count.entry(k.clone()).or_default();
        *n += 1;
        let p = format!("<{k}{n}>");
        self.seen.insert(t.into(), p.clone());
        p
    }

    pub fn text(&mut self, s: &str, world: &World) -> String {
        let s = s.replace(&world.s("url"), "<relay>");
        // A world's folder, and an attachment's.
        let s = regex::Regex::new(r"/[^/\s]*aide-peer-world-[0-9]+/").unwrap().replace_all(&s, "/<world>/");
        let s = regex::Regex::new(r"/attachments/[0-9a-z]{26}/").unwrap().replace_all(&s, "/attachments/<id>/");
        let b: Vec<char> = s.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < b.len() {
            let rest: String = b[i..].iter().take(4).collect();
            let prefix = ["msg_", "s_", "m_", "o_", "c_"].into_iter().find(|p| rest.starts_with(p));
            let starts = prefix.is_some()
                && (i == 0 || !b[i - 1].is_ascii_alphanumeric())
                && b.get(i + prefix.unwrap().len()).is_some_and(|c| c.is_ascii_alphanumeric());
            if starts {
                let mut j = i + prefix.unwrap().len();
                while j < b.len() && (b[j].is_ascii_lowercase() || b[j].is_ascii_digit() || b[j] == '_') {
                    j += 1;
                }
                let t: String = b[i..j].iter().collect();
                if t.len() >= 10 {
                    out.push_str(&self.token(&t));
                    i = j;
                    continue;
                }
            }
            out.push(b[i]);
            i += 1;
        }
        out
    }

    pub fn normalize(&mut self, v: &mut Value, key: &str, world: &World) {
        const TIMES: &[&str] = &[
            "ts",
            "created_at",
            "updated_at",
            "read_at",
            "heartbeat_at",
            "last_event_at",
            "asked_at",
            "expires_at",
            "generated_at",
            "started_at",
            "ended_at",
            "checked_at",
            "at",
            "last_activity_at",
            "last_seen",
            "sent_at",
            "received_at",
            "since",
            "resume_at",
            "last_activity",
        ];
        const AGES: &[&str] =
            &["heartbeat_age_seconds", "last_event_age_seconds", "stalled_seconds", "duration_ms", "busy_ms"];
        match v {
            Value::String(s) if TIMES.contains(&key) => *s = "<time>".into(),
            Value::String(s) if key == "agent_session_id" => *s = "<agent session>".into(),
            // The review in Markdown has its times in it.
            Value::String(s) if key == "markdown" => *s = "<markdown>".into(),
            Value::String(s) if key.ends_with("commit") && !s.is_empty() => *s = "<commit>".into(),
            Value::String(s) => *s = self.text(s, world),
            Value::Number(_) if AGES.contains(&key) => *v = Value::from(0),
            Value::Array(a) => a.iter_mut().for_each(|x| self.normalize(x, key, world)),
            Value::Object(o) => {
                // Whether the turn's receipt is there yet, and how far it
                // got, depends on when the session was read.
                o.remove("receipt");
                o.iter_mut().for_each(|(k, x)| self.normalize(x, k, world))
            }
            _ => {}
        }
    }
}

/// The keys of a document, in order and at their depth, but a receipt's.
pub fn skeleton(doc: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip: Option<usize> = None;
    for line in doc.lines() {
        let depth = line.len() - line.trim_start().len();
        if skip.is_some_and(|d| depth > d) {
            continue;
        }
        skip = None;
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix('"')
            && let Some((key, _)) = rest.split_once("\": ")
        {
            if key == "receipt" {
                skip = Some(depth);
                continue;
            }
            out.push(format!("{depth} {key}"));
        }
    }
    out
}
