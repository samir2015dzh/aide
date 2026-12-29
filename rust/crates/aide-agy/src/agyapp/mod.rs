//! `internal/agyapp`: reads the conversations, telemetry and transcripts the
//! Antigravity app keeps on this computer (tickets #184, #207, #208, #214;
//! docs/antigravity-sessions.md).
//!
//! Read only: it opens the app's files read-only and writes nothing, needs
//! none of the app's credentials, and does not need the app running.
//!
//! The app keeps, under ~/.gemini/antigravity (and ~/.gemini/antigravity-cli):
//!
//!   - conversations/<id>.db: SQLite (WAL); steps (step_type 14 user, 15
//!     reply, 23 compaction checkpoint), gen_metadata (ChatModelMetadata:
//!     model, token usage, TTFT/streaming durations, context_window_metadata
//!     categories), and trajectory_metadata_blob (workspace URI);
//!   - annotations/<id>.pbtxt: protobuf text, with its title;
//!   - brain/<id>/.system_generated/logs/transcript_full.jsonl (or
//!     transcript.jsonl): JSONL steps including USER_INPUT, PLANNER_RESPONSE
//!     (model, tokens, tool_calls), GENERIC tool outputs, and ERROR_MESSAGE;
//!   - brain/<id>/{task.md,implementation_plan.md,walkthrough.md}: artifacts.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};
use buffa::MessageField;
use buffa_types::google::protobuf::Timestamp;
use regex::Regex;
use sv1::__buffa::oneof::session_event::Kind;

use crate::gopath;

pub mod agyfixture;
mod db;
mod search;
mod stats;
#[cfg(test)]
mod tests;
mod transcript;
mod wire;

pub use search::{search_archive, search_session_events};
pub use stats::{compute_stats_from_events, estimate_model_context_window, estimate_reference_cost, read_stats};

/// `ErrNoSession`: the app keeps no conversation by that id here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoSession;

impl std::fmt::Display for NoSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the Antigravity app has no such conversation here")
    }
}

impl std::error::Error for NoSession {}

/// What `ReadDetailed` gives: a conversation's metadata, its events and its
/// stats.
pub type Detailed = (mv1::AntigravitySession, Vec<sv1::SessionEvent>, sv1::AntigravitySessionStats);

/// The app's folder for a home folder.
pub fn folder(home: &str) -> String {
    gopath::join(&[home, ".gemini", "antigravity"])
}

/// `os.UserHomeDir`, "" when there is none.
fn user_home() -> String {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var(var).unwrap_or_default()
}

/// The app's folder for a process with environment env: under GEMINI_HOME
/// as there (as the ACP server's), else under this process's home folder's
/// .gemini; "" when there is none.
pub fn folder_for(env: &[String]) -> String {
    let mut dir = "";
    for e in env {
        if let Some(v) = e.strip_prefix("GEMINI_HOME=")
            && !v.is_empty()
        {
            dir = v;
        }
    }
    if dir.is_empty() {
        let home = user_home();
        if home.is_empty() {
            return String::new();
        }
        return folder(&home);
    }
    gopath::join(&[dir, "antigravity"])
}

/// The primary `folder_for(env)` plus the sibling ~/.gemini/antigravity-cli
/// directory (or ANTIGRAVITY_CLI_DATA_DIR) when it exists on disk.
pub fn folders_for(env: &[String]) -> Vec<String> {
    let primary = folder_for(env);
    if primary.is_empty() {
        return Vec::new();
    }
    let mut cli_dir = String::new();
    for e in env {
        if let Some(v) = e.strip_prefix("ANTIGRAVITY_CLI_DATA_DIR=")
            && !v.trim().is_empty()
        {
            cli_dir = v.trim().to_string();
        }
    }
    if cli_dir.is_empty() {
        cli_dir = gopath::join(&[&gopath::dir(&primary), "antigravity-cli"]);
    }
    let is_dir = std::fs::metadata(&cli_dir).is_ok_and(|m| m.is_dir());
    let mut out = vec![primary];
    if is_dir && !same_path(&out[0], &cli_dir) {
        out.push(cli_dir);
    }
    out
}

