//! `aided erase` and `aided uninstall` (erase.go, uninstall.go): this
//! computer's machine only, logged out, with its projects list, sessions
//! and the worktrees Aide made; uninstall also takes the service, the data
//! and the programs. Erase Everything is in the apps.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use aide_machine::{Config, Machine, key_path};
use aide_sys::service;

use crate::{data_dir, machine_check, rt};
use aide_cli::cobra::{Args, Cmd, Ctx, Fail, Flag};

/// What `aided uninstall` and `erase` say of Her's data, where Her was on
/// (docs/her-server.md §5.6).
const HER_ASK: &str = "Also delete Her's data in {}? [y/N] ";
const HER_STAYS: &str =
    "Stays too: Her's assistants, conversations and settings, in {}; delete it yourself to remove them.\n";

fn her_ask(home: &str) -> String {
    HER_ASK.replace("{}", home)
}

fn her_stays(home: &str) -> String {
    HER_STAYS.replace("{}", home)
}

/// A question asked of the person (None: --yes).
pub type Ask<'a> = Option<&'a dyn Fn(&str) -> Result<String, String>>;

pub fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// A machine's Config at dir, with nothing else (the erase commands').
fn bare(dir: PathBuf) -> Config {
    Config {
        data_dir: dir,
        providers: Default::default(),
        log: Some(std::sync::Arc::new(|_, _, _| {})),
        ..Default::default()
    }
}

