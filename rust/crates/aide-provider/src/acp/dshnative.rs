//! What the provider reads of DeepSeek Harness's (DSH's) home (the part acp uses): where the home is,
//! a session's log (its compactions, 工单 #292), DSH Desktop's archived
//! sessions (工单 #67) and the session id DSH Desktop gives one Aide names.
//! It only reads DSH's files. Listing and reading DSH's sessions as
//! Aide's (List, Read, M5.3) are here too; their transcript is
//! dshtranscript.rs, the write lock's probe dshlock.rs.
//!
//! What it knows of DSH's files comes from its npm packages (0.2.2-rc.1 to
//! rc.4): @deepseek-ai/dsh-home-paths, dsh-session,
//! dsh-session-persistence-jsonl and dsh-workspace.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::value::RawValue;

use aide_proto::aide::machine::v1::{DSHSession, DSHSessionState};
use aide_proto::aide::session::v1::SessionEvent;
use buffa::MessageField;
use buffa_types::google::protobuf::Timestamp;

use crate::Error;

/// `ErrNotFound`'s text: DSH has no session by that id.
pub const NOT_FOUND: &str = "no such DSH session";

/// `Home`: DSH's home for a process with environment env, as DSH finds
/// it: $DSH_HOME unless blank ("~" is the home folder), else ~/.dsh
/// (%USERPROFILE%\.dsh on Windows).
pub fn home(env: &[String]) -> Result<String, Error> {
    let mut h = String::new();
    for kv in env {
        let (name, v) = kv.split_once('=').unwrap_or((kv, ""));
        if name == "DSH_HOME" || cfg!(windows) && name.eq_ignore_ascii_case("DSH_HOME") {
            h = v.to_string();
        }
    }
    let home = super::home_dir();
    if home.is_empty() {
        return Err(Error::new("$HOME is not defined"));
    }
    let h = if h.trim().is_empty() {
        Path::new(&home).join(".dsh")
    } else if h == "~" {
        PathBuf::from(&home)
    } else if let Some(rest) = h.strip_prefix("~/").or_else(|| h.strip_prefix("~\\")) {
        Path::new(&home).join(rest)
    } else {
        PathBuf::from(h)
    };
    Ok(abs(&h))
}

/// `filepath.Abs`: p made absolute and cleaned.
fn abs(p: &Path) -> String {
    let p = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().map(|d| d.join(p)).unwrap_or_else(|_| p.to_path_buf())
    };
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out.to_string_lossy().into_owned()
}

/// `SessionID`: the id DSH Desktop gives the session Aide names uuid.
pub(crate) fn session_id(uuid: &str) -> String {
    format!("session-{uuid}")
}

/// `formatVersion`: the log format this reads (DSH's
/// SESSION_FORMAT_VERSION).
const FORMAT_VERSION: i64 = 4;

/// `logFile`: the log DSH reads in a session's directory (None when it has
/// none): session.jsonl is format 0, session.vN.jsonl format N, with .zstd
/// when compressed. DSH keeps the older formats it migrated from beside the
/// newest, which is the one it reads.
fn log_file(dir: &Path) -> std::io::Result<Option<PathBuf>> {
    static NAME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^session(?:\.v([1-9][0-9]*))?\.jsonl(\.zstd)?$").expect("logName")
    });
    let mut best: (Option<PathBuf>, i64) = (None, -1);
    for e in std::fs::read_dir(dir)? {
        let Ok(e) = e else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(m) = NAME.captures(&name) else { continue };
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let v = match m.get(1) {
            Some(v) => match v.as_str().parse::<i64>() {
                Ok(v) => v,
                Err(_) => continue,
            },
            None => 0,
        };
        if v > best.1 || v == best.1 && m.get(2).is_some() {
            best = (Some(dir.join(&name)), v);
        }
    }
    Ok(best.0)
}

/// `header`: the first line of a log (SessionHeader).
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Header {
    #[serde(deserialize_with = "super::nul")]
    r#type: String,
    #[serde(deserialize_with = "super::nul")]
    version: i64,
    #[serde(deserialize_with = "super::nul")]
    pub(crate) id: String,
    /// Unix ms.
    #[serde(deserialize_with = "super::nul")]
    pub(crate) created_at: i64,
    #[serde(deserialize_with = "super::nul")]
    pub(crate) cwd: String,
    /// "subagent" for a subagent's session.
    #[serde(deserialize_with = "super::nul")]
    pub(crate) origin: String,
    #[serde(deserialize_with = "super::nul")]
    pub(crate) agent_preset: String,
}

/// `event`: one event line.
#[derive(Deserialize, Default)]
#[serde(default)]
pub(crate) struct LogEvent {
    #[serde(deserialize_with = "super::nul")]
    pub(crate) r#type: String,
    #[serde(deserialize_with = "super::nul")]
    pub(crate) seq: u64,
    /// Unix ms.
    #[serde(deserialize_with = "super::nul")]
    pub(crate) time: i64,
    #[serde(rename = "surfaceOp")]
    pub(crate) surface_op: Option<Box<RawValue>>,
    pub(crate) data: Option<Box<RawValue>>,
}

/// `parsed`: a log as read: its header, its events and, when they could
/// not all be read, why.
pub(crate) struct Parsed {
    pub(crate) header: Header,
    pub(crate) events: Vec<LogEvent>,
    pub(crate) problem: String,
}