fn same_path(a: &str, b: &str) -> bool {
    let (ca, cb) = (gopath::clean(a), gopath::clean(b));
    if cfg!(windows) { crate::agytools::gojson::field_name_matches(&ca, &cb) } else { ca == cb }
}

// Step types in conversations/<id>.db.
pub(crate) const USER_INPUT_STEP: i64 = 14;
pub(crate) const PLANNER_RESPONSE_STEP: i64 = 15;
pub(crate) const CHECKPOINT_STEP: i64 = 23;

/// Verified Antigravity ChatModelMetadata model enum values.
pub(crate) fn known_model_enum(v: u64) -> &'static str {
    match v {
        342 => "GPT-OSS 120B (Medium)",
        1016 => "Gemini 3.1 Pro (High)",
        1026 => "Claude Opus 4.6 (Thinking)",
        1035 => "Claude Sonnet 4.6 (Thinking)",
        1071 => "Gemini 3.6 Flash (High)",
        1132 => "Gemini 3.5 Flash (High)",
        1298 => "Gemini 3.7 Flash",
        1318 => "Gemini 3.8 Flash",
        1319 => "Gemini 3.8 Flash (Medium)",
        1320 => "Gemini 3.8 Flash",
        1401 => "Claude Opus 5.5 (Medium)",
        1402 => "Claude Opus 5.5 (High)",
        1417 => "Gemini 4 Argon (High)",
        1418 => "Gemini 4 Argon (Medium)",
        1419 => "Gemini 4 Argon (Low)",
        1427 => "Gemini 4 Carbon (High)",
        1437 => "Gemini 4 Carbon (Medium)",
        1525 => "Gemini 4 Hydrogen (High)",
        1526 => "Gemini 4 Hydrogen (Medium)",
        1528 => "Gemini 4 Hydrogen (XHigh)",
        1530 => "Gemini 4 Hydrogen (High)",
        1532 => "Gemini 4 Neon (High)",
        1533 => "Gemini 4 Neon (Medium)",
        1535 => "Gemini 4 Neon (XHigh)",
        1537 => "Orchestrator (Neon)",
        1668 => "Orchestrator (Argon)",
        1669 => "Gemini 4 Hydrogen (Orchestrator)",
        _ => "",
    }
}

/// `idRE`: the app names a conversation's files by a UUID. Nothing else is
/// taken for one (so an id never leaves the app's folders).
pub(crate) fn is_id(s: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$").unwrap()
    });
    RE.is_match(s)
}

const TRANSCRIPT_NAMES: [&str; 2] = ["transcript_full.jsonl", "transcript.jsonl"];

// --- Go's time.Time, as the package uses it ---

/// A time as nanoseconds since 1970 in UTC; None is Go's zero time (which
/// sorts before any other).
pub(crate) type Time = Option<i128>;

const NS: i128 = 1_000_000_000;
/// Go's zero time, 0001-01-01T00:00:00Z, in seconds since 1970.
const GO_ZERO_SECS: i128 = -62_135_596_800;

/// `time.Unix(secs, nanos)`: None only for Go's zero time.
pub(crate) fn unix(secs: i64, nanos: i64) -> Time {
    let t = i128::from(secs) * NS + i128::from(nanos);
    if t == GO_ZERO_SECS * NS { None } else { Some(t) }
}

/// `timestamppb.New(t)` of a time that isn't zero.
pub(crate) fn ts_of(t: i128) -> Timestamp {
    Timestamp { seconds: t.div_euclid(NS) as i64, nanos: t.rem_euclid(NS) as i32, ..Default::default() }
}

/// A message's Timestamp field.
pub(crate) type TsField = MessageField<Timestamp, buffa::Inline<Timestamp>>;

/// `timestamppb.New(t)` when t isn't zero.
pub(crate) fn ts_field(t: Time) -> TsField {
    t.map_or_else(MessageField::none, |t| MessageField::some(ts_of(t)))
}

/// `ts.AsTime()`: a missing one is 1970's start.
pub(crate) fn as_time(ts: &TsField) -> i128 {
    ts.as_option().map_or(0, |t| i128::from(t.seconds) * NS + i128::from(t.nanos))
}

pub(crate) fn system_time(t: SystemTime) -> i128 {
    match t.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    }
}

