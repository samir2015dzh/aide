//! What a machine offers the owner's devices while they set it
//! up from afar (docs/onboarding.md §5.5): the repositories to make
//! projects of, the folders to browse for one, and a test of each coding
//! agent.

use std::collections::BTreeSet;
use std::path::{MAIN_SEPARATOR, Path};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use aide_proto::aide::machine::v1::{Folder, ListFoldersResponse, Repo, TestAgentResponse};
use aide_proto::aide::session::v1::FailureKind;
use aide_provider::{Decision, EventKind, Failure, Gate, StartSpec};
use buffa::MessageField;
use buffa_types::google::protobuf::Timestamp;
use connectrpc::ErrorCode;

use crate::audit::AuditRecord;
use crate::roots::check_roots;
use crate::{Machine, Result, cerr, plain};

/// Levels under the home folder searched.
const REPO_DEPTH: usize = 3;
/// Repositories listed at most.
const REPO_LIMIT: usize = 100;
/// Folders in one folder listed at most.
const FOLDER_LIMIT: usize = 500;
/// Branches of a repository listed at most.
const BRANCH_LIMIT: usize = 200;

/// `repoSkip`: folders never searched: dependencies, caches and builds.
const REPO_SKIP: [&str; 9] = ["node_modules", "vendor", "dist", "build", "target", "venv", "__pycache__", "go", "snap"];

/// `protectedOnMac`: the folders macOS asks the person before an app reads:
/// searching them would put a prompt on a screen nobody may be watching.
const PROTECTED_ON_MAC: [&str; 9] =
    ["Desktop", "Documents", "Downloads", "Library", "Movies", "Music", "Pictures", "Public", "Applications"];

fn protected(name: &str) -> bool {
    cfg!(target_os = "macos") && PROTECTED_ON_MAC.contains(&name)
}

fn home() -> Option<String> {
    crate::roots::home_dir().filter(|h| !h.is_empty())
}

/// `FindRepos`: the git repositories under the home folder, newest commit
/// first, as "~/…" paths; with workspace roots, those in them. It reads
/// only directory entries and the .git files that tell the branch and the
/// last commit.
pub(crate) fn find_repos(roots: &[String]) -> Vec<Repo> {
    home().map(|h| find_repos_in(&h, roots)).unwrap_or_default()
}

/// `FindRepos` with home the home folder.
pub(crate) fn find_repos_in(home: &str, roots: &[String]) -> Vec<Repo> {
    let mut repos = Vec::new();
    fn walk(home: &str, roots: &[String], dir: &Path, depth: usize, repos: &mut Vec<Repo>) {
        if repos.len() >= REPO_LIMIT {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            if !e.file_type().is_ok_and(|t| t.is_dir()) || name.starts_with('.') || REPO_SKIP.contains(&name.as_str()) {
                continue;
            }
            if depth == 1 && protected(&name) {
                continue;
            }
            let path = e.path();
            if let Some(r) = repo_at(home, &path) {
                if check_roots(roots, &path.to_string_lossy()).is_ok() {
                    repos.push(r);
                }
                continue;
            }
            if depth < REPO_DEPTH {
                walk(home, roots, &path, depth + 1, repos);
            }
        }
    }
    walk(home, roots, Path::new(home), 1, &mut repos);
    let key = |r: &Repo| aide_session::sessionlist::ts_key(&r.last_commit);
    repos.sort_by_key(|a| std::cmp::Reverse(key(a)));
    repos
}

