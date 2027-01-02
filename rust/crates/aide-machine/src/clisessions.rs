//! The coding agents' own terminal sessions on this
//! machine (Claude Code's under ~/.claude/projects, Codex's under
//! ~/.codex/sessions), listed for the owner to import into Aide with their
//! native session and earlier transcript (工单 #266).

use std::collections::HashMap;
use std::io::BufRead as _;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use aide_identity::pb::Workspace;
use aide_proto::aide::machine::v1::{
    CLISession, ImportCLISessionRequest, ImportCLISessionResponse, ListCLISessionsRequest, ListCLISessionsResponse,
};
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{AgentMessage, SessionEvent, SessionProgress, SessionStatus, UserMessage};
use buffa::MessageField;
use buffa_types::google::protobuf::Timestamp;
use connectrpc::ErrorCode;
use serde_json::Value;

use crate::projectname::{folder_name, folder_of, project_id_from_folder};
use crate::sessions::{Live, LiveState, Principal, new_ulid};
use crate::shown::same_path;
use crate::store::{Project, SessionRow};
use crate::writer::{WriteOp, clone_row};
use crate::{Machine, Result, cerr};

/// Sessions listed at most.
const LIST_LIMIT: usize = 200;

/// Go's bufio.Scanner over a file: its lines (without "\n" or a "\r"
/// before it) until one is longer than max or the file ends.
fn scan_lines(path: &Path, max: usize) -> Vec<Vec<u8>> {
    let Ok(f) = std::fs::File::open(path) else { return Vec::new() };
    let mut r = std::io::BufReader::new(f);
    let mut out = Vec::new();
    loop {
        let mut line = Vec::new();
        match r.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        if line.len() > max {
            break;
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        out.push(line);
    }
    out
}

/// The 4 MiB bufio.Scanner buffer the transcripts are read with.
const BIG_LINE: usize = 4 << 20;
/// bufio.Scanner's default.
const SMALL_LINE: usize = 64 << 10;

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// `extractMessageContentText`: a message's text, a string or its parts'
/// texts.
fn content_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(c)) => c.trim().to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|m| m.get("text").and_then(Value::as_str))
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// `clipLine`: s on one line, its spaces single, at most max
/// bytes and "…".
pub(crate) fn clip_line(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.len() <= max {
        return s;
    }
    String::from_utf8_lossy(&s.as_bytes()[..max]).into_owned() + "…"
}

/// `cliFirstStr`.
fn first_str(m: &Value, keys: &[&str]) -> String {
    keys.iter().map(|k| s(m, k).trim()).find(|t| !t.is_empty()).unwrap_or("").to_string()
}

/// `matchProjectID`: the project of folder cwd.
fn match_project_id(projects: &[Project], cwd: &str) -> String {
    if cwd.is_empty() {
        return String::new();
    }
    projects.iter().find(|p| same_path(&p.path, cwd)).map(|p| p.id.clone()).unwrap_or_default()
}

fn or(a: String, b: &str) -> String {
    if a.is_empty() { b.to_string() } else { a }
}

fn modified<P: buffa::message_field::ProtoBox<Timestamp>>(p: &Path) -> MessageField<Timestamp, P> {
    let t = std::fs::metadata(p).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
    MessageField::some(Timestamp::from(t))
}

fn sorted_dir(dir: &Path) -> Vec<std::fs::DirEntry> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<_> = rd.flatten().collect();
    v.sort_by_key(|e| e.file_name());
    v
}

fn home() -> String {
    crate::roots::home_dir().unwrap_or_default()
}

/// Where the agents keep their sessions: $CLAUDE_CONFIG_DIR and
/// $CODEX_HOME, else under the home; in tests, the test's own (they set
/// no environment: they share one).
fn root_of(var: &str) -> String {
    #[cfg(test)]
    if let Some(r) = tests::ROOTS.lock().unwrap().as_ref().and_then(|m| m.get(var).cloned()) {
        return r;
    }
    std::env::var(var).unwrap_or_default().trim().to_string()
}