/// `b.Sub(a).Milliseconds()`, Go's Duration clamped as Sub clamps it.
pub(crate) fn sub_millis(b: i128, a: i128) -> i64 {
    let d = (b - a).clamp(i128::from(i64::MIN), i128::from(i64::MAX));
    (d / 1_000_000) as i64
}

// --- What a conversation reads as ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ItemKind {
    User,
    Agent,
    ToolCall,
    ToolResult,
    Error,
}

/// `convItem`: one parsed event in a conversation's timeline.
#[derive(Clone, Debug)]
pub(crate) struct ConvItem {
    pub kind: ItemKind,
    pub text: String,
    pub at: Time,
    pub step_idx: i64,
    pub tool_call: Option<sv1::ToolCall>,
    pub tool_result: Option<sv1::ToolResult>,
    pub err_msg: String,
}

impl ConvItem {
    pub(crate) fn new(kind: ItemKind, text: String, at: Time, step_idx: i64) -> ConvItem {
        ConvItem { kind, text, at, step_idx, tool_call: None, tool_result: None, err_msg: String::new() }
    }
}

/// `conv`: one conversation as read and cached.
#[derive(Debug, Default)]
pub(crate) struct Conv {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub source: String,
    pub err: String,
    pub model: String,
    pub items: Vec<ConvItem>,
    pub turns: u32,
    pub user_turns: u32,
    pub tool_calls: u32,
    pub error_count: u32,
    pub modified: Time,
    pub db: Option<db::DbParsed>,
    pub tr: Option<transcript::TrParsed>,
}

/// `files`: where one conversation's files are, those it has.
#[derive(Clone, Debug, Default)]
pub(crate) struct Files {
    pub db: String,
    pub pb: String,
    pub transcript: String,
    pub annotation: String,
}

impl Files {
    /// Fills in what f has and self lacks (the merge across folders).
    pub(crate) fn fill(&mut self, f: &Files) {
        for (cur, new) in [
            (&mut self.db, &f.db),
            (&mut self.pb, &f.pb),
            (&mut self.transcript, &f.transcript),
            (&mut self.annotation, &f.annotation),
        ] {
            if cur.is_empty() && !new.is_empty() {
                *cur = new.clone();
            }
        }
    }
}

fn is_regular(p: &str) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.file_type().is_file())
}

/// Names in dir, sorted (`Readdirnames` as Glob reads them); none when it
/// can't be read.
fn dir_names(dir: &str) -> Vec<String> {
    let mut out: Vec<String> = match std::fs::read_dir(dir) {
        Ok(rd) => rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect(),
        Err(_) => Vec::new(),
    };
    out.sort();
    out
}

/// `find`: the conversations in folder, by id.
pub(crate) fn find(folder: &str) -> HashMap<String, Files> {
    let mut out: HashMap<String, Files> = HashMap::new();
    if folder.trim().is_empty() {
        return out;
    }
    let conversations = gopath::join(&[folder, "conversations"]);
    if std::fs::metadata(&conversations).is_ok_and(|m| m.is_dir()) {
        for ext in [".db", ".pb"] {
            for name in dir_names(&conversations) {
                let Some(id) = name.strip_suffix(ext) else { continue };
                if !is_id(id) {
                    continue;
                }
                let m = gopath::join(&[&conversations, &name]);
                let f = out.entry(id.to_string()).or_default();
                if ext == ".db" { f.db = m } else { f.pb = m }
            }
        }
    }
    let brain = gopath::join(&[folder, "brain"]);
    let mut dirs: Vec<(String, bool)> = match std::fs::read_dir(&brain) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.file_type().is_ok_and(|t| t.is_dir())))
            .collect(),
        Err(_) => Vec::new(),
    };
    dirs.sort();
    for (name, is_dir) in dirs {
        if !is_dir || !is_id(&name) {
            continue;
        }
        for t in TRANSCRIPT_NAMES {
            let p = gopath::join(&[&brain, &name, ".system_generated", "logs", t]);
            if is_regular(&p) {
                out.entry(name.clone()).or_default().transcript = p;
                break;
            }
        }
    }
    for (id, f) in out.iter_mut() {
        let p = gopath::join(&[folder, "annotations", &format!("{id}.pbtxt")]);
        if is_regular(&p) {
            f.annotation = p;
        }
    }
    out
}

