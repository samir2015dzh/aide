//! A session's git worktree, made from its
//! project's repository on a branch of its own (aide/<session>), committed
//! at each turn's end (a snapshot), and removed, restored, reset and read
//! as archive, unarchive, rollback and the diff need; and the git helper
//! every git command of the machine goes through: Go's options, its
//! environment, its semaphore and its timeouts. Also a session's git work
//! (remoteBranch, syncClone, fetchRepo), whose remote commands run in the
//! login shell's environment.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use aide_proto::aide::session::v1::{DiffStat, FailureKind};
use connectrpc::ErrorCode;
use tokio_util::sync::CancellationToken;

use crate::metrics::M;
use crate::sessions::{Live, Sessions};
use crate::{Error, Result, cerr, plain};

/// `gitOptions`: every git command runs without the repository's hooks,
/// signing, or background maintenance (a commit in a worktree is Aide's
/// snapshot, not the owner's).
pub(crate) const GIT_OPTIONS: [&str; 8] =
    ["-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "-c", "gc.auto=0", "-c", "maintenance.auto=false"];

/// `git`'s limit on a local command.
const GIT_TIMEOUT: Duration = Duration::from_secs(120);

/// `remoteTimeout`: how long a fetch, push or ls-remote may go without an
/// answer.
pub(crate) const REMOTE_TIMEOUT: Duration = Duration::from_secs(120);

/// `sessionBranchPrefix`: a session's branch is aide/<session>.
pub(crate) const SESSION_BRANCH_PREFIX: &str = "aide/";

/// What a git command is run under: Go's context, a cancellation and a
/// deadline, either of which ends a wait for the semaphore and kills a
/// running git; and the extra environment (`withGitEnv`).
#[derive(Clone, Default)]
pub(crate) struct Ctx {
    token: Option<CancellationToken>,
    deadline: Option<tokio::time::Instant>,
    env: Vec<String>,
}

impl Ctx {
    /// `context.Background()`.
    pub(crate) fn none() -> Ctx {
        Ctx::default()
    }

    /// Done when token is cancelled.
    pub(crate) fn with_token(token: &CancellationToken) -> Ctx {
        Ctx { token: Some(token.clone()), ..Default::default() }
    }

    /// `context.WithTimeout`.
    pub(crate) fn timeout(&self, d: Duration) -> Ctx {
        let at = tokio::time::Instant::now() + d;
        let mut c = self.clone();
        c.deadline = Some(c.deadline.map_or(at, |x| x.min(at)));
        c
    }

    /// `context.WithoutCancel`: the same environment, never done.
    pub(crate) fn without_cancel(&self) -> Ctx {
        Ctx { env: self.env.clone(), ..Default::default() }
    }

    /// `withGitEnv`: git commands under it also get env.
    pub(crate) fn with_env(&self, env: &[String]) -> Ctx {
        let mut c = self.clone();
        c.env.extend(env.iter().cloned());
        c
    }

    /// `ctx.Err()`: why it is done, if it is.
    pub(crate) fn err(&self) -> Option<&'static str> {
        if self.token.as_ref().is_some_and(|t| t.is_cancelled()) {
            return Some("context canceled");
        }
        if self.deadline.is_some_and(|d| tokio::time::Instant::now() >= d) {
            return Some("context deadline exceeded");
        }
        None
    }

    /// `<-ctx.Done()`: why, once it is done (never, for one that cannot be).
    pub(crate) async fn done(&self) -> &'static str {
        let cancelled = async {
            match &self.token {
                Some(t) => t.cancelled().await,
                None => std::future::pending().await,
            }
        };
        let expired = async {
            match self.deadline {
                Some(d) => tokio::time::sleep_until(d).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = cancelled => "context canceled",
            _ = expired => "context deadline exceeded",
        }
    }
}

/// What a failed git command says: its error as Go words it, its exit
/// code (None: it did not run or was stopped), and what it printed.
#[derive(Clone, Debug, Default)]
pub(crate) struct GitErr {
    pub(crate) text: String,
    pub(crate) code: Option<i64>,
    pub(crate) out: String,
}

impl std::fmt::Display for GitErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl From<GitErr> for Error {
    fn from(e: GitErr) -> Error {
        plain(e.text)
    }
}

/// `gitSem`: bounds concurrent git processes: beyond the core count they
/// only thrash the CPU and slow the daemon's own calls.
static GIT_SEM: LazyLock<tokio::sync::Semaphore> = LazyLock::new(|| tokio::sync::Semaphore::new(git_slots()));

fn git_slots() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).max(2)
}

/// Every git process slot, taken until dropped (a test's own).
#[cfg(test)]
pub(crate) async fn all_git_slots() -> tokio::sync::SemaphorePermit<'static> {
    GIT_SEM.acquire_many(git_slots() as u32).await.unwrap()
}

/// `gitBin`: git in its exec path, saving the wrapper some systems put on
/// PATH; "git" when there is none.
static GIT_BIN: LazyLock<String> = LazyLock::new(|| {
    let out = std::process::Command::new("git")
        .arg("--exec-path")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    let Some(out) = out.ok().filter(|o| o.status.success()) else { return "git".into() };
    let p = Path::new(String::from_utf8_lossy(&out.stdout).trim()).join("git");
    if executable(&p) { p.to_string_lossy().into_owned() } else { "git".into() }
});

#[cfg(unix)]
fn executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(p).is_ok_and(|m| !m.is_dir() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| !m.is_dir())
}

/// A test's stand-in for git (Go's tests replace gitBin).
#[cfg(test)]
pub(crate) static GIT_BIN_FOR_TEST: Mutex<Option<String>> = Mutex::new(None);

pub(crate) fn git_bin() -> String {
    #[cfg(test)]
    if let Some(b) = GIT_BIN_FOR_TEST.lock().unwrap().clone() {
        return b;
    }
    GIT_BIN.clone()
}

/// This process's environment.
fn os_environ() -> Vec<String> {
    std::env::vars_os().map(|(k, v)| format!("{}={}", k.to_string_lossy(), v.to_string_lossy())).collect()
}

/// More environment for a test's git (Go's tests set the process's).
#[cfg(test)]
pub(crate) static GIT_ENV_FOR_TEST: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// `gitEnviron`: env, the context's, and git asking nobody anything nor
/// taking optional locks (a status beside a running commit).
fn git_environ(ctx: &Ctx, mut env: Vec<String>) -> Vec<String> {
    env.extend(ctx.env.iter().cloned());
    env.push("GIT_TERMINAL_PROMPT=0".into());
    env.push("GIT_OPTIONAL_LOCKS=0".into());
    #[cfg(test)]
    env.extend(GIT_ENV_FOR_TEST.lock().unwrap().iter().cloned());
    env
}

fn full_args(args: &[&str]) -> Vec<String> {
    GIT_OPTIONS.iter().chain(args.iter()).map(|s| s.to_string()).collect()
}

/// `runGit`: git args in dir with env, under the semaphore; what it printed
/// on stdout and (trimmed) stderr, and how it ended.
async fn run_git(
    ctx: &Ctx,
    dir: &str,
    env: Vec<String>,
    args: &[&str],
) -> (String, String, Option<(String, Option<i64>)>) {
    let env = git_environ(ctx, env);
    let wait = Instant::now();
    // A wait its caller gave up on ends (工单 #239 R-L02).
    let permit = tokio::select! {
        p = GIT_SEM.acquire() => p.expect("the git semaphore is never closed"),
        why = ctx.done() => return (String::new(), String::new(), Some((why.to_string(), None))),
    };
    M.git_wait.since(wait);
    let bin = git_bin();
    let full = full_args(args);
    let start = Instant::now();
    let out = tokio::select! {
        o = aide_provider::run_command(&bin, &full, dir, Some(&env)) => o,
        why = ctx.done() => return (String::new(), String::new(), Some((why.to_string(), None))),
    };
    drop(permit);
    crate::metrics::GIT.of(crate::metrics::git_command(args)).since(start);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let err = out.result.err().map(|e| (e.to_string(), e.exit_code()));
    (stdout, stderr, err)
}