/// `scanClaudeCLISessions`.
fn scan_claude(projects: &[Project], by_ref: &HashMap<String, String>) -> Vec<CLISession> {
    let mut root = root_of("CLAUDE_CONFIG_DIR");
    if root.is_empty() {
        let h = home();
        if h.is_empty() {
            return Vec::new();
        }
        root = Path::new(&h).join(".claude").to_string_lossy().into_owned();
    }
    let proj_dir = Path::new(&root).join("projects");
    let mut out = Vec::new();
    for d in sorted_dir(&proj_dir) {
        if !d.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        for f in sorted_dir(&d.path()) {
            let name = f.file_name().to_string_lossy().into_owned();
            if f.file_type().is_ok_and(|t| t.is_dir()) || !name.ends_with(".jsonl") {
                continue;
            }
            let full = f.path();
            let sid = name.trim_end_matches(".jsonl").to_string();
            let (title, cwd, turns) = parse_claude_meta(&full);
            if turns == 0 && title.is_empty() {
                continue;
            }
            out.push(CLISession {
                title: or(title, &sid),
                project_id: match_project_id(projects, &cwd),
                cwd,
                agent: "claude".into(),
                updated_at: modified(&full),
                turn_count: turns,
                source_path: full.to_string_lossy().into_owned(),
                imported_session_id: by_ref.get(&format!("claude:{sid}")).cloned().unwrap_or_default(),
                session_id: sid,
                ..Default::default()
            });
        }
    }
    out
}

/// `scanCodexCLISessions`.
fn scan_codex(projects: &[Project], by_ref: &HashMap<String, String>) -> Vec<CLISession> {
    let mut root = root_of("CODEX_HOME");
    if root.is_empty() {
        let h = home();
        if h.is_empty() {
            return Vec::new();
        }
        root = Path::new(&h).join(".codex").to_string_lossy().into_owned();
    }
    let titles = read_codex_index(&Path::new(&root).join("session_index.jsonl"));
    let mut out = Vec::new();
    fn walk(dir: &Path, f: &mut impl FnMut(&Path)) {
        for e in sorted_dir(dir) {
            let p = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                walk(&p, f);
            } else {
                f(&p);
            }
        }
    }
    walk(&Path::new(&root).join("sessions"), &mut |p| {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if !name.starts_with("rollout-") || !name.ends_with(".jsonl") {
            return;
        }
        let (sid, cwd, mut title, turns) = parse_codex_meta(p);
        if sid.is_empty() {
            return;
        }
        if let Some(t) = titles.get(&sid).filter(|t| !t.is_empty()) {
            title = t.clone();
        }
        out.push(CLISession {
            title: or(title, &sid),
            project_id: match_project_id(projects, &cwd),
            cwd,
            agent: "codex".into(),
            updated_at: modified(p),
            turn_count: turns,
            source_path: p.to_string_lossy().into_owned(),
            imported_session_id: by_ref.get(&format!("codex:{sid}")).cloned().unwrap_or_default(),
            session_id: sid,
            ..Default::default()
        });
    });
    out
}

/// `parseClaudeJSONLMeta`: a Claude Code transcript's title, folder and
/// turns.
fn parse_claude_meta(path: &Path) -> (String, String, u32) {
    let (mut title, mut cwd, mut turns) = (String::new(), String::new(), 0u32);
    for line in scan_lines(path, BIG_LINE) {
        let Ok(rec) = serde_json::from_slice::<Value>(&line) else { continue };
        if !rec.is_object() {
            continue;
        }
        if cwd.is_empty() && !s(&rec, "cwd").is_empty() {
            cwd = s(&rec, "cwd").to_string();
        }
        match s(&rec, "type") {
            "custom-title" | "ai-title" | "summary" => {
                let t = first_str(&rec, &["customTitle", "title", "summary"]);
                if !t.is_empty() {
                    title = t;
                }
            }
            "user" => {
                turns += 1;
                if title.is_empty()
                    && let Some(msg) = rec.get("message").filter(|m| m.is_object())
                {
                    title = clip_line(&content_text(msg.get("content")), 80);
                }
            }
            _ => {}
        }
    }
    (title, cwd, turns)
}

