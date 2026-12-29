//! `terminal`: where a person answers: stdin when it is one, else /dev/tty
//! (under `curl | sh`).

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::Mutex;

pub struct Terminal {
    r: Mutex<BufReader<Box<dyn Read + Send>>>,
    #[cfg(unix)]
    fd: i32,
}

fn is_terminal(fd: i32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: isatty only reads the descriptor's state.
        unsafe { libc::isatty(fd) == 1 }
    }
    #[cfg(not(unix))]
    {
        use std::io::IsTerminal;
        let _ = fd;
        std::io::stdin().is_terminal()
    }
}

/// `newTerminal`.
pub fn new_terminal() -> Result<Terminal, String> {
    if is_terminal(0) {
        return Ok(Terminal {
            r: Mutex::new(BufReader::new(Box::new(std::io::stdin()))),
            #[cfg(unix)]
            fd: 0,
        });
    }
    let tty = File::options()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .map_err(|_| "this needs a terminal to answer in".to_string())?;
    #[cfg(unix)]
    let fd = std::os::fd::AsRawFd::as_raw_fd(&tty);
    Ok(Terminal {
        r: Mutex::new(BufReader::new(Box::new(tty))),
        #[cfg(unix)]
        fd,
    })
}

impl Terminal {
    /// `line`: what is typed after prompt, trimmed.
    pub fn line(&self, prompt: &str) -> Result<String, String> {
        let mut r = self.r.lock().unwrap();
        print!("{prompt}");
        let _ = std::io::stdout().flush();
        let mut l = String::new();
        match r.read_line(&mut l) {
            Ok(0) => Err("EOF".into()),
            Ok(_) => Ok(l.trim().to_string()),
            Err(e) => Err(e.to_string()),
        }
    }

    /// `secret`: a line typed without echo.
    pub fn secret(&self, prompt: &str) -> Result<String, String> {
        let mut r = self.r.lock().unwrap();
        print!("{prompt}");
        let _ = std::io::stdout().flush();
        #[cfg(unix)]
        let old = no_echo(self.fd);
        let mut l = String::new();
        let res = r.read_line(&mut l);
        #[cfg(unix)]
        if let Some(t) = old {
            // SAFETY: restores the settings read before.
            unsafe { libc::tcsetattr(self.fd, libc::TCSANOW, &t) };
        }
        println!();
        res.map_err(|e| e.to_string())?;
        Ok(l.trim_end_matches(['\r', '\n']).to_string())
    }
}

/// Turns echo off on fd, answering the settings before.
#[cfg(unix)]
fn no_echo(fd: i32) -> Option<libc::termios> {
    // SAFETY: tcgetattr fills t; tcsetattr takes a copy changed.
    unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut t) != 0 {
            return None;
        }
        let old = t;
        t.c_lflag &= !libc::ECHO;
        t.c_lflag |= libc::ICANON | libc::ISIG;
        t.c_iflag |= libc::ICRNL;
        libc::tcsetattr(fd, libc::TCSANOW, &t);
        Some(old)
    }
}