/// `openWhenStopped`: the machine once the stopped service let go of it.
fn open_when_stopped(cfg: &Config) -> Result<std::sync::Arc<Machine>, String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match Machine::open(cfg.clone()) {
            Ok(n) => return Ok(n),
            Err(e) if Instant::now() > deadline => return Err(aide_machine::go_text(&e)),
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

/// `eraseHere`: erases the machine in cfg (stopped), keeping worktrees with
/// uncommitted changes in data_dir/kept-worktrees.
pub fn erase_here(data_dir: &Path, cfg: &Config) -> Result<Vec<String>, String> {
    let kept = aide_machine::erase(cfg.clone(), &data_dir.join("kept-worktrees"))
        .map_err(|e| format!("erasing this machine: {}", aide_machine::go_text(&e)))?;
    let _ = std::fs::remove_dir(&cfg.data_dir); // empty, unless a worktree could not be moved out
    Ok(kept)
}

/// `eraseHerData`.
fn erase_her_data(cfg: &Config, home: &str) {
    if let Err(e) = aide_machine::erase_her(cfg.clone()) {
        eprintln!("warning: Her's data stays in {home}: {}", aide_machine::go_text(&e));
    }
}

/// Logs the machine out of its owner, when it is logged in.
fn leave(cfg: &Config, gone_there: &str) {
    match open_when_stopped(cfg) {
        Err(e) => eprintln!("warning: the server didn't remove it from its owner ({e}); remove it {gone_there}"),
        Ok(n) => {
            if n.paired() {
                let r = rt().block_on(async { tokio::time::timeout(Duration::from_secs(15), n.leave_owner()).await });
                let err = match r {
                    Err(_) => Some("context deadline exceeded".to_string()),
                    Ok(Err(e)) => Some(aide_machine::go_text(&e)),
                    Ok(Ok(())) => None,
                };
                if let Some(e) = err {
                    eprintln!("warning: the server didn't remove it from its owner ({e}); remove it {gone_there}");
                }
            }
            n.close();
        }
    }
}

/// `erase`: erases this computer's machine, in data_dir. Her's data, where
/// Her was on, goes with erase_her, or when ask is answered so.
pub fn erase(w: &mut dyn Write, ask: Ask, data_dir: &Path, erase_her: bool) -> Result<(), String> {
    let cfg = bare(data_dir.join("machine"));
    if std::fs::metadata(key_path(&cfg.data_dir)).is_err() {
        if std::fs::metadata(data_dir.join("owner")).is_ok() {
            return Err("this computer is one of your devices, not a machine only: erase Aide on all your devices in the app (Settings › Account)".into());
        }
        let _ = writeln!(w, "Aide keeps no machine here: nothing to erase.");
        return Ok(());
    }
    let svc = service::installed_for(&data_dir.to_string_lossy());
    let mut what = "This computer's machine".to_string();
    match Machine::open(cfg.clone()) {
        Err(e) if !svc => {
            return Err(format!(
                "can't open this computer's machine (stop `aided run` here first): {}",
                aide_machine::go_text(&e)
            ));
        }
        Err(_) => {}
        Ok(n) => {
            if n.paired() {
                what = format!("This computer's machine “{}” (owner {})", n.name(), n.owner_id());
            }
            n.close();
        }
    }
    let (her_home, her_data) = rt().block_on(aide_machine::her_data(cfg.clone())).unwrap_or_default();
    let mut erase_her = erase_her && her_data;
    let ask_her = her_data && !erase_her && ask.is_some();
    let _ = writeln!(w, "{what} is logged out; its projects list, sessions and the worktrees Aide made are erased.");
    if erase_her {
        let _ = writeln!(w, "Her's assistants, conversations and settings, in {her_home}, are deleted too.");
    }
    let _ = writeln!(
        w,
        "Stays: your project directories and repositories (branches included), and worktrees with uncommitted changes."
    );
    if her_data && !erase_her && !ask_her {
        let _ = write!(w, "{}", her_stays(&her_home));
    }
    if let Some(ask) = ask {
        match ask("Erase? [y/N] ") {
            Ok(a) if a.eq_ignore_ascii_case("y") => {}
            _ => return Err("not erased".into()),
        }
        if ask_her {
            let a = ask(&her_ask(&her_home)).map_err(|_| "not erased".to_string())?;
            erase_her = a.eq_ignore_ascii_case("y");
            if !erase_her {
                let _ = write!(w, "{}", her_stays(&her_home));
            }
        }
    }
    // The service would run it again at once.
    if svc {
        service::uninstall().map_err(|e| format!("stopping the background service: {e}"))?;
    }
    // Its owner's devices stop listing it, when the server can be reached.
    leave(&cfg, "there");
    if erase_her {
        erase_her_data(&cfg, &her_home);
    }
    let kept = erase_here(data_dir, &cfg)?;
    let _ = writeln!(w, "✓ Aide on this computer is erased. Log it in again with `aided login <server>`.");
    for wt in kept {
        let _ = writeln!(w, "  Kept, with uncommitted changes: {wt}");
    }
    Ok(())
}

fn home_dir() -> String {
    std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default()
}

/// `canonicalPath`: the absolute path, its links followed when it exists.
fn canonical(p: &Path) -> Result<PathBuf, String> {
    let abs = std::path::absolute(p).map_err(|e| e.to_string())?;
    Ok(aide_base::paths::real(&abs).unwrap_or_else(|_| PathBuf::from(aide_base::paths::clean(&abs.to_string_lossy()))))
}

/// `inside`: whether path is dir or under it.
fn inside(path: &Path, dir: &Path) -> bool {
    path.starts_with(dir)
}

/// `checkLeftAsDevice`: refuses while this computer is one of the owner's
/// devices.
fn check_left_as_device(data_dir: &Path) -> Result<(), String> {
    use aide_proto::aide::local::v1::{GetStatusRequest, GetStatusResponse};
    let sock = aide_base::paths::local_api(&data_dir.to_string_lossy());
    let r: Result<GetStatusResponse, String> = rt().block_on(crate::localcall::call(
        &sock,
        "GetStatus",
        &GetStatusRequest::default(),
        Duration::from_secs(30),
    ));
    match r {
        Err(e) => Err(format!(
            "this computer is set up as one of your devices, and whether it still is one can't be checked (start it with `aided run --owner --no-machine`): {e}"
        )),
        Ok(st) if st.initialized && !st.removed => {
            Err("this computer is one of your devices: sign it out from another of your devices (Settings › Account), then uninstall".into())
        }
        Ok(_) => Ok(()),
    }
}

/// `lingering`: whether systemd keeps the user's services running with
/// nobody logged in.
fn lingering(name: &str) -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    std::process::Command::new("loginctl")
        .args(["show-user", name, "--property=Linger"])
        .output()
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "Linger=yes")
}

fn user_name() -> String {
    #[cfg(unix)]
    {
        // SAFETY: getpwuid's answer is read at once, in this thread.
        unsafe {
            let pw = libc::getpwuid(libc::getuid());
            if !pw.is_null() && !(*pw).pw_name.is_null() {
                return std::ffi::CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned();
            }
        }
    }
    std::env::var("USER").unwrap_or_default()
}

