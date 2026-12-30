//! Antigravity's background tasks (`background.go`, 工单 #158, after
//! hermesh 3580ee41). A command that runs longer than it waits for
//! (WaitMsBeforeAsync), or a daemon, goes on in the background: its tool
//! call reports "completed" at once, saying "Tool is running as a
//! background task with task id: <id>", where its log is, and what the
//! model is to do next. Aide shows the call as running in the background,
//! then its log as it grows, then how it ended: as Antigravity records it
//! (a message in .system_generated/messages that it "finished with
//! result:", with its exit code), the agent stopping it (manage_task
//! kill), or the agent's process ending, after which nothing follows it.
//! Each is a ToolResult for the call (Event.background), the latest
//! standing for it. An end is never inferred from the agent waking up by
//! itself: a wake may only say the task still runs, or launch another.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::Value;

use super::{Inner, unix_nanos};
use crate::acp::{ToolCall, first_non_empty, lock};
use crate::{Event, EventKind, KEPT_OUTPUT, keep_output};

static LAUNCH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^Tool is running as a background task with task id:\s*(\S+)").expect("bgLaunchRE"));
static LOG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^Task logs are available at:\s*(file://[^\r\n]+)").expect("bgLogRE"));
static EXIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^Command exited with code (-?\d+)\.").expect("bgExitRE"));

/// Of a running task's log.
const SHOWN_TAIL: u64 = 4 << 10;
/// A message file read.
const MAX_MSG: u64 = 1 << 20;

/// How often running background tasks are looked at (`bgPoll`); how long
/// the agent's reply, when it wakes up by itself, is waited on
/// (`wakeQuiet`); how long after it was last at work by itself (or a task
/// of its ended) it is taken to be still at it (`bgLinger`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Timing {
    pub bg_poll: Duration,
    pub wake_quiet: Duration,
    pub bg_linger: Duration,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            bg_poll: Duration::from_secs(2),
            wake_quiet: Duration::from_secs(2),
            bg_linger: Duration::from_secs(60),
        }
    }
}

/// `bgTask`: a call running in the background: its task id and log.
struct Task {
    call_id: String,
    task_id: String,
    log: String,
    /// The log's tail as last shown.
    shown: String,
}

/// The calls running in the background, by call id; where Antigravity
/// leaves its messages of them, those read, and whether they are being
/// followed.
#[derive(Default)]
pub(super) struct Bg {
    tasks: HashMap<String, Task>,
    messages: String,
    seen: HashSet<String>,
    polling: bool,
}

impl Task {
    fn running(&self) -> Event {
        result(
            self,
            &format!("[Aide] Running in the background (Antigravity task {}).", self.task_id),
            &self.shown,
            false,
        )
    }
}

/// `bgResult`: a background task's state as its call's result.
fn result(t: &Task, head: &str, log: &str, is_error: bool) -> Event {
    let mut text = head.to_string();
    let log = log.trim();
    if !log.is_empty() {
        text.push_str("\n\n");
        text.push_str(log);
    }
    let (summary, truncated) = keep_output(&text);
    Event {
        kind: EventKind::ToolResult,
        call_id: t.call_id.clone(),
        summary,
        is_error,
        truncated,
        background: true,
        ..Default::default()
    }
}

impl Inner {
    /// `Background`: whether a task the agent left running is still
    /// followed, or the agent was at work by itself (woken, as when a task
    /// ends) a moment ago.
    pub(super) fn background(&self) -> bool {
        let woke = UNIX_EPOCH + Duration::from_nanos(self.woke.load(Ordering::SeqCst).max(0) as u64);
        let since = SystemTime::now().duration_since(woke).unwrap_or_default();
        self.bg_running.load(Ordering::SeqCst) || since < self.timing.bg_linger
    }

