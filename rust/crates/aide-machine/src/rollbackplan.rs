//! `rollbackplan.go` (M3.3): what putting a session's worktree at a commit
//! does to its files (工单 #310), read from the worktree as it stands: the
//! preview shows it, and Workspace::reset does it and nothing else.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use aide_proto::aide::session::v1::{RollbackFile, RollbackFileChange, RollbackPreview};
use connectrpc::ErrorCode;
use sha2::Digest as _;

use crate::sessions::reason;
use crate::workspace::{Ctx, TempDir, Workspace, git, resolve_ref, session_branch};
use crate::{Result, plain};

/// `rollbackListed`: how many files each list of a preview sends at most.
pub(crate) const ROLLBACK_LISTED: usize = 200;

const REVERTED: RollbackFileChange = RollbackFileChange::ROLLBACK_FILE_CHANGE_REVERTED;
const DELETED: RollbackFileChange = RollbackFileChange::ROLLBACK_FILE_CHANGE_DELETED;
const RESTORED: RollbackFileChange = RollbackFileChange::ROLLBACK_FILE_CHANGE_RESTORED;
const UNSTAGED: RollbackFileChange = RollbackFileChange::ROLLBACK_FILE_CHANGE_UNSTAGED;

/// `planFile`: its path is as git gives it, from the worktree's root,
/// with /.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlanFile {
    pub(crate) path: String,
    pub(crate) change: RollbackFileChange,
    pub(crate) uncommitted: bool,
    pub(crate) in_the_way: bool,
    /// In the index.
    pub(crate) staged: bool,
}

impl PlanFile {
    fn new(path: &str) -> PlanFile {
        PlanFile {
            path: path.into(),
            change: RollbackFileChange::ROLLBACK_FILE_CHANGE_UNSPECIFIED,
            uncommitted: false,
            in_the_way: false,
            staged: false,
        }
    }
}

/// `rollbackPlan`.
#[derive(Clone, Debug, Default)]
pub(crate) struct RollbackPlan {
    pub(crate) commit: String,
    /// Where the session branch is.
    pub(crate) was: String,
    /// RollbackPreview.token.
    pub(crate) token: String,
    /// Tracked files that change; untracked ones a snapshot holds as they
    /// are, which go; and those no snapshot holds, kept unless the owner
    /// says.
    pub(crate) changed: Vec<PlanFile>,
    pub(crate) removed: Vec<PlanFile>,
    pub(crate) fresh: Vec<PlanFile>,
}

impl RollbackPlan {
    /// `proto`.
    pub(crate) fn proto(&self, turn: u32) -> RollbackPreview {
        let list = |files: &[PlanFile]| -> Vec<RollbackFile> {
            files
                .iter()
                .take(ROLLBACK_LISTED)
                .map(|f| RollbackFile {
                    path: f.path.clone(),
                    change: f.change.into(),
                    uncommitted: f.uncommitted,
                    in_the_way: f.in_the_way,
                    ..Default::default()
                })
                .collect()
        };
        RollbackPreview {
            token: self.token.clone(),
            turn,
            changed: list(&self.changed),
            changed_count: self.changed.len() as u32,
            removed: list(&self.removed),
            removed_count: self.removed.len() as u32,
            new_files: list(&self.fresh),
            new_count: self.fresh.len() as u32,
            uncommitted_count: self.changed.iter().filter(|f| f.uncommitted).count() as u32,
            in_the_way_count: self.in_the_way().len() as u32,
            ..Default::default()
        }
    }

    /// `inTheWay`: the files no snapshot holds that cannot be kept.
    pub(crate) fn in_the_way(&self) -> Vec<String> {
        self.fresh.iter().filter(|f| f.in_the_way).map(|f| f.path.clone()).collect()
    }
}

/// `rawChange`: one entry of git's raw diff: the blobs of a path on each
/// side ("" for none, or not known) and its status.
#[derive(Clone, Debug, Default)]
struct RawChange {
    old: String,
    new: String,
    status: String,
}

