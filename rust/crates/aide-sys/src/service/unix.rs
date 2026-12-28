//! `service_unix.go`: launchd on macOS, systemd on Linux.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::process::Command;
use std::time::Duration;

use aide_base::{goquote, legacy};

use super::text::{self, join_unix, systemd_quote, xml_escape};
use super::{Error, NEW_LABEL, NEW_UNIT, goos};
use crate::goexec::{self, path_err, trim_space};

fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

fn uid() -> u32 {
    // SAFETY: getuid has no preconditions.
    unsafe { libc::getuid() }
}

fn exists(path: &str) -> bool {
    fs::metadata(path).is_ok()
}

/// `label`: the LaunchAgent's label: its old one while that is installed.
fn label() -> &'static str {
    if exists(&plist_for(legacy::LAUNCH_AGENT)) { legacy::LAUNCH_AGENT } else { NEW_LABEL }
}

fn plist_for(label: &str) -> String {
    join_unix(&[&home(), "Library", "LaunchAgents", &format!("{label}.plist")])
}

fn launchd_plist() -> String {
    plist_for(label())
}

/// `unit`: the systemd user unit's name: its old one while that is
/// installed.
fn unit() -> &'static str {
    if exists(&unit_for(legacy::SYSTEMD_UNIT)) { legacy::SYSTEMD_UNIT } else { NEW_UNIT }
}

fn unit_for(name: &str) -> String {
    let mut cfg = std::env::var("XDG_CONFIG_HOME").unwrap_or_default();
    if cfg.is_empty() {
        cfg = join_unix(&[&home(), ".config"]);
    }
    join_unix(&[&cfg, "systemd", "user", name])
}

fn systemd_unit() -> String {
    unit_for(unit())
}

fn dir(path: &str) -> String {
    match path.rfind('/') {
        Some(0) => "/".into(),
        Some(i) => text::clean_unix(&path[..i]),
        None => ".".into(),
    }
}

/// `os.MkdirAll`, its error left out as Go's callers here leave it.
fn mkdir_all(path: &str, mode: u32) {
    let _ = fs::DirBuilder::new().recursive(true).mode(mode).create(path);
}

/// `plistText` with the label in use.
fn plist_text(bin: &str, data_dir: &str, log_dir: &str, args: &[String]) -> String {
    text::plist_text(label(), bin, data_dir, log_dir, args)
}

/// `Install`: writes and loads the service definition running `bin run`,
/// with args before its data directory (a trusted device: --owner
/// --no-machine).
pub fn install(bin: &str, data_dir: &str, log_dir: &str, args: &[String]) -> Result<(), Error> {
    match goos() {
        "darwin" => {
            mkdir_all(log_dir, 0o700);
            let plist = plist_text(bin, data_dir, log_dir, args);
            let path = launchd_plist();
            mkdir_all(&dir(&path), 0o755);
            write_synced(&path, plist.as_bytes(), 0o644).map_err(Error::new)?;
            let domain = format!("gui/{}", uid());
            let _ = goexec::run(Command::new("launchctl").args(["bootout", &format!("{domain}/{}", label())]));
            let (out, r) = goexec::combined_output(Command::new("launchctl").args(["bootstrap", &domain, &path]));
            if let Err(e) = r {
                return Err(Error::new(format!("launchctl bootstrap: {e}: {}", String::from_utf8_lossy(&out))));
            }
            Ok(())
        }
        "linux" => {
            for tok in [bin, data_dir].into_iter().chain(args.iter().map(String::as_str)) {
                if tok.contains(['\r', '\n', '\0']) {
                    return Err(Error::new(format!(
                        "invalid control character in systemd service argument {}",
                        goquote::quote(tok)
                    )));
                }
            }
            let text = text::unit_text(bin, data_dir, args);
            // Lingering first: it starts the user's systemd, which a session
            // opened with su lacks, and keeps it running after logout.
            let linger_err = enable_linger();
            if let Err(mut e) = user_bus() {
                if linger_err.is_err() {
                    e.msg = format!(
                        "{}; turn lingering on with `sudo loginctl enable-linger {}` and try again",
                        e.msg,
                        user_name()
                    );
                }
                return Err(e);
            }
            let path = systemd_unit();
            mkdir_all(&dir(&path), 0o755);
            write_synced(&path, text.as_bytes(), 0o644).map_err(Error::new)?;
            // enable and restart, not enable --now: that needs systemd 220,
            // and Synology DSM 7 has 219. Restart, as launchd's bootout and
            // bootstrap do: start leaves a running service on the command
            // line it had (工单 #239 I-L08).
            for args in
                [&["--user", "daemon-reload"][..], &["--user", "enable", unit()], &["--user", "restart", unit()]]
            {
                let (out, r) = goexec::combined_output(systemctl().args(args));
                if let Err(e) = r {
                    return Err(Error::new(format!("systemctl {}: {e}: {}", args.join(" "), trim_space(&out))));
                }
            }
            if linger_err.is_err() {
                eprintln!(
                    "note: could not enable lingering; run `sudo loginctl enable-linger {}` so aided keeps running after you log out",
                    user_name()
                );
            }
            Ok(())
        }
        os => Err(Error::new(format!("unsupported platform {os}"))),
    }
}