/// `git`: git args in dir, for at most two minutes.
pub(crate) async fn git(ctx: &Ctx, dir: &str, args: &[&str]) -> std::result::Result<String, GitErr> {
    git_unlimited(&ctx.timeout(GIT_TIMEOUT), dir, args).await
}

/// `gitUnlimited`: git args in dir for as long as it takes (a checkout of
/// a big tree); the error is git's command, why and its stderr.
pub(crate) async fn git_unlimited(ctx: &Ctx, dir: &str, args: &[&str]) -> std::result::Result<String, GitErr> {
    let (out, errb, err) = run_git(ctx, dir, os_environ(), args).await;
    match err {
        None => Ok(out),
        Some((why, code)) => Err(GitErr { text: format!("git {}: {why}: {errb}", args.join(" ")), code, out }),
    }
}

/// `gitRemote`: a git command that talks to a remote, in the login
/// shell's environment (its ssh agent, credential helper and proxy).
pub(crate) async fn git_remote(ctx: &Ctx, dir: &str, args: &[&str]) -> std::result::Result<String, GitErr> {
    git_remote_within(ctx, REMOTE_TIMEOUT, dir, args).await
}

/// `gitRemoteWithin`: git_remote with limit (zero: none). Its error is
/// git's last line, which says what the remote said.
pub(crate) async fn git_remote_within(
    ctx: &Ctx,
    limit: Duration,
    dir: &str,
    args: &[&str],
) -> std::result::Result<String, GitErr> {
    let ctx = if limit.is_zero() { ctx.clone() } else { ctx.timeout(limit) };
    let (out, errb, err) = run_git(&ctx, dir, aide_proc::shellenv::environ(), args).await;
    let Some((why, code)) = err else { return Ok(out) };
    let text = if !limit.is_zero() && ctx.err() == Some("context deadline exceeded") {
        format!("no answer in {}", go_duration(limit))
    } else if !errb.is_empty() {
        errb.rsplit('\n').next().unwrap_or_default().to_string()
    } else {
        why
    };
    Err(GitErr { text, code, out })
}

/// A duration as Go prints it, for the whole seconds a remote is given.
fn go_duration(d: Duration) -> String {
    let s = d.as_secs();
    match (s / 3600, s / 60 % 60, s % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m{s}s"),
        (h, m, s) => format!("{h}h{m}m{s}s"),
    }
}

/// `git` run plainly, waiting here (the kickoff's workspace snapshot): its
/// output, or its error, given up after timeout. The same options and
/// environment as [`git`], outside the semaphore.
pub(crate) fn git_plain(dir: &str, args: &[&str], timeout: Duration) -> std::result::Result<String, String> {
    use std::io::Read as _;
    let mut cmd = std::process::Command::new(git_bin());
    if !dir.is_empty() {
        cmd.current_dir(dir);
    }
    let env = git_environ(&Ctx::none(), Vec::new());
    for kv in &env {
        if let Some((k, v)) = kv.split_once('=') {
            cmd.env(k, v);
        }
    }
    let mut child = cmd
        .args(full_args(args))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut out = child.stdout.take().expect("piped");
    let mut errs = child.stderr.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut o = Vec::new();
        let mut e = Vec::new();
        let _ = out.read_to_end(&mut o);
        let _ = errs.read_to_end(&mut e);
        (o, e)
    });
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("git {}: context deadline exceeded", args.join(" ")));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let (o, e) = reader.join().unwrap_or_default();
    if !status.success() {
        let why = match status.code() {
            Some(c) => format!("exit status {c}"),
            None => "signal: killed".into(),
        };
        return Err(format!("git {}: {why}: {}", args.join(" "), String::from_utf8_lossy(&e).trim()));
    }
    Ok(String::from_utf8_lossy(&o).into_owned())
}

/// `gitPages`: the output of cmds run one after another in dir, from byte
/// skip on, at most max bytes (diff_page's cut), and whether there was
/// more. A command is stopped once the page is in (`pageWriter`).
pub(crate) async fn git_pages(dir: &str, skip: u64, max: usize, cmds: &[Vec<String>]) -> Result<(String, bool)> {
    git_pages_in(&Ctx::none(), dir, skip, max, cmds).await
}

/// git_pages under ctx: its environment too (inplacediff.rs's shadow
/// index).
pub(crate) async fn git_pages_in(
    ctx: &Ctx,
    dir: &str,
    skip: u64,
    max: usize,
    cmds: &[Vec<String>],
) -> Result<(String, bool)> {
    let ctx = ctx.timeout(GIT_TIMEOUT);
    let _permit = tokio::select! {
        p = GIT_SEM.acquire() => p.expect("the git semaphore is never closed"),
        why = ctx.done() => return Err(plain(why)),
    };
    let mut w = PageWriter { skip, max, buf: Vec::new(), full: false };
    for args in cmds {
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        let res = tokio::select! {
            r = page_command(&ctx, dir, &a, &mut w) => r,
            why = ctx.done() => Err((why.to_string(), String::new())),
        };
        if w.full {
            break;
        }
        if let Err((why, errb)) = res {
            return Err(plain(format!("git {}: {why}: {}", args.join(" "), errb.trim())));
        }
    }
    if w.buf.len() > max {
        let mut cut = max;
        while cut > 0 && (w.buf[cut] & 0xC0) == 0x80 {
            cut -= 1;
        }
        return Ok((String::from_utf8_lossy(&w.buf[..cut]).into_owned(), true));
    }
    Ok((String::from_utf8_lossy(&w.buf).into_owned(), false))
}

/// `pageWriter`: keeps what comes after skip bytes, up to max+1 of them
/// (the one more says there is more); full once it has them.
struct PageWriter {
    skip: u64,
    max: usize,
    buf: Vec<u8>,
    full: bool,
}

impl PageWriter {
    /// `Write`: false once the page is in (errPageFull).
    fn write(&mut self, mut p: &[u8]) -> bool {
        let k = self.skip.min(p.len() as u64) as usize;
        self.skip -= k as u64;
        p = &p[k..];
        let room = self.max + 1 - self.buf.len();
        if p.len() >= room {
            self.buf.extend_from_slice(&p[..room]);
            self.full = true;
            return false;
        }
        self.buf.extend_from_slice(p);
        true
    }
}

/// One of git_pages' commands, its stdout into w; killed once w is full.
async fn page_command(
    ctx: &Ctx,
    dir: &str,
    args: &[&str],
    w: &mut PageWriter,
) -> std::result::Result<(), (String, String)> {
    use tokio::io::AsyncReadExt as _;
    let mut cmd = tokio::process::Command::new(git_bin());
    if !dir.is_empty() {
        cmd.current_dir(dir);
    }
    cmd.env_clear();
    for kv in git_environ(ctx, os_environ()) {
        if let Some((k, v)) = kv.split_once('=') {
            cmd.env(k, v);
        }
    }
    cmd.args(full_args(args))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| (e.to_string(), String::new()))?;
    let mut out = child.stdout.take().expect("piped");
    let mut errp = child.stderr.take().expect("piped");
    let errs = tokio::spawn(async move {
        let mut e = Vec::new();
        let _ = errp.read_to_end(&mut e).await;
        e
    });
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        match out.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                if !w.write(&chunk[..n]) {
                    let _ = child.kill().await;
                    return Ok(());
                }
            }
            Err(e) => return Err((e.to_string(), String::new())),
        }
    }
    let status = child.wait().await.map_err(|e| (e.to_string(), String::new()))?;
    let errb = String::from_utf8_lossy(&errs.await.unwrap_or_default()).into_owned();
    if status.success() {
        return Ok(());
    }
    let why = match status.code() {
        Some(c) => format!("exit status {c}"),
        None => "signal: killed".into(),
    };
    Err((why, errb))
}