/// `rawDiff`: git's raw diff (args) by path. Submodules are left out: a
/// checkout leaves their folders alone.
async fn raw_diff(ctx: &Ctx, dir: &str, args: &[&str]) -> Result<HashMap<String, RawChange>> {
    let mut a = vec![
        "diff",
        "--raw",
        "-z",
        "--no-abbrev",
        "--no-renames",
        "--no-relative",
        "--no-ext-diff",
        "--ignore-submodules=all",
    ];
    a.extend_from_slice(args);
    let out = git(ctx, dir, &a).await?;
    let blob = |oid: &str| if oid.trim_matches('0').is_empty() { String::new() } else { oid.to_string() };
    let mut m = HashMap::new();
    let parts: Vec<&str> = out.split('\0').collect(); // ":oldmode newmode old new status", path, …
    let mut i = 0;
    while i + 1 < parts.len() {
        let f: Vec<&str> = parts[i].split_whitespace().collect();
        if f.len() != 5 {
            return Err(plain(format!("git diff: unexpected {}", aide_base::goquote::quote(parts[i]))));
        }
        m.insert(parts[i + 1].to_string(), RawChange { old: blob(f[2]), new: blob(f[3]), status: f[4].into() });
        i += 2;
    }
    Ok(m)
}

/// `planRollback`: what putting session id's worktree at commit does.
/// snapshots are the commits the session's files were recorded at, its
/// base among them: a file no snapshot holds, at its path and as it is, is
/// one only the worktree has. Whether a new file was staged makes no
/// difference: git's own checkout would delete it.
pub(crate) async fn plan_rollback(
    w: &Workspace,
    ctx: &Ctx,
    repo: &str,
    id: &str,
    commit: &str,
    snapshots: &[String],
) -> Result<RollbackPlan> {
    let wt = w.path(id);
    readable(ctx, &wt, commit).await?;
    let mut p = RollbackPlan { commit: commit.into(), ..Default::default() };
    p.was = resolve_ref(ctx, repo, &format!("refs/heads/{}", session_branch(ctx, repo, id).await)).await?;
    let head = match git(ctx, &wt, &["rev-parse", "--verify", "-q", "HEAD^{commit}"]).await {
        Ok(h) => h.trim().to_string(),
        Err(e) => {
            if ctx.err().is_some() {
                return Err(e.into());
            }
            p.was.clone() // the agent is on a branch without commits
        }
    };
    let to_target = raw_diff(ctx, &wt, &[commit, "--"]).await?; // the tracked files, against the target
    let since_head = raw_diff(ctx, &wt, &[&head, "--"]).await?;
    let staged_since_head = raw_diff(ctx, &wt, &["--cached", &head, "--"]).await?;
    let staged_to_target = raw_diff(ctx, &wt, &["--cached", commit, "--"]).await?;
    let index = git(ctx, &wt, &["ls-files", "-s", "-z"]).await?;
    let others = git(ctx, &wt, &["ls-files", "-z", "--others", "--exclude-standard"]).await?;

    // Files of the owner's or the agent's own: not in the index, or only
    // there.
    let mut fresh: BTreeMap<String, PlanFile> = BTreeMap::new();
    for f in others.split('\0') {
        if !f.is_empty() && !f.ends_with('/') {
            // A repository of its own ends with /: never cleaned.
            fresh.insert(f.into(), PlanFile::new(f));
        }
    }
    for (f, c) in &since_head {
        if c.status == "A" {
            let mut n = PlanFile::new(f);
            n.staged = true;
            fresh.insert(f.clone(), n);
        }
    }
    mark_in_the_way(ctx, &wt, &to_target, &index, &mut fresh).await?;

    let held = held_blobs(ctx, &wt, commit, snapshots, !fresh.is_empty()).await?;
    let mut content: BTreeMap<String, String> = BTreeMap::new(); // for the token: what each file not HEAD's holds
    let mut known = Vec::new();
    for f in fresh.keys() {
        content.insert(f.clone(), file_content(ctx, &wt, f)?);
        if held.contains_key(f) || to_target.get(f).is_some_and(|t| !t.old.is_empty()) {
            known.push(f.clone());
        }
    }
    let blobs = blob_ids(ctx, &wt, &known).await?;
    let none = RawChange::default();
    for (f, mut n) in fresh.clone() {
        let target = to_target.get(&f);
        let differs = target.is_some();
        let target = target.unwrap_or(&none);
        let b = blobs.get(&f).cloned().unwrap_or_default();
        let is_held = !b.is_empty() && held.get(&f).is_some_and(|h| h.contains(&b));
        if (!b.is_empty() && b == target.old) || (n.staged && !differs) {
            // As the target has it.
        } else if is_held && !target.old.is_empty() {
            let mut c = PlanFile::new(&f);
            c.change = REVERTED;
            p.changed.push(c);
        } else if is_held {
            n.change = DELETED;
            p.removed.push(n);
        } else {
            n.change = DELETED;
            n.uncommitted = true;
            if !target.old.is_empty() {
                n.change = REVERTED;
                n.in_the_way = true;
            }
            p.fresh.push(n);
        }
    }
    for (f, c) in &to_target {
        if fresh.contains_key(f) {
            continue;
        }
        let mut n = PlanFile::new(f);
        n.change = match c.status.as_str() {
            "D" => RESTORED,
            "A" => DELETED,
            _ => REVERTED,
        };
        let work = since_head.get(f);
        let staged = staged_since_head.get(f);
        n.uncommitted = work.is_some_and(|w| w.status != "D") || staged.is_some_and(|s| s.status != "D");
        p.changed.push(n);
    }
    for (f, c) in &staged_since_head {
        // The file is as the target has it, what is staged is not.
        if let Some(t) = staged_to_target.get(f)
            && !to_target.contains_key(f)
            && !fresh.contains_key(f)
            && c.status != "D"
            && t.status != "D"
        {
            let mut n = PlanFile::new(f);
            n.change = UNSTAGED;
            n.uncommitted = true;
            p.changed.push(n);
        }
    }
    for l in [&mut p.changed, &mut p.removed, &mut p.fresh] {
        l.sort_by(|a, b| a.path.cmp(&b.path));
    }

    for f in since_head.keys() {
        if !content.contains_key(f) {
            content.insert(f.clone(), file_content(ctx, &wt, f)?);
        }
    }
    let mut h = sha2::Sha256::new();
    h.update(format!("{commit} {} {head} {snapshots:?}\n{index:?}\n{others:?}\n", p.was));
    for (f, c) in &content {
        h.update(format!("{f:?} {c}\n"));
    }
    p.token = crate::checkpoints::hex(&h.finalize());
    Ok(p)
}

