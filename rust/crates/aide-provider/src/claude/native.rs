//! `native.go`: the Claude Code sessions the Claude desktop app keeps, read
//! only, so the owner sees in Aide those he has there
//! (docs/claude-sessions.md). The app lists each in its own index, one
//! record a session (<index>/<account>/<workspace>/local_<id>.json: its
//! title, folder and times); Claude Code writes the conversation, in plain
//! JSON lines, to <config>/projects/<folder>/<Claude Code's id>.jsonl,
//! config being $CLAUDE_CONFIG_DIR or ~/.claude. Where the app keeps its
//! index is found as desktop_indexes finds it, never by the names seen on
//! one computer.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read as _, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;
#[cfg(not(unix))]
use std::time::UNIX_EPOCH;

use aide_proto::aide::machine::v1::ClaudeSession;
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{AgentMessage, SessionEvent, ToolCall, ToolResult, UserMessage};
use buffa::MessageField;
use buffa_types::google::protobuf::Timestamp;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;

use super::desktop::desktop_indexes;
use crate::{ToolKind, tool_title, truncate};

/// `ErrNoSession`: the app lists no session by that id ([`read`]'s None).
pub const ERR_NO_SESSION: &str = "the Claude desktop app has no such session";

/// What [`list`] and [`read`] say of a session whose transcript is not here.
const NO_TRANSCRIPT: &str = "no Claude Code transcript of it on this machine";

/// `Places`: where a machine's Claude sessions are read from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Places {
    /// The app's claude-code-sessions folders.
    pub indexes: Vec<String>,
    /// Claude Code's configuration folder.
    pub config: String,
}

/// `PlacesFor`: the places for a process with environment env (APPDATA,
/// LOCALAPPDATA and CLAUDE_CONFIG_DIR as there; the home folder this
/// process's).
pub fn places_for(env: &[String]) -> Places {
    let get = |name: &str| {
        let mut v = String::new();
        for kv in env {
            let (k, val) = kv.split_once('=').unwrap_or((kv, ""));
            if k.eq_ignore_ascii_case(name) {
                v = val.to_string();
            }
        }
        v
    };
    let home = super::UserDirs::from_env().home;
    let mut config = get(super::HOME_VAR);
    if config.trim().is_empty() {
        config = Path::new(&home).join(".claude").to_string_lossy().into_owned();
    }
    let indexes = desktop_indexes(&home, &get("APPDATA"), &get("LOCALAPPDATA"))
        .into_iter()
        .filter(|d| Path::new(d).is_dir())
        .collect();
    Places { indexes, config }
}