/// `indexFile`: the index of the worktree or repository at dir.
pub(crate) async fn index_file(ctx: &Ctx, dir: &str) -> Result<String> {
    let idx = git(ctx, dir, &["rev-parse", "--git-path", "index"]).await?;
    let idx = idx.trim();
    if Path::new(idx).is_absolute() {
        return Ok(idx.to_string());
    }
    Ok(aide_base::paths::join(&[dir, idx]))
}

/// `copyIndex`: idx copied to to, its time kept (so git's stat cache
/// stays good); nothing when there is none.
pub(crate) fn copy_index(idx: &str, to: &str) -> std::io::Result<()> {
    let st = match std::fs::metadata(idx) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        r => r?,
    };
    let b = std::fs::read(idx)?;
    aide_base::gofile::write_file(Path::new(to), &b, 0o600)?;
    let f = std::fs::File::options().write(true).open(to)?;
    f.set_modified(st.modified()?)?;
    Ok(())
}

/// `filepath.Abs` then `filepath.EvalSymlinks`.
fn abs_real(path: &str) -> std::result::Result<PathBuf, String> {
    let p = Path::new(path);
    let abs =
        if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().map_err(|e| e.to_string())?.join(p) };
    aide_base::paths::real(&abs)
        .map_err(|e| format!("path does not exist: lstat {}: {}", abs.display(), aide_base::gofile::errno_text(&e)))
}

/// `ValidateDir`: the real path of the folder at path.
pub(crate) fn validate_dir(path: &str) -> std::result::Result<String, String> {
    let abs = abs_real(path)?;
    if !abs.is_dir() {
        return Err(format!("{path} is not a directory"));
    }
    Ok(abs.to_string_lossy().into_owned())
}

/// `ValidateRepo`: path is the top level of a git repository.
pub(crate) fn validate_repo(path: &str) -> std::result::Result<String, String> {
    let abs = abs_real(path)?;
    let abs_s = abs.to_string_lossy().into_owned();
    let top = match git_plain(&abs_s, &["rev-parse", "--show-toplevel"], GIT_TIMEOUT) {
        Ok(t) => t.trim().to_string(),
        Err(_) => return Err(format!("{path} is not a git repository")),
    };
    let top = aide_base::paths::real(&top).map(|t| t.to_string_lossy().into_owned()).unwrap_or(top);
    if top != abs_s {
        return Err(format!("{path} is inside repository {top}; register the repository root"));
    }
    Ok(abs_s)
}

/// `projectBase`: what a new session's worktree in p starts from, as
/// ListProjects shows it: its default base ref, or the branch (else the
/// commit) its HEAD is ("" in place).
pub(crate) async fn project_base(p: &crate::store::Project) -> String {
    if p.workspace == aide_identity::pb::Workspace::WORKSPACE_IN_PLACE {
        return String::new();
    }
    if p.default_base_ref != "HEAD" {
        return p.default_base_ref.clone();
    }
    let ctx = Ctx::none().timeout(Duration::from_secs(5));
    if let Ok(b) = git(&ctx, &p.path, &["symbolic-ref", "--short", "-q", "HEAD"]).await
        && !b.trim().is_empty()
    {
        return b.trim().to_string();
    }
    match git(&ctx, &p.path, &["rev-parse", "--short", "HEAD"]).await {
        Ok(c) => c.trim().to_string(),
        Err(_) => "HEAD".into(),
    }
}

/// `readRef`: a loose ref read straight from the repository (saving a git
/// process); "" means ask git rev-parse.
pub(crate) fn read_ref(repo: &str, rf: &str) -> String {
    let d = Path::new(repo).join(".git");
    if !d.is_dir() {
        return String::new();
    }
    let Ok(b) = std::fs::read_to_string(d.join(rf)) else { return String::new() };
    let h = b.trim();
    if h.len() == 40 || h.len() == 64 { h.to_string() } else { String::new() }
}

/// `resolveRef`.
pub(crate) async fn resolve_ref(ctx: &Ctx, repo: &str, rf: &str) -> std::result::Result<String, GitErr> {
    let h = read_ref(repo, rf);
    if !h.is_empty() {
        return Ok(h);
    }
    let out = git(ctx, repo, &["rev-parse", "--verify", &format!("{rf}^{{commit}}")]).await?;
    Ok(out.trim().to_string())
}

/// `resolveCommit`: ref in repo as a commit id.
pub(crate) async fn resolve_commit(ctx: &Ctx, repo: &str, rf: &str) -> std::result::Result<String, GitErr> {
    let out = git(ctx, repo, &["rev-parse", "--verify", "--end-of-options", &format!("{rf}^{{commit}}")]).await?;
    Ok(out.trim().to_string())
}

/// `isCommit`.
pub(crate) async fn is_commit(ctx: &Ctx, repo: &str, rf: &str) -> bool {
    git(ctx, repo, &["rev-parse", "--verify", "--quiet", "--end-of-options", &format!("{rf}^{{commit}}")]).await.is_ok()
}

/// `validRefs`: every name is a well-formed ref (so none can be read as a
/// refspec or an option).
async fn valid_refs(ctx: &Ctx, repo: &str, names: &[&str]) -> bool {
    for n in names {
        if git(ctx, repo, &["check-ref-format", n]).await.is_err() {
            return false;
        }
    }
    true
}

/// `baseRefError`: a base ref that is no commit here, and what the
/// remotes said of it.
#[derive(Clone, Debug, Default)]
pub(crate) struct BaseRefError {
    pub(crate) rf: String,
    /// FetchRef looked for it on the remotes.
    pub(crate) looked: bool,
    /// The remotes it asked.
    pub(crate) remotes: Vec<String>,
    /// Why some of them could not be asked.
    pub(crate) fetch: Option<String>,
}

impl BaseRefError {
    fn new(rf: &str) -> BaseRefError {
        BaseRefError { rf: rf.into(), ..Default::default() }
    }

    /// `upstream`: what the remotes had to say, after "in the local
    /// repository".
    pub(crate) fn upstream(&self) -> String {
        if !self.looked {
            return String::new();
        }
        if let Some(f) = &self.fetch {
            return format!(", and fetching it failed: {}", f.replace('\n', "; "));
        }
        match self.remotes.len() {
            0 => ", which has no remote to fetch it from".into(),
            1 => format!(" or on its remote {}", self.remotes[0]),
            _ => format!(" or on its remotes {}", self.remotes.join(", ")),
        }
    }
}

impl std::fmt::Display for BaseRefError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "base ref {} does not resolve to a commit in the local repository{}",
            aide_base::goquote::quote(&self.rf),
            self.upstream()
        )
    }
}

/// What a workspace call failed with: a base ref missing (Create and
/// FetchRef say so apart), or anything else.
#[derive(Clone, Debug)]
pub(crate) enum WsErr {
    BaseRef(BaseRefError),
    Other(String),
}

impl std::fmt::Display for WsErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WsErr::BaseRef(b) => b.fmt(f),
            WsErr::Other(s) => f.write_str(s),
        }
    }
}

impl From<GitErr> for WsErr {
    fn from(e: GitErr) -> WsErr {
        WsErr::Other(e.text)
    }
}

impl From<std::io::Error> for WsErr {
    fn from(e: std::io::Error) -> WsErr {
        WsErr::Other(e.to_string())
    }
}

impl From<WsErr> for Error {
    fn from(e: WsErr) -> Error {
        plain(e.to_string())
    }
}

/// The locks of a workspace (`Workspace.locks`), by its root and what is
/// locked: a repository's checkout, a fetch of it, a restore in it, a
/// clone.
static LOCKS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// `upstreamRef`: a ref FetchRef looks for: src on the remote, kept as dst
/// here ("" for a commit id, which needs no ref).
#[derive(Clone, Debug, PartialEq, Eq)]
struct UpstreamRef {
    src: String,
    dst: String,
}

static COMMIT_ID: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new("^([0-9a-f]{40}|[0-9a-f]{64})$").unwrap());