/// `readable`: an error when the repository lacks objects of commit:
/// nothing is touched then. A partial clone's are fetched as the checkout
/// needs them.
pub(crate) async fn readable(ctx: &Ctx, repo: &str, commit: &str) -> Result<()> {
    let missing = crate::checkpoints::missing_objects(ctx, repo, commit).await;
    if missing.is_empty() {
        return Ok(());
    }
    if let Ok(out) = git(ctx, repo, &["config", "--get-regexp", r"^remote\..*\.promisor$"]).await
        && out.contains("true")
    {
        return Ok(());
    }
    Err(plain(missing))
}

/// `markInTheWay`: marks in fresh what is on disk, but not in the index,
/// where the target puts files that are not there now: the file itself, a
/// file where it needs a folder, or the files of a folder where it needs a
/// file. Ignored files are added to fresh: a checkout overwrites them as
/// well. A repository of its own there is refused outright, as a checkout
/// would delete it whole.
async fn mark_in_the_way(
    ctx: &Ctx,
    wt: &str,
    to_target: &HashMap<String, RawChange>,
    index: &str,
    fresh: &mut BTreeMap<String, PlanFile>,
) -> Result<()> {
    struct Look {
        fold: bool,
        tracked: HashSet<String>,
        names: HashMap<String, String>, // fresh's own spelling of them
    }
    let mut look: Option<Look> = None;
    let key = |fold: bool, f: &str| if fold { f.to_lowercase() } else { f.to_string() };
    let mut adds: Vec<String> = Vec::new();
    // What is under the target's deleted or retyped paths; looked at once.
    let mut dirs: HashMap<String, bool> = HashMap::new(); // folders already looked at: true, there
    let mut found: Vec<String> = Vec::new();
    for (f, c) in to_target {
        if c.status != "D" && c.status != "T" {
            continue;
        }
        if let Some(why) = ctx.err() {
            return Err(plain(why));
        }
        let mut there = true;
        for (i, b) in f.bytes().enumerate() {
            if !there {
                break;
            }
            if b != b'/' {
                continue;
            }
            let d = &f[..i];
            let seen = match dirs.get(d) {
                Some(s) => *s,
                None => {
                    let st = std::fs::symlink_metadata(Path::new(wt).join(d));
                    let seen = st.as_ref().is_ok_and(|m| m.is_dir());
                    if st.is_ok() && !seen {
                        found.push(d.to_string());
                    }
                    dirs.insert(d.to_string(), seen);
                    seen
                }
            };
            there = seen;
        }
        if !there {
            continue;
        }
        let abs = Path::new(wt).join(f);
        let Ok(st) = std::fs::symlink_metadata(&abs) else { continue };
        if !st.is_dir() {
            found.push(f.clone());
            continue;
        }
        let mut stack = vec![abs];
        while let Some(d) = stack.pop() {
            let rd = std::fs::read_dir(&d).map_err(plain)?;
            for e in rd {
                let e = e.map_err(plain)?;
                let p = e.path();
                let rel = p.strip_prefix(wt).unwrap_or(&p).to_string_lossy().replace('\\', "/");
                if e.file_name() == ".git" {
                    let parent = rel.rsplit_once('/').map_or(".", |(a, _)| a).to_string();
                    return Err(reason(
                        ErrorCode::FailedPrecondition,
                        "rollback_repository_in_the_way",
                        format!(
                            "{parent} is a git repository of its own, where the target has a file: rolling back would delete it; move it out of the worktree first"
                        ),
                        &[("path", &parent)],
                    ));
                }
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    stack.push(p);
                } else {
                    found.push(rel);
                }
            }
        }
    }
    for f in found {
        if look.is_none() {
            let out = git(ctx, wt, &["config", "--type=bool", "--get", "core.ignorecase"]).await; // an error: not set
            if let Some(why) = ctx.err() {
                return Err(plain(why));
            }
            let fold = out.is_ok_and(|o| o.trim() == "true");
            let tracked =
                index.split('\0').filter_map(|e| e.split_once('\t')).map(|(_, name)| key(fold, name)).collect();
            let names = fresh.keys().map(|n| (key(fold, n), n.clone())).collect();
            look = Some(Look { fold, tracked, names });
        }
        let l = look.as_ref().unwrap();
        let name = match l.names.get(&key(l.fold, &f)) {
            Some(n) => n.clone(),
            None if l.tracked.contains(&key(l.fold, &f)) => continue,
            None => f.clone(),
        };
        adds.push(name);
    }
    for name in adds {
        let n = fresh.entry(name.clone()).or_insert_with(|| PlanFile::new(&name));
        n.in_the_way = true;
    }
    Ok(())
}