/// The conversations in folders, merged by id (the first folder's files
/// first).
pub(crate) fn find_folders(folders: &[String]) -> HashMap<String, Files> {
    let mut by_id: HashMap<String, Files> = HashMap::new();
    for folder in folders {
        for (id, f) in find(folder) {
            match by_id.get_mut(&id) {
                Some(cur) => cur.fill(&f),
                None => {
                    by_id.insert(id, f);
                }
            }
        }
    }
    by_id
}

/// The app's conversations in folder, newest activity first.
pub fn list(folder: &str) -> Vec<mv1::AntigravitySession> {
    let mut out: Vec<_> = find(folder).iter().map(|(id, f)| summary(id, f)).collect();
    sort_sessions(&mut out);
    out
}

/// Lists and deduplicates conversations across archive folders (as from
/// `folders_for`), newest activity first.
pub fn list_folders(folders: &[String]) -> Vec<mv1::AntigravitySession> {
    let mut out: Vec<_> = find_folders(folders).iter().map(|(id, f)| summary(id, f)).collect();
    sort_sessions(&mut out);
    out
}

fn sort_sessions(out: &mut [mv1::AntigravitySession]) {
    out.sort_by(|a, b| {
        as_time(&b.last_activity_at).cmp(&as_time(&a.last_activity_at)).then_with(|| a.session_id.cmp(&b.session_id))
    });
}

/// One of them and its conversation events, oldest first.
pub fn read(folder: &str, id: &str) -> Result<(mv1::AntigravitySession, Vec<sv1::SessionEvent>), NoSession> {
    let (s, evs, _) = read_detailed(folder, id, SystemTime::now())?;
    Ok((s, evs))
}

/// A conversation's metadata, its whole event stream (merged tool calls,
/// tool outputs and error steps included), and its detailed stats.
pub fn read_detailed(folder: &str, id: &str, now: SystemTime) -> Result<Detailed, NoSession> {
    if !is_id(id) {
        return Err(NoSession);
    }
    let f = find(folder).remove(id).ok_or(NoSession)?;
    let c = read_conv(id, &f);
    let evs = build_session_events(&c);
    let st = stats::build_archive_stats(&c, system_time(now));
    Ok((describe(&c), evs, st))
}

/// Reads a conversation across archive folders (as `folders_for(env)`),
/// merging its .db and transcript files when they're split across them.
pub fn read_folders(folders: &[String], id: &str, now: SystemTime) -> Result<Detailed, NoSession> {
    read_folders_at(folders, id, system_time(now))
}

pub(crate) fn read_folders_at(folders: &[String], id: &str, now: i128) -> Result<Detailed, NoSession> {
    if !is_id(id) {
        return Err(NoSession);
    }
    let mut merged: Option<Files> = None;
    for folder in folders {
        let Some(f) = find(folder).remove(id) else { continue };
        match merged.as_mut() {
            Some(m) => m.fill(&f),
            None => merged = Some(f),
        }
    }
    let merged = merged.ok_or(NoSession)?;
    let c = read_conv(id, &merged);
    Ok((describe(&c), build_session_events(&c), stats::build_archive_stats(&c, now)))
}

/// Reads brain/<id>/{task.md,implementation_plan.md,walkthrough.md} when id
/// is a conversation's: regular files (no links) of at most 1 MiB of UTF-8.
pub fn read_brain_artifacts(folder: &str, id: &str) -> (String, String, String) {
    if folder.trim().is_empty() || !is_id(id) {
        return Default::default();
    }
    let base = gopath::join(&[folder, "brain", id]);
    let read_one = |name: &str| -> String {
        let p = gopath::join(&[&base, name]);
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_file() && m.len() <= 1 << 20 => {}
            _ => return String::new(),
        }
        match std::fs::read(&p).map(String::from_utf8) {
            Ok(Ok(s)) => s.trim().to_string(),
            _ => String::new(),
        }
    };
    (read_one("task.md"), read_one("implementation_plan.md"), read_one("walkthrough.md"))
}