/// `repoAt`: the repository at path, None if it is none.
fn repo_at(home: &str, path: &Path) -> Option<Repo> {
    let git = path.join(".git");
    if !std::fs::metadata(&git).is_ok_and(|m| m.is_dir()) {
        return None;
    }
    let p = path.to_string_lossy();
    let mut r = Repo { path: format!("~{}", p.strip_prefix(home).unwrap_or(&p)), ..Default::default() };
    if let Ok(head) = std::fs::read_to_string(git.join("HEAD")) {
        let h = head.trim();
        r.branch = h.strip_prefix("ref: refs/heads/").unwrap_or(h).to_string();
        if r.branch.len() == 40 {
            r.branch.truncate(7); // detached
        }
    }
    for f in ["logs/HEAD", "index", "HEAD"] {
        if let Ok(t) = std::fs::metadata(git.join(f)).and_then(|m| m.modified()) {
            r.last_commit = MessageField::some(Timestamp::from(t));
            break;
        }
    }
    Some(r)
}

/// `ListFolders`: the folders in one folder for Add a Project's folder
/// browser, each with whether it is a git repository. path is "~/…", "~"
/// (or empty) or a full path. It doesn't look into the folders macOS
/// protects. With workspace roots it lists only folders in them, and an
/// empty path is the first root when the home folder is outside them.
pub(crate) fn list_folders(roots: &[String], path: &str, hidden: bool) -> Result<ListFoldersResponse> {
    let home = home().ok_or_else(|| plain("$HOME is not defined"))?;
    list_folders_in(&home, roots, path, hidden)
}

/// `ListFolders` with home the home folder.
pub(crate) fn list_folders_in(home: &str, roots: &[String], path: &str, hidden: bool) -> Result<ListFoldersResponse> {
    let home = home.to_string();
    let dir = if path.is_empty() && check_roots(roots, &home).is_err() && !roots[0].is_empty() {
        roots[0].clone()
    } else if path.is_empty() || path == "~" {
        home.clone()
    } else if let Some(rest) = path.strip_prefix("~/") {
        Path::new(&home).join(rest).to_string_lossy().into_owned()
    } else if !Path::new(path).is_absolute() {
        return Err(cerr(ErrorCode::InvalidArgument, format!("{path:?} is not a full path")));
    } else {
        path.to_string()
    };
    let dir = aide_base::paths::clean(&dir);
    if std::fs::metadata(&dir).is_ok() {
        check_roots(roots, &dir)?;
    }
    let rd = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(cerr(ErrorCode::NotFound, format!("no folder {path}")));
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(cerr(ErrorCode::PermissionDenied, format!("not allowed to read {path}")));
        }
        Err(e) => return Err(plain(format!("open {dir}: {e}"))),
    };
    let mut res = ListFoldersResponse { path: home_path(&home, &dir), full_path: dir.clone(), ..Default::default() };
    if let Ok(real) = aide_base::paths::real(&dir) {
        res.full_path = real.to_string_lossy().into_owned();
    }
    if let Some(r) = repo_at(&home, Path::new(&dir)) {
        res.repo = true;
        res.branch = r.branch;
        res.branches = repo_branches(Path::new(&dir));
    }
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let p = e.path();
        let ft = e.file_type().ok();
        let mut is_dir = ft.is_some_and(|t| t.is_dir());
        if ft.is_some_and(|t| t.is_symlink()) {
            // Not one leading out.
            is_dir =
                std::fs::metadata(&p).is_ok_and(|m| m.is_dir()) && check_roots(roots, &p.to_string_lossy()).is_ok();
        }
        if !is_dir {
            res.files += 1;
            continue;
        }
        if !hidden && name.starts_with('.') || res.folders.len() >= FOLDER_LIMIT {
            continue;
        }
        let ps = p.to_string_lossy();
        let mut f = Folder {
            name: name.clone(),
            path: home_path(&home, &ps),
            protected: dir == home && protected(&name),
            ..Default::default()
        };
        if !f.protected
            && let Some(r) = repo_at(&home, &p)
        {
            f.repo = true;
            f.branch = r.branch;
        }
        res.folders.push(f);
    }
    // As Finder sorts them: case aside.
    res.folders.sort_by_key(|a| a.name.to_lowercase());
    Ok(res)
}

