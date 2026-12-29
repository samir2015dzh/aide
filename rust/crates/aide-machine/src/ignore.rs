//! `ignore.go`: a project's `.antigravityignore` (工单 #216): read and
//! written for the owner, and copied into a session's worktree, kept out of
//! git there.

use std::path::Path;

use aide_agy::agyignore::{FILE_NAME, MAX_BYTES};
use aide_proto::aide::machine::v1::{GetProjectIgnoreResponse, SetProjectIgnoreResponse};
use connectrpc::ErrorCode;

use crate::audit::AuditRecord;
use crate::store::Project;
use crate::workspace::{Ctx, Workspace, git};
use crate::{Machine, Result, cerr, plain};

fn io_err(e: std::io::Error, what: &str) -> crate::Error {
    plain(format!("{what}: {e}"))
}

impl Machine {
    fn ignore_project(&self, project_id: &str) -> Result<Project> {
        if project_id.trim().is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, "which project?"));
        }
        self.st.project(project_id)?.ok_or_else(|| cerr(ErrorCode::NotFound, format!("no project {project_id:?} here")))
    }

    /// `GetProjectIgnore`: reads the project's `.antigravityignore`.
    pub(crate) fn get_project_ignore(&self, project_id: &str) -> Result<GetProjectIgnoreResponse> {
        let proj = self.ignore_project(project_id)?;
        let path = Path::new(&proj.path).join(FILE_NAME);
        let shown = path.to_string_lossy().into_owned();
        let lst = match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(GetProjectIgnoreResponse {
                    project_id: proj.id,
                    path: shown,
                    exists: false,
                    ..Default::default()
                });
            }
            Err(e) => return Err(io_err(e, &format!("lstat {shown}"))),
            Ok(m) => m,
        };
        if lst.file_type().is_symlink() || !lst.is_file() {
            return Err(cerr(ErrorCode::FailedPrecondition, format!("{FILE_NAME} is not a regular file")));
        }
        if lst.len() > MAX_BYTES {
            return Err(cerr(ErrorCode::InvalidArgument, format!("{FILE_NAME} exceeds {MAX_BYTES} bytes")));
        }
        let raw = std::fs::read(&path).map_err(|e| io_err(e, &format!("open {shown}")))?;
        Ok(GetProjectIgnoreResponse {
            project_id: proj.id,
            path: shown,
            exists: true,
            // Go's string(raw): bytes that are not UTF-8 go as they are,
            // which protobuf then refuses; here they show as U+FFFD.
            content: String::from_utf8_lossy(&raw).into_owned(),
            ..Default::default()
        })
    }

    /// `SetProjectIgnore`: writes the project's `.antigravityignore`, or
    /// removes it when content is blank.
    pub(crate) fn set_project_ignore(&self, project_id: &str, content: &str) -> Result<SetProjectIgnoreResponse> {
        if project_id.trim().is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, "which project?"));
        }
        if content.len() as u64 > MAX_BYTES {
            return Err(cerr(ErrorCode::InvalidArgument, format!("{FILE_NAME} exceeds {MAX_BYTES} bytes")));
        }
        let proj = self.ignore_project(project_id)?;
        let path = Path::new(&proj.path).join(FILE_NAME);
        let shown = path.to_string_lossy().into_owned();
        if let Ok(lst) = std::fs::symlink_metadata(&path)
            && (lst.file_type().is_symlink() || lst.is_dir())
        {
            return Err(cerr(ErrorCode::FailedPrecondition, format!("{FILE_NAME} is not a regular file")));
        }
        let (exists, detail) = if content.trim().is_empty() {
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(io_err(e, &format!("remove {shown}")));
                }
                _ => {}
            }
            (false, "removed".to_string())
        } else {
            write_file(&path, content.as_bytes()).map_err(|e| io_err(e, &format!("open {shown}")))?;
            (true, format!("bytes={}", content.len()))
        };
        self.changes().project(&proj.id);
        self.audit_log(AuditRecord {
            kind: "project.ignore".into(),
            subject: "owner".into(),
            action: proj.id.clone(),
            decision: "allow".into(),
            detail,
            ..Default::default()
        });
        Ok(SetProjectIgnoreResponse { path: shown, exists, ..Default::default() })
    }
}

/// Go's `os.WriteFile(path, b, 0o644)`.
fn write_file(path: &Path, b: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o644).open(path)?;
        f.write_all(b)
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, b)
    }
}