/// `uninstall`: removes Aide for this user: the machine in data_dir,
/// logged out, the service, data_dir (and where it links to), the CLI's
/// home and the programs beside bin. Her's data goes with erase_her, or
/// when ask is answered so.
pub fn uninstall(w: &mut dyn Write, ask: Ask, data_dir: &Path, bin: &Path, erase_her: bool) -> Result<(), String> {
    let home = home_dir();
    let real_home = if home.is_empty() { None } else { Some(canonical(Path::new(&home))?) };
    let real_data = canonical(data_dir)?;
    let real_bin = canonical(bin)?;
    if real_home.as_ref().is_some_and(|h| inside(h, &real_data)) || inside(&real_bin, &real_data) {
        return Err(format!("the data directory {} holds more than Aide's data; not removing it", data_dir.display()));
    }
    let kept_before = data_dir.join("kept-worktrees");
    if std::fs::read_dir(&kept_before).is_ok_and(|mut d| d.next().is_some()) {
        return Err(format!(
            "{} holds worktrees with uncommitted changes, kept when Aide was erased before: move what you want out of it (git worktree move), then uninstall",
            kept_before.display()
        ));
    }
    let cfg = bare(data_dir.join("machine"));
    let is_machine = exists(&key_path(&cfg.data_dir));
    if !is_machine && exists(&data_dir.join("owner")) {
        check_left_as_device(data_dir)?;
    }
    let svc = service::installed_for(&data_dir.to_string_lossy());
    let mut machine_line = "its machine: logged out, and gone from your machines".to_string();
    let (mut her_home, mut her_data) = (Path::new(&home).join(".her").to_string_lossy().into_owned(), false);
    if is_machine {
        let r = rt()
            .block_on(machine_check(data_dir, &|| Machine::open(cfg.clone()).map_err(|e| aide_machine::go_text(&e))));
        let (running, failed) = match &r {
            Ok((_, running)) => (*running, false),
            Err(_) => (false, true),
        };
        if (running || failed) && !svc {
            return Err("aided runs here outside its service: stop `aided run`, then uninstall".into());
        }
        if let Ok((c, _)) = &r {
            if c.paired {
                machine_line =
                    format!("its machine “{}” (owner {}): logged out, and gone from your machines", c.name, c.owner_id);
            }
            if c.busy > 0 {
                machine_line += &format!("; the {} sessions running now stop", c.busy);
            }
        }
        if let Ok((h, ok)) = rt().block_on(aide_machine::her_data(cfg.clone())) {
            (her_home, her_data) = (h, ok);
        }
    }
    let mut erase_her = erase_her && her_data;
    let ask_her = her_data && !erase_her && ask.is_some();
    let cli_home = aide_base::paths::cli_home();
    let mut real_cli = None;
    if !cli_home.is_empty() {
        let rc = canonical(Path::new(&cli_home))?;
        if real_home.as_ref().is_some_and(|h| inside(h, &rc)) || inside(&real_bin, &rc) {
            return Err(format!("the CLI directory {cli_home} holds more than Aide's data; not removing it"));
        }
        real_cli = Some(rc);
    }
    let dir = bin.parent().unwrap_or(Path::new("")).to_path_buf();
    let mut programs = vec![bin.to_path_buf()];
    if exists(&dir.join("aide")) {
        programs.insert(0, dir.join("aide"));
    }
    for name in ["her", "her-console", "her-computer", "her-pdf", "aide-screen"] {
        if exists(&dir.join(name)) {
            programs.push(dir.join(name));
        }
    }
    let keep_dir = Path::new(&home).join("aide-kept-worktrees");
    let name = user_name();
    let _ = writeln!(w, "This removes Aide for {name} on this computer:");
    if is_machine {
        let _ = writeln!(w, "  • {machine_line}");
    }
    if svc {
        let _ = writeln!(w, "  • the background service");
    }
    if exists(data_dir) {
        let mut wh = data_dir.display().to_string();
        if real_data != data_dir {
            wh += &format!(" → {}", real_data.display());
        }
        let _ = writeln!(w, "  • its data: {wh} (sessions, logs, the worktrees Aide made)");
    } else {
        #[cfg(unix)]
        // SAFETY: getuid has no failure.
        if unsafe { libc::getuid() } == 0 {
            let _ = writeln!(
                w,
                "  (root has no Aide data here: installed for another user? Run `su - <user> -c 'aided uninstall'`)"
            );
        }
    }
    if exists(Path::new(&cli_home)) {
        let _ = writeln!(w, "  • the agents' CLI key and settings: {cli_home}");
        if exists(&Path::new(&cli_home).join("state.json")) {
            let _ =
                writeln!(w, "    (an agent signed in with it stays listed on your devices until you revoke it there)");
        }
    }
    if erase_her {
        let _ = writeln!(w, "  • Her's assistants, conversations and settings: {her_home}");
    }
    let list: Vec<String> = programs.iter().map(|p| p.display().to_string()).collect();
    let _ = writeln!(w, "  • the programs: {}", list.join(", "));
    let _ = writeln!(w, "Stays: your project folders and repositories, branches included.");
    if exists(Path::new(&her_home)) && !erase_her && !ask_her {
        let _ = write!(w, "{}", her_stays(&her_home));
    }
    if is_machine {
        let _ = writeln!(w, "Worktrees with uncommitted changes move to {}.", keep_dir.display());
    }
    if let Some(ask) = ask {
        let a = ask("This can't be undone. Uninstall? [y/N] ")?;
        if !a.eq_ignore_ascii_case("y") {
            return Err("not uninstalled".into());
        }
        if ask_her {
            let a = ask(&her_ask(&her_home))?;
            erase_her = a.eq_ignore_ascii_case("y");
            if !erase_her {
                let _ = write!(w, "{}", her_stays(&her_home));
            }
        }
    }
    // The service would start it again at once.
    if svc {
        service::uninstall().map_err(|e| format!("stopping the background service: {e}"))?;
    }
    let mut kept = Vec::new();
    if is_machine {
        leave(&cfg, "in the Aide app");
        if erase_her {
            erase_her_data(&cfg, &her_home);
        }
        kept = aide_machine::erase(cfg.clone(), &keep_dir)
            .map_err(|e| format!("erasing this machine: {}", aide_machine::go_text(&e)))?;
    }
    let real_keep = canonical(&keep_dir).unwrap_or(keep_dir.clone());
    let keep_data = kept.iter().any(|wt| !inside(&canonical(Path::new(wt)).unwrap_or_default(), &real_keep));
    if !keep_data {
        if let Err(e) = std::fs::remove_dir_all(&real_data)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e.to_string());
        }
        let _ = std::fs::remove_file(data_dir); // the link to it, if it was one
    }
    if let Some(rc) = &real_cli {
        if let Err(e) = std::fs::remove_dir_all(rc)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e.to_string());
        }
        let _ = std::fs::remove_file(&cli_home);
    }
    // A her left from before Aide dropped her: the browsers here would go on
    // starting it for the Aide extension once it is gone.
    let her = dir.join("her");
    if aide_base::brandenv::get("HER_BIN").is_empty() && exists(&her) {
        let _ = std::process::Command::new(&her).args(["browser", "extension", "uninstall"]).output();
    }
    for p in &programs {
        let r = if std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()) {
            std::fs::remove_dir_all(p)
        } else {
            std::fs::remove_file(p)
        };
        if let Err(e) = r
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e.to_string());
        }
    }
    let _ = writeln!(w, "✓ Aide is uninstalled for {name}.");
    for wt in &kept {
        let _ = writeln!(w, "  Kept, with uncommitted changes: {wt}");
    }
    if keep_data {
        let _ = writeln!(w, "  {} stays, for the worktrees above: delete it once they are safe", real_data.display());
    }
    if lingering(&name) {
        let _ = writeln!(
            w,
            "Lingering stays on for {name}, as other services of {name}'s may need it; to turn it off: sudo loginctl disable-linger {name}"
        );
    }
    Ok(())
}