/// `parse`: reads the log at path. An error means it is not a session's
/// log at all (no header); a log of another format, or with a line that
/// can't be read, has problem set and the events before it.
fn parse(path: &Path) -> Result<Parsed, Error> {
    let lines = records(path)?;
    let header = lines
        .first()
        .and_then(|l| serde_json::from_slice::<Header>(l).ok())
        .filter(|h| h.r#type == "session" && !h.id.is_empty())
        .ok_or_else(|| Error::new(format!("{} has no DSH session header", path.display())))?;
    let mut p = Parsed { header, events: Vec::new(), problem: String::new() };
    if p.header.version != FORMAT_VERSION {
        p.problem = format!("unsupported DSH log format version {}", p.header.version);
        return Ok(p);
    }
    for l in &lines[1..] {
        match serde_json::from_slice::<LogEvent>(l) {
            Ok(e) => p.events.push(e),
            Err(_) => {
                p.problem = "unreadable DSH log line".into();
                break;
            }
        }
    }
    Ok(p)
}

/// `records`: the complete lines of the log at path.
fn records(path: &Path) -> Result<Vec<Vec<u8>>, Error> {
    let mut b = std::fs::read(path).map_err(Error::from)?;
    if path.to_string_lossy().ends_with(".zstd") {
        let frames = zstd_frames(&b).map_err(|e| Error::new(format!("{}: {e}", path.display())))?;
        let mut plain = Vec::new();
        for (start, end) in frames {
            let ok = ruzstd::decoding::StreamingDecoder::new(&b[start..end])
                .map_err(|e| e.to_string())
                .and_then(|mut d| d.read_to_end(&mut plain).map_err(|e| e.to_string()));
            if let Err(e) = ok {
                return Err(Error::new(format!("{}: corrupt zstd frame at byte {start}: {e}", path.display())));
            }
        }
        b = plain;
    }
    let mut lines: Vec<Vec<u8>> = b.split(|&c| c == b'\n').map(<[u8]>::to_vec).collect();
    lines.pop(); // the last is empty, or a line not yet finished
    Ok(lines)
}

const ZSTD_MAGIC: u32 = 0xFD2F_B528;

/// `zstdFrames`: where each complete frame of b starts and ends, found
/// from the frames' and blocks' headers without decompressing them (DSH's
/// scanZstdFrames). A last frame cut short is left out.
fn zstd_frames(b: &[u8]) -> Result<Vec<(usize, usize)>, String> {
    let mut frames = Vec::new();
    let mut off = 0usize;
    while off < b.len() {
        let start = off;
        if b.len() - off < 5 {
            return Ok(frames);
        }
        if u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]) != ZSTD_MAGIC {
            return Err(format!("not a zstd frame at byte {off}"));
        }
        let desc = b[off + 4];
        off += 5;
        if desc & 0x18 != 0 {
            return Err(format!("reserved zstd frame header bit at byte {}", off - 1));
        }
        let single = desc & 0x20 != 0;
        let fcs = desc >> 6;
        let size = if fcs != 0 {
            1usize << fcs
        } else if single {
            1
        } else {
            0
        };
        let dict = match desc & 3 {
            3 => 4,
            d => d as usize,
        };
        if !single {
            off += 1; // the window descriptor
        }
        off += dict + size;
        let mut last = false;
        while !last {
            if b.len().saturating_sub(off) < 3 || off > b.len() {
                return Ok(frames);
            }
            let h = b[off] as usize | (b[off + 1] as usize) << 8 | (b[off + 2] as usize) << 16;
            off += 3;
            last = h & 1 != 0;
            let mut n = h >> 3;
            match (h >> 1) & 3 {
                1 => n = 1, // RLE: one byte repeated
                3 => return Err(format!("reserved zstd block type at byte {}", off - 3)),
                _ => {}
            }
            off += n;
        }
        if desc & 4 != 0 {
            off += 4; // the checksum
        }
        if off > b.len() {
            return Ok(frames);
        }
        frames.push((start, off));
    }
    Ok(frames)
}

/// `encodeSegment`: DSH's name for a session's directory: its id with
/// every UTF-16 unit but [A-Za-z0-9._-] written ~XXXX (and "." and ".." in
/// full), so no id leads out of its project's directory.
fn encode_segment(id: &str) -> String {
    match id {
        "." => return "~002E".into(),
        ".." => return "~002E~002E".into(),
        _ => {}
    }
    let mut s = String::new();
    for u in id.encode_utf16() {
        let keep = u < 0x80 && {
            let c = u as u8;
            c.is_ascii_alphanumeric() || c == b'.' || c == b'_' || c == b'-'
        };
        if keep {
            s.push(u as u8 as char);
        } else {
            s.push_str(&format!("~{u:04X}"));
        }
    }
    s
}

/// `find`: the log of session id.
fn find(home: &str, id: &str) -> Result<(Parsed, PathBuf), Error> {
    let root = Path::new(home).join("sessions");
    let projects = match std::fs::read_dir(&root) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Error::new(NOT_FOUND)),
        Err(e) => return Err(Error::from(e)),
    };
    let mut names: Vec<_> = projects.filter_map(Result::ok).map(|e| e.file_name()).collect();
    names.sort(); // os.ReadDir's order
    for p in names {
        let dir = root.join(p).join(encode_segment(id));
        let Ok(Some(path)) = log_file(&dir) else { continue };
        let log = parse(&path)?;
        if log.header.id != id {
            continue;
        }
        return Ok((log, dir));
    }
    Err(Error::new(NOT_FOUND))
}

/// `Compactions`: the compactions of session id's context that DSH
/// finished at or after since (Unix ms), as its log has them: DSH says
/// nothing of them over ACP (工单 #292).
pub(crate) fn compactions(home: &str, id: &str, since: i64) -> Result<usize, Error> {
    if id.is_empty() {
        return Err(Error::new(NOT_FOUND));
    }
    let (log, _) = find(home, id)?;
    Ok(log.events.iter().filter(|e| e.time >= since && is_compaction(e)).count())
}

/// `compaction`: a compaction DSH finished (not one that failed).
pub(crate) fn is_compaction(e: &LogEvent) -> bool {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct D {
        #[serde(deserialize_with = "super::nul", alias = "Error")]
        error: String,
    }
    if e.r#type != "compaction/end" {
        return false;
    }
    // Go's json.Unmarshal of no data fails: not one.
    e.data.as_ref().is_some_and(|d| serde_json::from_str::<D>(d.get()).is_ok_and(|d| d.error.is_empty()))
}

/// `ArchivedState`: the sessions archived in DSH Desktop's sidebar, and
/// whether DSH Desktop keeps that state here at all.
pub fn archived_state(home: &str) -> Option<HashMap<String, bool>> {
    let path = Path::new(home).join("storages").join("workspace.json");
    std::fs::metadata(&path).ok()?;
    Some(archived_ids(&path))
}

/// `archivedIDs`: DSH Desktop's workspace registry,
/// storages/workspace.json, {"global": {"archivedSessionIds": [...]}}.
fn archived_ids(path: &Path) -> HashMap<String, bool> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct G {
        #[serde(rename = "archivedSessionIds", deserialize_with = "super::nul")]
        ids: Vec<String>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct W {
        #[serde(deserialize_with = "super::nul")]
        global: G,
    }
    let Ok(b) = std::fs::read(path) else { return HashMap::new() };
    let w: W = serde_json::from_slice(&b).unwrap_or_default();
    w.global.ids.into_iter().map(|id| (id, true)).collect()
}

/// `ErrNotFound`: whether err is DSH's "no such session".
pub fn is_not_found(err: &Error) -> bool {
    err.to_string() == NOT_FOUND
}

/// `List`: the sessions in DSH's home, newest activity first, but its
/// subagents' and those skip names (by DSH's id, and the folder it works
/// in).
/// `List`'s skip: by DSH's id and the folder a session works in.
pub type Skip<'a> = &'a dyn Fn(&str, &str) -> bool;