/// `nativeRecord`: the part of the app's record read.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct NativeRecord {
    session_id: Option<String>,
    #[serde(rename = "cliSessionId")]
    cli_session_id: Option<String>,
    cwd: Option<String>,
    origin_cwd: Option<String>,
    created_at: Option<i64>,
    last_activity_at: Option<i64>,
    is_archived: Option<bool>,
    title: Option<String>,
    model: Option<String>,
    post_turn_summary: Option<PostTurnSummary>,
    git_anchors: Option<Vec<GitAnchor>>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct PostTurnSummary {
    status_category: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct GitAnchor {
    git_root: Option<String>,
}

impl NativeRecord {
    pub fn session_id(&self) -> &str {
        self.session_id.as_deref().unwrap_or("")
    }

    pub fn cli_session_id(&self) -> &str {
        self.cli_session_id.as_deref().unwrap_or("")
    }

    pub fn cwd(&self) -> &str {
        self.cwd.as_deref().unwrap_or("")
    }

    pub fn is_archived(&self) -> bool {
        self.is_archived.unwrap_or(false)
    }

    fn last_activity_at(&self) -> i64 {
        self.last_activity_at.unwrap_or(0)
    }
}

/// The entries of dir, sorted by name (Go's filepath.Glob order).
fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> =
        std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    out.sort();
    out
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `records`: the app's records in the index folders, one per session (a
/// session listed under two accounts: its newest), with whether each is
/// archived; deleted ones (a deleted_<id> beside) are not.
pub(super) fn records(indexes: &[String]) -> Vec<NativeRecord> {
    let mut by_id: HashMap<String, NativeRecord> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut archived: HashMap<String, bool> = HashMap::new();
    for idx in indexes {
        for acct in sorted_entries(Path::new(idx)) {
            for dir in sorted_entries(&acct) {
                for a in archived_index(&dir) {
                    archived.insert(a, true);
                }
                for f in sorted_entries(&dir) {
                    let name = name_of(&f);
                    if !(name.starts_with("local_") && name.ends_with(".json")) {
                        continue;
                    }
                    let Ok(b) = std::fs::read(&f) else { continue };
                    let Ok(r) = serde_json::from_slice::<NativeRecord>(&b) else { continue };
                    if r.session_id().is_empty() {
                        continue;
                    }
                    let id = r.session_id().strip_prefix("local_").unwrap_or(r.session_id());
                    if dir.join(format!("deleted_{id}")).exists() {
                        continue;
                    }
                    let sid = r.session_id().to_string();
                    match by_id.get(&sid) {
                        Some(old) if r.last_activity_at() <= old.last_activity_at() => {}
                        Some(_) => {
                            by_id.insert(sid, r);
                        }
                        None => {
                            order.push(sid.clone());
                            by_id.insert(sid, r);
                        }
                    }
                }
            }
        }
    }
    order
        .into_iter()
        .filter_map(|sid| by_id.remove(&sid))
        .map(|mut r| {
            let sid = r.session_id().to_string();
            let short = sid.strip_prefix("local_").unwrap_or(&sid);
            let a = r.is_archived() || archived.contains_key(&sid) || archived.contains_key(short);
            r.is_archived = Some(a);
            r
        })
        .collect()
}

/// `archivedIndex`: the sessions archived-sessions.idx in dir names:
/// {"v":1,"archived":["local_…", …]}.
fn archived_index(dir: &Path) -> Vec<String> {
    let Ok(b) = std::fs::read(dir.join("archived-sessions.idx")) else { return Vec::new() };
    let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(&b) else { return Vec::new() };
    match m.get("archived") {
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    }
}

/// What tells a session to leave out: by Claude Code's id, and the folder
/// it works in.
pub type Skip<'a> = Option<&'a dyn Fn(&str, &str) -> bool>;

/// `List`: the sessions the app lists, newest activity first, but those
/// skip names.
pub fn list(p: &Places, skip: Skip<'_>) -> Vec<ClaudeSession> {
    let mut out = Vec::new();
    let mut repos: HashMap<String, String> = HashMap::new();
    for r in records(&p.indexes) {
        if skip.is_some_and(|f| f(r.cli_session_id(), r.cwd())) {
            continue;
        }
        let mut s = describe_native(&r);
        let dir = work_folder(&r);
        s.repo = repos.entry(dir.clone()).or_insert_with(|| repo_of(&dir)).clone();
        if transcript_path(&p.config, r.cli_session_id()).is_empty() {
            s.error = NO_TRANSCRIPT.into();
        }
        out.push(s);
    }
    let at = |s: &ClaudeSession| s.last_activity_at.as_option().map_or((0, 0), |t| (t.seconds, t.nanos));
    out.sort_by(|a, b| at(b).cmp(&at(a)).then_with(|| a.session_id.cmp(&b.session_id)));
    out
}

/// `workFolder`: the folder the session works in: its cwd, else where it
/// started, else its git checkout.
fn work_folder(r: &NativeRecord) -> String {
    if !r.cwd().is_empty() {
        return r.cwd().into();
    }
    if let Some(o) = r.origin_cwd.as_deref().filter(|o| !o.is_empty()) {
        return o.into();
    }
    r.git_anchors.as_ref().and_then(|a| a.first()).and_then(|a| a.git_root.clone()).unwrap_or_default()
}

fn ms_timestamp(ms: i64) -> Option<Timestamp> {
    (ms > 0).then(|| Timestamp {
        seconds: ms.div_euclid(1000),
        nanos: (ms.rem_euclid(1000) * 1_000_000) as i32,
        ..Default::default()
    })
}

fn describe_native(r: &NativeRecord) -> ClaudeSession {
    let created = r.created_at.unwrap_or(0);
    ClaudeSession {
        session_id: r.session_id().into(),
        cli_session_id: r.cli_session_id().into(),
        title: r.title.clone().unwrap_or_default(),
        cwd: work_folder(r),
        created_at: ms_timestamp(created).map_or_else(MessageField::none, MessageField::some),
        last_activity_at: ms_timestamp(r.last_activity_at().max(created))
            .map_or_else(MessageField::none, MessageField::some),
        archived: r.is_archived(),
        model: r.model.clone().unwrap_or_default(),
        status: r.post_turn_summary.as_ref().and_then(|p| p.status_category.clone()).unwrap_or_default(),
        ..Default::default()
    }
}

fn bad_id(id: &str) -> bool {
    id.is_empty() || id.contains(['/', '\\', '*', '?', '[', ']']) || id.contains("..") || id == "."
}

/// `transcriptPath`: Claude Code's transcript of the session: the
/// <id>.jsonl in one of its projects' folders (named after the folder it
/// works in, a name not worked out here: each is looked in); "" none.
fn transcript_path(config: &str, cli_id: &str) -> String {
    if bad_id(cli_id) {
        return String::new();
    }
    let mut newest = String::new();
    let mut at: Option<SystemTime> = None;
    for project in sorted_entries(&Path::new(config).join("projects")) {
        let p = project.join(format!("{cli_id}.jsonl"));
        let Ok(st) = std::fs::metadata(&p) else { continue };
        let Ok(m) = st.modified() else { continue };
        if at.is_none_or(|a| m > a) {
            (newest, at) = (p.to_string_lossy().into_owned(), Some(m));
        }
    }
    newest
}

/// `Read`: one session the app lists (by the app's id or Claude Code's),
/// and its conversation as session events (seq: the transcript's line
/// number times 1000, plus the block's place in the line). None: the app
/// lists no such session ([`ERR_NO_SESSION`]).
pub fn read(p: &Places, id: &str, skip: Skip<'_>) -> Option<(ClaudeSession, Vec<SessionEvent>)> {
    for r in records(&p.indexes) {
        if (r.session_id() != id && r.cli_session_id() != id) || skip.is_some_and(|f| f(r.cli_session_id(), r.cwd())) {
            continue;
        }
        let mut s = describe_native(&r);
        s.repo = repo_of(&work_folder(&r));
        let path = transcript_path(&p.config, r.cli_session_id());
        if path.is_empty() {
            s.error = NO_TRANSCRIPT.into();
            return Some((s, Vec::new()));
        }
        return Some(match read_transcript(&path) {
            Ok(evs) => (s, evs),
            Err(e) => {
                s.error = e;
                (s, Vec::new())
            }
        });
    }
    None
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct TranscriptLine {
    r#type: Option<String>,
    is_sidechain: Option<bool>,
    is_meta: Option<bool>,
    timestamp: Option<String>,
    message: Option<Box<RawValue>>,
}

#[derive(Default)]
struct Block {
    r#type: String,
    text: String,
    id: String,
    name: String,
    input: Option<Box<RawValue>>,
    tool_use_id: String,
    content: Option<Box<RawValue>>,
    is_error: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawBlock {
    r#type: Option<String>,
    text: Option<String>,
    id: Option<String>,
    name: Option<String>,
    input: Option<Box<RawValue>>,
    tool_use_id: Option<String>,
    content: Option<Box<RawValue>>,
    is_error: Option<bool>,
}

impl From<RawBlock> for Block {
    fn from(b: RawBlock) -> Block {
        Block {
            r#type: b.r#type.unwrap_or_default(),
            text: b.text.unwrap_or_default(),
            id: b.id.unwrap_or_default(),
            name: b.name.unwrap_or_default(),
            input: b.input,
            tool_use_id: b.tool_use_id.unwrap_or_default(),
            content: b.content,
            is_error: b.is_error.unwrap_or(false),
        }
    }
}

fn content_blocks(raw: &RawValue) -> Vec<Block> {
    if let Ok(s) = serde_json::from_str::<String>(raw.get()) {
        return vec![Block { r#type: "text".into(), text: s, ..Default::default() }];
    }
    let Ok(items) = serde_json::from_str::<Vec<Box<RawValue>>>(raw.get()) else { return Vec::new() };
    items.iter().filter_map(|i| serde_json::from_str::<RawBlock>(i.get()).ok()).map(Block::from).collect()
}

/// `blocks`: a message's content: a string is one text block.
fn blocks(msg: Option<&RawValue>) -> Vec<Block> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct M {
        content: Option<Box<RawValue>>,
    }
    let Some(msg) = msg else { return Vec::new() };
    let Ok(m) = serde_json::from_str::<M>(msg.get()) else { return Vec::new() };
    m.content.as_deref().map(content_blocks).unwrap_or_default()
}

/// `resultText`: a tool result's text (a string, or text blocks).
fn result_text(c: Option<&RawValue>) -> String {
    let Some(c) = c else { return String::new() };
    content_blocks(c).into_iter().filter(|b| b.r#type == "text").map(|b| b.text).collect::<Vec<_>>().join("\n")
}

/// `harnessText`: what Claude Code adds as the user's that the owner did
/// not write (a command's output, a reminder), shown as nothing.
static HARNESS_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\t\n\f\r ]*<(command-name|command-message|local-command-stdout|local-command-stderr|system-reminder|local-command-caveat)>")
        .expect("harness regexp")
});

/// `lineEvents`: what one line of a transcript shows, numbered after it (a
/// line can carry several blocks; each gets a seq of its own, the line's
/// times 1000 plus its place).
fn line_events(n: u64, line: &[u8]) -> Vec<SessionEvent> {
    let Ok(l) = serde_json::from_slice::<TranscriptLine>(line) else { return Vec::new() };
    let typ = l.r#type.as_deref().unwrap_or("");
    if l.is_sidechain.unwrap_or(false) || l.is_meta.unwrap_or(false) || (typ != "user" && typ != "assistant") {
        return Vec::new();
    }
    let ts = l.timestamp.as_deref().and_then(|s| s.parse::<jiff::Timestamp>().ok()).map(|t| Timestamp {
        seconds: t.as_second(),
        nanos: t.subsec_nanosecond(),
        ..Default::default()
    });
    let mut out: Vec<SessionEvent> = Vec::new();
    let mut add = |k: Kind| {
        let seq = n * 1000 + out.len() as u64;
        out.push(SessionEvent {
            seq,
            ts: ts.clone().map_or_else(MessageField::none, MessageField::some),
            kind: Some(k),
            ..Default::default()
        });
    };
    for b in blocks(l.message.as_deref()) {
        match (typ, b.r#type.as_str()) {
            ("user", "text") => {
                if !b.text.trim().is_empty() && !HARNESS_TEXT.is_match(&b.text) {
                    add(Kind::UserMessage(Box::new(UserMessage { text: b.text, ..Default::default() })));
                }
            }
            ("user", "image") => {
                add(Kind::UserMessage(Box::new(UserMessage { text: "[image]".into(), ..Default::default() })));
            }
            ("user", "tool_result") => {
                let (text, cut) = truncate(&result_text(b.content.as_deref()), 16 << 10);
                add(Kind::ToolResult(Box::new(ToolResult {
                    call_id: b.tool_use_id,
                    summary: text,
                    is_error: b.is_error,
                    truncated: cut,
                    ..Default::default()
                })));
            }
            ("assistant", "text") => {
                if !b.text.trim().is_empty() {
                    add(Kind::AgentMessage(Box::new(AgentMessage { text: b.text, ..Default::default() })));
                }
            }
            ("assistant", "tool_use") => {
                let input = b.input.as_deref().map_or("", RawValue::get);
                let (args, _) = truncate(input, 500);
                add(Kind::ToolCall(Box::new(ToolCall {
                    call_id: b.id,
                    kind: ToolKind::Other.as_str().into(),
                    title: tool_title(&b.name, input.as_bytes()),
                    name: b.name,
                    summary: args,
                    ..Default::default()
                })));
            }
            _ => {}
        }
    }
    out
}

/// `maxTranscripts`: the transcripts whose reads are kept.
const MAX_TRANSCRIPTS: usize = 32;

/// What was read of the transcripts (工单 #246), by path.
pub(super) static TRANSCRIPTS: LazyLock<Mutex<HashMap<String, TranscriptRead>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Which file a file is (Go's os.SameFile).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileId(u64, u64);

fn file_id(m: &std::fs::Metadata) -> FileId {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        FileId(m.dev(), m.ino())
    }
    #[cfg(not(unix))]
    {
        let created = m.created().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).unwrap_or_default();
        FileId(created.as_secs(), u64::from(created.subsec_nanos()))
    }
}

/// `transcriptRead`: what was read of a transcript: its whole lines (up to
/// off, the lines numbered to line) and what they show; the last line when
/// it had no newline yet, shown but read again next time.
#[derive(Default)]
pub(super) struct TranscriptRead {
    id: Option<FileId>,
    size: u64,
    modified: Option<SystemTime>,
    off: u64,
    line: u64,
    /// The bytes just before off, to tell an append from a rewrite.
    end: Vec<u8>,
    evs: Vec<SessionEvent>,
    tail: Vec<SessionEvent>,
}

impl TranscriptRead {
    /// `continues`: f is the file read before, with what was read still
    /// there.
    fn continues(&self, f: &mut std::fs::File, m: &std::fs::Metadata) -> bool {
        if self.id != Some(file_id(m)) || m.len() < self.off {
            return false;
        }
        let mut b = vec![0u8; self.end.len()];
        f.seek(SeekFrom::Start(self.off - self.end.len() as u64)).is_ok()
            && f.read_exact(&mut b).is_ok()
            && b == self.end
    }

    /// `readOn`: f read on from off to its end.
    fn read_on(&mut self, f: &mut std::fs::File, m: &std::fs::Metadata) -> Result<(), String> {
        f.seek(SeekFrom::Start(self.off)).map_err(|e| e.to_string())?;
        let mut rd = BufReader::with_capacity(1 << 20, f);
        self.tail.clear();
        loop {
            let mut line = Vec::new();
            rd.read_until(b'\n', &mut line).map_err(|e| e.to_string())?;
            if line.last() == Some(&b'\n') {
                self.line += 1;
                self.off += line.len() as u64;
                if !line.trim_ascii().is_empty() {
                    let evs = line_events(self.line, &line);
                    self.evs.extend(evs);
                }
                self.end = line[line.len().saturating_sub(64)..].to_vec();
                continue;
            }
            if !line.trim_ascii().is_empty() {
                // Not ended yet.
                self.tail = line_events(self.line + 1, &line);
            }
            (self.id, self.size, self.modified) = (Some(file_id(m)), m.len(), m.modified().ok());
            return Ok(());
        }
    }
}

/// `readTranscript`: the conversation in a transcript: the owner's
/// prompts, Claude's replies, tool calls and results; not a subagent's
/// side conversation, nor what Claude Code adds itself.
///
/// What was read of a transcript is kept (工单 #246): a read of it
/// unchanged since (the same file, size and time) parses nothing again,
/// and one that only grew parses what was added, Claude Code only
/// appending to its transcripts. A file replaced, cut, or changed before
/// its end is read whole again.
pub(super) fn read_transcript(path: &str) -> Result<Vec<SessionEvent>, String> {
    let mut f =
        std::fs::File::open(path).map_err(|e| crate::Error::from(e).wrap(format!("open {path}")).to_string())?;
    let m = f.metadata().map_err(|e| e.to_string())?;
    let mut all = TRANSCRIPTS.lock().unwrap_or_else(|e| e.into_inner());
    let mut c = match all.remove(path) {
        Some(c) if c.continues(&mut f, &m) => c,
        _ => TranscriptRead::default(),
    };
    if c.size != m.len() || c.modified != m.modified().ok() || c.id.is_none() {
        c.read_on(&mut f, &m)?;
    }
    if all.len() >= MAX_TRANSCRIPTS
        && let Some(k) = all.keys().next().cloned()
    {
        all.remove(&k); // one out, any: a bound, not an order
    }
    let mut out = c.evs.clone();
    out.extend(c.tail.iter().cloned());
    all.insert(path.to_string(), c);
    Ok(out)
}

/// `RepoOf`: "owner/repo" of the GitHub repository dir is a checkout of,
/// as the checkout's own origin remote says (its .git folder, or the .git
/// file of a worktree, found from dir upwards); "" when none.
pub fn repo_of(dir: &str) -> String {
    if dir.is_empty() {
        return String::new();
    }
    let mut d = PathBuf::from(dir);
    loop {
        let git_dir = git_dir_of(&d.join(".git"));
        if !git_dir.as_os_str().is_empty() {
            return github_repo(&origin_url(&git_dir));
        }
        if !d.pop() {
            return String::new();
        }
    }
}

/// `gitDirOf`: the repository's own git folder for a .git at p (a folder,
/// or a worktree's file "gitdir: …" whose commondir leads to it); empty
/// when p is neither.
fn git_dir_of(p: &Path) -> PathBuf {
    let Ok(st) = std::fs::metadata(p) else { return PathBuf::new() };
    if st.is_dir() {
        return p.to_path_buf();
    }
    let Ok(b) = std::fs::read_to_string(p) else { return PathBuf::new() };
    let Some(g) = b.trim().strip_prefix("gitdir:") else { return PathBuf::new() };
    let mut g = PathBuf::from(g.trim());
    if !g.is_absolute() {
        g = p.parent().unwrap_or(Path::new("")).join(g);
    }
    if let Ok(c) = std::fs::read_to_string(g.join("commondir")) {
        let mut common = PathBuf::from(c.trim());
        if !common.is_absolute() {
            common = g.join(common);
        }
        return clean(&common);
    }
    g
}

/// Go's filepath.Clean of a path: "." and ".." taken out where they can be.
fn clean(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            c => out.push(c),
        }
    }
    out
}

