//! What the provider reads of DeepSeek Harness's (DSH's) home (Go's
//! `internal/provider/acp/dshnative`, the part acp uses): where the home is,
//! a session's log (its compactions, 工单 #292), DSH Desktop's archived
//! sessions (工单 #67) and the session id DSH Desktop gives one Aide names.
//! It only reads DSH's files. Listing and reading DSH's sessions as
//! Aide's (List, Read, the transcript) and the DSH Desktop bridge are the
//! machine's (M5.3).
//!
//! What it knows of DSH's files comes from its npm packages (0.2.2-rc.1 to
//! rc.4): @deepseek-ai/dsh-home-paths, dsh-session,
//! dsh-session-persistence-jsonl and dsh-workspace.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::value::RawValue;

use crate::Error;

/// `ErrNotFound`'s text: DSH has no session by that id.
pub(crate) const NOT_FOUND: &str = "no such DSH session";

/// `Home`: DSH's home for a process with environment env, as DSH finds
/// it: $DSH_HOME unless blank ("~" is the home folder), else ~/.dsh
/// (%USERPROFILE%\.dsh on Windows).
pub(crate) fn home(env: &[String]) -> Result<String, Error> {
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
struct Header {
    #[serde(deserialize_with = "super::nul")]
    r#type: String,
    #[serde(deserialize_with = "super::nul")]
    version: i64,
    #[serde(deserialize_with = "super::nul")]
    id: String,
}

/// `event`: one event line.
#[derive(Deserialize, Default)]
#[serde(default)]
struct LogEvent {
    #[serde(deserialize_with = "super::nul")]
    r#type: String,
    /// Unix ms.
    #[serde(deserialize_with = "super::nul")]
    time: i64,
    data: Option<Box<RawValue>>,
}

/// `parsed`: a log as read: its header, its events and, when they could
/// not all be read, why.
struct Parsed {
    header: Header,
    events: Vec<LogEvent>,
    #[allow(dead_code)] // the machine's reading says it (M5.3)
    problem: String,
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
fn find(home: &str, id: &str) -> Result<Parsed, Error> {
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
        return Ok(log);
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
    let log = find(home, id)?;
    Ok(log.events.iter().filter(|e| e.time >= since && is_compaction(e)).count())
}

/// `compaction`: a compaction DSH finished (not one that failed).
fn is_compaction(e: &LogEvent) -> bool {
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
pub(crate) fn archived_state(home: &str) -> Option<HashMap<String, bool>> {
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
            assert_eq!(got, want, "{env:?}");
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
}