    /// `launched`: takes a completed call whose output says it goes on in
    /// the background (Antigravity's), and shows it running. false: it
    /// does not.
    pub(super) fn launched(self: &Arc<Self>, call_id: &str, out: &str) -> bool {
        if self.name != "antigravity" {
            return false;
        }
        let Some(m) = LAUNCH.captures(out.trim()) else { return false };
        let mut t =
            Task { call_id: call_id.to_string(), task_id: m[1].to_string(), log: String::new(), shown: String::new() };
        if let Some(l) = LOG.captures(out) {
            t.log = system_file(&l[1], "tasks", ".log");
        }
        // What follows "Log output:" is the log; what the model is told to
        // do next is not shown.
        let mut shown = out;
        if let Some(i) = shown.find("\nYOU MUST TAKE ONE OF THE FOLLOWING TWO ACTIONS:") {
            shown = &shown[..i];
        }
        t.shown = shown.split_once("\nLog output:\n").map_or("", |(_, after)| after).trim().to_string();
        let mut bg = lock(&self.bg);
        if !t.log.is_empty() && bg.messages.is_empty() {
            let dir = Path::new(&t.log).parent().and_then(Path::parent).unwrap_or(Path::new(""));
            bg.messages = dir.join("messages").to_string_lossy().into_owned();
        }
        self.emit(t.running());
        bg.tasks.insert(call_id.to_string(), t);
        self.bg_running.store(true, Ordering::SeqCst);
        if !bg.polling {
            bg.polling = true;
            tokio::spawn(self.clone().poll_background());
        }
        true
    }

    async fn poll_background(self: Arc<Self>) {
        let done = self.proc.done();
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + self.timing.bg_poll, self.timing.bg_poll);
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = done.clone().wait() => return,
            }
            if !self.follow_background() {
                return;
            }
        }
    }

    /// `followBackground`: shows how the running tasks' logs grew and the
    /// ends Antigravity recorded. false: none is left (the poller stops,
    /// polling cleared).
    fn follow_background(&self) -> bool {
        let mut bg = lock(&self.bg);
        for e in self.finished_tasks(&mut bg) {
            self.emit(e);
        }
        for t in bg.tasks.values_mut() {
            if t.log.is_empty() {
                continue;
            }
            if let Ok(tail) = read_tail(&t.log, SHOWN_TAIL) {
                let tail = tail.trim();
                if !tail.is_empty() && tail != t.shown {
                    t.shown = tail.to_string();
                    self.emit(t.running());
                }
            }
        }
        self.bg_running.store(!bg.tasks.is_empty(), Ordering::SeqCst);
        if bg.tasks.is_empty() {
            bg.polling = false;
            return false;
        }
        true
    }

    /// `finishedTasksLocked`: reads the messages Antigravity left since
    /// last time (each once) and ends the tasks they say finished, with
    /// their exit code and the end of their log.
    fn finished_tasks(&self, bg: &mut Bg) -> Vec<Event> {
        if bg.messages.is_empty() || bg.tasks.is_empty() {
            return Vec::new();
        }
        let Ok(entries) = std::fs::read_dir(&bg.messages) else { return Vec::new() };
        let mut names: Vec<String> =
            entries.filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort(); // os.ReadDir's order
        let mut out = Vec::new();
        for n in names {
            let name = Path::new(&bg.messages).join(&n).to_string_lossy().into_owned();
            if !name.ends_with(".json") || bg.seen.contains(&name) {
                continue;
            }
            let Some((sender, content)) = read_tail(&name, MAX_MSG).ok().and_then(|b| message(&b)) else {
                continue; // not (yet) a whole message: read again next time
            };
            bg.seen.insert(name);
            let Some(call) = bg.tasks.values().filter(|x| x.task_id == sender).map(|x| x.call_id.clone()).last() else {
                continue; // another's
            };
            if !content.contains("finished with result:") {
                continue; // "still running"
            }
            let t = bg.tasks.remove(&call).expect("the task");
            self.woke.store(unix_nanos(), Ordering::SeqCst); // the agent wakes up to it
            let (head, is_error) = match EXIT.captures(&content) {
                Some(c) => (format!("[Aide] The background task finished with exit code {}.", &c[1]), &c[1] != "0"),
                None => ("[Aide] The background task finished.".to_string(), false),
            };
            let mut log = content.clone();
            if !t.log.is_empty()
                && let Ok(tail) = read_tail(&t.log, KEPT_OUTPUT as u64)
            {
                log = tail;
            }
            out.push(result(&t, &head, &log, is_error));
        }
        out
    }

    /// `stopped`: ends the task a completed manage_task call killed.
    pub(super) fn stopped(&self, tc: &ToolCall) {
        if self.name != "antigravity" {
            return;
        }
        let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(&tc.raw_input) else { return };
        let s = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let (action, action_lower, task, task_snake) = (s("Action"), s("action"), s("TaskId"), s("task_id"));
        match first_non_empty(&[&action, &action_lower]).to_lowercase().as_str() {
            "kill" | "stop" | "cancel" => {}
            _ => return,
        }
        let id = first_non_empty(&[&task, &task_snake]);
        let mut bg = lock(&self.bg);
        let calls: Vec<String> =
            bg.tasks.values().filter(|t| !id.is_empty() && t.task_id == id).map(|t| t.call_id.clone()).collect();
        for c in calls {
            if let Some(t) = bg.tasks.remove(&c) {
                self.emit(result(&t, "[Aide] The agent stopped this background task.", &t.shown, false));
            }
        }
        self.bg_running.store(!bg.tasks.is_empty(), Ordering::SeqCst);
    }

    /// `endBackground`: ends the tasks still followed: with the agent's
    /// process, nothing follows them any more (they most likely stopped
    /// with it).
    pub(super) fn end_background(&self) {
        let mut bg = lock(&self.bg);
        for t in bg.tasks.values() {
            self.emit(result(
                t,
                "[Aide] The agent's process ended, so this background task is no longer followed; it most likely stopped with it.",
                &t.shown,
                true,
            ));
        }
        bg.tasks.clear();
        self.bg_running.store(false, Ordering::SeqCst);
    }
}