/// `heldBlobs`: by path, what the snapshots hold of the paths that are not
/// the same in all of them and the target: each one's changes from the one
/// before. A snapshot that cannot be read holds nothing.
async fn held_blobs(
    ctx: &Ctx,
    wt: &str,
    target: &str,
    snapshots: &[String],
    needed: bool,
) -> Result<HashMap<String, HashSet<String>>> {
    let mut held: HashMap<String, HashSet<String>> = HashMap::new();
    if !needed {
        return Ok(held);
    }
    let mut prev = target.to_string();
    for c in snapshots {
        if *c == prev {
            continue;
        }
        let diff = raw_diff(ctx, wt, &[&prev, c, "--"]).await;
        if let Some(why) = ctx.err() {
            return Err(plain(why));
        }
        let Ok(diff) = diff else { continue };
        for (f, ch) in diff {
            let h = held.entry(f).or_default();
            for b in [ch.old, ch.new] {
                if !b.is_empty() {
                    h.insert(b);
                }
            }
        }
        prev = c.clone();
    }
    Ok(held)
}

/// `fileContent`: names what f in the worktree is and holds.
fn file_content(ctx: &Ctx, wt: &str, f: &str) -> Result<String> {
    if let Some(why) = ctx.err() {
        return Err(plain(why));
    }
    let abs = Path::new(wt).join(f);
    let Ok(st) = std::fs::symlink_metadata(&abs) else { return Ok("gone".into()) };
    if st.file_type().is_symlink() {
        let to = std::fs::read_link(&abs).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        return Ok(format!("link {to:?}"));
    }
    let mode = mode_of(&st);
    if !st.is_file() {
        return Ok(format!("other {mode:o}"));
    }
    match std::fs::File::open(&abs).and_then(|mut fh| {
        let mut h = sha2::Sha256::new();
        std::io::copy(&mut fh, &mut h)?;
        Ok(h.finalize())
    }) {
        Ok(sum) => Ok(format!("{mode:o} {}", crate::checkpoints::hex(&sum))),
        // It may not be read: what can be told of it.
        Err(_) => {
            let ns = st
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            Ok(format!("unreadable {mode:o} {} {ns}", st.len()))
        }
    }
}