/// `parseCodexJSONLMeta`: a Codex rollout's session id, folder, title and
/// turns.
fn parse_codex_meta(path: &Path) -> (String, String, String, u32) {
    let (mut sid, mut cwd, mut title, mut turns) = (String::new(), String::new(), String::new(), 0u32);
    for line in scan_lines(path, BIG_LINE) {
        let Ok(rec) = serde_json::from_slice::<Value>(&line) else { continue };
        if !rec.is_object() {
            continue;
        }
        let null = Value::Null;
        let payload = rec.get("payload").filter(|p| p.is_object()).unwrap_or(&null);
        match s(&rec, "type") {
            "session_meta" => {
                if !s(payload, "id").is_empty() {
                    sid = s(payload, "id").to_string();
                }
                if !s(payload, "cwd").is_empty() {
                    cwd = s(payload, "cwd").to_string();
                }
            }
            "event_msg" | "response_item" if s(payload, "role") == "user" || s(payload, "type") == "user_message" => {
                turns += 1;
                if title.is_empty() {
                    let txt = content_text(payload.get("content"));
                    if !txt.is_empty() {
                        title = clip_line(&txt, 80);
                    } else if !s(payload, "message").is_empty() {
                        title = clip_line(s(payload, "message"), 80);
                    }
                }
            }
            _ => {}
        }
    }
    (sid, cwd, title, turns)
}

/// `readCodexSessionIndex`: Codex's titles, by session id.
fn read_codex_index(path: &Path) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in scan_lines(path, SMALL_LINE) {
        #[derive(serde::Deserialize, Default)]
        #[serde(default)]
        struct Row {
            id: String,
            title: String,
        }
        if let Ok(r) = serde_json::from_slice::<Row>(&line)
            && !r.id.is_empty()
            && !r.title.is_empty()
        {
            out.insert(r.id, r.title);
        }
    }
    out
}

fn user(text: String) -> SessionEvent {
    SessionEvent {
        kind: Some(Kind::UserMessage(Box::new(UserMessage { text, from: "owner".into(), ..Default::default() }))),
        ..Default::default()
    }
}

fn agent_said(text: String) -> SessionEvent {
    SessionEvent {
        kind: Some(Kind::AgentMessage(Box::new(AgentMessage { text, ..Default::default() }))),
        ..Default::default()
    }
}

/// `readCLITranscriptEvents`: what was said in a CLI session, as Aide's
/// events.
fn transcript_events(agent: &str, path: &str) -> Vec<SessionEvent> {
    let mut events = Vec::new();
    for line in scan_lines(Path::new(path), BIG_LINE) {
        let Ok(rec) = serde_json::from_slice::<Value>(&line) else { continue };
        if !rec.is_object() {
            continue;
        }
        match agent {
            "claude" => {
                let txt = content_text(rec.get("message").filter(|m| m.is_object()).and_then(|m| m.get("content")));
                if txt.is_empty() {
                    continue;
                }
                match s(&rec, "type") {
                    "user" => events.push(user(txt)),
                    "assistant" => events.push(agent_said(txt)),
                    _ => {}
                }
            }
            "codex" => {
                let null = Value::Null;
                let payload = rec.get("payload").filter(|p| p.is_object()).unwrap_or(&null);
                let mut txt = content_text(payload.get("content"));
                if txt.is_empty() {
                    txt = s(payload, "message").to_string();
                }
                let txt = txt.trim().to_string();
                if txt.is_empty() {
                    continue;
                }
                let (role, ty) = (s(payload, "role"), s(payload, "type"));
                if role == "user" || ty == "user_message" {
                    events.push(user(txt));
                } else if role == "assistant" || ty == "agent_message" {
                    events.push(agent_said(txt));
                }
            }
            _ => {}
        }
    }
    events
}