/// `homePath`: a path as the person writes it: "~/app" under the home
/// folder.
fn home_path(home: &str, path: &str) -> String {
    if path == home {
        return "~".into();
    }
    match path.strip_prefix(&format!("{home}{MAIN_SEPARATOR}")) {
        Some(rel) => format!("~/{}", rel.replace('\\', "/")),
        None => path.to_string(),
    }
}

/// `repoBranches`: a repository's local branches by name, from its refs and
/// packed-refs: no git process.
fn repo_branches(repo: &Path) -> Vec<String> {
    let git = repo.join(".git");
    let mut names = BTreeSet::new();
    let heads = git.join("refs").join("heads");
    fn walk(base: &Path, dir: &Path, names: &mut BTreeSet<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                walk(base, &p, names);
            } else if let Ok(rel) = p.strip_prefix(base) {
                names.insert(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    walk(&heads, &heads, &mut names);
    if let Ok(b) = std::fs::read_to_string(git.join("packed-refs")) {
        for line in b.split('\n') {
            if let Some((_, r)) = line.trim().split_once(' ')
                && let Some(name) = r.strip_prefix("refs/heads/")
            {
                names.insert(name.to_string());
            }
        }
    }
    names.into_iter().take(BRANCH_LIMIT).collect()
}

/// `testPrompt`: the turn Test runs: short, no tools, one word back.
const TEST_PROMPT: &str = "Reply with the single word ready, and nothing else. Use no tools.";

/// `testTimeout`: bounds a test turn, sign-in prompts and slow starts
/// included.
const TEST_TIMEOUT: Duration = Duration::from_secs(90);

/// `notSignedInReply`: an agent's reply saying it is not signed in.
pub(crate) static NOT_SIGNED_IN_REPLY: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?i)not logged in|please run /login|invalid api key").unwrap());

fn answer(reply: impl Into<String>, start: Instant, ok: bool) -> TestAgentResponse {
    TestAgentResponse { ok, reply: reply.into(), millis: start.elapsed().as_millis() as u32, ..Default::default() }
}

impl Machine {
    /// `TestAgent`: runs one short turn of a coding agent in a scratch
    /// folder and reports its answer: proof that it is installed and
    /// signed in. Nothing is kept and no tool may run.
    pub(crate) async fn test_agent(&self, name: &str) -> Result<TestAgentResponse> {
        let Some(p) = self.provider(name) else {
            return Err(cerr(ErrorCode::NotFound, format!("no coding agent {name:?} here")));
        };
        let dir = ScratchDir::new()?;
        let work = dir.0.to_string_lossy().into_owned();
        let tmp = dir.0.join("tmp");
        let _ = std::fs::create_dir(&tmp);
        let tmp = tmp.to_string_lossy().into_owned();
        let start = Instant::now();
        self.audit_log(AuditRecord { kind: "test".into(), subject: name.into(), ..Default::default() });
        // With the active account's folder (工单 #191): its sign-in is the
        // one tried.
        let account = self.active_account(name);
        let acct = match self.account_env(name, &account) {
            Ok(a) => a,
            Err(e) => return Ok(answer(e.to_string(), start, false)),
        };
        let _hold = acct.hold;
        let mut env = aide_proc::shellenv::env(&tmp);
        env.extend(acct.env);
        let spec = StartSpec {
            work_dir: work,
            temp_dir: tmp,
            prompt: TEST_PROMPT.into(),
            env,
            gate: Some(Gate::new(|_| Decision::deny("a test turn uses no tools"))),
            ..Default::default()
        };
        let run = async {
            let started = match p.start(spec).await {
                Ok(s) => s,
                Err(e) => {
                    self.test_saw_sign_in(
                        name,
                        &account,
                        &aide_provider::failure_of(&e, FailureKind::FAILURE_KIND_UNKNOWN),
                    );
                    return answer(e.to_string(), start, false);
                }
            };
            let sess = started.session;
            let mut events = started.events;
            let done = sess.done();
            tokio::pin! { let done = done.wait(); }
            let mut reply = String::new();
            let res = loop {
                tokio::select! {
                    _ = &mut done => {
                        let why = match sess.err() {
                            Some(e) if !e.text().contains("file already closed") => e.to_string(),
                            _ => "it stopped before answering".to_string(),
                        };
                        break answer(why, start, false);
                    }
                    e = events.recv() => {
                        let Some(e) = e else { continue };
                        match e.kind {
                            EventKind::AgentMessage => reply = e.text.trim().to_string(),
                            EventKind::Error => {
                                self.test_saw_sign_in(name, &account, &event_failure(&e));
                                break answer(e.text, start, false);
                            }
                            EventKind::TurnCompleted => {
                                if reply.is_empty() {
                                    reply = e.text.trim().to_string();
                                }
                                // Claude Code answers "Not logged in · Please
                                // run /login" as a message: that is no answer
                                // (工单 #44).
                                let signed_out = NOT_SIGNED_IN_REPLY.is_match(&reply);
                                let ok = !e.is_error && !reply.is_empty() && !signed_out;
                                if ok {
                                    self.session_signed_in(name, &account, true, "");
                                } else if signed_out {
                                    self.session_signed_in(name, &account, false, &reply);
                                } else if e.is_error {
                                    self.test_saw_sign_in(name, &account, &event_failure(&e));
                                }
                                break answer(reply, start, ok);
                            }
                            _ => {}
                        }
                    }
                }
            };
            let _ = sess.close().await;
            res
        };
        Ok(tokio::time::timeout(TEST_TIMEOUT, run).await.unwrap_or_else(|_| answer("no answer in time", start, false)))
    }

    /// `testSawSignIn`: what a failed test turn showed of the agent's
    /// sign-in (工单 #180): one that failed "not logged in" is signed out.
    fn test_saw_sign_in(&self, name: &str, account: &str, f: &Failure) {
        if f.kind == FailureKind::FAILURE_KIND_AUTH {
            self.session_signed_in(name, account, false, &f.message);
        }
    }
}

/// Go's `os.MkdirTemp("", "aide-test-")`, removed when dropped.
pub(crate) struct ScratchDir(pub(crate) std::path::PathBuf);

impl ScratchDir {
    pub(crate) fn new() -> Result<ScratchDir> {
        let p = std::env::temp_dir().join(format!("aide-test-{}", crate::sessions::new_ulid()));
        std::fs::create_dir(&p).map_err(|e| plain(format!("mkdir {}: {e}", p.display())))?;
        Ok(ScratchDir(p))
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `eventFailure`: why an error or failed turn ended: its own failure, else
/// its text classified.
fn event_failure(e: &aide_provider::Event) -> Failure {
    e.failure.clone().unwrap_or_else(|| Failure {
        kind: aide_provider::classify(&e.text),
        message: e.text.clone(),
        http_status: 0,
        retry_after: Duration::ZERO,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_paths() {
        assert_eq!(home_path("/h", "/h"), "~");
        let native = |p: &str| p.replace('/', std::path::MAIN_SEPARATOR_STR);
        assert_eq!(home_path(&native("/h"), &native("/h/app/x")), "~/app/x");
        assert_eq!(home_path("/h", "/hx/app"), "/hx/app");
    }

    #[test]
    fn branches_from_refs_and_packed() {
        let d = tempfile::tempdir().unwrap();
        let git = d.path().join(".git");
        std::fs::create_dir_all(git.join("refs/heads/feat")).unwrap();
        std::fs::write(git.join("refs/heads/main"), "x").unwrap();
        std::fs::write(git.join("refs/heads/feat/a"), "x").unwrap();
        std::fs::write(git.join("packed-refs"), "# pack\nabc refs/heads/old\nabc refs/tags/v1\n").unwrap();
        assert_eq!(repo_branches(d.path()), ["feat/a", "main", "old"]);
    }

    #[test]
    fn repo_at_reads_branch() {
        let d = tempfile::tempdir().unwrap();
        let git = d.path().join("r/.git");
        std::fs::create_dir_all(&git).unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/dev\n").unwrap();
        let home = d.path().to_string_lossy();
        let r = repo_at(&home, &d.path().join("r")).unwrap();
        assert_eq!((r.path, r.branch.as_str()), (format!("~{}r", std::path::MAIN_SEPARATOR), "dev"));
        assert!(r.last_commit.is_set());
        std::fs::write(git.join("HEAD"), "0123456789012345678901234567890123456789").unwrap();
        assert_eq!(repo_at(&home, &d.path().join("r")).unwrap().branch, "0123456");
        assert!(repo_at(&home, d.path()).is_none());
    }

    /// TestListFolders: a folder's folders (hidden ones left out, a link
    /// to a folder kept, case aside), whether each is a repository and on
    /// which branch; inside one its local branches.
    #[cfg(unix)]
    #[test]
    fn list_folders() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().to_path_buf();
        let home = root.to_string_lossy().into_owned();
        let write = |rel: &str, content: &str| {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, content).unwrap();
        };
        write("code/app/.git/HEAD", "ref: refs/heads/feat/x\n");
        write("code/app/.git/refs/heads/main", "0\n");
        write("code/app/.git/refs/heads/feat/x", "0\n");
        write(
            "code/app/.git/packed-refs",
            "# pack-refs with: peeled\n0 refs/heads/old\n0 refs/tags/v1\n0 refs/remotes/origin/main\n",
        );
        write("code/app/main.go", "package main\n");
        write("code/Notes/a.md", "");
        write("code/.cache/x", "");
        write("code/readme.txt", "");
        std::os::unix::fs::symlink(root.join("code/Notes"), root.join("code/linked")).unwrap();
        std::os::unix::fs::symlink(root.join("code/readme.txt"), root.join("code/file-link")).unwrap();
        write("Documents/thesis/.git/HEAD", "ref: refs/heads/main\n");

        let res = list_folders_in(&home, &[], "~/code", false).unwrap();
        assert_eq!((res.path.as_str(), res.repo, res.files), ("~/code", false, 2));
        let names: Vec<&str> = res.folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["app", "linked", "Notes"]);
        let app = &res.folders[0];
        assert_eq!((app.path.as_str(), app.repo, app.branch.as_str()), ("~/code/app", true, "feat/x"));
        assert!(!res.folders[2].repo, "Notes is no repository");

        let with_hidden = list_folders_in(&home, &[], "~/code", true).unwrap();
        assert_eq!(with_hidden.folders.len(), 4);
        assert_eq!(with_hidden.folders[0].name, ".cache");

        let repo = list_folders_in(&home, &[], &root.join("code/app").to_string_lossy(), false).unwrap();
        let real = aide_base::paths::real(root.join("code/app")).unwrap();
        assert_eq!(repo.path, "~/code/app");
        assert_eq!(repo.full_path, real.to_string_lossy());
        assert!(repo.repo && repo.branch == "feat/x" && repo.files == 1, "{repo:?}");
        assert_eq!(repo.branches, ["feat/x", "main", "old"]);

        let top = list_folders_in(&home, &[], "", false).unwrap();
        assert_eq!(top.path, "~");
        for f in &top.folders {
            if f.name == "Documents" {
                assert!(f.protected == cfg!(target_os = "macos") && !f.repo, "{f:?}");
            }
        }
        assert_eq!(list_folders_in(&home, &[], "~/nowhere", false).unwrap_err().code, ErrorCode::NotFound);
        assert_eq!(list_folders_in(&home, &[], "code", false).unwrap_err().code, ErrorCode::InvalidArgument);
    }

    /// TestNotSignedInReply (工单 #44).
    #[test]
    fn not_signed_in_reply() {
        for r in ["Not logged in · Please run /login", "Invalid API key · Please run /login"] {
            assert!(NOT_SIGNED_IN_REPLY.is_match(r), "{r:?} passed as an answer");
        }
        assert!(!NOT_SIGNED_IN_REPLY.is_match("Hello from the test folder."));
    }
}