#[cfg(unix)]
fn mode_of(st: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    st.permissions().mode()
}

#[cfg(not(unix))]
fn mode_of(st: &std::fs::Metadata) -> u32 {
    if st.permissions().readonly() { 0o444 } else { 0o666 }
}

/// `blobIDs`: the blob git would store each file as (none when it cannot
/// be read), in the repository's own object format.
async fn blob_ids(ctx: &Ctx, wt: &str, files: &[String]) -> Result<HashMap<String, String>> {
    let mut ids = HashMap::new();
    let mut regular = Vec::new();
    let mut links = Vec::new();
    for f in files {
        let abs = Path::new(wt).join(f);
        let Ok(st) = std::fs::symlink_metadata(&abs) else { continue };
        if st.file_type().is_symlink() {
            if let Ok(to) = std::fs::read_link(&abs) {
                links.push((f.clone(), to.to_string_lossy().into_owned()));
            }
            continue;
        }
        if !st.is_file() || std::fs::File::open(&abs).is_err() {
            continue;
        }
        regular.push(f.clone());
    }
    if !links.is_empty() {
        // A link's blob is its target: hashed as a file holding it, unfiltered.
        let tmp = TempDir::new(&std::env::temp_dir(), "aide-links-").map_err(plain)?;
        for (i, (f, to)) in links.iter().enumerate() {
            let p = aide_base::paths::join(&[&tmp.path(), &i.to_string()]);
            std::fs::write(&p, to).map_err(plain)?;
            if let Ok(id) = git(ctx, wt, &["hash-object", "--no-filters", &p]).await {
                ids.insert(f.clone(), id.trim().to_string());
            }
        }
    }
    for batch in in_batches(&regular) {
        let mut args = vec!["hash-object", "--"];
        args.extend(batch.iter().map(String::as_str));
        let out = git(ctx, wt, &args).await?;
        for (i, id) in out.split_whitespace().enumerate() {
            if let Some(f) = batch.get(i) {
                ids.insert(f.clone(), id.to_string());
            }
        }
    }
    Ok(ids)
}

/// `inBatches`: the paths in runs that fit a command line anywhere.
pub(crate) fn in_batches(paths: &[String]) -> Vec<&[String]> {
    let mut out = Vec::new();
    let mut rest = paths;
    while !rest.is_empty() {
        let (mut n, mut size) = (0, 0);
        while n < rest.len() && (n == 0 || size + rest[n].len() < 16 << 10) {
            size += rest[n].len() + 3;
            n += 1;
        }
        out.push(&rest[..n]);
        rest = &rest[n..];
    }
    out
}