impl Machine {
    /// `ListCLISessions`: the coding agents' terminal sessions here, newest
    /// first, with the Aide session each was imported as.
    pub(crate) fn list_cli_sessions(&self, req: &ListCLISessionsRequest) -> Result<ListCLISessionsResponse> {
        let filter = req.agent.trim().to_lowercase();
        let projects = self.st.projects().unwrap_or_default();
        let mut by_ref = HashMap::new();
        let _ = self.st.each_session("1", &[], |r| {
            if !r.provider_ref.is_empty() {
                by_ref.insert(format!("{}:{}", r.agent, r.provider_ref), r.id);
            }
            true
        });
        let mut out = Vec::new();
        if filter.is_empty() || filter == "claude" {
            out.extend(scan_claude(&projects, &by_ref));
        }
        if filter.is_empty() || filter == "codex" {
            out.extend(scan_codex(&projects, &by_ref));
        }
        out.retain(|s| !self.st.is_side_ref(&s.agent, &s.session_id));
        let key = |s: &CLISession| aide_session::sessionlist::ts_key(&s.updated_at);
        out.sort_by_key(|a| std::cmp::Reverse(key(a)));
        out.truncate(LIST_LIMIT);
        Ok(ListCLISessionsResponse { sessions: out, ..Default::default() })
    }