/// The question of a command, in the terminal (None with --yes).
fn asker(ctx: &Ctx) -> Result<Option<crate::terminal::Terminal>, Fail> {
    if ctx.bool("yes") {
        return Ok(None);
    }
    crate::terminal::new_terminal().map(Some).map_err(|e| Fail::Msg(format!("{e} (or pass --yes)")))
}

pub fn erase_command() -> Cmd {
    Cmd::new(
        "erase",
        "Erase Aide on this computer only: its machine, logged out, with its projects list, sessions and the worktrees Aide made",
    )
    .args(Args::None)
    .flag(Flag::bool("yes", "don't ask"))
    .flag(Flag::bool("erase-her", "delete Her's data too, without asking"))
    .run(|ctx| {
        let t = asker(ctx)?;
        let f = |p: &str| t.as_ref().map(|t| t.line(p)).unwrap_or_else(|| Err(String::new()));
        let ask: Ask = if t.is_some() { Some(&f) } else { None };
        erase(&mut std::io::stdout(), ask, &data_dir(ctx), ctx.bool("erase-her")).map_err(Fail::Msg)
    })
}

pub fn uninstall_command() -> Cmd {
    Cmd::new(
        "uninstall",
        "Remove Aide for this user on this computer: its machine, logged out, the background service, its data and its programs",
    )
    .args(Args::None)
    .flag(Flag::bool("yes", "don't ask"))
    .flag(Flag::bool("erase-her", "delete Her's data too, without asking"))
    .run(|ctx| {
        if cfg!(windows) {
            return Err(Fail::Msg("on Windows, uninstall Aide in Settings › Apps; after an install.ps1 install, run `aided erase`, then delete its programs' folder and data folder".into()));
        }
        let mut bin = std::env::current_exe()?;
        if let Ok(b) = aide_base::paths::real(&bin) {
            bin = b;
        }
        if bin.to_string_lossy().contains(".app/Contents/") {
            return Err(Fail::Msg("this aided is the Aide app's: erase Aide in the app (Settings › Account & Devices), then move the app to the Trash".into()));
        }
        let yes = ctx.bool("yes");
        let f = |p: &str| -> Result<String, String> {
            let t = crate::terminal::new_terminal().map_err(|e| format!("{e} (or pass --yes)"))?;
            t.line(p)
        };
        let ask: Ask = if yes { None } else { Some(&f) };
        uninstall(&mut std::io::stdout(), ask, &data_dir(ctx), &bin, ctx.bool("erase-her")).map_err(Fail::Msg)
    })
}

#[cfg(test)]
mod tests;