pub fn list(home: &str, skip: Option<Skip<'_>>) -> Result<Vec<DSHSession>, Error> {
    let root = Path::new(home).join("sessions");
    let projects = match std::fs::read_dir(&root) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Error::from(e)),
    };
    let archived = archived_ids(&Path::new(home).join("storages").join("workspace.json"));
    let held = super::dshlock::lock_probe();
    let mut out = Vec::new();
    for p in sorted(projects) {
        if !p.1 {
            continue;
        }
        let Ok(dirs) = std::fs::read_dir(root.join(&p.0)) else { continue };
        for d in sorted(dirs) {
            let dir = root.join(&p.0).join(&d.0);
            let Some(sum) = summarize(&dir) else { continue };
            if sum.header.origin == "subagent" || skip.is_some_and(|f| f(&sum.header.id, &sum.header.cwd)) {
                continue;
            }
            out.push(describe(home, &dir, &sum, &archived, &held));
        }
    }
    out.sort_by(|a, b| {
        let at = |s: &DSHSession| s.last_activity_at.as_option().map(|t| (t.seconds, t.nanos)).unwrap_or_default();
        at(b).cmp(&at(a)).then_with(|| a.session_id.cmp(&b.session_id))
    });
    Ok(out)
}

/// A directory's entries as os.ReadDir gives them: by name, with whether
/// each is a directory.
fn sorted(rd: std::fs::ReadDir) -> Vec<(std::ffi::OsString, bool)> {
    let mut v: Vec<_> =
        rd.filter_map(Result::ok).map(|e| (e.file_name(), e.file_type().is_ok_and(|t| t.is_dir()))).collect();
    v.sort();
    v
}

/// `Sender`: who sent the message Aide sent under rpcID: an agent's
/// client id and name, as the machine recorded them; "" for the owner.
pub type Sender<'a> = &'a dyn Fn(&str) -> (String, String);

/// `Read`: one session, what List tells of it, and its conversation as
/// session events (seq: DSH's own, plus one). Messages sent from Aide are
/// the owner's.
pub fn read(home: &str, id: &str) -> Result<(DSHSession, Option<Vec<SessionEvent>>), Error> {
    read_as(home, id, None)
}

/// `ReadAs`: Read, with who naming the agents that sent messages from
/// Aide.
pub fn read_as(home: &str, id: &str, who: Option<Sender>) -> Result<(DSHSession, Option<Vec<SessionEvent>>), Error> {
    if id.is_empty() {
        return Err(Error::new(NOT_FOUND));
    }
    let (log, dir) = find(home, id)?;
    let archived = archived_ids(&Path::new(home).join("storages").join("workspace.json"));
    let s = describe(home, &dir, &summary(&log), &archived, &super::dshlock::lock_probe());
    if !log.problem.is_empty() {
        return Ok((s, None));
    }
    Ok((s, Some(super::dshtranscript::transcript(&log, who))))
}

/// `Held`: whether a DSH process holds session id's write lock, and
/// whether that can be told here.
pub fn held(home: &str, id: &str) -> Result<(bool, bool), Error> {
    let dir = session_dir(home, id)?;
    Ok(super::dshlock::lock_probe()(&dir))
}

/// `sessionDir`: the folder of the session id in the home.
pub fn session_dir(home: &str, id: &str) -> Result<PathBuf, Error> {
    if id.is_empty() || id.contains(['/', '\\']) {
        return Err(Error::new(NOT_FOUND));
    }
    let root = Path::new(home).join("sessions");
    let projects = match std::fs::read_dir(&root) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Error::new(NOT_FOUND)),
        Err(e) => return Err(Error::from(e)),
    };
    for p in sorted(projects) {
        let dir = root.join(&p.0).join(encode_segment(id));
        if let Ok(Some(_)) = log_file(&dir) {
            return Ok(dir);
        }
    }
    Err(Error::new(NOT_FOUND))
}

/// `summary`: what a list shows of a log.
#[derive(Clone, Default)]
pub(crate) struct Summary {
    header: HeaderSum,
    /// The last session/title.
    title: String,
    /// The first line of the first prompt.
    prompt: String,
    /// The last event's time, Unix ms.
    last: i64,
    /// A turn has started and not ended.
    open: bool,
    problem: String,
}

/// The header's part a summary keeps.
#[derive(Clone, Default)]
struct HeaderSum {
    id: String,
    created_at: i64,
    cwd: String,
    origin: String,
    agent_preset: String,
}

fn summary(p: &Parsed) -> Summary {
    let h = &p.header;
    let mut s = Summary {
        header: HeaderSum {
            id: h.id.clone(),
            created_at: h.created_at,
            cwd: h.cwd.clone(),
            origin: h.origin.clone(),
            agent_preset: h.agent_preset.clone(),
        },
        last: h.created_at,
        problem: p.problem.clone(),
        ..Default::default()
    };
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct T {
        #[serde(deserialize_with = "super::nul", alias = "Title")]
        title: String,
    }
    for e in &p.events {
        s.last = s.last.max(e.time);
        match e.r#type.as_str() {
            "turn/start" => s.open = true,
            "turn/end" => s.open = false,
            "session/title" => {
                if let Some(t) = e.data.as_ref().and_then(|d| serde_json::from_str::<T>(d.get()).ok())
                    && !t.title.is_empty()
                {
                    s.title = t.title;
                }
            }
            "user/message" if s.prompt.is_empty() => {
                if let Some((text, _)) = super::dshtranscript::user_text(e) {
                    s.prompt = text.trim().split('\n').next().unwrap_or_default().to_string();
                }
            }
            _ => {}
        }
    }
    s
}

/// `summaries`: what List read of each log, until the log changes: DSH
/// only appends to it, so its size tells.
type Summaries = HashMap<PathBuf, (u64, Option<std::time::SystemTime>, Summary)>;
static SUMMARIES: std::sync::LazyLock<std::sync::Mutex<Summaries>> = std::sync::LazyLock::new(Default::default);

/// `summarize`: the summary of the session in dir; None when dir holds no
/// session DSH could read either.
fn summarize(dir: &Path) -> Option<Summary> {
    let path = log_file(dir).ok()??;
    let fi = std::fs::metadata(&path).ok()?;
    let (size, modified) = (fi.len(), fi.modified().ok());
    if let Some((sz, m, sum)) = SUMMARIES.lock().unwrap().get(&path)
        && *sz == size
        && *m == modified
    {
        return Some(sum.clone());
    }
    let log = parse(&path).ok()?;
    let sum = summary(&log);
    SUMMARIES.lock().unwrap().insert(path, (size, modified, sum.clone()));
    Some(sum)
}

