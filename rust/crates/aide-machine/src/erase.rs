//! `erase.go`: erasing everything (docs/erase-everything.md), the
//! machine's side. A refused machine fetches the owner's signed order,
//! verifies it against the root chain it holds, says it is erasing, and
//! `aided` erases what Aide keeps here ([`erase`]). Also herlegacy.go's
//! `HerData` and `EraseHer`, which `aided erase` and `aided uninstall` ask.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aide_identity::pb::EraseOrder;
use aide_proto::aide::relay::v1::{AckEraseRequest, GetInfoRequest};
use buffa::MessageField;

use crate::audit::AuditRecord;
use crate::{Config, Machine, Result, plain};

/// `FetchEraseOrder`: whether owner_id erased everything, its order
/// verified against trust (which takes the chain the order was signed
/// under, if it extends the held one). None without an order, or with one
/// that does not verify.
pub(crate) async fn fetch_erase_order(
    connector: &aide_peer::Connector,
    relay_url: &str,
    owner_id: &str,
    trust: Option<&aide_identity::Trust>,
) -> Option<EraseOrder> {
    let trust = trust?;
    let c = crate::login::public_client(connector, relay_url).ok()?;
    let call = c.get_info(GetInfoRequest { owner_id: owner_id.into(), ..Default::default() });
    let info = tokio::time::timeout(Duration::from_secs(10), call).await.ok()?.ok()?.into_owned();
    let order = info.erase_order.as_option()?;
    if let Some(rc) = info.root_chain.as_option() {
        let _ = trust.accept_root_chain(rc);
    }
    trust.verify_erase_order(order).ok()
}

/// `AckErase`: tells the relay, with key, that subject is erasing for
/// order erase_id.
pub(crate) async fn ack_erase(
    connector: &aide_peer::Connector,
    relay_url: &str,
    erase_id: &str,
    subject: &str,
    key: &aide_identity::SoftwareKey,
) -> std::result::Result<(), String> {
    let ack = aide_identity::sign_erase_ack(erase_id, subject, None, key).map_err(|e| e.to_string())?;
    let c = crate::login::public_client(connector, relay_url).map_err(|e| crate::go_text(&e))?;
    let call = c.ack_erase(AckEraseRequest { ack: MessageField::some(ack), ..Default::default() });
    match tokio::time::timeout(Duration::from_secs(10), call).await {
        Err(_) => Err("context deadline exceeded".into()),
        Ok(Err(e)) => Err(e.to_string()),
        Ok(Ok(_)) => Ok(()),
    }
}

impl Machine {
    /// `checkErase`: a refused machine asking whether its owner erased
    /// everything: if so it acks, and Run stops with ErrErased. Once that
    /// order is gone (or for an owner gone otherwise), the log says how to
    /// log in again.
    pub(crate) async fn check_erase(self: &Arc<Self>) -> bool {
        let (relay, owner, trust) = {
            let c = self.mu.lock().unwrap();
            (c.relay_url.clone(), c.owner_id.clone(), c.trust.clone())
        };
        let connector = self.cfg.connector.clone().unwrap_or(aide_peer::Connector::Network);
        let Some(order) = fetch_erase_order(&connector, &relay, &owner, trust.as_deref()).await else {
            if !self.link.gone_said.load(std::sync::atomic::Ordering::SeqCst)
                && crate::login::owner_gone(&connector, &relay, &owner).await
            {
                self.link.gone_said.store(true, std::sync::atomic::Ordering::SeqCst);
                self.warn(
                    "the owner is gone from its server (it erased everything): log this machine in again with `aided login <server>`",
                    &[],
                );
            }
            return false;
        };
        if let Err(e) = ack_erase(&connector, &relay, &order.erase_id, &self.machine_id, &self.key).await {
            self.warn("telling the owner this machine is erasing", &[("err", e)]);
        }
        self.audit_log(AuditRecord {
            kind: "erased".into(),
            subject: order.erase_id.clone(),
            detail: "the owner erased everything".into(),
            ..Default::default()
        });
        self.warn("the owner erased everything: erasing this machine", &[("erase", order.erase_id.clone())]);
        true
    }
}