static REMOTE_ORIGIN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^\[[\t\n\f\r ]*remote[\t\n\f\r ]+"origin"[\t\n\f\r ]*\]$"#).expect("remote regexp"));

/// `originURL`: remote "origin"'s url in the git folder's config.
fn origin_url(git_dir: &Path) -> String {
    let Ok(b) = std::fs::read_to_string(git_dir.join("config")) else { return String::new() };
    let mut inside = false;
    for line in b.split('\n') {
        let line = line.trim();
        if line.starts_with('[') {
            inside = REMOTE_ORIGIN.is_match(line);
            continue;
        }
        if let Some((k, v)) = line.split_once('=')
            && inside
            && k.trim().eq_ignore_ascii_case("url")
        {
            return v.trim().trim_matches('"').to_string();
        }
    }
    String::new()
}

/// `githubURL`: https://github.com/o/r(.git), git@github.com:o/r(.git),
/// ssh://git@github.com/o/r, git://github.com/o/r; a user or token before
/// the host is allowed.
static GITHUB_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:https?|ssh|git)://(?:[^@/]+@)?github\.com(?::[0-9]+)?/|(?:[^@/]+@)?github\.com:)([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+?)(?:\.git)?/?$")
        .expect("github regexp")
});

/// `githubRepo`: "owner/repo" of a GitHub remote url; "" for another host.
pub(super) fn github_repo(url: &str) -> String {
    match GITHUB_URL.captures(url.trim()) {
        Some(m) => format!("{}/{}", &m[1], &m[2]),
        None => String::new(),
    }
}

#[cfg(test)]
pub(super) fn forget_transcript(path: &str) {
    TRANSCRIPTS.lock().unwrap_or_else(|e| e.into_inner()).remove(path);
}