/// `upstreamRefs`: where base_ref may be on remote r, as git would resolve
/// it here: a tag before a branch.
fn upstream_refs(base_ref: &str, r: &str, remotes: &[String]) -> Vec<UpstreamRef> {
    let u = |s: String, d: String| UpstreamRef { src: s, dst: d };
    if COMMIT_ID.is_match(base_ref) {
        return vec![u(base_ref.into(), String::new())];
    }
    if base_ref.starts_with("refs/tags/") {
        return vec![u(base_ref.into(), base_ref.into())];
    }
    if let Some(b) = base_ref.strip_prefix("refs/heads/") {
        return vec![u(base_ref.into(), format!("refs/remotes/{r}/{b}"))];
    }
    if base_ref.starts_with("refs/") {
        return Vec::new();
    }
    for other in remotes {
        if let Some(b) = base_ref.strip_prefix(&format!("{other}/")) {
            // A branch of that remote only.
            if other != r {
                return Vec::new();
            }
            return vec![u(format!("refs/heads/{b}"), format!("refs/remotes/{r}/{b}"))];
        }
    }
    vec![
        u(format!("refs/tags/{base_ref}"), format!("refs/tags/{base_ref}")),
        u(format!("refs/heads/{base_ref}"), format!("refs/remotes/{r}/{base_ref}")),
    ]
}

/// `plainGitDir`: repo's .git directory when a worktree can be laid out
/// directly (see add_worktree), or "" to leave it to git worktree add:
/// .git is a file (repo is itself a worktree or submodule), or the config
/// uses per-worktree config or sparse checkout, which git copies to new
/// worktrees.
pub(crate) fn plain_git_dir(repo: &str) -> String {
    let d = Path::new(repo).join(".git");
    if !d.is_dir() {
        return String::new();
    }
    let Ok(cfg) = std::fs::read_to_string(d.join("config")) else { return String::new() };
    let c = cfg.to_lowercase();
    if c.contains("worktreeconfig") || c.contains("sparsecheckout") {
        return String::new();
    }
    d.to_string_lossy().into_owned()
}

/// `sessionBranch`: the session's branch in repo: aide/<session>, or the
/// branch a session started before the rename has, while only that one
/// exists; and the commit it is at.
pub(crate) async fn session_branch(ctx: &Ctx, repo: &str, id: &str) -> (String, std::result::Result<String, GitErr>) {
    let find = async |prefix: &str| {
        let branch = format!("{prefix}{id}");
        let at = resolve_ref(ctx, repo, &format!("refs/heads/{branch}")).await;
        (branch, at)
    };
    let new = find(SESSION_BRANCH_PREFIX).await;
    if new.1.is_err() {
        let old = find(aide_base::legacy::BRANCH).await;
        if old.1.is_ok() {
            return old;
        }
    }
    new
}

/// Whether the HEAD file of the worktree at wt says it is on branch, so
/// that HEAD is the branch's commit without asking git. false also where
/// only git knows (a repository that keeps its refs elsewhere, reftable,
/// has a HEAD file that names no branch).
fn on_branch(wt: &str, branch: &str) -> bool {
    let read = |p: PathBuf, key: &str| Some(std::fs::read_to_string(p).ok()?.trim_end().strip_prefix(key)?.to_string());
    let wt = Path::new(wt);
    read(wt.join(".git"), "gitdir: ")
        .and_then(|admin| read(wt.join(admin).join("HEAD"), "ref: refs/heads/"))
        .is_some_and(|b| b == branch)
}

/// `short`: a commit's first ten characters.
pub(crate) fn short(c: &str) -> &str {
    c.get(..10).unwrap_or(c)
}

static SHORTSTAT: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(\d+) files? changed(?:, (\d+) insertions?\(\+\))?(?:, (\d+) deletions?\(-\))?").unwrap()
});

/// `parseShortstat`: the numbers of git's "n files changed" line.
pub(crate) fn parse_shortstat(out: &str) -> DiffStat {
    let mut st = DiffStat::default();
    if let Some(m) = SHORTSTAT.captures(out) {
        let n = |i: usize| m.get(i).and_then(|x| x.as_str().parse::<u32>().ok()).unwrap_or(0);
        st.files_changed = n(1);
        st.insertions = n(2);
        st.deletions = n(3);
    }
    st
}

/// `diffStat`: what differs between two commits (revs) or, given one,
/// between it and dir's files.
pub(crate) async fn diff_stat_revs(ctx: &Ctx, dir: &str, revs: &[&str]) -> Result<DiffStat> {
    let mut args = vec!["diff", "--shortstat"];
    args.extend_from_slice(revs);
    let out = git(ctx, dir, &args).await?;
    Ok(parse_shortstat(&out))
}

/// `diffStat` from one commit to another.
pub(crate) async fn diff_stat(dir: &str, from: &str, to: &str) -> Result<DiffStat> {
    diff_stat_revs(&Ctx::none(), dir, &[from, to]).await
}

/// `includePathspecs`: .worktreeinclude's patterns as the paths they can
/// match under, or None when a pattern can match anywhere.
pub(crate) fn include_pathspecs(patterns: &str) -> Option<Vec<String>> {
    let mut specs = Vec::new();
    for l in patterns.split('\n') {
        let l = l.trim_end_matches([' ', '\r']);
        if l.is_empty() || l.starts_with('#') || l.starts_with('!') {
            // A negation only narrows.
            continue;
        }
        let p = l.strip_suffix('/').unwrap_or(l);
        if !p.contains('/') {
            return None;
        }
        let mut dirs = Vec::new();
        for c in p.strip_prefix('/').unwrap_or(p).split('/') {
            if c.contains(['*', '?', '[', '\\']) {
                break;
            }
            dirs.push(c);
        }
        if dirs.is_empty() {
            return None;
        }
        specs.push(format!(":(literal){}", dirs.join("/")));
    }
    if specs.is_empty() { None } else { Some(specs) }
}

/// `copyIncluded`: one file or symlink copied, one already there kept.
fn copy_included(src: &Path, dst: &Path) -> std::io::Result<()> {
    let st = std::fs::symlink_metadata(src)?;
    if let Some(d) = dst.parent() {
        std::fs::create_dir_all(d)?;
    }
    if st.file_type().is_symlink() {
        let to = std::fs::read_link(src)?;
        #[cfg(unix)]
        match std::os::unix::fs::symlink(&to, dst) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        #[cfg(windows)]
        match std::os::windows::fs::symlink_file(&to, dst) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        return Ok(());
    }
    if !st.is_file() {
        return Ok(());
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        opts.mode(st.permissions().mode() & 0o777);
    }
    let mut out = match opts.open(dst) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        r => r?,
    };
    let mut inp = std::fs::File::open(src)?;
    std::io::copy(&mut inp, &mut out)?;
    Ok(())
}

/// A relative path with no way out of the folder it is under (`os.Root`):
/// no "..", nothing absolute, and no symlink on the way to it.
fn inside(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut p = root.to_path_buf();
    let parts: Vec<_> = Path::new(rel).components().collect();
    for (i, c) in parts.iter().enumerate() {
        let Component::Normal(name) = c else { return None };
        p.push(name);
        if i + 1 < parts.len() && std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
            return None;
        }
    }
    Some(p)
}

/// `Root.Remove`: a file, a symlink, or an empty folder.
fn remove_one(p: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => std::fs::remove_dir(p),
        Ok(_) => std::fs::remove_file(p),
        Err(e) => Err(e),
    }
}

/// `Workspace`: the session worktrees under root (each at root/<session>).
/// none: git worktrees are off (WorkspaceMode "none"), and a session's
/// worktree is a plain folder.
#[derive(Clone, Debug)]
pub(crate) struct Workspace {
    pub(crate) none: bool,
    pub(crate) root: String,
}

impl Workspace {
    /// `NewWorkspace`.
    #[cfg(test)]
    pub(crate) fn new(root: &str) -> Workspace {
        Workspace { none: false, root: root.into() }
    }

    /// `lock`: one holder at a time of what key names in this workspace.
    pub(crate) async fn lock(&self, key: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let m = {
            let mut locks = LOCKS.lock().unwrap();
            locks.entry(format!("{}\x00{key}", self.root)).or_default().clone()
        };
        m.lock_owned().await
    }