/// `Uninstall`.
pub fn uninstall() -> Result<(), Error> {
    match goos() {
        "darwin" => {
            let _ = goexec::run(Command::new("launchctl").args(["bootout", &format!("gui/{}/{}", uid(), label())]));
            let _ = fs::remove_file(launchd_plist());
            Ok(())
        }
        "linux" => {
            let _ = user_bus();
            let _ = goexec::run(systemctl().args(["--user", "stop", unit()]));
            let _ = goexec::run(systemctl().args(["--user", "disable", unit()]));
            let _ = fs::remove_file(systemd_unit());
            let _ = goexec::run(systemctl().args(["--user", "daemon-reload"]));
            Ok(())
        }
        os => Err(Error::new(format!("unsupported platform {os}"))),
    }
}

/// `Restart`: restarts the installed service.
pub fn restart() -> Result<(), Error> {
    match goos() {
        "darwin" => {
            goexec::run(Command::new("launchctl").args(["kickstart", "-k", &format!("gui/{}/{}", uid(), label())]))
                .map_err(Error::new)
        }
        "linux" => {
            user_bus()?;
            let (out, r) = goexec::combined_output(systemctl().args(["--user", "restart", unit()]));
            r.map_err(|e| {
                Error::new(format!("systemctl --user restart {}: {e}: {}", unit(), String::from_utf8_lossy(&out)))
            })
        }
        os => Err(Error::new(format!("unsupported platform {os}"))),
    }
}

/// `userName`: this user's name: $USER, else the account's, as cron, docker
/// exec and cloud-init leave USER unset.
fn user_name() -> String {
    let name = std::env::var("USER").unwrap_or_default();
    if !name.is_empty() {
        return name;
    }
    account_name().unwrap_or_default()
}

/// `user.Current().Username`.
fn account_name() -> Option<String> {
    let mut buf = vec![0 as libc::c_char; 16 << 10];
    // SAFETY: an all-zero passwd is a valid value for getpwuid_r to fill.
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut res: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: pw, buf and res live through the call, buf with its length.
    let rc = unsafe { libc::getpwuid_r(uid(), &mut pw, buf.as_mut_ptr(), buf.len(), &mut res) };
    if rc != 0 || res.is_null() || pw.pw_name.is_null() {
        return None;
    }
    // SAFETY: getpwuid_r succeeded: pw_name points into buf, NUL-terminated.
    Some(unsafe { std::ffi::CStr::from_ptr(pw.pw_name) }.to_string_lossy().into_owned())
}

/// `enableLinger`: turns lingering on for this user, unless it is on
/// already (the installer, as root, turned it on).
fn enable_linger() -> Result<(), String> {
    let user = user_name();
    if user.is_empty() {
        return Err("USER is not set".into());
    }
    if linger(&user) {
        return Ok(());
    }
    goexec::run(Command::new("loginctl").args(["enable-linger", &user]))
}

fn linger(user: &str) -> bool {
    goexec::output(Command::new("loginctl").args(["show-user", user, "--property=Linger"]))
        .is_ok_and(|out| trim_space(&out) == "Linger=yes")
}

/// The user's runtime directory: $XDG_RUNTIME_DIR, else where systemd makes
/// it. After su the session has none, though lingering started the user's
/// manager.
fn runtime_dir() -> String {
    match std::env::var("XDG_RUNTIME_DIR") {
        Ok(v) if !v.is_empty() => v,
        _ => format!("/run/user/{}", uid()),
    }
}

/// systemctl with the user's runtime directory. Go's userBus sets
/// XDG_RUNTIME_DIR in its own environment for the systemctl it runs; here
/// each systemctl is given it, the process's environment left as it is.
fn systemctl() -> Command {
    let mut c = Command::new("systemctl");
    if std::env::var("XDG_RUNTIME_DIR").unwrap_or_default().is_empty() {
        c.env("XDG_RUNTIME_DIR", runtime_dir());
    }
    c
}

