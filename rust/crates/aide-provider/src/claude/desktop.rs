//! `desktop.go`: the record the Claude desktop app lists a session by.
//!
//! The desktop app lists on its Code page only the Claude Code sessions it
//! has a record of, one file per session in an index of its own; a session
//! Claude Code ran without it (here: every Aide session) has a transcript
//! in ~/.claude/projects but no record. Aide writes one for each new
//! session, so the owner finds it there too.
//!
//! Everything assumed about that index is in this file. The format is the
//! desktop app's private one, undocumented: it was derived from the record
//! the app writes itself when it imports a CLI session (/desktop,
//! claude://resume) as reported in anthropics/claude-code#83051 and #80773,
//! and from the tools that write such records
//! (xushenjie/claude-session-sync, BasedGPT/claude-code-session-recovery).
//! Reportedly the app reads the index when it starts, so a record shows
//! after its next start, and its Microsoft Store (MSIX) build ignores
//! records written from outside.
//!
//! Claude Code lets a second process resume a session another one runs
//! (anthropics/claude-code#75761, #69364), so the app and Aide could both
//! write one transcript: the owner goes on with a listed session in the
//! app only once Aide is done with it, and its title says who runs it.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::find::{UserDirs, folders_named, windows_roots};
use crate::{Error, truncate};

fn join(base: &str, parts: &[&str]) -> String {
    let mut p = PathBuf::from(base);
    for x in parts {
        p.push(x);
    }
    p.to_string_lossy().into_owned()
}

/// `desktopIndexes`: where the desktop app may keep its index:
/// <userData>/claude-code-sessions/<account>/<organization>/local_<id>.json,
/// userData being Claude (or Claude-3p) under ~/Library/Application
/// Support on macOS; on Windows, a claude-code-sessions folder found as
/// its claude-code is (at most two folders down one of windows_roots).
pub(super) fn desktop_indexes(home: &str, app_data: &str, local_app_data: &str) -> Vec<String> {
    let mut dirs = vec![
        join(home, &["Library", "Application Support", "Claude", "claude-code-sessions"]),
        join(home, &["Library", "Application Support", "Claude-3p", "claude-code-sessions"]),
    ];
    for root in windows_roots(app_data, local_app_data) {
        dirs.extend(folders_named(&root, "claude-code-sessions"));
    }
    dirs
}

/// `desktopUserData`: the folders the desktop app may keep its settings
/// (config.json) in: Claude and Claude-3p under ~/Library/Application
/// Support on macOS; on Windows each of windows_roots, and each folder at
/// most two down one that holds its claude-code or claude-code-sessions.
pub(super) fn desktop_user_data(home: &str, app_data: &str, local_app_data: &str) -> Vec<String> {
    let mut dirs = vec![
        join(home, &["Library", "Application Support", "Claude"]),
        join(home, &["Library", "Application Support", "Claude-3p"]),
    ];
    for root in windows_roots(app_data, local_app_data) {
        dirs.push(root.clone());
        let mut found = folders_named(&root, "claude-code");
        found.extend(folders_named(&root, "claude-code-sessions"));
        for d in found {
            let p = Path::new(&d).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    dirs
}

/// `desktopSignedIn`: the desktop app is signed in, as the config.json in
/// one of dirs says: an OAuth token cache, the account it last knew, and
/// windowSizeWasSignedIn true, all three. Only whether they are there is
/// read, never what the token is.
#[cfg(test)]
pub(super) fn desktop_signed_in(dirs: &[String]) -> bool {
    desktop_state(dirs).1
}

/// `desktopState`: the desktop app's settings (config.json) are in one of
/// dirs (installed), and they say it is signed in.
pub(super) fn desktop_state(dirs: &[String]) -> (bool, bool) {
    let mut installed = false;
    for d in dirs {
        let Ok(b) = std::fs::read(join(d, &["config.json"])) else { continue };
        installed = true;
        let Ok(Value::Object(c)) = serde_json::from_slice::<Value>(&b) else { continue };
        let s = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let signed_in = c.get("windowSizeWasSignedIn").and_then(Value::as_bool).unwrap_or(false);
        if (!s("oauth:tokenCacheV2").is_empty() || !s("oauth:tokenCache").is_empty())
            && !s("lastKnownAccountUuid").is_empty()
            && signed_in
        {
            return (true, true);
        }
    }
    (installed, false)
}

/// `desktopAccountDir`: the <account>/<organization> folder new records go
/// to: the one of the record the app wrote last, which is the account it
/// is signed in to (an account switch leaves the old folders behind).
pub(super) fn desktop_account_dir(indexes: &[String]) -> Result<String, Error> {
    let mut dir = String::new();
    let mut newest: Option<SystemTime> = None;
    for idx in indexes {
        for (_, acct) in subdirs_any(idx) {
            for (_, org) in subdirs_any(&acct) {
                let Ok(rd) = std::fs::read_dir(&org) else { continue };
                let mut recs: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        let n = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        n.starts_with("local_") && n.ends_with(".json")
                    })
                    .collect();
                recs.sort();
                for r in recs {
                    if let Ok(m) = std::fs::metadata(&r).and_then(|m| m.modified())
                        && newest.is_none_or(|n| m > n)
                    {
                        dir = org.clone();
                        newest = Some(m);
                    }
                }
            }
        }
    }
    if dir.is_empty() {
        return Err(Error::new(format!(
            "the Claude desktop app has no Claude Code session yet (none in {})",
            indexes.join(", ")
        )));
    }
    Ok(dir)
}