    /// `Path`.
    pub(crate) fn path(&self, id: &str) -> String {
        aide_base::paths::join(&[&self.root, id])
    }

    /// `Exists`.
    pub(crate) fn exists(&self, id: &str) -> bool {
        std::fs::metadata(self.path(id)).is_ok()
    }

    /// `Create`: a worktree for session id at base_ref; its base commit and
    /// branch. Sessions write disjoint paths and refs, so concurrent adds
    /// are safe; git's own lock files guard the shared bits and a contended
    /// lock is retried.
    pub(crate) async fn create(
        &self,
        ctx: &Ctx,
        repo: &str,
        base_ref: &str,
        id: &str,
    ) -> std::result::Result<(String, String), WsErr> {
        if self.none {
            std::fs::create_dir_all(self.path(id))?;
            return Ok((String::new(), String::new()));
        }
        let base_ref = if base_ref.is_empty() { "HEAD" } else { base_ref };
        if base_ref.starts_with('-') {
            return Err(WsErr::Other(format!("invalid base ref {}", aide_base::goquote::quote(base_ref))));
        }
        // Resolved before anything is made, then this commit in both paths,
        // so a moving branch cannot change the base during the checkout.
        let spec = format!("{base_ref}^{{commit}}");
        let base = match git(ctx, repo, &["rev-parse", "--verify", "--quiet", "--end-of-options", &spec]).await {
            Ok(b) => b.trim().to_string(),
            Err(e) if e.code == Some(1) => return Err(WsErr::BaseRef(BaseRefError::new(base_ref))),
            Err(e) => {
                return Err(WsErr::Other(format!(
                    "resolve base ref {}: {}",
                    aide_base::goquote::quote(base_ref),
                    e.text
                )));
            }
        };
        let branch = format!("{SESSION_BRANCH_PREFIX}{id}");
        aide_base::gofile::mkdir_all(Path::new(&self.root), 0o700)?;
        let common = plain_git_dir(repo);
        let made = if !common.is_empty() {
            self.add_worktree(ctx, &common, &base, &branch, id, false).await
        } else {
            self.git_worktree_add(ctx, repo, &base, &branch, id, false).await
        };
        if let Err(e) = made {
            return Err(WsErr::Other(format!("create worktree at {}: {e}", aide_base::goquote::quote(base_ref))));
        }
        Ok((base, branch))
    }

    /// `FetchRef`: a base ref the local repository lacks, fetched from its
    /// remotes, origin first: a ref that exists upstream only, as a release
    /// tag CI pushed or a branch pushed from another computer. It looks for
    /// a tag or a branch of that name, a <remote>/<branch>, or a full
    /// commit id, and fetches that ref alone (no other tags, no
    /// submodules). It gives what a worktree can start from and the remote
    /// it came from, or a BaseRefError naming the remotes it asked and why
    /// any of them could not be.
    pub(crate) async fn fetch_ref(
        &self,
        ctx: &Ctx,
        repo: &str,
        base_ref: &str,
    ) -> std::result::Result<(String, String), WsErr> {
        if self.none || base_ref.starts_with('-') {
            return Err(WsErr::BaseRef(BaseRefError::new(base_ref)));
        }
        // One fetch per repository at a time, apart from the checkout lock
        // (a fetch can take long). A start that waited may find it here now.
        let _unlock = self.lock(&format!("fetch {repo}")).await;
        if is_commit(ctx, repo, base_ref).await {
            return Ok((base_ref.into(), String::new()));
        }
        let obj = format!("{base_ref}^{{object}}");
        if git(ctx, repo, &["rev-parse", "--verify", "--quiet", "--end-of-options", &obj]).await.is_ok() {
            return Err(WsErr::BaseRef(BaseRefError::new(base_ref))); // here, but not a commit
        }
        let out = git(ctx, repo, &["remote"]).await?;
        let mut remotes: Vec<String> = out.split_whitespace().map(String::from).collect();
        if let Some(i) = remotes.iter().position(|r| r == "origin")
            && i > 0
        {
            let o = remotes.remove(i);
            remotes.insert(0, o);
        }
        let mut missing = BaseRefError { rf: base_ref.into(), looked: true, remotes: remotes.clone(), fetch: None };
        let mut failed: Vec<String> = Vec::new();
        for r in &remotes {
            let mut wants = Vec::new();
            for u in upstream_refs(base_ref, r, &remotes) {
                if u.dst.is_empty() || valid_refs(ctx, repo, &[&u.src, &u.dst]).await {
                    wants.push(u);
                }
            }
            if wants.is_empty() {
                continue;
            }
            let fetch = async |refspec: &str, failed: &mut Vec<String>| {
                let args = ["fetch", "--quiet", "--no-tags", "--no-recurse-submodules", r.as_str(), refspec];
                match git_remote(ctx, repo, &args).await {
                    Ok(_) => true,
                    Err(e) => {
                        failed.push(format!("{r}: {e}"));
                        false
                    }
                }
            };
            if wants[0].dst.is_empty() {
                // A commit id, which most servers serve.
                if fetch(base_ref, &mut failed).await && is_commit(ctx, repo, base_ref).await {
                    return Ok((base_ref.into(), r.clone()));
                }
                continue;
            }
            let mut args = vec!["ls-remote", r.as_str()];
            args.extend(wants.iter().map(|u| u.src.as_str()));
            let out = match git_remote(ctx, repo, &args).await {
                Ok(o) => o,
                Err(e) => {
                    failed.push(format!("{r}: {e}"));
                    continue;
                }
            };
            let there: std::collections::HashSet<&str> =
                out.split('\n').filter_map(|l| l.split_once('\t')).map(|(_, n)| n.trim()).collect();
            for u in &wants {
                if !there.contains(u.src.as_str()) {
                    continue;
                }
                let mut refspec = format!("{}:{}", u.src, u.dst);
                if u.dst.starts_with("refs/remotes/") {
                    // Follows the remote, as git fetch's own refspec does.
                    refspec = format!("+{refspec}");
                }
                if fetch(&refspec, &mut failed).await && is_commit(ctx, repo, &u.dst).await {
                    return Ok((u.dst.clone(), r.clone()));
                }
                break;
            }
        }
        if !failed.is_empty() {
            missing.fetch = Some(failed.join("\n"));
        }
        Err(WsErr::BaseRef(missing))
    }

    /// `Restore`: the session's branch checked out again at its worktree
    /// path, after Remove or a missing directory: every turn's work is in
    /// the branch.
    pub(crate) async fn restore(&self, ctx: &Ctx, repo: &str, id: &str) -> std::result::Result<(), WsErr> {
        if self.none {
            std::fs::create_dir_all(self.path(id))?;
            return Ok(());
        }
        aide_base::gofile::mkdir_all(Path::new(&self.root), 0o700)?;
        // One restore at a time in a repository, and none of a session
        // restored meanwhile (two unarchives at once): the second would
        // otherwise fail on the directory and remove what the first made
        // (工单 #239 M-03).
        let _unlock = self.lock(&format!("restore {repo}")).await;
        if self.exists(id) {
            return Ok(());
        }
        let (branch, base) = session_branch(ctx, repo, id).await;
        // A removed directory may still be registered with git: its stale
        // metadata goes before either checkout path registers it again.
        self.prune(ctx, repo).await;
        let common = plain_git_dir(repo);
        if !common.is_empty() {
            return self.add_worktree(ctx, &common, &base?, &branch, id, true).await;
        }
        self.git_worktree_add(ctx, repo, &branch, &branch, id, true).await
    }