/// `userBus`: makes sure systemctl --user can reach the user's manager.
fn user_bus() -> Result<(), Error> {
    if goexec::look_path("systemctl").is_none() {
        return Err(Error::no_systemd());
    }
    let run = runtime_dir();
    for _ in 0..50 {
        // the manager lingering just started. systemctl reaches it by the
        // manager's own socket, the only one on systemd 219 without a user
        // D-Bus.
        if ["bus", "systemd/private"].iter().any(|s| exists(&join_unix(&[&run, s]))) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if goexec::run(systemctl().args(["--user", "show-environment"])).is_ok() {
        return Ok(());
    }
    Err(Error::no_systemd())
}

/// `Running`: whether the installed service is running now.
pub fn running() -> bool {
    match goos() {
        "darwin" => {
            goexec::run(Command::new("launchctl").args(["print", &format!("gui/{}/{}", uid(), label())])).is_ok()
        }
        "linux" => {
            user_bus().is_ok() && goexec::run(systemctl().args(["--user", "is-active", "--quiet", unit()])).is_ok()
        }
        _ => false,
    }
}

/// `AtBoot`: whether the installed service starts with the computer, with
/// nobody logged in (on Linux: enabled, with lingering on).
pub fn at_boot() -> bool {
    match goos() {
        "darwin" => installed(), // a LaunchAgent: at login
        "linux" => {
            if user_bus().is_err()
                || goexec::run(systemctl().args(["--user", "is-enabled", "--quiet", unit()])).is_err()
            {
                return false;
            }
            linger(&user_name())
        }
        _ => false,
    }
}

/// `NotRunningWhy` is for Windows, where Task Scheduler keeps how the
/// task's last run ended; launchd and systemd keep it in their own logs.
pub fn not_running_why() -> String {
    String::new()
}

/// `Installed`.
pub fn installed() -> bool {
    let p = if goos() == "linux" { systemd_unit() } else { launchd_plist() };
    exists(&p)
}

/// `DelegateMemory`: adds Delegate=memory to the systemd unit an older
/// version installed, when this process is that service for data_dir: an
/// update replaces only the program. It applies from the service's next
/// start (an update, a reboot), when the agents' memory guard comes on
/// (工单 #249). true: it was added now; with an error, Go's (true, err).
pub fn delegate_memory(data_dir: &str) -> (bool, Option<Error>) {
    if goos() != "linux" || !supervised(data_dir) {
        return (false, None);
    }
    let path = systemd_unit();
    let b = match fs::read(&path) {
        Ok(b) => b,
        Err(e) => return (false, Some(Error::new(path_err("open", &path, &e)))),
    };
    if contains(&b, b"\nDelegate=") {
        return (false, None);
    }
    let n = replace_once(&b, b"\n[Service]\n", format!("\n[Service]\n{}\n", text::DELEGATE_LINE).as_bytes());
    if n == b {
        return (false, None);
    }
    if let Err(e) = write_synced(&path, &n, 0o644) {
        return (false, Some(Error::new(e)));
    }
    if let Err(e) = user_bus() {
        return (true, Some(e));
    }
    let (out, r) = goexec::combined_output(systemctl().args(["--user", "daemon-reload"]));
    if let Err(e) = r {
        return (true, Some(Error::new(format!("systemctl --user daemon-reload: {e}: {}", trim_space(&out)))));
    }
    (true, None)
}

fn contains(b: &[u8], sub: &[u8]) -> bool {
    b.windows(sub.len()).any(|w| w == sub)
}

fn replace_once(b: &[u8], old: &[u8], new: &[u8]) -> Vec<u8> {
    match b.windows(old.len()).position(|w| w == old) {
        Some(i) => [&b[..i], new, &b[i + old.len()..]].concat(),
        None => b.to_vec(),
    }
}

/// `ReloadOldJob`: updates the launchd job an older version installed,
/// when this process is that service for data_dir. An update replaces only
/// the program and launchd keeps the job as it loaded it, so this corrects
/// the plist and has launchd load it again, which stops this process: true
/// means wait for that.
pub fn reload_old_job(data_dir: &str) -> (bool, Option<Error>) {
    if goos() != "darwin" || !supervised(data_dir) {
        return (false, None);
    }
    const BACKGROUND: &str = "<key>ProcessType</key><string>Background</string>";
    const INTERACTIVE: &str = "<key>ProcessType</key><string>Interactive</string>";
    let path = launchd_plist();
    let b = match fs::read(&path) {
        Ok(b) => b,
        Err(e) => return (false, Some(Error::new(path_err("open", &path, &e)))),
    };
    if !contains(&b, BACKGROUND.as_bytes()) {
        return (false, None);
    }
    if let Err(e) = write_synced(&path, &replace_once(&b, BACKGROUND.as_bytes(), INTERACTIVE.as_bytes()), 0o644) {
        return (false, Some(Error::new(e)));
    }
    // In a session of its own, since launchd ends the job's process group.
    // bootstrap fails while the old process is still exiting.
    let mut cmd = Command::new("/bin/sh");
    cmd.args([
        "-c",
        "launchctl bootout \"$1/$2\"\nfor i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do\n  launchctl bootstrap \"$1\" \"$3\" && exit 0\n  sleep 1\ndone\nexit 1",
        "sh",
        &format!("gui/{}", uid()),
        label(),
        &path,
    ]);
    match start_detached(&mut cmd) {
        Ok(_) => (true, None),
        Err(e) => (false, Some(Error::new(e))),
    }
}

/// Starts cmd in a session of its own, with no stdin, stdout or stderr of
/// this process's, and leaves it: Go's Setsid, Start and Release.
fn start_detached(cmd: &mut Command) -> Result<u32, String> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // SAFETY: setsid is async-signal-safe, as pre_exec requires.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    match cmd.spawn() {
        Ok(child) => Ok(child.id()),
        Err(e) => Err(goexec::path_err("fork/exec", &cmd.get_program().to_string_lossy(), &e)),
    }
}