    /// `ImportCLISession`: a terminal Claude Code or Codex session made an
    /// Aide one, with its native session (provider_ref) and transcript.
    pub(crate) async fn import_cli_session(
        self: &Arc<Self>,
        p: &Principal,
        req: &ImportCLISessionRequest,
    ) -> Result<ImportCLISessionResponse> {
        let agent = req.agent.trim().to_lowercase();
        if agent != "claude" && agent != "codex" {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("CLI session import supports claude or codex (got {agent:?})"),
            ));
        }
        let sid = req.session_id.trim().to_string();
        if sid.is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, "session_id is required"));
        }
        let n = self.clone();
        let a = agent.clone();
        let listed = tokio::task::spawn_blocking(move || {
            n.list_cli_sessions(&ListCLISessionsRequest { agent: a, ..Default::default() })
        })
        .await
        .map_err(crate::plain)??;
        let Some(found) = listed.sessions.into_iter().find(|s| s.session_id == sid) else {
            return Err(cerr(ErrorCode::NotFound, format!("{agent} CLI session {sid:?} not found on this machine")));
        };
        if !found.imported_session_id.is_empty()
            && let Ok(existing) = self.sessions.get(p, &found.imported_session_id)
        {
            return Ok(ImportCLISessionResponse {
                session: MessageField::some(existing),
                existed: true,
                ..Default::default()
            });
        }

        let mut project_id = req.project_id.trim().to_string();
        if project_id.is_empty() {
            project_id = found.project_id.clone();
        }
        if project_id.is_empty() && !found.cwd.is_empty() {
            // An in-place project of the folder: one there, or a new one,
            // its id and name made as the apps make them (工单 #297).
            let projects = self.st.projects().unwrap_or_default();
            project_id =
                projects.iter().find(|pr| same_path(&pr.path, &found.cwd)).map(|p| p.id.clone()).unwrap_or_default();
            if project_id.is_empty() {
                let pid = project_id_from_folder(&or(folder_of(&found.cwd), "cli-import"), &projects);
                let pr = Project {
                    id: pid.clone(),
                    path: found.cwd.clone(),
                    workspace: Workspace::WORKSPACE_IN_PLACE.into(),
                    name: folder_name(&pid, &found.cwd, &projects),
                    ..Default::default()
                };
                if self.st.put_project(&pr).is_ok() {
                    project_id = pid;
                }
            }
        }
        if project_id.is_empty() {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("select a project for imported CLI session {sid}"),
            ));
        }

        // The transcript before, so the history goes on in Aide.
        let (a, src) = (agent.clone(), found.source_path.clone());
        let prior = tokio::task::spawn_blocking(move || transcript_events(&a, &src)).await.unwrap_or_default();

        let id = format!("s_{}_{}", self.machine_id, new_ulid());
        let now = SystemTime::now();
        let mut worktree = found.cwd.clone();
        if worktree.is_empty()
            && let Ok(Some(pr)) = self.st.project(&project_id)
        {
            worktree = pr.path;
        }
        let short: String = sid.chars().take(8).collect();
        let row = SessionRow {
            id: id.clone(),
            project_id,
            agent: agent.clone(),
            status: SessionStatus::SESSION_STATUS_IDLE.into(),
            created_by: p.id(),
            provider_ref: sid.clone(),
            title: or(found.title.clone(), &format!("{agent} CLI ({short})")),
            worktree,
            workspace: Workspace::WORKSPACE_IN_PLACE.into(),
            created_at: now,
            updated_at: now,
            progress: SessionProgress { turn_count: found.turn_count, ..Default::default() },
            ..Default::default()
        };
        self.sessions.sync(WriteOp { row: Some(clone_row(&row)), ..Default::default() }).await?;
        let mut st = LiveState::new(row);
        st.turn = found.turn_count;
        st.idle_since = now;
        let l = Arc::new(Live {
            id: id.clone(),
            side_of: String::new(),
            steer_mu: tokio::sync::Mutex::new(()),
            emit_mu: Mutex::new(()),
            mu: Mutex::new(st),
        });
        self.sessions.mu.lock().unwrap().insert(id.clone(), l.clone());
        self.sessions.count(false, SessionStatus::SESSION_STATUS_IDLE.into(), 1);
        for e in prior {
            self.sessions.emit(&l, e);
        }
        let _ = self.sessions.sync(WriteOp::default()).await;
        self.sessions.changed(&id);

        let prompt = req.prompt.trim();
        let sess = if !prompt.is_empty() {
            self.sessions.send(p, &id, prompt, &[]).await?
        } else {
            self.sessions.get(p, &id)?
        };
        Ok(ImportCLISessionResponse { session: MessageField::some(sess), existed: false, ..Default::default() })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The agents' folders a test gave (root_of).
    pub(super) static ROOTS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
    static ROOTS_HELD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// The agents' folders as a test gave them, one test at a time, until
    /// this is dropped.
    pub(crate) struct Roots(#[expect(dead_code)] tokio::sync::MutexGuard<'static, ()>);

    impl Drop for Roots {
        fn drop(&mut self) {
            *ROOTS.lock().unwrap() = None;
        }
    }

    pub(crate) async fn with_roots(claude: &Path, codex: &Path) -> Roots {
        let held = ROOTS_HELD.lock().await;
        *ROOTS.lock().unwrap() = Some(HashMap::from([
            ("CLAUDE_CONFIG_DIR".to_string(), claude.to_string_lossy().into_owned()),
            ("CODEX_HOME".to_string(), codex.to_string_lossy().into_owned()),
        ]));
        Roots(held)
    }

    fn write(p: &Path, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    #[test]
    fn claude_meta_and_transcript() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("s.jsonl");
        write(
            &f,
            concat!(
                "{\"type\":\"user\",\"cwd\":\"/w/app\",\"message\":{\"content\":\"fix   the\\nbug\"}}\n",
                "not json\n",
                "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\" done \"},{\"text\":\"\"}]}}\n",
                "{\"type\":\"user\",\"message\":{\"content\":[{\"text\":\"again\"}]}}\n",
            ),
        );
        assert_eq!(parse_claude_meta(&f), ("fix the bug".to_string(), "/w/app".to_string(), 2));
        let ev = transcript_events("claude", &f.to_string_lossy());
        assert_eq!(ev.len(), 3);
        assert!(matches!(&ev[1].kind, Some(Kind::AgentMessage(m)) if m.text == "done"));
        write(&f, "{\"type\":\"summary\",\"summary\":\" Named \"}\n");
        assert_eq!(parse_claude_meta(&f), ("Named".to_string(), String::new(), 0));
    }

    #[test]
    fn codex_meta_and_index() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("rollout-1.jsonl");
        write(
            &f,
            concat!(
                "{\"type\":\"session_meta\",\"payload\":{\"id\":\"th_1\",\"cwd\":\"/w/x\"}}\n",
                "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"hello there\"}}\n",
                "{\"type\":\"response_item\",\"payload\":{\"role\":\"assistant\",\"content\":[{\"text\":\"hi\"}]}}\n",
            ),
        );
        assert_eq!(parse_codex_meta(&f), ("th_1".into(), "/w/x".into(), "hello there".into(), 1));
        let ev = transcript_events("codex", &f.to_string_lossy());
        assert_eq!(ev.len(), 2);
        let idx = d.path().join("session_index.jsonl");
        write(&idx, "{\"id\":\"th_1\",\"title\":\"T\"}\n{\"id\":\"th_2\"}\n");
        assert_eq!(read_codex_index(&idx), HashMap::from([("th_1".to_string(), "T".to_string())]));
    }

    #[test]
    fn clip_lines() {
        assert_eq!(clip_line(" a  b\n c ", 80), "a b c");
        assert_eq!(clip_line("abcdef", 3), "abc…");
    }

    #[test]
    fn long_lines_stop_the_scan() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("x");
        write(&f, &format!("a\r\n{}\nb\n", "x".repeat(10)));
        assert_eq!(scan_lines(&f, 5), vec![b"a".to_vec()]);
        assert_eq!(scan_lines(&f, 64).len(), 3);
    }

    /// TestCLIImportSameFolder (工单 #297): a CLI session in a folder that
    /// is a project, written another way (D:\\Acme as d:/acme/), is that
    /// project's; one in a folder that is none makes a project with an id
    /// and a name as the apps make them.
    #[tokio::test]
    async fn cli_import_same_folder() {
        let (_d, n) = crate::machine::test_machine_with(crate::machine::Providers::new());
        n.st.put_project(&Project { id: "demo".into(), path: "/w/demo".into(), ..Default::default() }).unwrap();
        n.st.put_project(&Project {
            id: "acme".into(),
            path: r"D:\Acme".into(),
            workspace: Workspace::WORKSPACE_IN_PLACE.into(),
            name: "Acme".into(),
            ..Default::default()
        })
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        for (sid, cwd) in [("cli-a", "d:/acme/"), ("cli-b", r"E:\New Work")] {
            let line = serde_json::json!({"type": "user", "cwd": cwd, "message": {"role": "user", "content": "hi"}});
            write(&dir.path().join("projects").join("x").join(format!("{sid}.jsonl")), &format!("{line}\n"));
        }
        let roots = with_roots(dir.path(), codex.path()).await;
        let p = Principal::owner();
        let imp = async |sid: &str| {
            let req = ImportCLISessionRequest { agent: "claude".into(), session_id: sid.into(), ..Default::default() };
            n.import_cli_session(&p, &req).await.unwrap().session.into_option().unwrap().project_id
        };
        assert_eq!(imp("cli-a").await, "acme");
        assert_eq!(imp("cli-b").await, "new-work");
        // Again: the session it was imported as.
        let req = ImportCLISessionRequest { agent: "claude".into(), session_id: "cli-a".into(), ..Default::default() };
        assert!(n.import_cli_session(&p, &req).await.unwrap().existed);
        drop(roots);
        let names: Vec<String> = n.st.projects().unwrap().iter().map(|p| format!("{}={}", p.id, p.name)).collect();
        assert_eq!(names, ["acme=Acme", "demo=", "new-work=New Work"]);
        n.close();
    }
}