    /// `addWorktree`: what git worktree add does, in the documented on-disk
    /// layout (gitrepository-layout(5), "worktrees/<id>"): git worktree add
    /// reads every existing worktree's metadata first, so with a thousand
    /// sessions on one repository each add cost ~0.3 s and all of them
    /// O(n^2). base is a commit id.
    async fn add_worktree(
        &self,
        ctx: &Ctx,
        common: &str,
        base: &str,
        branch: &str,
        id: &str,
        existing: bool,
    ) -> std::result::Result<(), WsErr> {
        let wt = self.path(id);
        let mut admin = Path::new(common).join("worktrees").join(id);
        let made: std::result::Result<(), WsErr> = async {
            std::fs::create_dir(&wt)?;
            let real = aide_base::paths::real(&wt)?;
            let real_common = aide_base::paths::real(common)?;
            admin = real_common.join("worktrees").join(id);
            std::fs::create_dir_all(admin.parent().unwrap())?;
            std::fs::create_dir(&admin)?;
            // "locked" keeps git worktree prune off a half-made worktree.
            // Paths as git writes them, with forward slashes on Windows too:
            // git takes "/.git" off gitdir to know the worktree's path.
            let slash = |p: &Path| p.to_string_lossy().replace('\\', "/");
            for (f, s) in [
                (admin.join("locked"), "initializing\n".to_string()),
                (admin.join("gitdir"), format!("{}\n", slash(&real.join(".git")))),
                (admin.join("commondir"), "../..\n".to_string()),
                (admin.join("HEAD"), format!("ref: refs/heads/{branch}\n")),
                (Path::new(&wt).join(".git"), format!("gitdir: {}\n", slash(&admin))),
            ] {
                std::fs::write(&f, s)?;
            }
            // HEAD names the (unborn) session branch, so this creates it at
            // base and checks it out in one git process.
            git_unlimited(ctx, &wt, &["reset", "--hard", "-q", "--no-recurse-submodules", base, "--"]).await?;
            std::fs::remove_file(admin.join("locked"))?;
            Ok(())
        }
        .await;
        if made.is_err() {
            let _ = std::fs::remove_dir_all(&wt);
            let _ = std::fs::remove_dir_all(&admin);
            let rf = Path::new(common).join("refs").join("heads").join(branch);
            // A stop kills git outright, so the lock it held while moving
            // the branch stays and would fail the retry.
            let _ = std::fs::remove_file(format!("{}.lock", rf.display()));
            if !existing {
                // An existing branch holds the session's work.
                let _ = std::fs::remove_file(&rf);
            }
        }
        made
    }

