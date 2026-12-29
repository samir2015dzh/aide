//! What differs by platform (Go's hook_unix.go, hook_windows.go).

use std::process::{Command, Stdio};

/// detach has cmd live on when this command and its terminal end.
pub(crate) fn detach(cmd: &mut Command) {
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe, as pre_exec requires.
        unsafe {
            cmd.pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
}

/// Whether a file's mode lets other users read it (never on Windows, whose
/// files have none).
pub(crate) fn others_can_read(path: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o077 != 0)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

/// Whether the process runs.
pub(crate) fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    // SAFETY: signal 0 only asks whether the process is there.
    return unsafe { libc::kill(pid as libc::pid_t, 0) } == 0;
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        const STILL_ACTIVE: u32 = 259;
        // SAFETY: the handle is open while it is asked, and closed once.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code = 0;
            let ok = GetExitCodeProcess(h, &mut code);
            CloseHandle(h);
            ok != 0 && code == STILL_ACTIVE
        }
    }
}

/// hookCommand is how an agent's hook names this program, POSIX
/// single-quoted so $, backticks, and whitespace in the executable path are
/// never expanded.
#[cfg(unix)]
pub(crate) fn hook_command(exe: &str, _agent: &str) -> String {
    format!("'{}'", exe.replace('\'', r"'\''"))
}

/// hookCommand is how an agent's hook names this program on Windows: its
/// bare name when the PATH finds it (works in Git Bash, cmd.exe and
/// PowerShell), else quoted for the agent's hook shell (PowerShell for
/// Codex, Git Bash / POSIX shell for Claude Code).
#[cfg(windows)]
pub(crate) fn hook_command(exe: &str, agent: &str) -> String {
    let path = std::env::var("PATH").unwrap_or_default();
    hook_command_on(&path, exe, agent)
}

#[cfg(windows)]
fn hook_command_on(path: &str, exe: &str, agent: &str) -> String {
    use aide_base::paths::clean;
    // exec.LookPath, which refuses a program of the current folder's.
    let ext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    let found = std::env::split_paths(path).filter(|d| d.is_absolute()).find_map(|d| {
        let mut names = ext.split(';').filter(|e| !e.is_empty()).map(|e| d.join(format!("aide{}", e.to_lowercase())));
        names.find(|p| p.is_file())
    });
    if found.is_some_and(|p| clean(&p.to_string_lossy()).to_lowercase() == clean(exe).to_lowercase()) {
        return "aide".into();
    }
    if agent == "codex" {
        return format!("& '{}'", clean(exe).replace('\'', "''"));
    }
    let p = exe.replace('\\', "/");
    if p.contains(|c| " \t&|<>^%()!;\"'`$#{},@".contains(c)) {
        return format!("'{}'", p.replace('\'', r"'\''"));
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hook's shell reads the program's path as it is.
    #[cfg(unix)]
    #[test]
    fn hook_commands() {
        assert_eq!(hook_command("/opt/a b/aide", "claude"), "'/opt/a b/aide'");
        assert_eq!(hook_command("/opt/o'x/$y/aide", "codex"), r"'/opt/o'\''x/$y/aide'");
    }

    /// TestHookCommand: a hook names aide in words the agent's Windows shell
    /// reads.
    #[cfg(windows)]
    #[test]
    fn hook_commands() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("aide.exe");
        std::fs::write(&exe, "").unwrap();
        let (dir, exe) = (dir.path().to_str().unwrap(), exe.to_str().unwrap());
        for (path, exe, agent, want) in [
            (dir, exe, "claude", "aide"),
            (dir, exe, "codex", "aide"),
            ("", r"C:\Users\dev\bin\aide.exe", "claude", "C:/Users/dev/bin/aide.exe"),
            ("", r"C:\Users\A B\bin\aide.exe", "claude", "'C:/Users/A B/bin/aide.exe'"),
            ("", r"C:\Users\A&B\$x\aide.exe", "claude", "'C:/Users/A&B/$x/aide.exe'"),
            ("", r"C:\Users\A B\bin\aide.exe", "codex", r"& 'C:\Users\A B\bin\aide.exe'"),
            ("", r"C:\Users\O'Brien\bin\aide.exe", "codex", r"& 'C:\Users\O''Brien\bin\aide.exe'"),
        ] {
            assert_eq!(hook_command_on(path, exe, agent), want, "{agent} {exe}");
        }
    }

    #[test]
    fn processes() {
        assert!(process_alive(std::process::id()));
        assert!(!process_alive(0x7fff_fff0));
    }
}
