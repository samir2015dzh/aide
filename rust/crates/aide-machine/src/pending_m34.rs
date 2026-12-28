//! Stand-ins for what M3.4 (workspace) ports of `workspace.go`: checking a
//! project's folder (`ValidateDir`, `ValidateRepo`), with git run plainly
//! (M3.4 brings Go's git helper: its environment, semaphore and timeouts).

use std::path::{Path, PathBuf};

/// `filepath.Abs` then `filepath.EvalSymlinks`.
fn abs_real(path: &str) -> Result<PathBuf, String> {
    let p = Path::new(path);
    let abs =
        if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().map_err(|e| e.to_string())?.join(p) };
    std::fs::canonicalize(&abs)
        .map_err(|e| format!("path does not exist: lstat {}: {}", abs.display(), aide_base::gofile::errno_text(&e)))
}

/// `ValidateDir`: the real path of the folder at path.
pub(crate) fn validate_dir(path: &str) -> Result<String, String> {
    let abs = abs_real(path)?;
    if !abs.is_dir() {
        return Err(format!("{path} is not a directory"));
    }
    Ok(abs.to_string_lossy().into_owned())
}

/// `ValidateRepo`: path is the top level of a git repository.
pub(crate) fn validate_repo(path: &str) -> Result<String, String> {
    let abs = abs_real(path)?;
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(&abs)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    let top = match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => return Err(format!("{path} is not a git repository")),
    };
    let top = std::fs::canonicalize(&top).map(|t| t.to_string_lossy().into_owned()).unwrap_or(top);
    let abs = abs.to_string_lossy().into_owned();
    if top != abs {
        return Err(format!("{path} is inside repository {top}; register the repository root"));
    }
    Ok(abs)
}

/// `git` run plainly in dir (M3.4 brings Go's helper): its output, or its
/// error, given up after timeout.
pub(crate) fn git_plain(dir: &str, args: &[&str], timeout: std::time::Duration) -> Result<String, String> {
    use std::io::Read as _;
    let mut cmd = std::process::Command::new("git");
    if !dir.is_empty() {
        cmd.current_dir(dir);
    }
    let mut child = cmd
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut out = child.stdout.take().expect("piped");
    let mut errs = child.stderr.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut o = String::new();
        let mut e = String::new();
        let _ = out.read_to_string(&mut o);
        let _ = errs.read_to_string(&mut e);
        (o, e)
    });
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10))
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("git {}: timed out", args.first().unwrap_or(&"")));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let (o, e) = reader.join().unwrap_or_default();
    if !status.success() {
        return Err(format!("git {}: {}", args.first().unwrap_or(&""), e.trim()));
    }
    Ok(o)
}

/// `remoteBranch` (repo.go): the branch of GitHub repository r a session
/// starts from: branch, which r must have, or r's default one.
pub(crate) async fn remote_branch(r: &crate::repo::GithubRepo, branch: &str) -> crate::Result<String> {
    use connectrpc::ErrorCode;
    let unreachable = |e: String| {
        crate::cerr(
            ErrorCode::FailedPrecondition,
            format!(
                "this machine cannot reach GitHub repository {r} with its own git login: {e}; sign in on the machine (gh auth login, or git's credentials or ssh key) or check the repository's name"
            ),
        )
    };
    let url = r.url.clone();
    let run = |args: Vec<String>| async move {
        tokio::task::spawn_blocking(move || {
            let a: Vec<&str> = args.iter().map(String::as_str).collect();
            git_plain("", &a, std::time::Duration::from_secs(60))
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    };
    if branch.is_empty() {
        let out = run(vec!["ls-remote".into(), "--symref".into(), url, "HEAD".into()]).await.map_err(unreachable)?;
        for line in out.lines() {
            if let Some(b) = line.strip_prefix("ref: refs/heads/").and_then(|r| r.strip_suffix("\tHEAD")) {
                return Ok(b.to_string());
            }
        }
        return Err(crate::cerr(
            ErrorCode::FailedPrecondition,
            format!("GitHub repository {r} has no default branch (is it empty?)"),
        ));
    }
    let valid =
        !branch.starts_with('-') && run(vec!["check-ref-format".into(), format!("refs/heads/{branch}")]).await.is_ok();
    if !valid {
        return Err(crate::cerr(
            ErrorCode::InvalidArgument,
            format!("{} is not a branch name", aide_base::goquote::quote(branch)),
        ));
    }
    let out = run(vec!["ls-remote".into(), "--heads".into(), url, format!("refs/heads/{branch}")])
        .await
        .map_err(unreachable)?;
    if out.trim().is_empty() {
        return Err(crate::cerr(
            ErrorCode::NotFound,
            format!("GitHub repository {r} has no branch {}", aide_base::goquote::quote(branch)),
        ));
    }
    Ok(branch.to_string())
}