/// A message file's sender and content (Go's json.Unmarshal into
/// {sender, content}, its keys in any case).
fn message(b: &str) -> Option<(String, String)> {
    let Value::Object(m) = serde_json::from_str::<Value>(b).ok()? else { return None };
    let get = |k: &str| {
        m.get(k).or_else(|| m.iter().find(|(x, _)| x.eq_ignore_ascii_case(k)).map(|(_, v)| v)).map_or(
            Some(String::new()),
            |v| if v.is_null() { Some(String::new()) } else { v.as_str().map(str::to_string) },
        )
    };
    Some((get("sender")?, get("content")?))
}

/// `systemFile`: the path of a file:// URI naming a file of Antigravity's
/// (.system_generated/<dir>/*<ext>); "" for any other.
pub(crate) fn system_file(uri: &str, dir: &str, ext: &str) -> String {
    let Some(rest) = uri.trim().strip_prefix("file:") else { return String::new() };
    let path = match rest.strip_prefix("//") {
        Some(r) => match r.find('/') {
            Some(i) => &r[i..],
            None => "",
        },
        None => rest,
    };
    let Some(p) = unescape(path) else { return String::new() };
    if p.is_empty() {
        return String::new();
    }
    #[cfg(windows)]
    let p = p.trim_start_matches('/').to_string(); // /C:/x
    let p = clean(&PathBuf::from(p.replace('/', std::path::MAIN_SEPARATOR_STR)));
    if !p.is_absolute() || !is_system_file(&p, dir, ext) {
        return String::new();
    }
    p.to_string_lossy().into_owned()
}

/// A URL path's %XX escapes undone (None: a bad one).
fn unescape(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `filepath.Clean`.
fn clean(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

fn is_system_file(p: &Path, dir: &str, ext: &str) -> bool {
    let name =
        |p: Option<&Path>| p.and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    p.to_string_lossy().ends_with(ext)
        && name(p.parent()) == dir
        && name(p.parent().and_then(Path::parent)) == ".system_generated"
}

/// `readTail`: the last n bytes of the regular file at path, which,
/// symlinks resolved, must still be one of Antigravity's
/// (.system_generated/tasks or messages): a path the agent names is not
/// followed anywhere else.
pub(crate) fn read_tail(path: &str, n: u64) -> Result<String, String> {
    let real = aide_base::paths::real(path).map_err(|e| e.to_string())?;
    if !is_system_file(&real, "tasks", ".log") && !is_system_file(&real, "messages", ".json") {
        return Err("not a file of the agent's background tasks".into());
    }
    let st = std::fs::symlink_metadata(&real).map_err(|e| e.to_string())?;
    if !st.file_type().is_file() {
        return Err("not a regular file".into());
    }
    let mut f = std::fs::File::open(&real).map_err(|e| e.to_string())?;
    let fst = f.metadata().map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if st.dev() != fst.dev() || st.ino() != fst.ino() {
            return Err("the file changed while opened".into());
        }
    }
    let off = st.len().saturating_sub(n);
    f.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
    let mut b = Vec::new();
    f.take(n).read_to_end(&mut b).map_err(|e| e.to_string())?;
    let mut s = &b[..];
    if off > 0 {
        while let Some(&c) = s.first() {
            if c & 0xC0 != 0x80 {
                break;
            }
            s = &s[1..];
        }
    }
    let _ = fst;
    Ok(String::from_utf8_lossy(s).into_owned())
}

#[cfg(all(test, unix))] // its agents are shell scripts, reached by links
mod tests;
