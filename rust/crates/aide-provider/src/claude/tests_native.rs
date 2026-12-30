//! claude's archive and native sessions tests (Go's archive_test.go,
//! native_test.go and native_read_test.go).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::SessionEvent;
use serde_json::{Value, json};

use super::archive::set_index_archived;
use super::native::{forget_transcript, github_repo, read_transcript};
use super::*;

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn tmp() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

/// `TestDesktopArchive` (工单 #67): a session listed in the Claude desktop
/// app is archived there in its record and its folder's
/// archived-sessions.idx, the rest of the record kept; and read back; a
/// session not listed is not known.
#[tokio::test]
async fn desktop_archive() {
    let home = tmp();
    let dir = home.path().join("Library/Application Support/Claude/claude-code-sessions/acct/org");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("local_abc.json"),
        r#"{"sessionId":"local_abc","cliSessionId":"abc","cwd":"/w","title":"t","extra":1}"#,
    )
    .unwrap();
    let p = Provider { user_dirs: Some(UserDirs { home: s(home.path()), ..Default::default() }), ..Default::default() };
    let refs = |r: &[&str]| r.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let got = crate::ArchiveReader::archived(&p, &refs(&["abc", "zzz"])).unwrap();
    assert!(got.len() == 1 && !got["abc"], "before: {got:?}");
    crate::Archiver::archive(&p, "abc", true, None).await.unwrap();
    assert!(crate::ArchiveReader::archived(&p, &refs(&["abc"])).unwrap()["abc"], "after");
    let r: Value = serde_json::from_slice(&std::fs::read(dir.join("local_abc.json")).unwrap()).unwrap();
    assert!(r["isArchived"] == true && r["extra"] == 1, "record: {r}");
    let idx = std::fs::read_to_string(dir.join("archived-sessions.idx")).unwrap();
    assert!(serde_json::from_str::<Value>(&idx).is_ok() && idx.contains("local_abc"), "index: {idx}");
    crate::Archiver::archive(&p, "abc", false, None).await.unwrap();
    assert!(!crate::ArchiveReader::archived(&p, &refs(&["abc"])).unwrap()["abc"], "unarchived");
    crate::Archiver::archive(&p, "not-listed", true, None).await.unwrap();
    // No app: nothing known.
    let none =
        Provider { user_dirs: Some(UserDirs { home: s(tmp().path()), ..Default::default() }), ..Default::default() };
    assert_eq!(crate::ArchiveReader::archived(&none, &refs(&["abc"])), None);
}

/// `TestPL04ConcurrentArchivesAllIndexed`: sessions of one folder archived
/// at the same time are all in its archived-sessions.idx: each read it,
/// added its own and wrote it whole, so one could write over another's
/// (工单 #239 P-L04).
#[test]
fn pl04_concurrent_archives_all_indexed() {
    let dir = tmp();
    const N: usize = 32;
    std::thread::scope(|sc| {
        for i in 0..N {
            let d = s(dir.path());
            sc.spawn(move || set_index_archived(&d, &format!("local_{i}"), true).unwrap());
        }
    });
    let b = std::fs::read(dir.path().join("archived-sessions.idx")).unwrap();
    let idx: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(idx["archived"].as_array().map(Vec::len), Some(N), "{idx}");
}

fn native_t0() -> SystemTime {
    "2026-11-14T09:00:00Z".parse::<jiff::Timestamp>().map(SystemTime::from).unwrap()
}

fn ms(d: i64) -> i64 {
    let t0 = jiff::Timestamp::try_from(native_t0()).unwrap().as_millisecond();
    t0 + d * 1000
}

/// `writeRecord`: the app's record of a session in dir.
fn write_record(dir: &Path, rec: Value) {
    std::fs::create_dir_all(dir).unwrap();
    let name = format!("{}.json", rec["sessionId"].as_str().unwrap());
    std::fs::write(dir.join(name), serde_json::to_vec(&rec).unwrap()).unwrap();
}

/// `writeTranscript`: Claude Code's transcript of id in config, in a
/// project folder named as Claude Code names it (not as Aide reads it).
fn write_transcript(config: &Path, project: &str, id: &str, lines: &[Value]) {
    let dir = config.join("projects").join(project);
    std::fs::create_dir_all(&dir).unwrap();
    let mut b = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let mut l = l.clone();
        let t = jiff::Timestamp::try_from(native_t0() + Duration::from_secs(i as u64)).unwrap();
        l["sessionId"] = json!(id);
        l["timestamp"] = json!(t.to_string());
        b.extend(serde_json::to_vec(&l).unwrap());
        b.push(b'\n');
    }
    std::fs::write(dir.join(format!("{id}.jsonl")), b).unwrap();
}