/// `Erase`: erases what Aide keeps for the machine in cfg.data_dir (which
/// must not be running): its key, owner, projects list and sessions, and
/// the worktrees it made, whose branches stay in their repositories. A
/// worktree with uncommitted changes is kept, moved into keep_dir when it
/// can be; it returns where each is.
pub fn erase(cfg: Config, keep_dir: &Path) -> Result<Vec<String>> {
    let data_dir = cfg.data_dir.clone();
    let n = Machine::open(cfg)?;
    let rows = match n.st.sessions("", &[]) {
        Ok(r) => r,
        Err(e) => {
            n.close();
            return Err(e);
        }
    };
    let mut kept = Vec::new();
    for r in rows {
        if !n.sessions.ws_exists(&r.id) {
            continue;
        }
        let mut wt = n.sessions.ws_path(&r.id);
        let p = n.st.project(&r.project_id).ok().flatten();
        let status = git(&wt, &["status", "--porcelain"]);
        if !matches!(&status, Ok(out) if out.trim().is_empty()) {
            let dst = keep_dir.join(&r.id).to_string_lossy().into_owned();
            if let Some(p) = &p
                && aide_base::gofile::mkdir_all(keep_dir, 0o700).is_ok()
            {
                match move_worktree(&p.path, &wt, &dst) {
                    Ok(()) => wt = dst,
                    Err(e) => n.warn("keeping a worktree where it is", &[("path", wt.clone()), ("err", e)]),
                }
            }
            kept.push(wt);
            continue;
        }
        if p.is_some() {
            let _ = std::fs::remove_dir_all(&wt);
        }
    }
    n.close();
    let mut keep: Vec<PathBuf> = kept.iter().map(PathBuf::from).collect();
    keep.push(keep_dir.to_path_buf());
    remove_except(&data_dir, &keep).map_err(|e| plain(e.to_string()))?;
    Ok(kept)
}