pub(crate) fn build_session_events(c: &Conv) -> Vec<sv1::SessionEvent> {
    let mut evs = Vec::with_capacity(c.items.len());
    for it in &c.items {
        let kind = match it.kind {
            ItemKind::User => {
                Kind::UserMessage(Box::new(sv1::UserMessage { text: it.text.clone(), ..Default::default() }))
            }
            ItemKind::Agent => {
                Kind::AgentMessage(Box::new(sv1::AgentMessage { text: it.text.clone(), ..Default::default() }))
            }
            ItemKind::ToolCall => Kind::ToolCall(Box::new(it.tool_call.clone().unwrap_or_default())),
            ItemKind::ToolResult => Kind::ToolResult(Box::new(it.tool_result.clone().unwrap_or_default())),
            ItemKind::Error => {
                Kind::Error(Box::new(sv1::ErrorEvent { message: it.err_msg.clone(), ..Default::default() }))
            }
        };
        evs.push(sv1::SessionEvent {
            seq: evs.len() as u64 + 1,
            ts: ts_field(it.at),
            kind: Some(kind),
            ..Default::default()
        });
    }
    evs
}

pub(crate) fn describe(c: &Conv) -> mv1::AntigravitySession {
    let (mut first, mut last): (Time, Time) = (None, None);
    for it in &c.items {
        if it.at.is_none() {
            continue;
        }
        if first.is_none() || it.at < first {
            first = it.at;
        }
        if it.at > last {
            last = it.at;
        }
    }
    if last.is_none() {
        last = c.modified;
    }
    if first.is_none() {
        first = last;
    }
    mv1::AntigravitySession {
        session_id: c.id.clone(),
        title: c.title.clone(),
        cwd: c.cwd.clone(),
        source: c.source.clone(),
        error: c.err.clone(),
        turns: c.turns,
        model: c.model.clone(),
        tool_calls: c.tool_calls,
        error_count: c.error_count,
        user_turns: c.user_turns,
        created_at: ts_field(first),
        last_activity_at: ts_field(last),
        ..Default::default()
    }
}

// --- The caches (工单 #239 I-04) ---

/// `lru`: values by id while their stamp stays the same, those used least
/// recently going first once their weights add up to more than max (the
/// one put last is kept whatever its weight).
struct Lru<V> {
    m: HashMap<String, LruEntry<V>>,
    weight: i64,
    max: i64,
    tick: u64,
}

struct LruEntry<V> {
    stamp: String,
    v: V,
    weight: i64,
    used: u64,
}

impl<V: Clone> Lru<V> {
    fn new(max: i64) -> Lru<V> {
        Lru { m: HashMap::new(), weight: 0, max, tick: 0 }
    }

    fn get(&mut self, id: &str, stamp: &str) -> Option<V> {
        let e = self.m.get_mut(id).filter(|e| e.stamp == stamp)?;
        self.tick += 1;
        e.used = self.tick;
        Some(e.v.clone())
    }

    fn put(&mut self, id: &str, stamp: String, v: V, weight: i64) {
        if let Some(old) = self.m.get(id) {
            self.weight -= old.weight;
        }
        self.tick += 1;
        self.m.insert(id.to_string(), LruEntry { stamp, v, weight, used: self.tick });
        self.weight += weight;
        while self.weight > self.max && self.m.len() > 1 {
            let oldest = self.m.iter().filter(|(k, _)| *k != id).min_by_key(|(_, e)| e.used).map(|(k, _)| k.clone());
            let Some(oldest) = oldest else { break };
            if let Some(e) = self.m.remove(&oldest) {
                self.weight -= e.weight;
            }
        }
    }
}

/// What was read of conversations while their files stay as they were, up
/// to about 8 MiB of their files; and what `list` says of each (the owner's
/// page lists them every 15 s), a few hundred bytes apiece.
static CONVS: LazyLock<Mutex<Lru<Arc<Conv>>>> = LazyLock::new(|| Mutex::new(Lru::new(8 << 20)));
static SUMMARIES: LazyLock<Mutex<Lru<mv1::AntigravitySession>>> = LazyLock::new(|| Mutex::new(Lru::new(8192)));

fn mtime_nanos(m: &std::fs::Metadata) -> i128 {
    m.modified().map_or(0, system_time)
}