    /// `gitWorktreeAdd`: git worktree add, for what add_worktree leaves to
    /// git.
    #[allow(clippy::too_many_arguments)]
    async fn git_worktree_add(
        &self,
        ctx: &Ctx,
        repo: &str,
        base_ref: &str,
        branch: &str,
        id: &str,
        existing: bool,
    ) -> std::result::Result<(), WsErr> {
        // The branch first, so that retrying the add is idempotent.
        if !existing {
            git(ctx, repo, &["branch", "--no-track", branch, base_ref]).await?;
        }
        let wt = self.path(id);
        let mut attempt = 0;
        let res = loop {
            let r = git_unlimited(ctx, repo, &["worktree", "add", "-q", &wt, branch]).await;
            // Concurrent adds can see each other's lock files or half-made
            // metadata; both are transient.
            match &r {
                Err(e)
                    if attempt < 4
                        && (e.text.contains(".lock") || e.text.contains("failed to read .git/worktrees")) =>
                {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(20 * attempt)).await;
                }
                _ => break r,
            }
        };
        if let Err(e) = res {
            // A stopped or failed add leaves a half checkout (locked, maybe
            // without an index) and the branch, which would fail the retry.
            let bg = ctx.without_cancel();
            let _ = self.remove(&bg, repo, id).await;
            let _ = std::fs::remove_dir_all(&wt);
            if !existing {
                // A restored branch holds earlier turns.
                let _ = git(&bg, repo, &["branch", "-D", branch]).await;
            }
            return Err(e.into());
        }
        Ok(())
    }

    /// `Snapshot`: all changes in the worktree committed; HEAD and this
    /// turn's diff stat (from git commit's own summary).
    pub(crate) async fn snapshot(&self, ctx: &Ctx, repo: &str, id: &str, turn: u32) -> Result<(String, DiffStat)> {
        let wt = self.path(id);
        git(ctx, &wt, &["add", "-A"]).await?;
        let msg = format!("aide {id} turn {turn}");
        let who = ["-c", "user.name=Aide", "-c", "user.email=aide@localhost"];
        let mut args = who.to_vec();
        args.extend(["commit", "--no-verify", "-m", &msg]);
        let mut stat = match git(ctx, &wt, &args).await {
            Ok(out) => parse_shortstat(&out),
            Err(e) if format!("{}{}", e.out, e.text).contains("nothing to commit") => DiffStat::default(),
            Err(e) => return Err(e.into()),
        };
        let (branch, head) = session_branch(ctx, repo, id).await;
        let mut head = head?;
        // The agent may have moved HEAD off the session branch (checkout,
        // switch, detached HEAD): the commit above went there. The session
        // branch is what is delivered, so the worktree's state goes on it.
        if !on_branch(&wt, &branch) {
            let out = git(ctx, &wt, &["rev-parse", "HEAD", "HEAD^{tree}", &format!("{head}^{{tree}}")]).await?;
            if let [cur, tree, kept] = out.split_whitespace().collect::<Vec<_>>()[..]
                && tree != kept
            {
                let m = format!("{msg} (from {})", short(cur));
                let mut args = who.to_vec();
                args.extend(["commit-tree", tree, "-p", &head, "-m", &m]);
                let c = git(ctx, &wt, &args).await?.trim().to_string();
                git(ctx, &wt, &["update-ref", &format!("refs/heads/{branch}"), &c, &head]).await?;
                stat = diff_stat_revs(ctx, &wt, &[&head, &c]).await?;
                head = c;
            }
        }
        Ok((head, stat))
    }

    /// `Reset`: the worktree and the session branch back at the plan's
    /// commit (a rollback): tracked files as the commit has them, the
    /// untracked files the plan removes gone, and those no snapshot holds
    /// gone only when delete_fresh (else taken out of the index, which a
    /// checkout would delete them with).
    pub(crate) async fn reset(
        &self,
        ctx: &Ctx,
        repo: &str,
        id: &str,
        plan: &crate::rollbackplan::RollbackPlan,
        delete_fresh: bool,
    ) -> Result<()> {
        let wt = self.path(id);
        let (branch, _) = session_branch(ctx, repo, id).await;
        let mut gone = plan.removed.clone();
        if delete_fresh {
            gone.extend(plan.fresh.iter().cloned());
        } else {
            let staged: Vec<String> = plan.fresh.iter().filter(|f| f.staged).map(|f| f.path.clone()).collect();
            for batch in crate::rollbackplan::in_batches(&staged) {
                let mut args = vec!["update-index", "--force-remove", "--"];
                args.extend(batch.iter().map(String::as_str));
                git(ctx, &wt, &args).await?;
            }
        }
        // -B also brings HEAD back to the branch if the agent moved it.
        if let Err(e) = git(ctx, &wt, &["checkout", "-q", "-f", "-B", &branch, &plan.commit]).await {
            // git moves the branch before it writes the files: one it could
            // not write (the snapshot's objects missing, or the checkout
            // cancelled) is undone, the branch and files back where they
            // were (工单 #246).
            if let Err(u) = git(&ctx.without_cancel(), &wt, &["checkout", "-q", "-f", "-B", &branch, &plan.was]).await {
                return Err(plain(format!("{e}; putting the branch back at {} failed too: {u}", short(&plan.was))));
            }
            return Err(e.into());
        }
        let root = Path::new(&wt);
        for f in gone.iter().filter(|f| !f.in_the_way).map(|f| &f.path) {
            // One in the way: the checkout wrote over it.
            let Some(p) = inside(root, f) else { continue };
            if let Err(e) = remove_one(&p)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(plain(e));
            }
            let mut dir = Path::new(f).parent();
            while let Some(d) = dir.filter(|d| !d.as_os_str().is_empty()) {
                let Some(dp) = inside(root, &d.to_string_lossy()) else { break };
                if std::fs::remove_dir(dp).is_err() {
                    break; // not empty
                }
                dir = d.parent();
            }
        }
        Ok(())
    }

    /// `CopyIncluded`: the ignored files the repository's .worktreeinclude
    /// names (gitignore syntax, as Claude Code reads it) copied into the
    /// session's worktree: local settings such as signing configuration or
    /// .env, which a checkout cannot bring. A named file that git does not
    /// ignore is left out, so a snapshot never commits it.
    pub(crate) async fn copy_included(&self, ctx: &Ctx, repo: &str, id: &str) -> Result<()> {
        if self.none {
            return Ok(());
        }
        let include = aide_base::paths::join(&[repo, ".worktreeinclude"]);
        let b = match std::fs::read_to_string(&include) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            r => r.map_err(plain)?,
        };
        // Both listings walk only the named paths when every pattern has
        // one; a bare name such as .env needs the whole tree.
        let specs: Vec<String> = match include_pathspecs(&b) {
            Some(s) => std::iter::once("--".to_string()).chain(s).collect(),
            None => Vec::new(),
        };
        let mut args = vec!["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory"];
        args.extend(specs.iter().map(String::as_str));
        let out = git(ctx, repo, &args).await?;
        if out.is_empty() {
            return Ok(());
        }
        // A directory ends with /.
        let ignored: Vec<&str> = out.strip_suffix('\0').unwrap_or(&out).split('\0').collect();
        let excl = format!("--exclude-from={include}");
        let mut args = vec!["ls-files", "-z", "--others", "--ignored", &excl];
        args.extend(specs.iter().map(String::as_str));
        let out = git(ctx, repo, &args).await?;
        let mut errs = Vec::new();
        for rel in out.strip_suffix('\0').unwrap_or(&out).split('\0') {
            if rel.is_empty() || !ignored.iter().any(|p| *p == rel || (p.ends_with('/') && rel.starts_with(p))) {
                continue;
            }
            let src = Path::new(repo).join(rel);
            let dst = Path::new(&self.path(id)).join(rel);
            if let Err(e) = copy_included(&src, &dst) {
                errs.push(e.to_string());
            }
        }
        if errs.is_empty() { Ok(()) } else { Err(plain(errs.join("\n"))) }
    }

    /// `Remove`: the worktree goes, its branch stays. The worktree and its
    /// metadata are deleted directly (what git worktree prune does for a
    /// vanished worktree) because git worktree remove also reads every
    /// worktree first.
    pub(crate) async fn remove(&self, ctx: &Ctx, repo: &str, id: &str) -> Result<()> {
        let wt = self.path(id);
        if self.none {
            return remove_all(&wt);
        }
        let b = std::fs::read_to_string(Path::new(&wt).join(".git"));
        let mut safe_admin = None;
        if let Ok(b) = &b {
            // git writes / on Windows too.
            let admin = PathBuf::from(b.trim_start_matches("gitdir:").trim());
            if admin.is_absolute()
                && let (Ok(common), Ok(real_admin)) =
                    (aide_base::paths::real(Path::new(repo).join(".git")), aide_base::paths::real(&admin))
                && let Ok(rel) = real_admin.strip_prefix(common.join("worktrees"))
                && rel.components().count() >= 1
                && rel.components().all(|c| matches!(c, Component::Normal(_)))
            {
                safe_admin = Some(real_admin);
            }
        }
        let Some(admin) = safe_admin else {
            let _unlock = self.lock(repo).await;
            git(ctx, repo, &["worktree", "remove", "--force", &wt.replace('\\', "/")]).await?;
            return Ok(());
        };
        remove_all(&wt)?;
        remove_all(&admin.to_string_lossy())
    }

    /// `CleanupStale`: a worktree or branch left by an interrupted Create
    /// whose result was never stored (before any turn ran) removed.
    pub(crate) async fn cleanup_stale(&self, ctx: &Ctx, repo: &str, id: &str) {
        let branch = format!("{SESSION_BRANCH_PREFIX}{id}");
        let has_wt = self.exists(id);
        let mut admin_path = None;
        if !self.none {
            let common = plain_git_dir(repo);
            if !common.is_empty() {
                let p = Path::new(&common).join("worktrees").join(id);
                if p.exists() {
                    admin_path = Some(p);
                }
            }
        }
        let has_branch = !self.none && !read_ref(repo, &format!("refs/heads/{branch}")).is_empty();
        if !has_wt && admin_path.is_none() && !has_branch {
            return;
        }
        if has_wt {
            let _ = self.remove(ctx, repo, id).await;
            let _ = std::fs::remove_dir_all(self.path(id));
        }
        if let Some(p) = admin_path {
            let _ = std::fs::remove_dir_all(p);
        }
        if !self.none {
            self.prune(ctx, repo).await;
            if resolve_ref(ctx, repo, &format!("refs/heads/{branch}")).await.is_ok() {
                let _ = git(ctx, repo, &["branch", "-D", &branch]).await;
            }
        }
    }

    /// `Unsaved`: what the session's worktree holds that its last snapshot
    /// does not: the paths a snapshot would commit now (tracked and
    /// untracked files, not ignored ones: what Snapshot takes and Reset
    /// puts back), and the files where HEAD's tree differs from the session
    /// branch's when HEAD was moved off it. None: removing the worktree
    /// loses nothing a turn made. repo may be the worktree itself (its
    /// project is gone).
    pub(crate) async fn unsaved(&self, ctx: &Ctx, repo: &str, id: &str) -> Result<Vec<String>> {
        let wt = self.path(id);
        let out = git(
            ctx,
            &wt,
            &[
                "-c",
                "core.quotepath=false",
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=normal",
                "--ignore-submodules=none",
            ],
        )
        .await?;
        let mut paths: Vec<String> = Vec::new();
        let entries: Vec<&str> = out.split('\0').collect();
        let mut i = 0;
        while i < entries.len() {
            let e = entries[i];
            i += 1;
            if e.len() < 4 {
                continue;
            }
            paths.push(e[3..].to_string());
            if e.starts_with('R') || e.starts_with('C') {
                i += 1; // -z puts a rename's source next
            }
        }
        let (branch, _) = session_branch(ctx, repo, id).await;
        if on_branch(&wt, &branch) {
            return Ok(paths);
        }
        let branch = format!("refs/heads/{branch}");
        let trees = git(ctx, &wt, &["rev-parse", "HEAD^{tree}", &format!("{branch}^{{tree}}")]).await?;
        let t: Vec<&str> = trees.split_whitespace().collect();
        if t.len() == 2 && t[0] != t[1] {
            let moved =
                git(ctx, &wt, &["-c", "core.quotepath=false", "diff", "--name-only", "-z", &branch, "HEAD", "--"])
                    .await?;
            for p in moved.split('\0') {
                if !p.is_empty() && !paths.iter().any(|x| x == p) {
                    paths.push(p.to_string());
                }
            }
        }
        Ok(paths)
    }

    /// `Prune`: git's metadata of worktrees that are gone.
    pub(crate) async fn prune(&self, ctx: &Ctx, repo: &str) {
        let _unlock = self.lock(repo).await;
        let _ = git(ctx, repo, &["worktree", "prune"]).await;
    }

    /// `syncClone`: dir made a clone of url, or every branch of url fetched
    /// into the clone already there (refs/remotes/origin/*). The clone has
    /// no checkout of its own: sessions work in worktrees of it.
    pub(crate) async fn sync_clone(&self, ctx: &Ctx, url: &str, dir: &str) -> std::result::Result<(), WsErr> {
        let _unlock = self.lock(&format!("clone {dir}")).await;
        if Path::new(dir).join(".git").exists() {
            git(ctx, dir, &["remote", "set-url", "origin", url]).await?;
            git_remote_within(
                ctx,
                Duration::ZERO,
                dir,
                &["fetch", "--quiet", "--prune", "--no-recurse-submodules", "origin"],
            )
            .await?;
            return Ok(());
        }
        let parent = Path::new(dir).parent().unwrap_or(Path::new("."));
        aide_base::gofile::mkdir_all(parent, 0o700)?;
        // Into a new folder, then in place: a stopped clone leaves no half one.
        let tmp = TempDir::new(parent, ".clone-")?;
        git_remote_within(ctx, Duration::ZERO, &tmp.path(), &["clone", "--quiet", "--no-checkout", url, "."]).await?;
        std::fs::rename(tmp.path(), dir)?;
        Ok(())
    }
}