fn ts_ms(ms: i64) -> Timestamp {
    Timestamp { seconds: ms.div_euclid(1000), nanos: (ms.rem_euclid(1000) * 1_000_000) as i32, ..Default::default() }
}

/// `describe`: the session in dir as the machine API tells it.
fn describe(
    home: &str,
    dir: &Path,
    s: &Summary,
    archived: &HashMap<String, bool>,
    held: &dyn Fn(&Path) -> (bool, bool),
) -> DSHSession {
    let mut out = DSHSession {
        session_id: s.header.id.clone(),
        title: s.title.clone(),
        cwd: s.header.cwd.clone(),
        created_at: MessageField::some(ts_ms(s.header.created_at)),
        last_activity_at: MessageField::some(ts_ms(s.last)),
        turn_open: s.open,
        archived: archived.get(&s.header.id).copied().unwrap_or(false),
        agent_preset: s.header.agent_preset.clone(),
        error: s.problem.clone(),
        ..Default::default()
    };
    if out.title.is_empty() {
        out.title = cached_title(home, &s.header.id);
    }
    if out.title.is_empty() {
        out.title = s.prompt.clone();
    }
    let (h, known) = held(dir);
    out.state = match (known, h, s.open) {
        (false, _, _) => DSHSessionState::DSH_SESSION_STATE_UNSPECIFIED,
        (true, false, _) => DSHSessionState::DSH_SESSION_STATE_ENDED,
        (true, true, true) => DSHSessionState::DSH_SESSION_STATE_RUNNING,
        (true, true, false) => DSHSessionState::DSH_SESSION_STATE_IDLE,
    }
    .into();
    out
}

/// `cachedTitle`: the title DSH's projection cache holds for a session, for
/// one whose log can't be read: storages/session_projcache/sessions/<id>.json,
/// {"version": n, "record": {"rows": {"title": {"val": "..."}}}}.
fn cached_title(home: &str, id: &str) -> String {
    if id.is_empty() || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-') {
        return String::new();
    }
    let path = Path::new(home).join("storages").join("session_projcache").join("sessions").join(format!("{id}.json"));
    let Ok(b) = std::fs::read(path) else { return String::new() };
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap_or_default();
    v.pointer("/record/rows/title/val").and_then(|t| t.as_str()).unwrap_or_default().to_string()
}