/// The entries of dir (Go's Glob of `dir/*`: links and files too, sorted).
fn subdirs_any(dir: &str) -> Vec<(String, String)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<(String, String)> = rd
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path().to_string_lossy().into_owned()))
        .collect();
    out.sort();
    out
}

/// `desktopRecord`: a record as the desktop app writes it on import; its
/// timestamps are Unix milliseconds (a null one empties the whole list).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopRecord {
    pub session_id: String,
    #[serde(rename = "cliSessionId")]
    pub cli_session_id: String,
    pub cwd: String,
    pub origin_cwd: String,
    pub last_focused_at: i64,
    pub created_at: i64,
    pub last_activity_at: i64,
    pub is_archived: bool,
    /// With source "user", as a rename in the app leaves it, so the app
    /// does not name the session itself.
    pub title: String,
    pub title_source: String,
    /// The app's own permission mode: the owner's settings apply when he
    /// goes on with the session there, not Aide's.
    pub permission_mode: String,
    pub remote_mcp_servers_config: Vec<Value>,
    pub always_allowed_reasons: Vec<Value>,
    pub session_permission_updates: Vec<Value>,
}

/// `newDesktopRecord`.
pub(super) fn new_desktop_record(cli_session_id: &str, cwd: &str, title: &str, now_ms: i64) -> DesktopRecord {
    DesktopRecord {
        session_id: format!("local_{cli_session_id}"),
        cli_session_id: cli_session_id.into(),
        cwd: cwd.into(),
        origin_cwd: cwd.into(),
        last_focused_at: now_ms,
        created_at: now_ms,
        last_activity_at: now_ms,
        title: title.into(),
        title_source: "user".into(),
        permission_mode: "default".into(),
        ..Default::default()
    }
}

/// `desktopTitle`: names a session so the owner tells it from his own:
/// project · who started it via Aide · the session's title.
pub(super) fn desktop_title(project: &str, requester: &str, title: &str) -> String {
    let who = if requester.is_empty() { "Aide".to_string() } else { format!("{requester} via Aide") };
    let mut parts = Vec::new();
    if !project.is_empty() {
        parts.push(project.to_string());
    }
    parts.push(who);
    if !title.is_empty() {
        parts.push(title.to_string());
    }
    truncate(&parts.join(" · "), 120).0
}

/// `writeDesktopRecord`: adds r to dir as a new file, never replacing one:
/// a record already there (the app's own, after an import) stays as it
/// is. It is written whole under another name first, as the app reads
/// every local_*.json in the folder.
pub(super) fn write_desktop_record(dir: &str, r: &DesktopRecord) -> Result<String, Error> {
    let b = serde_json::to_vec_pretty(r).map_err(|e| Error::new(e.to_string()))?;
    let path = join(dir, &[&format!("{}.json", r.session_id)]);
    let tmp = tempfile::Builder::new()
        .prefix(".aide-")
        .suffix(".tmp")
        .tempfile_in(dir)
        .map_err(|e| Error::new(format!("open {dir}: {e}")))?;
    std::fs::write(tmp.path(), &b).map_err(Error::from)?;
    std::fs::hard_link(tmp.path(), &path).map_err(|e| Error::from(e).wrap(format!("adding {path}")))?;
    Ok(path)
}

/// `desktopEntry`: how a new session is to be listed: as the session id
/// Aide gave it, in its directory, under title.
#[derive(Clone, Debug)]
pub(super) struct DesktopEntry {
    pub id: String,
    pub work_dir: String,
    pub title: String,
    pub dirs: UserDirs,
}

/// `listInDesktop`: records a new Claude Code session in the desktop app's
/// index once Claude Code says it started it, if the app is there; why not
/// is logged.
pub(super) fn list_in_desktop(d: &DesktopEntry, log: &super::Log) {
    use super::Level;
    let id = &d.id;
    let indexes = desktop_indexes(&d.dirs.home, &d.dirs.app_data, &d.dirs.local_app_data);
    let dir = match desktop_account_dir(&indexes) {
        Ok(dir) => dir,
        Err(e) => {
            // No desktop app: nothing to say.
            let lvl = if indexes.iter().any(|i| Path::new(i).parent().is_some_and(|p| p.exists())) {
                Level::Info
            } else {
                Level::Debug
            };
            log(
                lvl,
                &format!("session not listed in the Claude desktop app claude_session={id} why={:?}", e.to_string()),
            );
            return;
        }
    };
    // The directory Claude Code names the transcript's folder after.
    let cwd = std::fs::canonicalize(&d.work_dir)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| d.work_dir.clone());
    let now_ms = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|t| t.as_millis() as i64).unwrap_or(0);
    match write_desktop_record(&dir, &new_desktop_record(id, &cwd, &d.title, now_ms)) {
        Err(e) => log(
            Level::Warn,
            &format!(
                "could not list the session in the Claude desktop app claude_session={id} err={:?}",
                e.to_string()
            ),
        ),
        Ok(path) => log(
            Level::Info,
            &format!(
                "session listed in the Claude desktop app (shown after the app restarts; go on with it there only once Aide is done with it) claude_session={id} record={path}"
            ),
        ),
    }
}