/// `gitCheckout`: dir made a git checkout with remote origin url ("" none).
fn git_checkout(dir: &Path, url: &str) {
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    let mut cfg = "[core]\n\trepositoryformatversion = 0\n".to_string();
    if !url.is_empty() {
        cfg += &format!(
            "[remote \"upstream\"]\n\turl = https://github.com/someone/else.git\n[remote \"origin\"]\n\turl = {url}\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n"
        );
    }
    std::fs::write(dir.join(".git/config"), cfg).unwrap();
}

fn conversation_lines() -> Vec<Value> {
    vec![
        json!({"type": "user", "message": {"role": "user", "content": "看一下测试为什么挂"}}),
        json!({"type": "user", "isMeta": true, "message": {"role": "user", "content": "<local-command-caveat>x</local-command-caveat>"}}),
        json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "thinking", "thinking": "hm"}]}}),
        json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "go test ./..."}}]}}),
        json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "FAIL x", "is_error": true}]}}),
        json!({"type": "assistant", "isSidechain": true, "message": {"role": "assistant", "content": [{"type": "text", "text": "a subagent's"}]}}),
        json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": "缺了一个夹具。"}]}}),
        json!({"type": "api-request", "message": {}}),
        json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": "<system-reminder>r</system-reminder>"}, {"type": "text", "text": "补上"}]}}),
    ]
}

fn describe_events(evs: &[SessionEvent]) -> String {
    let mut out = Vec::new();
    for e in evs {
        match &e.kind {
            Some(Kind::UserMessage(m)) => out.push(format!("user: {}", m.text)),
            Some(Kind::AgentMessage(m)) => out.push(format!("claude: {}", m.text)),
            Some(Kind::ToolCall(c)) => out.push(format!("tool: {} {}", c.name, c.summary)),
            Some(Kind::ToolResult(r)) => out.push(format!("result: {} {}", r.summary, r.is_error)),
            _ => {}
        }
    }
    out.join("; ")
}