impl Workspace {
    /// `Workspace.CopyAntigravityIgnore`: copies an untracked
    /// `<repo>/.antigravityignore` into a session's git worktree wt and lists
    /// it in git's info/exclude, so it never shows in `git status` nor is
    /// committed by a snapshot (工单 #216).
    pub(crate) async fn copy_antigravity_ignore(&self, ctx: &Ctx, repo: &str, id: &str) -> Result<()> {
        if self.none {
            return Ok(());
        }
        let wt = &self.path(id);
        let src = Path::new(repo).join(FILE_NAME);
        let lst = match std::fs::symlink_metadata(&src) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(plain(e)),
            Ok(m) => m,
        };
        if lst.file_type().is_symlink() || !lst.is_file() || lst.len() > MAX_BYTES {
            return Ok(());
        }
        // Tracked in the worktree's commit: left as it is, so git status stays
        // clean.
        if git(ctx, wt, &["ls-files", "--error-unmatch", "--", FILE_NAME]).await.is_ok() {
            return Ok(());
        }
        let data = std::fs::read(&src).map_err(plain)?;
        let dst = Path::new(wt).join(FILE_NAME);
        if let Ok(d) = std::fs::symlink_metadata(&dst)
            && (d.file_type().is_symlink() || d.is_dir())
        {
            return Ok(());
        }
        // Excluded in both git's effective info/exclude (the common dir of a
        // linked worktree) and <worktree-gitdir>/info/exclude.
        let mut excludes: Vec<String> = Vec::new();
        let abs = |p: &str| {
            let p = Path::new(p);
            let full = if p.is_absolute() { p.to_path_buf() } else { Path::new(wt).join(p) };
            aide_base::paths::clean(&full.to_string_lossy())
        };
        if let Ok(gp) = git(ctx, wt, &["rev-parse", "--git-path", "info/exclude"]).await {
            let p = gp.trim();
            if !p.is_empty() {
                excludes.push(abs(p));
            }
        }
        if let Ok(gd) = git(ctx, wt, &["rev-parse", "--git-dir"]).await {
            let d = gd.trim();
            if !d.is_empty() {
                let p = aide_base::paths::clean(&Path::new(&abs(d)).join("info").join("exclude").to_string_lossy());
                if !excludes.contains(&p) {
                    excludes.push(p);
                }
            }
        }
        {
            let _held = self.lock(repo).await;
            for p in &excludes {
                let _ = ensure_git_exclude_entry(Path::new(p), FILE_NAME);
            }
        }
        write_file(&dst, &data).map_err(plain)
    }
}

/// `ensureGitExcludeEntry`: entry is a line of the exclude file.
fn ensure_git_exclude_entry(exclude: &Path, entry: &str) -> std::io::Result<()> {
    if let Some(d) = exclude.parent() {
        std::fs::create_dir_all(d)?;
    }
    let existing = std::fs::read(exclude).unwrap_or_default();
    let text = String::from_utf8_lossy(&existing);
    if text.split('\n').any(|l| {
        let t = l.trim();
        t == entry || t == format!("/{entry}")
    }) {
        return Ok(());
    }
    let mut b = existing.clone();
    if !b.is_empty() && b.last() != Some(&b'\n') {
        b.push(b'\n');
    }
    b.extend_from_slice(entry.as_bytes());
    b.push(b'\n');
    write_file(exclude, &b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclude_entry_once() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("info/exclude");
        ensure_git_exclude_entry(&p, FILE_NAME).unwrap();
        ensure_git_exclude_entry(&p, FILE_NAME).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), format!("{FILE_NAME}\n"));
        std::fs::write(&p, "*.log").unwrap();
        ensure_git_exclude_entry(&p, FILE_NAME).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), format!("*.log\n{FILE_NAME}\n"));
        std::fs::write(&p, format!("/{FILE_NAME}\n")).unwrap();
        ensure_git_exclude_entry(&p, FILE_NAME).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), format!("/{FILE_NAME}\n"));
    }

    #[tokio::test]
    async fn copies_untracked_ignore_into_worktree() {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        run(&["init", "-q"]);
        std::fs::write(repo.join("a"), "a").unwrap();
        run(&["add", "a"]);
        run(&["commit", "-qm", "a"]);
        let wt = d.path().join("wt");
        run(&["worktree", "add", "-q", &wt.to_string_lossy(), "HEAD"]);
        std::fs::write(repo.join(FILE_NAME), "secret/\n").unwrap();
        let ws = Workspace::new(&d.path().to_string_lossy());
        ws.copy_antigravity_ignore(&Ctx::none(), &repo.to_string_lossy(), "wt").await.unwrap();
        assert_eq!(std::fs::read_to_string(wt.join(FILE_NAME)).unwrap(), "secret/\n");
        let st = std::process::Command::new("git").args(["status", "--porcelain"]).current_dir(&wt).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&st.stdout), "", "the copy stays out of git status");
    }

    /// A session's worktree gets the project's untracked ignore file, and
    /// the status counts the session.
    #[tokio::test]
    async fn a_session_gets_the_ignore_file_and_is_counted() {
        use crate::sessions::tests_m16::{harness_with, wait_for};
        let lim = crate::sessions::Limits::default_limits();
        let max = lim.max_concurrent as u32;
        let h = harness_with(lim, vec![]);
        let repo = h.n.st.project("demo").unwrap().unwrap().path;
        std::fs::write(Path::new(&repo).join(FILE_NAME), "secret/\n").unwrap();
        let id = h.start_agent("fake", "say ok").await;
        wait_for("session idle", || h.n.status().sessions.get("idle") == Some(&1)).await;
        let wt = h.n.sessions.ws().path(&id);
        assert_eq!(std::fs::read_to_string(Path::new(&wt).join(FILE_NAME)).unwrap(), "secret/\n");
        let st = h.n.status();
        assert_eq!((st.max_sessions, st.running_sessions as usize), (max, h.n.sessions.running()));
    }
}