/// git in dir, its output or its error's text.
fn git(dir: &str, args: &[&str]) -> std::result::Result<String, String> {
    let out = std::process::Command::new("git").args(args).current_dir(dir).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `moveWorktree`: moves a worktree of repo, named as git keeps it (its
/// gitdir file).
fn move_worktree(repo: &str, from: &str, to: &str) -> std::result::Result<(), String> {
    let mut name = from.replace('\\', "/");
    if let Ok(b) = std::fs::read_to_string(Path::new(from).join(".git")) {
        let admin = b.trim_start_matches("gitdir:").trim().to_string();
        if let Ok(g) = std::fs::read_to_string(Path::new(&admin).join("gitdir"))
            && let Some(p) = g.trim().strip_suffix("/.git")
        {
            name = p.to_string();
        }
    }
    git(repo, &["worktree", "move", &name, to]).map(|_| ())
}

/// `RemoveExcept`: removes everything in dir but the paths in keep.
pub fn remove_except(dir: &Path, keep: &[PathBuf]) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        r => r?,
    };
    for e in entries {
        let path = e?.path();
        if keep.contains(&path) {
            continue;
        }
        if keep.iter().any(|k| k.starts_with(&path) && k != &path) {
            remove_except(&path, keep)?;
            continue;
        }
        if path.is_dir() && !path.is_symlink() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

// ---- herlegacy.go: Her's data, kept from before Aide dropped her ----

const K_HER: &str = "her";
const HER_MARK: &str = ".her-home";

fn user_home() -> String {
    if cfg!(windows) { std::env::var("USERPROFILE") } else { std::env::var("HOME") }.unwrap_or_default()
}

/// `herHome`: $HER_HOME as the login shell has it (relative to the home),
/// else ~/.her.
pub(crate) fn her_home() -> String {
    let home = user_home();
    for kv in aide_proc::shellenv::environ() {
        if let Some(v) = kv.strip_prefix("HER_HOME=") {
            if v.trim().is_empty() {
                break;
            }
            if Path::new(v).is_absolute() {
                return v.to_string();
            }
            return Path::new(&home).join(v).to_string_lossy().into_owned();
        }
    }
    Path::new(&home).join(".her").to_string_lossy().into_owned()
}

/// `herDataKept` of a machine: Her was on here once and her home is there.
pub(crate) fn her_kept_of(n: &Machine) -> bool {
    n.st.get(K_HER).ok().flatten().is_some_and(|v| !v.is_empty()) && std::fs::metadata(her_home()).is_ok()
}

/// `HerData`: where her data is on the machine in cfg, when Her was on
/// there once and it is still there. A running machine (its service) is
/// asked.
pub async fn her_data(cfg: Config) -> Result<(String, bool)> {
    if let Some(b) = crate::control_request(&cfg.data_dir, "GET", "/her-data", Vec::new()).await? {
        let v: serde_json::Value = serde_json::from_slice(&b).map_err(|e| plain(e.to_string()))?;
        return Ok((v["Home"].as_str().unwrap_or_default().to_string(), v["Kept"].as_bool().unwrap_or_default()));
    }
    let n = Machine::open(cfg)?;
    let kept = her_kept_of(&n);
    n.close();
    Ok((her_home(), kept))
}

/// `EraseHer`: erases her data on a machine that ever had Her on. The
/// machine must not be running.
pub fn erase_her(cfg: Config) -> Result<()> {
    let n = Machine::open(cfg)?;
    let was = n.st.get(K_HER).ok().flatten().unwrap_or_default();
    let r = if was.is_empty() { Ok(()) } else { erase_her_home(&n) };
    n.close();
    r
}

/// `hersAlone`.
fn hers_alone(home: &str, user_home: &str) -> bool {
    if Path::new(home) == Path::new(user_home).join(".her") {
        return true;
    }
    if std::fs::symlink_metadata(home).is_err() {
        return true;
    }
    std::fs::symlink_metadata(Path::new(home).join(HER_MARK)).is_ok()
}

/// `eraseHerHome`: deletes her home, and on a Mac her Keychain items
/// unless HER_CREDENTIAL_STORE kept her off the Keychain.
pub(crate) fn erase_her_home(n: &Machine) -> Result<()> {
    let home = her_home();
    if !hers_alone(&home, &user_home()) {
        return Err(plain(format!(
            "her home {home} was not made by her and may hold other files: not erased; delete her files there yourself"
        )));
    }
    #[cfg(target_os = "macos")]
    if !aide_proc::shellenv::environ().iter().any(|kv| kv.starts_with("HER_CREDENTIAL_STORE=")) {
        for _ in 0..10000 {
            let st = std::process::Command::new("/usr/bin/security")
                .args(["delete-generic-password", "-s", "her"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            match st {
                Ok(s) if s.code() == Some(44) => break,
                Ok(s) if s.success() => continue,
                Ok(s) => return Err(plain(format!("erasing her Keychain items (her): {s}"))),
                Err(e) => return Err(plain(format!("erasing her Keychain items (her): {e}"))),
            }
        }
    }
    if let Err(e) = std::fs::remove_dir_all(&home)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(plain(format!("erasing her home: {e}")));
    }
    n.info("Her's data erased", &[("home", home)]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_except_keeps_what_it_is_told() {
        let d = tempfile::tempdir().unwrap();
        let p = |s: &str| d.path().join(s);
        for f in ["a/x", "a/keep/y", "b", "kept-worktrees/s1/z"] {
            std::fs::create_dir_all(p(f).parent().unwrap()).unwrap();
            std::fs::write(p(f), "1").unwrap();
        }
        remove_except(d.path(), &[p("a/keep"), p("kept-worktrees")]).unwrap();
        assert!(p("a/keep/y").exists() && p("kept-worktrees/s1/z").exists());
        assert!(!p("a/x").exists() && !p("b").exists());
        remove_except(&p("gone"), &[]).unwrap();
    }

    #[test]
    fn hers_alone_only_for_her_own_homes() {
        let d = tempfile::tempdir().unwrap();
        let u = d.path().to_string_lossy().into_owned();
        assert!(hers_alone(&format!("{u}/.her"), &u));
        assert!(hers_alone(&format!("{u}/none"), &u));
        std::fs::create_dir_all(d.path().join("mine")).unwrap();
        assert!(!hers_alone(&format!("{u}/mine"), &u));
        std::fs::write(d.path().join("mine").join(HER_MARK), "").unwrap();
        assert!(hers_alone(&format!("{u}/mine"), &u));
    }
}