/// `lockPath`: where a session in dir has its write lock: a file DSH
/// flock(2)s on POSIX, and names its semaphore after on Windows (dshlock.rs).
#[cfg(any(target_os = "linux", windows))]
pub(crate) fn lock_path(dir: &Path) -> PathBuf {
    dir.join("session.lock")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zstd(b: &[u8]) -> Vec<u8> {
        ruzstd::encoding::compress_to_vec(b, ruzstd::encoding::CompressionLevel::Fastest)
    }

    #[test]
    fn encode_segment_as_dsh() {
        for (id, want) in [
            ("0f3b-AZ_z.9", "0f3b-AZ_z.9"),
            ("a/b", "a~002Fb"),
            ("~", "~007E"),
            (".", "~002E"),
            ("..", "~002E~002E"),
            ("é😀", "~00E9~D83D~DE00"),
            ("...", "..."),
        ] {
            assert_eq!(encode_segment(id), want, "{id:?}");
        }
    }

    #[test]
    fn home_as_dsh_finds_it() {
        let h = super::super::home_dir();
        for (env, want) in [
            ("", format!("{h}/.dsh")),
            ("DSH_HOME=  ", format!("{h}/.dsh")),
            ("DSH_HOME=~", h.clone()),
            ("DSH_HOME=~/dsh", format!("{h}/dsh")),
            (&format!("DSH_HOME={h}"), h.clone()),
        ] {
            let got = home(&["PATH=x".into(), env.into()]).unwrap();
            assert_eq!(Path::new(&got), Path::new(&want), "{env:?}");
        }
    }

    #[test]
    fn zstd_frames_found() {
        let (a, b) = (zstd(b"one\n"), zstd(format!("{}\n", "two".repeat(1000)).as_bytes()));
        let all = [a.clone(), b].concat();
        for cut in a.len()..=all.len() {
            let want = if cut == all.len() { 2 } else { 1 };
            let frames = zstd_frames(&all[..cut]).unwrap_or_else(|e| panic!("cut at {cut}: {e}"));
            assert_eq!(frames.len(), want, "cut at {cut}");
        }
        assert!(zstd_frames(b"not zstd at all").is_err());
    }

    /// TestArchivedState (工单 #67): the sessions archived in DSH Desktop's
    /// sidebar are read from its workspace file's global.archivedSessionIds;
    /// with no file (DSH Desktop never ran) there is no state.
    #[test]
    fn archived_state_read() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().to_str().unwrap();
        assert!(archived_state(home).is_none(), "a state made up where DSH Desktop never ran");
        let path = d.path().join("storages").join("workspace.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"global":{"archivedSessionIds":["old","s1"],"theme":"dark"},"workspaces":[{"id":"w"}]}"#,
        )
        .unwrap();
        let ids = archived_state(home).unwrap();
        assert!(ids["s1"] && ids["old"] && !ids.contains_key("s2"), "{ids:?}");
        std::fs::write(&path, r#"{"global":{}}"#).unwrap();
        assert!(archived_state(home).unwrap().is_empty());
    }

    /// Compactions: those finished (not failed) since a time, in the newest
    /// log of the session's directory, frames cut short at its end left out.
    #[test]
    fn compactions_in_its_log() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().to_str().unwrap();
        assert_eq!(compactions(home, "s/1", 0).unwrap_err().to_string(), NOT_FOUND);
        let dir = d.path().join("sessions").join("--work--").join(encode_segment("s/1"));
        std::fs::create_dir_all(&dir).unwrap();
        let line = |v: serde_json::Value| format!("{v}\n");
        let mut b = zstd(line(serde_json::json!({"type": "session", "version": 4, "id": "s/1"})).as_bytes());
        b.extend(zstd(
            [
                line(
                    serde_json::json!({"type": "compaction/end", "seq": 1, "time": 10, "data": {"compactionId": "1"}}),
                ),
                line(serde_json::json!({"type": "compaction/end", "seq": 2, "time": 20, "data": {"error": "failed"}})),
                line(serde_json::json!({"type": "compaction/end", "seq": 3, "time": 30, "data": {}})),
            ]
            .concat()
            .as_bytes(),
        ));
        let torn = zstd(line(serde_json::json!({"type": "compaction/end", "seq": 4, "time": 40})).as_bytes());
        b.extend(&torn[..torn.len() - 2]);
        std::fs::write(dir.join("session.v4.jsonl.zstd"), &b).unwrap();
        // An older format beside it is not read.
        std::fs::write(dir.join("session.jsonl"), "{\"type\":\"session\",\"version\":0,\"id\":\"s/1\"}\n").unwrap();
        assert_eq!(compactions(home, "s/1", 0).unwrap(), 2);
        assert_eq!(compactions(home, "s/1", 15).unwrap(), 1);
        assert!(compactions(home, "", 0).is_err());
        assert_eq!(compactions(home, "other", 0).unwrap_err().to_string(), NOT_FOUND);
    }

    // ---- List and Read ----

    /// t0: when the fixtures' sessions start.
    const T0: i64 = 1_793_523_600_000; // 2026-11-01T09:00:00Z

    /// `writeSession`: a session's log in home as DSH 0.2.2 writes it: the
    /// header in a zstd frame of its own, then a frame per batch of events
    /// (a raw .jsonl without zstd). Its directory.
    fn write_session(
        home: &Path,
        hdr: serde_json::Value,
        compressed: bool,
        batches: &[Vec<serde_json::Value>],
    ) -> PathBuf {
        let mut h = serde_json::json!({"type": "session", "version": 4, "createdAt": T0, "isSeeded": false, "delegationDepth": 0});
        for (k, v) in hdr.as_object().unwrap() {
            h[k] = v.clone();
        }
        let project = h["cwd"].as_str().map(project_key).unwrap_or_else(|| "_no-cwd".into());
        let dir = home.join("sessions").join(project).join(encode_segment(h["id"].as_str().unwrap()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut out = Vec::new();
        let mut add = |lines: &[serde_json::Value]| {
            let mut b = Vec::new();
            for l in lines {
                b.extend(serde_json::to_vec(l).unwrap());
                b.push(b'\n');
            }
            out.extend(if compressed { zstd(&b) } else { b });
        };
        add(std::slice::from_ref(&h));
        for batch in batches {
            add(batch);
        }
        let name = format!("session.v{}.jsonl{}", h["version"], if compressed { ".zstd" } else { "" });
        std::fs::write(dir.join(name), out).unwrap();
        dir
    }

    /// `projectKey`: DSH's name for a project's directory (only as the
    /// fixtures need it).
    fn project_key(cwd: &str) -> String {
        let re = regex::Regex::new(r"[/\\:]+").unwrap();
        format!("--{}--", re.replace_all(cwd, "-").trim_start_matches('-'))
    }

    /// `events`: evs numbered from seq, a second apart.
    fn events(seq: i64, evs: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
        evs.into_iter()
            .enumerate()
            .map(|(i, mut e)| {
                let n = seq + i as i64;
                e["seq"] = n.into();
                e["time"] = (T0 + n * 1000).into();
                e
            })
            .collect()
    }

    fn ev(typ: &str, data: serde_json::Value) -> serde_json::Value {
        serde_json::json!({"type": typ, "data": data})
    }

    fn appended(mut e: serde_json::Value) -> serde_json::Value {
        e["surfaceOp"] = "append".into();
        e
    }

    fn text(t: &str) -> serde_json::Value {
        serde_json::json!([{"type": "text", "text": t}])
    }

    fn user_msg(t: &str) -> serde_json::Value {
        appended(ev(
            "user/message",
            serde_json::json!({"id": "m", "role": "user", "content": text(t), "source": {"kind": "user"}}),
        ))
    }

    /// `conversation`: one turn: a prompt, a tool call and its result, a reply.
    fn conversation(seq: i64, turn: u32, prompt: &str, reply: &str) -> Vec<serde_json::Value> {
        use serde_json::json;
        events(
            seq,
            vec![
                ev("turn/start", json!({"turn": turn})),
                user_msg(prompt),
                ev("step/start", json!({"turn": turn, "step": 0})),
                appended(ev(
                    "assistant/message",
                    json!({"turn": turn, "step": 0, "message": {"id": "a", "role": "assistant",
                        "content": [{"type": "reasoning", "text": "thinking"}, {"type": "tool-call", "id": "c1", "name": "bash", "arguments": "{}"}],
                        "source": {"kind": "model", "provider": "deepseek", "model": "m"}}, "stream": []}),
                )),
                ev(
                    "tool/call",
                    json!({"turn": turn, "step": 0, "callId": format!("c{turn}"), "name": "bash", "arguments": r#"{"command":"ls"}"#}),
                ),
                appended(ev(
                    "tool/result",
                    json!({"turn": turn, "step": 0, "message": {"id": "r", "role": "tool", "content": text("README.md"),
                        "source": {"kind": "tool", "callId": "c1"}, "toolCallId": format!("c{turn}")}}),
                )),
                appended(ev(
                    "assistant/message",
                    json!({"turn": turn, "step": 1, "message": {"id": "a2", "role": "assistant", "content": text(reply),
                        "source": {"kind": "model", "provider": "deepseek", "model": "m"}}, "stream": []}),
                )),
                ev("turn/end", json!({"turn": turn, "reason": {"kind": "completed"}})),
            ],
        )
    }

    /// `snapshot`: every file under dir, with its size, time and content.
    fn snapshot(dir: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(p) = stack.pop() {
            let m = std::fs::symlink_metadata(&p).unwrap();
            if m.is_dir() {
                for e in std::fs::read_dir(&p).unwrap() {
                    stack.push(e.unwrap().path());
                }
            }
            let b = std::fs::read(&p).unwrap_or_default();
            out.push(format!("{} {} {} {:?} {:x?}", p.display(), m.is_dir(), m.len(), m.modified().ok(), b));
        }
        out.sort();
        out
    }

    fn ms(t: Option<&Timestamp>) -> i64 {
        t.map_or(0, |t| t.seconds * 1000 + i64::from(t.nanos) / 1_000_000)
    }

    fn kind_name(f: &aide_proto::aide::session::v1::Failure) -> &'static str {
        use buffa::Enumeration;
        f.kind.as_known().map_or("", |k| k.proto_name())
    }

    fn describe_event(e: &SessionEvent) -> String {
        use aide_proto::aide::session::v1::session_event::Kind;
        match e.kind.as_ref() {
            Some(Kind::TurnStarted(k)) => format!("turn {}", k.turn),
            Some(Kind::UserMessage(k)) => format!("user {}", k.text),
            Some(Kind::AgentMessage(k)) => format!("agent {}", k.text),
            Some(Kind::ToolCall(k)) => format!("tool {} {} {}", k.call_id, k.name, k.summary),
            Some(Kind::ToolResult(k)) => format!("result {} {} {}", k.call_id, k.summary, k.is_error),
            Some(Kind::TurnCompleted(k)) => {
                format!("end {} {} {}", k.turn, k.is_error, k.failure.as_option().map_or("", kind_name))
            }
            Some(Kind::Status(k)) => format!("status {}", k.reason),
            _ => "other".into(),
        }
    }

    /// TestListAndRead.
    #[test]
    fn list_and_read() {
        use serde_json::json;
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        // The owner's session in DSH Desktop: two turns, a title, a
        // compaction, an event of a plugin DSH may skip, an older format's
        // log beside it, and a last frame cut short.
        let mut second = conversation(10, 2, "Compact", "Done.");
        second.extend(events(
            18,
            vec![
                ev("compaction/start", json!({"compactionId": "k", "turn": 2})),
                ev("compaction/summary", json!({"compactionId": "k", "summary": "s"})),
                {
                    let mut e = ev("user/message", json!({"id": "c", "role": "user", "content": text("summary for the model"), "source": {"kind": "user"}}));
                    e["surfaceOp"] = json!({"op": "replace", "startSeq": 1, "endSeq": 16});
                    e
                },
                ev("compaction/end", json!({"compactionId": "k", "turn": 2})),
            ],
        ));
        let mut title = ev("plugin:x/y", json!({"a": 1}));
        title["ignorable"] = true.into();
        let owner = write_session(
            home,
            json!({"id": "0f3b-owner", "cwd": "/home/alex/app", "agentPreset": "coder"}),
            true,
            &[
                conversation(0, 1, "List the files\nplease", "There is a README."),
                events(
                    8,
                    vec![
                        ev(
                            "session/title",
                            json!({"title": "List files", "messageSeqs": [1], "source": {"kind": "fallback"}}),
                        ),
                        title,
                    ],
                ),
                second,
            ],
        );
        std::fs::write(owner.join("session.v3.jsonl.zstd"), "an older format").unwrap();
        let torn = zstd(b"{\"type\":\"turn/start\",\"seq\":22,\"time\":1,\"data\":{\"turn\":3}}\n");
        let mut f = std::fs::OpenOptions::new().append(true).open(owner.join("session.v4.jsonl.zstd")).unwrap();
        std::io::Write::write_all(&mut f, &torn[..torn.len() - 3]).unwrap();
        drop(f);

        // A subagent's session, and one Aide started: not listed.
        write_session(
            home,
            json!({"id": "sub", "cwd": "/home/alex/app", "origin": "subagent", "parentSession": "0f3b-owner"}),
            true,
            &[conversation(0, 1, "x", "y")],
        );
        write_session(home, json!({"id": "aide-ref", "cwd": "/home/alex/app"}), true, &[conversation(0, 1, "x", "y")]);
        // Archived, its title only in DSH's projection cache, a turn left open.
        write_session(
            home,
            json!({"id": "archived_1"}),
            true,
            &[events(0, vec![ev("turn/start", json!({"turn": 1})), user_msg("Old work")])],
        );
        let cache = home.join("storages").join("session_projcache").join("sessions");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("archived_1.json"), r#"{"version": 3, "record": {"identity": {"createdAt": 1}, "rows": {"title": {"ver": 1, "seq": 1, "val": "Cached title"}}}}"#).unwrap();
        std::fs::write(
            home.join("storages").join("workspace.json"),
            r#"{"unit": {"name": "workspace", "version": 2}, "global": {"initialized": true, "workspaceIds": [], "archivedSessionIds": ["archived_1"]}, "tables": {}}"#,
        )
        .unwrap();
        // A log of a newer format: listed, but not read. One with an event
        // of a kind not known here: read, past it too.
        write_session(home, json!({"id": "newer", "version": 5, "cwd": "/srv/x"}), true, &[]);
        write_session(
            home,
            json!({"id": "unknown/event"}),
            true,
            &[events(
                0,
                vec![
                    user_msg("Before"),
                    ev("team/new-thing", json!({})),
                    ev("session/title", json!({"title": "After"})),
                ],
            )],
        );
        // An uncompressed log, its last line not finished, titled by its prompt.
        let raw = write_session(
            home,
            json!({"id": "raw", "cwd": r"C:\Users\alex\site"}),
            false,
            &[conversation(0, 1, "Fix the site", "Fixed.")],
        );
        let mut f = std::fs::OpenOptions::new().append(true).open(raw.join("session.v4.jsonl")).unwrap();
        std::io::Write::write_all(&mut f, br#"{"type":"turn/start","seq":8,"ti"#).unwrap();
        drop(f);

        let h = home.to_str().unwrap();
        let list = list(h, Some(&|id: &str, _: &str| id == "aide-ref")).unwrap();
        let got: Vec<String> = list
            .iter()
            .map(|s| {
                format!(
                    "{} {:?} {} {} {} archived={} {:?} {:?}",
                    s.session_id,
                    s.title,
                    s.cwd,
                    ms(s.last_activity_at.as_option()) - T0,
                    s.turn_open,
                    s.archived,
                    s.agent_preset,
                    s.error
                )
            })
            .collect();
        let want = [
            r#"0f3b-owner "List files" /home/alex/app 21000 false archived=false "coder" """#,
            r#"raw "Fix the site" C:\Users\alex\site 7000 false archived=false "" """#,
            r#"unknown/event "After"  2000 false archived=false "" """#,
            r#"archived_1 "Cached title"  1000 true archived=true "" """#,
            r#"newer "" /srv/x 0 false archived=false "" "unsupported DSH log format version 5""#,
        ];
        assert_eq!(got, want);
        if cfg!(target_os = "linux") {
            for s in &list {
                assert_eq!(
                    s.state.as_known(),
                    Some(DSHSessionState::DSH_SESSION_STATE_ENDED),
                    "{}: while no process has it open",
                    s.session_id
                );
            }
        }

        let (s, evs) = read(h, "0f3b-owner").unwrap();
        assert_eq!(s.title, "List files");
        let evs = evs.unwrap();
        let conv: Vec<String> = evs.iter().map(|e| format!("{} {}", e.seq, describe_event(e))).collect();
        let want_conv = [
            "1 turn 1",
            "2 user List the files\nplease",
            "5 tool c1 bash {\"command\":\"ls\"}",
            "6 result c1 README.md false",
            "7 agent There is a README.",
            "8 end 1 false ",
            "11 turn 2",
            "12 user Compact",
            "15 tool c2 bash {\"command\":\"ls\"}",
            "16 result c2 README.md false",
            "17 agent Done.",
            "18 end 2 false ",
            "22 status compacted",
        ];
        assert_eq!(conv, want_conv);
        assert_eq!(ms(evs[0].ts.as_option()), T0, "first event");
        let (s, evs) = read(h, "newer").unwrap();
        assert!(evs.is_none() && !s.error.is_empty(), "a newer format: {s:?}");
        assert_eq!(read(h, "raw").unwrap().1.unwrap().len(), 6, "raw");

        let before = snapshot(home);
        for id in ["nope", "", "../sessions", "."] {
            assert!(is_not_found(&read(h, id).unwrap_err()), "{id:?}");
        }
        assert_eq!(snapshot(home), before, "DSH's home changed");
    }

    /// TestListSeesAppends: a log read again once DSH appended to it says
    /// what it says now, not what List kept of it.
    #[test]
    fn list_sees_appends() {
        use serde_json::json;
        let d = tempfile::tempdir().unwrap();
        let h = d.path().to_str().unwrap();
        let dir = write_session(
            d.path(),
            json!({"id": "s"}),
            true,
            &[events(0, vec![ev("turn/start", json!({"turn": 1})), user_msg("Go")])],
        );
        let l = list(h, None).unwrap();
        assert!(l.len() == 1 && l[0].turn_open, "{l:?}");
        let e = &events(
            2,
            vec![ev("turn/end", json!({"turn": 1, "reason": {"kind": "aborted", "reason": {"kind": "user"}}}))],
        )[0];
        let mut f = std::fs::OpenOptions::new().append(true).open(dir.join("session.v4.jsonl.zstd")).unwrap();
        std::io::Write::write_all(&mut f, &zstd(format!("{e}\n").as_bytes())).unwrap();
        drop(f);
        let l = list(h, None).unwrap();
        assert!(
            l.len() == 1 && !l[0].turn_open && ms(l[0].last_activity_at.as_option()) == T0 + 2000,
            "after DSH appended: {l:?}"
        );
        let evs = read(h, "s").unwrap().1.unwrap();
        assert_eq!(describe_event(evs.last().unwrap()), "end 1 true FAILURE_KIND_INTERRUPTED");
    }

    /// TestTurnErrorClassified (工单 #105).
    #[test]
    fn turn_error_classified() {
        for (msg, want) in [
            (
                "llm-deepseek: no API key for provider route \"deepseek-official\"",
                "FAILURE_KIND_MISSING_CREDENTIALS DeepSeek",
            ),
            ("tool registry corrupted", "FAILURE_KIND_UNKNOWN "),
        ] {
            let t = super::super::dshtranscript::turn_end(1, "error", msg);
            let f = t.failure.as_option().unwrap();
            assert_eq!(format!("{} {}", kind_name(f), f.provider), want, "{msg:?}");
            assert_eq!(f.message, msg);
        }
    }

    /// TestLockProbeLinux: a session no process has open ended; one a DSH
    /// holds the lock of is running or idle by its last turn; the probe
    /// leaves the lock as it is.
    #[cfg(target_os = "linux")]
    #[test]
    fn lock_probe_linux() {
        use std::os::fd::AsRawFd;
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        let idle = write_session(home, serde_json::json!({"id": "idle"}), true, &[conversation(0, 1, "a", "b")]);
        let running = write_session(
            home,
            serde_json::json!({"id": "running"}),
            true,
            &[events(0, vec![ev("turn/start", serde_json::json!({"turn": 1})), user_msg("Go")])],
        );
        write_session(home, serde_json::json!({"id": "closed"}), true, &[conversation(0, 1, "a", "b")]);
        std::fs::write(home.join("sessions").join("_no-cwd").join("closed").join("session.lock"), "").unwrap();
        let mut held = Vec::new();
        for dir in [&idle, &running] {
            let f = std::fs::File::create(dir.join("session.lock")).unwrap();
            assert_eq!(unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
            held.push(f);
        }
        for s in list(home.to_str().unwrap(), None).unwrap() {
            let want = match s.session_id.as_str() {
                "idle" => DSHSessionState::DSH_SESSION_STATE_IDLE,
                "running" => DSHSessionState::DSH_SESSION_STATE_RUNNING,
                _ => DSHSessionState::DSH_SESSION_STATE_ENDED,
            };
            assert_eq!(s.state.as_known(), Some(want), "{}", s.session_id);
        }
        let g = std::fs::File::open(idle.join("session.lock")).unwrap();
        assert_ne!(unsafe { libc::flock(g.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0, "the lock was let go");
    }

    /// The person's messages of a session: what each says, and from whom.
    fn said(evs: &[SessionEvent]) -> Vec<(&str, &str)> {
        user_messages(evs).iter().map(|m| (m.text.as_str(), m.from.as_str())).collect()
    }

    fn user_messages(evs: &[SessionEvent]) -> Vec<&aide_proto::aide::session::v1::UserMessage> {
        use aide_proto::aide::session::v1::session_event::Kind;
        evs.iter()
            .filter_map(|e| match e.kind.as_ref() {
                Some(Kind::UserMessage(m)) => Some(&**m),
                _ => None,
            })
            .collect()
    }

    /// A message sent through the RPC id rpc ("" for one typed in DSH).
    fn sent(rpc: &str, content: serde_json::Value) -> serde_json::Value {
        let mut source = serde_json::json!({"kind": "user"});
        if !rpc.is_empty() {
            source["rpcId"] = rpc.into();
        }
        appended(ev(
            "user/message",
            serde_json::json!({"id": format!("m{rpc}"), "role": "user", "content": content, "source": source}),
        ))
    }

    /// A message Aide sent (its RPC id starts "aide-") is the owner's; one
    /// typed in DSH itself, or another tool's, names no one.
    #[test]
    fn messages_from_aide_are_the_owners() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().to_str().unwrap();
        let msgs = vec![
            user_msg("typed in DSH"),
            sent("aide-01abc", text("from Aide")),
            sent("web-7", text("from the web page")),
        ];
        write_session(d.path(), serde_json::json!({"id": "s"}), true, &[events(0, msgs)]);
        let evs = read(home, "s").unwrap().1.unwrap();
        assert_eq!(said(&evs), [("typed in DSH", ""), ("from Aide", "owner"), ("from the web page", "")]);
        assert!(is_not_found(&held(home, "nope").unwrap_err()));
        assert!(!held(home, "s").unwrap().0, "held, and nothing has it open");
    }

    /// The files Aide sent with a message (工单 #315) come back as its
    /// attachments, its pictures among them and not a second time as
    /// "[image]"; words that only look like the list stay words, and a
    /// picture added in DSH is still named.
    #[test]
    fn messages_with_files() {
        let d = tempfile::tempdir().unwrap();
        let list = "看图\n\n[Aide] Attached files, saved on this machine outside the worktree:\n\
                    - /d/a (1).png (image/png, 12.0 KiB, shown as an image)\n- C:\\d\\n.txt (text/plain, 3 bytes)";
        let quote = "你说的「[Aide] Attached files, saved on this machine outside the worktree:\n- 」是什么";
        let block = |t: &str| serde_json::json!({"type": "text", "text": t});
        let img = serde_json::json!({"type": "image", "mediaType": "image/png", "data": "AAAA"});
        let msgs = vec![
            sent("aide-1", serde_json::json!([block(list), img])),
            sent("aide-2", serde_json::json!([block(quote)])),
            sent("web-1", serde_json::json!([block("in DSH"), img])),
        ];
        write_session(d.path(), serde_json::json!({"id": "s"}), true, &[events(0, msgs)]);
        let evs = read(d.path().to_str().unwrap(), "s").unwrap().1.unwrap();
        let texts: Vec<&str> = said(&evs).iter().map(|(t, _)| *t).collect();
        assert_eq!(texts, [list, quote, "in DSH\n[image]"]);
        let files: Vec<Vec<_>> = user_messages(&evs)
            .iter()
            .map(|m| m.attachments.iter().map(|a| (a.name.as_str(), a.path.as_str(), a.size, a.image)).collect())
            .collect();
        let sent = vec![("a (1).png", "/d/a (1).png", 12 << 10, true), ("n.txt", "C:\\d\\n.txt", 3, false)];
        assert_eq!(files, [sent, vec![], vec![]]);
    }

    /// An agent's message reads as it was written, without the preface the
    /// model gets; one typed in DSH that looks alike is kept whole.
    #[test]
    fn an_agents_message_without_its_preface() {
        let d = tempfile::tempdir().unwrap();
        let prefaced = "[Aide] A message (msg_01abc) from the agent Muse (c_muse), through the owner's Aide. \
                        To answer, call aide_message_send.\n\nhow far?";
        let typed = "[Aide] A message typed in DSH\n\nkept";
        let msgs = vec![sent("aide-01abc", text(prefaced)), sent("", text(typed))];
        write_session(d.path(), serde_json::json!({"id": "s"}), true, &[events(0, msgs)]);
        let who: Sender = &|_| ("c_muse".into(), "Muse".into());
        let evs = read_as(d.path().to_str().unwrap(), "s", Some(who)).unwrap().1.unwrap();
        assert_eq!(said(&evs), [("how far?", "c_muse"), (typed, "")]);
    }

    /// Each session listed: its id, title, folder and what is wrong with it.
    fn listed(home: &Path) -> Vec<(String, String, String, String)> {
        let all = list(home.to_str().unwrap(), None).unwrap();
        all.into_iter().map(|s| (s.session_id, s.title, s.cwd, s.error)).collect()
    }

    fn of(id: &str, title: &str, cwd: &str) -> (String, String, String, String) {
        (id.into(), title.into(), cwd.into(), String::new())
    }

    /// DSH_HOME far from the user's home, its path with spaces and letters
    /// beyond ASCII; logs not compressed; a project's folder with ~HEX
    /// escapes in its name; a workspace registry that lists no session; one
    /// with no title (shown by its first prompt's first line); a session's
    /// folder with no log yet, and an empty project.
    #[test]
    fn a_home_of_ones_own() {
        use serde_json::json;
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("Data Drive").join("工具").join("dsh home");
        assert_eq!(Path::new(&home(&[format!("DSH_HOME={}", root.display())]).unwrap()), root);
        let cwd = d.path().join("项目 一").to_str().unwrap().to_string();
        let (a, b) = ("7d1c0b6e-0a4f-4c43-9f0e-2b8f6f1d2a11", "c0ffee00-1111-2222-3333-444455556666");
        let title = ev("session/title", json!({"title": "看看仓库", "source": "auto", "messageSeqs": [1]}));
        let talk = conversation(0, 1, "列出文件", "有 README");
        let titled = write_session(&root, json!({"id": a, "cwd": cwd}), false, &[talk, events(9, vec![title])]);
        let later = conversation(100, 1, "第二个问题\n后面的行", "好");
        let untitled = write_session(&root, json!({"id": b, "cwd": cwd}), false, &[later]);
        let escaped = root.join("sessions").join("--X-~9879~76EE-~4E00--");
        std::fs::create_dir_all(escaped.join("a0a0a0a0-no-log-yet")).unwrap();
        for s in [&titled, &untitled] {
            std::fs::rename(s, escaped.join(s.file_name().unwrap())).unwrap();
        }
        std::fs::remove_dir(titled.parent().unwrap()).unwrap();
        std::fs::create_dir_all(root.join("sessions").join("--E-empty--")).unwrap();
        std::fs::create_dir_all(root.join("storages")).unwrap();
        let registry = json!({"unit": {"name": "workspace", "version": 2}, "global": {"archivedSessionIds": []},
            "tables": {"workspaces": {"w": {"path": "X:\\x", "sessionIds": []}}}});
        std::fs::write(root.join("storages").join("workspace.json"), registry.to_string()).unwrap();

        assert_eq!(listed(&root), [of(b, "第二个问题", &cwd), of(a, "看看仓库", &cwd)]);
        let (s, evs) = read(root.to_str().unwrap(), a).unwrap();
        assert!(s.title == "看看仓库" && !evs.unwrap().is_empty(), "{s:?}");
    }

    /// DSH 0.4.0: a session names the environment it follows, with an event
    /// of some later release; its workspace registry (version 3) keeps the
    /// folders apart from the workspaces.
    #[test]
    fn a_home_of_dsh_040() {
        use serde_json::json;
        let d = tempfile::tempdir().unwrap();
        let cwd = d.path().join("proj").to_str().unwrap().to_string();
        let first = vec![ev("environment/change", json!({"id": "0b5f"})), ev("some-later/release", json!({}))];
        let talk = conversation(2, 1, "列出文件", "有 README");
        write_session(d.path(), json!({"id": "session-040", "cwd": cwd}), true, &[events(0, first), talk]);
        std::fs::create_dir_all(d.path().join("storages")).unwrap();
        let registry = json!({"unit": {"name": "workspace", "version": 3}, "global": {"archivedSessionIds": ["session-040"]},
            "tables": {
                "workspaces": {"w": {"title": "proj", "defaultEnvironmentId": "0b5f", "sessionIds": ["session-040"]}},
                "environments": {"0b5f": {"resources": [{"kind": "dir", "path": "/x"}]}}}});
        std::fs::write(d.path().join("storages").join("workspace.json"), registry.to_string()).unwrap();
        assert_eq!(listed(d.path()), [of("session-040", "列出文件", &cwd)]);
        let (s, evs) = read(d.path().to_str().unwrap(), "session-040").unwrap();
        assert!(s.archived && !evs.unwrap().is_empty(), "{s:?}");
    }
}