/// `stamp`: what changes when any of a conversation's files does, and how
/// many bytes they hold.
fn stamp(f: &Files) -> (String, i64) {
    let mut b = String::new();
    let mut size: i64 = 0;
    let wal = if f.db.is_empty() { "-wal".to_string() } else { format!("{}-wal", f.db) };
    for p in [&f.db, &wal, &f.pb, &f.transcript, &f.annotation] {
        if p.is_empty() {
            continue;
        }
        if let Ok(st) = std::fs::metadata(p) {
            b.push_str(&format!("{p}:{}:{};", st.len(), mtime_nanos(&st)));
            size += st.len() as i64;
        }
    }
    (b, size)
}

/// `summary`: `describe(read(id, f))`, kept apart from the conversation.
pub(crate) fn summary(id: &str, f: &Files) -> mv1::AntigravitySession {
    let (key, _) = stamp(f);
    if let Some(s) = SUMMARIES.lock().unwrap().get(id, &key) {
        return s;
    }
    let s = describe(&read_conv(id, f));
    SUMMARIES.lock().unwrap().put(id, key, s.clone(), 1);
    s
}

/// `modified`: when its files last changed.
pub(crate) fn modified(f: &Files) -> Time {
    let mut t: Time = None;
    let wal = if f.db.is_empty() { "-wal".to_string() } else { format!("{}-wal", f.db) };
    for p in [&f.db, &wal, &f.pb, &f.transcript] {
        if p.is_empty() {
            continue;
        }
        if let Ok(st) = std::fs::metadata(p) {
            let m = Some(mtime_nanos(&st));
            if m > t {
                t = m;
            }
        }
    }
    t
}

/// `read`: one conversation, from the cache while its files are as they
/// were.
pub(crate) fn read_conv(id: &str, f: &Files) -> Arc<Conv> {
    let (key, size) = stamp(f);
    if let Some(c) = CONVS.lock().unwrap().get(id, &key) {
        return c;
    }
    let c = Arc::new(read_files(id, f));
    CONVS.lock().unwrap().put(id, key, c.clone(), size);
    c
}

fn read_files(id: &str, f: &Files) -> Conv {
    let mut c = Conv { id: id.to_string(), modified: modified(f), ..Default::default() };
    let mut why: Vec<String> = Vec::new();

    let mut db_items: Option<Vec<ConvItem>> = None;
    if !f.db.is_empty() {
        let (parsed, err) = db::read_db_full(&f.db);
        match (parsed, err) {
            (Some(p), None) if !p.items.is_empty() => {
                c.items = p.items.clone();
                db_items = Some(p.items.clone());
                c.cwd = p.cwd.clone();
                c.source = "db".into();
                c.db = Some(p);
            }
            (parsed, err) => {
                why.push(format!("conversation database: {}", err.unwrap_or_else(|| "no messages found in it".into())));
                if let Some(p) = parsed {
                    if !p.cwd.is_empty() {
                        c.cwd = p.cwd.clone();
                    }
                    if !p.generations.is_empty() || !p.compactions.is_empty() {
                        c.db = Some(p);
                    }
                }
            }
        }
    }

    if !f.transcript.is_empty() {
        let step_times = c.db.as_ref().map(|d| &d.step_times);
        match transcript::read_transcript_full(&f.transcript, step_times) {
            Ok(tr) if !tr.items.is_empty() => {
                if c.cwd.is_empty() && !tr.cwd.is_empty() {
                    c.cwd = tr.cwd.clone();
                }
                if c.source == "db" {
                    if let Some(dbi) = &db_items {
                        c.items = merge_db_and_transcript_items(dbi, &tr.items);
                    }
                } else if c.source.is_empty() {
                    c.items = tr.items.clone();
                    c.source = "transcript".into();
                }
                c.tr = Some(tr);
            }
            res if c.source.is_empty() => {
                let e = res.err().unwrap_or_else(|| "no messages found in it".into());
                why.push(format!("transcript: {e}"));
            }
            _ => {}
        }
    }

    if c.source.is_empty() && !f.pb.is_empty() && f.db.is_empty() && f.transcript.is_empty() {
        why.push("an older version's encrypted conversation file".into());
    }
    if c.source.is_empty() {
        if why.is_empty() {
            why.push("no conversation file".into());
        }
        c.err = why.join("; ");
    }

    // Turns (user + agent messages), userTurns, toolCalls, errorCount, and model.
    let (mut turns, mut user_turns, mut tool_calls, mut err_count) = (0u32, 0u32, 0u32, 0u32);
    for it in &c.items {
        match it.kind {
            ItemKind::User => {
                turns += 1;
                user_turns += 1;
            }
            ItemKind::Agent => turns += 1,
            ItemKind::ToolCall => tool_calls += 1,
            ItemKind::Error => err_count += 1,
            ItemKind::ToolResult => {}
        }
    }
    let has_tr_errors = c.tr.as_ref().is_some_and(|t| t.err_cnt > 0);
    if let Some(d) = &c.db {
        for g in &d.generations {
            if !g.model_name.is_empty() {
                c.model = g.model_name.clone();
            }
            if !g.err_text.is_empty() && !has_tr_errors {
                err_count += 1;
            }
        }
    }
    if c.model.is_empty()
        && let Some(t) = &c.tr
        && !t.model.is_empty()
    {
        c.model = t.model.clone();
    }
    c.turns = turns;
    c.user_turns = user_turns;
    c.tool_calls = tool_calls;
    c.error_count = err_count;

    if !f.annotation.is_empty() {
        c.title = transcript::annotation_title(&f.annotation);
    }
    if c.title.is_empty()
        && let Some(it) = c.items.iter().find(|it| it.kind == ItemKind::User)
    {
        c.title = transcript::first_line(&it.text);
    }
    c
}