/// `os.RemoveAll`: nothing there is no error.
fn remove_all(p: &str) -> Result<()> {
    match std::fs::remove_dir_all(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            // A file, not a folder.
            if std::fs::symlink_metadata(p).is_ok_and(|m| !m.is_dir()) {
                return std::fs::remove_file(p).map_err(plain);
            }
            Err(plain(e))
        }
        _ => Ok(()),
    }
}

/// `os.MkdirTemp`, removed (if still there) when dropped.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub(crate) fn new(parent: &Path, prefix: &str) -> std::io::Result<TempDir> {
        for _ in 0..100 {
            let mut b = [0u8; 6];
            rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut b);
            let name = format!("{prefix}{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>());
            let p = parent.join(name);
            match std::fs::create_dir(&p) {
                Ok(()) => return Ok(TempDir(p)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::other("no temporary folder could be made"))
    }

    pub(crate) fn path(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `remoteBranch`: the branch of GitHub repository r a session
/// starts from: branch, which r must have, or r's default one.
pub(crate) async fn remote_branch(r: &crate::repo::GithubRepo, branch: &str) -> Result<String> {
    let ctx = Ctx::none();
    let unreachable = |e: GitErr| {
        cerr(
            ErrorCode::FailedPrecondition,
            format!(
                "this machine cannot reach GitHub repository {r} with its own git login: {e}; sign in on the machine (gh auth login, or git's credentials or ssh key) or check the repository's name"
            ),
        )
    };
    if branch.is_empty() {
        let out = git_remote(&ctx, "", &["ls-remote", "--symref", &r.url, "HEAD"]).await.map_err(unreachable)?;
        for line in out.split('\n') {
            if let Some(b) = line.strip_prefix("ref: refs/heads/").and_then(|x| x.strip_suffix("\tHEAD")) {
                return Ok(b.to_string());
            }
        }
        return Err(cerr(
            ErrorCode::FailedPrecondition,
            format!("GitHub repository {r} has no default branch (is it empty?)"),
        ));
    }
    if branch.starts_with('-') || !valid_refs(&ctx, "", &[&format!("refs/heads/{branch}")]).await {
        return Err(cerr(
            ErrorCode::InvalidArgument,
            format!("{} is not a branch name", aide_base::goquote::quote(branch)),
        ));
    }
    let out = git_remote(&ctx, "", &["ls-remote", "--heads", &r.url, &format!("refs/heads/{branch}")])
        .await
        .map_err(unreachable)?;
    if out.trim().is_empty() {
        return Err(cerr(
            ErrorCode::NotFound,
            format!("GitHub repository {r} has no branch {}", aide_base::goquote::quote(branch)),
        ));
    }
    Ok(branch.to_string())
}

impl Sessions {
    /// `s.ws`: this machine's session worktrees.
    pub(crate) fn ws(&self) -> Workspace {
        Workspace { none: self.ws_none(), root: aide_base::paths::join(&[&self.data_dir, "worktrees"]) }
    }

    /// `ws.Path`: the worktree of session id.
    pub(crate) fn ws_path(&self, id: &str) -> String {
        aide_base::paths::join(&[&self.data_dir, "worktrees", id])
    }

    /// `ws.Exists`.
    pub(crate) fn ws_exists(&self, id: &str) -> bool {
        std::fs::metadata(self.ws_path(id)).is_ok()
    }

    /// `ws.none`: git worktrees are off (WorkspaceMode "none").
    pub(crate) fn ws_none(&self) -> bool {
        self.machine().is_some_and(|n| n.cfg.workspace_mode == "none")
    }

    /// `fetchRepo`: the clone of the session's GitHub repository brought up
    /// to date, or made, before its worktree is; nothing for a project's
    /// session.
    pub(crate) async fn fetch_repo(
        &self,
        ctx: &Ctx,
        l: &Arc<Live>,
        dir: &str,
    ) -> std::result::Result<(), aide_provider::Error> {
        let (repo, url, id) = {
            let st = l.mu.lock().unwrap();
            (st.row.repo.clone(), st.row.repo_url.clone(), st.row.id.clone())
        };
        if repo.is_empty() {
            return Ok(());
        }
        let start = std::time::Instant::now();
        if let Err(e) = self.ws().sync_clone(ctx, &url, dir).await {
            return Err(aide_provider::fail(
                FailureKind::FAILURE_KIND_START_FAILED,
                format!(
                    "Cannot clone or fetch GitHub repository {repo} into {dir} with this machine's git login: {e}."
                ),
            ));
        }
        self.info(
            "fetched the repository",
            &[("session", id), ("repo", repo), ("took", format!("{}ms", start.elapsed().as_millis()))],
        );
        Ok(())
    }

    /// prepare's worktree: the session's branch checked out
    /// again when it has one (its directory went), else the repository
    /// fetched, what an interrupted start left removed, and a worktree made
    /// at base_ref, which is fetched by itself when it is not here yet;
    /// then the .worktreeinclude files copied. Its base commit and branch.
    pub(crate) async fn ws_prepare(
        &self,
        cancel: &CancellationToken,
        l: &Arc<Live>,
        proj: &crate::store::Project,
        base_ref: &str,
        branch: &str,
        id: &str,
    ) -> std::result::Result<(String, String), aide_provider::Error> {
        let ctx = Ctx::with_token(cancel);
        let ws = self.ws();
        let fail = |e: WsErr| match e {
            WsErr::BaseRef(b) => aide_provider::fail(
                FailureKind::FAILURE_KIND_BASE_REF_UNAVAILABLE,
                format!(
                    "Cannot create the worktree for project {}: base ref {} does not resolve to a commit in local repository {}{}.",
                    aide_base::goquote::quote(&proj.id),
                    aide_base::goquote::quote(&b.rf),
                    aide_base::goquote::quote(&proj.path),
                    b.upstream()
                ),
            ),
            WsErr::Other(s) => aide_provider::Error::new(s),
        };
        let made = if !branch.is_empty() {
            // The directory can disappear while the branch still holds
            // earlier turns: that work comes back, the base stays.
            ws.restore(&ctx, &proj.path, id).await.map(|_| (base_ref.to_string(), branch.to_string())).map_err(fail)?
        } else {
            self.fetch_repo(&ctx, l, &proj.path).await?;
            // An earlier start interrupted before its branch was stored may
            // have left one behind.
            ws.cleanup_stale(&ctx, &proj.path, id).await;
            match ws.create(&ctx, &proj.path, base_ref, id).await {
                Err(WsErr::BaseRef(_)) => {
                    // Missing here may only mean not fetched yet (a tag CI
                    // pushed, a branch pushed from elsewhere): that ref
                    // alone is fetched, and the worktree starts from it.
                    let start = std::time::Instant::now();
                    let (local, remote) = ws.fetch_ref(&ctx, &proj.path, base_ref).await.map_err(fail)?;
                    self.info(
                        "fetched the base ref",
                        &[
                            ("session", id.into()),
                            ("ref", base_ref.into()),
                            ("remote", remote),
                            ("took", format!("{}ms", start.elapsed().as_millis())),
                        ],
                    );
                    ws.create(&ctx, &proj.path, &local, id).await.map_err(fail)?
                }
                r => r.map_err(fail)?,
            }
        };
        if let Err(e) = ws.copy_included(&ctx, &proj.path, id).await {
            self.warn("copying .worktreeinclude files", &[("session", id.into()), ("err", crate::go_text(&e))]);
        }
        if let Err(e) = ws.copy_antigravity_ignore(&ctx, &proj.path, id).await {
            self.warn("copying .antigravityignore", &[("session", id.into()), ("err", crate::go_text(&e))]);
        }
        Ok(made)
    }
}

#[cfg(test)]
#[path = "workspace/tests.rs"]
pub(crate) mod tests;
