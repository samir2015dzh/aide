//! What a person types when a command asks (login.go's ask and
//! readPassword).

use std::io::{IsTerminal, Read, Write};

use crate::app::App;
use crate::errors::{EXIT_USAGE, Failure, Result};

pub(crate) fn stdin_is_terminal() -> bool {
    std::io::stdin().is_terminal()
}

/// f, which reads stdin, on a thread of its own.
async fn reading<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f).await.expect("reading stdin")
}

/// ask reads one line from the terminal.
pub(crate) async fn ask(a: &App, prompt: &str) -> Result<String> {
    if !stdin_is_terminal() {
        return Err(Failure::fail(EXIT_USAGE, "no terminal to ask for it: use --account or $AIDE_ACCOUNT"));
    }
    a.prompt(prompt);
    Ok(line().await.map_err(Failure::plain)?.trim().to_string())
}

/// ReadString('\n') of stdin: an error where nothing came.
async fn line() -> Result<String, String> {
    reading(|| {
        let mut l = String::new();
        match std::io::stdin().read_line(&mut l) {
            Ok(0) => Err("EOF".into()),
            Err(e) if l.is_empty() => Err(e.to_string()),
            _ => Ok(l),
        }
    })
    .await
}

/// All of stdin (a message's, a prompt's `-`).
pub(crate) async fn stdin() -> std::io::Result<Vec<u8>> {
    reading(|| {
        let mut b = Vec::new();
        std::io::stdin().read_to_end(&mut b).map(|_| b)
    })
    .await
}

/// The first n bytes of stdin at most (what an agent gives a hook).
pub(crate) async fn stdin_at_most(n: u64) -> std::io::Result<Vec<u8>> {
    reading(move || {
        let mut b = Vec::new();
        std::io::stdin().take(n).read_to_end(&mut b).map(|_| b)
    })
    .await
}

/// readPassword takes the password from stdin (--password-stdin), else
/// $AIDE_PASSWORD, else asks on the terminal without echo.
pub(crate) async fn password(a: &App, from_stdin: bool) -> Result<String> {
    if from_stdin {
        let l = line().await.map_err(|e| Failure::fail(EXIT_USAGE, format!("reading the password from stdin: {e}")))?;
        return Ok(l.trim_end_matches(['\r', '\n']).to_string());
    }
    let p = aide_base::brandenv::get("PASSWORD");
    if !p.is_empty() {
        return Ok(p);
    }
    if !stdin_is_terminal() {
        return Err(Failure::fail(
            EXIT_USAGE,
            "no terminal to ask for the password: use --password-stdin or $AIDE_PASSWORD",
        ));
    }
    a.prompt("Password: ");
    let silent = Silent::new();
    let l = line().await;
    drop(silent);
    a.note("");
    let p = l.map_err(Failure::plain)?.trim_end_matches(['\r', '\n']).to_string();
    if p.is_empty() {
        return Err(Failure::plain("no password given"));
    }
    Ok(p)
}

/// The terminal without echo, while it lives.
struct Silent {
    #[cfg(unix)]
    old: Option<libc::termios>,
    #[cfg(windows)]
    old: Option<u32>,
}

impl Silent {
    #[cfg(unix)]
    fn new() -> Silent {
        // SAFETY: tcgetattr fills t; tcsetattr takes a copy changed.
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(0, &mut t) != 0 {
                return Silent { old: None };
            }
            let old = t;
            t.c_lflag &= !libc::ECHO;
            t.c_lflag |= libc::ICANON | libc::ISIG;
            t.c_iflag |= libc::ICRNL;
            libc::tcsetattr(0, libc::TCSANOW, &t);
            Silent { old: Some(old) }
        }
    }

    #[cfg(windows)]
    fn new() -> Silent {
        use windows_sys::Win32::System::Console::*;
        // SAFETY: the handle is this process's stdin, and mode is written
        // before it is read.
        unsafe {
            let h = GetStdHandle(STD_INPUT_HANDLE);
            let mut old = 0;
            if GetConsoleMode(h, &mut old) == 0 {
                return Silent { old: None };
            }
            SetConsoleMode(h, (old & !ENABLE_ECHO_INPUT) | ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT);
            Silent { old: Some(old) }
        }
    }
}

impl Drop for Silent {
    fn drop(&mut self) {
        let Some(old) = self.old.take() else { return };
        #[cfg(unix)]
        // SAFETY: restores the settings read before.
        unsafe {
            libc::tcsetattr(0, libc::TCSANOW, &old);
        }
        #[cfg(windows)]
        // SAFETY: restores the mode read before.
        unsafe {
            use windows_sys::Win32::System::Console::*;
            SetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), old);
        }
        let _ = std::io::stderr().flush();
    }
}