fn listed_claude(p: &Places, skip: Skip<'_>) -> String {
    list(p, skip)
        .iter()
        .map(|s| [s.session_id.as_str(), &s.title, &s.repo, &s.archived.to_string(), &s.status, &s.error].join(" | "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `TestClaudeSessionsInstallerLayout`: the classic installer's app on
/// Windows (%APPDATA%\Claude, two accounts), Claude Code's config moved
/// with CLAUDE_CONFIG_DIR, the folder a git worktree whose repository's
/// origin is on GitHub over SSH; a session archived in the app's index
/// file, one deleted, one listed under both accounts, one with no
/// transcript on this machine, and one Aide started (skipped).
#[test]
fn claude_sessions_installer_layout() {
    let (app_data, local) = (tmp(), tmp());
    let config_root = tmp();
    let config = config_root.path().join("claude config");
    let idx = app_data.path().join("Claude").join("claude-code-sessions");
    let (a1, a2) = (idx.join("acct-1").join("org-1"), idx.join("acct-2").join("org-9"));

    let src = tmp();
    let repo = src.path().join("src").join("app");
    git_checkout(&repo, "git@github.com:octo/app.git");
    let wt_root = tmp();
    let wt = wt_root.path().join("wt").join("feature");
    std::fs::create_dir_all(repo.join(".git/worktrees/feature")).unwrap();
    std::fs::write(repo.join(".git/worktrees/feature/commondir"), "../..\n").unwrap();
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(wt.join(".git"), format!("gitdir: {}\n", s(&repo.join(".git/worktrees/feature")))).unwrap();
    let sub = wt.join("pkg").join("x"); // a folder inside it
    std::fs::create_dir_all(&sub).unwrap();
    let (sub_s, repo_s) = (s(&sub), s(&repo));

    write_record(
        &a1,
        json!({"sessionId": "local_aaa", "cliSessionId": "cli-aaa", "title": "修测试", "cwd": sub_s, "createdAt": ms(0), "lastActivityAt": ms(3600),
            "model": "claude-opus-5-5", "postTurnSummary": {"status_category": "blocked"}}),
    );
    write_record(
        &a1,
        json!({"sessionId": "local_old", "cliSessionId": "cli-old", "title": "旧的", "cwd": repo_s, "createdAt": ms(-3600), "lastActivityAt": ms(-60)}),
    );
    std::fs::write(a1.join("archived-sessions.idx"), r#"{"v":1,"archived":["local_old"]}"#).unwrap();
    write_record(
        &a1,
        json!({"sessionId": "local_gone", "cliSessionId": "cli-gone", "title": "删了", "cwd": repo_s, "createdAt": ms(0), "lastActivityAt": ms(0)}),
    );
    std::fs::write(a1.join("deleted_gone"), "1763110800000").unwrap();
    write_record(
        &a1,
        json!({"sessionId": "local_aide", "cliSessionId": "cli-aide", "title": "demo · Aide · x", "cwd": repo_s, "createdAt": ms(0), "lastActivityAt": ms(7200)}),
    );
    // The same session under the other account, older: listed once, as
    // the newer says.
    write_record(
        &a2,
        json!({"sessionId": "local_aaa", "cliSessionId": "cli-aaa", "title": "old title", "cwd": sub_s, "createdAt": ms(0), "lastActivityAt": ms(60)}),
    );
    write_record(
        &a2,
        json!({"sessionId": "local_far", "cliSessionId": "cli-far", "title": "别的电脑上的", "cwd": "/nowhere", "createdAt": ms(-3 * 3600), "lastActivityAt": ms(-2 * 3600)}),
    );

    write_transcript(&config, "-src-app-wt-feature", "cli-aaa", &conversation_lines());
    write_transcript(
        &config,
        "-src-app",
        "cli-old",
        &[json!({"type": "user", "message": {"role": "user", "content": "hi"}})],
    );

    let p = places_for(&[
        format!("APPDATA={}", s(app_data.path())),
        format!("LOCALAPPDATA={}", s(local.path())),
        format!("CLAUDE_CONFIG_DIR={}", s(&config)),
    ]);
    assert!(p.indexes == [s(&idx)] && p.config == s(&config), "places: {p:?}");
    let skip_aide = |cli: &str, _: &str| cli == "cli-aide";
    let skip: Skip<'_> = Some(&skip_aide);
    let want = "local_aaa | 修测试 | octo/app | false | blocked | \n\
                local_old | 旧的 | octo/app | true |  | \n\
                local_far | 别的电脑上的 |  | false |  | no Claude Code transcript of it on this machine";
    assert_eq!(listed_claude(&p, skip), want);
    let (sess, evs) = read(&p, "local_aaa", skip).expect("listed");
    assert_eq!(sess.title, "修测试");
    assert_eq!(
        describe_events(&evs),
        r#"user: 看一下测试为什么挂; tool: Bash {"command":"go test ./..."}; result: FAIL x true; claude: 缺了一个夹具。; user: 补上"#
    );
    for w in evs.windows(2) {
        assert!(w[1].seq > w[0].seq, "seq not increasing: {} then {}", w[0].seq, w[1].seq);
    }
    assert!(evs[0].ts.as_option().is_some(), "a time");
    assert!(read(&p, "local_aide", skip).is_none(), "Aide's own");
    assert!(read(&p, "local_gone", skip).is_none(), "deleted");
}

/// `TestClaudeSessionsMSIXRedirectedLayout`: an MSIX app whose data is
/// redirected into its package (Packages\Claude_<id>\LocalCache\Roaming\
/// Claude), Claude Code's config in the default ~/.claude, a folder that
/// is no git checkout, and one whose checkout has no origin (identity left
/// empty, never guessed).
#[test]
fn claude_sessions_msix_redirected_layout() {
    let (app_data, local) = (tmp(), tmp());
    let idx = local.path().join("Packages/Claude_zz9/LocalCache/Roaming/Claude/claude-code-sessions");
    let dir = idx.join("u").join("w");
    let (r1, r2) = (tmp(), tmp());
    let (plain, no_origin) = (r1.path().join("笔记"), r2.path().join("proj"));
    std::fs::create_dir_all(&plain).unwrap();
    git_checkout(&no_origin, "");
    let t0 = ms(0);
    write_record(
        &dir,
        json!({"sessionId": "local_1", "cliSessionId": "c1", "title": "整理笔记", "cwd": s(&plain), "createdAt": t0, "lastActivityAt": t0, "isArchived": true}),
    );
    write_record(
        &dir,
        json!({"sessionId": "local_2", "cliSessionId": "c2", "title": "无 origin", "originCwd": s(&no_origin), "createdAt": t0}),
    );
    // Claude Code's config as places_for finds it without
    // CLAUDE_CONFIG_DIR: this process's home's .claude, given here.
    let config = tmp();
    write_transcript(config.path(), "D------", "c1", &conversation_lines()[..1]);
    write_transcript(config.path(), "x", "c2", &conversation_lines()[..1]);

    let found = places_for(&[format!("APPDATA={}", s(app_data.path())), format!("LOCALAPPDATA={}", s(local.path()))]);
    assert_eq!(found.indexes.iter().map(PathBuf::from).collect::<Vec<_>>(), [idx]);
    assert_eq!(found.config, s(&PathBuf::from(UserDirs::from_env().home).join(".claude")));
    let p = Places { indexes: found.indexes, config: s(config.path()) };
    assert_eq!(listed_claude(&p, None), "local_1 | 整理笔记 |  | true |  | \nlocal_2 | 无 origin |  | false |  | ");
    let (sess, evs) = read(&p, "c2", None).expect("read by Claude Code's id");
    assert!(sess.cwd == s(&no_origin) && describe_events(&evs) == "user: 看一下测试为什么挂", "{sess:?}");
    // No app at all: nothing, and no index read.
    let p = places_for(&[format!("APPDATA={}", s(tmp().path())), format!("LOCALAPPDATA={}", s(tmp().path()))]);
    assert!(p.indexes.is_empty() && list(&p, None).is_empty(), "no app: {p:?}");
}

/// `TestGithubRepo`.
#[test]
fn github_repo_of_remotes() {
    for (url, want) in [
        ("https://github.com/octo/app.git", "octo/app"),
        ("https://github.com/octo/app", "octo/app"),
        ("https://x-access-token:abc@github.com/o/r/", "o/r"),
        ("git@github.com:octo/my.app.git", "octo/my.app"),
        ("ssh://git@github.com/octo/app.git", "octo/app"),
        ("ssh://git@github.com:443/octo/app.git", "octo/app"),
        ("git://github.com/octo/app", "octo/app"),
        ("https://gitlab.com/octo/app.git", ""),
        ("https://github.com.evil.example/octo/app", ""),
        ("https://github.com/octo/app/tree/main", ""),
        ("", ""),
        ("/srv/git/app.git", ""),
    ] {
        assert_eq!(github_repo(url), want, "{url:?}");
    }
}

/// `transcriptLines`: n turns of a long session: the owner's prompt, a
/// reply with a tool call, and its result (result bytes long).
fn transcript_lines(from: usize, n: usize, result: usize) -> Vec<u8> {
    let mut b = Vec::new();
    let mut line = |v: Value| {
        b.extend(serde_json::to_vec(&v).unwrap());
        b.push(b'\n');
    };
    let t0 = "2026-12-01T00:00:00Z".parse::<jiff::Timestamp>().unwrap();
    for i in from..from + n {
        let ts = (t0 + jiff::SignedDuration::from_secs(i as i64)).to_string();
        let id = format!("t{i}");
        line(json!({"type": "user", "timestamp": ts, "message": {"role": "user", "content": format!("step {i}")}}));
        line(json!({"type": "assistant", "timestamp": ts, "message": {"role": "assistant", "content": [
            {"type": "text", "text": format!("running step {i}")},
            {"type": "tool_use", "id": id, "name": "Bash", "input": {"command": "go test ./..."}}]}}));
        line(json!({"type": "user", "timestamp": ts, "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": id, "content": "o".repeat(result)}]}}));
    }
    b
}

/// `fresh`: path read with nothing kept: as every read did before 工单 #246.
fn fresh(path: &str) -> Vec<SessionEvent> {
    forget_transcript(path);
    read_transcript(path).unwrap()
}

/// `TestTranscriptReadKept` (工单 #246): a transcript read again unchanged,
/// or grown, reads as a fresh read of it does (a line still being written
/// shown once whole) and one replaced or cut is read whole again; what a
/// caller does with the events it got never changes what is kept.
#[test]
fn transcript_read_kept() {
    use std::io::Write;
    let d = tmp();
    let path = s(&d.path().join("s.jsonl"));
    std::fs::write(&path, transcript_lines(0, 3, 10)).unwrap();
    let read = || read_transcript(&path).unwrap();
    let first = read();
    assert_eq!(first, fresh(&path), "first");
    let mut first = read();
    first.clear(); // the caller's own
    assert_eq!(read(), fresh(&path), "unchanged");

    let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    let more = transcript_lines(3, 1, 10);
    let cut = more.len() - 7;
    f.write_all(&more[..cut]).unwrap(); // its last line half written
    assert_eq!(read(), fresh(&path), "half a line");
    f.write_all(&more[cut..]).unwrap();
    drop(f);
    let grown = read();
    assert_eq!(grown, fresh(&path), "grown");
    assert_eq!(grown.len(), 4 * 4);

    // Rewritten, the same size: from the start (its end differs).
    let b = std::fs::read_to_string(&path).unwrap().replacen("step 0", "step 9", 1);
    let mut b = b.into_bytes();
    b.truncate(b.len() - 30);
    b.extend("x".repeat(29).bytes());
    b.push(b'\n');
    std::fs::write(&path, &b).unwrap();
    let later = std::fs::File::options().write(true).open(&path).unwrap();
    later.set_modified(SystemTime::now() + Duration::from_secs(2)).unwrap();
    drop(later);
    assert_eq!(read(), fresh(&path), "rewritten");
    // Cut short, then replaced by another file.
    std::fs::write(&path, transcript_lines(0, 1, 10)).unwrap();
    assert_eq!(read(), fresh(&path), "cut");
    let other = format!("{path}.new");
    std::fs::write(&other, transcript_lines(5, 2, 10)).unwrap();
    std::fs::rename(&other, &path).unwrap();
    assert_eq!(read(), fresh(&path), "replaced");
}