/// `mergeDBAndTranscriptItems`: keeps the .db's user and assistant texts
/// and times, interleaving the transcript's tool calls, tool outputs and
/// error steps turn by turn.
pub(crate) fn merge_db_and_transcript_items(db_items: &[ConvItem], tr_items: &[ConvItem]) -> Vec<ConvItem> {
    let has_extra =
        tr_items.iter().any(|it| matches!(it.kind, ItemKind::ToolCall | ItemKind::ToolResult | ItemKind::Error));
    if !has_extra {
        return db_items.to_vec();
    }
    fn split_by_user(list: &[ConvItem]) -> Vec<Vec<ConvItem>> {
        let mut groups = Vec::new();
        let mut cur: Vec<ConvItem> = Vec::new();
        for it in list {
            if it.kind == ItemKind::User && !cur.is_empty() {
                groups.push(std::mem::take(&mut cur));
            }
            cur.push(it.clone());
        }
        if !cur.is_empty() {
            groups.push(cur);
        }
        groups
    }
    let db_turns = split_by_user(db_items);
    let tr_turns = split_by_user(tr_items);
    let mut merged = Vec::new();
    for t in 0..db_turns.len().max(tr_turns.len()) {
        if t >= tr_turns.len() {
            merged.extend(db_turns[t].iter().cloned());
            continue;
        }
        if t >= db_turns.len() {
            merged.extend(tr_turns[t].iter().cloned());
            continue;
        }
        let db_users: Vec<&ConvItem> = db_turns[t].iter().filter(|it| it.kind == ItemKind::User).collect();
        let db_agents: Vec<&ConvItem> = db_turns[t].iter().filter(|it| it.kind == ItemKind::Agent).collect();
        let (mut ui, mut ai) = (0, 0);
        for it in &tr_turns[t] {
            let (list, i) = match it.kind {
                ItemKind::User => (&db_users, &mut ui),
                ItemKind::Agent => (&db_agents, &mut ai),
                _ => {
                    merged.push(it.clone());
                    continue;
                }
            };
            if *i < list.len() {
                let mut x = list[*i].clone();
                if x.at.is_none() {
                    x.at = it.at;
                }
                merged.push(x);
                *i += 1;
            } else {
                merged.push(it.clone());
            }
        }
        merged.extend(db_users[ui..].iter().map(|x| (*x).clone()));
        merged.extend(db_agents[ai..].iter().map(|x| (*x).clone()));
    }
    merged
}

/// `strings.ToLower`.
pub(crate) fn go_lower(s: &str) -> String {
    s.chars().map(aide_base::unicode::to_lower).collect()
}

/// `sliceUTF8Safe`: s cut to at most max bytes, at a character's start.
pub(crate) fn slice_utf8_safe(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut cut = max;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    &s[..cut]
}