/// `Supervised`: whether this process is the installed service for
/// data_dir, which starts it again when it exits.
pub fn supervised(data_dir: &str) -> bool {
    match goos() {
        "darwin" => std::env::var("XPC_SERVICE_NAME").is_ok_and(|v| v == label()) && installed_for(data_dir),
        "linux" => !std::env::var("INVOCATION_ID").unwrap_or_default().is_empty() && installed_for(data_dir),
        _ => false,
    }
}

/// `InstalledFor`: whether the installed service runs the machine in
/// data_dir.
pub fn installed_for(data_dir: &str) -> bool {
    if goos() == "linux" {
        let Ok(b) = fs::read(systemd_unit()) else { return false };
        let s = String::from_utf8_lossy(&b);
        let q = systemd_quote(data_dir);
        return s.contains(&format!("--data-dir {q}\n")) || s.contains(&format!("--data-dir {data_dir}\n"));
    }
    fs::read(launchd_plist()).is_ok_and(|b| {
        String::from_utf8_lossy(&b)
            .contains(&format!("<string>--data-dir</string><string>{}</string>", xml_escape(data_dir)))
    })
}

/// `RunInBackground`: starts `bin run` for the machine in data_dir apart
/// from this terminal, for a computer where no service could be installed:
/// it runs until the computer restarts. Its process id.
pub fn run_in_background(bin: &str, data_dir: &str) -> Result<u32, Error> {
    // it writes its own log
    start_detached(Command::new(bin).args(["run", "--data-dir", data_dir])).map_err(Error::new)
}

/// `Supervise` is for Windows: launchd and systemd keep aided running.
pub fn supervise(_data_dir: &str, _exe: &str, _args: &[String]) -> Result<(), Error> {
    Err(Error::new("--supervise is for Windows; launchd and systemd keep aided running here"))
}

/// What writeSynced synced, by name, and how long it was then (tests).
#[cfg(test)]
pub(crate) static SYNCED: std::sync::Mutex<Vec<(String, u64)>> = std::sync::Mutex::new(Vec::new());

/// `syncFile`.
fn sync_file(f: &File, _name: &str) -> io::Result<()> {
    #[cfg(test)]
    if let Ok(m) = f.metadata() {
        SYNCED.lock().unwrap().push((_name.to_string(), m.len()));
    }
    f.sync_all()
}

/// `writeSynced`: puts b at path whole: written beside it and on disk
/// before it takes the place of the file there. Written in place, a power
/// loss soon after could leave the service's definition empty, and the
/// service would not start (工单 #239, found with I-05).
fn write_synced(path: &str, b: &[u8], perm: u32) -> Result<(), String> {
    use std::os::fd::IntoRawFd;
    let tmp = format!("{path}.tmp");
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(perm)
        .open(&tmp)
        .map_err(|e| path_err("open", &tmp, &e))?;
    let mut r = f.write_all(b).map_err(|e| path_err("write", &tmp, &e));
    if r.is_ok() {
        r = sync_file(&f, &tmp).map_err(|e| path_err("sync", &tmp, &e));
    }
    let fd = f.into_raw_fd();
    // SAFETY: fd is the file's, given up by into_raw_fd: closed once here.
    if unsafe { libc::close(fd) } != 0 && r.is_ok() {
        r = Err(path_err("close", &tmp, &io::Error::last_os_error()));
    }
    if r.is_ok() {
        r = fs::rename(&tmp, path).map_err(|e| format!("rename {tmp} {path}: {}", goexec::errno_text(&e)));
    }
    if r.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    r
}

#[cfg(test)]
mod tests;
